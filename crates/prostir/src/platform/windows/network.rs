//! The PC's network adapters, and its Wi-Fi for diagnostics. Which adapters count is
//! `adapters.rs`'s.

use std::ffi::c_void;
use std::io;
use std::net::Ipv4Addr;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, FreeLibrary, HANDLE, HMODULE,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::NetworkManagement::WiFi::wlan_intf_opcode_channel_number;
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN, SOCKET_ADDRESS};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::core::{GUID, PCSTR};

use super::memory::{from_wide, wide};
use crate::platform::wifi::WifiLink;
use crate::platform::windows_adapters::{self as rules, Adapter};

/// The PC's own IPv4 addresses, as a person types one into the headset.
pub fn local_addresses() -> Vec<Ipv4Addr> {
    rules::for_headsets(&adapters_or_none())
}

fn adapters_or_none() -> Vec<Adapter> {
    adapters().unwrap_or_else(|e| {
        log::warn!("cannot list the network adapters: {e}");
        Vec::new()
    })
}

/// The adapters with IPv4, in the order Windows prefers them.
fn adapters() -> io::Result<Vec<Adapter>> {
    /// The room to start with, as the function's documentation advises.
    const ROOM: u32 = 15 * 1024;
    /// How often it may be too little: adapters can come between two calls.
    const TRIES: usize = 4;
    let mut size = ROOM;
    for _ in 0..TRIES {
        // In units that align the structures it is filled with.
        const { assert!(align_of::<IP_ADAPTER_ADDRESSES_LH>() <= align_of::<u64>()) };
        let mut room = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
        let first = room.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: a buffer of at least `size` bytes, aligned for the structures; the
        // call fills it, or says in `size` how much it needs.
        let code = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET),
                GAA_FLAG_SKIP_ANYCAST
                    | GAA_FLAG_SKIP_MULTICAST
                    | GAA_FLAG_SKIP_DNS_SERVER
                    | GAA_FLAG_INCLUDE_GATEWAYS,
                null(),
                first,
                &raw mut size,
            )
        };
        match code {
            // SAFETY: the list the call filled `room` with, which outlives the reading.
            0 => return Ok(unsafe { read(first) }),
            ERROR_NO_DATA => return Ok(Vec::new()),
            ERROR_BUFFER_OVERFLOW => {}
            code => return Err(io::Error::from_raw_os_error(code.cast_signed())),
        }
    }
    Err(io::Error::other("the list of adapters keeps growing"))
}

/// The adapters of the list that starts at `next`.
///
/// # Safety
/// `next` is null or the start of a list `GetAdaptersAddresses` made, with
/// everything it points to alive and unchanged.
unsafe fn read(mut next: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<Adapter> {
    let mut all = Vec::new();
    // SAFETY: null, or an item of the list (the caller's promise).
    while let Some(item) = unsafe { next.as_ref() } {
        let mut addresses = Vec::new();
        let mut unicast = item.FirstUnicastAddress.cast_const();
        // SAFETY: null, or an address of the item's own list.
        while let Some(one) = unsafe { unicast.as_ref() } {
            // SAFETY: the socket address of an item of the list.
            addresses.extend(unsafe { ipv4(&one.Address) });
            unicast = one.Next;
        }
        all.push(Adapter {
            id: if item.AdapterName.is_null() {
                String::new()
            } else {
                // SAFETY: a string of bytes ending in a 0, in the list's memory.
                unsafe { std::ffi::CStr::from_ptr(item.AdapterName.cast()) }
                    .to_string_lossy()
                    .into_owned()
            },
            // SAFETY: a string ending in a 0 in the list's memory, or null.
            name: unsafe { from_wide(item.FriendlyName) }
                .to_string_lossy()
                .into_owned(),
            // SAFETY: as above.
            description: unsafe { from_wide(item.Description) }
                .to_string_lossy()
                .into_owned(),
            kind: item.IfType,
            up: item.OperStatus == IfOperStatusUp,
            gateway: !item.FirstGatewayAddress.is_null(),
            metric: item.Ipv4Metric,
            addresses,
        });
        next = item.Next;
    }
    all
}

/// The IPv4 address in `address`, if it is one.
///
/// # Safety
/// `address` points to as many bytes as it says, or is null.
unsafe fn ipv4(address: &SOCKET_ADDRESS) -> Option<Ipv4Addr> {
    let long_enough =
        usize::try_from(address.iSockaddrLength).is_ok_and(|len| len >= size_of::<SOCKADDR_IN>());
    if address.lpSockaddr.is_null() || !long_enough {
        return None;
    }
    // SAFETY: at least a SOCKADDR_IN's bytes are there (checked above), of plain
    // numbers; read as it lies, without asking for its alignment.
    let inet = unsafe { address.lpSockaddr.cast::<SOCKADDR_IN>().read_unaligned() };
    if inet.sin_family != AF_INET {
        return None;
    }
    // SAFETY: every member of the union is the same four bytes.
    let bits = unsafe { inet.sin_addr.S_un.S_addr };
    Some(Ipv4Addr::from(u32::from_be(bits)))
}

/// The Wi-Fi the PC reaches its network over; `None` when it is on a cable (or has no
/// network). Its channel's frequency where the channel's number says it; Windows tells
/// neither its width nor the card's power saving.
///
/// `WlanQueryInterface` is asked for the channel only. The connection's attributes
/// would say more, but since Windows 11 24H2 asking for them shows the person a
/// question about their location.
pub fn wifi() -> Option<WifiLink> {
    let adapters = adapters_or_none();
    let wifi = rules::network_wifi(&adapters)?;
    let channel = channel(&wifi.id).unwrap_or_else(|e| {
        log::debug!("Wi-Fi of {}: no channel: {e}", wifi.name);
        None
    });
    Some(WifiLink {
        interface: wifi.name.clone(),
        power_save: None,
        freq_mhz: channel.and_then(rules::channel_mhz),
        width_mhz: None,
    })
}

/// The channel of the Wi-Fi adapter `id`; none where its answer is no number.
fn channel(id: &str) -> io::Result<Option<u32>> {
    let (data1, data2, data3, data4) =
        rules::guid(id).ok_or_else(|| io::Error::other(format!("no GUID: {id}")))?;
    let id = GUID {
        data1,
        data2,
        data3,
        data4,
    };
    Wlan::open()?.channel(&id)
}

type OpenHandle = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
type CloseHandle = unsafe extern "system" fn(HANDLE, *const c_void) -> u32;
type QueryInterface = unsafe extern "system" fn(
    HANDLE,
    *const GUID,
    i32,
    *const c_void,
    *mut u32,
    *mut *mut c_void,
    *mut i32,
) -> u32;
type FreeMemory = unsafe extern "system" fn(*const c_void);

/// A library of the system's, unloaded when dropped.
struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: loaded by `Wlan::open`, which keeps nothing of it past this.
        unsafe { FreeLibrary(self.0) };
    }
}

/// A connection to the Wi-Fi service. Its library is loaded when it is needed: a
/// Windows Server without the service has none, and a program linked to it would not
/// start there.
struct Wlan {
    service: HANDLE,
    close: CloseHandle,
    query: QueryInterface,
    free: FreeMemory,
    /// Last, so that it goes after the connection is closed.
    _library: Library,
}

impl Wlan {
    fn open() -> io::Result<Self> {
        let name = wide("wlanapi.dll");
        // SAFETY: a string ending in a 0; only the system's own folder is searched.
        let library =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if library.is_null() {
            return Err(io::Error::last_os_error());
        }
        let library = Library(library);
        let find = |name: PCSTR| {
            // SAFETY: a library that is loaded and a name ending in a 0.
            unsafe { GetProcAddress(library.0, name) }.ok_or_else(io::Error::last_os_error)
        };
        let open = find(c"WlanOpenHandle".as_ptr().cast())?;
        let close = find(c"WlanCloseHandle".as_ptr().cast())?;
        let query = find(c"WlanQueryInterface".as_ptr().cast())?;
        let free = find(c"WlanFreeMemory".as_ptr().cast())?;
        // SAFETY: the function of that name, with its signature from wlanapi.h; used
        // only while the library is loaded, as the three below.
        let open = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, OpenHandle>(open)
        };
        // SAFETY: as above.
        let close = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseHandle>(close)
        };
        // SAFETY: as above.
        let query = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryInterface>(query)
        };
        // SAFETY: as above.
        let free = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, FreeMemory>(free)
        };
        /// The version of the interface since Windows Vista.
        const VERSION: u32 = 2;
        let (mut version, mut service) = (0, null_mut());
        // SAFETY: places for the version agreed on and the handle.
        let code = unsafe { open(VERSION, null(), &raw mut version, &raw mut service) };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code.cast_signed()));
        }
        Ok(Self {
            service,
            close,
            query,
            free,
            _library: library,
        })
    }

    /// The channel the adapter `id` is on.
    fn channel(&self, id: &GUID) -> io::Result<Option<u32>> {
        let (mut size, mut data) = (0, null_mut());
        // SAFETY: an open connection, a GUID that lives through the call, and places
        // for the answer's size and for the answer, which the call allocates.
        let code = unsafe {
            (self.query)(
                self.service,
                id,
                wlan_intf_opcode_channel_number,
                null(),
                &raw mut size,
                &raw mut data,
                null_mut(),
            )
        };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code.cast_signed()));
        }
        let answer = data;
        if answer.is_null() {
            return Ok(None);
        }
        let channel = if (size as usize) < size_of::<u32>() {
            None
        } else {
            // SAFETY: the answer is there and has that many bytes (just checked).
            Some(unsafe { answer.cast::<u32>().read_unaligned() })
        };
        // SAFETY: the memory the call allocated, freed once and not used after.
        unsafe { (self.free)(answer) };
        Ok(channel)
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: the connection this value opened, closed once, with its library
        // still loaded.
        unsafe { (self.close)(self.service, null()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real adapters are read, the PC's own loopback among them.
    #[test]
    fn the_adapters_of_this_pc_are_read() {
        let all = adapters().unwrap();
        let loopback = |a: &Adapter| a.addresses.contains(&Ipv4Addr::LOCALHOST);
        assert!(all.iter().any(loopback), "{all:?}");
        assert!(all.iter().all(|a| rules::guid(&a.id).is_some()), "{all:?}");
        assert!(!local_addresses().contains(&Ipv4Addr::LOCALHOST));
    }

    /// Asked for an adapter there is none of, the Wi-Fi service (or its absence) gives
    /// an error and nothing worse.
    #[test]
    fn the_wifi_of_no_adapter_is_an_error() {
        assert!(channel("{00112233-4455-6677-8899-aabbccddeeff}").is_err());
        let _ = wifi();
    }
}

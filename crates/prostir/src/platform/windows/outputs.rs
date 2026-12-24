//! The outputs that are on, asked from Windows; which is which is `displays.rs`'s and
//! `pixels.rs`'s.
//!
//! The display configuration (`QueryDisplayConfig`) says which monitors are on, on
//! which adapter and how connected; the monitor's rectangle as it is turned, its DPI and
//! whether it is the primary come from its `HMONITOR`, found by the name of the
//! picture's source (`\\.\DISPLAY1`). The two are asked one after the other, so a desktop
//! that changes meanwhile is asked again. The EDID is what Windows keeps in the
//! registry for the monitor's device.
//!
//! `GetDpiForMonitor` answers with the scale set for the monitor only in a process aware
//! of each monitor's DPI, which the manifest makes this one; its documentation advises
//! `GetDpiForWindow` instead, which needs a window on that monitor.
//!
//! These calls may block, so only the desktop's worker makes them.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use log::warn;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_PropertyW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
    CM_Open_DevNode_Key, CM_REGISTRY_HARDWARE, CR_INVALID_DATA, CR_SUCCESS, MAX_DEVICE_ID_LEN,
    RegDisposition_OpenExisting,
};
use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows_sys::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPROP_TYPE_STRING};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, LPARAM, LUID, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFOEXW,
};
use windows_sys::Win32::System::Registry::{
    HKEY, KEY_QUERY_VALUE, RRF_RT_REG_BINARY, RegCloseKey, RegGetValueW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows_sys::core::BOOL;

use super::memory::{text, wide};
use crate::platform::windows_displays::{
    Desk, Look, Seen, Source, State, Target, adapter_id, is_edid, model_in,
};
use crate::platform::windows_pixels::{Dpi, Output, Rect};
use crate::screen::ScreenId;

/// How often the desktop is asked again when it changed between two calls.
const TRIES: usize = 5;
/// The pause before asking again.
const PAUSE: Duration = Duration::from_millis(50);

/// The outputs that are on now; `made`: the monitors our driver said it made, by the
/// adapter and target of its answer.
pub fn desk(made: &HashMap<Target, ScreenId>) -> io::Result<Desk> {
    let (mut seen, mut last) = look()?;
    let mut state = State::after(None, &last);
    for _ in 1..TRIES {
        if state != State::Changing {
            break;
        }
        std::thread::sleep(PAUSE);
        let (seen_now, now) = look()?;
        state = State::after(Some(&last), &now);
        (seen, last) = (seen_now, now);
    }
    say_if_new(state);
    Ok(Desk::new(&seen, made))
}

/// Warns of a desktop whose parts do not agree, once until that changes: it is looked at
/// again and again.
fn say_if_new(state: State) {
    static LAST: Mutex<State> = Mutex::new(State::Settled);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if *last == state {
        return;
    }
    match &state {
        State::Settled => {}
        State::Odd(look) => warn!(
            "Windows lists {} paths to monitors and {} monitors that do not agree: some \
             outputs may be missing or out of place",
            look.sources.len(),
            look.monitors.len()
        ),
        State::Changing => {
            warn!("the desktop keeps changing: some outputs may be missing or out of place");
        }
    }
    *last = state;
}

/// The outputs that are on, and what tells whether every call spoke of the same desktop.
fn look() -> io::Result<(Vec<Seen>, Look)> {
    let (paths, modes) = active_paths()?;
    let (monitors, none_gone) = monitors()?;
    let sources: Vec<Source> = paths.iter().map(|p| source(p, &modes)).collect();
    let seen: Vec<Seen> = paths
        .iter()
        .zip(&sources)
        .filter_map(|(path, source)| see(path, source.name.as_deref()?, &monitors))
        .collect();
    let look = Look {
        whole: none_gone && seen.len() == paths.len(),
        sources,
        monitors: monitors
            .into_iter()
            .map(|m| (m.name, (m.output.px.x, m.output.px.y)))
            .collect(),
    };
    Ok((seen, look))
}

/// The source of `path`: its name and place.
fn source(path: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Source {
    let info = &path.sourceInfo;
    let name: Result<DISPLAYCONFIG_SOURCE_DEVICE_NAME, u32> = ask(info.adapterId, info.id);
    Source {
        name: name.ok().map(|n| text(&n.viewGdiDeviceName)),
        place: source_place(path, modes),
    }
}

/// The output of `path`, whose source is `name`; none where Windows no longer knows a
/// part of it.
fn see(path: &DISPLAYCONFIG_PATH_INFO, name: &str, monitors: &[Monitor]) -> Option<Seen> {
    let target = &path.targetInfo;
    let monitor = monitors.iter().find(|m| m.name == name)?;
    let device: DISPLAYCONFIG_TARGET_DEVICE_NAME = ask(target.adapterId, target.id).ok()?;
    let device_path = text(&device.monitorDevicePath);
    let name_of_monitor = text(&device.monitorFriendlyDeviceName);
    let adapter = ask(target.adapterId, 0).map_err(|code| Unread {
        what: "the adapter's name",
        code,
    });
    let adapter: Option<DISPLAYCONFIG_ADAPTER_NAME> = or_said(&device_path, adapter);
    // An output without a monitor has no path, and nothing to read.
    let device = Some(device_path.as_str()).filter(|p| !p.is_empty());
    Some(Seen {
        target: Target {
            adapter: adapter_id(target.adapterId.LowPart, target.adapterId.HighPart),
            id: target.id,
        },
        technology: target.outputTechnology,
        adapter: adapter.and_then(|a| {
            let path = text(&a.adapterDevicePath);
            or_said(&path, instance_id(&path))
        }),
        edid: device.and_then(|path| {
            let id = or_said(path, instance_id(path))?;
            or_said(path, edid(&id))
        }),
        path: device_path,
        name: name_of_monitor,
        source: name.to_owned(),
        output: monitor.output,
        primary: monitor.primary,
    })
}

/// The paths from a source to a monitor that are on, and their modes.
pub(super) fn active_paths()
-> io::Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    let error = |code: u32| io::Error::from_raw_os_error(code.cast_signed());
    for _ in 0..TRIES {
        let (mut path_count, mut mode_count) = (0, 0);
        // SAFETY: two numbers of this function to write.
        let code = unsafe {
            GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &raw mut path_count,
                &raw mut mode_count,
            )
        };
        if code != 0 {
            return Err(error(code));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: two arrays of as many items as the counts say, which the call fills
        // and whose counts it lowers to what it wrote; the topology is asked with
        // another flag only, and must be null with this one.
        let code = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &raw mut path_count,
                paths.as_mut_ptr(),
                &raw mut mode_count,
                modes.as_mut_ptr(),
                null_mut(),
            )
        };
        match code {
            0 => {
                paths.truncate(path_count as usize);
                modes.truncate(mode_count as usize);
                return Ok((paths, modes));
            }
            // An output came between the two calls.
            ERROR_INSUFFICIENT_BUFFER => {}
            code => return Err(error(code)),
        }
    }
    Err(error(ERROR_INSUFFICIENT_BUFFER))
}

/// Where the source of `path` is on the desktop, in pixels; none where its mode is not
/// among `modes`.
fn source_place(
    path: &DISPLAYCONFIG_PATH_INFO,
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> Option<(i32, i32)> {
    let union = &path.sourceInfo.Anonymous;
    let index = if path.flags & DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE == 0 {
        // SAFETY: without the flag the union holds the index.
        unsafe { union.modeInfoIdx }
    } else {
        // SAFETY: with the flag it holds two halves of a u32: the clone group in the low
        // one, the index in the high one.
        let halves = unsafe { union.Anonymous._bitfield };
        halves >> 16
    };
    // An index that says "none" is past the end too.
    let mode = modes.get(usize::try_from(index).ok()?)?;
    if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
        return None;
    }
    // SAFETY: the type just checked says that the union holds a source mode, which is
    // only numbers.
    let place = unsafe { mode.Anonymous.sourceMode }.position;
    Some((place.x, place.y))
}

/// What `DisplayConfigGetDeviceInfo` fills in.
///
/// # Safety
/// A `#[repr(C)]` structure that starts with a `DISPLAYCONFIG_DEVICE_INFO_HEADER`, is
/// valid whatever its bytes are, and is the one Windows documents for `TYPE`, or, for a
/// type it does not document, says in the comment of the `impl` how its layout is known.
pub(super) unsafe trait Info: Default {
    const TYPE: DISPLAYCONFIG_DEVICE_INFO_TYPE;
}

// SAFETY: the structure documented for this type: the header, then UTF-16 units.
unsafe impl Info for DISPLAYCONFIG_SOURCE_DEVICE_NAME {
    const TYPE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
}

// SAFETY: the structure documented for this type: the header, then numbers.
unsafe impl Info for DISPLAYCONFIG_TARGET_DEVICE_NAME {
    const TYPE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
}

// SAFETY: the structure documented for this type: the header, then UTF-16 units.
unsafe impl Info for DISPLAYCONFIG_ADAPTER_NAME {
    const TYPE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
}

/// What Windows says of the source or target `id` of `adapter`; its code where it says
/// nothing, as of one it no longer has.
pub(super) fn ask<T: Info>(adapter: LUID, id: u32) -> Result<T, u32> {
    const { assert!(size_of::<T>() >= size_of::<DISPLAYCONFIG_DEVICE_INFO_HEADER>()) };
    let mut info = T::default();
    let header = (&raw mut info).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>();
    // SAFETY: `info` starts with the header (`Info`'s promise) and is this function's.
    unsafe {
        header.write(DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: T::TYPE,
            size: size_of::<T>() as u32,
            adapterId: adapter,
            id,
        });
    }
    // SAFETY: the pointer is to the whole of `info`, whose size and type the header
    // says; whatever the call writes there is valid (`Info`'s promise).
    let code = unsafe { DisplayConfigGetDeviceInfo(header) };
    if code == 0 {
        Ok(info)
    } else {
        Err(code.cast_unsigned())
    }
}

/// A monitor as the rest of Windows sees it.
pub(super) struct Monitor {
    /// The name of its picture's source.
    pub(super) name: String,
    pub(super) output: Output,
    primary: bool,
}

/// The monitors of the desktop, and whether none was gone before it was asked about.
pub(super) fn monitors() -> io::Result<(Vec<Monitor>, bool)> {
    /// Keeps `monitor` in the list `list` points to.
    unsafe extern "system" fn keep(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: the address of the list below, which nothing else uses during
        // `EnumDisplayMonitors`, the only caller.
        unsafe { &mut *(list as *mut Vec<HMONITOR>) }.push(monitor);
        1
    }

    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: no drawing context and no rectangle: every monitor; `keep` gets the list's
    // address, which is good until the call returns, and so are its calls.
    let all = unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(keep), (&raw mut handles) as LPARAM)
    };
    if all == 0 {
        // The call documents no error code.
        return Err(io::Error::other("Windows does not list its monitors"));
    }
    let count = handles.len();
    let all: Vec<Monitor> = handles.into_iter().filter_map(monitor).collect();
    let none_gone = all.len() == count;
    Ok((all, none_gone))
}

/// What Windows says of a monitor; none for one just gone.
fn monitor(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: the structure is this function's, and its size says that it is the longer
    // of the two the call takes; a handle no longer good only fails.
    if unsafe { GetMonitorInfoW(handle, (&raw mut info).cast()) } == 0 {
        return None;
    }
    let (mut dpi, mut same) = (0, 0);
    // SAFETY: two numbers of this function to write; a handle no longer good only
    // fails.
    let code = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut same) };
    if code != 0 {
        return None;
    }
    let name = text(&info.szDevice);
    let dpi = Dpi::new(dpi).unwrap_or_else(|| {
        warn!("Windows gives {name} {dpi} DPI: taken for 100 %");
        Dpi::NORMAL
    });
    let RECT {
        left,
        top,
        right,
        bottom,
    } = info.monitorInfo.rcMonitor;
    Some(Monitor {
        name,
        output: Output {
            px: Rect {
                x: left,
                y: top,
                w: right.saturating_sub(left).max(0),
                h: bottom.saturating_sub(top).max(0),
            },
            dpi,
        },
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

/// What could not be read of a device, and the system's code for why.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Unread {
    what: &'static str,
    code: u32,
}

/// What was read of the device at `path`; what was not is said in the log, once for each
/// model and reason, as the outputs are looked at again and again.
fn or_said<T>(path: &str, read: Result<T, Unread>) -> Option<T> {
    static SAID: Mutex<BTreeSet<(String, Unread)>> = Mutex::new(BTreeSet::new());
    match read {
        Ok(it) => Some(it),
        Err(e) => {
            let model = model_in(path);
            let line = format!("cannot read {} of {model}: code {}", e.what, e.code);
            let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
            if said.insert((model.to_owned(), e)) {
                warn!("{line}");
            }
            None
        }
    }
}

/// The instance id of the device whose interface is at `path`.
fn instance_id(path: &str) -> Result<String, Unread> {
    let unread = |code| Unread {
        what: "the instance id",
        code,
    };
    // Its longest and a 0.
    let mut id = [0u16; MAX_DEVICE_ID_LEN as usize + 1];
    let mut size = size_of_val(&id) as u32;
    let mut kind = 0;
    let path = wide(path);
    // SAFETY: a string ending in a 0, a key that is a constant, and a buffer of the
    // `size` in bytes given, all this function's.
    let code = unsafe {
        CM_Get_Device_Interface_PropertyW(
            path.as_ptr(),
            &DEVPKEY_Device_InstanceId,
            &raw mut kind,
            id.as_mut_ptr().cast(),
            &raw mut size,
            0,
        )
    };
    if code != CR_SUCCESS {
        return Err(unread(code));
    }
    if kind != DEVPROP_TYPE_STRING || id[0] == 0 {
        return Err(unread(CR_INVALID_DATA));
    }
    Ok(text(&id))
}

/// The EDID Windows keeps for the monitor with this instance id.
fn edid(instance: &str) -> Result<Vec<u8>, Unread> {
    /// The longest one there can be: 256 blocks.
    const LONGEST: usize = 256 * 128;
    let id = wide(instance);
    let mut node = 0;
    // SAFETY: a string ending in a 0 and a number to write, this function's.
    let code = unsafe { CM_Locate_DevNodeW(&raw mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    if code != CR_SUCCESS {
        let what = "the device";
        return Err(Unread { what, code });
    }
    let mut key: HKEY = null_mut();
    // SAFETY: a handle to write, this function's; a device just gone only fails.
    let code = unsafe {
        CM_Open_DevNode_Key(
            node,
            KEY_QUERY_VALUE,
            0,
            RegDisposition_OpenExisting,
            &raw mut key,
            CM_REGISTRY_HARDWARE,
        )
    };
    if code != CR_SUCCESS {
        let what = "the registry key";
        return Err(Unread { what, code });
    }
    let key = Key(key);
    let mut bytes = vec![0u8; LONGEST];
    let mut size = LONGEST as u32;
    let name = wide("EDID");
    // SAFETY: a key open for reading, a string ending in a 0 and a buffer of the size
    // given.
    let code = unsafe {
        RegGetValueW(
            key.0,
            null(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            bytes.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if code != 0 {
        let what = "the EDID";
        return Err(Unread { what, code });
    }
    bytes.truncate(size as usize);
    if !is_edid(&bytes) {
        let what = "a valid EDID";
        let code = CR_INVALID_DATA;
        return Err(Unread { what, code });
    }
    Ok(bytes)
}

/// An open key of the registry.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is this value's own and closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use prostir_proto::state::MAX_CONNECTOR;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::CR_NO_SUCH_DEVNODE;
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_SOURCE_MODE,
    };
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_SUPPORTED, POINTL};
    use windows_sys::Win32::Graphics::Gdi::{
        DISPLAYCONFIG_PATH_MODE_IDX_INVALID, DISPLAYCONFIG_PATH_SOURCE_MODE_IDX_INVALID,
    };
    use windows_sys::Win32::System::WindowsProgramming::MulDiv;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CMONITORS, SM_CXSCREEN, SM_CYSCREEN,
    };

    use super::*;

    /// Past the test harness, which keeps what `println!` says of a test that passed.
    fn say(line: &str) {
        let _ = writeln!(io::stderr(), "outputs: {line}");
    }

    /// The outputs of this PC; none, said in the log, where Windows documents that it
    /// has no display configuration for this process.
    fn here() -> Option<Desk> {
        match desk(&HashMap::new()) {
            Ok(desk) => Some(desk),
            Err(e) => {
                let code = e.raw_os_error().map(i32::cast_unsigned);
                assert!(
                    matches!(code, Some(ERROR_ACCESS_DENIED | ERROR_NOT_SUPPORTED)),
                    "{e}"
                );
                say(&format!("checked nothing: {e}"));
                None
            }
        }
    }

    #[test]
    fn this_pcs_outputs_are_listed() {
        let Some(desk) = here() else { return };
        for d in desk.displays() {
            // Without the EDID, which has the serial number of a person's monitor.
            say(&format!(
                "{} {:?} {:?} {:?}",
                d.key, d.kind, d.output, d.logical
            ));
        }
        let outputs = desk.outputs();
        assert_eq!(
            outputs.len(),
            desk.displays().len(),
            "a key of its own each"
        );
        // SAFETY: a number of the system, no pointers.
        let count = unsafe { GetSystemMetrics(SM_CMONITORS) };
        assert!(outputs.len() >= usize::try_from(count).unwrap());
        for key in outputs.keys() {
            assert!((1..=MAX_CONNECTOR).contains(&key.as_str().len()), "{key}");
        }
        // The same again: nothing of a key changes by itself.
        assert_eq!(here().unwrap().outputs(), outputs);
    }

    /// The primary one is at (0, 0) in both units and as big as the screen Windows
    /// tells programs of.
    #[test]
    fn the_primary_output_is_the_screen_windows_measures() {
        let Some(desk) = here() else { return };
        if desk.displays().is_empty() {
            say("checked nothing: no output is on");
            return;
        }
        let primary = desk.displays().iter().find(|d| d.primary).unwrap();
        // SAFETY: numbers of the system, no pointers.
        let size = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let Rect { x, y, w, h } = primary.output.px;
        assert_eq!((x, y, w, h), (0, 0, size.0, size.1));
        assert_eq!((primary.logical.x, primary.logical.y), (0, 0));
        assert_eq!(desk.logical_point(0, 0), Some((0, 0)));
    }

    /// The rounding is Windows' own.
    #[test]
    fn lengths_are_what_muldiv_gives() {
        for dpi in [96, 106, 120, 144, 168, 192, 240, 480] {
            let scale = Dpi::new(dpi).unwrap();
            for n in (-5000..5000).chain([i32::from(i16::MIN), i32::from(i16::MAX)]) {
                // SAFETY: only numbers.
                let (px, logical) =
                    unsafe { (MulDiv(n, dpi as i32, 96), MulDiv(n, 96, dpi as i32)) };
                assert_eq!(scale.to_pixels(n), px, "{n} at {dpi}");
                assert_eq!(scale.to_logical(n), logical, "{n} at {dpi}");
            }
        }
    }

    #[test]
    fn a_device_that_is_not_there_has_no_edid() {
        assert!(instance_id("").is_err());
        assert!(instance_id(r"\\?\DISPLAY#NONE0000#1#{0}").is_err());
        let gone = edid(r"DISPLAY\NONE0000\1&2&3&UID4").unwrap_err();
        assert_eq!((gone.what, gone.code), ("the device", CR_NO_SUCH_DEVNODE));
    }

    /// The unions are read only as their tags say.
    #[test]
    fn a_sources_place_is_read_only_from_a_source_mode() {
        let mut source = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            ..Default::default()
        };
        source.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
            position: POINTL { x: -1920, y: 40 },
            ..Default::default()
        };
        let target = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
            ..Default::default()
        };
        let modes = [target, source];
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.sourceInfo.Anonymous.modeInfoIdx = 1;
        assert_eq!(source_place(&path, &modes), Some((-1920, 40)));
        path.sourceInfo.Anonymous.modeInfoIdx = 0;
        assert_eq!(source_place(&path, &modes), None);
        for none in [2, DISPLAYCONFIG_PATH_MODE_IDX_INVALID] {
            path.sourceInfo.Anonymous.modeInfoIdx = none;
            assert_eq!(source_place(&path, &modes), None);
        }
        // With virtual modes: the index in the high half, the clone group in the low.
        path.flags = DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE;
        path.sourceInfo.Anonymous.Anonymous._bitfield = 1 << 16 | 7;
        assert_eq!(source_place(&path, &modes), Some((-1920, 40)));
        path.sourceInfo.Anonymous.Anonymous._bitfield = 7 << 16 | 1;
        assert_eq!(source_place(&path, &modes), None);
        path.sourceInfo.Anonymous.Anonymous._bitfield =
            DISPLAYCONFIG_PATH_SOURCE_MODE_IDX_INVALID << 16 | 1;
        assert_eq!(source_place(&path, &modes), None);
    }
}

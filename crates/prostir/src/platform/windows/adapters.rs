//! Which of the PC's network adapters a headset can reach it through, and which one is
//! its Wi-Fi. Only the rules: `network.rs` asks Windows for the adapters. Their tests
//! run on every system (`platform/mod.rs` declares this module for them).

use std::net::Ipv4Addr;

/// Interface types as Windows numbers them (IANA's `ifType`).
const ETHERNET: u32 = 6;
const WIFI: u32 = 71;

/// What the description of an adapter that is not a way to the PC for a headset says
/// (in lower case): virtual machines' own networks and VPNs that show up as Ethernet.
/// Not the word "virtual" alone: the PC's mobile hotspot, which a headset can join, is
/// a "Microsoft Wi-Fi Direct Virtual Adapter". Virtual Ethernet of Hyper-V has a rule
/// of its own (see [`Adapter::reaches_headsets`]).
const NOT_FOR_HEADSETS: [&str; 14] = [
    "virtualbox",
    "vmware virtual",
    "tap-",
    "vpn",
    "wireguard",
    "wintun",
    "tailscale",
    "zerotier",
    "hamachi",
    "anyconnect",
    "fortinet",
    "pangp",
    "juniper",
    "loopback",
];

/// The PC's side of a Hyper-V switch, in lower case (inside a virtual machine its
/// adapter is a "Microsoft Hyper-V Network Adapter", which is its real one).
const HYPER_V: &str = "hyper-v virtual ethernet";

/// A network adapter, as Windows describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adapter {
    /// Its GUID in braces, which is also its name for the Wi-Fi functions.
    pub id: String,
    /// The name a person sees and may change (`Wi-Fi`).
    pub name: String,
    /// Its driver's name for it (`Intel(R) Wi-Fi 6E AX211 160MHz`).
    pub description: String,
    /// Its interface type.
    pub kind: u32,
    pub up: bool,
    /// A default gateway is set on it.
    pub gateway: bool,
    /// The lower, the sooner Windows uses it.
    pub metric: u32,
    pub addresses: Vec<Ipv4Addr>,
}

impl Adapter {
    /// Whether a headset can reach the PC through it: Ethernet or Wi-Fi that is up, and
    /// neither a virtual machine's network nor a VPN (most VPNs are of other types).
    ///
    /// Hyper-V's virtual Ethernet counts where it has a gateway: with an external
    /// switch the PC's own address moves there from its network card. The networks
    /// Hyper-V, WSL and Docker keep inside the PC have none. An external switch in a
    /// network without a gateway is left out too: nothing Windows says of the adapter
    /// tells it for sure from an internal one, and an address no headset reaches would
    /// mislead. The address is still served, only not shown.
    fn reaches_headsets(&self) -> bool {
        let description = self.description.to_lowercase();
        self.up
            && matches!(self.kind, ETHERNET | WIFI)
            && !NOT_FOR_HEADSETS.iter().any(|w| description.contains(w))
            && (self.gateway || !description.contains(HYPER_V))
    }
}

/// The PC's addresses a person could type into the headset, in the order of `adapters`.
pub fn for_headsets(adapters: &[Adapter]) -> Vec<Ipv4Addr> {
    let mut found = Vec::new();
    for ip in adapters
        .iter()
        .filter(|a| a.reaches_headsets())
        .flat_map(|a| &a.addresses)
    {
        let useful = !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified();
        if useful && !found.contains(ip) {
            found.push(*ip);
        }
    }
    found
}

/// The Wi-Fi adapter the PC reaches its network through; none where that is a cable.
pub fn network_wifi(adapters: &[Adapter]) -> Option<&Adapter> {
    adapters
        .iter()
        .filter(|a| a.gateway && a.reaches_headsets())
        .min_by_key(|a| a.metric)
        .filter(|a| a.kind == WIFI)
}

/// The parts of a GUID written `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`.
pub fn guid(text: &str) -> Option<(u32, u16, u16, [u8; 8])> {
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    let mut parts = inner.split('-');
    // The next part, of `len` hexadecimal digits (a sign, which the parsing takes, is
    // none).
    let mut part = |len: usize| {
        let digits = parts.next()?;
        let whole = digits.len() == len && digits.bytes().all(|b| b.is_ascii_hexdigit());
        whole
            .then(|| u64::from_str_radix(digits, 16).ok())
            .flatten()
    };
    let (a, b, c, d, e) = (part(8)?, part(4)?, part(4)?, part(4)?, part(12)?);
    if parts.next().is_some() {
        return None;
    }
    Some((
        u32::try_from(a).ok()?,
        u16::try_from(b).ok()?,
        u16::try_from(c).ok()?,
        ((d << 48) | e).to_be_bytes(),
    ))
}

/// The frequency of a Wi-Fi channel in MHz, where its number alone says it. The 6 GHz
/// band numbers its channels 1, 5, 9 and on to 233, so those of them that 2.4 and 5 GHz
/// have too (1, 149) say nothing.
pub fn channel_mhz(channel: u32) -> Option<u32> {
    let of_6_ghz = (1..=233).contains(&channel) && channel % 4 == 1;
    let lower = match channel {
        1..=13 => Some(2407 + 5 * channel),
        14 => Some(2484),
        36..=144 if channel.is_multiple_of(4) => Some(5000 + 5 * channel),
        149..=177 if channel % 4 == 1 => Some(5000 + 5 * channel),
        _ => None,
    };
    match (lower, of_6_ghz) {
        (Some(mhz), false) => Some(mhz),
        (None, true) => Some(5950 + 5 * channel),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(kind: u32, description: &str, address: [u8; 4]) -> Adapter {
        Adapter {
            description: description.into(),
            kind,
            up: true,
            addresses: vec![address.into()],
            ..Adapter::default()
        }
    }

    fn found(adapter: Adapter) -> bool {
        !for_headsets(&[adapter]).is_empty()
    }

    #[test]
    fn cards_and_the_hotspot_are_ways_to_the_pc() {
        let all = [
            adapter(6, "Intel(R) Ethernet Controller I226-V", [192, 168, 1, 10]),
            adapter(71, "Intel(R) Wi-Fi 6E AX211 160MHz", [192, 168, 1, 11]),
            adapter(
                71,
                "Microsoft Wi-Fi Direct Virtual Adapter #2",
                [192, 168, 137, 1],
            ),
            adapter(6, "Microsoft Hyper-V Network Adapter", [10, 0, 0, 4]),
            adapter(6, "vmxnet3 Ethernet Adapter", [10, 0, 0, 5]),
        ];
        let addresses: Vec<Ipv4Addr> = all.iter().flat_map(|a| a.addresses.clone()).collect();
        assert_eq!(for_headsets(&all), addresses, "all, in their order");
    }

    #[test]
    fn networks_of_virtual_machines_are_left_out() {
        for description in [
            "VirtualBox Host-Only Ethernet Adapter",
            "VMware Virtual Ethernet Adapter for VMnet8",
            "Hyper-V Virtual Ethernet Adapter",
            "Hyper-V Virtual Ethernet Adapter #2",
            "Microsoft KM-TEST Loopback Adapter",
            "Npcap Loopback Adapter",
        ] {
            let a = adapter(6, description, [192, 168, 56, 1]);
            assert!(!found(a), "{description}");
        }
    }

    /// With an external Hyper-V switch the PC's only address is on the virtual adapter.
    #[test]
    fn an_external_hyper_v_switch_is_the_pcs_own_network() {
        let external = Adapter {
            gateway: true,
            ..adapter(6, "Hyper-V Virtual Ethernet Adapter", [192, 168, 1, 10])
        };
        assert!(found(external));
    }

    #[test]
    fn vpns_are_left_out_even_with_a_gateway() {
        for (kind, description) in [
            (6, "TAP-Windows Adapter V9"),
            (6, "TAP-ProtonVPN Windows Adapter V9"),
            (
                6,
                "Cisco AnyConnect Virtual Miniport Adapter for Windows x64",
            ),
            (6, "Fortinet SSL VPN Virtual Ethernet Adapter"),
            (6, "PANGP Virtual Ethernet Adapter"),
            (6, "ZeroTier Virtual Port"),
            (53, "Tailscale Tunnel"),
            (53, "WireGuard Tunnel"),
            (53, "OpenVPN Data Channel Offload"),
            (23, "Company"),
            (131, "Microsoft Teredo Tunneling Adapter"),
        ] {
            let a = Adapter {
                gateway: true,
                ..adapter(kind, description, [10, 8, 0, 2])
            };
            assert!(!found(a), "{description}");
        }
        assert!(!found(adapter(53, "Something new", [10, 8, 0, 2])));
    }

    #[test]
    fn addresses_of_no_use_are_left_out() {
        let card = "Intel(R) Ethernet Controller I226-V";
        assert!(!found(adapter(6, card, [127, 0, 0, 1])));
        assert!(!found(adapter(6, card, [169, 254, 7, 7])), "link-local");
        assert!(!found(adapter(6, card, [0, 0, 0, 0])));
        assert!(!found(Adapter {
            up: false,
            ..adapter(6, card, [192, 168, 1, 10])
        }));
        let twice = [
            adapter(6, card, [192, 168, 1, 10]),
            adapter(6, card, [192, 168, 1, 10]),
        ];
        assert_eq!(for_headsets(&twice).len(), 1);
    }

    #[test]
    fn wifi_counts_where_the_network_is_reached_through_it() {
        let wifi = Adapter {
            name: "Wi-Fi".into(),
            gateway: true,
            metric: 35,
            ..adapter(71, "Intel(R) Wi-Fi 6E AX211 160MHz", [192, 168, 1, 11])
        };
        let cable = Adapter {
            gateway: true,
            metric: 25,
            ..adapter(6, "Intel(R) Ethernet Controller I226-V", [192, 168, 1, 10])
        };
        let name = |all: &[Adapter]| network_wifi(all).map(|a| a.name.clone());
        assert_eq!(name(std::slice::from_ref(&wifi)), Some("Wi-Fi".into()));
        assert_eq!(name(&[wifi.clone(), cable.clone()]), None, "a cable first");
        let unplugged = Adapter { up: false, ..cable };
        assert_eq!(name(&[unplugged, wifi.clone()]), Some("Wi-Fi".into()));
        let vpn = Adapter {
            gateway: true,
            metric: 1,
            ..adapter(53, "WireGuard Tunnel", [10, 8, 0, 2])
        };
        assert_eq!(name(&[vpn, wifi.clone()]), Some("Wi-Fi".into()));
        let hotspot = Adapter {
            gateway: false,
            ..wifi
        };
        assert_eq!(name(&[hotspot]), None, "the PC's own hotspot");
        assert_eq!(name(&[]), None);
    }

    #[test]
    fn a_guid_is_read_whole_or_not_at_all() {
        assert_eq!(
            guid("{00112233-4455-6677-8899-AAbbCCddEEff}"),
            Some((
                0x0011_2233,
                0x4455,
                0x6677,
                [0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]
            ))
        );
        for odd in [
            "",
            "{}",
            "00112233-4455-6677-8899-aabbccddeeff",
            "{00112233-4455-6677-8899-aabbccddeef}",
            "{00112233-4455-6677-8899-aabbccddeefff}",
            "{00112233-4455-6677-8899-aabbccddeegg}",
            "{+0112233-4455-6677-8899-aabbccddeeff}",
            "{00112233-4455-6677-88-99aabbccddeeff}",
            "{00112233-4455-6677-8899-aabbccddeїf}",
        ] {
            assert_eq!(guid(odd), None, "{odd}");
        }
    }

    /// The centres of the 20 MHz channels as IEEE 802.11 numbers them.
    #[test]
    fn a_channel_says_its_frequency_where_only_one_band_has_it() {
        assert_eq!(channel_mhz(6), Some(2437));
        assert_eq!(channel_mhz(11), Some(2462));
        assert_eq!(channel_mhz(14), Some(2484));
        assert_eq!(channel_mhz(36), Some(5180));
        assert_eq!(channel_mhz(100), Some(5500));
        assert_eq!(channel_mhz(144), Some(5720));
        for of_two_bands in [1, 5, 9, 13, 149, 153, 157, 161, 165] {
            assert_eq!(channel_mhz(of_two_bands), None, "{of_two_bands}");
        }
        for of_6_ghz in [37, 53, 101, 189, 233] {
            assert_eq!(channel_mhz(of_6_ghz), Some(5950 + 5 * of_6_ghz));
        }
        for none in [0, 15, 35, 38, 148, 237, u32::MAX] {
            assert_eq!(channel_mhz(none), None, "{none}");
        }
    }
}

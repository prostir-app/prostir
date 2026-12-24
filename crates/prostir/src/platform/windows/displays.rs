//! Which output of Windows is which: its key, whether it is ours, another program's
//! virtual one or a display of the PC, and what the core hears of all of them. Only the
//! rules: `outputs.rs` asks Windows. Their tests run on every system
//! (`platform/mod.rs` declares this module for them).
//!
//! # Keys
//!
//! What Windows calls an output (`\\.\DISPLAY3`, its adapter's LUID, its target's
//! number) changes between starts. A key does not, and fits the protocol's connector:
//! - ours: `PSR0001-7`, the name Windows gives the monitor's model (its maker's code and
//!   product) and the screen's number, which the driver writes as the serial number;
//! - any other: `MON-1a2b3c4d`, a hash of the monitor's device path, which is the same
//!   after a restart and another one in another port, as a connector's name on Linux.
//!
//! Nothing of the EDID is in the key (the owner, 2026-12-24): Windows may give a monitor
//! before its EDID can be read, and the key must not change when it can. Who the monitor
//! is says the text of [`PhysicalDisplay::edid`], and the core goes by it on every
//! desktop: it finds a display moved to another port, and takes another one in the same
//! port for a new one, if it saved the first with that text. It saves a display without a
//! readable EDID, or one of two connected with the same text, by the key alone: whatever
//! of the model comes to that port next is taken for it. So are two units without a
//! serial number, whose texts are the same. Two monitors with one EDID connected at once
//! differ by their paths.
//!
//! The path has the monitor's hardware id in it, so it may be another one where Windows
//! could not tell the monitor's model at first. That was not checked on a real PC.
//!
//! One key does change at a restart: that of an output for which Windows has no monitor
//! (one forced on), and whose adapter's instance id could not be read either. Nothing
//! but the adapter's LUID and the target's number is left to tell it by.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::windows_pixels::{self as pixels, Output, Rect};
use super::{AdapterId, Geometry, OutputKey, Outputs, PhysicalDisplay};
use crate::screen::ScreenId;

/// The maker's code and the product code our driver writes into every EDID
/// (`MANUFACTURER` and `PRODUCT_CODE` of prostir-app/windows-drivers).
const OURS: Model = Model {
    maker: *b"PSR",
    product: 1,
};

/// How a monitor is connected (`DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`): the values that
/// decide something here.
const LVDS: i32 = 6;
const DISPLAYPORT_EMBEDDED: i32 = 11;
const UDI_EMBEDDED: i32 = 13;
const MIRACAST: i32 = 15;
const INDIRECT_VIRTUAL: i32 = 17;
const INTERNAL: i32 = i32::MIN;

/// An output as the display configuration names it: the adapter's LUID and the target
/// on it. Good until the desktop changes, never saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Target {
    pub adapter: AdapterId,
    pub id: u32,
}

/// An output that is on, as Windows describes it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub target: Target,
    /// How it is connected, as Windows numbers it.
    pub technology: i32,
    /// The device instance id of its adapter (`PCI\VEN_10DE&...\4&...`), where known.
    pub adapter: Option<String>,
    /// The monitor's device path; empty where Windows has no monitor for the output.
    pub path: String,
    /// What Windows calls the monitor (its EDID's name); may be empty.
    pub name: String,
    /// The name of its picture's source now (`\\.\DISPLAY1`).
    pub source: String,
    pub edid: Option<Vec<u8>>,
    /// Its place and size in pixels, and its scale.
    pub output: Output,
    pub primary: bool,
}

/// Where a path of the display configuration starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Its name (`\\.\DISPLAY1`); none where Windows no longer knows it.
    pub name: Option<String>,
    /// Its place in pixels, where the configuration says it.
    pub place: Option<(i32, i32)>,
}

/// Whether the display configuration, asked first, and the monitors, asked after it, are
/// of the same desktop: each path (`sources`) starts at a monitor that is where the
/// configuration has it, and each of `monitors` (name and place) is the start of a path,
/// or of several where they show the same picture.
fn same_desktop(sources: &[Source], monitors: &[(&str, (i32, i32))]) -> bool {
    let has_monitor = |s: &Source| {
        monitors.iter().any(|(name, place)| {
            s.name.as_deref() == Some(*name) && s.place.is_none_or(|at| at == *place)
        })
    };
    let has_path = |name: &str| sources.iter().any(|s| s.name.as_deref() == Some(name));
    sources.iter().all(has_monitor) && monitors.iter().all(|(name, _)| has_path(name))
}

/// What one look at the desktop found, as far as its parts must agree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// Where the paths of the display configuration start.
    pub sources: Vec<Source>,
    /// The names and places of the monitors.
    pub monitors: Vec<(String, (i32, i32))>,
    /// Whether Windows knew every path and monitor to its end.
    pub whole: bool,
}

/// What the looks at the desktop come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// All its parts agree.
    Settled,
    /// They do not, and the same way twice in a row: that is how this desktop is. A
    /// mirroring driver's invisible monitor, which `EnumDisplayMonitors` lists too, is
    /// the start of no path, for one.
    Odd(Look),
    /// It changed between the looks.
    Changing,
}

impl State {
    /// After the look `now`, `before` being the one before it.
    pub fn after(before: Option<&Look>, now: &Look) -> Self {
        let monitors: Vec<(&str, (i32, i32))> = now
            .monitors
            .iter()
            .map(|(name, place)| (name.as_str(), *place))
            .collect();
        if now.whole && same_desktop(&now.sources, &monitors) {
            Self::Settled
        } else if before == Some(now) {
            Self::Odd(now.clone())
        } else {
            Self::Changing
        }
    }
}

/// The model in a device path or instance id, for the log (`DELA0EC`, `VEN_10DE&...`):
/// what comes after it can hold a serial number.
pub fn model_in(device: &str) -> &str {
    device
        .trim_start_matches(r"\\?\")
        .split(['#', '\\'])
        .nth(1)
        .unwrap_or("unknown")
}

/// Whose an output is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A monitor our driver made, for this screen.
    Ours(ScreenId),
    /// Another program's virtual monitor.
    Virtual,
    /// A display of the PC; `builtin`: a laptop's own panel.
    Physical { builtin: bool },
}

/// An output, told apart from the others.
#[derive(Debug, Clone)]
pub struct Display {
    pub key: OutputKey,
    pub kind: Kind,
    pub target: Target,
    /// What people see it called.
    pub label: String,
    /// Maker, model and serial number as its EDID says them.
    pub edid: Option<String>,
    pub output: Output,
    /// Where it is on the desktop, in logical pixels.
    pub logical: Rect,
    pub primary: bool,
}

/// Every output that is on, in the order of their keys.
#[derive(Debug, Clone, Default)]
pub struct Desk(Vec<Display>);

/// The model of a monitor, as Windows names it (`DELA0EC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Model {
    maker: [u8; 3],
    product: u16,
}

/// What an EDID says of who the monitor is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    /// None where the maker's code is not three letters.
    model: Option<Model>,
    /// 0: it has none.
    serial: u32,
    /// Its name and serial number as text, where it has them.
    name: Option<String>,
    serial_text: Option<String>,
}

impl Desk {
    /// The outputs `seen`; `made`: those our driver said it made, and for which screen.
    pub fn new(seen: &[Seen], made: &HashMap<Target, ScreenId>) -> Self {
        let mut all: Vec<Display> = seen.iter().map(|s| Display::new(s, made)).collect();
        all.sort_by(|a, b| a.key.cmp(&b.key));
        let outputs: Vec<Output> = all.iter().map(|d| d.output).collect();
        let primary = all.iter().position(|d| d.primary).unwrap_or(0);
        for (display, at) in all.iter_mut().zip(pixels::to_logical(&outputs, primary)) {
            display.logical = at;
        }
        Self(all)
    }

    pub fn displays(&self) -> &[Display] {
        &self.0
    }

    /// All of them, for [`super::Desktop::outputs`].
    pub fn outputs(&self) -> Outputs {
        self.0
            .iter()
            .map(|d| {
                let Rect { x, y, w, h } = d.logical;
                let geometry = Geometry {
                    x,
                    y,
                    w,
                    h,
                    priority: d.primary.then_some(1),
                    enabled: true,
                    is_virtual: !matches!(d.kind, Kind::Physical { .. }),
                };
                (d.key.clone(), geometry)
            })
            .collect()
    }

    /// The PC's own, for [`super::Desktop::physical`]: external ones first.
    pub fn physical(&self) -> Vec<PhysicalDisplay> {
        let mut real: Vec<(bool, &Display)> = self
            .0
            .iter()
            .filter_map(|d| match d.kind {
                Kind::Physical { builtin } => Some((builtin, d)),
                Kind::Ours(_) | Kind::Virtual => None,
            })
            .collect();
        // Stable: those of a kind stay in the order of their keys.
        real.sort_by_key(|(builtin, _)| *builtin);
        real.into_iter()
            .enumerate()
            .map(|(i, (builtin, d))| PhysicalDisplay {
                key: d.key.clone(),
                label: d.label.clone(),
                edid: d.edid.clone(),
                builtin,
                size: u32::try_from(d.output.px.w)
                    .ok()
                    .zip(u32::try_from(d.output.px.h).ok()),
                default: i == 0,
            })
            .collect()
    }

    /// The point of the desktop in logical pixels that pixel (`x`, `y`) is at (the
    /// mouse, say); none off every output.
    pub fn logical_point(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        self.0
            .iter()
            .find_map(|d| pixels::logical_point(&d.output, d.logical, x, y))
    }
}

/// An adapter as the contract has it, of the halves of its LUID.
pub fn adapter_id(low: u32, high: i32) -> AdapterId {
    AdapterId(u64::from(high.cast_unsigned()) << 32 | u64::from(low))
}

/// FNV-1a of 32 bits: the same in every version, as saved keys need.
fn hash(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, &b| {
        (hash ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Whether these bytes are an EDID, as far as it is read here.
pub fn is_edid(bytes: &[u8]) -> bool {
    identity(bytes).is_some()
}

/// Reads an EDID's base block; none for what is not one.
fn identity(edid: &[u8]) -> Option<Identity> {
    const START: [u8; 8] = [0, 255, 255, 255, 255, 255, 255, 0];
    const NAME: u8 = 0xFC;
    const SERIAL: u8 = 0xFF;
    let base = edid.first_chunk::<128>()?;
    if !base.starts_with(&START) {
        return None;
    }
    // Four descriptors of 18 bytes; one that is text starts with 0, 0, 0, its tag, 0.
    let text = |tag: u8| {
        base[54..126]
            .as_chunks::<18>()
            .0
            .iter()
            .find(|d| d.starts_with(&[0, 0, 0, tag, 0]))
            .map(|d| {
                d[5..]
                    .iter()
                    .take_while(|&&b| b != b'\n')
                    .filter(|b| (0x20..0x7F).contains(*b))
                    .map(|&b| char::from(b))
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .filter(|t| !t.is_empty())
    };
    let (name, serial_text) = (text(NAME), text(SERIAL));
    // Three letters of five bits, `A` being 1.
    let packed = u16::from_be_bytes([base[8], base[9]]);
    let maker = [packed >> 10, packed >> 5, packed].map(|v| (v & 31) as u8);
    let product = u16::from_le_bytes([base[10], base[11]]);
    Some(Identity {
        model: maker.iter().all(|v| (1..=26).contains(v)).then(|| Model {
            maker: maker.map(|v| v + b'@'),
            product,
        }),
        serial: u32::from_le_bytes([base[12], base[13], base[14], base[15]]),
        name,
        serial_text,
    })
}

impl Identity {
    /// Maker, model and serial number, as far as it says them.
    fn text(&self) -> Option<String> {
        let model = self.model?;
        let mut said = format!("{} ", model.maker());
        match &self.name {
            Some(name) => said.push_str(name),
            None => {
                let _ = write!(said, "{:04X}", model.product);
            }
        }
        match (&self.serial_text, self.serial) {
            (Some(text), _) => {
                let _ = write!(said, " {text}");
            }
            (None, 0) => {}
            (None, number) => {
                let _ = write!(said, " {number}");
            }
        }
        Some(said)
    }
}

impl Model {
    fn maker(self) -> String {
        self.maker.iter().map(|&b| char::from(b)).collect()
    }
}

impl Display {
    fn new(seen: &Seen, made: &HashMap<Target, ScreenId>) -> Self {
        let id = seen.edid.as_deref().and_then(identity);
        let kind = kind(seen, id.as_ref(), made);
        let named = Some(seen.name.trim().to_owned()).filter(|n| !n.is_empty());
        let label = named
            .or_else(|| id.as_ref()?.name.clone())
            .unwrap_or_else(|| seen.source.trim_start_matches(r"\\.\").to_owned());
        Self {
            key: key(seen, kind),
            kind,
            target: seen.target,
            label,
            edid: id.as_ref().and_then(Identity::text),
            output: seen.output,
            logical: seen.output.px,
            primary: seen.primary,
        }
    }
}

/// Whose the output is. Ours by the driver's answer, else by the EDID it writes. Another
/// program's by its adapter: Windows lists a device that software made under `ROOT` or
/// `SWD`, a graphics card or a dock under the bus it is on; the connector says nothing,
/// as virtual display drivers choose it (HDMI, often).
fn kind(seen: &Seen, id: Option<&Identity>, made: &HashMap<Target, ScreenId>) -> Kind {
    if let Some(&screen) = made.get(&seen.target) {
        return Kind::Ours(screen);
    }
    if let Some(id) = id
        && id.model == Some(OURS)
        && id.serial != 0
    {
        return Kind::Ours(ScreenId::saved(id.serial));
    }
    let software = match seen.technology {
        INDIRECT_VIRTUAL => true,
        MIRACAST => false,
        _ => seen.adapter.as_deref().is_some_and(made_by_software),
    };
    if software {
        return Kind::Virtual;
    }
    Kind::Physical {
        builtin: matches!(
            seen.technology,
            INTERNAL | DISPLAYPORT_EMBEDDED | UDI_EMBEDDED | LVDS
        ),
    }
}

/// Whether the adapter with this device instance id is no hardware. Windows' own basic
/// driver is listed under `ROOT` too, and shows the PC's real display.
fn made_by_software(instance: &str) -> bool {
    let mut parts = instance.split('\\');
    let bus = parts.next().unwrap_or_default();
    let device = parts.next().unwrap_or_default();
    bus.eq_ignore_ascii_case("SWD")
        || bus.eq_ignore_ascii_case("ROOT") && !device.eq_ignore_ascii_case("BASICDISPLAY")
}

/// The key of an output (see the module).
fn key(seen: &Seen, kind: Kind) -> OutputKey {
    if let Kind::Ours(screen) = kind {
        return OutputKey::new(format!("{OURS}-{}", screen.number()));
    }
    let place = if seen.path.is_empty() {
        let adapter = seen
            .adapter
            .clone()
            .unwrap_or_else(|| seen.target.adapter.0.to_string());
        format!("{adapter}#{}", seen.target.id)
    } else {
        seen.path.clone()
    };
    // Windows does not tell the cases of a device path apart.
    let hash = hash(place.to_ascii_uppercase().as_bytes());
    OutputKey::new(format!("MON-{hash:08x}"))
}

impl std::fmt::Display for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{:04X}", self.maker(), self.product)
    }
}

#[cfg(test)]
mod tests {
    use prostir_proto::state::MAX_CONNECTOR;

    use super::super::windows_pixels::Dpi;
    use super::*;

    const PCI: &str = r"PCI\VEN_10DE&DEV_2684&SUBSYS_88E51043&REV_A1\4&2283F625&0&0019";
    const ROOT: &str = r"ROOT\DISPLAY\0000";

    /// A monitor's EDID, laid out as VESA's standard says (E-EDID 1.4, section 3): the
    /// maker as three letters of five bits, the numbers with the low byte first, text in
    /// 18-byte descriptors ended by a line feed.
    fn edid(maker: [u8; 2], product: u16, serial: u32, texts: &[(u8, &str)]) -> Vec<u8> {
        let mut e = vec![0; 128];
        e[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        e[8..10].copy_from_slice(&maker);
        e[10..12].copy_from_slice(&product.to_le_bytes());
        e[12..16].copy_from_slice(&serial.to_le_bytes());
        e[16..20].copy_from_slice(&[12, 34, 1, 4]);
        for (i, (tag, text)) in texts.iter().enumerate() {
            let d = &mut e[72 + 18 * i..][..18];
            d.fill(b' ');
            d[..5].copy_from_slice(&[0, 0, 0, *tag, 0]);
            d[5..5 + text.len()].copy_from_slice(text.as_bytes());
            if text.len() < 13 {
                d[5 + text.len()] = b'\n';
            }
        }
        e[127] = e.iter().fold(0u8, |s, b| s.wrapping_sub(*b));
        e
    }

    /// `DEL`: 4, 5 and 12, so 0b00100_00101_01100.
    const DEL: [u8; 2] = [0x10, 0xAC];
    /// `PSR`: 16, 19 and 18, so 0b10000_10011_10010.
    const PSR: [u8; 2] = [0x42, 0x72];

    fn dell(serial: u32, text: &str) -> Vec<u8> {
        edid(DEL, 0xA0EC, serial, &[(0xFF, text), (0xFC, "DELL U2720Q")])
    }

    fn target(id: u32) -> Target {
        Target {
            adapter: AdapterId(0x1_2345),
            id,
        }
    }

    /// The device path of the monitor on connector `uid`, as Windows writes it.
    fn path(model: &str, uid: u32) -> String {
        format!(
            r"\\?\DISPLAY#{model}#5&2b9f7d1&0&UID{uid}#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}"
        )
    }

    fn output(x: i32, y: i32, w: i32, h: i32, dpi: u32) -> Output {
        Output {
            px: Rect { x, y, w, h },
            dpi: Dpi::new(dpi).unwrap(),
        }
    }

    /// A Dell on the graphics card, the only output.
    fn seen() -> Seen {
        Seen {
            target: target(4353),
            technology: 10,
            adapter: Some(PCI.into()),
            path: path("DELA0EC", 4353),
            name: "DELL U2720Q".into(),
            source: r"\\.\DISPLAY1".into(),
            edid: Some(dell(810_635_348, "8XYZ123")),
            output: output(0, 0, 3840, 2160, 192),
            primary: true,
        }
    }

    /// A monitor of our driver, which says HDMI, for screen `serial`.
    fn ours(serial: u32) -> Seen {
        Seen {
            target: target(256),
            technology: 5,
            adapter: Some(ROOT.into()),
            path: path("PSR0001", 256),
            name: "Prostir-1".into(),
            edid: Some(edid(PSR, 1, serial, &[(0xFC, "Prostir-1")])),
            ..seen()
        }
    }

    fn one(seen: Seen) -> Display {
        desk(&[seen]).0.remove(0)
    }

    fn desk(seen: &[Seen]) -> Desk {
        Desk::new(seen, &HashMap::new())
    }

    fn key(seen: Seen) -> String {
        one(seen).key.to_string()
    }

    #[test]
    fn a_desktop_that_changed_between_the_calls_is_noticed() {
        let from = |name: &str, x| Source {
            name: Some(name.into()),
            place: Some((x, 0)),
        };
        let two = [from("1", 0), from("2", 1920)];
        let monitors = [("1", (0, 0)), ("2", (1920, 0))];
        assert!(same_desktop(&two, &monitors));
        assert!(same_desktop(&[], &[]));
        // One came, one went, one moved.
        assert!(!same_desktop(&two[..1], &monitors));
        assert!(!same_desktop(&two, &monitors[..1]));
        assert!(!same_desktop(&two, &[("1", (0, 0)), ("2", (2560, 0))]));
        // Two monitors with the same picture are one to the rest of Windows.
        let clones = [from("1", 0), from("1", 0)];
        assert!(same_desktop(&clones, &monitors[..1]));
        assert!(!same_desktop(&clones, &monitors));
        // A place not said decides nothing; a source gone does.
        let mut some = two;
        some[1].place = None;
        assert!(same_desktop(&some, &monitors));
        some[1].name = None;
        assert!(!same_desktop(&some, &monitors));
    }

    #[test]
    fn a_desktop_that_never_agrees_is_taken_at_the_second_look() {
        let look = |monitors: &[(&str, i32)], whole| Look {
            sources: vec![Source {
                name: Some("1".into()),
                place: Some((0, 0)),
            }],
            monitors: monitors
                .iter()
                .map(|&(name, x)| (name.into(), (x, 0)))
                .collect(),
            whole,
        };
        let good = look(&[("1", 0)], true);
        assert_eq!(State::after(None, &good), State::Settled);
        // An invisible monitor without a path, the same at the next look.
        let odd = look(&[("1", 0), ("mirror", 0)], true);
        assert_eq!(State::after(None, &odd), State::Changing);
        assert_eq!(State::after(Some(&odd), &odd), State::Odd(odd.clone()));
        // Another place, or one more monitor: it is changing still.
        let moved = look(&[("1", 0), ("mirror", 1920)], true);
        assert_eq!(State::after(Some(&odd), &moved), State::Changing);
        assert_eq!(State::after(Some(&good), &odd), State::Changing);
        // A path or monitor Windows no longer knew.
        let part = look(&[("1", 0)], false);
        assert_eq!(State::after(Some(&good), &part), State::Changing);
        assert_eq!(State::after(Some(&part), &part), State::Odd(part.clone()));
        // It agrees in the end, whatever was before.
        assert_eq!(State::after(Some(&odd), &good), State::Settled);
    }

    #[test]
    fn the_log_names_a_model_without_a_serial_number() {
        assert_eq!(model_in(&path("DELA0EC", 1)), "DELA0EC");
        assert_eq!(model_in(r"DISPLAY\DELA0EC\5&2B9F7D1&0&UID1"), "DELA0EC");
        assert_eq!(
            model_in(r"USB\VID_17E9&PID_6000\SERIAL42"),
            "VID_17E9&PID_6000"
        );
        assert_eq!(model_in("odd"), "unknown");
        assert_eq!(model_in(""), "unknown");
    }

    /// FNV-1a's published test vectors.
    #[test]
    fn the_hash_is_fnv_1a() {
        assert_eq!(hash(b""), 0x811c_9dc5);
        assert_eq!(hash(b"a"), 0xe40c_292c);
        assert_eq!(hash(b"foobar"), 0xbf9c_f968);
    }

    #[test]
    fn an_edid_says_who_the_monitor_is() {
        let id = identity(&dell(810_635_348, "8XYZ123")).unwrap();
        assert_eq!(id.model.unwrap().to_string(), "DELA0EC");
        assert_eq!(id.serial, 810_635_348);
        assert_eq!(id.name.as_deref(), Some("DELL U2720Q"));
        assert_eq!(id.serial_text.as_deref(), Some("8XYZ123"));
        // A name of all 13 letters has no line feed at its end.
        let id = identity(&edid(DEL, 1, 0, &[(0xFC, "ABCDEFGHIJKLM")])).unwrap();
        assert_eq!(id.name.as_deref(), Some("ABCDEFGHIJKLM"));
        assert_eq!(id.serial_text, None);
        // Not letters, not text, not an EDID.
        let id = identity(&edid([0, 0], 1, 0, &[(0xFC, "  ")])).unwrap();
        assert_eq!((id.model, id.name), (None, None));
        assert_eq!(identity(&dell(1, "1")[..127]), None);
        assert_eq!(identity(&[0; 128]), None);
        assert_eq!(identity(&[]), None);
        assert!(is_edid(&dell(1, "1")) && !is_edid(&[0; 128]));
    }

    #[test]
    fn keys_have_their_form_and_fit_the_protocol() {
        let k = key(seen());
        let parts: Vec<&str> = k.split('-').collect();
        assert_eq!(
            (parts.len(), parts[0], parts[1].len()),
            (2, "MON", 8),
            "{k}"
        );
        assert!(parts[1].bytes().all(|b| b.is_ascii_hexdigit()), "{k}");
        assert_eq!(key(ours(7)), "PSR0001-7");
        let longest = key(ours(u32::MAX));
        for k in [k, longest] {
            assert!(k.len() <= MAX_CONNECTOR && !k.contains(' '), "{k}");
        }
    }

    /// After a restart Windows gives other LUIDs, other source names and another order;
    /// the case of a device path means nothing to it.
    #[test]
    fn a_key_survives_a_restart() {
        let mut again = seen();
        again.target.adapter = AdapterId(0x9_9999);
        again.source = r"\\.\DISPLAY7".into();
        again.path = again.path.to_lowercase();
        again.output = output(-1920, 0, 1920, 1080, 96);
        assert_eq!(key(again), key(seen()));
        // Nor does what the EDID says, or whether it can be read.
        let silent = Seen {
            edid: None,
            ..seen()
        };
        assert_eq!(key(silent), key(seen()));
    }

    /// In another port the key is another one, and what the display says of itself is
    /// not: the core finds it by that.
    #[test]
    fn in_another_port_the_display_is_known_by_its_edid() {
        let moved = Seen {
            path: path("DELA0EC", 4354),
            ..seen()
        };
        assert_ne!(key(moved.clone()), key(seen()));
        assert_eq!(one(moved).edid, one(seen()).edid);
        assert_eq!(one(seen()).edid.as_deref(), Some("DEL DELL U2720Q 8XYZ123"));
    }

    /// The port's key is the same then; the core tells the two apart by this text.
    #[test]
    fn another_monitor_of_the_model_in_the_same_port_has_another_edid() {
        let other = Seen {
            edid: Some(dell(810_635_349, "8XYZ124")),
            ..seen()
        };
        assert_ne!(one(other).edid, one(seen()).edid);
    }

    #[test]
    fn monitors_with_the_same_edid_differ_by_their_ports() {
        let twin = Seen {
            target: target(4354),
            path: path("DELA0EC", 4354),
            output: output(3840, 0, 3840, 2160, 192),
            primary: false,
            ..seen()
        };
        let desk = desk(&[seen(), twin]);
        assert_eq!(desk.outputs().len(), 2);
        let physical = desk.physical();
        assert_eq!(physical[0].edid, physical[1].edid);
        assert_ne!(physical[0].key, physical[1].key);
    }

    #[test]
    fn a_monitor_without_a_serial_number_or_an_edid_has_a_key() {
        // Serial 0 is none: the model is all it says.
        let nameless = Seen {
            edid: Some(edid(DEL, 0xA0EC, 0, &[])),
            name: String::new(),
            ..seen()
        };
        let d = one(nameless);
        assert_eq!(d.edid.as_deref(), Some("DEL A0EC"));
        // The number, where there is no text.
        let numbered = Seen {
            edid: Some(edid(DEL, 0xA0EC, 42, &[])),
            ..seen()
        };
        assert_eq!(one(numbered).edid.as_deref(), Some("DEL A0EC 42"));

        let silent = |uid| Seen {
            edid: None,
            name: String::new(),
            path: path("Default_Monitor", uid),
            ..seen()
        };
        let d = one(silent(1));
        assert_eq!(d.edid, None);
        assert_eq!(d.label, "DISPLAY1");
        assert_eq!(key(silent(1)), key(silent(1)));
        assert_ne!(key(silent(1)), key(silent(2)));
    }

    /// Windows has no monitor for an output forced on: its adapter and target tell it.
    #[test]
    fn an_output_without_a_monitor_has_a_key() {
        let bare = |id| Seen {
            target: target(id),
            path: String::new(),
            edid: None,
            ..seen()
        };
        assert_ne!(key(bare(1)), key(bare(2)));
        let mut again = bare(1);
        again.target.adapter = AdapterId(5);
        assert_eq!(key(again), key(bare(1)));
    }

    #[test]
    fn our_monitors_are_known_by_the_driver_or_their_serial() {
        let d = one(ours(7));
        assert_eq!(d.kind, Kind::Ours(ScreenId::saved(7)));
        // As the driver's answer says, before Windows has the EDID.
        let early = Seen {
            edid: None,
            ..ours(7)
        };
        let made = HashMap::from([(target(256), ScreenId::saved(7))]);
        let d = Desk::new(std::slice::from_ref(&early), &made).0.remove(0);
        assert_eq!(d.kind, Kind::Ours(ScreenId::saved(7)));
        assert_eq!(d.key.as_str(), "PSR0001-7");
        // Without either it is a virtual one all the same, never the PC's.
        assert_eq!(one(early).kind, Kind::Virtual);
        assert_eq!(one(ours(0)).kind, Kind::Virtual);
        // Another product of the same code is not ours.
        let other = Seen {
            edid: Some(edid(PSR, 2, 7, &[])),
            ..ours(7)
        };
        assert_eq!(one(other).kind, Kind::Virtual);
    }

    /// Virtual display drivers are devices software made, whatever connector they say.
    #[test]
    fn foreign_virtual_monitors_are_told_by_their_adapter() {
        let on = |adapter: &str, technology| {
            one(Seen {
                adapter: Some(adapter.into()),
                technology,
                ..seen()
            })
            .kind
        };
        const PC: Kind = Kind::Physical { builtin: false };
        assert_eq!(on(ROOT, 5), Kind::Virtual);
        assert_eq!(on(r"root\display\0003", 16), Kind::Virtual);
        assert_eq!(on(r"SWD\REMOTEDISPLAYENUM\X", 5), Kind::Virtual);
        assert_eq!(on(PCI, 17), Kind::Virtual);
        // Real ones: a card, a USB dock, a virtual machine's screen, Windows' own basic
        // driver (a root device too), a television over Miracast.
        assert_eq!(on(PCI, 5), PC);
        assert_eq!(on(r"USB\VID_17E9&PID_6000\A", 16), PC);
        assert_eq!(on(r"VMBUS\{DA0A7802}\5&1", 0), PC);
        assert_eq!(on(r"ROOT\BASICDISPLAY\0000", -1), PC);
        assert_eq!(on(r"SWD\X\Y", 15), PC);
        // A device whose name only begins like that.
        assert_eq!(on(r"ROOTS\X\Y", 5), PC);
        // Not known: shown rather than lost.
        let unknown = Seen {
            adapter: None,
            ..seen()
        };
        assert_eq!(one(unknown).kind, PC);
    }

    #[test]
    fn a_laptops_panel_is_built_in() {
        for technology in [6, 11, 13, i32::MIN] {
            let d = one(Seen {
                technology,
                ..seen()
            });
            assert_eq!(d.kind, Kind::Physical { builtin: true }, "{technology}");
        }
    }

    /// A laptop with a panel at 200 %, a monitor of ours and a foreign virtual one.
    fn laptop() -> Desk {
        let panel = Seen {
            technology: i32::MIN,
            target: target(1),
            path: path("BOE0A1B", 1),
            name: String::new(),
            source: r"\\.\DISPLAY1".into(),
            edid: Some(edid([0x09, 0xE5], 0x0A1B, 0, &[])),
            output: output(0, 0, 3840, 2160, 192),
            ..seen()
        };
        let dell = Seen {
            output: output(3840, 0, 3840, 2160, 144),
            primary: false,
            ..seen()
        };
        let prostir = Seen {
            output: output(-2560, 0, 2560, 1440, 96),
            primary: false,
            ..ours(3)
        };
        let foreign = Seen {
            target: target(9),
            adapter: Some(ROOT.into()),
            path: path("MTT1337", 9),
            edid: Some(edid([0x36, 0x94], 0x1337, 1, &[])),
            output: output(0, 2160, 1920, 1080, 96),
            primary: false,
            ..seen()
        };
        desk(&[panel, dell, prostir, foreign])
    }

    #[test]
    fn the_core_hears_of_every_output_in_logical_pixels() {
        let desk = laptop();
        // Each with what the display configuration calls it, for the calls to come.
        for d in desk.displays() {
            let ours = d.key.as_str() == "PSR0001-3";
            assert_eq!(d.target == target(256), ours, "{}", d.key);
        }
        let outputs = desk.outputs();
        assert_eq!(outputs.len(), 4);
        let at = |id: u32| {
            let on = |d: &&Display| d.target == target(id);
            let g = &outputs[&desk.displays().iter().find(on).unwrap().key];
            (g.x, g.y, g.w, g.h, g.priority, g.is_virtual)
        };
        assert_eq!(at(1), (0, 0, 1920, 1080, Some(1), false));
        assert_eq!(at(4353), (1920, 0, 2560, 1440, None, false));
        assert_eq!(at(256), (-2560, 0, 2560, 1440, None, true));
        assert_eq!(at(9), (0, 1080, 1920, 1080, None, true));
        assert!(outputs.values().all(|g| g.enabled));
    }

    #[test]
    fn the_pcs_displays_are_the_external_ones_then_the_panel() {
        let physical = laptop().physical();
        let said: Vec<_> = physical
            .iter()
            .map(|p| (p.label.as_str(), p.builtin, p.size, p.default))
            .collect();
        assert_eq!(
            said,
            [
                ("DELL U2720Q", false, Some((3840, 2160)), true),
                ("DISPLAY1", true, Some((3840, 2160)), false),
            ]
        );
        assert!(desk(&[]).physical().is_empty());
    }

    #[test]
    fn the_mouse_is_found_on_its_output() {
        let desk = laptop();
        assert_eq!(desk.logical_point(100, 100), Some((50, 50)));
        // On the display at 150 %.
        assert_eq!(desk.logical_point(3840 + 150, 300), Some((2020, 200)));
        assert_eq!(desk.logical_point(-2560, 1439), Some((-2560, 1439)));
        assert_eq!(desk.logical_point(-2561, 0), None);
    }

    #[test]
    fn an_adapters_luid_is_one_number() {
        assert_eq!(adapter_id(0x1_2345, 0), AdapterId(0x1_2345));
        assert_eq!(adapter_id(0, 1), AdapterId(1 << 32));
        assert_eq!(adapter_id(u32::MAX, -1), AdapterId(u64::MAX));
    }
}

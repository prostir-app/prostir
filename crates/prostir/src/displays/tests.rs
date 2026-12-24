use super::parts::within_limit;
use super::physical::{least_recently_seen, match_physical, name_apart, unique_edid};
use super::*;

/// Two displays of the PC of one model are told apart by their connectors; one alone
/// goes by its model, one known by its connector by that.
#[test]
fn displays_of_one_model_are_told_apart() {
    assert_eq!(
        name_apart("DELL U2720Q", "DP-1", true),
        "DELL U2720Q (DP-1)"
    );
    assert_eq!(name_apart("DELL U2720Q", "DP-1", false), "DELL U2720Q");
    assert_eq!(name_apart("HDMI-A-1", "HDMI-A-1", true), "HDMI-A-1");
}

/// The streams go in the codec chosen only where every headset decodes it, and in
/// H.264 otherwise; without a headset, as chosen.
#[test]
fn the_codec_is_one_every_headset_decodes() {
    let decoder = |codec| state::Decoder {
        codec,
        max_w: 4096,
        max_h: 4096,
    };
    let both = state::HeadsetCaps {
        decoders: vec![decoder(0), decoder(1)],
        ..state::HeadsetCaps::default()
    };
    let h264 = state::HeadsetCaps {
        decoders: vec![decoder(0)],
        ..state::HeadsetCaps::default()
    };
    assert_eq!(Displays::codec_for(Codec::H265, &[]), Codec::H265);
    assert_eq!(
        Displays::codec_for(Codec::H265, std::slice::from_ref(&both)),
        Codec::H265
    );
    assert_eq!(
        Displays::codec_for(Codec::H265, &[both.clone(), h264.clone()]),
        Codec::H264
    );
    assert_eq!(Displays::codec_for(Codec::H264, &[both, h264]), Codec::H264);
}

/// Over USB, while the quality is not chosen, large monitors stream at 60 Mbit/s;
/// a quality chosen holds for every monitor, and over Wi-Fi nothing changes.
#[test]
fn large_monitors_over_usb_while_the_quality_is_not_chosen() {
    let default = Settings::default();
    assert_eq!(Displays::large_kbps_for(true, &default), Some(60_000));
    assert_eq!(Displays::large_kbps_for(false, &default), None);
    let chosen = Settings {
        bitrate: 30,
        bitrate_chosen: true,
        ..Settings::default()
    };
    assert_eq!(Displays::large_kbps_for(true, &chosen), None);
    let more = Settings {
        bitrate: 80,
        bitrate_chosen: false,
        ..Settings::default()
    };
    assert_eq!(Displays::large_kbps_for(true, &more), None, "not less");
}

/// The rows go bottom first only when every headset with a session asks for it.
#[test]
fn rows_bottom_first_only_for_all() {
    let rows_up = state::HeadsetCaps {
        features: vec![state::caps::headset::ROWS_UP],
        ..state::HeadsetCaps::default()
    };
    let plain = state::HeadsetCaps::default();
    assert!(Displays::rows_up_for(std::slice::from_ref(&rows_up)));
    assert!(!Displays::rows_up_for(&[rows_up, plain.clone()]));
    assert!(!Displays::rows_up_for(&[plain]));
    assert!(!Displays::rows_up_for(&[]));
}

/// A display of the PC is known by its EDID wherever it is plugged in; one that says
/// nothing, or the same as another, by its connector; another display in the same
/// connector is another display.
#[test]
fn displays_of_the_pc_are_known_by_edid_else_by_connector() {
    let id = ScreenId::saved;
    let display = |connector: &str, edid: Option<&str>| PhysicalDisplay {
        key: OutputKey::new(connector),
        label: connector.into(),
        edid: edid.map(Into::into),
        builtin: false,
        size: None,
        default: false,
    };
    let key = |edid: Option<&str>, connector: &str| PhysicalKey {
        edid: edid.map(Into::into),
        connector: connector.into(),
    };
    let known = [
        (id(100), key(Some("BOE 1"), "eDP-1")),
        (id(101), key(Some("DEL 7"), "HDMI-A-1")),
        (id(102), key(None, "DP-2")),
    ];
    // The Dell moved to DP-1; a display without EDID on DP-2; another one in
    // HDMI-A-1.
    let seen = [
        display("eDP-1", Some("BOE 1")),
        display("DP-1", Some("DEL 7")),
        display("DP-2", None),
        display("HDMI-A-1", Some("LG 3")),
    ];
    assert_eq!(
        match_physical(&known, &seen),
        [Some(id(100)), Some(id(101)), Some(id(102)), None]
    );
    // Two of the same model and serial: by connector, and none of them is the one
    // known by that EDID.
    let twins = [
        display("DP-1", Some("DEL 7")),
        display("DP-2", Some("DEL 7")),
    ];
    assert_eq!(match_physical(&known, &twins), [None, Some(id(102))]);
    // Each known display matches once.
    let two_on_dp2 = [display("DP-2", None), display("DP-2", None)];
    assert_eq!(match_physical(&known, &two_on_dp2), [Some(id(102)), None]);
    // The one known by its connector says its EDID now: still that one (and
    // `sync_physical` keeps the EDID from now on).
    let says = [display("DP-2", Some("SAM 9"))];
    assert_eq!(match_physical(&known, &says), [Some(id(102))]);
    assert_eq!(unique_edid(&says[0], &says), Some("SAM 9"));
}

/// The same on Windows, with the keys and texts its outputs get there: the number a
/// display keeps is what its place and whether it is shown hang on.
#[test]
fn displays_of_a_windows_pc_keep_their_numbers() {
    use std::collections::HashMap;

    use crate::platform::AdapterId;
    use crate::platform::windows_displays::{Desk, Seen, Target};
    use crate::platform::windows_pixels::{Dpi, Output, Rect};

    // The monitor on `port`, a Dell (`DEL`, A0EC) with this serial number in its EDID,
    // or with an EDID that cannot be read.
    let monitor = |port: u32, serial: Option<u32>| Seen {
        target: Target {
            adapter: AdapterId(1),
            id: port,
        },
        technology: 10,
        adapter: Some(r"PCI\VEN_10DE&DEV_2684\4&2283F625&0&0019".into()),
        path: format!(r"\\?\DISPLAY#DELA0EC#5&2b9f7d1&0&UID{port}#{{e6f07b5f}}"),
        name: "DELL U2720Q".into(),
        source: r"\\.\DISPLAY1".into(),
        edid: serial.map(|serial| {
            let mut edid = vec![0, 255, 255, 255, 255, 255, 255, 0, 0x10, 0xAC, 0xEC, 0xA0];
            edid.extend(serial.to_le_bytes());
            edid.resize(128, 0);
            edid
        }),
        output: Output {
            px: Rect {
                x: 0,
                y: 0,
                w: 3840,
                h: 2160,
            },
            dpi: Dpi::NORMAL,
        },
        primary: false,
    };
    let list = |seen: &[Seen]| Desk::new(seen, &HashMap::new()).physical();
    // What is saved of the displays `seen`, numbered from 100, as `found_physical` does.
    let saved = |seen: &[PhysicalDisplay]| -> Vec<(ScreenId, PhysicalKey)> {
        let key = |d: &PhysicalDisplay| PhysicalKey {
            edid: unique_edid(d, seen).map(Into::into),
            connector: d.key.to_string(),
        };
        (100..)
            .map(ScreenId::saved)
            .zip(seen.iter().map(key))
            .collect()
    };
    let first = Some(ScreenId::saved(100));

    // Its EDID can be read only later.
    let silent = saved(&list(&[monitor(1, None)]));
    let now = list(&[monitor(1, Some(7))]);
    assert_eq!(match_physical(&silent, &now), [first]);
    assert!(unique_edid(&now[0], &now).is_some(), "kept from now on");
    // Another one of the model in the same port.
    let known = saved(&now);
    assert_eq!(
        match_physical(&known, &list(&[monitor(1, Some(8))])),
        [None]
    );
    // The same one in another port.
    let moved = list(&[monitor(2, Some(7))]);
    assert_ne!(moved[0].key, now[0].key);
    assert_eq!(match_physical(&known, &moved), [first]);
    // Twins, listed in either order, with nothing but their ports to tell them by.
    let twins = [monitor(1, Some(7)), monitor(2, Some(7))];
    let known = saved(&list(&twins));
    let [a, b] = twins;
    let again = list(&[b, a]);
    let found = match_physical(&known, &again);
    for (display, id) in again.iter().zip(found) {
        let (was, _) = known
            .iter()
            .find(|(_, k)| k.connector == display.key.as_str())
            .unwrap();
        assert_eq!(id, Some(*was));
    }
}

/// Of the displays of the PC not connected, the 8 seen last stay; the others
/// (the oldest, and those never dated) are forgotten.
#[test]
fn displays_of_the_pc_long_absent_are_forgotten() {
    let id = ScreenId::saved;
    let absent: Vec<(ScreenId, u64)> = (0..12).map(|n| (id(100 + n), 1000 + n as u64)).collect();
    let mut gone = least_recently_seen(absent.clone(), ABSENT_KEPT);
    gone.sort();
    assert_eq!(gone, [id(100), id(101), id(102), id(103)]);
    assert!(least_recently_seen(absent[..8].to_vec(), ABSENT_KEPT).is_empty());
    let undated = vec![(id(1), 0), (id(2), 5)];
    assert_eq!(least_recently_seen(undated, 1), [id(1)]);
}

/// `Displays` never holds more than it may: absent displays of the PC are left out
/// first, so the part always goes out (it failed to encode before, ending every
/// session).
#[test]
fn the_list_of_displays_always_fits() {
    use prostir_proto::state::{Display, DisplayKind, DisplayState, Mode};
    let display = |n: u32, state: DisplayState| Display {
        id: state::DisplayId(n),
        kind: DisplayKind::Virtual,
        name: format!("Prostir-{n}"),
        mode: Mode::new(640, 360),
        desk: None,
        state,
    };
    let mut list: Vec<Display> = (0..10).map(|n| display(n, DisplayState::Running)).collect();
    list.extend((10..40).map(|n| display(n, DisplayState::Absent)));
    let kept = within_limit(list);
    assert_eq!(kept.len(), state::MAX_DISPLAYS);
    assert_eq!(
        kept.iter()
            .filter(|d| d.state == DisplayState::Running)
            .count(),
        10,
        "every running one stays"
    );
    let part = state::Displays {
        displays: kept,
        primary: None,
        arranged: 0,
    };
    assert!(prostir_proto::wire::encode(&part).is_ok());
    let many: Vec<Display> = (0..40).map(|n| display(n, DisplayState::Running)).collect();
    assert_eq!(within_limit(many).len(), state::MAX_DISPLAYS);
}

/// Every monitor is in the rows once, in the first place listed: an order made
/// from them never repeats one (or grows past what a message holds).
#[test]
fn rows_list_each_monitor_once() {
    const MIRROR: u8 = 100;
    let at = |id, center| desk::Entry {
        id,
        center: Some(center),
        middle: None,
    };
    let rows = vec![
        vec![at(0, -100), at(0, 0), at(MIRROR, 50)],
        vec![at(1, 10), at(0, 20), at(9, 30)],
    ];
    let monitor = |id| id < 3;
    let kept = rows_in_step(&rows, &[2, 0, 1, 2], monitor, |id| id == MIRROR);
    let ids: Vec<Vec<u8>> = kept
        .iter()
        .map(|r| r.iter().map(|e| e.id).collect())
        .collect();
    assert_eq!(ids, vec![vec![0, MIRROR], vec![1, 2]]);
    assert_eq!(kept[0][0], at(0, -100), "the first place counts");
    let many = vec![vec![at(0, 0); 16]];
    let kept = rows_in_step(&many, &[0, 1], monitor, |_| false);
    assert_eq!(kept[0].iter().map(|e| e.id).collect::<Vec<_>>(), vec![0, 1]);
}

/// The headset's choice in Auto where the desktop does not give that size the scale:
/// the nearest it gives, the larger of two as near; as asked where it gives it.
#[test]
fn auto_takes_the_nearest_scale_the_desktop_gives() {
    use super::arrange::nearest_scale;
    let offered = [100, 125, 150, 175, 200];
    // Hyprland and 2560x1440: whole logical pixels only.
    let hyprland = |p: u16| matches!(p, 100 | 125 | 200);
    assert_eq!(nearest_scale(150, &offered, hyprland), Some(125));
    assert_eq!(nearest_scale(175, &offered, hyprland), Some(200));
    // 1366x768 on Hyprland gives 100 % and 200 %: 125 % is nearer 100 %.
    let laptop = |p: u16| matches!(p, 100 | 200);
    assert_eq!(nearest_scale(125, &offered, laptop), Some(100));
    assert_eq!(
        nearest_scale(150, &offered, laptop),
        Some(200),
        "as near: larger"
    );
    assert_eq!(nearest_scale(125, &offered, hyprland), Some(125));
    let up_to_150 = |p: u16| p <= 150;
    assert_eq!(nearest_scale(200, &offered, up_to_150), Some(150));
    assert_eq!(nearest_scale(150, &offered, |_| false), None);
}

/// Displays with no desktop, with one monitor of 640x360 at `percent`, and what a
/// headset of theirs is sent.
fn with_monitor(percent: u16) -> (Displays, ScreenId, Arc<crate::outbox::Outbox>) {
    let (events, _told) = crate::events::channel();
    let mut displays = Displays::idle(&events);
    let id = ScreenId::saved(1);
    let spec = MonitorSpec {
        width: 640,
        height: 360,
        scale: f64::from(percent) / 100.0,
    };
    let screen = Screen::starting(id, 1, ScreenKind::Virtual { spec });
    displays.screens.insert(id, screen);
    let outbox = Arc::new(crate::outbox::Outbox::default());
    let route = crate::router::Route {
        tx: Arc::clone(&outbox),
        headset: state::HeadsetCaps::default(),
        worn: true,
        published: std::collections::BTreeSet::new(),
    };
    let routes = displays.router.routes().with(1, route);
    displays.router.set_routes(Arc::new(routes));
    (displays, id, outbox)
}

/// A scale refused, as the worker says it, for a monitor asked to have 150 %.
fn refused(id: ScreenId, percent: u16, why: Option<&str>) -> Done {
    Done::ScaleRefused {
        id,
        asked: 150,
        percent,
        known: true,
        why: why.map(str::to_owned),
    }
}

/// What the headsets hear of a scale refused for monitor 1 for the reason `why`.
fn for_monitor(why: &str) -> String {
    let texts = [("number", 1.into()), ("why", why.into())];
    crate::i18n::f("pc-displays-scale-refused", &texts)
}

/// The details of the problems in `outbox`, each about `id`.
fn problems(outbox: &crate::outbox::Outbox, id: ScreenId) -> Vec<String> {
    let of = |m: &HostMsg| match m {
        HostMsg::Problem {
            error,
            detail,
            display,
        } => {
            assert_eq!(*error, state::ErrorCode::DESKTOP);
            assert_eq!(*display, Some(id.wire()));
            Some(detail.clone())
        }
        _ => None,
    };
    outbox.sent().iter().filter_map(of).collect()
}

/// A scale the desktop refused: the monitor has the one the desktop says, and the person
/// hears the desktop's reason, once.
#[test]
fn a_refused_scale_is_said_once_and_the_real_one_taken() {
    let (mut displays, id, outbox) = with_monitor(150);
    let news = displays.desk_done(refused(id, 125, Some("Too large.")), &mut || id);
    assert!(matches!(news, DeskNews::Rescaled), "kept for next time");
    let spec = displays.screens[&id].kind.spec().unwrap();
    assert_eq!(spec.percent(), 125);
    assert_eq!(problems(&outbox, id), [for_monitor("Too large.")]);
}

/// With no reason from the desktop, the text says what was asked for and what there is.
#[test]
fn a_refused_scale_without_a_reason_has_a_text_of_its_own() {
    let (mut displays, id, outbox) = with_monitor(150);
    displays.desk_done(refused(id, 100, None), &mut || id);
    let said = problems(&outbox, id);
    let number = ("number", 1.into());
    let numbers = [number.clone(), ("scale", 150.into()), ("now", 100.into())];
    let text = crate::i18n::f("pc-displays-scale-not-changed", &numbers);
    assert_eq!(said, [text]);
    assert!(
        said[0].contains("150") && said[0].contains("100"),
        "{said:?}"
    );
}

/// Where the desktop did not say what the monitor has either, the text claims no scale.
#[test]
fn a_scale_not_known_is_not_claimed() {
    let (mut displays, id, outbox) = with_monitor(150);
    let mut done = refused(id, 100, None);
    if let Done::ScaleRefused { known, .. } = &mut done {
        *known = false;
    }
    displays.desk_done(done, &mut || id);
    assert_eq!(displays.screens[&id].kind.spec().unwrap().percent(), 100);
    let said = problems(&outbox, id);
    let asked = [("number", 1.into()), ("scale", 150.into())];
    let text = crate::i18n::f("pc-displays-scale-not-changed-now-unknown", &asked);
    assert_eq!(said, [text]);
    assert!(!said[0].contains("100"), "{said:?}");
}

/// Another scale chosen before the refusal came stands: the worker gives it next.
#[test]
fn a_scale_chosen_since_stands_when_the_one_before_is_refused() {
    let (mut displays, id, outbox) = with_monitor(200);
    displays.desk_done(refused(id, 100, Some("No.")), &mut || id);
    let spec = displays.screens[&id].kind.spec().unwrap();
    assert_eq!(spec.percent(), 200);
    assert_eq!(problems(&outbox, id), [for_monitor("No.")]);
}

/// A headset that says where it looks (`caps::headset::GAZE`).
fn gazing() -> state::HeadsetCaps {
    state::HeadsetCaps {
        features: vec![state::caps::headset::GAZE],
        ..state::HeadsetCaps::default()
    }
}

/// Displays with no desktop (and the control loop's end of their events, kept while
/// they are), whose router has two streams with a frame gate each.
type Gated = (
    Displays,
    std::sync::mpsc::Receiver<crate::events::Event>,
    [(ScreenId, Arc<crate::encoder::Gate>); 2],
);

fn gated() -> Gated {
    let (events, rx) = crate::events::channel();
    let displays = Displays::idle(&events);
    let gates = [0, 1].map(|n| {
        let s = ScreenId::from_wire(state::DisplayId(n));
        displays
            .router
            .add_stream(s, Codec::H264, format!("Prostir-{n}"));
        let gate = Arc::new(crate::encoder::Gate::default());
        displays.router.set_gate(s, Arc::clone(&gate));
        (s, gate)
    });
    (displays, rx, gates)
}

/// The stream looked at gets every frame, the other half; looking at the other one
/// gives it every frame at once and keeps them for the first for 2 s. The control
/// loop decides it and the router sets the gates; none of it opens a gate (a
/// keyframe's frame would), asks for a keyframe or sends the headset anything.
#[test]
fn the_gaze_sets_the_frame_gates() {
    use crate::encoder::{Gate, Level};

    let (mut displays, _events, [(a, gate_a), (b, gate_b)]) = gated();
    displays.levels_attach(1, &gazing(), true);
    let outbox = Arc::new(crate::outbox::Outbox::default());
    let route = crate::router::Route {
        tx: Arc::clone(&outbox),
        headset: gazing(),
        worn: true,
        published: std::collections::BTreeSet::new(),
    };
    displays.set_routes(Routes::new([(1, route)].into()));
    assert_eq!(
        (gate_a.level(), gate_b.level()),
        (Level::Full, Level::Full),
        "nothing said of the gaze yet"
    );
    displays.levels_gaze(1, Some(a));
    assert_eq!((gate_a.level(), gate_b.level()), (Level::Full, Level::Side));
    assert_eq!(displays.levels_due(), None);
    displays.levels_gaze(1, Some(b));
    assert_eq!(
        (gate_a.level(), gate_b.level()),
        (Level::Full, Level::Full),
        "up at once, down later"
    );
    let due = displays.levels_due().expect("the first comes down");
    assert!(due > Instant::now() + Duration::from_millis(1900));
    displays.levels_follow();
    assert_eq!(gate_a.level(), Level::Full, "not yet");
    assert!(!gate_a.is_open() && !gate_b.is_open());
    assert!(outbox.sent().is_empty(), "nothing to the headset");
    // A new encoder's gate starts at the stream's level, without the control loop.
    let again = Arc::new(Gate::default());
    again.set_level(Level::Side);
    displays.levels_gaze(1, None);
    displays.router.set_gate(a, Arc::clone(&again));
    assert_eq!(again.level(), Level::Full, "the gaze left it a moment ago");
}

/// "Focus" in every headset: 5 frames a second for the streams nobody looks at; a
/// headset without the gaze, or one taken off and put on again, sees everything; the
/// active monitor gets every frame.
#[test]
fn focus_and_headsets_that_do_not_say_where_they_look() {
    use crate::encoder::Level;

    let (mut displays, _events, [(a, gate_a), (b, gate_b)]) = gated();
    displays.levels_attach(1, &gazing(), true);
    displays.levels_headset(1, true, true);
    displays.levels_gaze(1, Some(a));
    assert_eq!(
        (gate_a.level(), gate_b.level()),
        (Level::Full, Level::Glance)
    );
    assert_eq!(gate_b.fps_mhz(), 5_000);
    displays.levels_attach(2, &state::HeadsetCaps::default(), true);
    assert_eq!(gate_b.level(), Level::Full, "a headset without the gaze");
    displays.levels_headset(2, false, false);
    assert_eq!(
        gate_b.level(),
        Level::Glance,
        "taken off, it counts for nothing"
    );
    displays.levels_detach(2);
    displays.levels_headset(1, false, true);
    displays.levels_headset(1, true, true);
    assert_eq!(
        gate_b.level(),
        Level::Full,
        "put on again: its gaze is not known"
    );
    displays.levels_gaze(1, Some(a));
    assert_eq!(gate_b.level(), Level::Glance);
    displays.levels_active(Some(b));
    assert_eq!(gate_b.level(), Level::Full);
}

/// A sound thread that panicked is started again once, and what it made is forgotten:
/// the sound it sent to the headset is off. The second time it stays down.
#[test]
fn a_sound_thread_that_panics_is_started_again_once() {
    use crate::platform::sound::{OutputDevice, Route};
    let (events, _told) = crate::events::channel();
    let mut displays = Displays::idle(&events);
    let started = std::cell::Cell::new(0);
    let start = || {
        started.set(started.get() + 1);
        Some(Sound::idle())
    };
    displays.audio = Some((Route::HeadsetOnly, OutputDevice("Prostir".into())));
    displays.sound_broke(start);
    assert_eq!(started.get(), 1, "started again");
    assert_eq!(
        displays.sound_status().route,
        None,
        "its sound went with it"
    );
    displays.sound_broke(start);
    assert_eq!(started.get(), 1, "not a second time");
}

/// The end of an earlier displays' sound watcher is no news of this one's: only its own
/// watcher's end, not asked for, uses up the one restart.
#[test]
fn a_stale_sound_watcher_end_is_ignored() {
    let (events, _told) = crate::events::channel();
    let mut displays = Displays::idle(&events);
    // No sound wanted: no watcher starts, so no `pactl` either.
    displays.streaming = false;
    let own = displays.generation();
    displays.sound_watch_ended(own + 1, false);
    assert!(
        !displays.sound_watch_restarted,
        "an earlier displays' watcher"
    );
    displays.sound_watch_ended(own, true);
    assert!(!displays.sound_watch_restarted, "ended as asked");
    displays.sound_watch_ended(own, false);
    assert!(displays.sound_watch_restarted, "its own, started again");
}

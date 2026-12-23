//! The door from the core to the operating system: the core (`main.rs`, `session/`,
//! `listen.rs`, `displays/`, `worker/`, `layout.rs`, `encoder.rs`, `pairing.rs`, `outbox.rs`,
//! `usage.rs`, `i18n.rs`) reaches the desktop, the sound system and the user's files
//! only through this module. What the platform's threads see (the tray's items, a
//! signal to quit) goes to the control loop as events (`crate::events`).
//!
//! The desktop is a contract (`contract.rs`): the traits [`Desktop`], [`Output`],
//! [`Windows`], [`Pointer`], [`CursorSource`] and [`Injector`] (virtual input), and the
//! data that says what differs ([`DesktopCaps`], [`FrameSource`], [`OutputHealth`],
//! [`OutputKey`]). It has an
//! implementation per desktop, picked once when a session starts ([`connect`]), and
//! the core holds it as a `Box<dyn Desktop>`. Everything else of the platform has one
//! implementation per build: each operating system has a module of its own (`linux/`,
//! picked with `cfg`), and the core never names it.
//!
//! What the core asks of the operating system is one trait, [`Os`] (`os.rs`), which
//! `linux::Os`, `windows::Os` and `fake::Os` implement, so every build checks every
//! signature. The core calls it through the functions here (see `doors!`), which are
//! made for the implementation built (`Here`): `platform::hostname()`. The groups not
//! in the trait yet (`connect`, `autostart`, `notifications`, `dialogs`, `local_api`
//! and `watcher`) are public items of the operating system's module, re-exported here.
//!
//! # A new operating system (Windows)
//!
//! `platform/windows/` is selected below next to `linux`; it implements [`Os`] and
//! provides the other items `linux/mod.rs` exports, with the same names and signatures
//! (a skeleton for now, whose parts do nothing yet):
//!
//! - `connect`: the desktop, as a [`Desktop`] with its [`Output`]s, [`Windows`] and
//!   [`Pointer`]: making and removing virtual monitors, showing the PC's own displays,
//!   placing them, the primary output, and the frame source for the encoder
//!   ([`FrameSource`]: GStreamer source elements, or an `appsrc` named `src` that
//!   [`Output::attach`] feeds). How the contract says what Windows does differently is
//!   in `contract.rs`.
//! - `audio`: `AudioOut` (PC sound to the headset, as a default output device while it
//!   exists: its `route` and the `device` it is captured from), `MicIn` (the headset
//!   microphone as the default input: `push`, `set_recording`), `SinkVolume` (the
//!   level of the headset's device: `open`, `set`, `level`, `outdated`; none of them
//!   waits for the sound system), `watch` (a `Watcher` that sends the sound system's
//!   changes as events, without polling), `prepare` (finds out at start, off the
//!   control loop, whether the volume can be shared), `restore_after_crash`. The
//!   types they share are in `sound.rs`.
//! - `sound_source::Watcher` (`start`, `output`): the output whose window plays sound.
//! - `notifications::watch`: the PC's desktop notifications, as text.
//! - `tray`: `spawn`, `Handle`, `set_status`, `set_battery`, `set_settings`,
//!   `set_pairing`; the tray menu also turns autostart on and off.
//! - `autostart`: `available`, `enabled`, `set` (starting with the session), `first_start`
//!   (on by default), `refresh`,
//!   `quit_until_login`, `start_service`, `socket_waits` (what holds the sockets
//!   while Prostir sleeps, where the system does: systemd's socket on Linux).
//! - The local API's transport (`local_api` on Linux: D-Bus): `serve`, and a
//!   `Client` for `prostir ctl`.
//! - `dialogs`: `ask_code` (the pairing code typed on the PC), `notify`,
//!   `notify_and_wait` and `notify_within` (desktop notifications), `notice` (a notification with
//!   buttons, as a `Notice`: `wait` for news, then `check` what was said; the
//!   watcher sleeps on its descriptor where it has one).
//! - System: `config_home`, `single_instance` (a `Lock`, with `runs_already` and
//!   `held_by` for who holds it) and `watcher`, `clean_up_after_crash`,
//!   `give_memory_back`, `hostname`, `local_addresses`, `screenshot_path`,
//!   `import_session_environment`, `end_now`. The private runtime dir, and running a
//!   program with a time limit, stay inside the platform.
//! - Processes: `on_quit_request` (the system asks the program to quit: signals on
//!   Linux), `launch_context` (who started this process, for a bare `prostir` at
//!   login), `wake_watcher` (the sleeping watcher opens the window), `start_detached`
//!   (a program apart from this terminal).
//! - `sockets` (`Sockets`, `take`, `open`, `hung_up`, and `waker` with
//!   `connection_or_wake` for the listening thread and `hang_up_or_wake` for a
//!   connection waiting for a code typed in the settings window): the sockets passed
//!   from outside or opened here. Windows passes inherited sockets in
//!   `PROSTIR_SOCKETS` instead of `LISTEN_FDS`.
//! - `watcher` (`watch`, `sort`): the sockets' watcher, which sleeps on the sockets
//!   and starts the full program with them (without `fork` on Windows); when it
//!   starts it and what it answers meanwhile are `crate::wake`'s rules.
//! - `keep_adb_reverse`: a headset on USB reaches the PC through 127.0.0.1. A service
//!   of the operating system started once, not part of the desktop (see `contract.rs`);
//!   `drop_adb_reverse` removes what it set up, as the program quits.
//!
//! The network belongs to the operating system, not to the desktop: `net.rs` holds
//! it for every desktop, the fake one too, with a part for each operating system. So
//! does the PC's Wi-Fi (`wifi.rs`). What every Unix platform shares is under
//! `cfg(unix)`: signals, the lock file and processes in `posix/`, and the sockets'
//! watcher in a module of its own here.
//!
//! The sockets in systemd's way, the D-Bus local API and the `pactl` sound modules are
//! files in `linux/`, but are declared here by path: the fake desktop uses them too, and
//! it is built without the `linux` module.
//!
//! The compiler checks the list: the core does not build until everything is there.
//! For what is in [`Os`] it checks the signatures too, in every build; a mismatch in
//! the rest shows only where the core's call does not fit.
//! `fake/` is the smallest complete example: a desktop that exists only in memory,
//! which the end-to-end tests build in place of the real platform.
//!
//! # A new Linux desktop (GNOME)
//!
//! Linux picks the desktop at run time (`linux/desktop.rs`: KDE Plasma or Hyprland).
//! Add a `linux/gnome/` module next to `linux/kde/` and `linux/hyprland/` with a
//! struct implementing [`Desktop`] (making monitors, streaming them, placing them), an
//! [`Output`] for its outputs, and [`Windows`] and [`Pointer`] where it has them, and
//! pick it in `linux/desktop.rs`. Sound, notifications, the tray, dialogs and the
//! system part are the same on every Linux desktop.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Instant;

use anyhow::{Result, bail};

mod contract;
pub use contract::*;

mod os;
pub use os::Os;

// The sound part of the contract, and following the sound system's changes (the same
// loop for PipeWire's `pactl subscribe` and the fake desktop's). Windows (step 11c)
// hears of its devices' changes from the system itself (`IMMNotificationClient`,
// `IAudioEndpointVolumeCallback`) and needs none of these modules: the loop of
// `sound_events` reads lines from a pipe and `pulse` runs `pactl` (both only on Linux),
// `process` runs other programs (on every Unix system).
#[cfg(unix)]
mod posix;
#[cfg(unix)]
use posix::{lock, process, signals};

#[cfg(target_os = "linux")]
#[path = "linux/pulse.rs"]
mod pulse;
pub mod sound;
#[cfg(target_os = "linux")]
#[path = "linux/sound_events.rs"]
mod sound_events;

#[cfg(all(
    target_os = "linux",
    feature = "desktop",
    not(feature = "fake-desktop")
))]
mod linux;
#[cfg(all(
    target_os = "linux",
    feature = "desktop",
    not(feature = "fake-desktop")
))]
use linux::Os as Here;
#[cfg(all(
    target_os = "linux",
    feature = "desktop",
    not(feature = "fake-desktop")
))]
pub use linux::*;

// Windows: a skeleton with every name the core uses, none of which does anything yet.
#[cfg(all(windows, feature = "desktop", not(feature = "fake-desktop")))]
mod windows;
#[cfg(all(windows, feature = "desktop", not(feature = "fake-desktop")))]
use windows::Os as Here;
#[cfg(all(windows, feature = "desktop", not(feature = "fake-desktop")))]
pub use windows::*;

// A desktop inside the process, for the end-to-end tests only (see `fake/mod.rs`). It
// replaces the whole platform, so a test build never touches the real desktop.
#[cfg(feature = "fake-desktop")]
mod fake;
#[cfg(feature = "fake-desktop")]
use fake::Os as Here;
#[cfg(feature = "fake-desktop")]
pub use fake::*;

/// Functions of this module that call the ones of [`Os`] for the operating system built
/// for: the core's way to them. Each says its signature again, which the compiler
/// checks against the trait in every build.
macro_rules! doors {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)? = $of_os:ident;)*) => {$(
        pub fn $name($($arg: $ty),*) $(-> $ret)? {
            <Here as Os>::$of_os($($arg),*)
        }
    )*};
}

// The system.
doors! {
    fn config_home() -> Option<PathBuf> = config_home;
    fn cache_home() -> Option<PathBuf> = cache_home;
    fn notice_mark() -> PathBuf = notice_mark;
    fn screenshot_dir() -> PathBuf = screenshot_dir;
    fn screenshot_path() -> Result<PathBuf> = screenshot_path;
    fn has_picture(path: &Path) -> bool = has_picture;
    fn encoder_drivers() -> Vec<String> = encoder_drivers;
    fn hostname() -> String = hostname;
    fn local_addresses() -> Vec<Ipv4Addr> = local_addresses;
    fn import_session_environment() = import_session_environment;
    fn clean_up_after_crash() = clean_up_after_crash;
    fn give_memory_back() = give_memory_back;
    fn no_core_dumps() = no_core_dumps;
    fn launch_context() -> crate::login::Started = launch_context;
    fn start_detached(command: Command) -> std::io::Result<Child> = start_detached;
    fn end_now(code: i32) -> ! = end_now;
    fn keep_adb_reverse(port: u16) = keep_adb_reverse;
    fn drop_adb_reverse() = drop_adb_reverse;
    fn usb_waiting() -> bool = usb_waiting;
}

/// The sockets a headset reaches the PC through.
pub mod sockets {
    use std::io;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use anyhow::Result;

    use super::{Here, Os};

    pub use super::os::{Sockets, Wake};

    pub type Waker = <Here as Os>::Waker;
    pub type Woken = <Here as Os>::Woken;

    doors! {
        fn take() -> Result<Option<Sockets>> = take_sockets;
        fn open(port: u16, discovery: Option<u16>) -> Result<Sockets> = open_sockets;
        fn waker() -> io::Result<(Waker, Woken)> = waker;
        fn connection_or_wake(listener: &TcpListener, woken: &Woken) -> io::Result<bool> = connection_or_wake;
        fn hung_up(socket: &TcpStream) -> bool = hung_up;
        fn hang_up_or_wake(socket: &TcpStream, woken: &Woken, timeout: Duration) -> io::Result<bool> = hang_up_or_wake;
    }
}

// The lock of the one Prostir of a user.
pub type Lock = <Here as Os>::Lock;
doors! {
    fn single_instance(role: &str) -> Result<Lock> = single_instance;
    fn runs_already(e: &anyhow::Error) -> bool = runs_already;
    fn held_by(e: &anyhow::Error) -> Option<u32> = held_by;
    fn serving() -> Option<u32> = serving;
    fn watcher() -> Option<u32> = watcher;
}

// Signals, or what the system has in their place.
doors! {
    fn on_quit_request(on_quit: impl FnOnce(&'static str) + Send + 'static, on_window: impl Fn() + Send + 'static) = on_quit_request;
    fn quit_by() -> Option<Instant> = quit_by;
    fn wake_watcher() -> bool = wake_watcher;
}

/// The sound system: the PC's sound to the headset, its microphone and its volume.
pub mod audio {
    use super::{Here, Os};
    use crate::events::EventSink;

    pub type AudioOut = <Here as Os>::AudioOut;
    pub type MicIn = <Here as Os>::MicIn;
    pub type SinkVolume = <Here as Os>::SinkVolume;
    pub type Watcher = <Here as Os>::SoundWatcher;

    doors! {
        fn watch(events: EventSink, generation: u64) -> Option<Watcher> = watch_sound;
        fn prepare() = prepare_sound;
    }
}

/// The output whose window plays sound.
pub mod sound_source {
    pub type Watcher = <super::Here as super::Os>::SoundSource;
}

/// The tray icon.
pub mod tray {
    use super::{Here, Os, TrayStatus};
    use crate::events::EventSink;

    pub type Handle = <Here as Os>::Tray;

    doors! {
        fn spawn(events: EventSink) -> Option<Handle> = spawn_tray;
        fn set_status(tray: Option<&Handle>, status: TrayStatus) = set_tray_status;
        fn set_battery(tray: Option<&Handle>, battery: Option<(u8, bool)>) = set_tray_battery;
        fn set_settings(tray: Option<&Handle>, bitrate: u32, sharp: bool, counting: bool) = set_tray_settings;
        fn set_pairing(tray: Option<&Handle>, code: Option<String>) = set_tray_pairing;
    }
}

// The connection to the headset, the same with the fake desktop as with a real one.
mod net;
pub use net::*;

// The PC's own Wi-Fi, for diagnostics (the fake desktop's from its environment).
pub mod wifi;

// The sockets of Linux, opened here or passed from outside (systemd, the sockets'
// watcher), the same with the fake desktop as with a real one.
#[cfg(target_os = "linux")]
#[path = "linux/sockets.rs"]
mod linux_sockets;

// The sockets' watcher, which holds them while the full program does not run (the
// rules of when it starts it are `crate::wake`'s).
#[cfg(unix)]
pub mod watcher;

// The local API on the session bus, the same on every Linux desktop and the fake one.
#[cfg(target_os = "linux")]
#[path = "linux/local_api/mod.rs"]
pub mod local_api;

#[cfg(not(any(target_os = "linux", windows, feature = "fake-desktop")))]
compile_error!("Prostir has no platform layer for this operating system yet (see platform/mod.rs)");

// The fake desktop is Linux's (inotify, pipes): the end-to-end tests run there only.
#[cfg(all(not(target_os = "linux"), feature = "fake-desktop"))]
compile_error!("the fake desktop of the end-to-end tests runs on Linux only");

#[cfg(not(any(feature = "desktop", feature = "fake-desktop")))]
compile_error!("Prostir needs a desktop: the default feature `desktop`, or `fake-desktop`");

/// What people call a display of the PC (see [`PhysicalDisplay::label`]): its `make`
/// and `model` as it says them (the model alone when it starts with the make, as
/// `Dell Inc.` and `DELL U2720Q` do), else its `connector`. Any desktop's.
pub fn display_label(make: &str, model: &str, connector: &str) -> String {
    fn said(w: &str) -> Option<&str> {
        let w = w.trim();
        (!w.is_empty() && !w.eq_ignore_ascii_case("unknown")).then_some(w)
    }
    let first = |w: &str| w.split_whitespace().next().unwrap_or("").to_lowercase();
    let make = said(make).map(|m| m.trim_end_matches(['.', ',']));
    match (make, said(model)) {
        (Some(make), Some(model)) if first(model).starts_with(&first(make)) => model.to_owned(),
        (Some(make), Some(model)) => format!("{make} {model}"),
        (Some(one), None) | (None, Some(one)) => one.to_owned(),
        (None, None) => connector.to_owned(),
    }
}

/// A virtual monitor to make: its mode and scale.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorSpec {
    /// Size in pixels of the encoded stream.
    pub width: u32,
    pub height: u32,
    /// Output scale (UI scaling on that monitor), in whole percent as the desktop gets
    /// it ([`VirtualSpec::scale`]).
    pub scale: f64,
}

impl MonitorSpec {
    pub fn validate(&self) -> Result<()> {
        if !(320..=7680).contains(&self.width)
            || !(240..=4320).contains(&self.height)
            || !(0.5..=4.0).contains(&self.scale)
        {
            bail!(
                "{}",
                crate::i18n::f(
                    "pc-spec-out-of-range",
                    &[
                        ("w", self.width.into()),
                        ("h", self.height.into()),
                        ("scale", self.scale.into())
                    ]
                )
            );
        }
        Ok(())
    }
}

/// `2560x1440` or `3840x2160@1.5`, as on the command line and in saved files.
impl std::str::FromStr for MonitorSpec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let (size, scale) = match s.split_once('@') {
            Some((a, b)) => (
                a,
                whole_percent(
                    b.parse::<f64>()
                        .map_err(|_| crate::i18n::f("pc-spec-bad-scale", &[("word", b.into())]))?,
                ),
            ),
            None => (s, 1.0),
        };
        let (w, h) = size
            .split_once(['x', 'X'])
            .ok_or_else(|| crate::i18n::t("pc-spec-expected").to_owned())?;
        let spec = MonitorSpec {
            width: w
                .parse()
                .map_err(|_| crate::i18n::f("pc-spec-bad-width", &[("word", w.into())]))?,
            height: h
                .parse()
                .map_err(|_| crate::i18n::f("pc-spec-bad-height", &[("word", h.into())]))?,
            scale,
        };
        spec.validate().map_err(|e| e.to_string())?;
        Ok(spec)
    }
}

impl MonitorSpec {
    /// The scale in percent, as [`VirtualSpec::scale`] has it.
    pub fn percent(&self) -> u16 {
        (self.scale * 100.0).round() as u16
    }
}

/// `scale` rounded to whole percent, the steps the desktop is given scales in: a
/// monitor is planned with the scale it gets.
pub fn whole_percent(scale: f64) -> f64 {
    (scale * 100.0).round() / 100.0
}

impl std::fmt::Display for MonitorSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.width, self.height)?;
        if (self.scale - 1.0).abs() > f64::EPSILON {
            write!(f, "@{}", self.scale)?;
        }
        Ok(())
    }
}

/// What the tray asks the control loop to do.
pub enum TrayCommand {
    SetBitrate(u32),
    /// Clearer text at about 2 ms more encoding per frame.
    SetSharp(bool),
    /// Count this PC among users (see `usage`).
    SetCounting(bool),
    /// Drop all paired headsets: each must pair again.
    ForgetHeadsets,
    /// Ask the headset to do something (bring the monitors in front, say).
    Headset(prostir_proto::request::Asked<prostir_proto::request::Command>),
    /// Open the settings window.
    ShowSettings,
    /// Start with the session (`true`) or not; the choice is kept.
    SetAutostart(bool),
    /// Open the pairing window: a new headset can pair (and is answered when it asks
    /// for the PC) for a while.
    PairNewHeadset,
    StopPairing,
    /// The headset with this key, which the tray asks about (see
    /// [`TrayStatus::input_ask`]), may use the mouse and keyboard.
    AllowInput([u8; 32]),
    Quit,
}

impl TrayCommand {
    /// What a click on the icon itself does (its menu aside): the settings window, the
    /// program's own window, opens or comes forward (one window per user).
    pub fn clicked() -> Self {
        Self::ShowSettings
    }
}

/// What the tray shows.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TrayStatus {
    /// "Wi-Fi" or "USB" while a headset is connected (the main one, else the first).
    pub connected: Option<&'static str>,
    /// Other headsets connected besides it.
    pub others: usize,
    pub monitors: usize,
    pub mirror: bool,
    /// Connected, but the headset is not worn: streaming paused.
    pub paused: bool,
    /// The headset's "No limits", while one is connected that takes commands.
    pub no_limits: Option<bool>,
    /// The headset's microphone is on, but its system does not let it record.
    pub mic_denied: bool,
    /// A display is not on the best encoder for it, or encodes on the CPU: which, and
    /// why (see `Displays::encoding_line`).
    pub encoding: Option<String>,
    /// The pairing window is open.
    pub pairing: bool,
    /// The desktop does not respond (a call into it has hung for a while).
    pub desktop_stuck: bool,
    /// Mbit/s for each monitor of 2560x1440 or more over USB, where another than the
    /// quality (see `Displays::set_usb`).
    pub usb_large: Option<u32>,
    /// The desktop is there but Prostir cannot use it, and the settings window says
    /// what to do (see [`Unusable`]).
    pub desktop_unusable: bool,
    /// The key and the name of a headset that tried to use the mouse without the
    /// right, while the person at the PC is asked whether it may.
    pub input_ask: Option<([u8; 32], String)>,
}

/// What came of a notification with buttons (see `dialogs::notice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// Its button with this number (from 0, in the order given) was pressed.
    Button(usize),
    /// It closed without a button: dismissed, timed out, or shown without buttons.
    Closed,
}

/// Why there is no pairing code typed on the PC (see `dialogs::ask_code`).
pub enum NoCode {
    Cancelled,
    /// The PC has no program to ask with.
    NoDialog,
    /// The headset hung up meanwhile: its dialog closed.
    Gone,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A display of the PC is called by its maker and model where it says them, by
    /// its connector where it does not.
    #[test]
    fn displays_of_the_pc_have_human_names() {
        assert_eq!(
            display_label("Samsung", "S24R35x", "HDMI-A-1"),
            "Samsung S24R35x"
        );
        assert_eq!(
            display_label("Dell Inc.", "DELL U2720Q", "DP-1"),
            "DELL U2720Q"
        );
        assert_eq!(display_label(" ", "unknown", "eDP-1"), "eDP-1");
        assert_eq!(display_label("BOE", "", "eDP-1"), "BOE");
        assert_eq!(display_label("", "", "HDMI-A-1"), "HDMI-A-1");
    }

    /// A monitor is planned with the scale its output gets: whole percent.
    #[test]
    fn scales_are_whole_percent() {
        let spec: MonitorSpec = "2560x1440@1.333333".parse().unwrap();
        assert_eq!(spec.scale, 1.33);
        assert_eq!(spec.percent(), 133);
        assert_eq!(spec.to_string(), "2560x1440@1.33");
        let plain: MonitorSpec = "1920x1080".parse().unwrap();
        assert_eq!(plain.percent(), 100);
        assert_eq!(whole_percent(1.25), 1.25);
    }
}

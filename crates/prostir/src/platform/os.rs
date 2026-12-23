//! The operating system as one trait: what it gives the program besides the desktop
//! (the desktop is `contract.rs`'s). [`Os`] is implemented once per operating system
//! (`linux::Os`, `windows::Os`, and `fake::Os` for the end-to-end tests); a build has
//! one of them, picked with `cfg` in `platform/mod.rs`, so calls are plain static ones.
//!
//! The trait decides the signatures. The core has no function that goes past it:
//! `platform/mod.rs` gives the core functions that call the trait's, and those the
//! implementations are made of are private to `platform/`. The compiler does not guard
//! one thing: the associated types are the concrete ones, so a public method added to one
//! system's type outside its trait could be called, and the other systems would fail only
//! at that call. Add such a method to the type's trait.
//!
//! A signature changed for one operating system does not build there
//! until it is changed here, and then no other builds until it follows.

use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::TrayStatus;
use super::sound::{DeviceVolume, FollowsSound, HeadsetMic, SoundToHeadset};
use crate::events::EventSink;

/// The sockets of the PC.
pub struct Sockets {
    /// Where connections come.
    pub tcp: TcpListener,
    /// Where discovery queries come; none with `--no-discovery`.
    pub udp: Option<UdpSocket>,
    /// A connection accepted already (by the light phase): set up before the rest.
    pub first: Option<TcpStream>,
}

impl Sockets {
    /// The TCP port connections come to.
    pub fn port(&self) -> u16 {
        self.tcp.local_addr().map_or(0, |a| a.port())
    }
}

/// What wakes a thread asleep on a socket ([`Os::Waker`]).
pub trait Wake {
    /// Wakes the thread, now or as it next waits.
    fn wake(&mut self);
}

/// What an operating system gives the program, the same functions from each.
pub trait Os {
    // The system: places of files, the PC's name and addresses, processes, USB.

    /// Where per-user settings go; none where the system has no place for them.
    fn config_home() -> Option<PathBuf>;

    /// Where per-user caches go; none where there is no place for them.
    fn cache_home() -> Option<PathBuf>;

    /// Where the time of the last notice of a new headset is kept, for every program of
    /// this user (see `door::notice_due`).
    fn notice_mark() -> PathBuf;

    /// Where screenshots go.
    fn screenshot_dir() -> PathBuf;

    /// A new, empty file there, of a name no other file has.
    fn screenshot_path() -> Result<PathBuf>;

    /// Whether `path` is a file with something in it.
    fn has_picture(path: &Path) -> bool;

    /// What decides what the video encoders do, besides GStreamer (the graphics cards
    /// and their drivers): a probe of the encoders is kept until one of these changes.
    fn encoder_drivers() -> Vec<String>;

    /// The PC's name, for the headset's list of PCs.
    fn hostname() -> String;

    /// The PC's own IPv4 addresses, as a person types one into the headset.
    fn local_addresses() -> Vec<Ipv4Addr>;

    /// Takes what says which desktop the program runs on from the user's session, where
    /// the program was started without it.
    ///
    /// Called while no other thread reads the environment.
    fn import_session_environment();

    /// Removes what a run that crashed left behind.
    fn clean_up_after_crash();

    /// Hands the memory freed after a session back to the system.
    fn give_memory_back();

    /// Makes the system write no core dump of this process should it crash: one would
    /// hold keys and what the screens showed.
    fn no_core_dumps();

    /// Who started this process, for a bare `prostir` at login.
    fn launch_context() -> crate::login::Started;

    /// Starts `command` apart from this terminal, whose closing does not end it.
    fn start_detached(command: Command) -> io::Result<Child>;

    /// Ends the process at once, without the exit handlers of the libraries it loaded:
    /// for a thread left inside one of them (a probe of an encoder that hangs in its
    /// driver), which those handlers would tear down under it. What is kept is saved
    /// before.
    fn end_now(code: i32) -> !;

    /// Keeps `adb reverse` set up for a headset on USB, which then reaches the PC's
    /// `port` through 127.0.0.1. Started once.
    fn keep_adb_reverse(port: u16);

    /// Removes what [`Os::keep_adb_reverse`] set up, as the program quits.
    fn drop_adb_reverse();

    /// Whether a headset on USB waits for its `adb reverse` now.
    fn usb_waiting() -> bool;

    // The sockets a headset reaches the PC through.

    /// Wakes a thread asleep in [`Os::connection_or_wake`] or [`Os::hang_up_or_wake`],
    /// from another thread.
    type Waker: Wake + Send + 'static;

    /// What the sleeping thread watches besides its socket: the other end of a
    /// [`Os::Waker`].
    type Woken: Send + 'static;

    /// The sockets passed to this process from outside, if they were (by what holds
    /// them while the full program does not run).
    ///
    /// Called before any thread starts: it may change the environment.
    fn take_sockets() -> Result<Option<Sockets>>;

    /// Opens the sockets here: TCP on `port`, and UDP on `discovery` (none: no
    /// discovery). Port 0 lets the system pick (the tests).
    fn open_sockets(port: u16, discovery: Option<u16>) -> Result<Sockets>;

    /// A [`Os::Waker`] and what it wakes.
    fn waker() -> io::Result<(Self::Waker, Self::Woken)>;

    /// Sleeps until a connection waits on `listener` (`true`) or `woken`'s waker woke
    /// it (`false`).
    fn connection_or_wake(listener: &TcpListener, woken: &Self::Woken) -> io::Result<bool>;

    /// Whether the peer of `socket` closed its end, or the connection broke: looked at
    /// without waiting and without reading what it sent.
    fn hung_up(socket: &TcpStream) -> bool;

    /// Sleeps until the peer of `socket` closes its end or the connection breaks
    /// (`true`), or `woken`'s waker wakes it or is dropped, or `timeout` passes
    /// (`false`), without reading what the peer sent.
    fn hang_up_or_wake(
        socket: &TcpStream,
        woken: &Self::Woken,
        timeout: Duration,
    ) -> io::Result<bool>;

    // The lock of the one Prostir of a user.

    /// The lock taken: held until it is dropped.
    type Lock;

    /// Takes the lock for the life of the process, as `role` (`watcher` or `serve`): one
    /// Prostir per user, since a second one would fight over the monitors and the port.
    fn single_instance(role: &str) -> Result<Self::Lock>;

    /// Whether `e` (of [`Os::single_instance`]) says Prostir runs already.
    fn runs_already(e: &anyhow::Error) -> bool;

    /// The process id of whoever holds the lock, where `e` says Prostir runs already.
    fn held_by(e: &anyhow::Error) -> Option<u32>;

    /// The full program of this user while it holds the lock itself: its process id.
    /// Under its sockets' watcher, the watcher holds it (see [`Os::watcher`]).
    fn serving() -> Option<u32>;

    /// The sockets' watcher of this user, if one runs: its process id.
    fn watcher() -> Option<u32>;

    // Signals, or what the system has in their place.

    /// Calls `on_quit` once the system asks the program to quit, with what asked for the
    /// log, and `on_window` each time another Prostir asks for the settings window.
    fn on_quit_request(
        on_quit: impl FnOnce(&'static str) + Send + 'static,
        on_window: impl Fn() + Send + 'static,
    );

    /// When the program leaves at the latest since the system asked it to quit, for what
    /// quitting waits for to end before; none where nothing asked, or nothing presses.
    fn quit_by() -> Option<Instant>;

    /// Wakes the sockets' watcher of this user for the settings window: whether one runs
    /// and was told.
    fn wake_watcher() -> bool;

    // Sound: the devices and what the sound system says of them (see `sound.rs`).

    /// The PC's sound to the headset. Made, looked at and dropped on threads of their
    /// own, each with a time limit.
    type AudioOut: SoundToHeadset + Send + 'static;

    /// The headset's microphone as the PC's, shared by the control loop, the sessions'
    /// readers and the sound thread.
    type MicIn: HeadsetMic + Send + Sync + 'static;

    /// The level of the headset's device, read and set.
    type SinkVolume: DeviceVolume;

    /// Follows the sound system's changes; dropped, it stops.
    type SoundWatcher;

    /// Follows which app's window plays sound.
    type SoundSource: FollowsSound;

    /// Follows the sound system while Prostir's devices exist (the headset's output
    /// device and the headset microphone): their changes go to `events`, its end as
    /// `generation`'s. None where it cannot be followed.
    fn watch_sound(events: EventSink, generation: u64) -> Option<Self::SoundWatcher>;

    /// Finds out, off the control loop, whether the PC can share its volume.
    fn prepare_sound();

    // The tray icon.

    /// The icon shown; the core holds it as an `Option` (a desktop may have no tray).
    type Tray;

    /// Shows the icon, whose clicks go to `events`; none when the desktop has no tray.
    fn spawn_tray(events: EventSink) -> Option<Self::Tray>;

    /// Updates what the tray shows.
    fn set_tray_status(tray: Option<&Self::Tray>, status: TrayStatus);

    /// The headset's battery as it last reported it: percent, charging (`None`: no
    /// headset).
    fn set_tray_battery(tray: Option<&Self::Tray>, battery: Option<(u8, bool)>);

    /// The settings to show: quality in Mbit/s, the text preset, the counter.
    fn set_tray_settings(tray: Option<&Self::Tray>, bitrate: u32, sharp: bool, counting: bool);

    /// Shows (or hides) the pairing code in the tray.
    fn set_tray_pairing(tray: Option<&Self::Tray>, code: Option<String>);
}

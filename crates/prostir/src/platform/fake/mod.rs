//! A desktop that exists only inside this process, for the end-to-end tests
//! (`crates/prostir/tests/e2e`): built instead of the real platform with the `fake-desktop`
//! feature, never in a release. The core runs as it is (monitors, router, encoders,
//! the session loop, pairing) without KDE, Hyprland, PipeWire or a tray.
//!
//! What it does differently from a real PC:
//! - Monitors are pictures made here and streamed to the encoder like KWin streams
//!   its outputs (see `screen.rs`): the current picture when the encoder starts, then
//!   only when the picture changes (`PROSTIR_FAKE_FPS` times a second; 0, the
//!   default, is a still screen). `PROSTIR_FAKE_PICTURE=noise` makes the picture
//!   random pixels instead of grey bands, so frames are as big as on a busy screen.
//!   `PROSTIR_FAKE_SLOW_MONITORS_MS` makes each monitor take that long to make, and
//!   `PROSTIR_FAKE_BROKEN_MONITORS=2,3` makes those monitors (by number, from 1)
//!   impossible to make. `PROSTIR_FAKE_SLOW_CONNECT_MS` makes connecting to the
//!   desktop take that long, and `PROSTIR_FAKE_ENCODER_STOP_MS` stopping each
//!   encoder.
//! - Sound is silence, 10 ms at a time, each slice starting with the time it was
//!   made (see [`audio`]), so a fake headset can tell how late it arrives; the
//!   microphone goes nowhere. The sound system says its changes as `pactl subscribe`
//!   lines through a pipe, so the real watcher of the sound system follows it.
//! - No windows, no mouse, no screenshots (its desktop has no [`crate::platform::Windows`]
//!   and no [`crate::platform::Pointer`]), no notifications, no USB, and no outside
//!   programs are run. Its virtual input writes what it is told to the log, with
//!   `PROSTIR_FAKE_INPUT` (see `input.rs`). The tray is a file a test writes menu
//!   items to (see [`tray`]).
//! - Another program can resize a monitor, as sharing it in Discord does on KDE: a
//!   test writes `resize Fake-2 320x240` to `$XDG_RUNTIME_DIR/fake-desktop` (see
//!   `desktop.rs`).
//! - The network is the real one: the connection to the headset is set up as on any
//!   Linux PC (`platform/net.rs`), so the tests measure what a user gets.
//! - It runs only when asked to with `PROSTIR_FAKE_DESKTOP=1`, and its settings live
//!   in `$XDG_CONFIG_HOME` only, which must be set: a fake build started by mistake
//!   never falls back to the user's own `~/.config`.
//! - The person at the PC types the pairing code in `PROSTIR_FAKE_TYPED_CODE`, if
//!   set, taking `PROSTIR_FAKE_TYPED_CODE_DELAY_MS` to do it; otherwise there is no
//!   dialog to type it in.
//!
//! It provides what the core uses of the platform contract (see `platform/mod.rs`);
//! helpers only the Linux platform calls itself (`audio::restore_after_crash`) are
//! left out.

mod audio;
pub mod autostart;
mod desktop;
pub mod dialogs;
mod input;
pub mod notifications;
mod screen;
mod sound_source;
mod tray;

use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::sockets::Sockets;
use super::{TrayStatus, linux_sockets, lock, process, signals};
use crate::events::EventSink;

pub use desktop::connect;

/// The fake PC, as the core sees it.
pub struct Os;

impl crate::platform::Os for Os {
    fn config_home() -> Option<PathBuf> {
        config_home()
    }

    /// Where caches go: `$XDG_CACHE_HOME` and nowhere else, and only when the fake desktop
    /// was asked for (as [`config_home`]).
    fn cache_home() -> Option<PathBuf> {
        if !asked_for() {
            return None;
        }
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
    }

    /// In the test's runtime directory, shared by the watcher and its child as on a real
    /// PC.
    fn notice_mark() -> PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .or_else(config_home)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("prostir-notice")
    }

    fn screenshot_dir() -> PathBuf {
        screenshot_dir()
    }

    /// A new, empty file there, of a name no other file has (as on a real PC).
    fn screenshot_path() -> Result<PathBuf> {
        let dir = screenshot_dir();
        std::fs::create_dir_all(&dir)?;
        for n in 1..100 {
            let path = dir.join(format!("screenshot-{n}.png"));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("no free name for a screenshot in {dir:?}")
    }

    /// Whether `path` is a file with something in it.
    fn has_picture(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
    }

    /// What the fake hardware encoder is told to do (`PROSTIR_FAKE_ENCODER`): another
    /// setting is another PC, probed anew.
    fn encoder_drivers() -> Vec<String> {
        vec![format!(
            "fake encoder {}",
            std::env::var("PROSTIR_FAKE_ENCODER").unwrap_or_default()
        )]
    }

    fn hostname() -> String {
        "fake-pc".into()
    }

    /// An address for the tests to see shown (`192.0.2.10`, an address for
    /// documentation only: nothing is ever sent there).
    fn local_addresses() -> Vec<Ipv4Addr> {
        vec![Ipv4Addr::new(192, 0, 2, 10)]
    }

    /// The fake desktop needs nothing of a session.
    fn import_session_environment() {}

    /// Nothing outlives a fake run.
    fn clean_up_after_crash() {}

    fn give_memory_back() {}

    fn no_core_dumps() {
        process::no_core_dumps();
    }

    fn launch_context() -> crate::login::Started {
        process::launch_context()
    }

    fn start_detached(command: Command) -> io::Result<Child> {
        process::start_detached(command)
    }

    fn end_now(code: i32) -> ! {
        process::end_now(code)
    }

    /// No headset is ever plugged in by USB.
    fn keep_adb_reverse(_port: u16) {}

    /// Nothing was reversed.
    fn drop_adb_reverse() {}

    /// No headset waits on USB.
    fn usb_waiting() -> bool {
        false
    }

    type Waker = linux_sockets::Waker;
    type Woken = linux_sockets::Woken;

    fn take_sockets() -> Result<Option<Sockets>> {
        linux_sockets::take()
    }

    fn open_sockets(port: u16, discovery: Option<u16>) -> Result<Sockets> {
        linux_sockets::open(port, discovery)
    }

    fn waker() -> io::Result<(Self::Waker, Self::Woken)> {
        linux_sockets::waker()
    }

    fn connection_or_wake(listener: &TcpListener, woken: &Self::Woken) -> io::Result<bool> {
        linux_sockets::connection_or_wake(listener, woken)
    }

    fn hung_up(socket: &TcpStream) -> bool {
        linux_sockets::hung_up(socket)
    }

    fn hang_up_or_wake(
        socket: &TcpStream,
        woken: &Self::Woken,
        timeout: Duration,
    ) -> io::Result<bool> {
        linux_sockets::hang_up_or_wake(socket, woken, timeout)
    }

    type Lock = lock::Lock;

    /// One fake PC per settings directory; refuses to start unless asked for and given
    /// one, so neither a test nor a fake build started by mistake touches the real settings.
    fn single_instance(role: &str) -> Result<Self::Lock> {
        anyhow::ensure!(
            asked_for(),
            "this build has a fake desktop for tests; it runs only with PROSTIR_FAKE_DESKTOP=1"
        );
        let dir = config_home().context(
            "the fake desktop needs XDG_CONFIG_HOME set to a directory of its own (a test's)",
        )?;
        std::fs::create_dir_all(&dir)?;
        let file = lock::take(&dir.join("prostir-fake.lock"), role)
            .with_context(|| format!("a fake Prostir already runs with {}", dir.display()))?;
        log::warn!("fake desktop (a test build): settings in {}", dir.display());
        Ok(file)
    }

    fn runs_already(e: &anyhow::Error) -> bool {
        lock::is_held(e)
    }

    fn held_by(e: &anyhow::Error) -> Option<u32> {
        lock::held_by(e)
    }

    /// The fake full program with these settings, while it holds the lock itself: its
    /// process id.
    fn serving() -> Option<u32> {
        lock::holder(&config_home()?.join("prostir-fake.lock"), "serve")
    }

    /// The fake sockets' watcher with these settings, if one runs: its process id.
    fn watcher() -> Option<u32> {
        lock::holder(&config_home()?.join("prostir-fake.lock"), "watcher")
    }

    fn on_quit_request(
        on_quit: impl FnOnce(&'static str) + Send + 'static,
        on_window: impl Fn() + Send + 'static,
    ) {
        signals::quit_on_signals(on_quit, on_window);
    }

    fn quit_by() -> Option<Instant> {
        signals::quit_by()
    }

    fn wake_watcher() -> bool {
        process::wake_watcher()
    }

    type AudioOut = audio::AudioOut;
    type MicIn = audio::MicIn;
    type SinkVolume = audio::SinkVolume;
    type SoundWatcher = audio::Watcher;
    type SoundSource = sound_source::Watcher;

    fn watch_sound(events: EventSink, generation: u64) -> Option<Self::SoundWatcher> {
        audio::watch(events, generation)
    }

    fn prepare_sound() {
        audio::prepare();
    }

    type Tray = tray::Handle;

    fn spawn_tray(events: EventSink) -> Option<Self::Tray> {
        tray::spawn(events)
    }

    fn set_tray_status(tray: Option<&Self::Tray>, status: TrayStatus) {
        tray::set_status(tray, status);
    }

    fn set_tray_battery(tray: Option<&Self::Tray>, battery: Option<(u8, bool)>) {
        tray::set_battery(tray, battery);
    }

    fn set_tray_settings(tray: Option<&Self::Tray>, bitrate: u32, sharp: bool, counting: bool) {
        tray::set_settings(tray, bitrate, sharp, counting);
    }

    fn set_tray_pairing(tray: Option<&Self::Tray>, code: Option<String>) {
        tray::set_pairing(tray, code);
    }
}

/// The fake desktop was asked for: `PROSTIR_FAKE_DESKTOP=1`, as the tests set it.
fn asked_for() -> bool {
    std::env::var_os("PROSTIR_FAKE_DESKTOP").is_some_and(|v| v == "1")
}

/// Where per-user settings go: `$XDG_CONFIG_HOME` and nowhere else, and only when the
/// fake desktop was asked for.
fn config_home() -> Option<PathBuf> {
    if !asked_for() {
        return None;
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

/// Calls of the desktop that hang the next time they are made, and for how long (a
/// test writes `hang make 20` to `$XDG_RUNTIME_DIR/fake-desktop`, see `desktop.rs`).
static HANGS: std::sync::Mutex<Vec<(String, Duration)>> = std::sync::Mutex::new(Vec::new());

/// The next call at `point` (`make`, `place`, `encoder-stop`) hangs for `long`.
fn hang_next(point: &str, long: Duration) {
    HANGS.lock().unwrap().push((point.to_owned(), long));
}

/// A call at `point`: it hangs, if a test said so.
pub fn hang(point: &str) {
    let long = {
        let mut hangs = HANGS.lock().unwrap();
        let i = hangs.iter().position(|(p, _)| p == point);
        i.map(|i| hangs.remove(i).1)
    };
    if let Some(long) = long {
        log::info!("fake desktop: {point} hangs for {} s", long.as_secs());
        std::thread::sleep(long);
        log::info!("fake desktop: {point} is back");
    }
}

/// How many of the encoders of each output still break once they sent a frame, and
/// whether any encoder does or only the fake hardware one (`break-encoder Fake-2 3`,
/// `break-encoder Fake-2 3 any`, see `desktop.rs`), by output name.
static BREAK_ENCODERS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (u32, bool)>>,
> = std::sync::LazyLock::new(Default::default);

/// The next `n` encoders of output `name` break (any encoder with `any`, else only
/// the fake hardware one).
fn break_encoders(name: &str, n: u32, any: bool) {
    BREAK_ENCODERS
        .lock()
        .unwrap()
        .insert(name.to_owned(), (n, any));
}

/// Whether an encoder of output `name` (the fake hardware one with `fake`) that sent
/// a frame breaks now (one of those a test asked for).
pub fn encoder_breaks(name: &str, fake: bool) -> bool {
    BREAK_ENCODERS
        .lock()
        .unwrap()
        .get_mut(name)
        .is_some_and(|(left, any)| {
            let breaks = *left > 0 && (fake || *any);
            if breaks {
                *left -= 1;
            }
            breaks
        })
}

/// An encoder stops: it hangs, if a test said so (`hang encoder-stop 20`), and takes
/// `PROSTIR_FAKE_ENCODER_STOP_MS` in any case, as a graphics driver letting its
/// encoder go does.
pub fn encoder_stops() {
    hang("encoder-stop");
    let ms = std::env::var("PROSTIR_FAKE_ENCODER_STOP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::thread::sleep(Duration::from_millis(ms));
}

/// Calls `on_text` with what a test writes to `$XDG_RUNTIME_DIR/NAME`, on a thread
/// that sleeps in the kernel until a file there is written (inotify), and removes the
/// file once read. A test makes the file under another name and moves it there, so it
/// is never read half written. `on_text` returns `false` to stop. Whether the thread
/// started.
fn watch_file(name: &'static str, on_text: impl Fn(String) -> bool + Send + 'static) -> bool {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        return false;
    };
    let path = dir.join(name);
    let Ok(dir_c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a plain system call; the descriptor it returns is owned right below.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        log::warn!("fake desktop: no inotify for {name}");
        return false;
    }
    // SAFETY: `fd` is a new descriptor nothing else owns.
    let inotify = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: a valid descriptor and a NUL-terminated path.
    let watch = unsafe {
        libc::inotify_add_watch(
            inotify.as_raw_fd(),
            dir_c.as_ptr(),
            libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO,
        )
    };
    if watch < 0 {
        log::warn!("fake desktop: cannot watch {}", dir.display());
        return false;
    }
    // Moved aside before it is read, so a command written meanwhile is a file of its
    // own, not removed unread with this one.
    let taken = dir.join(format!("{name}.taken"));
    let take = move |path: &Path| {
        std::fs::rename(path, &taken).ok()?;
        let text = std::fs::read_to_string(&taken).ok();
        let _ = std::fs::remove_file(&taken);
        text
    };
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            // Written before the watch began.
            if let Some(text) = take(&path)
                && !on_text(text)
            {
                return;
            }
            let mut buf = [0u8; 4096];
            loop {
                // SAFETY: reads into a buffer of the length given.
                let n =
                    unsafe { libc::read(inotify.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                if n < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                // Each event: wd (4 bytes), mask (4), cookie (4), len (4), then a name
                // of `len` bytes padded with NULs.
                let mut named = false;
                let mut at = 0;
                let n = n as usize;
                while at + 16 <= n {
                    let len =
                        u32::from_ne_bytes(buf[at + 12..at + 16].try_into().unwrap()) as usize;
                    let raw = &buf[at + 16..(at + 16 + len).min(n)];
                    let event_name = raw.split(|b| *b == 0).next().unwrap_or_default();
                    named |= event_name == name.as_bytes();
                    at += 16 + len;
                }
                if named
                    && let Some(text) = take(&path)
                    && !on_text(text)
                {
                    return;
                }
            }
        })
        .is_ok()
}

/// In the settings directory (the fake PC has no Pictures folder).
fn screenshot_dir() -> PathBuf {
    config_home()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("screenshots")
}

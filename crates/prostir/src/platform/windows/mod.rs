//! Windows. The system part is there: places of files (`system.rs`), the lock of the one
//! Prostir (`lock.rs`), autostart, a start apart from the console, what asks to quit
//! (`quit.rs`), the PC's name, addresses and Wi-Fi (`network.rs`). Of the desktop only
//! reading its outputs (`outputs.rs`, `displays.rs`, `pixels.rs`) and setting a monitor's
//! scale (`scale.rs`, `steps.rs`) are there, which nothing uses yet. The rest has every
//! name the core uses, with the signature Linux's has (see `platform/mod.rs`), and does
//! nothing yet: the desktop says it is not supported, the sound, the tray and the dialogs
//! are absent, the local API has no transport, and the sockets' watcher does not run. So
//! `prostir serve` says that it does not run on Windows yet and ends before it takes
//! anything (`sockets::take`). What each part will be is in `design/windows.md`.

mod audio;
pub mod autostart;
pub mod local_api;
mod lock;
mod memory;
pub(super) mod network;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the desktop, which does not connect yet")
)]
mod outputs;
mod quit;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the desktop, which does not connect yet")
)]
mod scale;
mod sockets;
mod system;
pub mod watcher;

use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::events::EventSink;
use crate::i18n;
use crate::platform::sockets::Sockets;
use crate::platform::{Desktop, GpuDevices, TrayStatus, Unusable};

/// Windows, as the core sees it.
pub struct Os;

impl crate::platform::Os for Os {
    fn config_home() -> Option<PathBuf> {
        system::config_home()
    }

    fn cache_home() -> Option<PathBuf> {
        system::cache_home()
    }

    fn notice_mark() -> PathBuf {
        system::notice_mark()
    }

    fn screenshot_dir() -> PathBuf {
        system::screenshot_dir()
    }

    fn screenshot_path() -> Result<PathBuf> {
        system::screenshot_path()
    }

    fn has_picture(path: &Path) -> bool {
        system::has_picture(path)
    }

    fn encoder_drivers() -> Vec<String> {
        system::encoder_drivers()
    }

    fn hostname() -> String {
        system::hostname()
    }

    fn local_addresses() -> Vec<Ipv4Addr> {
        network::local_addresses()
    }

    fn import_session_environment() {
        system::import_session_environment();
    }

    fn clean_up_after_crash() {
        system::clean_up_after_crash();
    }

    fn give_memory_back() {
        system::give_memory_back();
    }

    /// Crash dumps are Windows Error Reporting's, and its settings are left as they are
    /// for now.
    fn no_core_dumps() {}

    fn launch_context() -> crate::login::Started {
        system::launch_context()
    }

    fn start_detached(command: Command) -> io::Result<Child> {
        system::start_detached(command)
    }

    fn end_now(code: i32) -> ! {
        system::end_now(code)
    }

    fn keep_adb_reverse(port: u16) {
        system::keep_adb_reverse(port);
    }

    fn drop_adb_reverse() {
        system::drop_adb_reverse();
    }

    fn usb_waiting() -> bool {
        system::usb_waiting()
    }

    type Waker = sockets::Waker;
    type Woken = sockets::Woken;

    fn take_sockets() -> Result<Option<Sockets>> {
        sockets::take()
    }

    fn open_sockets(port: u16, discovery: Option<u16>) -> Result<Sockets> {
        sockets::open(port, discovery)
    }

    fn waker() -> io::Result<(Self::Waker, Self::Woken)> {
        sockets::waker()
    }

    fn connection_or_wake(listener: &TcpListener, woken: &Self::Woken) -> io::Result<bool> {
        sockets::connection_or_wake(listener, woken)
    }

    fn hung_up(socket: &TcpStream) -> bool {
        sockets::hung_up(socket)
    }

    fn hang_up_or_wake(
        socket: &TcpStream,
        woken: &Self::Woken,
        timeout: Duration,
    ) -> io::Result<bool> {
        sockets::hang_up_or_wake(socket, woken, timeout)
    }

    type Lock = lock::Lock;

    fn single_instance(role: &str) -> Result<Self::Lock> {
        lock::Place::of_this_user()?.take(role)
    }

    fn runs_already(e: &anyhow::Error) -> bool {
        lock::is_held(e)
    }

    fn held_by(e: &anyhow::Error) -> Option<u32> {
        lock::held_by(e)
    }

    fn serving() -> Option<u32> {
        lock::Place::of_this_user().ok()?.holder("serve")
    }

    fn watcher() -> Option<u32> {
        lock::Place::of_this_user().ok()?.holder("watcher")
    }

    /// Nothing asks for the settings window this way until the sockets' watcher is
    /// there, so `_on_window` is not called yet.
    fn on_quit_request(
        on_quit: impl FnOnce(&'static str) + Send + 'static,
        _on_window: impl Fn() + Send + 'static,
    ) {
        quit::on_quit_request(on_quit);
    }

    fn quit_by() -> Option<Instant> {
        quit::quit_by()
    }

    fn wake_watcher() -> bool {
        system::wake_watcher()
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

/// The desktop: not supported yet, said in the person's language.
pub fn connect(_gpu: &GpuDevices) -> Result<Box<dyn Desktop>> {
    Err(anyhow::Error::new(Unusable(i18n::f(
        "pc-desktop-not-supported-yet",
        &[("desktop", "Windows".into())],
    ))))
}

/// The app whose window plays sound: not followed yet.
mod sound_source {
    use std::sync::Arc;

    use crate::platform::sound::FollowsSound;
    use crate::platform::{OutputKey, WindowList};

    pub struct Watcher;

    impl FollowsSound for Watcher {
        fn start(_windows: Option<Arc<dyn WindowList>>) -> Self {
            Self
        }

        fn output(&self) -> Option<OutputKey> {
            None
        }
    }
}

/// The PC's notifications (toasts of other programs): Windows does not let a program
/// without a package identity read them, so there are none.
pub mod notifications {
    pub struct Watcher;

    pub fn watch(_show: impl Fn(String) + Send + 'static) -> Option<Watcher> {
        None
    }
}

/// The tray icon: not there yet.
mod tray {
    use crate::events::EventSink;
    use crate::platform::TrayStatus;

    #[derive(Clone)]
    pub struct Handle;

    pub fn spawn(_events: EventSink) -> Option<Handle> {
        None
    }

    pub fn set_status(_handle: Option<&Handle>, _status: TrayStatus) {}

    pub fn set_battery(_handle: Option<&Handle>, _battery: Option<(u8, bool)>) {}

    pub fn set_settings(_handle: Option<&Handle>, _bitrate: u32, _sharp: bool, _counting: bool) {}

    pub fn set_pairing(_handle: Option<&Handle>, _code: Option<String>) {}
}

/// Dialogs and notifications: none yet (toasts and the code in the settings window
/// come later).
pub mod dialogs {
    use std::time::Duration;

    use crate::platform::{NoCode, Said};

    pub fn ask_code(_gone: &dyn Fn() -> bool) -> Result<String, NoCode> {
        Err(NoCode::NoDialog)
    }

    pub fn notify(_title: &str, _body: &str) {}

    pub fn notify_and_wait(_title: &str, _body: &str) -> bool {
        false
    }

    pub fn notify_within(_title: &str, _body: &str, _within: Duration) -> bool {
        false
    }

    /// A notification with buttons; never made yet.
    pub struct Notice;

    pub fn notice(_title: &str, _body: &str, _buttons: &[&str], _plain: &str) -> Option<Notice> {
        None
    }

    impl Notice {
        pub fn wait(&self, _limit: Duration) -> bool {
            false
        }

        #[expect(
            clippy::needless_pass_by_ref_mut,
            reason = "the same signature as Linux's, which reads what was said"
        )]
        pub fn check(&mut self) -> Option<Said> {
            Some(Said::Closed)
        }
    }

    /// Closes the notification (once there is one to close).
    impl Drop for Notice {
        fn drop(&mut self) {}
    }
}

/// A command that runs the ignored test `name` (its path below this module) alone, in a
/// process of its own: the other process of a test that needs two.
#[cfg(test)]
fn test_child(name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg(format!("platform::windows::{name}"))
        .args(["--exact", "--ignored", "--nocapture"])
        .stdin(std::process::Stdio::null());
    command
}

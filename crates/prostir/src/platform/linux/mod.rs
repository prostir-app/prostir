//! Linux: KDE Plasma, GNOME, Hyprland or Sway, picked at run time.

mod audio;
pub mod autostart;
mod desktop;
pub mod dialogs;
mod gnome;
mod hyprland;
mod input;
mod kde;
pub mod notifications;
mod pipewire;
mod screenshot;
mod sound_source;
mod sway;
mod system;
mod tray;
mod usb;
mod wlroots;

use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::events::EventSink;
use crate::platform::sockets::Sockets;
use crate::platform::{TrayStatus, linux_sockets, lock, process, signals};

pub use desktop::connect;
pub use system::{run, run_until};

/// Linux, as the core sees it.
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
        screenshot::screenshot_dir()
    }

    fn screenshot_path() -> Result<PathBuf> {
        screenshot::screenshot_path()
    }

    fn has_picture(path: &Path) -> bool {
        screenshot::has_picture(path)
    }

    fn encoder_drivers() -> Vec<String> {
        system::encoder_drivers()
    }

    fn hostname() -> String {
        system::hostname()
    }

    fn local_addresses() -> Vec<Ipv4Addr> {
        system::local_addresses()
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

    fn keep_adb_reverse(port: u16) {
        usb::keep_adb_reverse(port);
    }

    fn drop_adb_reverse() {
        usb::drop_adb_reverse();
    }

    fn usb_waiting() -> bool {
        usb::usb_waiting()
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

    fn single_instance(role: &str) -> Result<Self::Lock> {
        system::single_instance(role)
    }

    fn runs_already(e: &anyhow::Error) -> bool {
        lock::is_held(e)
    }

    fn held_by(e: &anyhow::Error) -> Option<u32> {
        lock::held_by(e)
    }

    fn serving() -> Option<u32> {
        system::serving()
    }

    fn watcher() -> Option<u32> {
        system::watcher()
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

/// Whether a connector is a laptop's own panel.
fn is_panel(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|p| connector.starts_with(p))
}

/// Whether output `name` is virtual (Prostir's on KDE or Hyprland, or KWin's for
/// another program), not a display of the PC.
fn named_virtual(name: &str) -> bool {
    name.starts_with("Virtual-") || name.starts_with(hyprland::PREFIX)
}

/// Premultiplied RGBA made straight, in place (a clear pixel stays all 0).
fn straighten(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for c in &mut p[..3] {
            *c = (u16::from(*c) * 255 + a / 2)
                .checked_div(a)
                .map_or(0, |v| v.min(255) as u8);
        }
    }
}

/// What each desktop's outputs give the encoder, by who feeds it: KWin's and Mutter's
/// streams come from PipeWire, Hyprland's and Sway's from the screencopy. For the test
/// that pins the encoder's pipelines.
#[cfg(test)]
pub fn encoder_inputs() -> Vec<(&'static str, crate::encoder::Input)> {
    vec![
        ("pipewire", pipewire::input_for(42, 144_000)),
        ("screencopy", wlroots::screencopy::input("Prostir-1")),
    ]
}

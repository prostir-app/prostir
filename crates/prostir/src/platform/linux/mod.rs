//! Linux: KDE Plasma, GNOME, Hyprland or Sway, picked at run time.

pub mod audio;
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
pub mod sound_source;
mod sway;
mod system;
pub mod tray;
mod usb;
mod wlroots;

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use anyhow::Result;

use crate::platform::process;

pub use desktop::connect;
pub use system::{run, run_until, serving, single_instance, watcher};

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

    fn start_detached(command: Command) -> std::io::Result<Child> {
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

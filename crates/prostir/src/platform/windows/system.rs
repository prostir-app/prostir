//! The system part on Windows: places, the PC's name, processes. The lock, what asks to
//! quit and the network have modules of their own. Not there yet: screenshots, what
//! the encoders' probe depends on, and a headset on USB.

use std::path::PathBuf;
use std::process::{Child, Command};

use anyhow::{Result, bail};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW,
};
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_RoamingAppData, SHGetKnownFolderPath,
};
use windows_sys::core::GUID;

use super::memory::from_wide;
use crate::i18n::t;

/// Where per-user settings go: the user's roaming application data (`%APPDATA%`).
pub fn config_home() -> Option<PathBuf> {
    known_folder(&FOLDERID_RoamingAppData)
}

/// Where per-user caches go: the user's local application data (`%LOCALAPPDATA%`),
/// which stays on this PC. The core makes its folder `prostir` there.
pub fn cache_home() -> Option<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

/// A folder of the user's, as the system's known folder `id` says (not the
/// environment, which a parent may change). None if the system has none for this user.
fn known_folder(id: &GUID) -> Option<PathBuf> {
    let mut path: *mut u16 = std::ptr::null_mut();
    // SAFETY: the folder's id, which the call only reads; flags 0 are the defaults and
    // no token means the current user; `path` is where it puts a string it allocates
    // (or null), freed below whatever the result.
    let result = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &raw mut path) };
    let dir = (result >= 0 && !path.is_null()).then(|| {
        // SAFETY: on success a string of UTF-16 units ending in a 0, copied before it
        // is freed below.
        PathBuf::from(unsafe { from_wide(path) })
    });
    // SAFETY: frees the string the call allocated; freeing null does nothing.
    unsafe { CoTaskMemFree(path.cast()) };
    dir
}

/// Wakes the sockets' watcher for the settings window (a named event later).
pub fn wake_watcher() -> bool {
    false
}

/// Starts `command` apart from this console: it has none, so closing this one does not
/// end it, and it is of a group of its own, so Ctrl+C here is not for it.
///
/// Two things follow from having no console. A console program it starts in turn (`adb`)
/// gets a console window of its own, unless started with `CREATE_NO_WINDOW`. And a
/// stderr handed down that is this console probably takes nothing from it (to be checked
/// on a PC); a file or a pipe does.
pub fn start_detached(mut command: Command) -> std::io::Result<Child> {
    use std::os::windows::process::CommandExt;
    command
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
}

/// Who started this process: Windows' autostart runs `prostir serve` itself, so a
/// bare `prostir` is never taken for one started at login.
pub fn launch_context() -> crate::login::Started {
    crate::login::Started::default()
}

/// Ends the process at once (see the Linux one): `ExitProcess` runs the libraries'
/// handlers, so this is the plain exit until a thread stuck in a driver needs more.
pub fn end_now(code: i32) -> ! {
    std::process::exit(code)
}

/// No session to take variables from.
pub fn import_session_environment() {}

/// Nothing is left behind yet.
pub fn clean_up_after_crash() {}

pub fn give_memory_back() {}

/// The graphics drivers the encoders' probe is kept for: none known yet.
pub fn encoder_drivers() -> Vec<String> {
    Vec::new()
}

/// The PC's name as the person gave it (`COMPUTERNAME` has it cut to 15 letters, all
/// capital); `windows` should it have none.
pub fn hostname() -> String {
    // The longest name of a host in DNS (63) and its 0, with room to spare.
    let mut name = [0u16; 256];
    let mut len = name.len() as u32;
    // SAFETY: a buffer of `len` units, which the call fills; it says in `len` how many
    // without the 0, or fails.
    let got = unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            name.as_mut_ptr(),
            &raw mut len,
        )
    };
    let name = name.get(..len as usize).unwrap_or_default();
    if got == 0 || name.is_empty() {
        return "windows".into();
    }
    String::from_utf16_lossy(name)
}

/// Where the time of the last notice of a new headset is kept.
pub fn notice_mark() -> PathBuf {
    std::env::temp_dir().join("prostir-notice")
}

/// Where screenshots go (the Pictures folder later).
pub fn screenshot_dir() -> PathBuf {
    std::env::temp_dir()
}

/// A new file for a screenshot: none yet.
pub fn screenshot_path() -> Result<PathBuf> {
    bail!("{}", t("pc-windows-no-screenshots-yet"))
}

/// Whether `path` is a file with something in it.
pub fn has_picture(path: &std::path::Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// A headset on USB (`adb reverse`): not looked for yet.
pub fn keep_adb_reverse(_port: u16) {}

pub fn drop_adb_reverse() {}

pub fn usb_waiting() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_folders_are_there() {
        let (settings, caches) = (config_home().unwrap(), cache_home().unwrap());
        assert!(settings.is_dir(), "{}", settings.display());
        assert!(caches.is_dir(), "{}", caches.display());
        assert_ne!(settings, caches);
    }

    #[test]
    fn the_pc_has_its_whole_name() {
        let name = hostname();
        let short = std::env::var("COMPUTERNAME").unwrap();
        let start: String = name.chars().take(15).collect();
        assert_eq!(start.to_uppercase(), short.to_uppercase());
    }

    /// The manifest is in the program (see `build.rs`): Windows scales nothing for it.
    #[test]
    fn the_program_is_aware_of_each_monitors_dpi() {
        use windows_sys::Win32::UI::HiDpi::{
            AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            GetThreadDpiAwarenessContext,
        };
        // SAFETY: no pointers: this thread's context (the process's, which nothing here
        // changes) and a constant one.
        let aware = unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        };
        assert_ne!(aware, 0);
    }
}

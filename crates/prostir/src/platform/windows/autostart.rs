//! Starting with the session: a value of the user's `Run` key, whose command line
//! (`"...\prostir.exe" serve`) Windows runs at sign-in. A person can also turn it off
//! in Settings or the Task Manager, which Windows keeps elsewhere: it is on here then,
//! and Windows does not run it.
//!
//! `prostir.exe` is a console program, so Windows opens a console window for it at
//! sign-in, and closing that window quits Prostir (`quit.rs`).

use std::io;
use std::ptr::null_mut;

use log::warn;
use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};

use super::memory::wide;
use crate::platform::windows_names::run_command;

/// Where autostart lives in the user's part of the registry (the tests make their own).
struct Entry<'a> {
    key: &'a str,
    value: &'a str,
}

/// The user's own programs that start with the session.
const RUN: Entry<'static> = Entry {
    key: r"Software\Microsoft\Windows\CurrentVersion\Run",
    value: "Prostir",
};

/// What a function of the registry returned, as a result.
fn done(code: u32) -> io::Result<()> {
    match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code.cast_signed())),
    }
}

impl Entry<'_> {
    /// Whether there is a command line.
    fn is_there(&self) -> bool {
        let (key, value) = (wide(self.key), wide(self.value));
        // SAFETY: a key that is always open and two strings ending in a 0; nothing is
        // read out, only whether a string of that name is there.
        done(unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        })
        .is_ok()
    }

    fn write(&self, command: &str) -> io::Result<()> {
        let (key, value, command) = (wide(self.key), wide(self.value), wide(command));
        // SAFETY: as above; the data is `command` with its 0, of the size given in
        // bytes.
        done(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command.as_slice()) as u32,
            )
        })
    }

    fn remove(&self) -> io::Result<()> {
        let (key, value) = (wide(self.key), wide(self.value));
        // SAFETY: a key that is always open and two strings ending in a 0.
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            code => done(code),
        }
    }
}

pub fn available() -> bool {
    true
}

pub fn enabled() -> bool {
    RUN.is_there()
}

pub fn set(on: bool) {
    let changed = if on {
        prostir_window::launch::this_program().and_then(|program| {
            let command = program.to_str().and_then(run_command).ok_or_else(|| {
                io::Error::other(format!(
                    "Windows does not run {} at sign-in: its path is too long or odd",
                    program.display()
                ))
            })?;
            RUN.write(&command)
        })
    } else {
        RUN.remove()
    };
    if let Err(e) = changed {
        warn!("cannot change autostart: {e}");
    }
}

/// The first start of Prostir for a user turns it on.
pub fn first_start() {
    set(true);
}

/// Nothing starts Prostir again before the next sign-in.
pub fn quit_until_login() {}

/// No autostart entry of 0.1 on Windows.
pub fn migrate() -> bool {
    false
}

/// No service of the system's starts it.
pub fn start_service() -> bool {
    false
}

pub fn start_in_user_manager(_args: &[&str]) -> bool {
    false
}

/// Nothing of the system holds the sockets on Windows: the watcher does.
pub fn socket_waits() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::RegDeleteTreeW;

    use super::*;

    /// The command line of `entry`, read back.
    fn read(entry: &Entry<'_>) -> String {
        let (key, value) = (wide(entry.key), wide(entry.value));
        let mut text = [0u16; 300];
        let mut len = size_of_val(&text) as u32;
        // SAFETY: as in `Entry::is_there`, with a buffer of `len` bytes to fill.
        done(unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                text.as_mut_ptr().cast(),
                &raw mut len,
            )
        })
        .unwrap();
        // Without the 0 at its end.
        String::from_utf16(&text[..len as usize / 2 - 1]).unwrap()
    }

    /// On a key of the test's own, never the user's `Run`.
    #[test]
    fn an_entry_is_written_replaced_and_removed() {
        let key = format!(r"Software\prostir-test-{}", std::process::id());
        let entry = Entry {
            key: &key,
            value: "Prostir",
        };
        assert!(!entry.is_there());
        entry.remove().expect("removing none is no error");
        entry.write(r#""C:\old\prostir.exe" serve"#).unwrap();
        entry.write(r#""C:\Ї\prostir.exe" serve"#).unwrap();
        assert!(entry.is_there());
        assert_eq!(read(&entry), r#""C:\Ї\prostir.exe" serve"#);
        entry.remove().unwrap();
        assert!(!entry.is_there());
        let key = wide(&key);
        // SAFETY: the key this test made, whose name lives through the call.
        done(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) }).unwrap();
    }
}

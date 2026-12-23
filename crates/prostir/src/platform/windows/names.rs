//! The names and lines the Windows platform gives to the system: the lock's name and
//! who may use it, who holds it, and the command line of autostart. Only text, so its
//! tests run on every system (`platform/mod.rs` declares it for them).

use std::path::{Path, PathBuf};

/// Prostir's folder in the user's own data: what the core makes in the caches' place
/// (Windows does not tell `prostir` from `Prostir`).
const FOLDER: &str = "prostir";

/// The longest command line Windows runs from the `Run` key, in UTF-16 units.
const LONGEST_RUN: usize = 260;

/// The name of the lock of the user `sid`; none for what is no SID. In the namespace
/// of the whole PC: a user is one user in every session (see `lock.rs`).
pub fn lock_name(sid: &str) -> Option<String> {
    is_sid(sid).then(|| format!("Global\\prostir-{sid}"))
}

/// The lock's owner and rights, in the security descriptor language: `sid` owns it and
/// may do everything, nobody else anything. None for what is no SID.
pub fn lock_rights(sid: &str) -> Option<String> {
    is_sid(sid).then(|| format!("O:{sid}D:P(A;;GA;;;{sid})"))
}

/// Whether `sid` is a SID as Windows writes one: `S-1-` and numbers with a hyphen
/// between them.
fn is_sid(sid: &str) -> bool {
    let number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    sid.strip_prefix("S-1-")
        .is_some_and(|numbers| numbers.split('-').all(number))
}

/// The file that says who holds the lock, in the user's local application data.
pub fn holder_file(local: &Path) -> PathBuf {
    local.join(FOLDER).join("prostir.lock")
}

/// What that file says: `serve 1234`, as the lock file on Linux.
pub fn holder_line(role: &str, pid: u32) -> String {
    format!("{role} {pid}")
}

/// The role and the process id of such a line.
pub fn read_holder(line: &str) -> Option<(&str, u32)> {
    let (role, pid) = line.trim().split_once(' ')?;
    Some((role, pid.parse().ok()?))
}

/// Whether the program at `path` is a Prostir, by its file's name.
pub fn names_prostir(path: &str) -> bool {
    path.rsplit(['\\', '/'])
        .next()
        .is_some_and(|file| file.to_lowercase().contains("prostir"))
}

/// The command line that starts `program` with the session: its path in quotes (it may
/// have spaces) and `serve`. None where Windows would not run it.
pub fn run_command(program: &str) -> Option<String> {
    if program.is_empty() || program.contains('"') {
        return None;
    }
    let command = format!("\"{program}\" serve");
    (command.encode_utf16().count() <= LONGEST_RUN).then_some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";

    /// One lock per user, the same in all of the user's sessions.
    #[test]
    fn the_lock_is_named_after_its_user() {
        assert_eq!(
            lock_name(SID).unwrap(),
            "Global\\prostir-S-1-5-21-1004336348-1177238915-682003330-1001"
        );
        assert_ne!(lock_name(SID), lock_name("S-1-5-18"));
    }

    /// Only the user owns the lock and has rights to it, inheriting none.
    #[test]
    fn the_lock_is_its_users_alone() {
        assert_eq!(
            lock_rights("S-1-5-18").unwrap(),
            "O:S-1-5-18D:P(A;;GA;;;S-1-5-18)"
        );
    }

    /// Anything but a SID would change the name's namespace or add rights.
    #[test]
    fn what_is_no_sid_names_nothing() {
        for odd in [
            "",
            "S-1-",
            "S-1-5-",
            "S-1--5",
            "S-2-5-18",
            "s-1-5-18",
            "WD",
            "S-1-5\\18",
            "S-1-5-18)(A;;GA;;;WD",
        ] {
            assert_eq!(lock_name(odd), None, "{odd}");
            assert_eq!(lock_rights(odd), None, "{odd}");
        }
    }

    #[test]
    fn the_holders_file_is_in_prostirs_folder_of_the_users_data() {
        let local = Path::new("base").join("Local");
        assert_eq!(
            holder_file(&local),
            local.join("prostir").join("prostir.lock")
        );
    }

    #[test]
    fn a_holder_is_read_as_it_was_written() {
        assert_eq!(holder_line("serve", 1234), "serve 1234");
        assert_eq!(read_holder("serve 1234"), Some(("serve", 1234)));
        assert_eq!(read_holder(" watcher 7\r\n"), Some(("watcher", 7)));
        for odd in ["", "serve", "serve ", "serve x", "serve -1", "serve 1 2"] {
            assert_eq!(read_holder(odd), None, "{odd:?}");
        }
    }

    /// The name of the file counts, not the folders it is in.
    #[test]
    fn a_prostir_is_known_by_its_file() {
        assert!(names_prostir(r"C:\Program Files\Prostir\prostir.exe"));
        assert!(names_prostir(r"D:\old\Prostir-0.2.0.EXE"));
        assert!(!names_prostir(r"C:\Program Files\Prostir\other.exe"));
        assert!(!names_prostir(r"C:\Windows\notepad.exe"));
        assert!(!names_prostir(""));
    }

    #[test]
    fn autostart_runs_serve_from_a_quoted_path() {
        assert_eq!(
            run_command(r"C:\Program Files\Prostir\prostir.exe").unwrap(),
            r#""C:\Program Files\Prostir\prostir.exe" serve"#
        );
        // A quote ends the path early, and what follows would run as something else.
        assert_eq!(run_command(r#"C:\a" b\prostir.exe"#), None);
        assert_eq!(run_command(""), None);
    }

    /// Windows takes at most 260 characters, counted in UTF-16.
    #[test]
    fn autostart_is_no_longer_than_windows_takes() {
        // Two quotes, a space and `serve` go with the path.
        let room = 260 - 8;
        assert!(run_command(&"a".repeat(room)).is_some());
        assert_eq!(run_command(&"a".repeat(room + 1)), None);
        assert!(run_command(&"ї".repeat(room)).is_some());
        assert_eq!(run_command(&"😀".repeat(room / 2 + 1)), None);
    }
}

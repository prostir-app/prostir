//! The lock of the one Prostir of a user: a named mutex, owned by the thread that took
//! it until it is dropped or the process ends (a mutex abandoned so counts as free).
//! Who holds it is in a file next to the caches (`serve 1234`), as on Linux; the
//! mutex alone decides, the file only names.
//!
//! The name is `Global\prostir-<the user's SID>`. Global, not of the session: a user
//! signed in twice (Remote Desktop on a server) is one user, and the port and the
//! monitors are the PC's. Another user, also one switched to without signing out, has
//! another SID and so a lock of their own.
//!
//! Anyone on the PC can make an object of that name first. All it does is keep Prostir
//! from starting, which a program that takes Prostir's port does as well:
//!
//! - Prostir's own mutex gives rights to its user only, so nobody else can open it,
//!   wait on it or take it over.
//! - One that is there already counts only if this user owns it. Any other is refused
//!   as not ours, and is not taken for a running Prostir.
//! - Any program of this user passes that check, one of Low integrity (a browser's
//!   sandbox, say) too: the owner is the user all the same. Such a program can hold the
//!   mutex and so keep Prostir from starting, which is all it gains.
//! - What the file says is used for a message and never to signal a process.

use std::io;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, HANDLE, WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{READ_CONTROL, SYNCHRONIZE};
use windows_sys::Win32::System::Threading::{
    CreateMutexExW, GetCurrentProcess, OpenMutexW, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ReleaseMutex,
    WaitForSingleObject,
};

use super::memory::{Local, from_wide, wide};
use crate::i18n::t;
use crate::platform::windows_names as names;

/// What Prostir asks of the mutex: to wait on it, and to read who owns it.
const RIGHTS: u32 = SYNCHRONIZE | READ_CONTROL;

/// No waiting for the mutex.
const NOW: Duration = Duration::ZERO;

/// How long taking the lock waits for it: [`Place::holder`] of another process owns the
/// mutex for a moment to see whether it is free, and that is no running Prostir.
const A_LOOK: Duration = Duration::from_millis(200);

/// The locks this process holds, by name. A mutex lets the thread that owns it take it
/// again, and a second taker is to be refused in the same thread too.
static HELD_HERE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn held_here() -> std::sync::MutexGuard<'static, Vec<String>> {
    HELD_HERE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Another process holds the lock: Prostir runs already. Says who, where known.
#[derive(Debug)]
pub struct Held(pub Option<u32>);

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(pid) => write!(f, "held by {pid}"),
            None => write!(f, "held by another process"),
        }
    }
}

impl std::error::Error for Held {}

/// Where the lock of a user is.
pub struct Place {
    sid: String,
    name: String,
    /// The file that says who holds it; none where there is no place for it.
    holder: Option<PathBuf>,
}

impl Place {
    /// The lock of the user this process runs as.
    pub fn of_this_user() -> Result<Self> {
        let sid = user_sid().context("cannot tell which user this is")?;
        let name = names::lock_name(&sid)
            .with_context(|| format!("the user's SID is not one: {sid:?}"))?;
        Ok(Self {
            sid,
            name,
            holder: super::system::cache_home().map(|local| names::holder_file(&local)),
        })
    }

    /// Takes the lock for `role`, or says who holds it ([`Held`]).
    pub fn take(self, role: &str) -> Result<Lock> {
        if held_here().contains(&self.name) {
            bail!(Held(Some(std::process::id())));
        }
        let mutex = self.open_or_make()?;
        if !own(&mutex, A_LOOK)? {
            bail!(Held(self.read_holder().map(|(_, pid)| pid)));
        }
        held_here().push(self.name.clone());
        let lock = Lock {
            mutex,
            place: self,
            of_this_thread: PhantomData,
        };
        if let Some(path) = &lock.place.holder {
            let line = names::holder_line(role, std::process::id());
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(path, line));
            // The lock holds without it: a second Prostir then names no process.
            if let Err(e) = written {
                log::warn!("cannot say who holds the lock in {}: {e}", path.display());
            }
        }
        Ok(lock)
    }

    /// The mutex, made or opened, once it is sure to be this user's.
    fn open_or_make(&self) -> Result<OwnedHandle> {
        let rights = names::lock_rights(&self.sid)
            .with_context(|| format!("the user's SID is not one: {:?}", self.sid))?;
        let mutex = match make(&self.name, &rights) {
            Ok(mutex) => mutex,
            // Another user's, who let nobody in, or an object of another kind.
            Err(e) if is_code(&e, ERROR_ACCESS_DENIED) || is_code(&e, ERROR_INVALID_HANDLE) => {
                log::warn!("the lock {} is not this user's: {e}", self.name);
                bail!("{}", t("pc-windows-the-lock-is-not-this-users"));
            }
            Err(e) => return Err(e).with_context(|| format!("cannot make the lock {}", self.name)),
        };
        let owner = owner(&mutex).with_context(|| format!("whose is the lock {}", self.name))?;
        if owner != self.sid {
            log::warn!("the lock {} belongs to {owner}", self.name);
            bail!("{}", t("pc-windows-the-lock-is-not-this-users"));
        }
        Ok(mutex)
    }

    /// The role and process id of who holds the lock, as its file says, if that process
    /// is a Prostir: the file may be left of one that was ended.
    fn read_holder(&self) -> Option<(String, u32)> {
        let line = std::fs::read_to_string(self.holder.as_ref()?).ok()?;
        let (role, pid) = names::read_holder(&line)?;
        is_prostir(pid).then(|| (role.to_owned(), pid))
    }

    /// The process that holds the lock as `role`, if a Prostir does.
    pub fn holder(&self, role: &str) -> Option<u32> {
        if !held_here().contains(&self.name) {
            let name = wide(&self.name);
            // SAFETY: a string ending in a 0 that lives through the call.
            let mutex = unsafe { OpenMutexW(RIGHTS, 0, name.as_ptr()) };
            let mutex = handle(mutex).ok()?;
            if owner(&mutex).ok()? != self.sid {
                return None;
            }
            // Taken only to see whether it can be, and let go at once.
            if own(&mutex, NOW).ok()? {
                release(&mutex);
                return None;
            }
        }
        let (who, pid) = self.read_holder()?;
        (who == role).then_some(pid)
    }
}

/// The lock taken: held until it is dropped, on the thread that took it (only that one
/// can let go of a mutex, so the lock does not go to another).
pub struct Lock {
    mutex: OwnedHandle,
    place: Place,
    of_this_thread: PhantomData<*const ()>,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // The file first, while no other Prostir can have written its own.
        if let Some(path) = &self.place.holder {
            let _ = std::fs::remove_file(path);
        }
        held_here().retain(|name| *name != self.place.name);
        release(&self.mutex);
    }
}

/// A handle the system just returned: `Err` with its last error where it is null.
/// Called right after the function that returned it, which set that error.
fn handle(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a valid handle just made for this process, which nothing else closes.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn is_code(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code.cast_signed())
}

/// Makes the mutex `name` with `rights` (the security descriptor language), or opens
/// the one there is. Not owned yet: `own` asks for that, the same way for both.
fn make(name: &str, rights: &str) -> io::Result<OwnedHandle> {
    let (name, rights) = (wide(name), wide(rights));
    let mut descriptor = Local(null_mut());
    // SAFETY: a string ending in a 0, and a place for the pointer to the descriptor,
    // which the call allocates and `Local` frees; its size is not asked for.
    let read = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor.0,
            null_mut(),
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: the attributes, the descriptor they point to and the name all live
    // through the call, which only reads them.
    handle(unsafe { CreateMutexExW(&raw const attributes, name.as_ptr(), 0, RIGHTS) })
}

/// Makes this thread the owner of `mutex` if nobody owns it or its owner lets go within
/// `wait`; whether it is now. One whose owner ended without letting go is free: what the lock guards
/// is only that one runs, and that one does not.
fn own(mutex: &OwnedHandle, wait: Duration) -> io::Result<bool> {
    let wait = u32::try_from(wait.as_millis()).map_err(io::Error::other)?;
    // SAFETY: a mutex open with the right to wait on it.
    match unsafe { WaitForSingleObject(mutex.as_raw_handle(), wait) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        other => Err(io::Error::other(format!("waiting ended with {other}"))),
    }
}

/// Lets go of `mutex`, which this thread owns.
fn release(mutex: &OwnedHandle) {
    // SAFETY: an open mutex; of a thread that does not own it the call only fails.
    if unsafe { ReleaseMutex(mutex.as_raw_handle()) } == 0 {
        log::warn!("cannot let go of the lock: {}", io::Error::last_os_error());
    }
}

/// The SID of the owner of `mutex`, as text.
fn owner(mutex: &OwnedHandle) -> io::Result<String> {
    let mut sid: PSID = null_mut();
    let mut descriptor = Local(null_mut());
    // SAFETY: a mutex open with the right to read its descriptor; the two places are
    // filled with a descriptor the call allocates, which `Local` frees, and a pointer
    // into it. Nothing else is asked for.
    let code = unsafe {
        GetSecurityInfo(
            mutex.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut sid,
            null_mut(),
            null_mut(),
            null_mut(),
            &raw mut descriptor.0,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code.cast_signed()));
    }
    // SAFETY: the owner the call found, in the descriptor that lives until the end.
    unsafe { sid_text(sid) }
}

/// `sid` as text (`S-1-5-...`).
///
/// # Safety
/// `sid` is null or points to a valid SID that lives through the call.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    if sid.is_null() {
        return Err(io::Error::other("no owner"));
    }
    let mut text: *mut u16 = null_mut();
    // SAFETY: a valid SID (the caller's promise) and a place for the pointer to the
    // string the call allocates.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let text = Local(text.cast());
    // SAFETY: the string the call made, ending in a 0, freed only after the copy.
    let sid = unsafe { from_wide(text.0.cast()) };
    sid.into_string()
        .map_err(|odd| io::Error::other(format!("an odd SID: {}", odd.display())))
}

/// The SID of the user this process runs as, as text.
fn user_sid() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: this process's own pseudo handle, and a place for the token's handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = handle(token)?;
    // Room for the longest SID (68 bytes) after the structure that points to it, in
    // units that align it.
    let mut room = [0u64; 16];
    const { assert!(align_of::<TOKEN_USER>() <= align_of::<u64>()) };
    let mut len = 0;
    // SAFETY: a token open for queries, and a buffer of the size given, which the call
    // fills or fails.
    let got = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            room.as_mut_ptr().cast(),
            size_of_val(&room) as u32,
            &raw mut len,
        )
    };
    if got == 0 {
        return Err(io::Error::last_os_error());
    }
    assert!(
        len as usize >= size_of::<TOKEN_USER>(),
        "a whole TOKEN_USER"
    );
    // SAFETY: the call filled the buffer with a TOKEN_USER (checked above to fit and
    // to be aligned there), whose SID is in the same buffer.
    let user = unsafe { &*room.as_ptr().cast::<TOKEN_USER>() };
    // SAFETY: the SID in `room`, which lives through the call.
    unsafe { sid_text(user.User.Sid) }
}

/// Whether process `pid` is a Prostir (this program, or another build of it), so a
/// process id that came back to another program is not taken for one.
fn is_prostir(pid: u32) -> bool {
    // SAFETY: no pointers; a process that is gone or not to be asked gives null.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let Ok(process) = handle(process) else {
        return false;
    };
    // The longest path there is; a shorter buffer would fail for a long one.
    let mut path = vec![0u16; 32_768];
    let mut len = path.len() as u32;
    // SAFETY: a process open for this query, and a buffer of `len` units.
    let got = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &raw mut len)
    };
    let path = path.get(..len as usize).unwrap_or_default();
    got != 0 && names::names_prostir(&String::from_utf16_lossy(path))
}

/// Whether `e` says Prostir runs already (its lock is held).
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method of a trait object reads worse as a path"
)]
pub fn is_held(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<Held>())
}

/// The process id of whoever holds the lock, where `e` says Prostir runs already.
pub fn held_by(e: &anyhow::Error) -> Option<u32> {
    e.chain().find_map(|c| c.downcast_ref::<Held>())?.0
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use anyhow::anyhow;

    use super::*;
    use crate::platform::windows::test_child;

    /// A lock of the test's own, apart from the user's and from other tests'.
    fn place(test: &str) -> Place {
        let id = format!("{test}-{}", std::process::id());
        at(
            &format!("Global\\prostir-test-{id}"),
            &std::env::temp_dir().join(format!("prostir-{id}.lock")),
        )
    }

    fn at(name: &str, holder: &Path) -> Place {
        Place {
            sid: user_sid().unwrap(),
            name: name.into(),
            holder: Some(holder.into()),
        }
    }

    #[test]
    fn this_users_lock_has_a_name_and_a_file() {
        let place = Place::of_this_user().unwrap();
        assert!(
            place.name.starts_with("Global\\prostir-S-1-"),
            "{}",
            place.name
        );
        assert!(place.holder.unwrap().is_absolute());
    }

    /// One holder at a time, which says who it is; free again once dropped.
    #[test]
    fn one_holder_who_says_who_it_is() {
        let new = || place("one");
        assert_eq!(new().holder("serve"), None);
        let held = new().take("serve").unwrap();
        assert_eq!(new().holder("serve"), Some(std::process::id()));
        assert_eq!(new().holder("watcher"), None, "another role");
        let again = new().take("serve").err().unwrap().context("runs already");
        assert!(is_held(&again), "{again:#}");
        assert_eq!(held_by(&again), Some(std::process::id()));
        assert!(!is_held(&anyhow!("another error")));
        drop(held);
        assert_eq!(new().holder("serve"), None, "let go");
        drop(new().take("watcher").unwrap());
    }

    /// The second instance: another process finds the lock held, and by whom.
    #[test]
    fn a_second_instance_is_refused() {
        let place = place("second");
        let (name, holder) = (place.name.clone(), place.holder.clone().unwrap());
        let start = || {
            test_child("lock::tests::the_second_instance")
                .env("PROSTIR_TEST_LOCK", &name)
                .env("PROSTIR_TEST_HOLDER", &holder)
                .env("PROSTIR_TEST_PID", std::process::id().to_string())
                .status()
                .unwrap()
                .code()
        };
        let held = place.take("serve").unwrap();
        assert_eq!(start(), Some(REFUSED));
        drop(held);
        assert_eq!(start(), Some(TOOK), "free once let go");
        // That one ended without letting go: the lock is free all the same.
        drop(at(&name, &holder).take("serve").unwrap());
    }

    const REFUSED: i32 = 41;
    const TOOK: i32 = 42;

    #[test]
    #[ignore = "the other process of `a_second_instance_is_refused`, which starts it"]
    fn the_second_instance() {
        let var = |name: &str| std::env::var(name).ok();
        let (Some(name), Some(holder)) = (var("PROSTIR_TEST_LOCK"), var("PROSTIR_TEST_HOLDER"))
        else {
            return;
        };
        let place = at(&name, Path::new(&holder));
        let seen = place.holder("serve");
        let code = match place.take("serve") {
            Ok(_lock) => TOOK,
            Err(e) => {
                let by = held_by(&e).map(|pid| pid.to_string());
                assert_eq!(by, var("PROSTIR_TEST_PID"), "{e:#}");
                assert_eq!(seen, held_by(&e));
                REFUSED
            }
        };
        // Without dropping the lock, as a program that is ended.
        std::process::exit(code);
    }

    /// The owner ended without letting go, while another still has the mutex open.
    #[test]
    fn an_abandoned_lock_is_free() {
        let place = place("abandoned");
        let mutex = place.open_or_make().unwrap();
        std::thread::scope(|s| {
            // Joined, as the scope alone does not wait for the system's thread to end,
            // and the mutex is abandoned only then.
            s.spawn(|| assert!(own(&mutex, NOW).unwrap()))
                .join()
                .unwrap();
        });
        drop(place.take("serve").unwrap());
    }

    /// Another process that only looks whether the lock is free owns it for a moment:
    /// Prostir starts all the same.
    #[test]
    fn a_look_at_the_lock_does_not_stop_a_start() {
        let place = place("look");
        let mutex = place.open_or_make().unwrap();
        let (tell, looks) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                assert!(own(&mutex, NOW).unwrap());
                tell.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                release(&mutex);
            });
            looks.recv().unwrap();
            drop(place.take("serve").unwrap());
        });
    }

    /// The file of a Prostir that was ended may name what is another program by now.
    #[test]
    fn a_process_that_is_no_prostir_is_not_named() {
        let place = place("stale");
        let file = place.holder.clone().unwrap();
        std::fs::write(&file, names::holder_line("serve", 0)).unwrap();
        assert_eq!(place.read_holder(), None);
        std::fs::write(&file, names::holder_line("serve", std::process::id())).unwrap();
        assert_eq!(
            place.read_holder(),
            Some(("serve".into(), std::process::id()))
        );
        std::fs::remove_file(&file).unwrap();
    }

    /// A name taken by another's object stops Prostir and is no running Prostir. The
    /// Administrators' stands in for another user's: only a program that runs as
    /// administrator can make one, as the CI's does.
    #[test]
    fn a_lock_of_another_owner_is_refused() {
        let place = place("other");
        let Ok(_theirs) = make(&place.name, "O:BAD:(A;;GA;;;WD)") else {
            // Past the test harness, which hides what a test that passes prints.
            let _ = writeln!(
                io::stderr(),
                "a_lock_of_another_owner_is_refused checked NOTHING: not an administrator"
            );
            return;
        };
        assert_eq!(place.holder("serve"), None);
        let refused = place.take("serve").err().unwrap();
        assert!(!is_held(&refused), "{refused:#}");
    }

    /// Nor is an object of another owner's that lets nobody in.
    #[test]
    fn a_lock_that_lets_nobody_in_is_refused() {
        let place = place("closed");
        // This user's own, with an empty list of rights.
        let _theirs = make(&place.name, &format!("O:{}D:P", place.sid)).unwrap();
        // The owner may still read whose it is, but not wait on it.
        assert_eq!(place.holder("serve"), None);
        let refused = place.take("serve").err().unwrap();
        assert!(!is_held(&refused), "{refused:#}");
    }

    #[test]
    fn a_process_that_is_no_prostir_holds_nothing() {
        assert!(is_prostir(std::process::id()), "this test's program is one");
        assert!(!is_prostir(0));
        let mut other = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let taken = is_prostir(other.id());
        let _ = other.kill();
        let _ = other.wait();
        assert!(!taken);
    }
}

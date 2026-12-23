//! What asks Prostir to quit on Windows, in place of Linux's signals. Which of it
//! comes depends on how the program was started:
//!
//! - With a console: Ctrl+C, Ctrl+Break and the console closing come to a handler of
//!   the console's events. `prostir.exe` is a console program, so that is a start from
//!   a terminal and also the start with the session: Windows then opens a console
//!   window for it, and closing that window quits Prostir. Only one started apart
//!   (`DETACHED_PROCESS`) has no console, and none of these comes.
//! - Every way of starting: `WM_ENDSESSION` when the user signs out or the PC shuts
//!   down, and `WM_CLOSE` from another program, come to a hidden window. The console
//!   says nothing of the session to a program that has user32.dll loaded, as this one
//!   does. The window is an ordinary one that is never shown: a message-only window
//!   hears no broadcasts.
//! - An installer that replaces files in use (the Restart Manager) sends these two to
//!   programs with a window. What it does with a console program whose window is hidden
//!   is not documented: to be checked on a PC.
//!
//! Both callbacks hand the ask to one thread, which quits as Linux's does. Where
//! Windows ends the process as soon as the callback returns, the callback waits.
//!
//! Another Prostir asks this one to quit through the local API, which has no transport
//! on Windows yet; the settings window is asked for through the sockets' watcher, which
//! is not there yet either.

use std::io;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use log::{info, warn};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassExW,
    WM_CLOSE, WM_ENDSESSION, WNDCLASSEXW,
};
use windows_sys::core::BOOL;

use super::memory::wide;
use crate::platform::windows_asks::Ask;

/// The class of the hidden window.
const CLASS: &str = "ProstirQuit";

/// Where the callbacks send what asked: they get no data of the program's own.
static ASKED: OnceLock<Sender<Ask>> = OnceLock::new();

/// When the program leaves at the latest, set once something asked. A later ask can
/// make it sooner.
static QUIT_BY: Mutex<Option<Instant>> = Mutex::new(None);

/// See [`crate::platform::Os::quit_by`].
pub fn quit_by() -> Option<Instant> {
    *QUIT_BY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets what asks the program to quit end it cleanly: `on_quit` is called with what
/// asked, on a thread of its own, once. If the normal way out does not finish in the
/// time there is, the program leaves.
pub fn on_quit_request(on_quit: impl FnOnce(&'static str) + Send + 'static) {
    let (asked, asks) = mpsc::channel();
    if ASKED.set(asked).is_err() {
        warn!("what asks to quit is followed already");
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("quit".into())
        .spawn(move || {
            // The sender is never dropped, so this waits until something asks.
            let Ok(ask) = asks.recv() else { return };
            info!("{} received: quitting", ask.name());
            on_quit(ask.name());
            // Each later ask ends the wait, as it may have left less time.
            while let Some(left) = quit_by()
                .and_then(|by| by.checked_duration_since(Instant::now()))
                .filter(|left| *left > Duration::ZERO)
            {
                if let Ok(ask) = asks.recv_timeout(left) {
                    info!("{} received while quitting", ask.name());
                }
            }
            warn!("did not quit in time: leaving");
            crate::platform::clean_up_after_crash();
            std::process::exit(1);
        });
    if let Err(e) = spawned {
        // The console's own handler still ends the program.
        warn!("cannot follow what asks to quit: {e}");
        return;
    }
    // SAFETY: `on_console` has the signature asked for and is there for the life of the
    // process. Without a console the call works and the handler is never called.
    if unsafe { SetConsoleCtrlHandler(Some(on_console), 1) } == 0 {
        warn!(
            "cannot follow the console's events: {}",
            io::Error::last_os_error()
        );
    }
    let spawned = std::thread::Builder::new()
        .name("quit-window".into())
        .spawn(|| {
            if let Err(e) = follow_the_session() {
                warn!("cannot follow the end of the session: {e}");
            }
        });
    if let Err(e) = spawned {
        warn!("cannot follow the end of the session: {e}");
    }
}

/// Passes `ask` on, and returns once the callback it came to may return.
fn pass_on(ask: Ask) {
    {
        // Before the "quit" thread hears of it, which reads the time.
        let mut by = QUIT_BY.lock().unwrap_or_else(PoisonError::into_inner);
        *by = Some(ask.leave_by(Instant::now(), *by));
    }
    if let Some(asked) = ASKED.get() {
        let _ = asked.send(ask);
    }
    if ask.ends_after_the_callback() {
        // The program ends meanwhile, and this thread with it; the "quit" thread sees
        // to that within the time. A little longer, so that it is the one to do it.
        std::thread::sleep(ask.within() + Duration::from_millis(500));
    }
}

/// The handler of the console's events, which the system calls on a thread it makes. A
/// panic would end the process (`extern "system"` lets none out).
unsafe extern "system" fn on_console(event: u32) -> BOOL {
    match Ask::of_console(event) {
        Some(ask) => {
            pass_on(ask);
            1
        }
        None => 0,
    }
}

/// The hidden window's messages. A panic would end the process, as in [`on_console`].
unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // Not destroyed: the session may still end while the program quits.
        WM_CLOSE => {
            pass_on(Ask::WindowClosed);
            0
        }
        // 0 says the session goes on after all.
        WM_ENDSESSION => {
            if wparam != 0 {
                pass_on(Ask::SessionEnds);
            }
            0
        }
        // `WM_QUERYENDSESSION` too, whose default answer is yes: the quitting is for
        // once it is sure.
        // SAFETY: the arguments of this call, passed on as they came.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// Makes the hidden window and hands out its messages, for the life of the process.
fn follow_the_session() -> io::Result<()> {
    let class = wide(CLASS);
    // SAFETY: null asks for this program's own module, which is always there.
    let program = unsafe { GetModuleHandleW(null()) };
    let description = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(on_message),
        hInstance: program,
        lpszClassName: class.as_ptr(),
        ..WNDCLASSEXW::default()
    };
    // SAFETY: a whole description, whose name lives through the call and whose
    // function is there for the life of the process.
    if unsafe { RegisterClassExW(&raw const description) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the class registered above under a name that lives through the call; no
    // parent, menu or data. Never shown: the style has no WS_VISIBLE.
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            program,
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut message = MSG::default();
    loop {
        // SAFETY: a place for one message; every window of this thread.
        match unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } {
            -1 => return Err(io::Error::last_os_error()),
            0 => return Ok(()),
            _ => {
                // SAFETY: the message the call above filled in.
                unsafe { DispatchMessageW(&raw const message) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Stdio};

    use windows_sys::Win32::System::Console::{
        AllocConsole, CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent, GetConsoleCP, GetStdHandle,
        STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_QUERYENDSESSION,
    };

    use super::*;
    use crate::platform::windows::test_child;

    const LONG: Duration = Duration::from_secs(30);

    /// The code the other process ends with once `on_quit` was called for `ask`.
    fn code_of(name: &str) -> i32 {
        let all = [
            Ask::CtrlC,
            Ask::CtrlBreak,
            Ask::ConsoleClosed,
            Ask::WindowClosed,
            Ask::SessionEnds,
        ];
        let at = all.iter().position(|a| a.name() == name).unwrap();
        50 + i32::try_from(at).unwrap()
    }

    #[test]
    #[ignore = "the other process of the tests below, which start it"]
    fn the_program_asked_to_quit() {
        if std::env::var_os("PROSTIR_TEST_QUIT").is_none() {
            return;
        }
        let (tell, told) = mpsc::channel();
        on_quit_request(move |why| {
            assert!(quit_by().is_some_and(|by| by > Instant::now()));
            let _ = tell.send(why);
        });
        // Past the test harness, which keeps what `println!` says.
        let mut out = io::stdout();
        writeln!(out, "\nready").unwrap();
        out.flush().unwrap();
        // The normal way out, as the control loop's.
        let code = told.recv_timeout(LONG).map_or(1, code_of);
        std::process::exit(code);
    }

    /// Reads what `child` says until it is ready.
    fn wait_ready(child: &mut Child) {
        let said = BufReader::new(child.stdout.take().unwrap());
        let ready = said.lines().map_while(Result::ok).any(|l| l == "ready");
        assert!(ready, "the program ended before it was ready");
    }

    /// The hidden window of process `pid`, which comes a moment after it is ready.
    fn window_of(pid: u32) -> HWND {
        let class = wide(CLASS);
        let until = Instant::now() + LONG;
        loop {
            let mut window = null_mut();
            loop {
                // SAFETY: top-level windows of a class whose name lives through the
                // call, after the last one found.
                window = unsafe { FindWindowExW(null_mut(), window, class.as_ptr(), null()) };
                if window.is_null() {
                    break;
                }
                let mut of = 0;
                // SAFETY: a window (one that is gone gives 0) and a place for the id.
                unsafe { GetWindowThreadProcessId(window, &raw mut of) };
                if of == pid {
                    return window;
                }
            }
            assert!(Instant::now() < until, "no hidden window");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends the other process should the test fail before it does.
    struct Ends(Child);

    impl Drop for Ends {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Started apart from the console, as `start_detached` does it.
    fn detached() -> Ends {
        let mut command = test_child("quit::tests::the_program_asked_to_quit");
        command.env("PROSTIR_TEST_QUIT", "1").stdout(Stdio::piped());
        let mut child = Ends(super::super::system::start_detached(command).unwrap());
        wait_ready(&mut child.0);
        child
    }

    fn post(window: HWND, message: u32, wparam: WPARAM) {
        // SAFETY: a window's handle and plain numbers.
        assert_ne!(unsafe { PostMessageW(window, message, wparam, 0) }, 0);
    }

    #[test]
    fn ctrl_break_in_the_console_quits() {
        // SAFETY: no arguments.
        if unsafe { GetConsoleCP() } == 0 {
            // The tests run without a console. A new one may take the place of the
            // standard handles, and what the tests say after would be lost in it.
            let kinds = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
            // SAFETY: plain numbers that name this process's standard handles.
            let kept = kinds.map(|kind| (kind, unsafe { GetStdHandle(kind) }));
            // SAFETY: no arguments.
            assert_ne!(unsafe { AllocConsole() }, 0);
            for (kind, handle) in kept {
                // SAFETY: the handle this process had there, which is still open.
                assert_ne!(unsafe { SetStdHandle(kind, handle) }, 0);
            }
        }
        let mut child = Ends(
            test_child("quit::tests::the_program_asked_to_quit")
                .env("PROSTIR_TEST_QUIT", "1")
                .stdout(Stdio::piped())
                // A group of its own, so the event is for it and not for the tests.
                .creation_flags(CREATE_NEW_PROCESS_GROUP)
                .spawn()
                .unwrap(),
        );
        wait_ready(&mut child.0);
        // SAFETY: plain numbers: the event and the group, named after its first process.
        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.0.id()) };
        assert_ne!(sent, 0, "{}", io::Error::last_os_error());
        let code = child.0.wait().unwrap().code();
        assert_eq!(code, Some(code_of(Ask::CtrlBreak.name())));
    }

    #[test]
    fn a_detached_program_quits_when_the_session_ends() {
        let mut child = detached();
        let window = window_of(child.0.id());
        // Asked whether it may end, and it does not after all: nothing quits.
        post(window, WM_QUERYENDSESSION, 0);
        post(window, WM_ENDSESSION, 0);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(child.0.try_wait().unwrap(), None);
        post(window, WM_ENDSESSION, 1);
        let code = child.0.wait().unwrap().code();
        assert_eq!(code, Some(code_of(Ask::SessionEnds.name())));
    }

    #[test]
    fn a_detached_program_quits_when_asked_to_close() {
        let mut child = detached();
        post(window_of(child.0.id()), WM_CLOSE, 0);
        let code = child.0.wait().unwrap().code();
        assert_eq!(code, Some(code_of(Ask::WindowClosed.name())));
    }
}

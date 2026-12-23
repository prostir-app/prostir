//! What asks Prostir to quit on Windows, and how long it leaves. Only the rules:
//! `quit.rs` hears it from the system. Their tests run on every system
//! (`platform/mod.rs` declares this module for them).

use std::time::{Duration, Instant};

/// How long quitting may take where nothing presses, as after a signal on Linux (see
/// `platform/posix/signals.rs`): longer than a normal quit takes.
const AT_EASE: Duration = Duration::from_secs(12);

/// How long it may take where Windows ends the process itself: 5 s after it says so
/// (its default), less a second to leave by.
const PRESSED: Duration = Duration::from_secs(4);

/// What asked the program to quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    CtrlC,
    CtrlBreak,
    /// The console's window closed.
    ConsoleClosed,
    /// Its hidden window was asked to close (another program, an installer).
    WindowClosed,
    /// The user signs out, or the PC shuts down or restarts. Perhaps also an installer
    /// that replaces the program's files (the Restart Manager): to be checked, see
    /// `quit.rs`.
    SessionEnds,
}

impl Ask {
    /// The console event `event` (`CTRL_C_EVENT` and on); none for one that is unknown.
    pub fn of_console(event: u32) -> Option<Self> {
        Some(match event {
            0 => Self::CtrlC,
            1 => Self::CtrlBreak,
            2 => Self::ConsoleClosed,
            // Signing out and shutting down.
            5 | 6 => Self::SessionEnds,
            _ => return None,
        })
    }

    /// Its name, for the log.
    pub fn name(self) -> &'static str {
        match self {
            Self::CtrlC => "Ctrl+C",
            Self::CtrlBreak => "Ctrl+Break",
            Self::ConsoleClosed => "the console closing",
            Self::WindowClosed => "WM_CLOSE",
            Self::SessionEnds => "WM_ENDSESSION",
        }
    }

    /// Whether Windows ends the process once its callback returns, so the callback
    /// waits while the program quits.
    pub fn ends_after_the_callback(self) -> bool {
        matches!(self, Self::ConsoleClosed | Self::SessionEnds)
    }

    /// How long quitting may take.
    pub fn within(self) -> Duration {
        if self.ends_after_the_callback() {
            PRESSED
        } else {
            AT_EASE
        }
    }

    /// When the program leaves at the latest, asked this at `now`; `by` is what an
    /// earlier ask left, which a later one can shorten and never lengthen.
    pub fn leave_by(self, now: Instant, by: Option<Instant>) -> Instant {
        let mine = now + self.within();
        by.map_or(mine, |by| by.min(mine))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers of the console's events, from its documentation.
    #[test]
    fn the_consoles_events() {
        assert_eq!(Ask::of_console(0), Some(Ask::CtrlC));
        assert_eq!(Ask::of_console(1), Some(Ask::CtrlBreak));
        assert_eq!(Ask::of_console(2), Some(Ask::ConsoleClosed));
        assert_eq!(Ask::of_console(5), Some(Ask::SessionEnds));
        assert_eq!(Ask::of_console(6), Some(Ask::SessionEnds));
        for unknown in [3, 4, 7, u32::MAX] {
            assert_eq!(Ask::of_console(unknown), None, "{unknown}");
        }
    }

    /// The log tells them apart.
    #[test]
    fn each_has_its_name() {
        let mut names = [
            Ask::CtrlC,
            Ask::CtrlBreak,
            Ask::ConsoleClosed,
            Ask::WindowClosed,
            Ask::SessionEnds,
        ]
        .map(Ask::name)
        .to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 5, "{names:?}");
    }

    /// Windows waits 5 s for a console that closes and for a session that ends, and
    /// without a limit for the rest: a normal quit takes up to 9 s.
    #[test]
    fn quitting_ends_before_windows_ends_it() {
        for ask in [Ask::ConsoleClosed, Ask::SessionEnds] {
            assert!(ask.ends_after_the_callback(), "{ask:?}");
            assert!(ask.within() < Duration::from_secs(5), "{ask:?}");
        }
        for ask in [Ask::CtrlC, Ask::CtrlBreak, Ask::WindowClosed] {
            assert!(!ask.ends_after_the_callback(), "{ask:?}");
            assert!(ask.within() > Duration::from_secs(9), "{ask:?}");
        }
    }

    /// Signing out after Ctrl+C: Windows then ends the process sooner than Ctrl+C let
    /// it take. A second Ctrl+C gives no more time than the first.
    #[test]
    fn a_later_ask_only_shortens_the_time() {
        let start = Instant::now();
        let after = |s| start + Duration::from_secs(s);
        let first = Ask::CtrlC.leave_by(start, None);
        assert_eq!(first, start + Ask::CtrlC.within());
        let pressed = Ask::SessionEnds.leave_by(after(2), Some(first));
        assert_eq!(pressed, after(2) + Ask::SessionEnds.within());
        assert_eq!(Ask::CtrlC.leave_by(after(3), Some(first)), first);
        assert_eq!(Ask::CtrlC.leave_by(after(3), Some(pressed)), pressed);
        // Little is left of the first ask's time: the later one adds none.
        assert_eq!(Ask::SessionEnds.leave_by(after(11), Some(first)), first);
    }
}

//! The operating system as one trait: what it gives the program besides the desktop
//! (the desktop is `contract.rs`'s). [`Os`] is implemented once per operating system
//! (`linux::Os`, `windows::Os`, and `fake::Os` for the end-to-end tests); a build has
//! one of them, picked with `cfg` in `platform/mod.rs`, so calls are plain static ones.
//!
//! The trait is the only place that says the signatures. The core never reaches an
//! implementation past it: `platform/mod.rs` gives the core functions that call the
//! trait's, and the functions the implementations are made of are private to
//! `platform/`. So a signature changed for one operating system does not build there
//! until it is changed here, and then no other builds until it follows.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use anyhow::Result;

/// What an operating system gives the program, the same functions from each.
pub trait Os {
    // The system: places of files, the PC's name and addresses, processes, USB.

    /// Where per-user settings go; none where the system has no place for them.
    fn config_home() -> Option<PathBuf>;

    /// Where per-user caches go; none where there is no place for them.
    fn cache_home() -> Option<PathBuf>;

    /// Where the time of the last notice of a new headset is kept, for every program of
    /// this user (see `door::notice_due`).
    fn notice_mark() -> PathBuf;

    /// Where screenshots go.
    fn screenshot_dir() -> PathBuf;

    /// A new, empty file there, of a name no other file has.
    fn screenshot_path() -> Result<PathBuf>;

    /// Whether `path` is a file with something in it.
    fn has_picture(path: &Path) -> bool;

    /// What decides what the video encoders do, besides GStreamer (the graphics cards
    /// and their drivers): a probe of the encoders is kept until one of these changes.
    fn encoder_drivers() -> Vec<String>;

    /// The PC's name, for the headset's list of PCs.
    fn hostname() -> String;

    /// The PC's own IPv4 addresses, as a person types one into the headset.
    fn local_addresses() -> Vec<Ipv4Addr>;

    /// Takes what says which desktop the program runs on from the user's session, where
    /// the program was started without it.
    ///
    /// Called while no other thread reads the environment.
    fn import_session_environment();

    /// Removes what a run that crashed left behind.
    fn clean_up_after_crash();

    /// Hands the memory freed after a session back to the system.
    fn give_memory_back();

    /// Makes the system write no core dump of this process should it crash: one would
    /// hold keys and what the screens showed.
    fn no_core_dumps();

    /// Who started this process, for a bare `prostir` at login.
    fn launch_context() -> crate::login::Started;

    /// Starts `command` apart from this terminal, whose closing does not end it.
    fn start_detached(command: Command) -> std::io::Result<Child>;

    /// Ends the process at once, without the exit handlers of the libraries it loaded:
    /// for a thread left inside one of them (a probe of an encoder that hangs in its
    /// driver), which those handlers would tear down under it. What is kept is saved
    /// before.
    fn end_now(code: i32) -> !;

    /// Keeps `adb reverse` set up for a headset on USB, which then reaches the PC's
    /// `port` through 127.0.0.1. Started once.
    fn keep_adb_reverse(port: u16);

    /// Removes what [`Os::keep_adb_reverse`] set up, as the program quits.
    fn drop_adb_reverse();

    /// Whether a headset on USB waits for its `adb reverse` now.
    fn usb_waiting() -> bool;
}

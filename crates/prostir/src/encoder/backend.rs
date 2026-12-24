//! What does the encoding below an [`super::Encoder`]: GStreamer today
//! (`gst_backend.rs`), and whatever else encodes later (Media Foundation on Windows
//! gives frames and takes settings in a way of its own).
//!
//! An encoder is built, then started, so that one whose start fails is stopped like any
//! other. It says what it makes and how it fares through its `link::Link`.

use anyhow::Result;
use gstreamer_app as gst_app;

use super::Retune;

/// Where a capture pushes its frames. The platform's own kind of frames, so a capture
/// knows the one it feeds; another kind of capture brings a variant of its own.
pub(super) enum FrameInput {
    /// GStreamer's, which every capture on Linux feeds.
    AppSrc(gst_app::AppSrc),
}

/// One encoder at work. [`super::Encoder`] owns it and calls `start` once, first, and
/// `stop` once, last.
///
/// Which methods may wait, and who calls them:
///
/// - `start`, `set_running`, `drop_waiting` and `stop` may wait for a driver, for threads
///   of the encoder's own and for whoever hears its events. Only the desktop's worker
///   calls them, one after the other, mostly on a thread it leaves behind after some
///   seconds (`worker/timed.rs`), never on a thread of the encoder's own.
/// - `request_keyframe` and `retune` are called from any thread (the worker's, the
///   control loop's, one that brings an event of another encoder), at any time between
///   `start` and long after `stop`, and at the same time as every other method. They
///   leave their wish and return: they wait for no frame, no thread and no event. After
///   `stop` they do nothing.
/// - `input` is asked by the worker and only looks.
///
/// While it calls its `Link` or its `Output`, a backend holds no lock that
/// `request_keyframe` or `retune` takes: those calls take locks of their own, whose
/// holders call these two. It may call them from inside any method, on the same thread.
///
/// Its last reference may go on another thread than the owner's (a
/// [`super::Keyframer`] holds one for the time of a call), so `stop` lets go of all that
/// takes time: what is left to drop after it waits for nothing.
///
/// The frames come out in the order they went in, each once, or not at all. A thread of
/// its own that panics says so as a failure (`bus::spawn` does that), or its monitor would
/// stay frozen with nobody to start it again.
pub(super) trait EncodeBackend: Send + Sync {
    /// Starts encoding. The error is the start's own: a [`super::SourceFailed`] where the
    /// source failed, else the encoder did not start. One that finds out later that it
    /// cannot open says so as an event.
    fn start(&self) -> Result<()>;

    /// Where frames are pushed into it; none when it reads its source itself.
    fn input(&self) -> Option<FrameInput>;

    /// The next frame that enters it becomes a keyframe, with its parameter sets.
    fn request_keyframe(&self);

    /// Changes what `to` names, from one of the next frames on. What it cannot change it
    /// leaves.
    fn retune(&self, to: Retune);

    /// Frames pushed before a pause that still wait are let go. Called before the capture
    /// hears that it may push again.
    fn drop_waiting(&self);

    /// Encodes (`true`) or rests (`false`). Resumed, one that reads its source itself
    /// sends the picture there is now, though nothing on it changes.
    fn set_running(&self, running: bool);

    /// Stops, and ends its threads: when it returns nothing more comes from it, but for a
    /// source that failed, which may take long and is left to stop by itself.
    fn stop(&self);
}

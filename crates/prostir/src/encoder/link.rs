//! The half of a running encoder that is the same whatever encodes: what its frames, its
//! errors and the end of its source mean to its owner. The other half (GStreamer's is
//! `gst_backend.rs`) says what happened through a [`Link`], and hands each encoded frame
//! to an [`Output`].
//!
//! Both take locks: the tuning's for a look, and those of whoever hears the event (the
//! stream's sender, see `locks.rs`). So whoever calls them holds no lock of its own that
//! asking the encoder for a keyframe or another bitrate takes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use log::{debug, error, info, warn};

use super::{
    EncoderConfig, EncoderEvent, FrameTiming, NotOpened, Pause, Retune, Tuner, target_usage,
};
use crate::frame_pool::FramePool;
use crate::locks::lock;

/// What an encoder and the thing that encodes for it share.
pub(super) struct Link {
    /// Its input's label, for logs.
    label: String,
    /// What the capture follows: the pause, and the gate of the frames.
    pause: Arc<Pause>,
    /// How it is tuned for the size of its picture.
    tuning: Arc<Tuner>,
    /// The frames inside the encoder: noted as they enter it, taken as they leave.
    probe: Mutex<Probe>,
    /// It has encoded a frame since it last started. Before that an error of the encoder
    /// means it did not open.
    encoded: AtomicBool,
    /// It was resumed after a pause.
    resumed: AtomicBool,
    /// Its owner heard that it failed or lost its source: nothing more is said of that.
    over: AtomicBool,
    on_event: Box<dyn Fn(EncoderEvent) -> bool + Send + Sync>,
}

/// What an error of an encoder says.
pub(super) struct Failure {
    /// In a few words, for people.
    pub(super) why: String,
    /// All of it, for the log.
    pub(super) text: String,
    /// It has no session left, or no room for one more.
    pub(super) short: bool,
}

impl Link {
    /// For an encoder with `cfg` of the input `label`. `on_event` as in
    /// [`super::Encoder::start`].
    pub(super) fn new(
        label: &str,
        cfg: &EncoderConfig,
        on_event: impl Fn(EncoderEvent) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            label: label.to_owned(),
            pause: Arc::default(),
            tuning: Arc::new(Tuner::new(cfg)),
            probe: Mutex::default(),
            encoded: AtomicBool::new(false),
            resumed: AtomicBool::new(false),
            over: AtomicBool::new(false),
            on_event: Box::new(on_event),
        }
    }

    pub(super) fn label(&self) -> &str {
        &self.label
    }

    pub(super) fn pause(&self) -> &Arc<Pause> {
        &self.pause
    }

    pub(super) fn tuning(&self) -> &Arc<Tuner> {
        &self.tuning
    }

    /// Whether it has encoded a frame since it last started.
    pub(super) fn encoded(&self) -> bool {
        self.encoded.load(Ordering::Relaxed)
    }

    /// It goes on after a pause.
    pub(super) fn resumed(&self) {
        self.resumed.store(true, Ordering::Relaxed);
    }

    /// It opens anew with its next frame: an error before that means it did not open.
    pub(super) fn reopens(&self) {
        self.encoded.store(false, Ordering::Relaxed);
    }

    /// The frames that enter it from now on are of `size` and come at `rate` (numerator
    /// and denominator), where known: said before the encoder takes the first of them,
    /// which `apply` tunes for them.
    pub(super) fn format(
        &self,
        size: Option<(u32, u32)>,
        rate: Option<(i32, i32)>,
        apply: impl Fn(Retune),
    ) {
        // The monitor's full rate, as the encoder budgets by it.
        if let Some((numer, denom)) = rate {
            self.pause.gate().set_rate(numer, denom);
        }
        let ((), told) = self.tuning.change(|t| t.size = size, apply);
        let (label, (w, h)) = (&self.label, size.unwrap_or_default());
        if told.sharp.is_some() {
            let usage = target_usage(told.sharp);
            info!("{label}: target-usage {usage} for {w}x{h}");
        }
        if let Some(kbps) = told.kbps {
            info!("{label}: {} Mbit/s for {w}x{h}", kbps / 1000);
        }
    }

    /// A frame enters the encoder. `memory` is where its picture lies (an address, or
    /// another number that tells one memory from the next; 0: not known): a source's
    /// keepalive sends the memory of the frame before again, new pictures come in other
    /// memory. Frames leave in the order they entered.
    pub(super) fn entered(&self, memory: usize) {
        lock(&self.probe).entered(memory);
    }

    /// A frame was dropped before the encoder, which was still busy with the ones before.
    pub(super) fn dropped(&self) {
        self.pause.gate().dropped();
    }

    /// What an error of the encoder itself means to its owner: before its first frame it
    /// did not open, and another encoder may.
    pub(super) fn encoder_failed(&self, failure: Failure) -> EncoderEvent {
        let Failure { why, text, short } = failure;
        if self.encoded() {
            return self.failed(text);
        }
        warn!("encoder for {} did not open: {text}", self.label);
        EncoderEvent::Unopened(NotOpened {
            why,
            short,
            resumed: self.resumed.load(Ordering::Relaxed),
        })
    }

    /// What the end of its source means: once the stream flowed, the source is gone.
    /// Before its first frame it may as well be the encoder that the source could not
    /// agree with (a format, a modifier): a failure.
    pub(super) fn source_lost(&self, text: String) -> EncoderEvent {
        if !self.encoded() {
            return self.failed(text);
        }
        warn!("encoder for {}: its source is gone: {text}", self.label);
        EncoderEvent::SourceLost(text)
    }

    /// What any other error means.
    pub(super) fn failed(&self, text: String) -> EncoderEvent {
        error!("encoder for {}: {text}", self.label);
        EncoderEvent::Failed(text)
    }

    /// Tells its owner `event`; whether a keyframe is needed. Only the first event that
    /// ends the encoder's work is told: whatever fails after it is of the same end.
    pub(super) fn tell(&self, event: EncoderEvent) -> bool {
        let ends = match event {
            EncoderEvent::Failed(_) | EncoderEvent::SourceLost(_) | EncoderEvent::Unopened(_) => {
                true
            }
            EncoderEvent::Size { .. } | EncoderEvent::Frame { .. } => false,
        };
        if ends && self.over.swap(true, Ordering::Relaxed) {
            return false;
        }
        (self.on_event)(event)
    }
}

/// Where an encoder's frames go. The thread or callback that takes them from the encoder
/// owns it, so it needs no lock.
pub(super) struct Output {
    link: Arc<Link>,
    /// The memory of this encoder's frames. A frame a session still holds as the
    /// encoder goes (it starts over, or its monitor is gone) outlives the pool.
    pool: FramePool,
    /// The size of the last frame.
    size: (u32, u32),
}

/// An encoded frame, but for its bytes: one access unit in Annex B, a keyframe with its
/// parameter sets.
#[derive(Clone, Copy)]
pub(super) struct Made {
    /// The size of its stream; none where the encoder does not say.
    pub(super) size: Option<(u32, u32)>,
    /// Microseconds from a moment of the encoder's choosing, never going back (0: not
    /// known).
    pub(super) pts_us: u64,
    pub(super) keyframe: bool,
    /// How many bytes it takes, to find memory that holds them.
    pub(super) len: usize,
}

impl Output {
    pub(super) fn new(link: Arc<Link>) -> Self {
        Self {
            link,
            pool: FramePool::default(),
            size: (0, 0),
        }
    }

    /// Tells the encoder's owner of the frame `made`, whose bytes `write` puts at the end
    /// of what it is given: its size first, when that is new. `ask` asks the encoder for a
    /// keyframe, where the owner needs one; the frame after that passes its gate at once.
    pub(super) fn frame<E>(
        &mut self,
        made: Made,
        write: impl FnOnce(&mut Vec<u8>) -> Result<(), E>,
        ask: impl Fn(),
    ) -> Result<(), E> {
        let link = &self.link;
        // Only once the encoder was asked: the frame let through is the keyframe's.
        let tell = |event| {
            if link.tell(event) {
                ask();
                link.pause.open_gate();
            }
        };
        link.encoded.store(true, Ordering::Relaxed);
        if let Some((width, height)) = made.size
            && self.size != (width, height)
        {
            // Kept before it is told: were the owner to panic, it is not told again.
            self.size = (width, height);
            let (kbps, sharpens) = {
                let tuning = link.tuning.now();
                (tuning.kbps, tuning.sharpens())
            };
            tell(EncoderEvent::Size {
                width,
                height,
                kbps,
                sharpens,
            });
        }
        let timing = lock(&link.probe).left(&link.label);
        let data = self.pool.fill(made.len, Instant::now(), write)?;
        tell(EncoderEvent::Frame {
            pts_us: made.pts_us,
            keyframe: made.keyframe,
            data,
            timing,
        });
        Ok(())
    }
}

/// Time each frame spends in conversion + encoding, and gaps between captured frames.
#[derive(Default)]
struct Probe {
    /// The frames inside: when each came, and whether it repeats the picture before.
    inside: std::collections::VecDeque<(Instant, bool)>,
    /// The memory of the last frame that came (its address, 0: none).
    last_memory: usize,
    last_entered: Option<Instant>,
    max_gap_ms: f64,
    frames: u32,
    sum_ms: f64,
    max_ms: f64,
    since: Option<Instant>,
}

impl Probe {
    /// A frame in `memory` (its address; 0 when unknown) came.
    fn entered(&mut self, memory: usize) {
        let now = Instant::now();
        let repeat = memory != 0 && memory == self.last_memory;
        self.last_memory = memory;
        if let Some(prev) = self.last_entered.replace(now) {
            self.max_gap_ms = self.max_gap_ms.max((now - prev).as_secs_f64() * 1e3);
        }
        if self.inside.len() > 64 {
            self.inside.clear();
        }
        self.inside.push_back((now, repeat));
    }

    /// The next frame came out: how it went (`None` if it cannot be paired).
    fn left(&mut self, node: &str) -> Option<FrameTiming> {
        let (t0, repeat) = self.inside.pop_front()?;
        let took = t0.elapsed();
        let ms = took.as_secs_f64() * 1e3;
        self.frames += 1;
        self.sum_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        if ms > 30.0 {
            debug!(
                "{node}: frame spent {ms:.0} ms in the encoder, {} still inside",
                self.inside.len()
            );
        }
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed().as_secs() >= 5 {
            debug!(
                "{node}: {} frames, encoder avg {:.1} max {:.1} ms, longest gap between captured frames {:.0} ms",
                self.frames,
                self.sum_ms / f64::from(self.frames),
                self.max_ms,
                self.max_gap_ms
            );
            let inside = std::mem::take(&mut self.inside);
            let (last_entered, last_memory) = (self.last_entered, self.last_memory);
            *self = Self {
                inside,
                last_memory,
                last_entered,
                ..Self::default()
            };
        }
        Some(FrameTiming {
            encode_us: u32::try_from(took.as_micros()).unwrap_or(u32::MAX),
            repeat,
        })
    }
}

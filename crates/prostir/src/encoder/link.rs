//! What an encoder counts of the frames that pass through it.

use std::time::Instant;

use log::debug;

use super::FrameTiming;

/// Time each frame spends in conversion + encoding, and gaps between captured frames.
#[derive(Default)]
pub(super) struct Probe {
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
    pub(super) fn entered(&mut self, memory: usize) {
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
    pub(super) fn left(&mut self, node: &str) -> Option<FrameTiming> {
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

//! Memory for encoded frames and slices of sound, used again and again. GStreamer lends
//! a frame only while its callback runs, but the slowest session may hold it for as
//! long as it waits in that session's outbox, so the bytes are copied out once, into a
//! buffer from here, and every session shares that one (`FrameBytes`). GStreamer's own
//! buffer goes back at once: nothing a session does can keep one from an encoder.
//!
//! A pool has one owner, which alone takes buffers from it (an encoder's callback, the
//! sound's sender), so it has no lock. Nothing is handed back either: the pool keeps a
//! reference to each buffer it gave out, and one that nobody else holds any more is free.
//! Who drops the last reference to a frame (a writer that sent it, an outbox that
//! dropped it, a session that ended) does no more than count down.
//!
//! The rules:
//! - A frame takes the smallest free buffer that holds it, unless that is far too large
//!   for it ([`TOO_LARGE`]).
//! - None such: it gets a new one. Taking a buffer never waits and
//!   never fails, whatever the sessions hold.
//! - The pool keeps at most [`BUFFERS`] buffers of [`BYTES`] in all, letting the free
//!   one longest unused go for a new one. While the sessions hold all it may keep, a
//!   frame's memory is its own and goes with the frame.
//! - A free buffer not used for [`KEEP`] goes: the memory of a large keyframe, or of a
//!   slow moment, is not kept for ever. (This is looked at as the next frame comes.)

use std::time::{Duration, Instant};

use prostir_proto::packet::FrameBytes;

/// The most buffers a pool keeps: more than the frames of 120 ms (what an outbox keeps
/// of a stream that is late) at 120 frames a second.
pub(crate) const BUFFERS: usize = 32;
/// The most memory a pool keeps: as much as an outbox queues of video.
const BYTES: usize = 16 << 20;
/// How long a free buffer stays without being used.
const KEEP: Duration = Duration::from_secs(10);
/// The smallest buffer: room for a slice of sound or a frame of a still picture.
const SMALLEST: usize = 4096;
/// A buffer more than this many times larger than a frame needs is left for larger
/// frames: were small ones to use a keyframe's buffer, it would never go unused.
const TOO_LARGE: usize = 4;

/// A buffer the pool knows.
struct Kept {
    bytes: FrameBytes,
    capacity: usize,
    /// When it was last filled.
    used: Instant,
}

/// See the module's comment.
pub struct FramePool {
    kept: Vec<Kept>,
}

impl Default for FramePool {
    fn default() -> Self {
        Self {
            kept: Vec::with_capacity(BUFFERS),
        }
    }
}

impl FramePool {
    /// The bytes `write` puts into an empty buffer with room for `len`, at `now`.
    pub fn fill<E>(
        &mut self,
        len: usize,
        now: Instant,
        write: impl FnOnce(&mut Vec<u8>) -> Result<(), E>,
    ) -> Result<FrameBytes, E> {
        self.kept.retain_mut(|k| {
            now.saturating_duration_since(k.used) < KEEP || k.bytes.refill().is_none()
        });
        let wanted = len.max(SMALLEST).checked_next_power_of_two().unwrap_or(len);
        let largest = wanted.saturating_mul(TOO_LARGE);
        let fits = self
            .kept
            .iter_mut()
            .filter_map(|k| {
                let fits = (len..=largest).contains(&k.capacity) && k.bytes.refill().is_some();
                fits.then_some(k)
            })
            .min_by_key(|k| k.capacity);
        if let Some(k) = fits
            && let Some(to) = k.bytes.refill()
        {
            to.clear();
            write(to)?;
            k.capacity = to.capacity();
            k.used = now;
            return Ok(FrameBytes::clone(&k.bytes));
        }
        let keep = self.make_room(wanted);
        let mut to = Vec::with_capacity(if keep { wanted } else { len });
        write(&mut to)?;
        let capacity = to.capacity();
        let bytes = FrameBytes::from(to);
        if keep {
            self.kept.push(Kept {
                bytes: FrameBytes::clone(&bytes),
                capacity,
                used: now,
            });
        }
        Ok(bytes)
    }

    /// Lets go of free buffers, those longest unused first, until one of `capacity` more
    /// may be kept; `false`, and none goes, if the ones held leave no room for it.
    fn make_room(&mut self, capacity: usize) -> bool {
        let (mut held, mut held_bytes) = (0, 0);
        for k in &mut self.kept {
            if k.bytes.refill().is_none() {
                held += 1;
                held_bytes += k.capacity;
            }
        }
        if held >= BUFFERS || held_bytes + capacity > BYTES {
            return false;
        }
        loop {
            let kept: usize = self.kept.iter().map(|k| k.capacity).sum();
            if self.kept.len() < BUFFERS && kept + capacity <= BYTES {
                return true;
            }
            let oldest = self
                .kept
                .iter_mut()
                .enumerate()
                .filter_map(|(i, k)| k.bytes.refill().is_some().then_some((k.used, i)))
                .min();
            let Some((_, i)) = oldest else {
                return false;
            };
            self.kept.swap_remove(i);
        }
    }
}

#[cfg(test)]
mod tests;

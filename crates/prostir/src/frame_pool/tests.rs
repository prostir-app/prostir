use std::collections::VecDeque;
use std::convert::Infallible;

use super::*;
use crate::alloc_count::Tally;

/// A frame of `len` bytes, all `value`, from `pool` at `now`.
fn frame(pool: &mut FramePool, len: usize, value: u8, now: Instant) -> FrameBytes {
    let Ok(bytes) = pool.fill(len, now, |to| {
        assert!(to.is_empty(), "nothing of an older frame is left");
        assert!(to.capacity() >= len, "room for the whole frame");
        to.resize(len, value);
        Ok::<_, Infallible>(())
    });
    bytes
}

fn capacity(pool: &FramePool) -> usize {
    pool.kept.iter().map(|k| k.capacity).sum()
}

/// A frame let go of leaves its memory to the next one, and frames of changing sizes,
/// keyframes among them, stop taking memory once the pool has seen them.
#[test]
fn frames_let_go_of_take_no_new_memory() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    let sizes = [40_000, 3_000, 900_000, 41_000, 65_537, 12, 0, 300_000];
    // Two held at a time, as by a session that sends one while the next is queued.
    let mut held = VecDeque::new();
    let mut taken = 0;
    for n in 0..400 {
        let before = Tally::now();
        let bytes = frame(&mut pool, sizes[n % sizes.len()], n as u8, now);
        if n >= 100 {
            taken += Tally::now().since(before).allocations;
        }
        held.push_back(bytes);
        if held.len() > 2 {
            held.pop_front();
        }
    }
    assert_eq!(taken, 0);
}

/// Bytes someone holds are never written over, and are the same memory for everyone.
#[test]
fn held_bytes_stay_as_they_are() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    let first = frame(&mut pool, 5_000, 1, now);
    let again = FrameBytes::clone(&first);
    assert_eq!(first.as_ptr(), again.as_ptr());
    drop(first);
    for n in 2..100 {
        let other = frame(&mut pool, 5_000, n, now);
        assert_ne!(other.as_ptr(), again.as_ptr());
    }
    assert!(again.len() == 5_000 && again.iter().all(|b| *b == 1));
    let at = again.as_ptr();
    drop(again);
    let next: Vec<_> = (0..2).map(|_| frame(&mut pool, 5_000, 7, now)).collect();
    assert!(next.iter().any(|b| b.as_ptr() == at), "free again");
}

/// With every buffer held by a slow session, frames still come, whole, and the pool
/// does not grow past its bound; let go of, they serve again.
#[test]
fn an_empty_pool_still_gives_and_stays_bounded() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    let held: Vec<_> = (0..3 * BUFFERS)
        .map(|n| frame(&mut pool, 1_000, n as u8, now))
        .collect();
    assert_eq!(pool.kept.len(), BUFFERS);
    for (n, bytes) in held.iter().enumerate() {
        assert!(bytes.len() == 1_000 && bytes.iter().all(|b| *b == n as u8));
    }
    drop(held);
    let before = Tally::now();
    drop(frame(&mut pool, 1_000, 5, now));
    assert_eq!(Tally::now().since(before).allocations, 0);
}

/// The bytes kept are bounded too: keyframes held at once do not all stay, and a frame
/// larger than the bound is given and not kept.
#[test]
fn the_memory_kept_is_bounded() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    let held: Vec<_> = (0..12).map(|n| frame(&mut pool, 3 << 20, n, now)).collect();
    assert!(capacity(&pool) <= BYTES && capacity(&pool) > 0);
    assert!(held.iter().zip(0..).all(|(b, n)| b[b.len() - 1] == n));
    drop(held);
    let small = frame(&mut pool, 100, 1, now);
    let huge = frame(&mut pool, BYTES + 1, 2, now);
    assert_eq!(huge.len(), BYTES + 1);
    assert!(capacity(&pool) <= BYTES);
    assert_eq!(small[..], [1; 100]);
}

/// Larger frames (a new size of the picture) find room though the pool is full of
/// small free buffers: those longest unused go.
#[test]
fn small_free_buffers_make_room_for_larger_ones() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    drop(
        (0..BUFFERS)
            .map(|_| frame(&mut pool, 1_000, 1, now))
            .collect::<Vec<_>>(),
    );
    assert_eq!(pool.kept.len(), BUFFERS);
    let later = now + Duration::from_millis(1);
    drop(frame(&mut pool, 100_000, 2, later));
    assert_eq!(pool.kept.len(), BUFFERS);
    let before = Tally::now();
    drop(frame(&mut pool, 100_000, 3, later));
    assert_eq!(Tally::now().since(before).allocations, 0);
}

/// A keyframe's memory goes once no frame needed it for a while; the frames that go on
/// keep theirs. A buffer held all that time goes only from the pool, not from who
/// holds it.
#[test]
fn a_large_buffer_is_not_kept_for_ever() {
    let mut pool = FramePool::default();
    let start = Instant::now();
    let held = frame(&mut pool, 1 << 20, 9, start);
    drop(frame(&mut pool, 2 << 20, 1, start));
    let second = Duration::from_secs(1);
    let mut now = start;
    while now < start + KEEP - second {
        now += second;
        drop(frame(&mut pool, 10_000, 2, now));
        assert!(capacity(&pool) >= 3 << 20, "a keyframe may come yet");
    }
    drop(frame(&mut pool, 10_000, 2, start + KEEP));
    assert!(capacity(&pool) < 3 << 20, "the free one went");
    assert!(held.iter().all(|b| *b == 9));
    drop(held);
    let before = Tally::now();
    drop(frame(&mut pool, 10_000, 2, start + KEEP + second));
    assert!(capacity(&pool) <= 16 << 10, "only the small one stays");
    assert_eq!(Tally::now().since(before).allocations, 0);
}

/// A frame that could not be read leaves the pool as it was.
#[test]
fn a_failed_write_costs_no_buffer() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    drop(frame(&mut pool, 1_000, 1, now));
    let failed = pool.fill(1_000, now, |to| {
        to.push(3);
        Err("not mapped")
    });
    assert_eq!(failed.err(), Some("not mapped"));
    let before = Tally::now();
    assert_eq!(frame(&mut pool, 1_000, 4, now)[..], [4; 1_000]);
    assert_eq!(Tally::now().since(before).allocations, 0);
}

/// An encoder that starts over takes its pool along: a frame still held stays whole.
#[test]
fn bytes_outlive_their_pool() {
    let mut pool = FramePool::default();
    let bytes = frame(&mut pool, 1_000, 6, Instant::now());
    drop(pool);
    assert_eq!(bytes[..], [6; 1_000]);
}

/// Whatever is held and let go of in whatever order, each frame keeps its own bytes and
/// the pool its bounds.
#[test]
fn any_order_of_holding_keeps_bytes_and_bounds() {
    let mut pool = FramePool::default();
    let mut now = Instant::now();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) as usize % below
    };
    let mut held: Vec<(FrameBytes, usize, u8)> = Vec::new();
    for n in 0..5_000 {
        now += Duration::from_millis(random(400) as u64);
        let up_to = 1 << (4 + random(17));
        let len = random(up_to);
        held.push((frame(&mut pool, len, n as u8, now), len, n as u8));
        while !held.is_empty() && held.len() > random(50) {
            let (bytes, len, value) = held.swap_remove(random(held.len()));
            assert!(bytes.len() == len && bytes.iter().all(|b| *b == value));
        }
        assert!(pool.kept.len() <= BUFFERS && capacity(&pool) <= BYTES);
    }
}

/// A frame that cannot be kept beside the buffers held costs no free one: the small
/// buffers stay for the frames after it.
#[test]
fn a_frame_that_cannot_be_kept_lets_none_go() {
    let mut pool = FramePool::default();
    let now = Instant::now();
    let _held: Vec<_> = (0..3).map(|n| frame(&mut pool, 4 << 20, n, now)).collect();
    let small: Vec<_> = (0..8).map(|_| frame(&mut pool, 1_000, 1, now)).collect();
    drop(small);
    assert_eq!(pool.kept.len(), 3 + 8);
    let large = frame(&mut pool, 5 << 20, 2, now);
    assert_eq!(large.len(), 5 << 20);
    assert_eq!(pool.kept.len(), 3 + 8, "it was not kept, and no other went");
    // The same with as many buffers held as may be: nothing is free to go anyway.
    let mut pool = FramePool::default();
    let _held: Vec<_> = (0..BUFFERS)
        .map(|_| frame(&mut pool, 1_000, 1, now))
        .collect();
    drop(frame(&mut pool, 1_000, 2, now));
    assert_eq!(pool.kept.len(), BUFFERS);
}

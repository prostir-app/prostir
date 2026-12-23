//! What the encoder's side of a frame allocates, from one frame to the next: a real
//! encoder (x264), its frames handed to the router and queued for a session, whose
//! writer (this test) sends each before the next picture goes in.
//!
//! GStreamer runs everything from the queue before the encoder to the appsink's callback
//! on one thread. The allocator of the unit tests counts by thread, so two readings on
//! that thread, each taken as a frame reaches the encoder's event sink, have between
//! them all that this program's code takes there for a frame: the probes on the way into
//! the encoder, the callback, the router and the outbox. GStreamer's own memory (its
//! buffers, x264's) comes from the C library and is not in the numbers.
//! `outbox/frame_allocations.rs` counts the rest of the way, to the socket.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use prostir_proto::Codec;

use super::super::{Backend, Encoder, EncoderConfig, EncoderEvent, GpuDevices, Input};
use crate::alloc_count::Tally;
use crate::outbox::frame_allocations::Rig;

/// Frames before counting starts: the queues, the maps and the pool have grown.
const WARM_UP: usize = 150;
const COUNTED: usize = 300;

/// Pictures of noise, so frames are of some size and of changing ones.
fn pictures(width: usize, height: usize) -> Vec<gst::Buffer> {
    let mut seed = 1u32;
    (1..=8)
        .map(|n| {
            let noise = (0..width * height * 3 / 2)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 24) * n / 8) as u8
                })
                .collect::<Vec<u8>>();
            gst::Buffer::from_slice(noise)
        })
        .collect()
}

fn a_frame_takes_no_memory(sessions: u64) {
    gst::init().unwrap();
    if gst::ElementFactory::find("x264enc").is_none() {
        eprintln!("skipped: no x264enc");
        return;
    }
    let input = Input {
        source: "appsrc name=src is-live=true format=time do-timestamp=true max-buffers=2 \
                 caps=video/x-raw,format=I420,width=320,height=240,framerate=60/1"
            .into(),
        label: "test".into(),
        frame_rate: None,
        live: true,
    };
    let cfg = EncoderConfig {
        codec: Codec::H264,
        bitrate_kbps: 20_000,
        large_kbps: None,
        backend: Backend::X264,
        sharp: Some(false),
        rows_up: false,
    };
    let mut rig = Rig::new(sessions);
    let (router, stream) = (Arc::clone(&rig.router), Arc::clone(&rig.stream));
    // What was taken since the frame before, and the frame's size.
    let (said, came) = mpsc::sync_channel(4);
    let last = Mutex::new(None::<Tally>);
    let encoder = Encoder::start(&input, &cfg, None, &GpuDevices::default(), move |event| {
        let now = Tally::now();
        let frame = match &event {
            EncoderEvent::Frame { data, .. } => Some(data.len()),
            _ => None,
        };
        let asks = router.stream_event(&stream, event);
        if let Some(len) = frame {
            let before = last.lock().unwrap().replace(now);
            let _ = said.try_send((before.map(|before| now.since(before)), len));
        }
        asks
    })
    .unwrap();
    let src = encoder
        .pipeline
        .by_name("src")
        .unwrap()
        .downcast::<gstreamer_app::AppSrc>()
        .unwrap();
    let pictures = pictures(320, 240);
    let (mut allocations, mut taken_bytes, mut bytes) = (0, 0, 0);
    for n in 0..WARM_UP + COUNTED {
        src.push_buffer(pictures[n % pictures.len()].clone())
            .unwrap();
        let (taken, len) = came
            .recv_timeout(Duration::from_secs(60))
            .expect("the encoder gives a frame for each picture");
        rig.write();
        if n >= WARM_UP {
            let taken = taken.expect("a frame came before");
            allocations += taken.allocations;
            taken_bytes += taken.bytes;
            bytes += len;
        }
    }
    println!(
        "the encoder's side, {sessions} session(s): {allocations} allocations and {taken_bytes} \
         bytes in {COUNTED} frames of {} bytes on average",
        bytes / COUNTED
    );
    assert!(
        bytes / COUNTED > 4096,
        "frames of a size worth counting: {bytes} bytes in {COUNTED}"
    );
    for (session, (messages, _)) in rig.sent().into_iter().enumerate() {
        assert!(
            messages >= (WARM_UP + COUNTED) as u64,
            "session {session} got every frame: {messages}"
        );
    }
    // A buffer grows for a frame of a size not seen before (or one is let go of on a
    // machine that takes minutes), so a few are let be; one for every frame is not.
    assert!(
        allocations <= 5,
        "{allocations} allocations in {COUNTED} frames"
    );
}

#[test]
fn a_frame_to_one_session_takes_no_memory() {
    a_frame_takes_no_memory(1);
}

/// A frame that comes in several pieces of memory (VA-API's, from the parser) is copied
/// whole and in order, and its copy takes no memory: GStreamer joins nothing for it.
#[test]
fn a_frame_in_pieces_is_copied_whole() {
    gst::init().unwrap();
    let mut buffer = gst::Buffer::new();
    for piece in [&[1u8, 2][..], &[3; 5000], &[4]] {
        let piece = gst::Memory::from_slice(piece.to_vec());
        buffer.get_mut().unwrap().append_memory(piece);
    }
    let mut to = Vec::with_capacity(buffer.size());
    let before = Tally::now();
    super::super::copy_out(&buffer, &mut to).unwrap();
    assert_eq!(Tally::now().since(before).allocations, 0);
    assert_eq!(buffer.n_memory(), 3, "left as it was");
    assert_eq!(to, [&[1u8, 2][..], &[3; 5000], &[4]].concat());
}

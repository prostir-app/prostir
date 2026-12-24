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

use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use prostir_proto::Codec;
use prostir_proto::link::{Class, LinkInfo, RecordSender};
use prostir_proto::packet::lane;

use super::super::{Backend, Encoder, EncoderConfig, EncoderEvent, GpuDevices, Input, SourceSpec};
use crate::alloc_count::Tally;
use crate::frame_pool::BUFFERS;
use crate::outbox::Lanes;
use crate::outbox::frame_allocations::{Rig, accounted, waiting};

/// Frames before counting starts: the queues, the maps and the pool have grown.
const WARM_UP: usize = 150;
const COUNTED: usize = 300;

/// Every this many frames a keyframe is asked for.
const KEYFRAME_EVERY: usize = 50;
/// How long a frame is waited for before the encoder counts as stalled.
const WAIT: Duration = Duration::from_secs(60);
const WIDTH: usize = 320;
const HEIGHT: usize = 240;

/// Pictures of one noise, with other noise in a band of each (of another height in
/// each): frames of some size and of changing ones, and most of a picture is that of the
/// one before, so the encoder makes delta frames of them (x264 makes a keyframe of a
/// picture that is all new).
fn pictures() -> Vec<gst::Buffer> {
    let mut seed = 1u32;
    let mut noise = move |len: usize| -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect()
    };
    let still = noise(WIDTH * HEIGHT * 3 / 2);
    (0..8)
        .map(|n| {
            let mut picture = still.clone();
            let band = noise(WIDTH * (40 + 4 * n));
            picture[..band.len()].copy_from_slice(&band);
            gst::Buffer::from_slice(picture)
        })
        .collect()
}

/// An encoder of small pictures pushed to it, its events going to `on_event`; none
/// where x264 is not installed.
fn encoder(on_event: impl Fn(EncoderEvent) -> bool + Send + Sync + 'static) -> Option<Encoder> {
    gst::init().unwrap();
    if gst::ElementFactory::find("x264enc").is_none() {
        eprintln!("skipped: no x264enc");
        return None;
    }
    let input = Input {
        source: SourceSpec::Elements(
            "appsrc name=src is-live=true format=time do-timestamp=true max-buffers=2 \
             caps=video/x-raw,format=I420,width=320,height=240,framerate=60/1"
                .into(),
        ),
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
    Some(Encoder::start(&input, &cfg, None, &GpuDevices::default(), on_event).unwrap())
}

/// What the test pushes its pictures into.
fn source(encoder: &Encoder) -> gstreamer_app::AppSrc {
    encoder.pipeline.by_name("src").unwrap().downcast().unwrap()
}

fn a_frame_takes_no_memory(sessions: u64) {
    let mut rig = Rig::new(sessions);
    let (router, stream) = (Arc::clone(&rig.router), Arc::clone(&rig.stream));
    // What was taken since the frame before, and the frame's size.
    let (said, came) = mpsc::sync_channel(4);
    let last = Mutex::new(None::<Tally>);
    let encoder = encoder(move |event| {
        let now = Tally::now();
        let frame = match &event {
            EncoderEvent::Frame { data, keyframe, .. } => Some((data.len(), *keyframe)),
            _ => None,
        };
        let asks = router.stream_event(&stream, event);
        if let Some(frame) = frame {
            let before = last.lock().unwrap().replace(now);
            let _ = said.try_send((before.map(|before| now.since(before)), frame));
        }
        asks
    });
    let Some(encoder) = encoder else {
        return;
    };
    let src = source(&encoder);
    let pictures = pictures();
    let (mut allocations, mut taken_bytes, mut bytes, mut keyframes) = (0, 0, 0, 0);
    for n in 0..WARM_UP + COUNTED {
        if n % KEYFRAME_EVERY == 0 {
            encoder.force_keyframe();
        }
        src.push_buffer(pictures[n % pictures.len()].clone())
            .unwrap();
        let (taken, (len, keyframe)) = came
            .recv_timeout(WAIT)
            .expect("the encoder gives a frame for each picture");
        rig.write();
        if n >= WARM_UP {
            let taken = taken.expect("a frame came before");
            allocations += taken.allocations;
            taken_bytes += taken.bytes;
            bytes += len;
            keyframes += usize::from(keyframe);
        }
    }
    println!(
        "the encoder's side, {sessions} session(s): {allocations} allocations and {taken_bytes} \
         bytes in {COUNTED} frames ({keyframes} keyframes) of {} bytes on average",
        bytes / COUNTED
    );
    assert!(
        bytes / COUNTED > 4096,
        "frames of a size worth counting: {bytes} bytes in {COUNTED}"
    );
    assert!(
        (1..=COUNTED / 10).contains(&keyframes),
        "both kinds of frames, most of them deltas: {keyframes} keyframes in {COUNTED}"
    );
    for outbox in rig.outboxes() {
        assert_eq!(accounted(outbox) as usize, WARM_UP + COUNTED);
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

#[test]
fn a_frame_to_two_sessions_takes_no_memory() {
    a_frame_takes_no_memory(2);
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
    super::super::gst_backend::copy_out(&buffer, &mut to).unwrap();
    assert_eq!(Tally::now().since(before).allocations, 0);
    assert_eq!(buffer.n_memory(), 3, "left as it was");
    assert_eq!(to, [&[1u8, 2][..], &[3; 5000], &[4]].concat());
}

/// The hash of a frame's data. [`Stuck`] makes the same from its packets, one by one.
fn hash_of(data: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(data);
    hash.finish()
}

/// The socket of a headset that reads nothing: its writer stands in the middle of the
/// first frame until it is let go. Then it takes all, and says each frame's hash.
struct Stuck {
    /// Ends (its other end dropped) when the headset reads again.
    until: mpsc::Receiver<()>,
    /// Told as the writer comes to stand.
    stands: mpsc::Sender<()>,
    standing: bool,
    /// The frame coming in, if the message is one.
    hash: Option<DefaultHasher>,
    frames: mpsc::Sender<u64>,
}

impl RecordSender for Stuck {
    fn send(&mut self, lane: u8, _class: Class, parts: &[&[u8]]) -> io::Result<()> {
        // A ping may come between two packets of a frame, in the lane of its own.
        if !lane::STREAMS.contains(&lane) {
            return Ok(());
        }
        let [flags, fields, data] = parts else {
            panic!("a packet's header, the message's fields, its data");
        };
        // A frame says fields of its own (after the 5 bytes of the message's header)
        // before its data; a stream's start has none there.
        if flags[0] & 1 != 0 {
            self.hash = (fields.len() > 5).then(DefaultHasher::new);
        }
        let Some(hash) = &mut self.hash else {
            return Ok(());
        };
        if !std::mem::replace(&mut self.standing, true) {
            let _ = self.stands.send(());
            let _ = self.until.recv();
        }
        // Read only now: the bytes lay in the pool's memory all that time.
        hash.write(data);
        if flags[0] & 2 != 0 {
            let _ = self.frames.send(hash.finish());
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn set_pace(&mut self, _bytes_per_sec: u64) {}

    fn link_info(&mut self) -> Option<LinkInfo> {
        None
    }
}

/// A headset that reads nothing does not stall the encoder, though it holds more frames
/// than the encoder's pool keeps: a frame comes for every picture, and each is given to
/// the other headset. Nor is what it holds written over: the frames that wait are as
/// the encoder made them, and so is the one its writer stood in the middle of, once the
/// headset reads again.
///
/// No outcome depends on how fast the machine is, unless a frame takes longer than
/// [`WAIT`]. The outbox drops a delta frame it held for over 120 ms, so on a slow machine
/// the other headset may not be sent every frame, and the stuck one is sent few or none
/// after the first: which ones is not looked at, only that each is accounted for.
#[test]
fn a_stuck_headset_does_not_stall_the_encoder() {
    const PICTURES: usize = 200;
    let mut rig = Rig::new(2);
    let (router, stream) = (Arc::clone(&rig.router), Arc::clone(&rig.stream));
    let (said, came) = mpsc::channel();
    let encoder = encoder(move |event| {
        let made = match &event {
            EncoderEvent::Frame { data, keyframe, .. } => Some((hash_of(data), *keyframe)),
            _ => None,
        };
        let asks = router.stream_event(&stream, event);
        if let Some(made) = made {
            let _ = said.send(made);
        }
        asks
    });
    let Some(encoder) = encoder else {
        return;
    };
    let outbox = rig.take_session();
    let (read, until) = mpsc::channel::<()>();
    let (stands, stood) = mpsc::channel();
    let (frames, got) = mpsc::channel();
    let writer = {
        let outbox = Arc::clone(&outbox);
        let mut socket = Stuck {
            until,
            stands,
            standing: false,
            hash: None,
            frames,
        };
        std::thread::spawn(move || {
            let mut lanes = Lanes::default();
            while let Some(pick) = outbox.next(&mut lanes) {
                lanes.send(pick, &mut socket).unwrap();
            }
        })
    };
    let src = source(&encoder);
    let pictures = pictures();
    let (mut made, mut last_keyframe) = (Vec::new(), 0);
    for n in 0..PICTURES {
        src.push_buffer(pictures[n % pictures.len()].clone())
            .unwrap();
        let (hash, keyframe) = came
            .recv_timeout(WAIT)
            .expect("a frame for each picture, whatever the other headset reads");
        made.push(hash);
        if keyframe {
            last_keyframe = n;
        }
        rig.write();
        if n == 0 {
            stood
                .recv_timeout(WAIT)
                .expect("the writer stands in the first frame");
        }
    }
    assert!(got.try_recv().is_err(), "it stood all the while");
    for other in rig.outboxes() {
        assert_eq!(accounted(other) as usize, PICTURES, "given every frame");
    }
    // A keyframe replaces the frames that wait: all since the last one do.
    let held: Vec<u64> = waiting(&outbox).iter().map(|data| hash_of(data)).collect();
    assert!(
        held.len() > BUFFERS,
        "{} frames wait, the last keyframe was frame {last_keyframe}",
        held.len()
    );
    assert_eq!(held, made[last_keyframe.max(1)..], "as they were made");
    drop(read);
    // The first frame, and then those the outbox still thinks worth sending.
    assert_eq!(got.recv_timeout(WAIT), Ok(made[0]), "whole, as it was made");
    outbox.close();
    writer.join().unwrap();
    let mut later = made[1..].iter();
    for frame in got.try_iter() {
        assert!(
            later.any(|made| *made == frame),
            "a frame as the encoder made it, in order"
        );
    }
}

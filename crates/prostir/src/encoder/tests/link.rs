//! What an encoder's owner hears of its frames and of its end.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use prostir_proto::Codec;

use super::super::link::{Failure, Link, Made, Output};
use super::super::{Backend, EncoderConfig, EncoderEvent, NotOpened};
use crate::locks::lock;

/// What the owner heard, in order.
type Heard = Arc<Mutex<Vec<String>>>;

/// A link whose owner needs a keyframe where `asks` says so of what it hears.
fn link(asks: impl Fn(&str) -> bool + Send + Sync + 'static) -> (Arc<Link>, Heard) {
    let cfg = EncoderConfig {
        codec: Codec::H264,
        bitrate_kbps: 30_000,
        large_kbps: Some(60_000),
        backend: Backend::Va,
        sharp: None,
        rows_up: false,
    };
    let heard = Heard::default();
    let to = Arc::clone(&heard);
    let link = Link::new("test", &cfg, move |event| {
        let what = match event {
            EncoderEvent::Size {
                width,
                height,
                kbps,
                sharpens,
            } => format!("size {width}x{height} {kbps} {sharpens}"),
            EncoderEvent::Frame {
                pts_us,
                keyframe,
                data,
                timing,
            } => format!(
                "frame {pts_us} {keyframe} {:?} {:?}",
                &data[..],
                timing.map(|t| t.repeat)
            ),
            EncoderEvent::Failed(why) => format!("failed {why}"),
            EncoderEvent::SourceLost(why) => format!("source lost {why}"),
            EncoderEvent::Unopened(NotOpened {
                why,
                short,
                resumed,
            }) => format!("unopened {why} {short} {resumed}"),
        };
        let asks = asks(&what);
        lock(&to).push(what);
        asks
    });
    (Arc::new(link), heard)
}

fn made(size: (u32, u32), pts_us: u64, keyframe: bool) -> Made {
    Made {
        size: Some(size),
        pts_us,
        keyframe,
        len: 2,
    }
}

fn bytes(to: &mut Vec<u8>) -> Result<(), ()> {
    to.extend([1, 2]);
    Ok(())
}

fn failure() -> Failure {
    Failure {
        why: "no".into(),
        text: "no (more)".into(),
        short: true,
    }
}

/// The size comes before the first frame and before the first of another size, with the
/// bitrate and preset the encoder was tuned to for it, and not with the frames between.
#[test]
fn a_new_size_is_said_before_its_first_frame() {
    let (link, heard) = link(|_| false);
    let mut output = Output::new(Arc::clone(&link));
    link.format(Some((1920, 1080)), Some((60, 1)), |_| {
        panic!("it has the bitrate of this size")
    });
    assert_eq!(link.pause().gate().rate_mhz(), 60_000);
    for (pts, memory) in [(1, 7), (2, 7), (3, 8)] {
        link.entered(memory);
        let frame = made((1920, 1080), pts, pts == 1);
        output.frame(frame, bytes, || panic!("not asked")).unwrap();
    }
    let told = Cell::new(None);
    link.format(Some((3840, 2160)), None, |to| told.set(to.kbps));
    assert_eq!(told.get(), Some(60_000));
    let frame = made((3840, 2160), 4, true);
    output.frame(frame, bytes, || panic!("not asked")).unwrap();
    assert_eq!(
        *lock(&heard),
        [
            "size 1920x1080 30000 true",
            "frame 1 true [1, 2] Some(false)",
            "frame 2 false [1, 2] Some(true)",
            "frame 3 false [1, 2] Some(false)",
            "size 3840x2160 60000 true",
            "frame 4 true [1, 2] None",
        ]
    );
}

/// Where its owner needs a keyframe, the encoder is asked first, and only then the gate
/// opens: the frame let through is the keyframe's.
#[test]
fn the_gate_opens_after_the_encoder_was_asked() {
    for of in ["size", "frame"] {
        let (link, _) = link(move |what| what.starts_with(of));
        let mut output = Output::new(Arc::clone(&link));
        let asked = Cell::new(0);
        output
            .frame(made((64, 64), 0, false), bytes, || {
                assert!(!link.pause().gate().is_open(), "{of}: not yet");
                asked.set(asked.get() + 1);
            })
            .unwrap();
        assert_eq!(asked.get(), 1, "{of}");
        assert!(link.pause().gate().is_open(), "{of}");
    }
}

/// A frame whose bytes cannot be read is no frame, and that is the caller's to handle.
#[test]
fn a_frame_that_cannot_be_read_is_not_told() {
    let (link, heard) = link(|_| false);
    let mut output = Output::new(link);
    let frame = Made {
        size: None,
        ..made((0, 0), 0, true)
    };
    assert_eq!(
        output.frame(frame, |_| Err("unreadable"), || {}),
        Err("unreadable")
    );
    assert!(lock(&heard).is_empty());
}

/// An error of the encoder before its first frame means it did not open, whether at the
/// start or after a resume that opened it anew; a source that ends before the first
/// frame is a failure, and only after it a source lost.
#[test]
fn an_error_means_another_thing_before_the_first_frame() {
    let says = |encoded: bool, resumed: bool, event: fn(&Link) -> EncoderEvent| {
        let (link, heard) = link(|_| false);
        let mut output = Output::new(Arc::clone(&link));
        if encoded || resumed {
            output.frame(made((64, 64), 0, true), bytes, || {}).unwrap();
        }
        if resumed {
            link.resumed();
            link.reopens();
        }
        assert_eq!(link.encoded(), encoded);
        link.tell(event(&link));
        lock(&heard).pop().unwrap()
    };
    let encoder = |link: &Link| link.encoder_failed(failure());
    assert_eq!(says(false, false, encoder), "unopened no true false");
    assert_eq!(says(false, true, encoder), "unopened no true true");
    assert_eq!(says(true, false, encoder), "failed no (more)");
    let source = |link: &Link| link.source_lost("ended".into());
    assert_eq!(says(false, false, source), "failed ended");
    assert_eq!(says(true, false, source), "source lost ended");
    let other = |link: &Link| link.failed("broken".into());
    assert_eq!(says(false, false, other), "failed broken");
    assert_eq!(says(true, false, other), "failed broken");
}

/// Its owner hears of one end, whatever fails after it; frames that still come are its
/// owner's to let go.
#[test]
fn an_encoder_ends_once() {
    let (link, heard) = link(|_| true);
    assert!(link.tell(link.encoder_failed(failure())));
    assert!(!link.tell(link.failed("the parser too".into())));
    assert!(!link.tell(link.source_lost("and the source".into())));
    assert_eq!(*lock(&heard), ["unopened no true false"]);
}

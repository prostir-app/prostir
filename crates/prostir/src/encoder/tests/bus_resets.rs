//! The bus thread while the pipeline resets its bus: GStreamer throws away the messages
//! a bus holds, and lets none in, from when a pipeline stops until it starts again.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use prostir_proto::Codec;

use super::super::backend::EncodeBackend;
use super::super::gst_backend::{GstBackend, Shared};
use super::super::link::Link;
use super::super::{Backend, EncoderConfig, EncoderEvent, GpuDevices, Input, Retune, SourceSpec};
use super::started;

/// Far longer than any of it takes on a busy machine.
const WAIT: Duration = Duration::from_secs(20);

fn cfg() -> EncoderConfig {
    EncoderConfig {
        codec: Codec::H264,
        bitrate_kbps: 1000,
        large_kbps: None,
        backend: Backend::X264,
        sharp: None,
        rows_up: false,
    }
}

fn input(source: &str) -> Input {
    Input {
        source: SourceSpec::Elements(format!(
            "{source} ! video/x-raw,format=I420,width=64,height=64,framerate=30/1"
        )),
        label: "test".into(),
        frame_rate: None,
        live: true,
    }
}

/// No x264 here: the test is skipped.
fn without_x264() -> bool {
    gst::init().unwrap();
    let without = gst::ElementFactory::find("x264enc").is_none();
    if without {
        eprintln!("skipped: no x264enc");
    }
    without
}

/// What the owner is told of failures.
fn failures() -> (
    Receiver<String>,
    impl Fn(EncoderEvent) -> bool + Send + Sync + 'static,
) {
    let (say, said) = mpsc::channel();
    let on_event = move |e| {
        if let EncoderEvent::Failed(why) = e {
            let _ = say.send(why);
        }
        false
    };
    (said, on_event)
}

/// Runs `what` on a thread of its own: whether it ended in time.
fn ends(what: impl FnOnce() + Send + 'static) -> bool {
    let (say, ended) = mpsc::channel();
    std::thread::spawn(move || {
        what();
        let _ = say.send(());
    });
    ended.recv_timeout(WAIT).is_ok()
}

/// An encoder stops though the bus thread got to nothing of what came on the bus before
/// the pipeline, stopping, threw it all away: the wake-up, and what the stopping elements
/// say. A thread that is slow to wake loses them so once in hundreds of stops; here the
/// bus's handler loses them every time.
#[test]
fn an_encoder_stops_when_the_reset_takes_the_wake_up() {
    if without_x264() {
        return;
    }
    let source = input("appsrc name=src is-live=true format=time");
    let (encoder, backend) = started(&source, &cfg(), |_| false);
    let stop = Arc::clone(&backend.shared.stop);
    let pipeline = backend.pipeline().unwrap();
    let bus = pipeline.bus().unwrap();
    let pipeline = pipeline.downgrade();
    bus.set_sync_handler(move |_, _| {
        let lost = stop.load(Ordering::Relaxed)
            && pipeline
                .upgrade()
                .is_some_and(|p| p.current_state() != gst::State::Null);
        if lost {
            gst::BusSyncReply::Drop
        } else {
            gst::BusSyncReply::Pass
        }
    });
    // The thread sleeps again after what the start said: awake, it would see the stop
    // with no wake-up at all.
    std::thread::sleep(Duration::from_millis(200));
    assert!(ends(move || drop(encoder)), "the stop hangs");
}

/// The bus thread reads on after a resume that started the pipeline over: the owner
/// hears of a failure after it.
#[test]
fn a_failure_after_a_restart_is_told() {
    if without_x264() {
        return;
    }
    let (told, on_event) = failures();
    let source = input("videotestsrc is-live=true");
    let (encoder, backend) = started(&source, &cfg(), on_event);
    assert!(backend.own_source);
    for _ in 0..5 {
        encoder.set_paused(true);
        encoder.set_paused(false);
    }
    gst::element_error!(
        backend.pipeline().unwrap(),
        gst::StreamError::Failed,
        ("broken by the test")
    );
    let why = told.recv_timeout(WAIT).expect("the failure is told");
    assert!(why.contains("broken by the test"), "{why}");
    assert!(ends(move || drop(encoder)), "the stop hangs");
}

/// A bus that cannot be waited on (GStreamer answers at once, with nothing) ends the
/// thread and is told once, instead of being asked again and again.
#[test]
fn a_bus_that_cannot_be_read_is_a_failure() {
    if without_x264() {
        return;
    }
    let source = input("appsrc name=src is-live=true format=time");
    let (told, on_event) = failures();
    let shared = Shared::new(Arc::new(Link::new("test", &cfg(), on_event)));
    let built = GstBackend::build(&source, &cfg(), &GpuDevices::default(), &shared.link).unwrap();
    let bus: gst::Bus = gst::glib::Object::builder()
        .property("enable-async", false)
        .build();
    built.pipeline.set_bus(Some(&bus));
    let thread = GstBackend::watch_bus(&built, &shared).unwrap();
    let ended = ends(move || thread.join().unwrap());
    // Lets the thread go when the test fails.
    shared.stop.store(true, Ordering::Relaxed);
    assert!(ended, "the bus is asked again and again");
    assert_eq!(
        told.try_iter().collect::<Vec<_>>(),
        ["the encoder's bus cannot be read"]
    );
}

/// Stopped, the GStreamer side holds nothing of its pipeline: whoever still has a
/// reference to it (a headset's request for a keyframe) drops nothing that takes time,
/// and asking it or telling it a bitrate does nothing.
#[test]
fn a_stopped_encoder_has_nothing_left_to_let_go() {
    if without_x264() {
        return;
    }
    let source = input("videotestsrc is-live=true");
    let (encoder, backend) = started(&source, &cfg(), |_| false);
    let pipeline = backend.pipeline().unwrap().downgrade();
    assert!(ends(move || drop(encoder)), "the stop hangs");
    assert!(backend.pipeline().is_none());
    assert!(
        pipeline.upgrade().is_none(),
        "the pipeline went with the stop"
    );
    backend.request_keyframe();
    backend.retune(Retune {
        kbps: Some(2000),
        sharp: Some(true),
    });
    backend.drop_waiting();
    backend.set_running(true);
    backend.stop();
    assert!(backend.input().is_none());
}

//! The GStreamer side of an encoder: the pipeline built and started for it, the frames
//! watched on their way in and taken as they come out, the thread that reads its bus,
//! and how it all stops.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use log::{debug, info, warn};

use super::backend::{EncodeBackend, FrameInput};
use super::link::{Failure, Link, Made, Output};
#[cfg(feature = "fake-desktop")]
use super::probe;
use super::{
    Backend, EncoderConfig, GpuDevices, Input, Retune, SourceFailed, bus, draw_time_code, gpu,
    pipeline_description, queue_name, short_of_sessions, target_usage, tell_frame_rate, tell_live,
    tune, va_turns_over,
};
use crate::i18n::t;
use crate::locks::lock;

/// How long a failed start waits for its source to say why, on the bus: the state
/// change and the source's error come from two threads.
const SOURCE_SAYS: std::time::Duration = std::time::Duration::from_millis(500);

/// A source's failure while the encoder starts: kept for the start to return
/// rather than told as the encoder's (which would end the session); and whether the
/// source failed at all, for the stop.
#[derive(Default)]
pub(super) struct SourceGate {
    /// Started (failures are told from then on), and the failure kept before.
    pub(super) state: Mutex<(bool, Option<String>)>,
    pub(super) came: std::sync::Condvar,
    pub(super) failed: AtomicBool,
}

/// A pipeline built for an encoder, before it starts. Dropped here only when the start
/// fails: its graphics devices then go before the pipeline (the fields drop in order).
pub(super) struct Built {
    pub(super) devices: gpu::Lease,
    pub(super) sink: gst_app::AppSink,
    pub(super) pipeline: gst::Pipeline,
    /// Its encoder is the fake one.
    #[cfg(feature = "fake-desktop")]
    pub(super) fake: bool,
}

/// What an encoder has in common with its pipeline's callbacks and its bus thread.
pub(super) struct Shared {
    /// Set as it stops: the bus thread then ends with the next message.
    pub(super) stop: Arc<AtomicBool>,
    pub(super) gate: Arc<SourceGate>,
    pub(super) link: Arc<Link>,
}

impl Shared {
    pub(super) fn new(link: Arc<Link>) -> Self {
        Self {
            stop: Arc::default(),
            gate: Arc::default(),
            link,
        }
    }
}

/// An encoder that is a GStreamer pipeline.
pub(super) struct GstBackend {
    /// What runs, until it is stopped.
    running: Mutex<Option<Running>>,
    /// Its elements, for as long as the pipeline has them: whoever asks for a keyframe
    /// or another bitrate later keeps nothing of a stopped pipeline.
    sink: gst::glib::WeakRef<gst_app::AppSink>,
    enc: gst::glib::WeakRef<gst::Element>,
    pub(super) shared: Shared,
    /// It reads its source itself, which sends nothing after a pause until the screen
    /// changes (a source inside the pipeline, as `pipewiresrc` was for KWin's streams):
    /// it is started over on resuming. A capture pushing its own frames (`appsrc`) hears
    /// of the resume through its [`super::Pause`] and sends a picture by itself (KWin's
    /// feed starts its stream over).
    pub(super) own_source: bool,
    /// A fake hardware encoder, and whether it opens; it is then counted until it stops.
    #[cfg(feature = "fake-desktop")]
    fake: Option<bool>,
}

/// What a started encoder holds, let go in [`EncodeBackend::stop`].
struct Running {
    pipeline: gst::Pipeline,
    /// The graphics devices it took, let go after the pipeline stopped.
    devices: gpu::Lease,
    bus_thread: JoinHandle<()>,
}

impl GstBackend {
    /// An encoder of `input` with `cfg`, not started, that says what it makes through
    /// `link`. Its graphics device is from `gpu`.
    pub(super) fn open(
        input: &Input,
        cfg: &EncoderConfig,
        gpu: &GpuDevices,
        link: Arc<Link>,
    ) -> Result<Self> {
        let shared = Shared::new(link);
        let built = Self::build(input, cfg, gpu, &shared.link)?;
        Self::attach_probes(&built, &shared);
        Self::attach_sink(&built, &shared);
        let bus_thread = Self::watch_bus(&built, &shared)?;
        Ok(Self {
            sink: built.sink.downgrade(),
            enc: built
                .pipeline
                .by_name("enc")
                .map(|enc| enc.downgrade())
                .unwrap_or_default(),
            shared,
            own_source: built.pipeline.by_name("src").is_none(),
            #[cfg(feature = "fake-desktop")]
            fake: (cfg.backend == Backend::Fake).then(probe::fake::opens),
            running: Mutex::new(Some(Running {
                pipeline: built.pipeline,
                devices: built.devices,
                bus_thread,
            })),
        })
    }

    /// Its pipeline, until it is stopped.
    pub(super) fn pipeline(&self) -> Option<gst::Pipeline> {
        lock(&self.running).as_ref().map(|r| r.pipeline.clone())
    }

    /// The pipeline for `input` and `cfg`, not started: its elements tuned, the source
    /// told what it does not say itself, each frame dropped before the encoder counted
    /// at the gate, and its graphics device from `gpu` (which is to come before the
    /// pipeline leaves the `NULL` state).
    pub(super) fn build(
        input: &Input,
        cfg: &EncoderConfig,
        gpu: &GpuDevices,
        link: &Arc<Link>,
    ) -> Result<Built> {
        // A card whose converter cannot turn the picture over: the next way is tried
        // (and the note says why this one was not).
        if cfg.rows_up && cfg.backend == Backend::Va && !va_turns_over() {
            bail!("{}", t("pc-encoder-cannot-turn-over"));
        }
        let desc = pipeline_description(input, cfg)?;
        debug!("pipeline: {desc}");
        let pipeline = gst::parse::launch(&desc)
            .context("failed to build GStreamer pipeline (are gst-plugins-bad with VA and gst-plugin-pipewire installed?)")?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        let sink = pipeline
            .by_name("sink")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("appsink missing"))?;
        tune(&pipeline, cfg);
        // The source's last pad, before the queue.
        if let Some(pad) = pipeline
            .by_name(&queue_name(&input.label))
            .and_then(|q| q.static_pad("sink"))
            .and_then(|p| p.peer())
        {
            if let Some((numer, denom)) = input.frame_rate {
                tell_frame_rate(&pad, gst::Fraction::new(numer, denom));
            }
            if input.live {
                tell_live(&pad);
            }
        }
        if let Some(pad) = pipeline
            .by_name("timecode")
            .and_then(|e| e.static_pad("src"))
        {
            draw_time_code(&pad);
        }
        // The queue before the encoder is full when a frame comes: the encoder is
        // still busy with the frames before, and the oldest is dropped (a frame of a
        // monitor faster than the encoder).
        if let Some(queue) = pipeline.by_name(&queue_name(&input.label)) {
            let link = Arc::clone(link);
            queue.connect("overrun", false, move |_| {
                link.dropped();
                None
            });
        }
        let devices = gpu.share_with(&pipeline);
        Ok(Built {
            devices,
            sink,
            pipeline,
            #[cfg(feature = "fake-desktop")]
            fake: cfg.backend == Backend::Fake,
        })
    }

    /// Watches the frames on their way into the encoder: their format, size and rate,
    /// which the encoder is tuned for before it takes them, and when each came.
    fn attach_probes(built: &Built, shared: &Shared) {
        // Frames enter the encoder in order and (no B-frames) leave in order, so a FIFO
        // of arrival times pairs them up despite the encoder rewriting timestamps.
        if let Some(pad) = built
            .pipeline
            .by_name("enc_in")
            .and_then(|e| e.static_pad("sink"))
        {
            // What the frames really come as (GPU buffers or memory, format, layout,
            // rate): said once for each change. The encoder is tuned for their size
            // before it takes them.
            let link = Arc::clone(&shared.link);
            let enc = built.pipeline.by_name("enc").map(|e| e.downgrade());
            pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                if let Some(event) = info.event()
                    && let gst::EventView::Caps(c) = event.view()
                {
                    info!("{}: frames come as {}", link.label(), c.caps());
                    let first = c.caps().structure(0);
                    let rate = first
                        .and_then(|s| s.get::<gst::Fraction>("framerate").ok())
                        .map(|rate| (rate.numer(), rate.denom()));
                    // GPU buffers' caps (`DMA_DRM`) are no `VideoInfo`.
                    let size = first.and_then(|s| {
                        Some((
                            u32::try_from(s.get::<i32>("width").ok()?).ok()?,
                            u32::try_from(s.get::<i32>("height").ok()?).ok()?,
                        ))
                    });
                    let enc = enc.as_ref().and_then(gst::glib::WeakRef::upgrade);
                    link.format(size, rate, |to| {
                        if let Some(enc) = &enc {
                            retune(enc, to);
                        }
                    });
                }
                gst::PadProbeReturn::Ok
            });
            let link = Arc::clone(&shared.link);
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                let memory = info
                    .buffer()
                    .filter(|b| b.n_memory() > 0)
                    .map_or(0, |b| b.peek_memory(0).as_ptr() as usize);
                link.entered(memory);
                gst::PadProbeReturn::Ok
            });
        }
    }

    /// Gives the sink the callback that takes each encoded frame, on GStreamer's thread:
    /// the size first and whenever it changes, then the frame in memory of its own.
    fn attach_sink(built: &Built, shared: &Shared) {
        // An encoder a test asked to break: once it sent a frame, it fails as a
        // driver can in the middle of a stream.
        #[cfg(feature = "fake-desktop")]
        let breaker = built.pipeline.by_name("enc").map(|e| e.downgrade());
        #[cfg(feature = "fake-desktop")]
        let fake = built.fake;
        #[cfg(feature = "fake-desktop")]
        let broke = AtomicBool::new(false);
        #[cfg(feature = "fake-desktop")]
        let node = shared.link.label().to_owned();
        let mut output = Output::new(Arc::clone(&shared.link));
        built.sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let size = sample.caps().and_then(|c| c.structure(0)).and_then(|s| {
                        Some((
                            s.get::<i32>("width").ok()? as u32,
                            s.get::<i32>("height").ok()? as u32,
                        ))
                    });
                    let made = Made {
                        size,
                        pts_us: buffer.pts().map_or(0, gst::ClockTime::useconds),
                        keyframe: !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT),
                        len: buffer.size(),
                    };
                    output
                        .frame(made, |to| copy_out(buffer, to), || request_keyframe(sink))
                        .map_err(|_| gst::FlowError::Error)?;
                    #[cfg(feature = "fake-desktop")]
                    if let Some(enc) = breaker.as_ref().and_then(gst::glib::WeakRef::upgrade)
                        && !broke.load(Ordering::Relaxed)
                        && crate::platform::encoder_breaks(&node, fake)
                    {
                        broke.store(true, Ordering::Relaxed);
                        gst::element_error!(
                            enc,
                            gst::StreamError::Encode,
                            ("broken on purpose (break-encoder)")
                        );
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
    }

    /// Starts the thread that reads the pipeline's bus until the encoder stops, and tells
    /// its owner what it reads there: a failure, or the end of the source.
    pub(super) fn watch_bus(built: &Built, shared: &Shared) -> Result<JoinHandle<()>> {
        let bus = built
            .pipeline
            .bus()
            .ok_or_else(|| anyhow!("pipeline without bus"))?;
        let stop = Arc::clone(&shared.stop);
        let gate = Arc::clone(&shared.gate);
        let link = Arc::clone(&shared.link);
        let owner = {
            let link = Arc::clone(&link);
            Arc::new(move |event| link.tell(event))
        };
        let thread = bus::spawn(format!("gst-bus-{}", link.label()), owner, move |tell| {
            let node = link.label();
            // Sleeps until a message comes: dropping the encoder posts one.
            while !stop.load(Ordering::Relaxed) {
                let Some(msg) = bus.timed_pop(gst::ClockTime::NONE) else {
                    // Not a bus that flushes as the pipeline restarts: GStreamer goes
                    // on waiting through that. Without a time limit it gives nothing
                    // only when it cannot wait on this bus at all, and asking again
                    // would turn on the spot: the owner makes the encoder again.
                    if !stop.load(Ordering::Relaxed) {
                        let why = "the encoder's bus cannot be read".to_owned();
                        tell(link.failed(why));
                    }
                    break;
                };
                match msg.view() {
                    gst::MessageView::Error(e) => {
                        let text = format!("{} ({:?})", e.error(), e.debug());
                        // The source (an element taking nothing in) lost its
                        // resource (its stream, a file): not the encoder's
                        // doing. Not a stream error (not negotiated, the
                        // data flow stopped), which may well be the encoder's.
                        let by_source = e.error().is::<gst::ResourceError>()
                            && msg
                                .src()
                                .and_then(|s| s.downcast_ref::<gst::Element>())
                                .is_some_and(|e| e.sink_pads().is_empty());
                        if by_source {
                            gate.failed.store(true, Ordering::Relaxed);
                            let mut state = lock(&gate.state);
                            if !state.0 {
                                warn!("encoder for {node}: its source failed: {text}");
                                state.1 = Some(text);
                                gate.came.notify_all();
                                break;
                            }
                            drop(state);
                            // After the start: its stream is gone.
                            tell(link.source_lost(text));
                            break;
                        }
                        // The encoder, or its converter.
                        let by_encoder = msg
                            .src()
                            .is_some_and(|s| matches!(s.name().as_str(), "enc" | "enc_in"));
                        tell(if by_encoder {
                            let error = e.error();
                            link.encoder_failed(Failure {
                                why: error.to_string(),
                                short: short_of_sessions(Some(&error), &text),
                                text,
                            })
                        } else {
                            link.failed(text)
                        });
                        break;
                    }
                    gst::MessageView::Warning(w) => {
                        warn!("encoder for {node}: {}", w.error());
                    }
                    // Only a source ends the stream (the desktop's stream of
                    // the output ended); before the first frame, as above.
                    gst::MessageView::Eos(_) => {
                        tell(link.source_lost("stream ended".to_owned()));
                        break;
                    }
                    _ => {}
                }
            }
        })?;
        Ok(thread)
    }
}

impl EncodeBackend for GstBackend {
    fn start(&self) -> Result<()> {
        #[cfg(feature = "fake-desktop")]
        if self.fake == Some(true) {
            probe::fake::OPEN.fetch_add(1, Ordering::Relaxed);
        }
        let pipeline = self.pipeline().context("the encoder is stopped")?;
        let started = pipeline.set_state(gst::State::Playing);
        // A source that failed is its own failure, at once (the encoder is dropped
        // without waiting for it to stop: see `stop`).
        let failed = {
            let mut state = lock(&self.shared.gate.state);
            if started.is_err() && state.1.is_none() {
                state = self
                    .shared
                    .gate
                    .came
                    .wait_timeout_while(state, SOURCE_SAYS, |s| s.1.is_none())
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            state.0 = true;
            state.1.take()
        };
        if let Some(why) = failed {
            return Err(SourceFailed(why).into());
        }
        started.context("cannot start encoder pipeline")?;
        // One more fake hardware encoder than it opens says so, as a real one does once
        // it has the first frame's format.
        #[cfg(feature = "fake-desktop")]
        if self.fake == Some(false)
            && let Some(enc) = self.enc.upgrade()
        {
            gst::element_error!(
                enc,
                gst::ResourceError::NoSpaceLeft,
                ("no more encoder sessions")
            );
        }
        Ok(())
    }

    fn input(&self) -> Option<FrameInput> {
        self.pipeline()?
            .by_name("src")
            .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
            .map(FrameInput::AppSrc)
    }

    fn request_keyframe(&self) {
        if let Some(sink) = self.sink.upgrade() {
            request_keyframe(&sink);
        }
    }

    fn retune(&self, to: Retune) {
        if let Some(enc) = self.enc.upgrade() {
            retune(&enc, to);
        }
    }

    /// Frames a capture pushed just before the pause wait in the queues: let go, so the
    /// headset coming back sees no old picture before the capture's new one (which the
    /// keyframe asked for next comes with).
    fn drop_waiting(&self) {
        if let Some(src) = self.pipeline().and_then(|p| p.by_name("src")) {
            src.send_event(gst::event::FlushStart::new());
            src.send_event(gst::event::FlushStop::new(false));
        }
    }

    fn set_running(&self, running: bool) {
        let Some(pipeline) = self.pipeline() else {
            return;
        };
        if running && self.own_source {
            // Resumed as it was, an idle screen would send no frame at all (the picture
            // in the headset stays frozen, or a headset that just connected gets no
            // monitors): connected again, the source sends the current picture at once.
            let _ = pipeline.set_state(gst::State::Null);
            // It opens again with the first frame.
            self.shared.link.reopens();
        }
        let _ = pipeline.set_state(if running {
            gst::State::Playing
        } else {
            gst::State::Paused
        });
    }

    fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        let Some(running) = lock(&self.running).take() else {
            return;
        };
        let Running {
            pipeline,
            mut devices,
            bus_thread,
        } = running;
        wake_bus_thread(&pipeline);
        // A source whose stream failed may take long to stop (`pipewiresrc` of
        // gst-plugin-pipewire 1.6 waited up to 30 s for a format that never came,
        // `wait_negotiated`): stopped on a thread of its own, holding nobody up; the
        // graphics devices go to it once it runs, and after the pipeline stopped.
        let stopper = self.shared.gate.failed.load(Ordering::Relaxed).then(|| {
            let pipeline = pipeline.clone();
            let (give, take) = std::sync::mpsc::channel::<gpu::Lease>();
            std::thread::Builder::new()
                .name("gst-stop".into())
                .spawn(move || {
                    let _ = pipeline.set_state(gst::State::Null);
                    drop(take.recv());
                })
                .map(|_| give)
        });
        match stopper {
            Some(Ok(give)) => {
                let _ = give.send(std::mem::take(&mut devices));
            }
            // No thread: stopped here, the devices after it.
            _ => {
                let _ = pipeline.set_state(gst::State::Null);
                // Stopped, the pipeline threw away what the bus held, the wake-up too
                // when the thread had not taken it yet, and lets nothing in any more:
                // without another the thread, and this join, would wait for ever. (A
                // source that failed ended the thread by itself.)
                if let Some(bus) = pipeline.bus() {
                    bus.set_flushing(false);
                }
                wake_bus_thread(&pipeline);
            }
        }
        let _ = bus_thread.join();
        #[cfg(feature = "fake-desktop")]
        if self.fake == Some(true) {
            probe::fake::OPEN.fetch_sub(1, Ordering::Relaxed);
        }
        // Here, not with this backend: its last reference may go on another thread.
        drop(pipeline);
        drop(devices);
    }
}

/// Wakes the thread that reads the bus of `pipeline`, which then sees that it is to stop.
fn wake_bus_thread(pipeline: &gst::Pipeline) {
    if let Some(bus) = pipeline.bus() {
        let _ = bus.post(gst::message::Application::new(gst::Structure::new_empty(
            "prostir-stop",
        )));
    }
}

/// Sets on the encoder's element `enc` what `to` changes.
fn retune(enc: &gst::Element, to: Retune) {
    if let Some(kbps) = to.kbps {
        enc.set_property("bitrate", kbps);
    }
    if to.sharp.is_some() {
        enc.set_property("target-usage", target_usage(to.sharp));
    }
}

/// Asks the encoder of `sink` for a keyframe, which comes with the next frame.
fn request_keyframe(sink: &gst_app::AppSink) {
    let event = gst_video::UpstreamForceKeyUnitEvent::builder()
        .all_headers(true)
        .build();
    if let Some(pad) = sink.static_pad("sink") {
        pad.push_event(event);
    }
}

/// The bytes of an encoded frame, put at the end of `to`: piece by piece, since VA-API's
/// H.264 and H.265 come from the parser in two pieces of memory, and mapping such a
/// buffer whole makes GStreamer join them in new memory first.
pub(super) fn copy_out(
    buffer: &gst::BufferRef,
    to: &mut Vec<u8>,
) -> Result<(), gst::glib::BoolError> {
    for piece in buffer.iter_memories() {
        to.extend_from_slice(&piece.map_readable()?);
    }
    Ok(())
}

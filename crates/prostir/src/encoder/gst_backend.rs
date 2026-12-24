//! The GStreamer side of an encoder: the pipeline built and started for it, the frames
//! watched on their way in and taken as they come out, the thread that reads its bus,
//! and how it all stops.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use log::{debug, error, info, warn};

use super::link::Probe;
#[cfg(feature = "fake-desktop")]
use super::probe;
use super::{
    Backend, Encoder, EncoderConfig, EncoderEvent, GpuDevices, Input, NotOpened, Pause, Retune,
    SourceFailed, Tuner, bus, draw_time_code, gpu, pipeline_description, queue_name,
    short_of_sessions, target_usage, tell_frame_rate, tell_live, tune, va_turns_over,
};
use crate::frame_pool::FramePool;
use crate::i18n::t;
use crate::locks::lock;

/// How long a failed start waits for its source to say why, on the bus: the state
/// change and the source's error come from two threads.
const SOURCE_SAYS: std::time::Duration = std::time::Duration::from_millis(500);

/// A source's failure while the encoder starts: kept for [`Encoder::start`] to return
/// rather than told as the encoder's (which would end the session); and whether the
/// source failed at all, for [`Encoder`]'s drop.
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
    /// What the capture follows: the pause, and the gate of the frames.
    pub(super) paused: Arc<Pause>,
    pub(super) sink: gst_app::AppSink,
    pub(super) pipeline: gst::Pipeline,
    pub(super) backend: Backend,
    /// Its input's label, for logs.
    pub(super) node: String,
}

/// What an encoder has in common with its pipeline's callbacks and its bus thread; the
/// fields kept by [`Encoder`] are described there.
pub(super) struct Shared {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) gate: Arc<SourceGate>,
    /// Nothing encoded yet: an error of the encoder now means it did not open.
    pub(super) encoded: Arc<AtomicBool>,
    pub(super) resumed: Arc<AtomicBool>,
    pub(super) tuning: Arc<Tuner>,
    /// The frames inside the encoder: noted as they enter it, taken as they leave.
    pub(super) probe: Arc<Mutex<Probe>>,
}

impl Shared {
    pub(super) fn new(cfg: &EncoderConfig) -> Self {
        Self {
            stop: Arc::default(),
            gate: Arc::default(),
            encoded: Arc::default(),
            resumed: Arc::default(),
            tuning: Arc::new(Tuner::new(cfg)),
            probe: Arc::default(),
        }
    }
}

impl Encoder {
    /// The pipeline for `input` and `cfg`, not started: its elements tuned, the source
    /// told what it does not say itself, each frame dropped before the encoder counted
    /// at the gate, and its graphics device from `gpu` (which is to come before the
    /// pipeline leaves the `NULL` state).
    pub(super) fn build(input: &Input, cfg: &EncoderConfig, gpu: &GpuDevices) -> Result<Built> {
        // A card whose converter cannot turn the picture over: the next way is tried
        // (and the note says why this one was not).
        if cfg.rows_up && cfg.backend == Backend::Va && !va_turns_over() {
            bail!("{}", t("pc-encoder-cannot-turn-over"));
        }
        let desc = pipeline_description(input, cfg)?;
        let node = input.label.clone();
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
        // What the capture follows: the pause, and the gate of the frames.
        let paused = Arc::new(Pause::default());
        // The queue before the encoder is full when a frame comes: the encoder is
        // still busy with the frames before, and the oldest is dropped (a frame of a
        // monitor faster than the encoder).
        if let Some(queue) = pipeline.by_name(&queue_name(&input.label)) {
            let gate = Arc::clone(paused.gate());
            queue.connect("overrun", false, move |_| {
                gate.dropped();
                None
            });
        }
        let devices = gpu.share_with(&pipeline);
        Ok(Built {
            devices,
            paused,
            sink,
            pipeline,
            backend: cfg.backend,
            node,
        })
    }

    /// Watches the frames on their way into the encoder: their format, size and rate,
    /// which the encoder is tuned for before it takes them, and when each came.
    pub(super) fn attach_probes(built: &Built, shared: &Shared) {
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
            let node = built.node.clone();
            let tuning = Arc::clone(&shared.tuning);
            let enc = built.pipeline.by_name("enc").map(|e| e.downgrade());
            let gate = Arc::clone(built.paused.gate());
            pad.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                if let Some(event) = info.event()
                    && let gst::EventView::Caps(c) = event.view()
                {
                    info!("{node}: frames come as {}", c.caps());
                    // The monitor's full rate, as the encoder budgets by it.
                    if let Some(rate) = c
                        .caps()
                        .structure(0)
                        .and_then(|s| s.get::<gst::Fraction>("framerate").ok())
                    {
                        gate.set_rate(rate.numer(), rate.denom());
                    }
                    // GPU buffers' caps (`DMA_DRM`) are no `VideoInfo`.
                    let size = c.caps().structure(0).and_then(|s| {
                        Some((
                            u32::try_from(s.get::<i32>("width").ok()?).ok()?,
                            u32::try_from(s.get::<i32>("height").ok()?).ok()?,
                        ))
                    });
                    if let Some(enc) = enc.as_ref().and_then(gst::glib::WeakRef::upgrade) {
                        let (w, h) = size.unwrap_or_default();
                        let ((), told) = tuning.change(|t| t.size = size, |to| retune(&enc, to));
                        if told.sharp.is_some() {
                            let usage = target_usage(told.sharp);
                            info!("{node}: target-usage {usage} for {w}x{h}");
                        }
                        if let Some(kbps) = told.kbps {
                            info!("{node}: {} Mbit/s for {w}x{h}", kbps / 1000);
                        }
                    }
                }
                gst::PadProbeReturn::Ok
            });
            let probe = Arc::clone(&shared.probe);
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                // The memory the picture lies in: a source's keepalive sends the memory
                // of the frame before again, new pictures come in other memory.
                let memory = info
                    .buffer()
                    .filter(|b| b.n_memory() > 0)
                    .map_or(0, |b| b.peek_memory(0).as_ptr() as usize);
                lock(&probe).entered(memory);
                gst::PadProbeReturn::Ok
            });
        }
    }

    /// Gives the sink the callback that takes each encoded frame, on GStreamer's thread:
    /// the size first and whenever it changes, then the frame in memory of its own.
    pub(super) fn attach_sink<F>(built: &Built, shared: &Shared, on_event: &Arc<F>)
    where
        F: Fn(EncoderEvent) -> bool + Send + Sync + 'static,
    {
        let on_event = Arc::clone(on_event);
        let node = built.node.clone();
        let encoded = Arc::clone(&shared.encoded);
        let tuned = Arc::clone(&shared.tuning);
        let pause = Arc::clone(&built.paused);
        let probe = Arc::clone(&shared.probe);
        let last_size = Mutex::new((0u32, 0u32));
        // An encoder a test asked to break: once it sent a frame, it fails as a
        // driver can in the middle of a stream.
        #[cfg(feature = "fake-desktop")]
        let breaker = built.pipeline.by_name("enc").map(|e| e.downgrade());
        #[cfg(feature = "fake-desktop")]
        let fake = built.backend == Backend::Fake;
        #[cfg(feature = "fake-desktop")]
        let broke = AtomicBool::new(false);
        // The memory of this encoder's frames. A frame a session still holds as the
        // encoder goes (it starts over, or its monitor is gone) outlives the pool.
        let mut pool = FramePool::default();
        built.sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    encoded.store(true, Ordering::Relaxed);
                    if let Some(info) = sample.caps().and_then(|c| c.structure(0)).and_then(|s| {
                        Some((
                            s.get::<i32>("width").ok()? as u32,
                            s.get::<i32>("height").ok()? as u32,
                        ))
                    }) {
                        let mut last = lock(&last_size);
                        if *last != info {
                            *last = info;
                            let (kbps, sharpens) = {
                                let tuned = tuned.now();
                                (tuned.kbps, tuned.sharpens())
                            };
                            if on_event(EncoderEvent::Size {
                                width: info.0,
                                height: info.1,
                                kbps,
                                sharpens,
                            }) {
                                request_keyframe(sink, &pause);
                            }
                        }
                    }
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let keyframe = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    let pts_us = buffer.pts().map_or(0, gst::ClockTime::useconds);
                    let timing = lock(&probe).left(&node);
                    let data = pool
                        .fill(buffer.size(), Instant::now(), |to| copy_out(buffer, to))
                        .map_err(|_| gst::FlowError::Error)?;
                    if on_event(EncoderEvent::Frame {
                        pts_us,
                        keyframe,
                        data,
                        timing,
                    }) {
                        request_keyframe(sink, &pause);
                    }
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
    pub(super) fn watch_bus<F>(
        built: &Built,
        shared: &Shared,
        on_event: &Arc<F>,
    ) -> Result<JoinHandle<()>>
    where
        F: Fn(EncoderEvent) -> bool + Send + Sync + 'static,
    {
        let bus = built
            .pipeline
            .bus()
            .ok_or_else(|| anyhow!("pipeline without bus"))?;
        let node = built.node.clone();
        let stop = Arc::clone(&shared.stop);
        let encoded = Arc::clone(&shared.encoded);
        let resumed = Arc::clone(&shared.resumed);
        let gate = Arc::clone(&shared.gate);
        let thread = bus::spawn(
            format!("gst-bus-{node}"),
            Arc::clone(on_event),
            move |on_event| {
                // Sleeps until a message comes: dropping the encoder posts one.
                while !stop.load(Ordering::Relaxed) {
                    let Some(msg) = bus.timed_pop(gst::ClockTime::NONE) else {
                        // Not a bus that flushes as the pipeline restarts: GStreamer goes
                        // on waiting through that. Without a time limit it gives nothing
                        // only when it cannot wait on this bus at all, and asking again
                        // would turn on the spot: the owner makes the encoder again.
                        if !stop.load(Ordering::Relaxed) {
                            error!("encoder for {node}: its bus cannot be read");
                            on_event(EncoderEvent::Failed(
                                "the encoder's bus cannot be read".to_owned(),
                            ));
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
                                // After the start, once the stream flowed: its stream
                                // is gone. Before its first frame it may as well be
                                // the encoder that the source could not agree with
                                // (a format, a modifier): that goes on as a failure.
                                drop(state);
                                if encoded.load(Ordering::Relaxed) {
                                    warn!("encoder for {node}: its source is gone: {text}");
                                    on_event(EncoderEvent::SourceLost(text));
                                    break;
                                }
                            }
                            // The encoder (or its converter) before its first frame:
                            // it did not open, and another encoder may.
                            let by_encoder = msg
                                .src()
                                .is_some_and(|s| matches!(s.name().as_str(), "enc" | "enc_in"));
                            if by_encoder && !encoded.load(Ordering::Relaxed) {
                                warn!("encoder for {node} did not open: {text}");
                                let error = e.error();
                                on_event(EncoderEvent::Unopened(NotOpened {
                                    why: error.to_string(),
                                    short: short_of_sessions(Some(&error), &text),
                                    resumed: resumed.load(Ordering::Relaxed),
                                }));
                            } else {
                                error!("encoder for {node}: {text}");
                                on_event(EncoderEvent::Failed(text));
                            }
                            break;
                        }
                        gst::MessageView::Warning(w) => {
                            warn!("encoder for {node}: {}", w.error());
                        }
                        // Only a source ends the stream (the desktop's stream of
                        // the output ended); before the first frame, as above.
                        gst::MessageView::Eos(_) => {
                            let why = "stream ended".to_owned();
                            on_event(if encoded.load(Ordering::Relaxed) {
                                EncoderEvent::SourceLost(why)
                            } else {
                                EncoderEvent::Failed(why)
                            });
                            break;
                        }
                        _ => {}
                    }
                }
            },
        )?;
        Ok(thread)
    }

    /// Starts the pipeline. An error is that of the start: the caller drops the encoder,
    /// which stops what runs.
    pub(super) fn play(&self) -> Result<()> {
        #[cfg(feature = "fake-desktop")]
        if self.fake_open {
            probe::fake::OPEN.fetch_add(1, Ordering::Relaxed);
        }
        let started = self.pipeline.set_state(gst::State::Playing);
        // A source that failed is its own failure, at once (the encoder is dropped
        // without waiting for it to stop: see `Drop`).
        let failed = {
            let mut state = lock(&self.gate.state);
            if started.is_err() && state.1.is_none() {
                state = self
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
        if self.kind.0 == Backend::Fake
            && !self.fake_open
            && let Some(enc) = self.pipeline.by_name("enc")
        {
            gst::element_error!(
                enc,
                gst::ResourceError::NoSpaceLeft,
                ("no more encoder sessions")
            );
        }
        Ok(())
    }

    /// Wakes the bus thread, which then sees `stop`.
    fn wake_bus_thread(&self) {
        if let Some(bus) = self.pipeline.bus() {
            let _ = bus.post(gst::message::Application::new(gst::Structure::new_empty(
                "prostir-stop",
            )));
        }
    }
}

/// Sets on the encoder's element `enc` what `to` changes.
pub(super) fn retune(enc: &gst::Element, to: Retune) {
    if let Some(kbps) = to.kbps {
        enc.set_property("bitrate", kbps);
    }
    if to.sharp.is_some() {
        enc.set_property("target-usage", target_usage(to.sharp));
    }
}

/// Asks the encoder of `sink` for a keyframe, which comes with the next frame: that one
/// passes the gate of `pause` at once.
pub(super) fn request_keyframe(sink: &gst_app::AppSink, pause: &Pause) {
    let event = gst_video::UpstreamForceKeyUnitEvent::builder()
        .all_headers(true)
        .build();
    if let Some(pad) = sink.static_pad("sink") {
        pad.push_event(event);
    }
    // Only once the encoder was asked: the frame let through is the keyframe's.
    pause.open_gate();
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wake_bus_thread();
        // A source whose stream failed may take long to stop (`pipewiresrc` of
        // gst-plugin-pipewire 1.6 waited up to 30 s for a format that never came,
        // `wait_negotiated`): stopped on a thread of its own, holding nobody up; the graphics devices go
        // to it once it runs, and after the pipeline stopped.
        let stopper = self.gate.failed.load(Ordering::Relaxed).then(|| {
            let pipeline = self.pipeline.clone();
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
                let _ = give.send(std::mem::take(&mut self.devices));
            }
            // No thread: stopped here, the devices after it (the fields drop later).
            _ => {
                let _ = self.pipeline.set_state(gst::State::Null);
                // Stopped, the pipeline threw away what the bus held, the wake-up too
                // when the thread had not taken it yet, and lets nothing in any more:
                // without another the thread, and this join, would wait for ever. (A
                // source that failed ended the thread by itself.)
                if let Some(bus) = self.pipeline.bus() {
                    bus.set_flushing(false);
                }
                self.wake_bus_thread();
            }
        }
        if let Some(t) = self.bus_thread.take() {
            let _ = t.join();
        }
        #[cfg(feature = "fake-desktop")]
        if self.fake_open {
            probe::fake::OPEN.fetch_sub(1, Ordering::Relaxed);
        }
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

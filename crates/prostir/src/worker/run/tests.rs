use super::super::WantedScreen;
use super::encoders::{encoder_sink, kept_note};
use super::place::{follow_rescaled, origin_at};
use super::*;
use crate::encoder::{Input, SourceSpec};
use crate::platform::{
    AddModel, Cursor, DesktopCaps, FrameSource, Memory, Origin, Outputs, PhysicalDisplay, Pointer,
    ScaleRefused, Scales, Windows,
};
use std::sync::atomic::AtomicU32;
use std::sync::{Condvar, Mutex};

/// What the stub desktop was asked to do, in order.
type Calls = Arc<Mutex<Vec<String>>>;

/// A desktop whose `make` waits while its gate is shut, as KScreen thinking.
struct Stub {
    caps: DesktopCaps,
    calls: Calls,
    gate: Arc<(Mutex<bool>, Condvar)>,
    outputs: Arc<Mutex<Outputs>>,
    /// The scale the desktop lists its outputs at: the one an output is made with,
    /// until a test gives another, as a person in the desktop's settings.
    scale: DeskScale,
    /// Making a monitor fails while set.
    refuse: Arc<AtomicBool>,
    /// A layout with new scales fails while set.
    refuse_scales: Arc<AtomicBool>,
    refusals: Arc<Mutex<Refusals>>,
    /// The next question for the outputs goes unanswered (see [`Refusals::mute`]).
    outputs_mute: AtomicBool,
    own_scales: OwnScales,
    /// With the worker's steps here: the step under way at each question for the outputs.
    looks_at: LooksAt,
    looked_in: Arc<Mutex<Vec<String>>>,
    /// Every output it made says it is paused while set (the lock screen).
    paused: Arc<AtomicBool>,
    /// Every output it made says the desktop closed it while set.
    closed: Arc<AtomicBool>,
    /// Making a monitor is not yet possible this many times more (see [`NotYet`]).
    not_yet: Arc<AtomicU32>,
}

type DeskScale = Arc<Mutex<Option<u16>>>;

/// Outputs the desktop has at a scale of their own, instead of the one for all.
type OwnScales = Arc<Mutex<BTreeMap<OutputKey, u16>>>;
type LooksAt = Arc<Mutex<Option<Arc<Steps>>>>;
type OnScales = Box<dyn FnMut(&[(OutputKey, u16)]) + Send>;

/// How the stub desktop refuses layouts.
#[derive(Default)]
struct Refusals {
    /// Scales it says it refuses, giving the others.
    said: Vec<ScaleRefused>,
    /// Outputs a new scale for which fails the whole layout with no word of why; with a
    /// scale, the output has that one then.
    silent: Vec<(OutputKey, Option<u16>)>,
    /// Every layout fails.
    layouts: bool,
    /// It fails the next so many layouts with new scales, and only those.
    briefly: u32,
    /// The desktop lists no output once a layout with new scales failed.
    mute: bool,
    /// Called with each layout with new scales asked for, before anything comes of it.
    on_scales: Option<OnScales>,
}

/// `outputs` lists `key`, of `pixels`, at `percent` from now on.
fn list_at(outputs: &Mutex<Outputs>, key: &OutputKey, pixels: (i32, i32), percent: u16) {
    let at = |px: i32| (f64::from(px) * 100.0 / f64::from(percent)).round() as i32;
    if let Some(g) = outputs.lock().unwrap().get_mut(key) {
        (g.w, g.h) = (at(pixels.0), at(pixels.1));
    }
}

struct StubOutput {
    key: OutputKey,
    own_scales: OwnScales,
    calls: Calls,
    outputs: Arc<Mutex<Outputs>>,
    scale: DeskScale,
    paused: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

impl Drop for StubOutput {
    fn drop(&mut self) {
        self.outputs.lock().unwrap().remove(&self.key);
        self.calls
            .lock()
            .unwrap()
            .push(format!("remove {}", self.key));
    }
}

impl Output for StubOutput {
    fn key(&self) -> &OutputKey {
        &self.key
    }
    fn desk_scale(&self) -> Option<u16> {
        if let Some(own) = self.own_scales.lock().unwrap().get(&self.key) {
            return Some(*own);
        }
        *self.scale.lock().unwrap()
    }
    fn scale_taken(&self, percent: u16) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("scale taken {percent}"));
    }
    fn health(&self) -> OutputHealth {
        if self.closed.load(Ordering::Relaxed) {
            return OutputHealth::Closed;
        }
        if self.paused.load(Ordering::Relaxed) {
            OutputHealth::Paused {
                error: ErrorCode::LOCKED,
                why: "the stub desktop is locked".into(),
            }
        } else {
            OutputHealth::Live
        }
    }
    /// A test picture, which x264 encodes where a test starts an encoder.
    fn source(&self) -> FrameSource {
        FrameSource {
            input: Input {
                source: SourceSpec::Elements(
                    "videotestsrc is-live=true ! video/x-raw,width=64,height=32,framerate=30/1"
                        .into(),
                ),
                label: self.key.to_string(),
                frame_rate: None,
                live: true,
            },
            origin: Origin::Monitor,
            memory: Memory::System,
            cursor: Cursor::InFrame,
        }
    }
    fn attach(&mut self, _encoder: &Encoder) -> Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("attach {}", self.key));
        Ok(())
    }
    fn detach(&mut self) {}
    fn make_primary(&self) {}
}

impl Desktop for Stub {
    fn caps(&self) -> &DesktopCaps {
        &self.caps
    }
    fn outputs(&self) -> Outputs {
        if let Some(steps) = &*self.looks_at.lock().unwrap() {
            let what = steps.now().map(|(_, what)| what).unwrap_or_default();
            self.looked_in.lock().unwrap().push(what);
        }
        // One question goes unanswered.
        if self.outputs_mute.swap(false, Ordering::Relaxed) {
            return Outputs::new();
        }
        self.outputs.lock().unwrap().clone()
    }
    fn physical(&self) -> Vec<PhysicalDisplay> {
        Vec::new()
    }
    fn make(&mut self, spec: &VirtualSpec) -> Result<Box<dyn Output>> {
        let key = OutputKey::new(format!("Prostir-{}", spec.number));
        self.calls.lock().unwrap().push(format!("make {key}"));
        if self.refuse.load(Ordering::Relaxed) {
            bail!("the stub desktop makes no {key} now");
        }
        if self
            .not_yet
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(anyhow!(NotYet(Duration::from_millis(50))).context("a moment"));
        }
        let (shut, ring) = &*self.gate;
        let _open = ring.wait_while(shut.lock().unwrap(), |shut| *shut);
        let geometry = Geometry {
            x: 0,
            y: 0,
            w: spec.w as i32,
            h: spec.h as i32,
            priority: None,
            enabled: true,
            is_virtual: true,
        };
        self.outputs.lock().unwrap().insert(key.clone(), geometry);
        *self.scale.lock().unwrap() = Some(spec.scale);
        Ok(Box::new(StubOutput {
            key,
            own_scales: Arc::clone(&self.own_scales),
            calls: self.calls.clone(),
            outputs: self.outputs.clone(),
            scale: self.scale.clone(),
            paused: self.paused.clone(),
            closed: self.closed.clone(),
        }))
    }
    fn show(&mut self, key: &OutputKey) -> Result<Box<dyn Output>> {
        bail!("no display {key}")
    }
    /// New scales in place: listed at them from now on, as KWin does.
    fn place(&mut self, plan: &DeskPlan, _current: &Outputs) -> Result<Vec<ScaleRefused>> {
        let mut refusals = self.refusals.lock().unwrap();
        if plan.scales.is_empty() {
            self.calls.lock().unwrap().push("place".into());
            anyhow::ensure!(!refusals.layouts, "the stub desktop takes no layout now");
            return Ok(Vec::new());
        }
        let scales: Vec<String> = plan
            .scales
            .iter()
            .map(|(key, percent)| format!("{key} {percent}"))
            .collect();
        self.calls
            .lock()
            .unwrap()
            .push(format!("place with {}", scales.join(", ")));
        if let Some(tell) = &mut refusals.on_scales {
            tell(&plan.scales);
        }
        if refusals.mute {
            self.outputs_mute.store(true, Ordering::Relaxed);
        }
        if refusals.briefly > 0 {
            refusals.briefly -= 1;
            bail!("the stub desktop is busy");
        }
        if self.refuse_scales.load(Ordering::Relaxed) {
            bail!("the stub desktop takes no scale now");
        }
        anyhow::ensure!(!refusals.layouts, "the stub desktop takes no layout now");
        // Every monitor of these tests is 640x360.
        let list = |key, percent| list_at(&self.outputs, key, (640, 360), percent);
        let asked = |key: &OutputKey| plan.scales.iter().any(|(k, _)| k == key);
        if let Some((key, left)) = refusals.silent.iter().find(|(key, _)| asked(key)) {
            if let Some(percent) = left {
                list(key, *percent);
            }
            bail!("the stub desktop does not take the layout");
        }
        let refused: Vec<ScaleRefused> = refusals
            .said
            .iter()
            .filter(|r| asked(&r.key))
            .cloned()
            .collect();
        for (key, percent) in &plan.scales {
            match refused.iter().find(|r| &r.key == key) {
                None => list(key, *percent),
                Some(ScaleRefused { now: Some(now), .. }) => list(key, *now),
                Some(_) => {}
            }
        }
        if let Some((_, percent)) = plan.scales.last() {
            *self.scale.lock().unwrap() = Some(*percent);
        }
        Ok(refused)
    }
    fn windows(&mut self) -> Option<&mut dyn Windows> {
        None
    }
    fn pointer(&mut self) -> Option<&mut dyn Pointer> {
        None
    }
}

/// Monitors `specs` (id, number, width), none streaming (no encoders here).
/// Whether GStreamer's x264 is here, which the tests with a real encoder need (said
/// when not: they are skipped).
fn has_x264() -> bool {
    gstreamer::init().unwrap();
    let here = gstreamer::ElementFactory::find("x264enc").is_some();
    if !here {
        eprintln!("skipped: no x264enc");
    }
    here
}

/// The screens of `specs` as [`wanted`] has them, each streaming.
fn streamed(specs: &[(u32, u32, u32)]) -> Wanted {
    let mut wanted = wanted(specs);
    for (_, s) in &mut wanted.screens {
        s.stream = true;
    }
    wanted
}

fn wanted(specs: &[(u32, u32, u32)]) -> Wanted {
    let screens = specs
        .iter()
        .map(|&(id, number, w)| {
            (
                ScreenId::saved(id),
                WantedScreen {
                    what: What::Monitor {
                        spec: MonitorSpec {
                            width: w,
                            height: 360,
                            scale: 1.0,
                        },
                        number,
                    },
                    stream: false,
                    attempt: 0,
                    name: format!("Prostir-{number}"),
                },
            )
        })
        .collect();
    Wanted {
        screens,
        encoding: EncoderConfig {
            codec: Codec::H264,
            bitrate_kbps: 8000,
            large_kbps: None,
            backend: Backend::X264,
            sharp: Some(false),
            rows_up: false,
        },
        streaming: true,
        layout: super::super::Layout {
            rows: vec![
                specs
                    .iter()
                    .map(|&(id, _, _)| desk::Entry::new(ScreenId::saved(id)))
                    .collect(),
            ],
            ..Default::default()
        },
        wake_physical: false,
        cursor_apart: false,
    }
}

/// Wanted states that came while the desktop was busy are replaced by the newest:
/// the worker makes what the newest says and never what a state between asked
/// for, and lays the desktop out once, at the end. The step it hangs in shows.
#[test]
fn the_newest_wanted_state_wins_and_the_desktop_is_placed_once() {
    let calls = Calls::default();
    let gate = Arc::new((Mutex::new(true), Condvar::new()));
    let stub = Stub {
        caps: DesktopCaps {
            name: "stub",
            virtual_monitors: Ok(AddModel::OneByOne),
            has_primary: false,
            origin_is_primary: false,
            scales: Scales::Any { min: 50, max: 400 },
            scales_in_place: false,
            refresh: vec![60],
            screenshot_one_output: true,
            injects: crate::platform::Injects::NONE,
            cleans_up_after_crash: true,
        },
        calls: calls.clone(),
        gate: gate.clone(),
        outputs: Arc::default(),
        scale: Arc::default(),
        refuse: Arc::default(),
        refuse_scales: Arc::default(),
        refusals: Arc::default(),
        outputs_mute: AtomicBool::default(),
        own_scales: OwnScales::default(),
        looks_at: LooksAt::default(),
        looked_in: Arc::default(),
        paused: Arc::default(),
        closed: Arc::default(),
        not_yet: Arc::default(),
    };
    let (events, received) = crate::events::channel();
    let inbox: Arc<Inbox<Wanted, Job>> = Arc::default();
    let steps = Arc::new(Steps::default());
    let shared = Shared {
        inbox: inbox.clone(),
        steps: steps.clone(),
        router: Arc::new(Router::new()),
        events,
        generation: 1,
    };
    let worker = Worker::with(shared, Box::new(stub), GpuDevices::default());
    let thread = std::thread::spawn(move || worker.run());

    inbox.want(wanted(&[(1, 1, 640)]));
    // The worker hangs in making the first monitor: the step shows.
    let until = Instant::now() + Duration::from_secs(5);
    while !steps
        .now()
        .is_some_and(|(_, what)| what.contains("making the output"))
    {
        assert!(Instant::now() < until, "the step never showed");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Two more states while it is busy: only the last counts.
    inbox.want(wanted(&[(1, 1, 640), (2, 2, 800)]));
    let upto = inbox.want(wanted(&[(1, 1, 640), (3, 2, 320)]));
    *gate.0.lock().unwrap() = false;
    gate.1.notify_all();

    let mut made = Vec::new();
    loop {
        match received.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Desk(1, Done::Made { id, .. }) => made.push(id.number()),
            Event::Desk(1, Done::Settled(n)) if n >= upto => break,
            _ => {}
        }
    }
    assert_eq!(made, [1, 3], "never the state in between");
    assert_eq!(
        *calls.lock().unwrap(),
        ["make Prostir-1", "make Prostir-2", "place"],
        "screen 3 took the number 2; one layout"
    );
    assert!(steps.now().is_none(), "no step under way");

    inbox.quit();
    thread.join().unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 5, "{calls:?}");
    assert!(calls[3..].iter().all(|c| c.starts_with("remove")));
}

/// A screen that kept its encoder because the wanted one did not start tries the
/// wanted one again only after a while; another wanted one, at once.
#[test]
fn a_kept_encoder_is_tried_again_later() {
    let now = Instant::now();
    let x264 = (Backend::X264, Codec::H264);
    let va = (Backend::Va, Codec::H265);
    assert!(!restart_due(Some(x264), None, x264, now), "as wanted");
    assert!(restart_due(Some(x264), None, va, now), "another wanted");
    let kept = Some((va, now + KEPT_FOR));
    assert!(!restart_due(Some(x264), kept, va, now), "not again at once");
    assert!(restart_due(Some(x264), kept, va, now + KEPT_FOR), "later");
    let other = (Backend::Va, Codec::H264);
    assert!(
        restart_due(Some(x264), kept, other, now),
        "another wanted at once"
    );
    assert_eq!(
        kept_note(Codec::H264, Codec::H265),
        t("pc-worker-run-tests-kept-h-264-hevc-did-not")
    );
}

/// On a desktop whose primary output is always at (0, 0), the plan moves with it.
#[test]
fn a_plan_moves_with_a_primary_at_the_origin() {
    let key = OutputKey::new;
    let positions = [
        (key("a"), -1920, 0),
        (key("b"), 0, 0),
        (key("c"), 640, 1080),
    ];
    assert_eq!(origin_at(&positions, Some(&key("c"))), (640, 1080));
    assert_eq!(origin_at(&positions, Some(&key("x"))), (0, 0));
    assert_eq!(origin_at(&positions, None), (0, 0));
}

/// A monitor made anew (its size did not come back) that cannot be made again leaves
/// no stream behind: the headsets that had it hear that it ended.
#[test]
fn a_monitor_that_cannot_be_made_again_ends_its_stream() {
    let refuse = Arc::new(AtomicBool::new(false));
    let stub = Stub {
        caps: DesktopCaps {
            name: "stub",
            virtual_monitors: Ok(AddModel::OneByOne),
            has_primary: false,
            origin_is_primary: false,
            scales: Scales::Any { min: 50, max: 400 },
            scales_in_place: false,
            refresh: vec![60],
            screenshot_one_output: true,
            injects: crate::platform::Injects::NONE,
            cleans_up_after_crash: true,
        },
        calls: Calls::default(),
        gate: Arc::new((Mutex::new(false), Condvar::new())),
        outputs: Arc::default(),
        scale: DeskScale::default(),
        refuse: refuse.clone(),
        refuse_scales: Arc::default(),
        refusals: Arc::default(),
        outputs_mute: AtomicBool::default(),
        own_scales: OwnScales::default(),
        looks_at: LooksAt::default(),
        looked_in: Arc::default(),
        paused: Arc::default(),
        closed: Arc::default(),
        not_yet: Arc::default(),
    };
    let (events, _received) = crate::events::channel();
    let router = Arc::new(Router::new());
    let shared = Shared {
        inbox: Arc::default(),
        steps: Arc::default(),
        router: router.clone(),
        events,
        generation: 1,
    };
    let mut worker = Worker::with(shared, Box::new(stub), GpuDevices::default());
    worker.take(wanted(&[(1, 1, 640)]));
    let id = ScreenId::saved(1);
    worker.make(id);
    assert!(worker.slots[&id].output.is_some());
    // Its stream, as a headset has it.
    let outbox = Arc::new(crate::outbox::Outbox::default());
    let headset = state::HeadsetCaps {
        decoders: vec![state::Decoder {
            codec: 0,
            max_w: 7680,
            max_h: 4320,
        }],
        ..state::HeadsetCaps::default()
    };
    let route = crate::router::Route {
        tx: outbox.clone(),
        headset,
        worn: true,
        published: [id].into(),
    };
    router.set_routes(Arc::new(crate::router::Routes::new([(1, route)].into())));
    router.add_stream(id, Codec::H264, "Prostir-1".into());
    router.on_event(
        id,
        EncoderEvent::Size {
            width: 64,
            height: 32,
            kbps: 30_000,
            sharpens: false,
        },
    );
    router.on_event(
        id,
        EncoderEvent::Frame {
            pts_us: 0,
            keyframe: true,
            data: vec![0].into(),
            timing: None,
        },
    );
    assert!(
        outbox
            .sent()
            .iter()
            .any(|m| matches!(m, HostMsg::StreamStart { .. }))
    );

    refuse.store(true, Ordering::Relaxed);
    worker.recreate(id);
    assert!(worker.slots[&id].output.is_none(), "not made again");
    assert!(
        outbox
            .sent()
            .iter()
            .any(|m| matches!(m, HostMsg::StreamEnd { .. })),
        "the stream it had stays"
    );
}

/// A refused scale as the control loop hears of it: the screen, the scale asked for, the
/// one it has (where known), and why.
type Heard = (ScreenId, u16, Option<u16>, Option<String>);

/// A worker of a stub desktop that never waits, on a thread of its own.
struct Harness {
    calls: Calls,
    scale: DeskScale,
    refuse_scales: Arc<AtomicBool>,
    refusals: Arc<Mutex<Refusals>>,
    looks_at: LooksAt,
    own_scales: OwnScales,
    /// What it has listed, as [`Stub::outputs`].
    listed: Arc<Mutex<Outputs>>,
    /// Scales it said were given on the desktop, in order.
    rescaled: Mutex<Vec<(ScreenId, u16)>>,
    looked_in: Arc<Mutex<Vec<String>>>,
    steps: Arc<Steps>,
    paused: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    not_yet: Arc<AtomicU32>,
    router: Arc<Router>,
    /// What the worker told of pauses, in order: the screen, and whether it paused.
    pauses: Mutex<Vec<(ScreenId, bool)>>,
    /// The screens whose encoder it said started, in order.
    started: Mutex<Vec<ScreenId>>,
    /// The screens it said failed, in order.
    failed: Mutex<Vec<ScreenId>>,
    /// Where it said the outputs went, each time it laid the desktop out.
    placed: Mutex<Vec<BTreeMap<OutputKey, state::DeskRect>>>,
    /// The scales it said were refused, in order.
    refused: Mutex<Vec<Heard>>,
    inbox: Arc<Inbox<Wanted, Job>>,
    received: std::sync::mpsc::Receiver<Event>,
    thread: std::thread::JoinHandle<()>,
}

impl Harness {
    fn start() -> Self {
        Self::of(false)
    }

    /// On a desktop that changes scales in place (`in_place`), or not.
    fn of(in_place: bool) -> Self {
        let calls = Calls::default();
        let scale = DeskScale::default();
        let refuse_scales = Arc::new(AtomicBool::new(false));
        let refusals: Arc<Mutex<Refusals>> = Arc::default();
        let looks_at = LooksAt::default();
        let own_scales = OwnScales::default();
        let listed: Arc<Mutex<Outputs>> = Arc::default();
        let looked_in: Arc<Mutex<Vec<String>>> = Arc::default();
        let steps = Arc::new(Steps::default());
        let paused = Arc::new(AtomicBool::new(false));
        let not_yet = Arc::new(AtomicU32::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let stub = Stub {
            caps: DesktopCaps {
                name: "stub",
                virtual_monitors: Ok(AddModel::OneByOne),
                has_primary: false,
                origin_is_primary: false,
                scales: Scales::Any { min: 50, max: 400 },
                scales_in_place: in_place,
                refresh: vec![60],
                screenshot_one_output: true,
                injects: crate::platform::Injects::NONE,
                cleans_up_after_crash: true,
            },
            calls: calls.clone(),
            gate: Arc::new((Mutex::new(false), Condvar::new())),
            outputs: Arc::clone(&listed),
            scale: scale.clone(),
            refuse: Arc::default(),
            refuse_scales: refuse_scales.clone(),
            refusals: Arc::clone(&refusals),
            outputs_mute: AtomicBool::default(),
            own_scales: Arc::clone(&own_scales),
            looks_at: Arc::clone(&looks_at),
            looked_in: Arc::clone(&looked_in),
            paused: paused.clone(),
            closed: closed.clone(),
            not_yet: not_yet.clone(),
        };
        let (events, received) = crate::events::channel();
        let inbox: Arc<Inbox<Wanted, Job>> = Arc::default();
        let router = Arc::new(Router::new());
        let shared = Shared {
            inbox: inbox.clone(),
            steps: Arc::clone(&steps),
            router: router.clone(),
            events,
            generation: 1,
        };
        let worker = Worker::with(shared, Box::new(stub), GpuDevices::default());
        let thread = std::thread::spawn(move || worker.run());
        Self {
            calls,
            scale,
            refuse_scales,
            refusals,
            looks_at,
            own_scales,
            listed,
            rescaled: Mutex::default(),
            looked_in,
            steps,
            paused,
            closed,
            not_yet,
            router,
            pauses: Mutex::default(),
            started: Mutex::default(),
            failed: Mutex::default(),
            placed: Mutex::default(),
            refused: Mutex::default(),
            inbox,
            received,
            thread,
        }
    }

    /// Hands `wanted` over and waits until the worker did all of it: the jobs it
    /// answered meanwhile.
    fn settle(&self, wanted: Wanted) -> Vec<(JobId, bool)> {
        let upto = self.inbox.want(wanted);
        self.until(upto)
    }

    /// One look after the outputs (as the control loop asks each second), waited for.
    fn tick(&self) {
        let upto = self.inbox.ask(Job::Tick);
        self.until(upto);
    }

    /// Waits until the worker took everything up to `upto`: the jobs it answered.
    fn until(&self, upto: u64) -> Vec<(JobId, bool)> {
        let mut jobs = Vec::new();
        loop {
            match self.received.recv_timeout(Duration::from_secs(5)).unwrap() {
                Event::Desk(_, Done::Job { job, result }) => jobs.push((job, result.is_ok())),
                Event::Desk(_, Done::Paused { id, pause }) => {
                    self.pauses.lock().unwrap().push((id, pause.is_some()));
                }
                Event::Desk(_, Done::Started { id, .. }) => self.started.lock().unwrap().push(id),
                Event::Desk(_, Done::Failed { id, .. }) => self.failed.lock().unwrap().push(id),
                Event::Desk(_, Done::Placed { on_desk, .. }) => {
                    self.placed.lock().unwrap().push(on_desk);
                }
                Event::Desk(
                    _,
                    Done::ScaleRefused {
                        id,
                        asked,
                        percent,
                        known,
                        why,
                    },
                ) => {
                    let heard = (id, asked, known.then_some(percent), why);
                    self.refused.lock().unwrap().push(heard);
                }
                Event::Desk(_, Done::Rescaled { id, percent }) => {
                    self.rescaled.lock().unwrap().push((id, percent));
                }
                Event::Desk(_, Done::Settled(n)) if n >= upto => return jobs,
                _ => {}
            }
        }
    }

    /// Encoder number `encoder` of screen `id` says it broke (`by_source`: its source
    /// lost its stream), as `encoder_sink` hands it over, waited for.
    fn broke(&self, id: ScreenId, encoder: u64, by_source: bool) {
        let why = "a test broke it".to_owned();
        self.news(id, encoder, EncoderNews::Broke(Broke { why, by_source }));
    }

    /// Encoder number `encoder` of screen `id` says `news`, waited for.
    fn news(&self, id: ScreenId, encoder: u64, news: EncoderNews) {
        let upto = self.inbox.ask(Job::Encoder { id, encoder, news });
        self.until(upto);
    }

    fn end(self) -> Vec<String> {
        self.inbox.quit();
        self.thread.join().unwrap();
        self.calls.lock().unwrap().clone()
    }
}

/// The desktop is laid out on the PC alone: the headset's plan, nudged by a hand's
/// tremor in the same rows, leaves the layout as it was (the PC once took any plan of
/// the headset as it came, trusting it to keep its own); one moved on purpose moves
/// it.
#[test]
fn a_nudge_in_the_headset_moves_nothing_on_the_desktop() {
    let harness = Harness::start();
    // Two 640x360 monitors side by side, the right one `step` lower as seen, sent as
    // the headset plans them (their centres in the pixels of the streams).
    let seen = |step: i32| {
        let mut w = wanted(&[(1, 1, 640), (2, 2, 640)]);
        let at = |id, center, middle| desk::Entry {
            id: ScreenId::saved(id),
            center: Some(center),
            middle: Some(middle),
        };
        w.layout.rows = vec![vec![at(1, 320, 180), at(2, 960, 180 + step)]];
        w
    };
    let right = || {
        let placed = harness.placed.lock().unwrap();
        let last = placed.last().expect("laid out");
        let rect = last[&OutputKey::new("Prostir-2")];
        (rect.x, rect.y)
    };
    // A step of 100 px is more than a hand leaves (36 px here): kept.
    harness.settle(seen(100));
    assert_eq!(right(), (640, 100));
    // 10 px more: a hand's tremor.
    harness.settle(seen(110));
    assert_eq!(right(), (640, 100), "a nudge moved the desktop");
    // Lined up on purpose.
    harness.settle(seen(0));
    assert_eq!(right(), (640, 0));
    harness.end();
}

/// A scale given in the desktop's settings before the worker first looked is still
/// taken: the output was listed at its own scale as it was made.
#[test]
fn a_scale_given_before_the_first_look_is_taken() {
    let harness = Harness::start();
    harness.settle(wanted(&[(1, 1, 640)]));
    *harness.scale.lock().unwrap() = Some(150);
    // Taken when seen on two looks in a row.
    harness.tick();
    harness.tick();
    let calls = harness.end();
    assert!(calls.iter().any(|c| c == "scale taken 150"), "{calls:?}");
}

/// A number given again (a monitor removed, another added at once) is made only
/// after the output that had it is gone: the difference removes first.
#[test]
fn a_number_is_made_again_only_after_its_output_is_gone() {
    let harness = Harness::start();
    harness.settle(wanted(&[(1, 1, 640), (2, 2, 800)]));
    harness.settle(wanted(&[(1, 1, 640), (3, 2, 320)]));
    let calls = harness.end();
    let remove = calls.iter().position(|c| c == "remove Prostir-2").unwrap();
    let again = calls.iter().rposition(|c| c == "make Prostir-2").unwrap();
    assert!(remove < again, "{calls:?}");
}

/// An output removed while paused ends its pause: the control loop is told, so the
/// monitor made again in its place is not listed paused for ever.
#[test]
fn a_paused_output_removed_is_told_not_paused() {
    let harness = Harness::start();
    harness.settle(wanted(&[(1, 1, 640), (2, 2, 800)]));
    harness.paused.store(true, Ordering::Relaxed);
    harness.tick();
    let both = [(ScreenId::saved(1), true), (ScreenId::saved(2), true)];
    let mut told = harness.pauses.lock().unwrap().clone();
    told.sort_unstable();
    assert_eq!(told, both);
    harness.pauses.lock().unwrap().clear();
    harness.settle(wanted(&[(1, 1, 640)]));
    assert_eq!(
        *harness.pauses.lock().unwrap(),
        [(ScreenId::saved(2), false)],
        "the removed one is not paused any more"
    );
    harness.end();
}

/// A stream that breaks while its output is paused (its source gone with the lock
/// screen, as on GNOME), by its source or not: nothing is made anew, the output
/// comes back by itself.
#[test]
fn a_stream_broken_while_paused_waits_for_its_output() {
    if !has_x264() {
        return;
    }
    let harness = Harness::start();
    harness.settle(streamed(&[(1, 1, 640)]));
    harness.paused.store(true, Ordering::Relaxed);
    harness.broke(ScreenId::saved(1), 1, true);
    harness.tick();
    harness.broke(ScreenId::saved(1), 1, false);
    harness.tick();
    harness.paused.store(false, Ordering::Relaxed);
    harness.tick();
    harness.tick();
    let calls = harness.calls.lock().unwrap().clone();
    harness.end();
    let made = calls.iter().filter(|c| *c == "make Prostir-1").count();
    assert_eq!(made, 1, "{calls:?}");
    assert!(!calls.iter().any(|c| c == "remove Prostir-1"), "{calls:?}");
}

/// An encoder that says it lost its source reaches the worker at once, from the
/// encoder's own thread through `encoder_sink`: the screen is put right (here: it
/// fails, to be made again) with no look after the outputs (`Job::Tick`) asked for.
#[test]
fn an_encoder_failure_is_seen_without_the_workers_tick() {
    if !has_x264() {
        return;
    }
    let harness = Harness::start();
    harness.settle(streamed(&[(1, 1, 640)]));
    let id = ScreenId::saved(1);
    assert_eq!(*harness.started.lock().unwrap(), [id]);
    // The first encoder this worker started.
    let sink = encoder_sink(
        id,
        1,
        "Prostir-1".into(),
        Arc::clone(&harness.router),
        harness.router.sender(id).expect("its stream"),
        Arc::clone(&harness.inbox),
        Arc::default(),
    );
    assert!(!sink(EncoderEvent::SourceLost("the node is gone".into())));
    let deadline = Instant::now() + Duration::from_secs(5);
    let failed = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match harness.received.recv_timeout(left) {
            Ok(Event::Desk(_, Done::Failed { id: failed, .. })) => break Some(failed),
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    harness.end();
    assert_eq!(failed, Some(id), "the worker heard of it by itself");
}

/// One failure said twice by the encoder it befell (its source lost, then the
/// stream broken) is acted on once: the screen fails once, and is not started over
/// for the second report.
#[test]
fn one_failure_said_twice_is_acted_on_once() {
    if !has_x264() {
        return;
    }
    let harness = Harness::start();
    harness.settle(streamed(&[(1, 1, 640)]));
    let id = ScreenId::saved(1);
    harness.broke(id, 1, true);
    harness.broke(id, 1, false);
    harness.tick();
    assert_eq!(*harness.failed.lock().unwrap(), [id], "failed once");
    assert_eq!(*harness.started.lock().unwrap(), [id], "not started over");
    let calls = harness.end();
    let made = calls.iter().filter(|c| *c == "make Prostir-1").count();
    assert_eq!(made, 1, "{calls:?}");
}

/// What an encoder that is not the screen's any more said (stopped, left behind, or
/// one whose start failed after it began) changes nothing, though it reaches the
/// worker: neither a failure nor a start over.
#[test]
fn news_of_an_encoder_no_longer_the_screens_changes_nothing() {
    if !has_x264() {
        return;
    }
    let harness = Harness::start();
    harness.settle(streamed(&[(1, 1, 640)]));
    let id = ScreenId::saved(1);
    // The screen's encoder is the first; the second never ran.
    harness.broke(id, 2, true);
    harness.broke(id, 2, false);
    harness.news(
        id,
        2,
        EncoderNews::Unopened(NotOpened {
            why: "an old one".into(),
            short: false,
            resumed: false,
        }),
    );
    harness.tick();
    assert_eq!(*harness.started.lock().unwrap(), [id], "not started over");
    assert!(harness.failed.lock().unwrap().is_empty(), "not failed");
    let calls = harness.end();
    let times = |what: &str| calls.iter().filter(|c| *c == what).count();
    assert_eq!(times("make Prostir-1"), 1, "{calls:?}");
    assert_eq!(times("attach Prostir-1"), 1, "{calls:?}");
}

/// An encoder that says it did not open reaches the worker at once too: the stream
/// starts over with the next encoder for it (or fails, with none left), with no look
/// after the outputs asked for.
#[test]
fn an_encoder_that_did_not_open_is_seen_without_the_workers_tick() {
    gstreamer::init().unwrap();
    if gstreamer::ElementFactory::find("x264enc").is_none() {
        eprintln!("skipped: no x264enc");
        return;
    }
    let harness = Harness::start();
    // A screen of its own: the catalog, shared by the tests, keeps the failure for it.
    let id = ScreenId::saved(41);
    let mut streamed = wanted(&[(41, 41, 640)]);
    for (_, s) in &mut streamed.screens {
        s.stream = true;
    }
    harness.settle(streamed);
    assert_eq!(*harness.started.lock().unwrap(), [id]);
    let sink = encoder_sink(
        id,
        1,
        "Prostir-41".into(),
        Arc::clone(&harness.router),
        harness.router.sender(id).expect("its stream"),
        Arc::clone(&harness.inbox),
        Arc::default(),
    );
    assert!(!sink(EncoderEvent::Unopened(NotOpened {
        why: "no room for one more".into(),
        short: false,
        resumed: false,
    })));
    let deadline = Instant::now() + Duration::from_secs(10);
    let again = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match harness.received.recv_timeout(left) {
            Ok(Event::Desk(_, Done::Started { id: i, .. } | Done::Failed { id: i, .. }))
                if i == id =>
            {
                break true;
            }
            Ok(_) => {}
            Err(_) => break false,
        }
    };
    let calls = harness.end();
    assert!(again, "the worker heard of it by itself: {calls:?}");
}

/// A retired encoder (stopped, or left behind) says nothing more: its failure does
/// not reach the worker.
#[test]
fn a_retired_encoder_says_nothing() {
    let inbox: Arc<Inbox<Wanted, Job>> = Arc::default();
    let router = Arc::new(Router::new());
    let stream = router.add_stream(ScreenId::saved(1), Codec::H264, "Prostir-1".into());
    let sink = encoder_sink(
        ScreenId::saved(1),
        1,
        "Prostir-1".into(),
        router,
        stream,
        Arc::clone(&inbox),
        Arc::new(AtomicBool::new(true)),
    );
    assert!(!sink(EncoderEvent::Failed("late".into())));
    assert!(inbox.peek_newer().1.is_empty());
}

/// A monitor the desktop cannot make just now (GNOME telling a closing apart) is no
/// failure: the worker goes on (its answer comes at once) and makes it as soon as the
/// desktop can, by itself, with no tick nor new state.
#[test]
fn a_monitor_not_made_yet_is_made_a_moment_later() {
    let harness = Harness::start();
    harness.not_yet.store(2, Ordering::Relaxed);
    let asked = Instant::now();
    let upto = harness.inbox.want(wanted(&[(1, 1, 640)]));
    let (mut settled, mut made, mut failed) = (None, None, false);
    while made.is_none() {
        match harness
            .received
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
        {
            Event::Desk(_, Done::Settled(n)) if n >= upto && settled.is_none() => {
                settled = Some(asked.elapsed());
            }
            Event::Desk(_, Done::Made { id, .. }) => made = Some((id, asked.elapsed())),
            Event::Desk(_, Done::Failed { .. }) => failed = true,
            _ => {}
        }
    }
    let calls = harness.end();
    assert!(!failed, "{calls:?}");
    let (id, at) = made.unwrap();
    assert!(
        settled.is_some_and(|t| t < at),
        "answered before: {settled:?}, {at:?}"
    );
    assert_eq!(id, ScreenId::saved(1));
    assert!(at >= Duration::from_millis(100), "{at:?}");
    let tries = calls.iter().filter(|c| *c == "make Prostir-1").count();
    assert_eq!(tries, 3, "{calls:?}");
}

/// A paused output the desktop then closes is let go: the control loop hears that its
/// pause is over (else the monitor made again would be listed paused until it pauses
/// and comes back once more).
#[test]
fn a_paused_output_closed_is_told_not_paused() {
    let harness = Harness::start();
    harness.settle(wanted(&[(1, 1, 640)]));
    let id = ScreenId::saved(1);
    harness.paused.store(true, Ordering::Relaxed);
    harness.tick();
    harness.paused.store(false, Ordering::Relaxed);
    harness.closed.store(true, Ordering::Relaxed);
    harness.tick();
    assert_eq!(*harness.pauses.lock().unwrap(), [(id, true), (id, false)]);
    harness.end();
}

/// A stream that breaks while its output is paused (GNOME's lock screen took its
/// source) starts over once the output is back: a new encoder on the same output, not
/// made anew; while paused, nothing.
#[test]
fn a_stream_broken_while_paused_starts_over_once_back() {
    gstreamer::init().unwrap();
    if gstreamer::ElementFactory::find("x264enc").is_none() {
        eprintln!("skipped: no x264enc");
        return;
    }
    let harness = Harness::start();
    let mut streamed = wanted(&[(1, 1, 640)]);
    for (_, s) in &mut streamed.screens {
        s.stream = true;
    }
    harness.settle(streamed);
    let id = ScreenId::saved(1);
    assert_eq!(*harness.started.lock().unwrap(), [id]);
    harness.paused.store(true, Ordering::Relaxed);
    harness.broke(id, 1, true);
    harness.tick();
    harness.tick();
    assert_eq!(*harness.started.lock().unwrap(), [id], "not while paused");
    harness.paused.store(false, Ordering::Relaxed);
    harness.tick();
    harness.tick();
    assert_eq!(
        *harness.started.lock().unwrap(),
        [id, id],
        "started over once"
    );
    assert_eq!(*harness.pauses.lock().unwrap(), [(id, true), (id, false)]);
    let calls = harness.end();
    let times = |what: &str| calls.iter().filter(|c| *c == what).count();
    assert_eq!(times("make Prostir-1"), 1, "{calls:?}");
    assert_eq!(times("attach Prostir-1"), 2, "{calls:?}");
    assert_eq!(
        times("remove Prostir-1"),
        1,
        "only as the worker ends: {calls:?}"
    );
}

/// A stream that breaks while its output is paused, the output back already when the
/// pauses are looked at (in the same look: GNOME streams a display again as it is
/// asked), still starts over, though its pause was never told.
#[test]
fn a_stream_broken_while_paused_starts_over_when_back_within_the_look() {
    gstreamer::init().unwrap();
    if gstreamer::ElementFactory::find("x264enc").is_none() {
        eprintln!("skipped: no x264enc");
        return;
    }
    let paused = Arc::new(AtomicBool::new(false));
    let stub = Stub {
        caps: DesktopCaps {
            name: "stub",
            virtual_monitors: Ok(AddModel::OneByOne),
            has_primary: false,
            origin_is_primary: false,
            scales: Scales::Any { min: 50, max: 400 },
            scales_in_place: false,
            refresh: vec![60],
            screenshot_one_output: true,
            injects: crate::platform::Injects::NONE,
            cleans_up_after_crash: true,
        },
        calls: Calls::default(),
        gate: Arc::new((Mutex::new(false), Condvar::new())),
        outputs: Arc::default(),
        scale: DeskScale::default(),
        refuse: Arc::default(),
        refuse_scales: Arc::default(),
        refusals: Arc::default(),
        outputs_mute: AtomicBool::default(),
        own_scales: OwnScales::default(),
        looks_at: LooksAt::default(),
        looked_in: Arc::default(),
        paused: paused.clone(),
        closed: Arc::default(),
        not_yet: Arc::default(),
    };
    let (events, received) = crate::events::channel();
    let shared = Shared {
        inbox: Arc::default(),
        steps: Arc::default(),
        router: Arc::new(Router::new()),
        events,
        generation: 1,
    };
    let mut worker = Worker::with(shared, Box::new(stub), GpuDevices::default());
    let mut streamed = wanted(&[(1, 1, 640)]);
    for (_, s) in &mut streamed.screens {
        s.stream = true;
    }
    worker.take(streamed);
    let id = ScreenId::saved(1);
    worker.make(id);
    worker.start(id, None);
    let started = || {
        received
            .try_iter()
            .filter(|e| matches!(e, Event::Desk(_, Done::Started { .. })))
            .count()
    };
    assert_eq!(started(), 1);
    paused.store(true, Ordering::Relaxed);
    let why = "a test broke it".to_owned();
    worker.check_closed(vec![(
        id,
        Broke {
            why,
            by_source: true,
        },
    )]);
    paused.store(false, Ordering::Relaxed);
    worker.check_paused();
    assert_eq!(started(), 1, "started over");
    assert!(worker.slots[&id].output.is_some(), "not made anew");
}

/// A window panel asked for is tried once, however long the state asks for it, and
/// its answer comes once (here: the stub desktop has no windows).
#[test]
fn a_panel_is_tried_once() {
    let harness = Harness::start();
    let mut with_panel = wanted(&[(1, 1, 640)]);
    with_panel.screens.push((
        ScreenId::saved(9),
        WantedScreen {
            what: What::Panel {
                number: 2,
                detach: Some(JobId(7)),
            },
            stream: true,
            attempt: 0,
            name: "Prostir-2".into(),
        },
    ));
    assert_eq!(harness.settle(with_panel.clone()), [(JobId(7), false)]);
    with_panel.streaming = false;
    assert_eq!(harness.settle(with_panel), [], "not tried again");
    harness.end();
}

/// The scale of monitor `id` in `w`, in percent.
fn percent_of(w: &Wanted, id: u32) -> Option<u16> {
    w.screens.iter().find_map(|(i, s)| match &s.what {
        What::Monitor { spec, .. } if *i == ScreenId::saved(id) => Some(spec.percent()),
        _ => None,
    })
}

fn with_scale(mut w: Wanted, id: u32, scale: f64) -> Wanted {
    for (i, s) in &mut w.screens {
        if let What::Monitor { spec, .. } = &mut s.what
            && *i == ScreenId::saved(id)
        {
            spec.scale = scale;
        }
    }
    w
}

/// A scale taken on the desktop stands in what the control loop sent before it heard
/// of it, until it sends the new one, another chosen in Prostir, or no such monitor.
#[test]
fn a_scale_taken_on_the_desktop_stands_until_the_control_loop_has_it() {
    let taken = || BTreeMap::from([(ScreenId::saved(1), (100, 150))]);
    let mut rescaled = taken();
    let mut w = wanted(&[(1, 1, 640), (2, 2, 640)]);
    follow_rescaled(&mut rescaled, &mut w);
    assert_eq!(
        (percent_of(&w, 1), percent_of(&w, 2)),
        (Some(150), Some(100))
    );
    assert_eq!(rescaled.len(), 1, "still followed");
    let mut w = wanted(&[(1, 1, 640)]);
    follow_rescaled(&mut rescaled, &mut w);
    assert_eq!(percent_of(&w, 1), Some(150), "another sent before it heard");
    assert_eq!(rescaled.len(), 1);

    let mut w = with_scale(wanted(&[(1, 1, 640)]), 1, 1.5);
    follow_rescaled(&mut rescaled, &mut w);
    assert!(rescaled.is_empty(), "the control loop has it");

    let mut rescaled = taken();
    let mut w = with_scale(wanted(&[(1, 1, 640)]), 1, 1.25);
    follow_rescaled(&mut rescaled, &mut w);
    assert_eq!(percent_of(&w, 1), Some(125), "chosen in Prostir since");
    assert!(rescaled.is_empty());

    let mut rescaled = taken();
    let mut w = wanted(&[(2, 2, 640)]);
    follow_rescaled(&mut rescaled, &mut w);
    assert!(rescaled.is_empty(), "no such monitor any more");
}

/// On a desktop that changes scales in place, another scale is given with the layout,
/// in one call: the output is not made anew (its windows stay), and a scale given on
/// the desktop afterwards is not mistaken for the old one.
#[test]
fn a_scale_changes_in_place() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.25));
    // The desktop lists it at its new scale: nothing is taken back on the next looks.
    harness.tick();
    harness.tick();
    let calls = harness.end();
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("make")).count(),
        1,
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == "place with Prostir-1 125"),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("scale taken")),
        "{calls:?}"
    );
    let removed = calls.iter().filter(|c| c.starts_with("remove")).count();
    assert_eq!(removed, 1, "only as the worker ends: {calls:?}");
}

/// Where the desktop does not change scales in place, the output is made anew at
/// the new one, as before.
#[test]
fn a_scale_is_made_anew_where_not_in_place() {
    let harness = Harness::start();
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.5));
    let calls = harness.end();
    let made = calls.iter().filter(|c| *c == "make Prostir-1").count();
    assert_eq!(made, 2, "{calls:?}");
    assert!(!calls.iter().any(|c| c.starts_with("place with")));
}

/// A scale the desktop refuses in place: the monitor stays as it is (not made anew),
/// the control loop hears the scale it keeps, the layout goes on without it, and the
/// scale, asked for once more before it counts as refused, is not asked again while it
/// is the one wanted.
#[test]
fn a_scale_refused_in_place_is_kept_and_not_asked_again() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.refuse_scales.store(true, Ordering::Relaxed);
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.5));
    harness.tick();
    // Said once; the control loop takes the scale back.
    let refused = harness.refused.lock().unwrap().clone();
    assert_eq!(refused, [(ScreenId::saved(1), 150, Some(100), None)]);
    harness.settle(wanted(&[(1, 1, 640)]));
    let calls = harness.end();
    let asked = calls.iter().filter(|c| c.starts_with("place with")).count();
    assert_eq!(asked, 2, "{calls:?}");
    let made = calls.iter().filter(|c| c.starts_with("make")).count();
    assert_eq!(made, 1, "{calls:?}");
}

/// How many layouts with new scales `calls` has.
fn with_scales(calls: &[String]) -> usize {
    calls.iter().filter(|c| c.starts_with("place with")).count()
}

/// A desktop that says why it refused a scale and which one the monitor has: the
/// control loop hears both, once, however often the worker looks again, and once it
/// wants the scale there is, nothing is asked.
#[test]
fn a_refused_scale_is_told_with_its_reason_and_the_one_there_is() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.refusals.lock().unwrap().said = vec![ScaleRefused {
        key: OutputKey::new("Prostir-1"),
        why: Some("Too large for it.".into()),
        now: Some(150),
    }];
    let at = |scale| with_scale(wanted(&[(1, 1, 640)]), 1, scale);
    harness.settle(at(2.0));
    harness.tick();
    let mut moved = at(2.0);
    moved.layout.main = Some(ScreenId::saved(1));
    harness.settle(moved);
    let heard = (
        ScreenId::saved(1),
        200,
        Some(150),
        Some("Too large for it.".into()),
    );
    assert_eq!(*harness.refused.lock().unwrap(), [heard]);
    let last = harness.placed.lock().unwrap().last().cloned().unwrap();
    let rect = last[&OutputKey::new("Prostir-1")];
    assert_eq!((rect.w, rect.h), (427, 240), "laid out at the scale it has");
    harness.settle(at(1.5));
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 1, "{calls:?}");
}

/// Two monitors given a scale at once, one refused with a word of which: the other has
/// its new scale, is asked nothing more, and the layout is for the sizes there are.
#[test]
fn a_refused_scale_counts_for_its_own_monitor() {
    let harness = Harness::of(true);
    let two = || wanted(&[(1, 1, 640), (2, 2, 640)]);
    harness.settle(two());
    harness.refusals.lock().unwrap().said = vec![ScaleRefused {
        key: OutputKey::new("Prostir-1"),
        why: None,
        now: None,
    }];
    harness.settle(with_scale(with_scale(two(), 1, 1.25), 2, 1.25));
    assert_eq!(
        *harness.refused.lock().unwrap(),
        [(ScreenId::saved(1), 125, Some(100), None)]
    );
    let last = harness.placed.lock().unwrap().last().cloned().unwrap();
    let rect = last[&OutputKey::new("Prostir-2")];
    assert_eq!((rect.x, rect.w), (640, 512), "beside the other as it is");
    // What the control loop wants then is what there is.
    harness.settle(with_scale(two(), 2, 1.25));
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 1, "{calls:?}");
}

/// The same on a desktop that fails the whole layout and does not say why: each scale
/// is tried alone, and only the one that fails counts as refused.
#[test]
fn a_scale_that_fails_the_layout_counts_for_its_own_monitor() {
    let harness = Harness::of(true);
    let two = || wanted(&[(1, 1, 640), (2, 2, 640)]);
    harness.settle(two());
    // It leaves the monitor at a third scale, which only its size in the list tells.
    harness.refusals.lock().unwrap().silent = vec![(OutputKey::new("Prostir-1"), Some(150))];
    harness.settle(with_scale(with_scale(two(), 1, 1.25), 2, 1.25));
    harness.tick();
    assert_eq!(
        *harness.refused.lock().unwrap(),
        [(ScreenId::saved(1), 125, Some(150), None)]
    );
    harness.settle(with_scale(with_scale(two(), 1, 1.5), 2, 1.25));
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 3, "both, then each alone: {calls:?}");
    let alone = calls.iter().filter(|c| *c == "place with Prostir-2 125");
    assert_eq!(alone.count(), 1, "{calls:?}");
}

/// A scale the desktop gave although it said the layout failed was not refused.
#[test]
fn a_scale_that_came_after_all_is_not_refused() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.refusals.lock().unwrap().silent = vec![(OutputKey::new("Prostir-1"), Some(125))];
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.25));
    harness.tick();
    assert_eq!(*harness.refused.lock().unwrap(), []);
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 1, "{calls:?}");
}

/// A desktop that fails a layout once, for a reason of its own, refused no scale: the
/// next try gives it.
#[test]
fn a_layout_that_fails_once_refuses_no_scale() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.refusals.lock().unwrap().briefly = 1;
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.25));
    assert_eq!(*harness.refused.lock().unwrap(), []);
    let last = harness.placed.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last[&OutputKey::new("Prostir-1")].w, 512);
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 2, "{calls:?}");
}

/// Where the desktop does not answer what a refused monitor has, no scale is claimed.
#[test]
fn a_scale_the_desktop_does_not_say_is_told_as_not_known() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    {
        let mut refusals = harness.refusals.lock().unwrap();
        refusals.mute = true;
        refusals.silent = vec![(OutputKey::new("Prostir-1"), None)];
    }
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.25));
    assert_eq!(
        *harness.refused.lock().unwrap(),
        [(ScreenId::saved(1), 125, None, None)]
    );
    harness.end();
}

/// Monitors 1, 2 and 3, each at `scale`.
fn three_at(scale: f64) -> Wanted {
    let three = wanted(&[(1, 1, 640), (2, 2, 640), (3, 3, 640)]);
    (1..=3).fold(three, |w, id| with_scale(w, id, scale))
}

/// A desktop that fails every new scale, and `then` as the first one is tried alone
/// (with the worker's inbox).
fn refusing_all(harness: &Harness, then: impl FnOnce(&Inbox<Wanted, Job>) + Send + 'static) {
    let inbox = Arc::clone(&harness.inbox);
    let mut then = Some(then);
    let mut refusals = harness.refusals.lock().unwrap();
    refusals.silent = (1..=3)
        .map(|n| (OutputKey::new(format!("Prostir-{n}")), None))
        .collect();
    refusals.on_scales = Some(Box::new(move |scales| {
        if scales.len() == 1
            && let Some(then) = then.take()
        {
            then(&inbox);
        }
    }));
}

/// A newer state that comes while scales are tried one by one is taken before the next
/// try: a monitor gone, or wanted at its old scale again, is not tried.
#[test]
fn a_newer_state_goes_before_the_next_scale() {
    let harness = Harness::of(true);
    harness.settle(three_at(1.0));
    let mut newer = with_scale(three_at(1.25), 3, 1.0);
    newer.screens.retain(|(id, _)| *id != ScreenId::saved(2));
    newer.layout.rows[0].retain(|e| e.id != ScreenId::saved(2));
    refusing_all(&harness, move |inbox| {
        inbox.want(newer);
    });
    harness.settle(three_at(1.25));
    harness.tick();
    assert_eq!(
        *harness.refused.lock().unwrap(),
        [(ScreenId::saved(1), 125, Some(100), None)]
    );
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 2, "all, then the first: {calls:?}");
}

/// Three monitors asked for 125 %, the first two refused; the third, in the layout that
/// failed too, stands at `left` once the first is tried, and the worker looks at the
/// outputs before each try: at first it still sees the old scale.
fn third_waits_at(left: u16) -> Harness {
    let harness = Harness::of(true);
    harness.settle(three_at(1.0));
    let third = OutputKey::new("Prostir-3");
    let (inbox, own) = (Arc::clone(&harness.inbox), Arc::clone(&harness.own_scales));
    let listed = Arc::clone(&harness.listed);
    {
        own.lock()
            .unwrap()
            .extend((1..=3).map(|n| (OutputKey::new(format!("Prostir-{n}")), 100)));
        let mut refusals = harness.refusals.lock().unwrap();
        refusals.silent = (1..=2)
            .map(|n| (OutputKey::new(format!("Prostir-{n}")), None))
            .collect();
        if left != 125 {
            refusals.silent.push((third.clone(), None));
        }
        refusals.on_scales = Some(Box::new(move |scales| {
            if let [(key, _)] = scales
                && key.as_str() == "Prostir-1"
            {
                own.lock().unwrap().insert(third.clone(), left);
                list_at(&listed, &third, (640, 360), left);
            }
            inbox.ask(Job::Tick);
        }));
    }
    harness.settle(three_at(1.25));
    harness
}

/// A scale the desktop gives late, while others are tried, is Prostir's own and not one
/// the person gave there: nothing says so (which would end the monitor's Auto).
#[test]
fn a_scale_that_comes_late_is_not_the_persons() {
    let harness = third_waits_at(125);
    assert_eq!(*harness.rescaled.lock().unwrap(), []);
    let refused = |id| (ScreenId::saved(id), 125, Some(100), None);
    assert_eq!(*harness.refused.lock().unwrap(), [refused(1), refused(2)]);
    harness.end();
}

/// Nor is a third scale the failed layout left: the one wanted is still tried, and its
/// refusal told.
#[test]
fn a_scale_left_by_a_failed_layout_is_not_the_persons() {
    let harness = third_waits_at(150);
    assert_eq!(*harness.rescaled.lock().unwrap(), []);
    let refused = harness.refused.lock().unwrap().last().cloned();
    assert_eq!(refused, Some((ScreenId::saved(3), 125, Some(150), None)));
    harness.end();
}

/// The same while a layout that failed whatever the scales waits for its next try.
#[test]
fn a_scale_seen_before_the_next_layout_is_not_the_persons() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    harness.refusals.lock().unwrap().layouts = true;
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.25));
    harness.tick();
    *harness.scale.lock().unwrap() = Some(150);
    harness.tick();
    harness.tick();
    harness.tick();
    assert_eq!(*harness.rescaled.lock().unwrap(), []);
    harness.end();
}

/// A monitor left at a third scale, and wanted at its old one again before its try, is
/// given the old one: it does not have it.
#[test]
fn a_scale_left_by_a_failed_layout_is_put_back() {
    let harness = Harness::of(true);
    let two = || wanted(&[(1, 1, 640), (2, 2, 640)]);
    harness.settle(two());
    let inbox = Arc::clone(&harness.inbox);
    let listed = Arc::clone(&harness.listed);
    {
        let mut refusals = harness.refusals.lock().unwrap();
        refusals.silent = vec![(OutputKey::new("Prostir-1"), None)];
        refusals.on_scales = Some(Box::new(move |scales| match scales {
            [_, _] => list_at(&listed, &OutputKey::new("Prostir-2"), (640, 360), 150),
            [(key, 125)] if key.as_str() == "Prostir-1" => {
                inbox.want(with_scale(two(), 1, 1.25));
            }
            _ => {}
        }));
    }
    harness.settle(with_scale(with_scale(two(), 1, 1.25), 2, 1.25));
    let calls = harness.end();
    assert!(
        calls.iter().any(|c| c == "place with Prostir-2 100"),
        "{calls:?}"
    );
}

/// Quitting goes before the next try too.
#[test]
fn quitting_goes_before_the_next_scale() {
    let harness = Harness::of(true);
    harness.settle(three_at(1.0));
    refusing_all(&harness, Inbox::quit);
    harness.inbox.want(three_at(1.25));
    // Nothing but the desktop's try asks it to end.
    harness.thread.join().unwrap();
    let calls = harness.calls.lock().unwrap();
    assert_eq!(with_scales(&calls), 2, "{calls:?}");
    assert_eq!(calls.iter().filter(|c| c.starts_with("remove")).count(), 3);
}

/// Looking at the outputs is a step of its own, apart from the layout before it: two
/// slow answers do not add up to a desktop that does not respond.
#[test]
fn looking_at_the_outputs_after_a_refusal_is_a_step_of_its_own() {
    let harness = Harness::of(true);
    harness.settle(wanted(&[(1, 1, 640)]));
    let steps = Arc::clone(&harness.steps);
    let looked = Arc::clone(&harness.looked_in);
    harness.refusals.lock().unwrap().silent = vec![(OutputKey::new("Prostir-1"), None)];
    looked.lock().unwrap().clear();
    *harness.looks_at.lock().unwrap() = Some(steps);
    harness.settle(with_scale(wanted(&[(1, 1, 640)]), 1, 1.25));
    let looked = looked.lock().unwrap().clone();
    harness.end();
    assert!(!looked.is_empty());
    assert!(
        looked.iter().all(|what| what == "looking at the outputs"),
        "{looked:?}"
    );
}

/// A layout that fails whatever the scales says nothing of them: none counts as
/// refused, and they are asked again with the next try.
#[test]
fn a_layout_that_fails_anyway_refuses_no_scale() {
    let harness = Harness::of(true);
    let two = || wanted(&[(1, 1, 640), (2, 2, 640)]);
    harness.settle(two());
    let outbox = Arc::new(crate::outbox::Outbox::default());
    let route = crate::router::Route {
        tx: Arc::clone(&outbox),
        headset: state::HeadsetCaps::default(),
        worn: true,
        published: std::collections::BTreeSet::new(),
    };
    let routes = harness.router.routes().with(1, route);
    harness.router.set_routes(Arc::new(routes));
    harness.refusals.lock().unwrap().layouts = true;
    harness.settle(with_scale(with_scale(two(), 1, 1.25), 2, 1.25));
    let laid_out = harness.placed.lock().unwrap().len();
    harness.refusals.lock().unwrap().layouts = false;
    let until = Instant::now() + Duration::from_secs(10);
    while harness.placed.lock().unwrap().len() == laid_out {
        assert!(Instant::now() < until, "not tried again");
        std::thread::sleep(Duration::from_millis(100));
        harness.tick();
    }
    assert_eq!(*harness.refused.lock().unwrap(), []);
    let problems = outbox
        .sent()
        .iter()
        .filter(|m| matches!(m, HostMsg::Problem { .. }))
        .count();
    assert_eq!(problems, 1, "said once");
    let calls = harness.end();
    assert_eq!(with_scales(&calls), 2, "{calls:?}");
}

/// What the owner of a worker's thread (number 7) hears within 5 s: whether it
/// panicked. Panics on any other event, or none.
fn desk_gone(told: &std::sync::mpsc::Receiver<Event>) -> bool {
    match told.recv_timeout(Duration::from_secs(5)) {
        Ok(Event::Desk(7, Done::Gone { panicked })) => panicked,
        Ok(_) => panic!("another event"),
        Err(e) => panic!("the owner was not told: {e}"),
    }
}

/// The thread is gone with its sink: nothing more comes.
fn nothing_more(told: &std::sync::mpsc::Receiver<Event>) {
    assert_eq!(
        told.recv_timeout(Duration::from_secs(5)).err(),
        Some(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
}

/// A worker whose thread panics is gone, so the next one may start and quitting does
/// not wait for it, and tells the control loop that it panicked, once.
#[test]
fn a_worker_that_panics_is_gone_and_says_so() {
    let (events, told) = crate::events::channel();
    let gone: Gone = Arc::default();
    desk_thread(Arc::clone(&gone), events, 7, || {
        panic!("a bug in the worker")
    })
    .unwrap();
    assert!(desk_gone(&told), "it panicked");
    assert!(*gone.0.lock().unwrap(), "the next worker may start");
    nothing_more(&told);
}

/// A worker that ends is gone and says so once, not as a panic.
#[test]
fn a_worker_that_ends_says_so_once() {
    let (events, told) = crate::events::channel();
    let gone: Gone = Arc::default();
    desk_thread(Arc::clone(&gone), events, 7, || {}).unwrap();
    assert!(!desk_gone(&told), "it ended");
    assert!(*gone.0.lock().unwrap());
    nothing_more(&told);
}

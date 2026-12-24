//! An encoder's tuning changed from several places at once.

use std::cell::Cell;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use prostir_proto::Codec;

use super::super::{Backend, EncoderConfig, Retune, Tuner};
use crate::locks::lock;

/// Far longer than any of it takes on a busy machine.
const WAIT: Duration = Duration::from_secs(20);

fn tuner() -> Arc<Tuner> {
    Arc::new(Tuner::new(&EncoderConfig {
        codec: Codec::H265,
        bitrate_kbps: 30_000,
        large_kbps: Some(60_000),
        backend: Backend::Va,
        sharp: None,
        rows_up: false,
    }))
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

/// An encoder that looks at its tuning as it is told of a change, and one that says a new
/// size then, on the same thread: neither waits for itself, and the encoder is told what
/// the new size changes too, last.
#[test]
fn an_encoder_may_call_back_as_it_is_told() {
    let has = Arc::new(Mutex::new(Vec::new()));
    let told = Arc::clone(&has);
    let ended = ends(move || {
        let tuner = tuner();
        let inner = Cell::new(None);
        let (looked, all) = tuner.change(
            |t| {
                t.small_kbps = 20_000;
                "changed"
            },
            |to| {
                lock(&told).push((to.kbps, tuner.now().kbps));
                let large = tuner.change(
                    |t| t.size = Some((3840, 2160)),
                    |_| panic!("told by the change under way, not by this one"),
                );
                inner.set(Some(large.1));
            },
        );
        assert_eq!(looked, "changed");
        assert_eq!(inner.get(), Some(Retune::default()));
        assert_eq!(all.kbps, Some(60_000), "what it was told last");
    });
    assert!(ended, "it waits for itself");
    assert_eq!(
        *lock(&has),
        [(Some(20_000), 20_000), (Some(60_000), 60_000)]
    );
}

/// A bitrate decided on one thread while the encoder is still being told another thread's:
/// the encoder ends with the later one, as the tuning says.
#[test]
fn the_last_decision_is_the_last_the_encoder_is_told() {
    let tuner = tuner();
    let has = Arc::new(Mutex::new(30_000));
    let (telling, told) = mpsc::channel();
    let (went, second_went) = mpsc::channel();
    let first = {
        let (tuner, has) = (Arc::clone(&tuner), Arc::clone(&has));
        std::thread::spawn(move || {
            tuner.change(
                |t| t.small_kbps = 1000,
                |to| {
                    let _ = telling.send(());
                    // Slow: the second would overtake it here if nothing kept it back.
                    let _ = second_went.recv_timeout(Duration::from_millis(300));
                    *lock(&has) = to.kbps.unwrap();
                },
            );
        })
    };
    told.recv_timeout(WAIT).expect("the first is being told");
    let (of, to_encoder) = (Arc::clone(&tuner), Arc::clone(&has));
    assert!(ends(move || {
        of.change(
            |t| t.small_kbps = 2000,
            |to| *lock(&to_encoder) = to.kbps.unwrap(),
        );
        let _ = went.send(());
    }));
    first.join().unwrap();
    assert_eq!((*lock(&has), tuner.now().kbps), (2000, 2000));
}

/// A change whose encoder panics leaves the tuning usable, from the same thread too.
#[test]
fn a_panic_as_it_is_told_leaves_the_tuning_usable() {
    let ended = ends(|| {
        let tuner = tuner();
        let to = Arc::clone(&tuner);
        let broke = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            to.change(|t| t.small_kbps = 1000, |_| panic!("a bug in the encoder"))
        }));
        assert!(broke.is_err());
        let told = Cell::new(None);
        tuner.change(|t| t.small_kbps = 2000, |to| told.set(to.kbps));
        assert_eq!(told.get(), Some(2000), "applied, not left to another call");
    });
    assert!(ended);
}

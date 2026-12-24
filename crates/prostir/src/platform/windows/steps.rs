//! The scale of a monitor on Windows: which step of Windows' own list a percentage is,
//! and what is made of every answer that is not the expected one. Only the rules and
//! their order: `scale.rs` makes the calls. Their tests run on every system
//! (`platform/mod.rs` declares this module for them).
//!
//! Windows documents no call that sets a monitor's scale. The one its Settings make
//! counts in steps from the scale Windows recommends for the monitor: with 150 %
//! recommended, 100 % is -2. The steps are those of [`WINDOWS`], the lowest is 100 %, and
//! the highest depends on the monitor's size in pixels.
//!
//! So nothing it says is taken on trust. Before anything is set, the scale it says the
//! monitor has must be the one the documented `GetDpiForMonitor` measures; after it, that
//! has to measure the scale asked for. Where either is not so, the monitor is left at (or
//! given back) the scale it had, and [`Refused`] says it to the person.

use std::fmt;

use crate::i18n::{f, t};
use crate::platform::windows_displays::Target;
use crate::platform::windows_pixels::Dpi;

/// The scales Prostir gives a monitor on Windows, in percent.
pub const STEPS: [u16; 5] = [100, 125, 150, 175, 200];

/// Every step of Windows' list, in percent.
pub const WINDOWS: [u16; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

/// How often an answer that is not the expected one yet is asked for again, with
/// [`Calls::pause`] in between.
const TRIES: usize = 20;

/// The scales of a monitor as the undocumented call says them, in steps from the
/// recommended one. Any numbers at all, until [`Offer::new`] made sense of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relative {
    pub min: i32,
    /// May be past the others: a scale chosen for the monitor in a larger mode.
    pub current: i32,
    pub max: i32,
}

/// What Windows is asked about one monitor.
pub trait Calls {
    /// The scale it has, by the documented call; none for a monitor that is gone.
    fn real(&mut self) -> Option<Dpi>;
    /// Its scales by the undocumented call, or the system's code for why not.
    fn relative(&mut self) -> Result<Relative, u32>;
    /// Gives it the scale `step` steps from the recommended one.
    fn set(&mut self, step: i32) -> Result<(), u32>;
    /// Waits a little for Windows.
    fn pause(&mut self);
}

/// Why a monitor did not get its scale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// It is not on the desktop (any more).
    Gone,
    /// Not one of [`STEPS`].
    NoStep,
    /// Windows gives a monitor of this size `max` percent at most.
    TooLarge { max: u16 },
    /// It shows the same picture as another display, whose scale would change too.
    Mirrored,
    /// What the call says of its scales is not what the monitor has: another meaning in
    /// this Windows, or a custom scale for all monitors, which is on no step.
    NotUnderstood(Relative),
    /// A call failed with the system's code.
    Failed { call: &'static str, code: u32 },
    /// Windows took the scale, but the monitor did not get it.
    NoEffect,
}

/// A scale that was not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: Why,
    /// The scale asked for, in percent.
    pub to: u16,
    /// The scale the monitor has now; none where that could not be read.
    pub now: Option<u16>,
}

/// For the person, in their language.
impl fmt::Display for Refused {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(now) = self.now else {
            return out.write_str(t("pc-errors-no-such-display"));
        };
        let said = match self.why {
            Why::TooLarge { max } => f(
                "pc-windows-scale-too-large",
                &[("max", max.into()), ("now", now.into())],
            ),
            _ => f(
                "pc-windows-scale-not-changed",
                &[("scale", self.to.into()), ("now", now.into())],
            ),
        };
        out.write_str(&said)
    }
}

impl std::error::Error for Refused {}

/// The scales Windows offers a monitor, once they make sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer {
    /// The step of 100 %, from the recommended one: 0 or less.
    lowest: i32,
    /// How many of [`WINDOWS`] it offers, from the first.
    count: usize,
    /// Which of them the monitor has.
    now: usize,
}

impl Offer {
    /// None where `said` is not a sound range of Windows' steps, or gives the monitor
    /// another scale than the `real` one.
    pub fn new(said: Relative, real: Dpi) -> Option<Self> {
        let Relative { min, current, max } = said;
        // The recommended scale, 0, is one of them.
        if min > 0 || max < 0 {
            return None;
        }
        let above = |step: i32| usize::try_from(i64::from(step) - i64::from(min)).ok();
        let highest = above(max)?;
        let now = above(current.clamp(min, max))?;
        // Past the list where there are more steps than Windows has.
        WINDOWS.get(highest)?;
        (*WINDOWS.get(now)? == real.percent()).then_some(Self {
            lowest: min,
            count: highest + 1,
            now,
        })
    }

    /// The step of `percent`, one of [`STEPS`]; else the largest scale offered.
    fn step(&self, percent: u16) -> Result<i32, u16> {
        let offered = &WINDOWS[..self.count];
        match offered.iter().position(|&s| s == percent) {
            Some(at) => Ok(self.at(at)),
            None => Err(offered.last().copied().unwrap_or(WINDOWS[0])),
        }
    }

    /// The step the monitor has.
    fn step_now(&self) -> i32 {
        self.at(self.now)
    }

    /// The step of the scale at `index` of [`WINDOWS`].
    fn at(&self, index: usize) -> i32 {
        // Below 12, so neither the conversion nor the sum can go wrong.
        self.lowest + index as i32
    }
}

/// Gives the monitor behind `calls` a scale of `to` percent, or leaves it the one it had.
pub fn change(calls: &mut impl Calls, to: u16) -> Result<(), Refused> {
    let Err(why) = try_change(calls, to) else {
        return Ok(());
    };
    let now = calls.real().map(Dpi::percent);
    match (why, now) {
        // It came after all, or the person gave it meanwhile.
        (why, Some(now)) if now == to && why != Why::NoStep => Ok(()),
        (_, None) => Err(Refused {
            why: Why::Gone,
            to,
            now,
        }),
        (why, now) => Err(Refused { why, to, now }),
    }
}

fn try_change(calls: &mut impl Calls, to: u16) -> Result<(), Why> {
    if !STEPS.contains(&to) {
        return Err(Why::NoStep);
    }
    if calls.real().ok_or(Why::Gone)?.percent() == to {
        return Ok(());
    }
    let offer = offer(calls)?;
    let step = offer.step(to).map_err(|max| Why::TooLarge { max })?;
    set(calls, step)?;
    if comes(calls, to) {
        return Ok(());
    }
    // A monitor that is gone has nothing to put back.
    if calls.real().is_some() {
        // Where this fails too, the person is told the scale there is.
        let _ = set(calls, offer.step_now());
        comes(calls, WINDOWS[offer.now]);
    }
    Err(Why::NoEffect)
}

/// The scales Windows offers. The two calls are made one after the other, so a scale
/// changing meanwhile is waited for.
fn offer(calls: &mut impl Calls) -> Result<Offer, Why> {
    let mut left = TRIES;
    loop {
        let said = calls.relative().map_err(|code| Why::Failed {
            call: "DisplayConfigGetDeviceInfo",
            code,
        })?;
        let real = calls.real().ok_or(Why::Gone)?;
        if let Some(offer) = Offer::new(said, real) {
            return Ok(offer);
        }
        left -= 1;
        if left == 0 {
            return Err(Why::NotUnderstood(said));
        }
        calls.pause();
    }
}

fn set(calls: &mut impl Calls, step: i32) -> Result<(), Why> {
    calls.set(step).map_err(|code| Why::Failed {
        call: "DisplayConfigSetDeviceInfo",
        code,
    })
}

/// Whether the monitor gets a scale of `percent` within the time there is.
fn comes(calls: &mut impl Calls, percent: u16) -> bool {
    for _ in 0..TRIES {
        if calls.real().is_some_and(|dpi| dpi.percent() == percent) {
            return true;
        }
        calls.pause();
    }
    false
}

/// Which of `paths` (their targets, and the sources of their pictures) is the one to
/// `target`, whose source can be told a scale of its own.
pub fn path_to<S: PartialEq>(paths: &[(Target, S)], target: Target) -> Result<usize, Why> {
    let at = paths
        .iter()
        .position(|(to, _)| *to == target)
        .ok_or(Why::Gone)?;
    let source = &paths[at].1;
    if paths.iter().filter(|(_, s)| s == source).count() > 1 {
        return Err(Why::Mirrored);
    }
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::AdapterId;

    const INVALID_PARAMETER: u32 = 87;

    fn dpi(percent: u16) -> Dpi {
        Dpi::new(u32::from(percent) * 96 / 100).unwrap()
    }

    fn relative(min: i32, current: i32, max: i32) -> Relative {
        Relative { min, current, max }
    }

    /// A monitor of a Windows that works as its Settings do, but for what a test breaks.
    struct Monitor {
        /// Which of Windows' steps is recommended, which it has, and the largest.
        recommended: i32,
        now: i32,
        largest: i32,
        /// What a set scale does, one for each call; the last one goes on.
        does: Vec<Does>,
        /// Answers instead of the truth.
        says: Option<Result<Relative, u32>>,
        /// Pauses until the scale last set is there.
        late: usize,
        coming: Option<(usize, i32)>,
        gone: bool,
        custom: Option<Dpi>,
        sets: Vec<i32>,
        reads: usize,
    }

    #[derive(Clone, Copy)]
    enum Does {
        Right,
        Nothing,
        Fails,
        /// Fails, but the monitor has this step of the list.
        FailsAt(i32),
        /// The monitor gets this step of the list, whatever was asked.
        Gives(i32),
        Removes,
    }

    impl Monitor {
        fn new(recommended: u16, now: u16, largest: u16) -> Self {
            let at = |p| WINDOWS.iter().position(|&s| s == p).unwrap() as i32;
            Self {
                recommended: at(recommended),
                now: at(now),
                largest: at(largest),
                does: vec![Does::Right],
                says: None,
                late: 0,
                coming: None,
                gone: false,
                custom: None,
                sets: Vec::new(),
                reads: 0,
            }
        }

        fn percent(&self) -> u16 {
            WINDOWS[self.now as usize]
        }

        fn refuses(&mut self, to: u16) -> Refused {
            let refused = change(self, to).unwrap_err();
            assert_eq!(refused.to, to);
            refused
        }
    }

    impl Calls for Monitor {
        fn real(&mut self) -> Option<Dpi> {
            (!self.gone).then(|| self.custom.unwrap_or_else(|| dpi(self.percent())))
        }

        fn relative(&mut self) -> Result<Relative, u32> {
            self.reads += 1;
            self.says.unwrap_or_else(|| {
                Ok(relative(
                    -self.recommended,
                    self.now - self.recommended,
                    self.largest - self.recommended,
                ))
            })
        }

        fn set(&mut self, step: i32) -> Result<(), u32> {
            self.sets.push(step);
            let does = if self.does.len() > 1 {
                self.does.remove(0)
            } else {
                self.does[0]
            };
            match does {
                Does::Right => {
                    let to = step + self.recommended;
                    assert!((0..=self.largest).contains(&to), "step {step}");
                    self.coming = Some((self.late, to));
                }
                Does::Nothing => {}
                Does::Fails => return Err(INVALID_PARAMETER),
                Does::FailsAt(to) => {
                    self.now = to;
                    return Err(INVALID_PARAMETER);
                }
                Does::Gives(to) => self.now = to,
                Does::Removes => self.gone = true,
            }
            if let Some((0, to)) = self.coming {
                self.now = to;
            }
            Ok(())
        }

        fn pause(&mut self) {
            if let Some((left, to)) = &mut self.coming {
                *left = left.saturating_sub(1);
                if *left == 0 {
                    self.now = *to;
                }
            }
        }
    }

    /// The numbers the published descriptions of the call give as examples.
    #[test]
    fn steps_count_from_the_recommended_scale() {
        // 175 % recommended: 100 % is three steps down, 150 % one, 200 % one up.
        let offer = Offer::new(relative(-3, -1, 1), dpi(150)).unwrap();
        assert_eq!(offer.step(100), Ok(-3));
        assert_eq!(offer.step(150), Ok(-1));
        assert_eq!(offer.step(175), Ok(0));
        assert_eq!(offer.step(200), Ok(1));
        assert_eq!(offer.step_now(), -1);
        // 200 % recommended and 250 % given: two steps up.
        let offer = Offer::new(relative(-4, 2, 4), dpi(250)).unwrap();
        assert_eq!(offer.step(200), Ok(0));
        assert_eq!(offer.step_now(), 2);
        // 300 % recommended: beyond the 25 % steps.
        let offer = Offer::new(relative(-7, 0, 4), dpi(300)).unwrap();
        assert_eq!(offer.step(125), Ok(-6));
    }

    #[test]
    fn a_scale_past_the_largest_says_which_that_is() {
        let offer = Offer::new(relative(0, 0, 3), dpi(100)).unwrap();
        assert_eq!(offer.step(175), Ok(3));
        assert_eq!(offer.step(200), Err(175));
        let only = Offer::new(relative(0, 0, 0), dpi(100)).unwrap();
        assert_eq!(only.step(125), Err(100));
    }

    #[test]
    fn numbers_that_make_no_sense_are_no_offer() {
        for said in [
            // The recommended one is not among them.
            relative(1, 1, 3),
            relative(-3, -2, -1),
            relative(2, 0, -2),
            // More steps than Windows has.
            relative(0, 0, 12),
            relative(-12, -12, 0),
            relative(i32::MIN, i32::MIN, i32::MAX),
            relative(i32::MIN, 0, 0),
            relative(0, 0, i32::MAX),
        ] {
            assert_eq!(Offer::new(said, dpi(100)), None, "{said:?}");
        }
        // Sound numbers of a monitor at another scale.
        assert_eq!(Offer::new(relative(-2, 0, 2), dpi(100)), None);
        // A custom scale is on no step.
        let custom = Dpi::new(106).unwrap();
        assert_eq!(Offer::new(relative(0, 0, 4), custom), None);
    }

    /// Kept from a larger mode, the scale is past the largest, which the monitor has.
    #[test]
    fn a_scale_past_the_ends_counts_as_the_nearest() {
        let offer = Offer::new(relative(-1, 5, 2), dpi(175)).unwrap();
        assert_eq!(offer.step_now(), 2);
        let offer = Offer::new(relative(-1, i32::MIN, 2), dpi(100)).unwrap();
        assert_eq!(offer.step_now(), -1);
        assert_eq!(Offer::new(relative(-1, 5, 2), dpi(350)), None);
    }

    /// Every scale from every other, whatever is recommended and offered.
    #[test]
    fn a_monitor_gets_any_scale_it_is_offered() {
        for (i, &recommended) in WINDOWS.iter().enumerate() {
            for &largest in &WINDOWS[i..] {
                for &from in WINDOWS.iter().filter(|&&p| p <= largest) {
                    for to in STEPS {
                        let mut m = Monitor::new(recommended, from, largest);
                        let got = change(&mut m, to);
                        if from == to {
                            assert_eq!(got, Ok(()));
                            assert!(m.sets.is_empty(), "nothing to change");
                        } else if to <= largest {
                            assert_eq!(got, Ok(()));
                            assert_eq!(m.sets.len(), 1);
                            assert_eq!(m.percent(), to);
                        } else {
                            let now = Some(from);
                            let why = Why::TooLarge { max: largest };
                            assert_eq!(got, Err(Refused { why, to, now }));
                            assert!(m.sets.is_empty());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn other_scales_are_not_asked_for() {
        for to in [0, 99, 110, 225, 300, u16::MAX] {
            let mut m = Monitor::new(100, 100, 500);
            let refused = m.refuses(to);
            assert_eq!((refused.why, refused.now), (Why::NoStep, Some(100)));
            assert!(m.sets.is_empty());
        }
    }

    /// The scale it has already needs no undocumented call, so 100 % works without one.
    #[test]
    fn the_scale_it_has_is_not_set() {
        let mut m = Monitor::new(100, 100, 200);
        m.says = Some(Err(INVALID_PARAMETER));
        assert_eq!(change(&mut m, 100), Ok(()));
        assert_eq!((m.reads, m.sets.len()), (0, 0));
    }

    /// A Windows without the call, or with another meaning of it.
    #[test]
    fn a_call_that_is_gone_or_changed_leaves_the_scale() {
        let mut m = Monitor::new(100, 100, 200);
        m.says = Some(Err(INVALID_PARAMETER));
        let refused = m.refuses(150);
        assert!(
            matches!(refused.why, Why::Failed { code, .. } if code == INVALID_PARAMETER),
            "{refused:?}"
        );
        assert_eq!(refused.now, Some(100));
        assert!(m.sets.is_empty());

        for said in [relative(0, 2, 4), relative(96, 96, 480), relative(0, 0, -1)] {
            let mut m = Monitor::new(100, 100, 200);
            m.says = Some(Ok(said));
            let refused = m.refuses(150);
            assert_eq!(refused.why, Why::NotUnderstood(said));
            assert_eq!(refused.now, Some(100));
            assert!(m.sets.is_empty(), "nothing is set on a guess");
        }
    }

    #[test]
    fn a_custom_scale_for_all_monitors_stays() {
        let mut m = Monitor::new(100, 100, 200);
        m.custom = Dpi::new(106);
        let refused = m.refuses(150);
        assert_eq!(refused.why, Why::NotUnderstood(relative(0, 0, 4)));
        assert_eq!(refused.now, Some(110));
        assert!(m.sets.is_empty());
    }

    #[test]
    fn a_scale_windows_refuses_leaves_the_one_there_was() {
        let mut m = Monitor::new(125, 100, 200);
        m.does = vec![Does::Fails];
        let refused = m.refuses(150);
        assert!(matches!(refused.why, Why::Failed { code, .. } if code == INVALID_PARAMETER));
        assert_eq!(refused.now, Some(100));
        assert_eq!(m.sets, [1], "there is nothing to put back");
    }

    /// "Not changed to 150 %, it is 150 %" would make no sense.
    #[test]
    fn a_scale_that_is_there_is_no_failure() {
        let mut m = Monitor::new(125, 100, 200);
        m.does = vec![Does::FailsAt(2)];
        assert_eq!(change(&mut m, 150), Ok(()));
        // Nor is one that is there only when the old one could not be put back.
        let mut m = Monitor::new(125, 100, 200);
        m.does = vec![Does::Nothing, Does::FailsAt(2)];
        assert_eq!(change(&mut m, 150), Ok(()));
    }

    #[test]
    fn a_scale_that_comes_late_is_waited_for() {
        let mut m = Monitor::new(125, 100, 200);
        m.late = TRIES / 2;
        assert_eq!(change(&mut m, 200), Ok(()));
        assert_eq!(m.percent(), 200);
        assert_eq!(m.sets, [3]);
    }

    /// Taken without an error, but the monitor stays: the old step is set again, so that
    /// the new one does not come later.
    #[test]
    fn a_scale_without_effect_is_taken_back() {
        let mut m = Monitor::new(125, 100, 200);
        m.does = vec![Does::Nothing];
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::NoEffect, Some(100)));
        assert_eq!(m.sets, [1, -1]);
    }

    #[test]
    fn a_wrong_scale_is_put_right_again() {
        let mut m = Monitor::new(125, 100, 300);
        m.does = vec![Does::Gives(7), Does::Right];
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::NoEffect, Some(100)));
        assert_eq!(m.percent(), 100);
    }

    /// Where even that fails, the person hears the scale the monitor really has.
    #[test]
    fn a_wrong_scale_that_stays_is_told_as_it_is() {
        let mut m = Monitor::new(125, 100, 300);
        m.does = vec![Does::Gives(7), Does::Fails];
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::NoEffect, Some(300)));
    }

    #[test]
    fn a_monitor_that_goes_is_gone() {
        let mut m = Monitor::new(100, 100, 200);
        m.gone = true;
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::Gone, None));

        let mut m = Monitor::new(100, 100, 200);
        m.does = vec![Does::Removes];
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::Gone, None));
        assert_eq!(m.sets.len(), 1);
    }

    /// The person hears what was wanted, what there is, and the limit where that is why.
    #[test]
    fn the_person_hears_what_the_scale_is() {
        let text = |why, now| Refused { why, to: 150, now }.to_string();
        let failed = Why::Failed {
            call: "DisplayConfigSetDeviceInfo",
            code: INVALID_PARAMETER,
        };
        let said = text(failed, Some(100));
        assert!(said.contains("150") && said.contains("100"), "{said}");
        assert!(!said.contains("87"), "{said}");
        assert_eq!(text(Why::NoEffect, Some(100)), said);
        let limit = text(Why::TooLarge { max: 125 }, Some(100));
        assert!(limit.contains("125") && limit.contains("100"), "{limit}");
        assert_eq!(text(Why::Gone, None), t("pc-errors-no-such-display"));
    }

    #[test]
    fn a_source_shared_with_another_display_keeps_its_scale() {
        let target = |id| Target {
            adapter: AdapterId(7),
            id,
        };
        let paths = [(target(1), "a"), (target(2), "b"), (target(3), "b")];
        assert_eq!(path_to(&paths, target(1)), Ok(0));
        assert_eq!(path_to(&paths, target(2)), Err(Why::Mirrored));
        assert_eq!(path_to(&paths, target(3)), Err(Why::Mirrored));
        assert_eq!(path_to(&paths, target(4)), Err(Why::Gone));
        let elsewhere = Target {
            adapter: AdapterId(8),
            id: 1,
        };
        assert_eq!(path_to(&paths, elsewhere), Err(Why::Gone));
    }
}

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
use crate::platform::{OutputKey, ScaleRefused};

/// The scales Prostir gives a monitor on Windows, in percent.
pub const STEPS: [u16; 5] = [100, 125, 150, 175, 200];

/// Every step of Windows' list, in percent.
pub const WINDOWS: [u16; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

/// How often an answer that is not the expected one yet is asked for again, with
/// [`Calls::pause`] in between.
const TRIES: usize = 20;
/// How often a monitor that is not found is looked for: one just added is in the display
/// configuration before it is listed as a monitor.
const LOOKS: usize = 10;

/// The scales of a monitor as the undocumented call says them, in steps from the
/// recommended one. Any numbers at all, until [`Offer::new`] made sense of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relative {
    pub min: i32,
    /// May be past the others: a scale chosen for the monitor in a larger mode.
    pub current: i32,
    pub max: i32,
}

/// A look at a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen<S> {
    /// The source of its picture, which has the scale.
    pub source: S,
    /// The scale it has, by the documented call.
    pub dpi: Dpi,
    /// Whether another display shows the same picture, and so has the same scale.
    pub mirrored: bool,
}

/// What Windows is asked about one monitor.
pub trait Calls {
    /// What Windows knows the source of a picture by. Good until the desktop changes:
    /// it may then be another monitor's, so it is found anew with each look.
    type Source: Copy;
    fn look(&mut self) -> Result<Seen<Self::Source>, Why>;
    /// The scales of `source` by the undocumented call, or the system's code for why
    /// not.
    fn relative(&mut self, source: Self::Source) -> Result<Relative, u32>;
    /// Gives `source` the scale `step` steps from the recommended one.
    fn set(&mut self, source: Self::Source, step: i32) -> Result<(), u32>;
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

impl Refused {
    /// As the core hears it of monitor `key` (see `Desktop::place`).
    pub fn of(&self, key: OutputKey) -> ScaleRefused {
        ScaleRefused {
            key,
            why: Some(self.to_string()),
            now: self.now,
        }
    }
}

/// For the person, in their language.
impl fmt::Display for Refused {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let said = match (&self.why, self.now) {
            (Why::Gone, _) => return out.write_str(t("pc-errors-no-such-display")),
            (_, None) => f(
                "pc-windows-scale-not-changed-now-unknown",
                &[("scale", self.to.into())],
            ),
            (&Why::TooLarge { max }, Some(now)) => f(
                "pc-windows-scale-too-large",
                &[("max", max.into()), ("now", now.into())],
            ),
            (_, Some(now)) => f(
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
    let (why, now) = match look(calls) {
        Ok(seen) => (why, Some(seen.dpi.percent())),
        Err(Why::Gone) => (Why::Gone, None),
        Err(_) => (why, None),
    };
    // It came after all, or the person gave it meanwhile.
    if now == Some(to) && why != Why::NoStep {
        return Ok(());
    }
    Err(Refused { why, to, now })
}

fn try_change(calls: &mut impl Calls, to: u16) -> Result<(), Why> {
    if !STEPS.contains(&to) {
        return Err(Why::NoStep);
    }
    if look(calls)?.dpi.percent() == to {
        return Ok(());
    }
    let (offer, source) = offer(calls)?;
    let step = offer.step(to).map_err(|max| Why::TooLarge { max })?;
    let given = set(calls, source, step);
    if given.is_ok() && comes(calls, to) {
        return Ok(());
    }
    put_back(calls, &offer, to, given.is_ok());
    given.and(Err(Why::NoEffect))
}

/// Gives the monitor its old step again, unless it has the scale `to` after all. Where
/// Windows took the new step (`taken`), also when nothing changed: it could come later.
/// Where this fails too, the person is told the scale there is.
fn put_back(calls: &mut impl Calls, offer: &Offer, to: u16, taken: bool) {
    let old = WINDOWS[offer.now];
    // Looked for again: what was its source may be another monitor's by now.
    let Ok(seen) = look(calls) else { return };
    let now = seen.dpi.percent();
    if seen.mirrored || now == to || (now == old && !taken) {
        return;
    }
    if set(calls, seen.source, offer.step_now()).is_ok() {
        comes(calls, old);
    }
}

/// A look at the monitor, after a few that did not find it.
fn look<C: Calls>(calls: &mut C) -> Result<Seen<C::Source>, Why> {
    for _ in 1..LOOKS {
        if let Ok(seen) = calls.look() {
            return Ok(seen);
        }
        calls.pause();
    }
    calls.look()
}

/// The scales Windows offers. The two calls are made one after the other, so a scale
/// changing meanwhile is waited for.
fn offer<C: Calls>(calls: &mut C) -> Result<(Offer, C::Source), Why> {
    let mut left = TRIES;
    loop {
        let seen = look(calls)?;
        if seen.mirrored {
            return Err(Why::Mirrored);
        }
        let said = calls.relative(seen.source).map_err(|code| Why::Failed {
            call: "DisplayConfigGetDeviceInfo",
            code,
        })?;
        if let Some(offer) = Offer::new(said, seen.dpi) {
            return Ok((offer, seen.source));
        }
        left -= 1;
        if left == 0 {
            return Err(Why::NotUnderstood(said));
        }
        calls.pause();
    }
}

fn set<C: Calls>(calls: &mut C, source: C::Source, step: i32) -> Result<(), Why> {
    calls.set(source, step).map_err(|code| Why::Failed {
        call: "DisplayConfigSetDeviceInfo",
        code,
    })
}

/// Whether the monitor gets a scale of `percent` within the time there is.
fn comes(calls: &mut impl Calls, percent: u16) -> bool {
    for _ in 0..TRIES {
        if calls.look().is_ok_and(|seen| seen.dpi.percent() == percent) {
            return true;
        }
        calls.pause();
    }
    false
}

/// Which of `paths` (their targets, and the sources of their pictures) is the one to
/// `target`, and whether another one starts at the same source; none without it.
pub fn path_to<S: PartialEq>(paths: &[(Target, S)], target: Target) -> Option<(usize, bool)> {
    let at = paths.iter().position(|(to, _)| *to == target)?;
    let source = &paths[at].1;
    let mirrored = paths.iter().filter(|(_, s)| s == source).count() > 1;
    Some((at, mirrored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::AdapterId;

    const INVALID_PARAMETER: u32 = 87;

    fn dpi(percent: u16) -> Dpi {
        Dpi::new(u32::from(percent) * 96 / 100).unwrap()
    }

    fn unreadable() -> Why {
        Why::Failed {
            call: "QueryDisplayConfig",
            code: INVALID_PARAMETER,
        }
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
        /// The number of its source now.
        source: u32,
        mirrored: bool,
        /// How many looks do not find it yet.
        hidden: usize,
        /// The display configuration cannot be read.
        unreadable: bool,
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
        /// Nothing, but the monitor gets another source: its old one is another's.
        Moves,
        /// Nothing, and another display shows the same picture from then on.
        Mirrors,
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
                source: 1,
                mirrored: false,
                hidden: 0,
                unreadable: false,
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
        type Source = u32;

        fn look(&mut self) -> Result<Seen<u32>, Why> {
            if self.unreadable {
                return Err(unreadable());
            }
            if self.hidden > 0 {
                self.hidden -= 1;
                return Err(Why::Gone);
            }
            if self.gone {
                return Err(Why::Gone);
            }
            Ok(Seen {
                source: self.source,
                dpi: self.custom.unwrap_or_else(|| dpi(self.percent())),
                mirrored: self.mirrored,
            })
        }

        fn relative(&mut self, source: u32) -> Result<Relative, u32> {
            assert_eq!(source, self.source, "another monitor's");
            self.reads += 1;
            self.says.unwrap_or_else(|| {
                Ok(relative(
                    -self.recommended,
                    self.now - self.recommended,
                    self.largest - self.recommended,
                ))
            })
        }

        fn set(&mut self, source: u32, step: i32) -> Result<(), u32> {
            assert_eq!(source, self.source, "another monitor's");
            assert!(!self.mirrored, "another display's too");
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
                Does::Moves => self.source += 1,
                Does::Mirrors => self.mirrored = true,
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

    /// When the call breaks, the monitor stays as it was, and the core hears the text for
    /// the person and the scale there is.
    #[test]
    fn a_call_that_breaks_is_told_to_the_core() {
        let mut m = Monitor::new(100, 100, 200);
        m.does = vec![Does::Fails];
        let refused = m.refuses(150);
        assert_eq!(m.percent(), 100);
        let key = OutputKey::new("monitor");
        let told = refused.of(key.clone());
        assert_eq!((told.key, told.now), (key, Some(100)));
        assert_eq!(told.why, Some(refused.to_string()));
    }

    #[test]
    fn a_source_is_known_as_shared() {
        let target = |id| Target {
            adapter: AdapterId(7),
            id,
        };
        let paths = [(target(1), "a"), (target(2), "b"), (target(3), "b")];
        assert_eq!(path_to(&paths, target(1)), Some((0, false)));
        assert_eq!(path_to(&paths, target(2)), Some((1, true)));
        assert_eq!(path_to(&paths, target(3)), Some((2, true)));
        assert_eq!(path_to(&paths, target(4)), None);
        let elsewhere = Target {
            adapter: AdapterId(8),
            id: 1,
        };
        assert_eq!(path_to(&paths, elsewhere), None);
    }

    /// The list of Windows 10 and 11, as the sources named in `scale.rs` give it.
    #[test]
    fn the_steps_are_those_of_windows() {
        let published = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
        assert_eq!(WINDOWS, published);
        // A monitor with all of them, 100 % recommended.
        for (step, percent) in (0..).zip(published) {
            let offer = Offer::new(relative(0, step, 11), dpi(percent)).unwrap();
            assert_eq!(offer.step_now(), step);
        }
    }

    #[test]
    fn a_mirrored_monitor_keeps_its_scale() {
        let mut m = Monitor::new(100, 125, 200);
        m.mirrored = true;
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::Mirrored, Some(125)));
        assert_eq!(change(&mut m, 125), Ok(()), "it has that already");
        assert!(m.sets.is_empty());
    }

    /// One just added is in the display configuration before it is listed as a monitor.
    #[test]
    fn a_monitor_that_appears_late_is_waited_for() {
        for hidden in 1..5 {
            let mut m = Monitor::new(125, 125, 200);
            m.hidden = hidden;
            assert_eq!(change(&mut m, 150), Ok(()), "{hidden}");
            assert_eq!((m.percent(), m.sets.as_slice()), (150, &[1][..]));
        }
    }

    /// Nor does one missed look later on make it gone.
    #[test]
    fn a_monitor_missed_once_is_not_gone() {
        struct Blinks(Monitor, bool);
        impl Calls for Blinks {
            type Source = u32;
            fn look(&mut self) -> Result<Seen<u32>, Why> {
                self.1 = !self.1;
                if self.1 {
                    self.0.look()
                } else {
                    Err(Why::Gone)
                }
            }
            fn relative(&mut self, source: u32) -> Result<Relative, u32> {
                self.0.relative(source)
            }
            fn set(&mut self, source: u32, step: i32) -> Result<(), u32> {
                self.0.set(source, step)
            }
            fn pause(&mut self) {
                self.0.pause();
            }
        }
        for first in [false, true] {
            let mut m = Blinks(Monitor::new(125, 100, 200), first);
            assert_eq!(change(&mut m, 200), Ok(()));
            let mut m = Blinks(Monitor::new(125, 100, 175), first);
            let refused = change(&mut m, 200).unwrap_err();
            assert_eq!(refused.why, Why::TooLarge { max: 175 });
            assert_eq!(refused.now, Some(100));
        }
    }

    #[test]
    fn a_desktop_that_cannot_be_read_is_not_a_monitor_gone() {
        let mut m = Monitor::new(100, 100, 200);
        m.unreadable = true;
        let refused = m.refuses(150);
        assert_eq!((&refused.why, refused.now), (&unreadable(), None));
        let said = refused.to_string();
        assert_ne!(said, t("pc-errors-no-such-display"));
        assert!(said.contains("150"), "{said}");
    }

    /// An error, but the scale is another one: neither the old nor the one asked for.
    #[test]
    fn a_wrong_scale_after_an_error_is_put_right_too() {
        let mut m = Monitor::new(125, 100, 300);
        m.does = vec![Does::FailsAt(7), Does::Right];
        let refused = m.refuses(150);
        assert!(matches!(refused.why, Why::Failed { code, .. } if code == INVALID_PARAMETER));
        assert_eq!((refused.now, m.percent()), (Some(100), 100));
        assert_eq!(m.sets, [1, -1]);
    }

    /// The fake refuses a call for a source that is no longer the monitor's.
    #[test]
    fn the_old_step_goes_to_the_same_monitor_only() {
        let mut m = Monitor::new(125, 100, 200);
        m.does = vec![Does::Moves, Does::Right];
        let refused = m.refuses(150);
        assert_eq!((refused.why, refused.now), (Why::NoEffect, Some(100)));
        assert_eq!(m.sets, [1, -1]);

        let mut m = Monitor::new(125, 100, 200);
        m.does = vec![Does::Mirrors];
        assert_eq!(m.refuses(150).why, Why::NoEffect);
        assert_eq!(m.sets, [1]);
    }
}

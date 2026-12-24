//! Between Windows' pixels and the core's logical ones. Only arithmetic, so its tests
//! run on every system (`platform/mod.rs` declares this module for them).
//!
//! What Windows documents, for a process aware of each monitor's DPI (the manifest):
//! - every place and size is in the real pixels of the monitors, on one desktop where
//!   the primary monitor is at (0, 0) and the others may be at negative places;
//! - the desktop has no gaps between the monitors and no overlaps
//!   (`DISPLAYCONFIG_SOURCE_MODE`), else Windows moves them "in an undefined manner";
//! - 96 DPI is a scale of 100 %, and a length scales as `MulDiv(n, dpi, 96)`, rounded
//!   to the nearest, a half away from zero.
//!
//! It is silent on where a monitor is in logical pixels when the scales differ: Windows
//! has no such desktop. Dividing each place by a scale would leave gaps or overlaps
//! (right of a monitor 3840 wide at 200 %, one at 100 % would be at 3840, not 1920).
//! So the rule here is Prostir's own: sizes are divided by each output's own scale, and
//! places are found again from which outputs touch, starting from the primary at (0, 0):
//! - an output stays on the side of the neighbour it touches, the best aligned
//!   neighbour first;
//! - its offset along that side is measured on the output whose edge the offset runs
//!   along, with that output's scale;
//! - no two overlap. Sizes change by different factors, so an output's place may be
//!   taken by another one: it then slides along the same side to the nearest room, and
//!   where that side has none, moves straight away from it until there is.
//!
//! So an output stays on its side of at least one neighbour it had, and nearly always
//! against it. The others it touched may be a step away or on another side: with
//! different scales not every contact can be kept, and it takes no closed ring to lose
//! one, only an output against two others. A plain row or column keeps them all.
//!
//! The same walk gives the pixels of a plan in logical pixels, which shifts it so that
//! the primary is at (0, 0). Logical pixels are the coarser ones: a row of outputs
//! taken to pixels and back is as it was, pixels taken to logical ones and back may be
//! off by half a scale; a layout in which an output had to move does not come back.

/// The DPI of a scale of 100 % (`USER_DEFAULT_SCREEN_DPI`).
const NORMAL: u32 = 96;

/// A monitor's DPI as Windows tells it: its scale, 96 being 100 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dpi(u32);

/// A rectangle, in pixels or in logical ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// An output of the desktop: its rectangle in pixels, and its scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    pub px: Rect,
    pub dpi: Dpi,
}

/// An output of a plan: its rectangle in logical pixels, its size in pixels and its
/// scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Planned {
    pub at: Rect,
    pub px: (i32, i32),
    pub dpi: Dpi,
}

impl Dpi {
    pub const NORMAL: Self = Self(NORMAL);

    /// None below 100 %, which Windows does not give.
    pub fn new(dpi: u32) -> Option<Self> {
        (dpi >= NORMAL).then_some(Self(dpi))
    }

    /// The scale in percent, a whole one.
    pub fn percent(self) -> u16 {
        let percent = (u64::from(self.0) * 100 + u64::from(NORMAL) / 2) / u64::from(NORMAL);
        u16::try_from(percent).unwrap_or(u16::MAX)
    }

    /// A length in pixels, in logical ones.
    pub fn to_logical(self, px: i32) -> i32 {
        mul_div(px, NORMAL, self.0)
    }

    /// A length in logical pixels, in pixels.
    pub fn to_pixels(self, logical: i32) -> i32 {
        mul_div(logical, self.0, NORMAL)
    }
}

/// Where `outputs` are in logical pixels, the one at index `primary` at (0, 0).
pub fn to_logical(outputs: &[Output], primary: usize) -> Vec<Rect> {
    let from: Vec<Rect> = outputs.iter().map(|o| o.px).collect();
    let sizes: Vec<(i32, i32)> = outputs
        .iter()
        .map(|o| (o.dpi.to_logical(o.px.w), o.dpi.to_logical(o.px.h)))
        .collect();
    lay_again(&from, &sizes, primary, |i, length| {
        outputs[i].dpi.to_logical(length)
    })
}

/// Where the outputs of a plan go in pixels, the one at index `primary` at (0, 0)
/// wherever the plan has it.
pub fn to_pixels(plan: &[Planned], primary: usize) -> Vec<Rect> {
    let from: Vec<Rect> = plan.iter().map(|p| p.at).collect();
    let sizes: Vec<(i32, i32)> = plan.iter().map(|p| p.px).collect();
    lay_again(&from, &sizes, primary, |i, length| {
        plan[i].dpi.to_pixels(length)
    })
}

/// The logical pixel that holds pixel (`x`, `y`) of `output`, which is at `logical`;
/// none for a pixel off it.
pub fn logical_point(output: &Output, logical: Rect, x: i32, y: i32) -> Option<(i32, i32)> {
    // Rounded down: the last pixel would else be on the next output.
    let along = |at: i32, from: i32, len: i32, to: i32, to_len: i32| {
        let off = i64::from(at) - i64::from(from);
        if !(0..i64::from(len)).contains(&off) {
            return None;
        }
        let whole = off * i64::from(NORMAL) / i64::from(output.dpi.0);
        let last = i64::from(to_len.max(1)) - 1;
        Some(fit(i64::from(to) + whole.min(last)))
    };
    let px = output.px;
    Some((
        along(x, px.x, px.w, logical.x, logical.w)?,
        along(y, px.y, px.h, logical.y, logical.h)?,
    ))
}

/// The pixel of `output`, which is at `logical`, at a point of the desktop in logical
/// pixels; the nearest one on it for a point off it.
pub fn pixel_point(output: &Output, logical: Rect, x: f64, y: f64) -> (i32, i32) {
    let along = |at: f64, from: i32, to: i32, len: i32| {
        let off = (at - f64::from(from)) * f64::from(output.dpi.0) / f64::from(NORMAL);
        let last = f64::from(len.max(1)) - 1.0;
        // What is no number at all counts as the start (`as` makes it 0).
        to.saturating_add(off.floor().clamp(0.0, last) as i32)
    };
    let px = output.px;
    (
        along(x, logical.x, px.x, px.w),
        along(y, logical.y, px.y, px.h),
    )
}

/// `n * by / of`, rounded as Windows' `MulDiv` does: to the nearest, a half away from
/// zero. What does not fit is the nearest that does.
fn mul_div(n: i32, by: u32, of: u32) -> i32 {
    let (n, of) = (i64::from(n) * i64::from(by), i64::from(of.max(1)));
    let half = if n < 0 { -(of / 2) } else { of / 2 };
    fit((n + half) / of)
}

fn fit(n: i64) -> i32 {
    n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// How output `b` touches output `a`.
struct Contact {
    side: Side,
    /// From the start of `a`'s side to the start of `b`'s, along it.
    offset: i32,
    /// Only their corners touch.
    corner: bool,
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl Rect {
    fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn contact(self, b: Self) -> Option<Contact> {
        // How much of the sides they share: none at a corner, below 0 apart.
        let down = self
            .bottom()
            .min(b.bottom())
            .saturating_sub(self.y.max(b.y));
        let across = self.right().min(b.right()).saturating_sub(self.x.max(b.x));
        let beside = |side| Contact {
            side,
            offset: b.y.saturating_sub(self.y),
            corner: down == 0,
        };
        let over = |side| Contact {
            side,
            offset: b.x.saturating_sub(self.x),
            corner: across == 0,
        };
        if down >= 0 && b.x == self.right() {
            Some(beside(Side::Right))
        } else if down >= 0 && b.right() == self.x {
            Some(beside(Side::Left))
        } else if across >= 0 && b.y == self.bottom() {
            Some(over(Side::Below))
        } else if across >= 0 && b.bottom() == self.y {
            Some(over(Side::Above))
        } else {
            None
        }
    }
}

/// How well a place fits an output, the best first; between two of a kind the lower
/// number is better.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// With the output whose picture it shows too.
    Twin,
    /// Where it was against its neighbour, by its offset there.
    Exact(u32),
    /// Slid along that side of the neighbour, by how far.
    Slid(u32),
    /// Pushed away from the neighbour on that side, against another output, by how far.
    Pushed(u32),
    /// At the corner of a neighbour it touched only there, by its offset.
    Corner(u32),
    /// Pushed away from that corner, by how far.
    CornerPushed(u32),
}

/// The layout `from` again with other `sizes`, as the module says; `length` converts a
/// length along the side of output `i`.
fn lay_again(
    from: &[Rect],
    sizes: &[(i32, i32)],
    primary: usize,
    length: impl Fn(usize, i32) -> i32,
) -> Vec<Rect> {
    let mut placed: Vec<Option<Rect>> = vec![None; from.len()];
    let at = |i: usize, x, y| {
        let (w, h) = sizes[i];
        Rect { x, y, w, h }
    };
    // Output `b` against the placed `a`, which is at `to` now, whatever is in the way.
    let against = |a: usize, to: Rect, b: usize, touch: &Contact| {
        let (a_len, b_len, to_a, to_b) = match touch.side {
            Side::Left | Side::Right => (from[a].h, from[b].h, to.h, sizes[b].1),
            Side::Above | Side::Below => (from[a].w, from[b].w, to.w, sizes[b].0),
        };
        // Along `a`'s edge, or along `b`'s where it starts before `a`; from corner to
        // corner it is the whole edge, however that was rounded.
        let offset = if touch.offset == a_len {
            to_a
        } else if touch.offset == -b_len {
            -to_b
        } else if touch.offset >= 0 {
            length(a, touch.offset).min(to_a)
        } else {
            length(b, touch.offset).max(-to_b)
        };
        let (x, y) = match touch.side {
            Side::Right => (to.right(), to.y.saturating_add(offset)),
            Side::Left => (to.x.saturating_sub(sizes[b].0), to.y.saturating_add(offset)),
            Side::Below => (to.x.saturating_add(offset), to.bottom()),
            Side::Above => (to.x.saturating_add(offset), to.y.saturating_sub(sizes[b].1)),
        };
        at(b, x, y)
    };
    if primary < from.len() {
        placed[primary] = Some(at(primary, 0, 0));
    }
    while let Some(first) = placed.iter().position(Option::is_none) {
        let taken: Vec<Rect> = placed.iter().copied().flatten().collect();
        let mut best: Option<((Fit, usize, usize), Rect)> = None;
        for b in (0..from.len()).filter(|&b| placed[b].is_none()) {
            for (a, to) in placed.iter().enumerate() {
                let Some(to) = *to else { continue };
                let (fit, rect) = if from[a] == from[b] && sizes[a] == sizes[b] {
                    (Fit::Twin, to)
                } else if let Some(touch) = from[a].contact(from[b]) {
                    let Some(found) = room(against(a, to, b, &touch), to, &touch, &taken) else {
                        continue;
                    };
                    found
                } else {
                    continue;
                };
                let rank = (fit, a, b);
                if best.as_ref().is_none_or(|(least, _)| rank < *least) {
                    best = Some((rank, rect));
                }
            }
        }
        let (b, rect) = best.map_or_else(
            || {
                // It touches none of them: right of them all.
                let last = taken.iter().max_by_key(|p| p.right());
                let (x, y) = last.map_or((0, 0), |p| (p.right(), p.y));
                (first, at(first, x, y))
            },
            |((_, _, b), rect)| (b, rect),
        );
        placed[b] = Some(rect);
    }
    placed.into_iter().flatten().collect()
}

/// The free place nearest to `wanted` on the same side of the neighbour at `to`, with
/// the outputs of `taken` in the way.
fn room(wanted: Rect, to: Rect, touch: &Contact, taken: &[Rect]) -> Option<(Fit, Rect)> {
    let free = |r: &Rect| !taken.iter().any(|p| p.overlaps(*r));
    let offset = touch.offset.unsigned_abs();
    if free(&wanted) {
        let fit = if touch.corner {
            Fit::Corner(offset)
        } else {
            Fit::Exact(offset)
        };
        return Some((fit, wanted));
    }
    let beside = matches!(touch.side, Side::Left | Side::Right);
    let far = |r: &Rect| {
        r.x.abs_diff(wanted.x)
            .saturating_add(r.y.abs_diff(wanted.y))
    };
    if !touch.corner {
        // Against the start or the end of what is in the way, still along the edge.
        let slid = taken
            .iter()
            .flat_map(|p| {
                let (before, after) = if beside {
                    (p.y.saturating_sub(wanted.h), p.bottom())
                } else {
                    (p.x.saturating_sub(wanted.w), p.right())
                };
                [before, after].map(|start| {
                    if beside {
                        Rect { y: start, ..wanted }
                    } else {
                        Rect { x: start, ..wanted }
                    }
                })
            })
            .filter(|r| {
                if beside {
                    r.y < to.bottom() && to.y < r.bottom()
                } else {
                    r.x < to.right() && to.x < r.right()
                }
            })
            .filter(free)
            .min_by_key(far);
        if let Some(r) = slid {
            return Some((Fit::Slid(far(&r)), r));
        }
    }
    let pushed = taken
        .iter()
        .map(|p| match touch.side {
            Side::Right => Rect {
                x: p.right(),
                ..wanted
            },
            Side::Left => Rect {
                x: p.x.saturating_sub(wanted.w),
                ..wanted
            },
            Side::Below => Rect {
                y: p.bottom(),
                ..wanted
            },
            Side::Above => Rect {
                y: p.y.saturating_sub(wanted.h),
                ..wanted
            },
        })
        .filter(|r| match touch.side {
            Side::Right => r.x > wanted.x,
            Side::Left => r.x < wanted.x,
            Side::Below => r.y > wanted.y,
            Side::Above => r.y < wanted.y,
        })
        .filter(free)
        .min_by_key(far)?;
    let fit = if touch.corner {
        Fit::CornerPushed(far(&pushed))
    } else {
        Fit::Pushed(far(&pushed))
    };
    Some((fit, pushed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{VirtualSpec, scale_of};
    use crate::screen::ScreenId;

    const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    fn dpi(percent: u32) -> Dpi {
        Dpi::new(NORMAL * percent / 100).unwrap()
    }

    fn output(x: i32, y: i32, w: i32, h: i32, percent: u32) -> Output {
        Output {
            px: rect(x, y, w, h),
            dpi: dpi(percent),
        }
    }

    /// The plan that has `outputs` where `logical` says.
    fn plan(outputs: &[Output], logical: &[Rect]) -> Vec<Planned> {
        outputs
            .iter()
            .zip(logical)
            .map(|(o, &at)| Planned {
                at,
                px: (o.px.w, o.px.h),
                dpi: o.dpi,
            })
            .collect()
    }

    /// Whether two rectangles share area.
    fn overlap(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    /// Whether two rectangles touch, at a corner too.
    fn touch(a: Rect, b: Rect) -> bool {
        !overlap(a, b)
            && a.x <= b.x + b.w
            && b.x <= a.x + a.w
            && a.y <= b.y + b.h
            && b.y <= a.y + a.h
    }

    fn assert_a_desktop(rects: &[Rect], primary: usize, what: &str) {
        assert_eq!((rects[primary].x, rects[primary].y), (0, 0), "{what}");
        for (i, a) in rects.iter().enumerate() {
            let others = || rects.iter().enumerate().filter(|(j, _)| *j != i);
            assert!(!others().any(|(_, b)| overlap(*a, *b)), "{what}: {rects:?}");
            assert!(
                rects.len() == 1 || others().any(|(_, b)| touch(*a, *b)),
                "{what}: {rects:?}"
            );
        }
    }

    #[test]
    fn dpi_is_the_scale() {
        for (of, percent) in [(96, 100), (120, 125), (144, 150), (168, 175), (192, 200)] {
            assert_eq!(Dpi::new(of).unwrap().percent(), percent);
        }
        // A custom scale of 110 % is 105.6 DPI, given as a whole number.
        assert_eq!(Dpi::new(106).unwrap().percent(), 110);
        assert_eq!(Dpi::new(480).unwrap().percent(), 500);
        assert_eq!(Dpi::new(0), None);
        assert_eq!(Dpi::new(95), None);
        assert_eq!(Dpi::new(96), Some(Dpi::NORMAL));
    }

    /// `MulDiv`: to the nearest, "a positive half integer is rounded up, a negative half
    /// integer is rounded down".
    #[test]
    fn lengths_round_as_muldiv() {
        assert_eq!(dpi(200).to_logical(3), 2);
        assert_eq!(dpi(200).to_logical(-3), -2);
        assert_eq!(dpi(200).to_logical(-1), -1);
        assert_eq!(dpi(150).to_pixels(1), 2);
        assert_eq!(dpi(150).to_pixels(-1), -2);
        assert_eq!(dpi(150).to_pixels(-3), -5);
        assert_eq!(dpi(125).to_pixels(50), 63);
        assert_eq!(dpi(150).to_logical(2560), 1707);
        assert_eq!(dpi(175).to_logical(1920), 1097);
        assert_eq!(dpi(175).to_logical(1080), 617);
        assert_eq!(dpi(100).to_logical(-1234), -1234);
        // Nothing overflows.
        assert_eq!(dpi(200).to_pixels(i32::MAX), i32::MAX);
        assert_eq!(dpi(200).to_pixels(i32::MIN), i32::MIN);
    }

    /// The size the core plans a monitor of ours at, and the scale it reads back.
    #[test]
    fn sizes_are_those_the_core_expects() {
        for scale in [100u16, 125, 150, 175, 200] {
            for (w, h) in [(1920, 1080), (2560, 1440), (3840, 2160), (936, 1664)] {
                let spec = VirtualSpec {
                    id: ScreenId::saved(1),
                    number: 1,
                    w,
                    h,
                    scale,
                    refresh: 60,
                };
                let out = output(0, 0, w as i32, h as i32, u32::from(scale));
                let at = to_logical(&[out], 0)[0];
                assert_eq!((at.w, at.h), spec.logical(), "{spec}");
                assert_eq!(scale_of((w, h), (at.w, at.h)), Some(scale), "{spec}");
            }
        }
    }

    /// At 100 % both desktops are the same one, negative places too.
    #[test]
    fn at_100_percent_nothing_changes() {
        let outputs = [
            output(-1920, -200, 1920, 1080, 100),
            output(0, 0, 2560, 1440, 100),
            output(2560, 300, 1080, 1920, 100),
            output(400, -1080, 1920, 1080, 100),
        ];
        let px: Vec<Rect> = outputs.iter().map(|o| o.px).collect();
        let logical = to_logical(&outputs, 1);
        assert_eq!(logical, px);
        assert_eq!(to_pixels(&plan(&outputs, &logical), 1), px);
    }

    /// A 4K primary at 200 % with monitors at 100 % on both sides and one at 150 %
    /// above: each touches it as before.
    #[test]
    fn different_scales_leave_no_gaps() {
        let outputs = [
            output(0, 0, 3840, 2160, 200),
            output(3840, 0, 1920, 1080, 100),
            output(-1920, 1080, 1920, 1080, 100),
            output(960, -1440, 2560, 1440, 150),
        ];
        let logical = to_logical(&outputs, 0);
        assert_eq!(
            logical,
            [
                rect(0, 0, 1920, 1080),
                rect(1920, 0, 1920, 1080),
                rect(-1920, 540, 1920, 1080),
                rect(480, -960, 1707, 960),
            ]
        );
        let px: Vec<Rect> = outputs.iter().map(|o| o.px).collect();
        assert_eq!(to_pixels(&plan(&outputs, &logical), 0), px);
    }

    /// An offset upwards runs along the edge of the output that sticks out.
    #[test]
    fn an_offset_is_measured_on_the_edge_it_runs_along() {
        // The neighbour, at 200 %, starts 400 of its own pixels above the primary.
        let outputs = [
            output(0, 0, 1920, 1080, 100),
            output(1920, -400, 3840, 2160, 200),
        ];
        assert_eq!(to_logical(&outputs, 0)[1], rect(1920, -200, 1920, 1080));
        // 400 pixels below the top of a primary at 200 %.
        let outputs = [
            output(0, 0, 3840, 2160, 200),
            output(3840, 400, 1920, 1080, 100),
        ];
        assert_eq!(to_logical(&outputs, 0)[1], rect(1920, 200, 1920, 1080));
    }

    /// The best aligned neighbour decides, so a block of four with one dense monitor
    /// does not end up on itself: the lower right one goes under its own column.
    #[test]
    fn a_block_with_one_dense_monitor_does_not_overlap() {
        let outputs = [
            output(0, 0, 3840, 2160, 200),
            output(3840, 1080, 1920, 1080, 100),
            output(3840, 0, 1920, 1080, 100),
            output(0, 2160, 1920, 1080, 100),
        ];
        assert_eq!(
            to_logical(&outputs, 0),
            [
                rect(0, 0, 1920, 1080),
                rect(1920, 1080, 1920, 1080),
                rect(1920, 0, 1920, 1080),
                rect(0, 1080, 1920, 1080),
            ]
        );
    }

    /// Its exact place taken, an output slides along the side it is on: right of the
    /// upper monitor still, only higher, and not beside the primary it never touched.
    #[test]
    fn an_output_slides_along_its_side_to_where_there_is_room() {
        let outputs = [
            output(0, 0, 3840, 2160, 150),
            output(0, -2160, 3840, 2160, 200),
            output(3840, -2160, 2560, 1440, 100),
        ];
        assert_eq!(
            to_logical(&outputs, 0),
            [
                rect(0, 0, 2560, 1440),
                rect(0, -1080, 1920, 1080),
                rect(1920, -1440, 2560, 1440),
            ]
        );
        // The last one stays left of the primary and under the monitor above it.
        let outputs = [
            output(0, 0, 3840, 2160, 200),
            output(3840, 0, 1920, 1080, 125),
            output(-2560, 0, 2560, 1440, 150),
            output(-1920, 1440, 1920, 1080, 100),
        ];
        assert_eq!(
            to_logical(&outputs, 0),
            [
                rect(0, 0, 1920, 1080),
                rect(1920, 0, 1536, 864),
                rect(-1707, 0, 1707, 960),
                rect(-1920, 960, 1920, 1080),
            ]
        );
    }

    /// A plan is given with its own origin: the primary goes to (0, 0) all the same,
    /// and the others with it, to negative places too.
    #[test]
    fn the_desktop_shifts_to_the_primary() {
        let sizes = [
            output(0, 0, 1920, 1080, 100),
            output(0, 0, 3840, 2160, 200),
            output(0, 0, 2560, 1440, 100),
        ];
        let logical = [
            rect(0, 0, 1920, 1080),
            rect(1920, 0, 1920, 1080),
            rect(3840, 0, 2560, 1440),
        ];
        assert_eq!(
            to_pixels(&plan(&sizes, &logical), 1),
            [
                rect(-1920, 0, 1920, 1080),
                rect(0, 0, 3840, 2160),
                rect(3840, 0, 2560, 1440),
            ]
        );
    }

    /// Two monitors showing the same picture are one place.
    #[test]
    fn mirrored_outputs_stay_together() {
        let outputs = [
            output(0, 0, 1920, 1080, 125),
            output(1920, 0, 1920, 1080, 100),
            output(1920, 0, 1920, 1080, 100),
        ];
        let logical = to_logical(&outputs, 0);
        assert_eq!(logical[1], rect(1536, 0, 1920, 1080));
        assert_eq!(logical[2], logical[1]);
    }

    /// A twin goes before any contact, one as exact too: the primary and its clone here
    /// are also right below the first one.
    #[test]
    fn a_mirrored_output_goes_to_its_twin_before_any_neighbour() {
        let outputs = [
            output(0, 0, 2560, 1440, 200),
            output(-2560, 0, 2560, 1440, 150),
            output(-2560, 1440, 2560, 1440, 300),
            output(0, 1440, 768, 1366, 200),
            output(0, 1440, 768, 1366, 200),
        ];
        let logical = to_logical(&outputs, 3);
        assert_eq!(logical[3], rect(0, 0, 384, 683));
        assert_eq!(logical[4], logical[3]);
    }

    /// Caught while the desktop changes, outputs may not touch: they still get places
    /// that do not overlap.
    #[test]
    fn an_output_that_touches_none_goes_beside_the_others() {
        let outputs = [
            output(0, 0, 1920, 1080, 100),
            output(9000, 9000, 1920, 1080, 100),
        ];
        let logical = to_logical(&outputs, 0);
        assert_a_desktop(&logical, 0, "apart");
        assert_eq!(to_logical(&[], 0), []);
    }

    #[test]
    fn a_pixel_is_in_the_logical_pixel_that_holds_it() {
        let out = output(-3840, 100, 3840, 2160, 200);
        let at = rect(-1920, 50, 1920, 1080);
        assert_eq!(logical_point(&out, at, -3840, 100), Some((-1920, 50)));
        assert_eq!(logical_point(&out, at, -3839, 101), Some((-1920, 50)));
        assert_eq!(logical_point(&out, at, -1, 2259), Some((-1, 1129)));
        assert_eq!(logical_point(&out, at, 0, 100), None);
        assert_eq!(logical_point(&out, at, -3841, 100), None);
        assert_eq!(logical_point(&out, at, -1, 2260), None);
    }

    #[test]
    fn a_logical_point_is_a_pixel_of_its_output() {
        let out = output(3840, -100, 2560, 1440, 150);
        let at = rect(1920, -67, 1707, 960);
        assert_eq!(pixel_point(&out, at, 1920.0, -67.0), (3840, -100));
        assert_eq!(pixel_point(&out, at, 1922.0, -65.0), (3843, -97));
        // Between two logical pixels, a finer pixel.
        assert_eq!(pixel_point(&out, at, 1922.5, -65.0), (3843, -97));
        assert_eq!(pixel_point(&out, at, 1922.7, -65.0), (3844, -97));
        // The far edge, and off it: the last pixel.
        assert_eq!(pixel_point(&out, at, 3627.0, 893.0), (6399, 1339));
        assert_eq!(pixel_point(&out, at, 1e12, -1e12), (6399, -100));
        assert_eq!(pixel_point(&out, at, f64::NAN, f64::NAN), (3840, -100));
    }

    /// Numbers for the property tests, the same in every run.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, n: i32) -> i32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % u64::try_from(n).unwrap()) as i32
        }

        fn output(&mut self, percents: &[u32]) -> Output {
            let sizes = [(1920, 1080), (2560, 1440), (3840, 2160), (1366, 768)];
            let (w, h) = sizes[self.below(4) as usize];
            let (w, h) = if self.below(4) == 0 { (h, w) } else { (w, h) };
            let percent = percents[self.below(percents.len() as i32) as usize];
            output(0, 0, w, h, percent)
        }

        /// A desktop as Windows allows it: every output touches one before it along an
        /// edge, and none overlap.
        fn desktop(&mut self, percents: &[u32]) -> Vec<Output> {
            let mut all = vec![self.output(percents)];
            let count = 1 + self.below(6) as usize;
            while all.len() < count {
                let mut new = self.output(percents);
                let to = all[self.below(all.len() as i32) as usize].px;
                let (w, h) = (new.px.w, new.px.h);
                // Often in line with it, as people place them.
                let (along_x, along_y) = if self.below(3) == 0 {
                    (to.x, to.y)
                } else {
                    (
                        to.x - w + 1 + self.below(to.w + w - 1),
                        to.y - h + 1 + self.below(to.h + h - 1),
                    )
                };
                (new.px.x, new.px.y) = match self.below(4) {
                    0 => (to.x + to.w, along_y),
                    1 => (to.x - w, along_y),
                    2 => (along_x, to.y + to.h),
                    _ => (along_x, to.y - h),
                };
                if !all.iter().any(|o| overlap(o.px, new.px)) {
                    all.push(new);
                }
            }
            all
        }
    }

    const PERCENTS: [u32; 7] = [100, 125, 150, 175, 200, 250, 300];

    /// Any desktop with any scales, both ways: the primary at (0, 0), no overlaps, no
    /// output left alone, sizes by the scale.
    #[test]
    fn any_desktop_stays_a_desktop() {
        let mut numbers = Numbers(1);
        for round in 0..3000 {
            let outputs = numbers.desktop(&PERCENTS);
            let primary = numbers.below(outputs.len() as i32) as usize;
            let logical = to_logical(&outputs, primary);
            assert_a_desktop(&logical, primary, &format!("{round}: {outputs:?}"));
            for (o, l) in outputs.iter().zip(&logical) {
                assert_eq!(l.w, o.dpi.to_logical(o.px.w));
                assert_eq!(l.h, o.dpi.to_logical(o.px.h));
            }
            let px = to_pixels(&plan(&outputs, &logical), primary);
            assert_a_desktop(&px, primary, &format!("{round} back: {outputs:?}"));
            for (o, p) in outputs.iter().zip(&px) {
                assert_eq!((p.w, p.h), (o.px.w, o.px.h));
            }
        }
    }

    /// Whether `b` is on a side of `a` along an edge, and which: right, left, below,
    /// above.
    fn edges(a: Rect, b: Rect) -> [bool; 4] {
        let rows = a.y < b.y + b.h && b.y < a.y + a.h;
        let columns = a.x < b.x + b.w && b.x < a.x + a.w;
        [
            rows && b.x == a.x + a.w,
            rows && b.x + b.w == a.x,
            columns && b.y == a.y + a.h,
            columns && b.y + b.h == a.y,
        ]
    }

    /// Whether `b` is wholly on each of those sides of `a`, touching it or not.
    fn sides(a: Rect, b: Rect) -> [bool; 4] {
        [
            b.x >= a.x + a.w,
            b.x + b.w <= a.x,
            b.y >= a.y + a.h,
            b.y + b.h <= a.y,
        ]
    }

    /// How many outputs of the layout `from` had a neighbour, and how many of them touch
    /// none of theirs in the layout `to`. Each must be on its side of one of them.
    fn lost(from: &[Rect], to: &[Rect]) -> (u32, u32) {
        let (mut all, mut apart) = (0, 0);
        for b in 0..from.len() {
            // For each side of a neighbour it was on: on it still, and touching it.
            let mut kept = Vec::new();
            for a in (0..from.len()).filter(|&a| a != b) {
                let (on, touches) = (sides(to[a], to[b]), edges(to[a], to[b]));
                let was = edges(from[a], from[b]);
                kept.extend((0..4).filter(|&s| was[s]).map(|s| (on[s], touches[s])));
            }
            if kept.is_empty() {
                continue;
            }
            assert!(kept.iter().any(|(on, _)| *on), "{b} of {from:?} in {to:?}");
            all += 1;
            apart += u32::from(!kept.iter().any(|(_, touches)| *touches));
        }
        (all, apart)
    }

    /// Both ways every output keeps its side of a monitor it was against, and nearly
    /// every one still touches it there.
    #[test]
    fn outputs_keep_their_sides_and_neighbours() {
        let mut numbers = Numbers(5);
        let (mut all, mut apart) = (0, 0);
        for _ in 0..5000 {
            let outputs = numbers.desktop(&PERCENTS);
            let primary = numbers.below(outputs.len() as i32) as usize;
            let px: Vec<Rect> = outputs.iter().map(|o| o.px).collect();
            let logical = to_logical(&outputs, primary);
            let back = to_pixels(&plan(&outputs, &logical), primary);
            for (had, lost) in [lost(&px, &logical), lost(&logical, &back)] {
                all += had;
                apart += lost;
            }
        }
        assert!(apart * 100 < all, "{apart} of {all} touch no old neighbour");
    }

    /// The same with outputs that show the picture of another one: they stay with it,
    /// both ways, and the rest is a desktop as without them.
    #[test]
    fn any_desktop_with_mirrored_outputs_stays_one() {
        let mut numbers = Numbers(6);
        for round in 0..5000 {
            let mut outputs = numbers.desktop(&PERCENTS);
            for _ in 0..=numbers.below(3) {
                let twin = outputs[numbers.below(outputs.len() as i32) as usize];
                outputs.insert(numbers.below(outputs.len() as i32 + 1) as usize, twin);
            }
            let primary = numbers.below(outputs.len() as i32) as usize;
            let px: Vec<Rect> = outputs.iter().map(|o| o.px).collect();
            let logical = to_logical(&outputs, primary);
            let back = to_pixels(&plan(&outputs, &logical), primary);
            for (from, to) in [(&px, &logical), (&logical, &back)] {
                let what = format!("{round}: {from:?}");
                let mut once: Vec<usize> = Vec::new();
                for i in 0..from.len() {
                    match once.iter().find(|&&j| from[j] == from[i]) {
                        Some(&j) => assert_eq!(to[i], to[j], "{what}"),
                        None => once.push(i),
                    }
                }
                let first = once.iter().position(|&i| from[i] == from[primary]);
                let of = |all: &[Rect]| -> Vec<Rect> { once.iter().map(|&i| all[i]).collect() };
                assert_a_desktop(&of(to), first.unwrap(), &what);
                lost(&of(from), &of(to));
            }
        }
    }

    /// With every scale at 100 % only the shift is left, whatever the shape.
    #[test]
    fn any_desktop_at_100_percent_only_shifts() {
        let mut numbers = Numbers(2);
        for _ in 0..3000 {
            let outputs = numbers.desktop(&[100]);
            let primary = numbers.below(outputs.len() as i32) as usize;
            let o = outputs[primary].px;
            let shifted: Vec<Rect> = outputs
                .iter()
                .map(|r| rect(r.px.x - o.x, r.px.y - o.y, r.px.w, r.px.h))
                .collect();
            assert_eq!(to_logical(&outputs, primary), shifted);
            assert_eq!(to_pixels(&plan(&outputs, &shifted), primary), shifted);
        }
    }

    /// A row in logical pixels, with any steps and scales, comes back from pixels as it
    /// was: a layout Prostir made reads as the layout it asked for.
    #[test]
    fn a_row_comes_back_from_pixels_as_it_was() {
        let mut numbers = Numbers(3);
        for _ in 0..3000 {
            let mut outputs: Vec<Output> = Vec::new();
            let mut logical: Vec<Rect> = Vec::new();
            for _ in 0..=numbers.below(6) {
                let o = numbers.output(&PERCENTS);
                let (w, h) = (o.dpi.to_logical(o.px.w), o.dpi.to_logical(o.px.h));
                let at = logical.last().map_or_else(
                    || rect(0, 0, w, h),
                    |last| {
                        // At least 100 logical pixels shared with the one before.
                        let y = last.y - h + 100 + numbers.below(last.h + h - 200);
                        rect(last.x + last.w, y, w, h)
                    },
                );
                outputs.push(o);
                logical.push(at);
            }
            let primary = numbers.below(outputs.len() as i32) as usize;
            let o = logical[primary];
            for r in &mut logical {
                (r.x, r.y) = (r.x - o.x, r.y - o.y);
            }
            let px = to_pixels(&plan(&outputs, &logical), primary);
            for (out, px) in outputs.iter_mut().zip(px) {
                out.px = px;
            }
            assert_eq!(to_logical(&outputs, primary), logical);
        }
    }

    /// Every pixel of an output is in it on the logical desktop, and the corner of that
    /// logical pixel is less than a logical pixel away.
    #[test]
    fn points_stay_on_their_output() {
        let mut numbers = Numbers(4);
        for _ in 0..3000 {
            let outputs = numbers.desktop(&PERCENTS);
            let logical = to_logical(&outputs, 0);
            for (o, l) in outputs.iter().zip(logical) {
                let (x, y) = (
                    o.px.x + numbers.below(o.px.w),
                    o.px.y + numbers.below(o.px.h),
                );
                let (lx, ly) = logical_point(o, l, x, y).unwrap();
                assert!(lx >= l.x && lx < l.x + l.w && ly >= l.y && ly < l.y + l.h);
                let (bx, by) = pixel_point(o, l, f64::from(lx), f64::from(ly));
                let one = o.dpi.to_pixels(1) + 1;
                assert!((x - bx).abs() <= one && (y - by).abs() <= one);
            }
        }
    }
}

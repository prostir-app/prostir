//! Where the outputs go on the desktop: the plan laid out, the primary monitor kept
//! where it is wanted.

use super::*;
use crate::platform::scale_of;

impl Worker {
    /// Takes a scale given to a monitor in the desktop's own settings (KDE's display
    /// settings, say): the monitor is that scale from now on, its output as it is, and
    /// the control loop hears of it. The scale is what the platform knows already
    /// ([`Output::desk_scale`]: KWin's events, nothing asked), looked at on every tick.
    /// Taken only when seen on two ticks in a row, and only away from the scale the
    /// output was made with after it was seen at that one: a scale Prostir could not
    /// set is never taken for the person's choice. Nor is any while Prostir still has a
    /// scale to give the monitor: the desktop may give it late, or be left at another by
    /// a layout that failed.
    pub(super) fn check_scales(&mut self) {
        let due: Vec<ScreenId> = self.scales_due().iter().map(|r| r.id).collect();
        let mut taken = std::mem::take(&mut self.scales_taken);
        taken.clear();
        for (id, slot) in &mut self.slots {
            let Made::Monitor { spec, .. } = &slot.made else {
                continue;
            };
            if due.contains(id) {
                slot.seen_own = false;
                slot.scale_seen = None;
                continue;
            }
            let seen = slot
                .output
                .as_ref()
                .filter(|o| matches!(o.health(), OutputHealth::Live))
                .and_then(|o| o.desk_scale());
            let Some(seen) = seen else {
                slot.scale_seen = None;
                continue;
            };
            if seen == spec.percent() {
                slot.seen_own = true;
                slot.scale_seen = None;
                continue;
            }
            if slot.seen_own && slot.scale_seen == Some(seen) {
                taken.push((*id, seen));
            }
            slot.scale_seen = Some(seen);
        }
        for &(id, percent) in &taken {
            self.take_scale(id, percent);
        }
        self.scales_taken = taken;
    }

    /// Monitor `id` stands at `percent` on the desktop from now on, unless the desktop
    /// does not give its size that scale (then it is left alone, said once).
    fn take_scale(&mut self, id: ScreenId, percent: u16) {
        let allowed = self.desktop.caps().scales.allows(percent);
        let Some(slot) = self.slots.get_mut(&id) else {
            return;
        };
        let Made::Monitor { spec, .. } = &mut slot.made else {
            return;
        };
        let old = spec.percent();
        let scale = f64::from(percent) / 100.0;
        if !allowed || !(0.5..=4.0).contains(&scale) {
            warn!(
                "{}: scale {percent} % given on the desktop is not one Prostir gives it: left as it is",
                slot.name
            );
            // Not again until it was back at its own.
            slot.seen_own = false;
            slot.scale_seen = None;
            return;
        }
        info!(
            "{}: scale {percent} % given on the desktop, taken",
            slot.name
        );
        spec.scale = scale;
        slot.scale_seen = None;
        if let Some(output) = &slot.output {
            output.scale_taken(percent);
        }
        // What the control loop wants follows at once, and so does what it sends until
        // it heard of the scale: its output is not made anew at the old one.
        self.rescaled.insert(id, (old, percent));
        if let Some(w) = &mut self.wanted {
            follow_rescaled(&mut self.rescaled, w);
        }
        self.layout_due = true;
        self.done(Done::Rescaled { id, percent });
    }

    /// The monitors whose scale is to change in place with the next layout: all those
    /// due, but while there are scales to try alone (see [`Worker::place_apart`]), the
    /// first of those only.
    pub(super) fn rescales(&self) -> Vec<Rescale> {
        let mut rescales = self.scales_due();
        if let Some(at) = rescales.iter().position(|r| self.is_tried_alone(r)) {
            rescales = vec![rescales.swap_remove(at)];
        }
        rescales
    }

    /// The monitors whose scale is still to change in place: made at another scale than
    /// wanted now, the same size and number, on a desktop that changes scales in place,
    /// and not at a scale the desktop refused.
    fn scales_due(&self) -> Vec<Rescale> {
        let Some(wanted) = &self.wanted else {
            return Vec::new();
        };
        if !self.desktop.caps().scales_in_place {
            return Vec::new();
        }
        self.slots
            .iter()
            .filter_map(|(id, slot)| {
                let Made::Monitor { spec, .. } = &slot.made else {
                    return None;
                };
                let key = slot.key()?;
                let (_, w) = wanted.screens.iter().find(|(i, _)| i == id)?;
                let What::Monitor { spec: to, .. } = &w.what else {
                    return None;
                };
                let (from, to_percent) = (spec.percent(), to.percent());
                if !slot.made.is_but_scale(&w.what)
                    || from == to_percent
                    || self.scale_refused.get(id) == Some(&to_percent)
                {
                    return None;
                }
                Some(Rescale {
                    id: *id,
                    key: key.clone(),
                    from,
                    to: to_percent,
                    size: logical_at((spec.width, spec.height), to_percent),
                })
            })
            .collect()
    }

    fn is_tried_alone(&self, r: &Rescale) -> bool {
        self.scale_alone.get(&r.id) == Some(&r.to)
    }

    /// Whether the desktop took the last layout but there are scales still to give, one
    /// by one: a layout each, with whatever came for the worker taken in between.
    pub(super) fn scales_left(&self) -> bool {
        !self.layout_waits && Instant::now() >= self.layout_retry.0 && !self.rescales().is_empty()
    }

    /// The output that is to be primary, where it is ours to pick.
    fn primary_key(&self) -> Option<OutputKey> {
        if !self.desktop.caps().has_primary {
            return None;
        }
        match self.wanted.as_ref()?.layout.primary.as_ref()? {
            Primary::Screen(id) => self.slots.get(id).and_then(Slot::key).cloned(),
            Primary::Display(key) => Some(key.clone()),
        }
    }

    /// Makes the wanted primary output the primary one, when that changed (one of
    /// ours once it is made; a display of the PC that does not stream is made primary
    /// by the layout).
    pub(super) fn keep_primary_ours(&mut self) {
        let key = self.primary_key();
        if key.is_none() || key == self.primary_made {
            return;
        }
        let ours = self
            .slots
            .values()
            .filter_map(|s| s.output.as_ref())
            .find(|o| Some(o.key()) == key.as_ref());
        match ours {
            Some(output) => {
                self.shared.steps.begin("making the primary output primary");
                output.make_primary();
                self.shared.steps.end();
                self.wallpapers_due = true;
            }
            None if matches!(
                self.wanted.as_ref().and_then(|w| w.layout.primary.as_ref()),
                Some(Primary::Screen(_))
            ) =>
            {
                return;
            }
            None => {}
        }
        self.primary_made = key;
        self.layout_due = true;
    }

    /// Makes sure the desktop's primary output (where the Plasma panel lives) is ours.
    /// Right after outputs come and go (a profile switch) KDE can end up with another.
    pub(super) fn check_primary(&mut self) {
        if self.primary_checked.elapsed() < PRIMARY_EVERY {
            return;
        }
        self.primary_checked = Instant::now();
        if let Some(key) = self.primary_key() {
            self.begin("keeping the primary output ours");
            self.desktop.keep_primary(&key);
        }
    }

    /// Our outputs with their geometry on the desktop.
    pub(super) fn geometries(&self) -> Vec<(OutputKey, Geometry)> {
        let geometries = self.desktop.outputs();
        self.slots
            .values()
            .filter_map(|s| {
                let key = s.key()?;
                Some((key.clone(), *geometries.get(key)?))
            })
            .collect()
    }

    /// Lays the outputs out if anything changed since the last time, once however much
    /// changed. Only outputs the desktop lists already are placed; the others once it
    /// lists them. When the desktop refuses (KScreen stuck, say), the layout stays due
    /// and is tried again after 1, 2, 4... up to 30 s.
    pub(super) fn place(&mut self) {
        if !self.layout_due || Instant::now() < self.layout_retry.0 || self.wanted.is_none() {
            return;
        }
        let placed = self.place_now(true);
        self.end();
        match placed {
            Ok(on_desk) => {
                self.layout_due = self.layout_waits;
                self.layout_retry = (Instant::now(), 0);
                self.done(Done::Placed {
                    on_desk,
                    upto: self.taken,
                });
            }
            Err(e) => {
                let failures = self.layout_retry.1 + 1;
                let wait = Duration::from_secs((1u64 << failures.min(5)).min(30));
                warn!("{e:#}; trying again in {} s", wait.as_secs());
                // Once for each time it starts failing: the headset's map is not the
                // desktop's meanwhile.
                if failures == 1 {
                    self.shared.router.send_all(&HostMsg::Problem {
                        error: ErrorCode::DESKTOP,
                        detail: state::clip(&format!("{e:#}"), state::MAX_DETAIL),
                        display: None,
                    });
                }
                self.layout_retry = (Instant::now() + wait, failures);
            }
        }
    }

    /// The size of the stream of screen `id`: as its encoder says, else as the
    /// monitor was made.
    fn stream_size_of(&self, id: ScreenId) -> Option<(i32, i32)> {
        let (w, h) = self.shared.router.stream_size(id).or_else(|| {
            let spec = self.slots.get(&id)?.made.spec()?;
            Some((spec.width, spec.height))
        })?;
        Some((i32::try_from(w).ok()?, i32::try_from(h).ok()?))
    }

    /// Lays the outputs out on the desktop like they stand in the headset (see
    /// `prostir_layout::desk`): the monitors in the headset's rows, the laptop screen
    /// under the main monitor unless the headset placed it, other real displays next
    /// to it and window panels right of everything. The mouse then crosses screens
    /// where the eyes expect it to. Returns where each output went. With `rescale`,
    /// monitors get the new scales due with it (see [`Worker::rescales`]).
    fn place_now(&mut self, rescale: bool) -> Result<BTreeMap<OutputKey, state::DeskRect>> {
        let Some(wanted) = self.wanted.clone() else {
            return Ok(BTreeMap::new());
        };
        let layout = &wanted.layout;
        // A step of its own: a layout before it counts not for how long it takes.
        self.begin("looking at the outputs");
        let geometries = self.desktop.outputs();
        let mut names: BTreeMap<Out, OutputKey> = self
            .slots
            .iter()
            .filter_map(|(id, s)| Some((Out::Screen(*id), s.key()?.clone())))
            .collect();
        // Other real displays (the laptop panel next to a mirrored external monitor,
        // say) go on the bottom row too, so nothing overlaps the Prostir monitors.
        let mut others: Vec<&OutputKey> = geometries
            .iter()
            .filter(|(name, g)| {
                g.enabled && g.w > 0 && !names.values().any(|n| n == *name) && !g.is_virtual
            })
            .map(|(name, _)| name)
            .collect();
        others.sort();
        for (i, name) in others.into_iter().enumerate() {
            names.insert(Out::Other(i), name.clone());
        }
        // Monitors whose scale changes in place, with this layout: laid out at the
        // size they get. Only those the desktop lists.
        let mut rescales = if rescale { self.rescales() } else { Vec::new() };
        rescales.retain(|r| geometries.contains_key(&r.key));
        // Only outputs the desktop lists: the others once it does.
        let size = |out: Out| {
            let key = names.get(&out)?;
            if let Some(r) = rescales.iter().find(|r| &r.key == key) {
                return Some(r.size);
            }
            let g = geometries.get(key)?;
            Some(desk::Size { w: g.w, h: g.h })
        };
        self.layout_waits = self
            .slots
            .values()
            .any(|s| s.key().is_some_and(|n| !geometries.contains_key(n)));
        let has = |id: &ScreenId| self.slots.get(id).is_some_and(|s| s.output.is_some());
        let rows: Vec<Vec<desk::Entry<ScreenId>>> = layout
            .rows
            .iter()
            .map(|r| {
                r.iter()
                    .filter(|e| has(&e.id) || !layout.physical.contains(&e.id))
                    .copied()
                    .collect::<Vec<_>>()
            })
            .filter(|r| !r.is_empty())
            .collect();
        // Displays of the PC shown here: the laptop's panel first, under the main
        // monitor, unless the headset placed them.
        let streaming_physical: Vec<Out> = layout
            .physical
            .iter()
            .filter(|id| has(id))
            .map(|id| Out::Screen(*id))
            .collect();
        let row_ids: Vec<Vec<Out>> = rows
            .iter()
            .map(|r| r.iter().map(|e| Out::Screen(e.id)).collect())
            .collect();
        // Where the headset has each monitor: the boxes of its own plan, in the pixels
        // of the streams (`Arrange`, see `PROTOCOL.md`).
        let boxes = desk::Boxes::new(
            rows.iter()
                .flatten()
                .filter_map(|e| {
                    let out = Out::Screen(e.id);
                    let on_desk = size(out)?;
                    let (w, h) = self.stream_size_of(e.id).unwrap_or((on_desk.w, on_desk.h));
                    let seen = desk::SeenBox::from_wire(e.center?, e.middle?, desk::Size { w, h });
                    Some((out, seen, on_desk))
                })
                .collect(),
        );
        let fresh = desk::plan(
            &desk::Desk {
                rows: row_ids.clone(),
                main: layout.main.map(Out::Screen),
                under_main: streaming_physical.first().copied(),
                bottom: streaming_physical
                    .iter()
                    .skip(1)
                    .copied()
                    .chain(names.keys().filter(|o| matches!(o, Out::Other(_))).copied())
                    .collect(),
                column: layout
                    .column
                    .iter()
                    .filter(|id| has(id))
                    .map(|id| Out::Screen(*id))
                    .collect(),
            },
            size,
            &boxes,
        );
        // The desktop is laid out here and nowhere else: the headset only shows what
        // comes of it (`desk` in `Displays`). Its plan, sent as boxes, usually comes
        // back as it is (planning a plan gives the plan), but nothing relies on that.
        // In the same rows, a new plan replaces the layout the desktop has only when
        // better by more than a hand's tremor, so a nudge in the headset moves nothing
        // here.
        let plan = if self.applied.0 == row_ids {
            desk::settled(&self.applied.1, &fresh, &boxes)
        } else {
            fresh
        };
        // Every applied change makes KWin reconfigure its outputs, which also cuts the
        // laptop mirror's stream: `place` only sends what actually differs.
        let mut positions: Vec<(OutputKey, i32, i32)> = plan
            .iter()
            .map(|p| (names[&p.id].clone(), p.x, p.y))
            .collect();
        let primary = self.primary_key();
        // A desktop whose primary output is always at (0, 0) moves with it: the whole
        // plan shifts so that it is, the same for the desktop and the headset's map.
        let (dx, dy) = if self.desktop.caps().origin_is_primary {
            let main = primary.clone().or_else(|| {
                geometries
                    .iter()
                    .find(|(_, g)| g.priority == Some(1))
                    .map(|(key, _)| key.clone())
            });
            origin_at(&positions, main.as_ref())
        } else {
            (0, 0)
        };
        for (_, x, y) in &mut positions {
            (*x, *y) = (*x - dx, *y - dy);
        }
        // A step of its own after looking at the outputs.
        self.begin("placing the outputs");
        let scales = rescales.iter().map(|r| (r.key.clone(), r.to)).collect();
        let placed = self.desktop.place(
            &DeskPlan {
                positions,
                primary,
                scales,
            },
            &geometries,
        );
        let refused = match placed {
            Ok(refused) => refused,
            Err(e) if rescales.is_empty() => return Err(e),
            Err(e) => return self.place_apart(&e, &rescales),
        };
        let mut as_planned = true;
        for r in &rescales {
            match refused.iter().find(|no| no.key == r.key) {
                None => self.rescaled_in_place(r),
                Some(no) => {
                    let now = no.now.or_else(|| self.listed_scale(r));
                    if now == Some(r.to) {
                        self.rescaled_in_place(r);
                    } else {
                        self.refused_in_place(r, now, no.why.clone());
                    }
                    as_planned = false;
                }
            }
        }
        if !as_planned {
            // The places were for the sizes asked for: laid out for those there are.
            return self.place_now(false);
        }
        let on_desk = plan
            .iter()
            .map(|p| {
                let rect = state::DeskRect {
                    x: p.x - dx,
                    y: p.y - dy,
                    w: p.w.max(0) as u32,
                    h: p.h.max(0) as u32,
                };
                (names[&p.id].clone(), rect)
            })
            .collect();
        self.applied = (row_ids, plan);
        Ok(on_desk)
    }

    /// The desktop failed (`e`) a layout with the new scales `rescales` and did not say
    /// what of it: laid out again without them. Where it fails that too, the layout
    /// failed whatever the scales, which are asked for again with the next try. Else
    /// each is tried alone, in a layout of its own after this one (see
    /// [`Worker::scales_left`]); one that fails alone is refused, for its own monitor
    /// only. So a failure that passes refuses nothing.
    fn place_apart(
        &mut self,
        e: &anyhow::Error,
        rescales: &[Rescale],
    ) -> Result<BTreeMap<OutputKey, state::DeskRect>> {
        warn!("{e:#}: laying the outputs out without the new scales");
        let listed: Vec<Option<u16>> = self.listed_scales(rescales);
        // Some may have come although the desktop said it failed, or another scale.
        for (r, now) in rescales.iter().zip(&listed) {
            if *now == Some(r.to) {
                self.rescaled_in_place(r);
            } else {
                self.stands_at(r.id, possible(*now).unwrap_or(r.from));
            }
        }
        let placed = self.place_now(false)?;
        for (r, now) in rescales.iter().zip(listed) {
            if now == Some(r.to) {
                continue;
            }
            if self.is_tried_alone(r) {
                self.refused_in_place(r, now, None);
            } else {
                self.scale_alone.insert(r.id, r.to);
            }
        }
        Ok(placed)
    }

    /// The scale of each monitor of `rescales` now, by the size the desktop lists it at;
    /// none where it does not answer.
    fn listed_scales(&self, rescales: &[Rescale]) -> Vec<Option<u16>> {
        self.begin("looking at the outputs");
        let listed = self.desktop.outputs();
        let scale = |r: &Rescale| {
            let spec = self.slots.get(&r.id)?.made.spec()?;
            let g = listed.get(&r.key)?;
            scale_of((spec.width, spec.height), (g.w, g.h))
        };
        rescales.iter().map(scale).collect()
    }

    fn listed_scale(&self, r: &Rescale) -> Option<u16> {
        self.listed_scales(std::slice::from_ref(r)).pop()?
    }

    /// Monitor `r` has its new scale.
    fn rescaled_in_place(&mut self, r: &Rescale) {
        info!("{}: {} % in place (was {} %)", r.key, r.to, r.from);
        self.scale_alone.remove(&r.id);
        self.stands_at(r.id, r.to);
    }

    /// The desktop did not give monitor `r` its new scale, for the reason `why` where it
    /// has one for the person: the monitor stands at `now`, else, where the desktop does
    /// not say, at the one it had as far as is known. The control loop hears of it, and
    /// the scale is not asked for again while it is the one wanted.
    fn refused_in_place(&mut self, r: &Rescale, now: Option<u16>, why: Option<String>) {
        let now = possible(now);
        let percent = now.unwrap_or(r.from);
        warn!(
            "the desktop did not take {} % for {} in place: it has {percent} %{}{}",
            r.to,
            r.key,
            if now.is_some() {
                ""
            } else {
                " as far as known"
            },
            why.as_ref().map(|w| format!(" ({w})")).unwrap_or_default()
        );
        self.scale_alone.remove(&r.id);
        self.scale_refused.insert(r.id, r.to);
        self.stands_at(r.id, percent);
        if let Some(output) = self.slots.get(&r.id).and_then(|s| s.output.as_ref()) {
            output.scale_taken(percent);
        }
        self.done(Done::ScaleRefused {
            id: r.id,
            asked: r.to,
            percent,
            known: now.is_some(),
            why,
        });
    }

    /// Monitor `id` has the scale `percent` since Prostir asked for one: seen at it
    /// before another given on the desktop is taken (see [`Worker::check_scales`]).
    fn stands_at(&mut self, id: ScreenId, percent: u16) {
        if let Some(slot) = self.slots.get_mut(&id)
            && let Made::Monitor { spec, .. } = &mut slot.made
        {
            spec.scale = f64::from(percent) / 100.0;
            slot.seen_own = false;
            slot.scale_seen = None;
        }
    }
}

/// A monitor whose scale changes in place, with the layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rescale {
    pub id: ScreenId,
    pub key: OutputKey,
    /// The scale it has, and the one it gets, in percent.
    pub from: u16,
    pub to: u16,
    /// Its size on the desktop at the new scale, in logical pixels.
    pub size: desk::Size,
}

/// A scale the desktop has a monitor at, in percent, unless no monitor of Prostir's can
/// have it (`MonitorSpec::validate`).
fn possible(now: Option<u16>) -> Option<u16> {
    now.filter(|p| (50..=400).contains(p))
}

/// The logical size of a monitor of `pixels` at `percent`.
pub(super) fn logical_at(pixels: (u32, u32), percent: u16) -> desk::Size {
    let at = |px: u32| (f64::from(px) * 100.0 / f64::from(percent.max(1))).round() as i32;
    desk::Size {
        w: at(pixels.0),
        h: at(pixels.1),
    }
}

/// How far a plan moves so that output `main` is at (0, 0): where `positions` put it
/// (nothing, without it).
pub(super) fn origin_at(
    positions: &[(OutputKey, i32, i32)],
    main: Option<&OutputKey>,
) -> (i32, i32) {
    main.and_then(|m| positions.iter().find(|(key, _, _)| key == m))
        .map_or((0, 0), |(_, x, y)| (*x, *y))
}

/// Monitors whose scale was given on the desktop and taken (`old`, `new` in percent):
/// a wanted state that still has the old one, sent before the control loop heard of
/// it, gets the new one. Done once one has the new scale, or another (chosen in
/// Prostir since), or the monitor is gone.
pub(super) fn follow_rescaled(rescaled: &mut BTreeMap<ScreenId, (u16, u16)>, wanted: &mut Wanted) {
    if rescaled.is_empty() {
        return;
    }
    rescaled.retain(|id, &mut (old, new)| {
        let spec = wanted
            .screens
            .iter_mut()
            .find_map(|(i, s)| match &mut s.what {
                What::Monitor { spec, .. } if i == id => Some(spec),
                _ => None,
            });
        match spec {
            Some(spec) if spec.percent() == old => {
                spec.scale = f64::from(new) / 100.0;
                true
            }
            _ => false,
        }
    });
}

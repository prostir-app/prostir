//! Setting a monitor's scale: the calls only. What their answers mean, what is checked
//! and what happens when one is not as expected is `steps.rs`'s.
//!
//! Windows documents `DisplayConfigGetDeviceInfo` and `DisplayConfigSetDeviceInfo`, but
//! not the types -3 (a source's scales) and -4 (set its scale), which its own Settings
//! use. What is known of them comes from:
//! - Sahil Singh's reading of the calls of Settings in a debugger
//!   (<https://stackoverflow.com/a/57397039>: type -4, 0x18 bytes) and his sample with
//!   both structures (<https://github.com/lihas/windows-DPI-scaling-sample>, public
//!   domain): 0x18 and 0x20 bytes, the scale is the source's and not the target's;
//! - the PowerShell module DisplayConfig, which sets scales with the same structures
//!   and steps (<https://github.com/MartinGC94/DisplayConfig>, MIT);
//! - Microsoft's "DPI-related APIs and registry settings", for the older setting
//!   `DesktopDPIOverride` of the same meaning: steps down or up from the default scale.
//!
//! No code of theirs is here. That the structure of -3 still fits is tested on the
//! Windows runners of CI, by reading only.
//!
//! These calls may block, so only the desktop's worker makes them.

use std::time::Duration;

use log::{info, warn};
use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigSetDeviceInfo,
};
use windows_sys::Win32::Foundation::{ERROR_INVALID_DATA, LUID};

use super::memory::text;
use super::outputs::{Info, active_paths, ask, monitors};
use crate::platform::windows_displays::{Target, adapter_id};
use crate::platform::windows_pixels::Dpi;
use crate::platform::windows_steps::{self as steps, Calls, Refused, Relative, Why};

/// Asks for the scales of a source.
const GET_SCALES: DISPLAYCONFIG_DEVICE_INFO_TYPE = -3;
/// Sets the scale of a source.
const SET_SCALE: DISPLAYCONFIG_DEVICE_INFO_TYPE = -4;

/// The pause before Windows is asked again.
const PAUSE: Duration = Duration::from_millis(50);

/// What Windows fills in for [`GET_SCALES`]: steps from the recommended scale.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SourceScales {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min: i32,
    current: i32,
    max: i32,
}

/// What it takes for [`SET_SCALE`].
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SourceScale {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    step: i32,
}

// The sizes known (see the top of this file): the second is what Settings give.
const _: () = assert!(size_of::<SourceScales>() == 0x20 && size_of::<SourceScale>() == 0x18);

// SAFETY: a `#[repr(C)]` structure of the header and three numbers, valid whatever they
// are. Windows does not document it: its size and fields are known from the sources
// named at the top of this file, and the header tells Windows that size, the bound of
// what it writes.
unsafe impl Info for SourceScales {
    const TYPE: DISPLAYCONFIG_DEVICE_INFO_TYPE = GET_SCALES;
}

/// Gives the monitor at `target` a scale of `percent`, one of [`steps::STEPS`]. When
/// that does not work it stays at the scale it has, and the error says so to the person,
/// in their language; the log has the reason.
///
/// Only for monitors of ours: Windows keeps the scale for the monitor from then on.
pub fn set(target: Target, percent: u16) -> Result<(), Refused> {
    let done = match Source::of(target) {
        Ok(mut source) => steps::change(&mut source, percent).inspect(|()| {
            info!("{}: scale {percent} %", source.name);
        }),
        Err((why, now)) => Err(Refused {
            why,
            to: percent,
            now,
        }),
    };
    done.inspect_err(|e| {
        warn!(
            "scale {percent} % not given to target {} ({:?}): it has {:?} %",
            target.id, e.why, e.now
        );
    })
}

/// The source of a monitor's picture, which has the scale.
struct Source {
    adapter: LUID,
    id: u32,
    /// Its name (`\\.\DISPLAY1`).
    name: String,
}

impl Source {
    /// The source of the monitor at `target`; else why it has none of its own, and the
    /// scale it has, where that is known.
    fn of(target: Target) -> Result<Self, (Why, Option<u16>)> {
        let (paths, _) = active_paths().map_err(|e| {
            let call = "QueryDisplayConfig";
            let code = e.raw_os_error().unwrap_or_default().cast_unsigned();
            (Why::Failed { call, code }, None)
        })?;
        let ends: Vec<(Target, Target)> = paths
            .iter()
            .map(|path| {
                let end = |adapter: LUID, id| Target {
                    adapter: adapter_id(adapter.LowPart, adapter.HighPart),
                    id,
                };
                let (from, to) = (&path.sourceInfo, &path.targetInfo);
                (end(to.adapterId, to.id), end(from.adapterId, from.id))
            })
            .collect();
        let source = |at: usize| -> Option<Self> {
            let info = &paths.get(at)?.sourceInfo;
            let name: DISPLAYCONFIG_SOURCE_DEVICE_NAME = ask(info.adapterId, info.id).ok()?;
            Some(Self {
                adapter: info.adapterId,
                id: info.id,
                name: text(&name.viewGdiDeviceName),
            })
        };
        match steps::path_to(&ends, target) {
            Ok(at) => source(at).ok_or((Why::Gone, None)),
            Err(why) => {
                let at = ends.iter().position(|(to, _)| *to == target);
                let now = at.and_then(source).and_then(|mut s| s.real());
                Err((why, now.map(Dpi::percent)))
            }
        }
    }
}

impl Calls for Source {
    fn real(&mut self) -> Option<Dpi> {
        let (all, _) = monitors().ok()?;
        all.into_iter()
            .find(|m| m.name == self.name)
            .map(|m| m.output.dpi)
    }

    fn relative(&mut self) -> Result<Relative, u32> {
        let said: SourceScales = ask(self.adapter, self.id)?;
        // A Windows that filled in something else could have changed these too.
        if said.header.r#type != GET_SCALES || said.header.size != size_of_val(&said) as u32 {
            return Err(ERROR_INVALID_DATA);
        }
        Ok(Relative {
            min: said.min,
            current: said.current,
            max: said.max,
        })
    }

    fn set(&mut self, step: i32) -> Result<(), u32> {
        let scale = SourceScale {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: SET_SCALE,
                size: size_of::<SourceScale>() as u32,
                adapterId: self.adapter,
                id: self.id,
            },
            step,
        };
        // SAFETY: the pointer is to the whole of `scale`, whose size the header says, so
        // the call reads nothing past it. Windows does not document the type; one that
        // it does not know, or a size it does not expect, is an error of the call.
        let code = unsafe { DisplayConfigSetDeviceInfo((&raw const scale).cast()) };
        if code == 0 {
            Ok(())
        } else {
            Err(code.cast_unsigned())
        }
    }

    fn pause(&mut self) {
        std::thread::sleep(PAUSE);
    }
}

/// Reading only: a test never changes the scale of the PC it runs on.
#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::platform::windows_steps::{Offer, WINDOWS};

    /// Past the test harness, which keeps what `println!` says of a test that passed.
    fn say(line: &str) {
        let _ = writeln!(std::io::stderr(), "scale: {line}");
    }

    /// The undocumented structure still means what `steps.rs` takes it for: the scale it
    /// gives is the one Windows measures for the monitor.
    #[test]
    fn the_scales_windows_says_are_the_ones_it_measures() {
        let paths = match active_paths() {
            Ok((paths, _)) => paths,
            Err(e) => {
                say(&format!("checked nothing: {e}"));
                return;
            }
        };
        for path in &paths {
            let info = &path.sourceInfo;
            let name: DISPLAYCONFIG_SOURCE_DEVICE_NAME = ask(info.adapterId, info.id).unwrap();
            let mut source = Source {
                adapter: info.adapterId,
                id: info.id,
                name: text(&name.viewGdiDeviceName),
            };
            let (said, real) = (source.relative(), source.real().unwrap());
            say(&format!("{said:?} at {} %", real.percent()));
            match said {
                Ok(said) => assert!(
                    Offer::new(said, real).is_some() || !WINDOWS.contains(&real.percent()),
                    "{said:?} at {real:?}"
                ),
                Err(code) => say(&format!("checked nothing: code {code}")),
            }
        }
        if paths.is_empty() {
            say("checked nothing: no output is on");
        }
    }

    #[test]
    fn a_source_that_is_not_there_has_no_scales() {
        let mut none = Source {
            adapter: LUID {
                LowPart: u32::MAX,
                HighPart: -1,
            },
            id: u32::MAX,
            name: String::new(),
        };
        assert!(none.relative().is_err());
        assert_eq!(none.real(), None);
        let gone = Target {
            adapter: adapter_id(u32::MAX, -1),
            id: u32::MAX,
        };
        // Nothing is set: the monitor is not found first.
        let refused = set(gone, 100).unwrap_err();
        assert!(
            matches!(refused.why, Why::Gone | Why::Failed { .. }),
            "{refused:?}"
        );
    }
}

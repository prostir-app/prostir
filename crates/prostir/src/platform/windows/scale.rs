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
//! - Wine's conformance test of the calls (`test_DisplayConfigSetDeviceInfo` and others
//!   in `dlls/user32/tests/monitor.c`, LGPL): the same types, fields and twelve steps up
//!   to 500 %, and it finds the new DPI right after each call;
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
use crate::platform::windows_steps::{self as steps, Calls, Refused, Relative, Seen, Why};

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
/// The caller must pass a monitor our driver made, never a display of the PC or another
/// program's monitor: nothing here checks whose it is, and Windows keeps the scale for
/// the monitor from then on.
///
/// Takes about 2 s where Windows takes the scale but it has no effect.
pub fn set(target: Target, percent: u16) -> Result<(), Refused> {
    match steps::change(&mut Monitor(target), percent) {
        Ok(()) => {
            info!("target {}: scale {percent} %", target.id);
            Ok(())
        }
        Err(e) => {
            warn!(
                "scale {percent} % not given to target {} ({:?}): it has {:?} %",
                target.id, e.why, e.now
            );
            Err(e)
        }
    }
}

/// The monitor at a target.
struct Monitor(Target);

/// The source of a monitor's picture, which has the scale.
#[derive(Clone, Copy)]
struct Source {
    adapter: LUID,
    id: u32,
}

impl Calls for Monitor {
    type Source = Source;

    fn look(&mut self) -> Result<Seen<Source>, Why> {
        let failed = |call, e: &std::io::Error| Why::Failed {
            call,
            code: e.raw_os_error().unwrap_or_default().cast_unsigned(),
        };
        let (paths, _) = active_paths().map_err(|e| failed("QueryDisplayConfig", &e))?;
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
        let (at, mirrored) = steps::path_to(&ends, self.0).ok_or(Why::Gone)?;
        let source = Source {
            adapter: paths[at].sourceInfo.adapterId,
            id: paths[at].sourceInfo.id,
        };
        let name: DISPLAYCONFIG_SOURCE_DEVICE_NAME =
            ask(source.adapter, source.id).map_err(|code| Why::Failed {
                call: "DisplayConfigGetDeviceInfo (name)",
                code,
            })?;
        let name = text(&name.viewGdiDeviceName);
        let (all, _) = monitors().map_err(|e| failed("EnumDisplayMonitors", &e))?;
        let monitor = all.iter().find(|m| m.name == name).ok_or(Why::Gone)?;
        Ok(Seen {
            source,
            dpi: monitor.output.dpi,
            mirrored,
        })
    }

    fn relative(&mut self, source: Source) -> Result<Relative, u32> {
        let said: SourceScales = ask(source.adapter, source.id)?;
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

    fn set(&mut self, source: Source, step: i32) -> Result<(), u32> {
        let scale = SourceScale {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: SET_SCALE,
                size: size_of::<SourceScale>() as u32,
                adapterId: source.adapter,
                id: source.id,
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
            let to = &path.targetInfo;
            let mut monitor = Monitor(Target {
                adapter: adapter_id(to.adapterId.LowPart, to.adapterId.HighPart),
                id: to.id,
            });
            let seen = monitor.look().unwrap();
            let (said, real) = (monitor.relative(seen.source), seen.dpi);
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
        let none = Source {
            adapter: LUID {
                LowPart: u32::MAX,
                HighPart: -1,
            },
            id: u32::MAX,
        };
        let gone = Target {
            adapter: adapter_id(u32::MAX, -1),
            id: u32::MAX,
        };
        assert!(Monitor(gone).relative(none).is_err());
        assert!(Monitor(gone).look().is_err());
        // Nothing is set: the monitor is not found first.
        let refused = set(gone, 100).unwrap_err();
        assert!(
            matches!(refused.why, Why::Gone | Why::Failed { .. }),
            "{refused:?}"
        );
    }
}

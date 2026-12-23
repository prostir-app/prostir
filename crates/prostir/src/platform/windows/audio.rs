//! Sound on Windows: the PC's sound to the headset (WASAPI loopback of an explicit
//! device), the headset's microphone into a virtual cable, the shared volume, and the
//! system's changes (`IMMNotificationClient`, `IAudioEndpointVolumeCallback`) later.
//! None of it is there yet: nothing can be made, and nothing changes.

use anyhow::{Result, bail};

use crate::events::EventSink;
use crate::i18n::t;
use crate::platform::sound::{DeviceVolume, HeadsetMic, OutputDevice, Route, SoundToHeadset};

/// The PC's sound to the headset: cannot be made yet.
pub struct AudioOut;

impl SoundToHeadset for AudioOut {
    fn start(_on_sound: impl Fn(Vec<u8>) + Send + Sync + 'static) -> Result<Self> {
        bail!("{}", t("pc-windows-no-sound-to-the-headset-yet"))
    }

    fn alive(&self) -> bool {
        false
    }

    fn route(&self) -> Route {
        Route::AlsoSpeakers
    }

    fn device(&self) -> OutputDevice {
        OutputDevice(String::new())
    }
}

/// Gives the PC's sound back (once there is any to give back).
impl Drop for AudioOut {
    fn drop(&mut self) {}
}

/// The headset's microphone as the PC's: cannot be made yet.
pub struct MicIn;

impl HeadsetMic for MicIn {
    fn start() -> Result<Self> {
        bail!("{}", t("pc-windows-no-microphone-yet"))
    }

    fn alive(&self) -> bool {
        false
    }

    fn close(&self) {}

    fn push(&self, _pcm: &[u8]) {}

    fn set_recording(&self, _on: bool) {}
}

/// Removes the microphone's device (once there is one).
impl Drop for MicIn {
    fn drop(&mut self) {}
}

/// The level of the headset's device: there is no device yet.
pub struct SinkVolume;

impl DeviceVolume for SinkVolume {
    fn open() -> Option<Self> {
        None
    }

    fn set(&self, _level: u8, _muted: bool) {}

    fn level(&self) -> Option<(u8, bool)> {
        None
    }

    fn outdated(&self, _writes: u64) -> bool {
        false
    }
}

/// Follows the sound system's changes: nothing to follow yet.
pub struct Watcher;

pub fn watch(_events: EventSink, _generation: u64) -> Option<Watcher> {
    None
}

/// Nothing to find out yet.
pub fn prepare() {}

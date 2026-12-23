//! Following which app makes sound, which the fake PC has none of.

use std::sync::Arc;

use crate::platform::sound::FollowsSound;
use crate::platform::{OutputKey, WindowList};

/// No app plays sound on the fake PC.
pub struct Watcher;

impl FollowsSound for Watcher {
    fn start(_windows: Option<Arc<dyn WindowList>>) -> Self {
        Self
    }

    fn output(&self) -> Option<OutputKey> {
        None
    }
}

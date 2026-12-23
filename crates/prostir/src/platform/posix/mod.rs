//! What a Unix system shares and a Linux desktop does not own: signals, the lock file
//! and processes. A few calls in these modules are still Linux's own (`/proc`,
//! `prctl`, `__errno_location`).

pub mod lock;
pub mod process;
pub mod signals;

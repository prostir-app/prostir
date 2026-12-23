//! The local API on D-Bus (see `crate::api` and `LOCAL-API.md`): the service on the
//! session bus, and the client `prostir ctl` and `prostir` use. The same on
//! every Linux desktop and with the fake one (the end-to-end tests run it on a
//! private bus). Only programs of the same user reach the session bus, so the same
//! trust as the tray, which shows the same things.
//!
//! The service runs on zbus's own thread; its methods only hand a request to the
//! control loop and wait (asleep) for the reply. One more thread, `local-api`,
//! takes what the control loop sends out (states, events, replies) in order: a
//! reply never goes out before the `StateChanged` with what it changed, and
//! `StateChanged` goes out at most ten times a second. Each of them sleeps until
//! something comes, so an idle PC still does not wake.
//!
//! Its own threads (`local-api`, `local-api-window`, `local-api-bus`) do their work
//! again once should it panic (`again_once` in `service.rs`): what they work from (the
//! control loop's notes, the connection, the bus's socket) is the service's alone and
//! would go with a thread that ended, and none of them decides who may do what (the bus
//! does). Not a second time: one that panicked twice may do so with everything that
//! comes, and the log says once what stops.

mod client;
mod service;

pub use client::Client;
pub use service::serve;

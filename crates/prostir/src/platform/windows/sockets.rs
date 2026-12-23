//! The sockets a headset reaches the PC through, on Windows. Opened here as on Linux;
//! passed from the sockets' watcher (`PROSTIR_SOCKETS`, `WSADuplicateSocket`), kept
//! clear of what is not a query, and waited on without a thread per socket
//! (`WSAPoll`, `WSAEventSelect`) later.

use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};

use anyhow::{Context, Result, bail};

use crate::i18n::t;
use crate::platform::sockets::{Sockets, Wake};

/// The sockets passed from the watcher: none yet. Every way `prostir serve` can start
/// asks for them first, so while Windows has no desktop, watcher and local API it ends
/// here, saying so, before it takes the lock, a port or anything else. Once those are
/// there, this returns what was passed.
pub fn take() -> Result<Option<Sockets>> {
    bail!("{}", t("pc-windows-does-not-run-yet"))
}

/// Opens the sockets here: TCP on `port`, and UDP on `discovery` (none: no discovery).
pub fn open(port: u16, discovery: Option<u16>) -> Result<Sockets> {
    let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))
        .with_context(|| format!("cannot listen on port {port}"))?;
    let udp = match discovery {
        None => None,
        Some(port) => Some(
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))
                .with_context(|| format!("cannot listen for discovery on UDP port {port}"))?,
        ),
    };
    Ok(Sockets {
        tcp,
        udp,
        first: None,
    })
}

/// Whether the peer of `socket` closed its end: not looked at yet.
pub fn hung_up(_socket: &TcpStream) -> bool {
    false
}

/// Wakes a thread asleep in [`connection_or_wake`]; none can be made yet.
pub struct Waker;

/// What [`connection_or_wake`] watches besides the socket.
pub struct Woken;

/// A [`Waker`] and what it wakes: not there yet, so nothing listens.
pub fn waker() -> io::Result<(Waker, Woken)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "listening for headsets is not there on Windows yet",
    ))
}

impl Wake for Waker {
    fn wake(&mut self) {}
}

/// Never reached: no [`Woken`] is ever made.
pub fn connection_or_wake(_listener: &TcpListener, _woken: &Woken) -> io::Result<bool> {
    Ok(false)
}

/// Never reached: no [`Woken`] is ever made. Should one be, the wait it is for ends
/// at once (no code typed) instead of looking again and again.
pub fn hang_up_or_wake(
    _socket: &TcpStream,
    _woken: &Woken,
    _timeout: std::time::Duration,
) -> io::Result<bool> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "waiting for a hang-up is not there on Windows yet",
    ))
}

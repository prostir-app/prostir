use std::time::Duration;

use zbus::blocking::Connection;

use super::service::session;
use crate::api::{
    self, Answer, ApiError, BUS_NAME, ERROR_PREFIX, Failure, INTERFACE, OBJECT_PATH, Request,
};
use crate::ctl::{ClientError, CtlClient, Watched};

/// The client: `prostir ctl` and `prostir` on the session bus.
pub struct Client {
    bus: Connection,
}

impl Client {
    /// The session bus, with a reply waited for `timeout` at most.
    pub fn connect(timeout: Duration) -> Result<Self, ClientError> {
        session()
            .map(|(b, _)| b.method_timeout(timeout))
            .and_then(zbus::blocking::connection::Builder::build)
            .map(|bus| Self { bus })
            .map_err(|e| ClientError::NoBus(e.to_string()))
    }

    fn method(&self, name: &str, body: &impl SerializeBody) -> Result<zbus::Message, ClientError> {
        body.call(&self.bus, name).map_err(client_error)
    }
}

/// A method call's body (a helper so `method` takes any tuple).
trait SerializeBody {
    fn call(&self, bus: &Connection, name: &str) -> zbus::Result<zbus::Message>;
}

impl<B: serde::Serialize + zbus::zvariant::DynamicType> SerializeBody for B {
    fn call(&self, bus: &Connection, name: &str) -> zbus::Result<zbus::Message> {
        bus.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), name, self)
    }
}

/// A bus error as a client understands it.
fn client_error(e: zbus::Error) -> ClientError {
    match e {
        zbus::Error::MethodError(name, text, _) => {
            let name = name.as_str();
            let text = text.unwrap_or_default();
            if let Some(error) = name.strip_prefix(ERROR_PREFIX) {
                return ClientError::Refused(Failure::new(ApiError::from_name(error), text));
            }
            match name {
                "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.UnknownObject" => ClientError::NotRunning,
                "org.freedesktop.DBus.Error.NoReply" | "org.freedesktop.DBus.Error.Timeout" => {
                    ClientError::TimedOut
                }
                _ => ClientError::Broken(format!("{name}: {text}")),
            }
        }
        zbus::Error::InputOutput(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            ClientError::TimedOut
        }
        e => ClientError::Broken(e.to_string()),
    }
}

fn broken(e: impl std::fmt::Display) -> ClientError {
    ClientError::Broken(e.to_string())
}

/// The sockets' watcher of this user while it sleeps: its process id. One whose full
/// program runs is not asleep, also when that program is on another session bus than
/// this one (another session's): it is not quit from here.
fn sleeping_watcher() -> Option<u32> {
    let pid = crate::platform::watcher()?;
    let children =
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    children.trim().is_empty().then_some(pid)
}

impl CtlClient for Client {
    fn call(&self, request: &Request) -> Result<Answer, ClientError> {
        let msg = self.method("Call", &(request.to_json(),))?;
        let json: String = msg.body().deserialize().map_err(broken)?;
        serde_json::from_str(&json).map_err(broken)
    }

    fn state(&self) -> Result<(u32, String), ClientError> {
        let msg = self.method("GetState", &())?;
        msg.body().deserialize().map_err(broken)
    }

    fn running(&self) -> bool {
        let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(&self.bus) else {
            return false;
        };
        dbus.name_has_owner(BUS_NAME.try_into().expect("a valid name"))
            .unwrap_or(false)
    }

    fn asleep(&self) -> bool {
        sleeping_watcher().is_some() || crate::platform::autostart::socket_waits()
    }

    fn quit_asleep(&self) -> bool {
        if let Some(pid) = sleeping_watcher() {
            // SAFETY: a signal to a Prostir of this user, which quits on it (and ends
            // the full program it started, if one starts meanwhile).
            return unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == 0;
        }
        if crate::platform::autostart::socket_waits() {
            crate::platform::autostart::quit_until_login();
            return true;
        }
        false
    }

    fn port_taken(&self) -> bool {
        // The tests' fake PC never uses the real port, whatever runs on this machine.
        if cfg!(feature = "fake-desktop") {
            return false;
        }
        let port = (std::net::Ipv4Addr::UNSPECIFIED, prostir_proto::TCP_PORT);
        std::net::TcpListener::bind(port).is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse)
    }

    fn watch(&self, each: &mut dyn FnMut(Watched) -> bool) -> Result<(), ClientError> {
        use zbus::message::Type;
        let dbus = zbus::blocking::fdo::DBusProxy::new(&self.bus).map_err(broken)?;
        let ours = zbus::MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(INTERFACE)
            .and_then(|b| b.path(OBJECT_PATH))
            .map_err(broken)?
            .build();
        let owner = zbus::MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|b| b.interface("org.freedesktop.DBus"))
            .and_then(|b| b.member("NameOwnerChanged"))
            .and_then(|b| b.arg(0, BUS_NAME))
            .map_err(broken)?
            .build();
        let messages = zbus::blocking::MessageIterator::from(&self.bus);
        dbus.add_match_rule(ours).map_err(broken)?;
        dbus.add_match_rule(owner).map_err(broken)?;
        // Who has the name: only its signals are Prostir's (any program may send a
        // signal of this interface).
        let mut prostir: Option<String> = dbus
            .get_name_owner(BUS_NAME.try_into().expect("a valid name"))
            .ok()
            .map(|o| o.to_string());
        for msg in messages {
            let msg = msg.map_err(broken)?;
            let header = msg.header();
            if header.message_type() != Type::Signal {
                continue;
            }
            let member = header.member().map(ToString::to_string).unwrap_or_default();
            let sender = header.sender().map(ToString::to_string);
            let body = msg.body();
            if member == "NameOwnerChanged" {
                let Ok((name, _, new)) = body.deserialize::<(String, String, String)>() else {
                    continue;
                };
                if name != BUS_NAME || sender.as_deref() != Some("org.freedesktop.DBus") {
                    continue;
                }
                let seen = if new.is_empty() {
                    prostir = None;
                    each(Watched::Vanished)
                } else {
                    prostir = Some(new);
                    // What it shows from the start: it may say nothing for a while.
                    each(Watched::Appeared)
                        && self.state().map_or(true, |(revision, json)| {
                            each(Watched::State(revision, json))
                        })
                };
                if !seen {
                    return Ok(());
                }
                continue;
            }
            if prostir.is_none() || sender != prostir {
                continue;
            }
            let seen = match member.as_str() {
                "StateChanged" => body
                    .deserialize::<(u32, String)>()
                    .ok()
                    .map(|(revision, json)| Watched::State(revision, json)),
                "HeadsetConnected" => body.deserialize::<(String, String, String)>().ok().map(
                    |(headset, name, via)| {
                        Watched::Event(api::Event::HeadsetConnected {
                            headset,
                            name,
                            via: match via.as_str() {
                                "usb" => api::Via::Usb,
                                "wifi" => api::Via::Wifi,
                                _ => api::Via::Other,
                            },
                        })
                    },
                ),
                "HeadsetDisconnected" => {
                    body.deserialize::<(String, String)>()
                        .ok()
                        .map(|(headset, reason)| {
                            Watched::Event(api::Event::HeadsetDisconnected {
                                headset,
                                reason: api::Reason::from_name(&reason),
                            })
                        })
                }
                "HeadsetWorn" => {
                    body.deserialize::<(String, bool)>()
                        .ok()
                        .map(|(headset, worn)| {
                            Watched::Event(api::Event::HeadsetWorn { headset, worn })
                        })
                }
                _ => None,
            };
            if let Some(seen) = seen
                && !each(seen)
            {
                return Ok(());
            }
        }
        Ok(())
    }
}

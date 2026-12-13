//! The session bus: single-instance handling and watching for a system tray.
//!
//! The first instance owns the well-known name [`APP_ID`] and serves
//! `Activate` on [`OBJECT_PATH`]. A later launch finds the name taken, calls
//! `Activate` on the owner and exits. zbus dispatches the call, and the
//! tray host's signals, on threads of its own; both reach the UI through
//! `slint::invoke_from_event_loop`, so nothing polls.

use std::thread;

use zbus::blocking::Connection;
use zbus::blocking::fdo::DBusProxy;
use zbus::names::BusName;

use crate::APP_ID;

const OBJECT_PATH: &str = "/io/github/oxitone/OxiTone";
const INTERFACE: &str = "io.github.oxitone.OxiTone";
/// Owned by the tray host (the panel's StatusNotifierItem watcher).
const TRAY_WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// The outcome of claiming the application's bus name.
pub enum Instance {
    /// This process owns the name and serves `Activate` until it exits.
    First(Session),
    /// Another instance owns the name.
    Running(Connection),
}

/// The first instance's bus connection; dropping it releases the name.
pub struct Session {
    connection: Connection,
}

struct Activation {
    on_activate: Box<dyn Fn() + Send + Sync>,
}

#[zbus::interface(name = "io.github.oxitone.OxiTone")]
impl Activation {
    /// Shows the window of the running instance.
    fn activate(&self) {
        (self.on_activate)();
    }
}

/// Claims the application's name on the session bus. `on_activate` runs on
/// a zbus thread whenever a later launch asks to show the window.
pub fn claim(on_activate: impl Fn() + Send + Sync + 'static) -> zbus::Result<Instance> {
    let activation = Activation {
        on_activate: Box::new(on_activate),
    };
    // The object is served before the name is requested, so a caller that
    // sees the name can always reach it. zbus requests names with
    // AllowReplacement and ReplaceExisting by default, which would let a
    // second launch take the name over.
    let built = zbus::blocking::connection::Builder::session()?
        .serve_at(OBJECT_PATH, activation)?
        .name(APP_ID)?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build();
    match built {
        Ok(connection) => Ok(Instance::First(Session { connection })),
        Err(zbus::Error::NameTaken) => Ok(Instance::Running(Connection::session()?)),
        Err(e) => Err(e),
    }
}

/// Asks the running instance to show its window.
pub fn activate_running(connection: &Connection) -> zbus::Result<()> {
    connection.call_method(Some(APP_ID), OBJECT_PATH, Some(INTERFACE), "Activate", &())?;
    Ok(())
}

impl Session {
    /// Reports whether a system tray host is on the bus: once now, through
    /// the return value, and then on every change through `on_change`, which
    /// runs on a thread of its own.
    pub fn watch_tray_host(&self, on_change: impl Fn(bool) + Send + 'static) -> zbus::Result<bool> {
        let proxy = DBusProxy::new(&self.connection)?;
        // Subscribed before the query, so no change is missed in between.
        let changes = proxy.receive_name_owner_changed_with_args(&[(0, TRAY_WATCHER)])?;
        let present = proxy.name_has_owner(BusName::try_from(TRAY_WATCHER)?)?;
        thread::Builder::new()
            .name("oxitone-tray-host".into())
            .spawn(move || {
                for signal in changes {
                    match signal.args() {
                        Ok(args) => on_change(args.new_owner().is_some()),
                        Err(e) => log::warn!("unexpected NameOwnerChanged signal: {e}"),
                    }
                }
            })
            .map_err(|e| zbus::Error::Failure(format!("cannot spawn the tray watcher: {e}")))?;
        Ok(present)
    }
}

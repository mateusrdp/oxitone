//! The session bus: single-instance handling.
//!
//! The first instance owns the well-known name [`APP_ID`] and serves
//! `Activate` on [`OBJECT_PATH`]. A later launch finds the name taken, calls
//! `Activate` on the owner and exits. zbus dispatches the call on its own
//! thread, which reaches the UI through `slint::invoke_from_event_loop`, so
//! nothing polls.

use zbus::blocking::Connection;

use crate::APP_ID;

const OBJECT_PATH: &str = "/io/github/oxitone/OxiTone";
const INTERFACE: &str = "io.github.oxitone.OxiTone";

/// The outcome of claiming the application's bus name.
pub enum Instance {
    /// This process owns the name and serves `Activate` until it exits.
    First(Session),
    /// Another instance owns the name.
    Running(Connection),
}

/// The first instance's bus connection; dropping it releases the name.
pub struct Session {
    _connection: Connection,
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
        Ok(connection) => Ok(Instance::First(Session {
            _connection: connection,
        })),
        Err(zbus::Error::NameTaken) => Ok(Instance::Running(Connection::session()?)),
        Err(e) => Err(e),
    }
}

/// Asks the running instance to show its window.
pub fn activate_running(connection: &Connection) -> zbus::Result<()> {
    connection.call_method(Some(APP_ID), OBJECT_PATH, Some(INTERFACE), "Activate", &())?;
    Ok(())
}

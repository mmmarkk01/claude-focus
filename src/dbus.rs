//! The session bus, and the calls to the GNOME Shell extension over it.

use std::future::Future;

use serde::de::DeserializeOwned;
use serde::Serialize;
use zbus::{block_on, connection, Connection, OwnedVariant, Type};

use crate::border::Flash;
use crate::debug_log::debug;
use crate::focus::{FocusOutcome, FocusTarget, Focuser};
use crate::time_limit::{ask, within, DOCTOR_LIMIT};

/// The bus name we call. The extension runs inside GNOME Shell and shares its
/// connection, so its object answers under the Shell's own name. It also owns
/// `org.gnome.Shell.Extensions.FocusByPid`, but releases that name on every
/// screen lock, and whoever takes it could then answer "already focused" and
/// so silence our alerts.
const DEST: &str = "org.gnome.Shell";
/// The Shell's own object, which is there without the extension too.
const SHELL_PATH: &str = "/org/gnome/Shell";
const OBJECT_PATH: &str = "/org/gnome/Shell/Extensions/FocusByPid";
pub(crate) const IFACE: &str = "org.gnome.Shell.Extensions.FocusByPid";

/// What messages to the user call it.
const EXTENSION: &str = "the GNOME extension";

/// Connect to the session bus. `DBUS_SESSION_BUS_ADDRESS` may list several
/// addresses, to be tried in order, but zbus takes the whole list for one.
pub(crate) async fn session_bus() -> zbus::Result<Connection> {
    let Ok(addresses) = std::env::var("DBUS_SESSION_BUS_ADDRESS") else {
        return Connection::session().await;
    };
    let mut failure = zbus::Error::Address(addresses.clone());
    for address in addresses.split(';').filter(|a| !a.is_empty()) {
        match connection::Builder::address(address).build().await {
            Ok(bus) => return Ok(bus),
            Err(e) => failure = e,
        }
    }
    Err(failure)
}

/// Call `interface.method(args)` on the extension's object.
async fn call<R: DeserializeOwned + Type>(
    bus: &Connection,
    interface: &str,
    method: &str,
    args: &(impl Serialize + Type),
) -> zbus::Result<R> {
    bus.call_method(Some(DEST), OBJECT_PATH, Some(interface), method, args)
        .await?
        .body()
        .deserialize()
}

/// Whether a call failed because the running extension has no such method, i.e.
/// it is older than that. GNOME Shell gives the same error when the
/// extension isn't loaded at all; retrying then fails too, but at once. Other
/// failures, such as a timeout, don't qualify: the Shell may still run the first
/// call late, and both would act.
fn is_unknown_method(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::UnknownMethod(_)))
}

/// Whether a call failed because there is nothing at that path.
pub(crate) fn is_unknown_object(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::UnknownObject(_)))
}

/// What the reply of `RaiseSession` says.
fn session_outcome((found, already_focused): (bool, bool)) -> FocusOutcome {
    match (found, already_focused) {
        (true, true) => FocusOutcome::AlreadyFocused,
        (true, false) => FocusOutcome::Raised,
        (false, _) => FocusOutcome::NotFound,
    }
}

/// What the reply of `HighlightByPid` says. That method can't tell whether the
/// window was already focused, so a match never suppresses the banner.
fn legacy_outcome(found: bool) -> FocusOutcome {
    if found {
        FocusOutcome::Raised
    } else {
        FocusOutcome::NotFound
    }
}

/// Ask the extension to raise a window and flash a border around it. One that is
/// too old for `RaiseSession` always draws the default border.
async fn raise(
    bus: &Connection,
    marker: &str,
    pid: Option<u32>,
    flash: Flash,
) -> zbus::Result<FocusOutcome> {
    let Flash {
        duration_ms,
        width,
        color,
    } = flash;
    let id = pid.unwrap_or(0);
    let args = (marker, id, duration_ms, width, color.0);
    let mut reply = call(bus, IFACE, "RaiseSession", &args).await;
    if let Err(e) = &reply {
        if is_unknown_method(e) {
            debug!("the extension is old or not loaded, so using its older method: {e}");
            let args = (marker, id, duration_ms);
            reply = call(bus, IFACE, "HighlightBySession", &args).await;
        }
    }
    match (reply, pid) {
        (Ok(reply), _) => Ok(session_outcome(reply)),
        // Without a PID there is nothing to ask the old method.
        (Err(e), Some(pid)) if is_unknown_method(&e) => {
            debug!("the extension is old or not loaded, so asking by PID: {e}");
            call(bus, IFACE, "HighlightByPid", &(pid, duration_ms))
                .await
                .map(legacy_outcome)
        }
        (Err(e), _) => Err(e),
    }
}

/// Ask the extension whether the window whose title has `marker` is focused:
/// `IsSessionFocused(marker)`. If it is too old for that, `raise` finds out.
async fn is_focused(
    bus: &Connection,
    marker: &str,
    pid: Option<u32>,
    flash: Flash,
) -> zbus::Result<bool> {
    match call(bus, IFACE, "IsSessionFocused", &marker).await {
        Err(e) if is_unknown_method(&e) => {
            debug!("the extension is old or not loaded, so it can only raise the window: {e}");
            let outcome = raise(bus, marker, pid, flash).await?;
            Ok(outcome == FocusOutcome::AlreadyFocused)
        }
        answer => answer,
    }
}

/// Focus backend that drives the GNOME Shell extension over D-Bus.
/// Works on GNOME under both Wayland and X11.
///
/// It calls `RaiseSession`, and falls back to the older `HighlightBySession` and
/// `HighlightByPid` when the running extension doesn't have that method yet. That
/// happens right after an update: the new binary is live at once, but on Wayland
/// the Shell keeps running the old extension until the user logs out and back in.
pub struct GnomeShellFocuser;

impl Focuser for GnomeShellFocuser {
    fn focus(&self, target: &FocusTarget) -> FocusOutcome {
        let marker = target.session_marker.clone().unwrap_or_default();
        let (pid, flash) = (target.pid, target.flash);
        ask_extension(async move { raise(&session_bus().await?, &marker, pid, flash).await })
            .unwrap_or(FocusOutcome::Unavailable(EXTENSION))
    }

    fn is_focused(&self, target: &FocusTarget) -> bool {
        let Some(marker) = target.session_marker.clone() else {
            return false;
        };
        let (pid, flash) = (target.pid, target.flash);
        ask_extension(async move { is_focused(&session_bus().await?, &marker, pid, flash).await })
            .unwrap_or(false)
    }
}

/// The extension's answer. `None` when there is none in time.
fn ask_extension<T: Send + 'static>(
    question: impl Future<Output = zbus::Result<T>> + Send + 'static,
) -> Option<T> {
    ask(EXTENSION, || block_on(question))
}

/// What `doctor` asks. `None` when there is no answer, or not in time.
fn ask_for_doctor<T: Send + 'static>(
    question: impl Future<Output = zbus::Result<T>> + Send + 'static,
) -> Option<T> {
    within(DOCTOR_LIMIT, || block_on(question))?.ok()
}

/// The introspection XML of the extension's object, whether or not the extension
/// is loaded: GNOME Shell answers for a path that doesn't exist too.
pub(crate) fn introspect() -> Option<String> {
    ask_for_doctor(async {
        let bus = session_bus().await?;
        let interface = "org.freedesktop.DBus.Introspectable";
        call(&bus, interface, "Introspect", &()).await
    })
}

/// The version of the running GNOME Shell, such as `49.1`.
pub(crate) fn shell_version() -> Option<String> {
    ask_for_doctor(async {
        let bus = session_bus().await?;
        let properties = "org.freedesktop.DBus.Properties";
        let property = ("org.gnome.Shell", "ShellVersion");
        let reply = bus
            .call_method(Some(DEST), SHELL_PATH, Some(properties), "Get", &property)
            .await?;
        let version: OwnedVariant = reply.body().deserialize()?;
        String::try_from(version)
    })
}

/// The `metadata.json` version of the running extension.
pub(crate) fn extension_version() -> Option<u32> {
    ask_for_doctor(async {
        let bus = session_bus().await?;
        call(&bus, IFACE, "ExtensionVersion", &()).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_reply_becomes_an_outcome() {
        assert_eq!(session_outcome((true, false)), FocusOutcome::Raised);
        assert_eq!(session_outcome((true, true)), FocusOutcome::AlreadyFocused);
        assert_eq!(session_outcome((false, false)), FocusOutcome::NotFound);
        // The extension never says this, but it must not suppress an alert.
        assert_eq!(session_outcome((false, true)), FocusOutcome::NotFound);
    }

    #[test]
    fn legacy_reply_never_says_already_focused() {
        assert_eq!(legacy_outcome(true), FocusOutcome::Raised);
        assert_eq!(legacy_outcome(false), FocusOutcome::NotFound);
    }

    #[test]
    fn only_unknown_method_errors_trigger_the_legacy_retry() {
        use zbus::fdo::Error;
        let error = |e: Error| zbus::Error::FDO(Box::new(e));
        assert!(is_unknown_method(&error(Error::UnknownMethod("".into()))));
        assert!(!is_unknown_method(&error(Error::ServiceUnknown("".into()))));
        assert!(!is_unknown_method(&error(Error::NoReply("".into()))));
        assert!(!is_unknown_method(&zbus::Error::InvalidReply));
    }
}

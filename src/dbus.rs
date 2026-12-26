//! Calls to the GNOME Shell extension over the session bus.

use std::future::Future;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Serialize;
use zbus::{connection, Connection, OwnedVariant, Type};

use crate::debug_log::debug;
use crate::focus::{FocusOutcome, FocusTarget, Focuser};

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

/// How long the extension gets to answer, connecting to the bus included.
const CALL_LIMIT: Duration = Duration::from_secs(1);

/// The same for `doctor`, which nobody's alert is waiting for: a Shell that is
/// only slow shouldn't be reported as not answering.
const DOCTOR_LIMIT: Duration = Duration::from_secs(3);

/// An answer that is still on its way.
struct Pending<T> {
    answer: Option<Receiver<T>>,
    deadline: Instant,
}

impl<T: Send + 'static> Pending<T> {
    /// Run `work` on a thread of its own, giving it until `limit` from now.
    /// zbus can limit only the wait for a reply, but a hung bus can also hold up
    /// connecting. A thread that is out of time is left behind; it ends with the
    /// process.
    fn start(limit: Duration, work: impl Future<Output = T> + Send + 'static) -> Self {
        let deadline = Instant::now() + limit;
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new().spawn(move || {
            let _ = tx.send(zbus::block_on(work));
        });
        Self {
            answer: thread.is_ok().then_some(rx),
            deadline,
        }
    }

    /// Wait for the answer. `None` when it isn't there by the deadline. One that
    /// has already come counts even after that.
    fn wait(self) -> Option<T> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        self.answer?.recv_timeout(left).ok()
    }
}

/// Connect to the session bus. `DBUS_SESSION_BUS_ADDRESS` may list several
/// addresses, to be tried in order, but zbus takes the whole list for one.
async fn session_bus() -> zbus::Result<Connection> {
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

/// What the reply of `HighlightBySession` says.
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

/// Ask the extension to raise a window: `HighlightBySession(marker, pid,
/// duration_ms)`, or `HighlightByPid(pid, duration_ms)` if it is too old for that.
async fn highlight(
    bus: &Connection,
    marker: &str,
    pid: Option<u32>,
    duration_ms: u32,
) -> zbus::Result<FocusOutcome> {
    let args = (marker, pid.unwrap_or(0), duration_ms);
    match (call(bus, IFACE, "HighlightBySession", &args).await, pid) {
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
/// `IsSessionFocused(marker)`. If it is too old for that, `highlight` finds out.
async fn is_focused(
    bus: &Connection,
    marker: &str,
    pid: Option<u32>,
    duration_ms: u32,
) -> zbus::Result<bool> {
    match call(bus, IFACE, "IsSessionFocused", &marker).await {
        Err(e) if is_unknown_method(&e) => {
            debug!("the extension is old or not loaded, so it can only raise the window: {e}");
            let outcome = highlight(bus, marker, pid, duration_ms).await?;
            Ok(outcome == FocusOutcome::AlreadyFocused)
        }
        answer => answer,
    }
}

/// Focus backend that drives the GNOME Shell extension over D-Bus.
/// Works on GNOME under both Wayland and X11.
///
/// It calls `HighlightBySession`, and falls back to the older `HighlightByPid`
/// when the running extension doesn't have that method yet. That happens right
/// after an update: the new binary is live at once, but on Wayland the Shell
/// keeps running the old extension until the user logs out and back in.
pub struct GnomeShellFocuser;

impl Focuser for GnomeShellFocuser {
    fn focus(&self, target: &FocusTarget) -> FocusOutcome {
        let marker = target.session_marker.clone().unwrap_or_default();
        let (pid, duration_ms) = (target.pid, target.duration_ms);
        ask(async move { highlight(&session_bus().await?, &marker, pid, duration_ms).await })
            .unwrap_or(FocusOutcome::Unavailable)
    }

    fn is_focused(&self, target: &FocusTarget) -> bool {
        let Some(marker) = target.session_marker.clone() else {
            return false;
        };
        let (pid, duration_ms) = (target.pid, target.duration_ms);
        ask(async move { is_focused(&session_bus().await?, &marker, pid, duration_ms).await })
            .unwrap_or(false)
    }
}

/// The extension's answer. `None` when there is none in time.
fn ask<T: Send + 'static>(
    question: impl Future<Output = zbus::Result<T>> + Send + 'static,
) -> Option<T> {
    match Pending::start(CALL_LIMIT, question).wait() {
        Some(Ok(answer)) => return Some(answer),
        Some(Err(e)) => debug!("asking the extension failed: {e}"),
        None => debug!("the extension didn't answer within {CALL_LIMIT:?}"),
    }
    None
}

/// The introspection XML of the extension's object, whether or not the extension
/// is loaded: GNOME Shell answers for a path that doesn't exist too.
pub(crate) fn introspect() -> Option<String> {
    Pending::start(DOCTOR_LIMIT, async {
        let bus = session_bus().await?;
        let interface = "org.freedesktop.DBus.Introspectable";
        call(&bus, interface, "Introspect", &()).await
    })
    .wait()?
    .ok()
}

/// The version of the running GNOME Shell, such as `49.1`.
pub(crate) fn shell_version() -> Option<String> {
    Pending::start(DOCTOR_LIMIT, async {
        let bus = session_bus().await?;
        let properties = "org.freedesktop.DBus.Properties";
        let property = ("org.gnome.Shell", "ShellVersion");
        let reply = bus
            .call_method(Some(DEST), SHELL_PATH, Some(properties), "Get", &property)
            .await?;
        let version: OwnedVariant = reply.body().deserialize()?;
        String::try_from(version)
    })
    .wait()?
    .ok()
}

/// The `metadata.json` version of the running extension.
pub(crate) fn extension_version() -> Option<u32> {
    Pending::start(DOCTOR_LIMIT, async {
        let bus = session_bus().await?;
        call(&bus, IFACE, "ExtensionVersion", &()).await
    })
    .wait()?
    .ok()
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

    #[test]
    fn a_pending_answer_is_given_up_on_at_its_deadline() {
        let start = Instant::now();
        let never = Pending::start(Duration::from_millis(50), std::future::pending::<()>());
        assert_eq!(never.wait(), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_answer_that_came_in_time_counts_after_the_deadline() {
        let pending = Pending::start(Duration::from_millis(100), async { 7 });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(pending.wait(), Some(7));
    }
}

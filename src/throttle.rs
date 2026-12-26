//! Keeps a burst of alerts from raising windows and ringing over and over.
//!
//! The first alert of a type does everything. Those that follow within
//! `alert_interval_ms` only show a banner. Each alert is a process of its own, so
//! a file in the runtime folder holds when the last one was.

use std::collections::BTreeMap;
use std::fs;
use std::time::Duration;

use crate::debug_log::debug;
use crate::dirs::create_private;
use crate::notification::NotificationType;
use crate::{process_tree, sessions};

/// When each type last had a full alert, in seconds since boot.
type LastAlerts = BTreeMap<String, f64>;

/// Whether an alert of this type may do everything, because none did within the
/// `interval` before it. If so, it is the one that the next alerts are held
/// against. When in doubt, it may.
pub fn claim(notification_type: &NotificationType, interval: Duration) -> bool {
    if interval.is_zero() {
        return true;
    }
    let Some(now) = process_tree::uptime() else {
        return true;
    };
    let claimed = change(|last| take_turn(last, notification_type.name(), interval, now));
    claimed.unwrap_or(true)
}

/// The alert that `claim` allowed wasn't sent after all, so it holds back no other.
pub fn unclaim(notification_type: &NotificationType) {
    change(|last| last.remove(notification_type.name()));
}

/// `claim` for the type `name` at the time `now`.
fn take_turn(last: &mut LastAlerts, name: &str, interval: Duration, now: f64) -> bool {
    let is_recent = |then: &f64| (0.0..interval.as_secs_f64()).contains(&(now - then));
    if last.get(name).is_some_and(is_recent) {
        return false;
    }
    last.insert(name.to_string(), now);
    true
}

/// Change what the file holds, and return what `f` did. `None` when there is no
/// place for the file.
fn change<T>(f: impl FnOnce(&mut LastAlerts) -> T) -> Option<T> {
    let base = sessions::base_dir()?;
    create_private(&base)
        .inspect_err(|e| debug!("can't make {base:?}: {e}"))
        .ok()?;
    let _lock = sessions::lock(&base);
    let path = base.join("last-alerts.json");
    let mut last = fs::read(&path)
        .ok()
        .and_then(|json| serde_json::from_slice(&json).ok())
        .unwrap_or_default();
    let result = f(&mut last);
    let written = serde_json::to_vec(&last)
        .map_err(Into::into)
        .and_then(|json| fs::write(&path, json));
    if let Err(e) = written {
        debug!("can't write {path:?}: {e}");
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_secs(10);

    #[test]
    fn one_alert_per_interval_does_everything() {
        let mut last = LastAlerts::new();
        let turns = [100.0, 100.0, 105.0, 109.9, 110.0, 119.0, 121.0]
            .map(|now| take_turn(&mut last, "idle_prompt", INTERVAL, now));
        // The ones in between don't make the wait longer.
        assert_eq!(turns, [true, false, false, false, true, false, true]);
    }

    #[test]
    fn each_type_has_its_own_turn() {
        let mut last = LastAlerts::new();
        assert!(take_turn(&mut last, "idle_prompt", INTERVAL, 100.0));
        assert!(take_turn(&mut last, "permission_prompt", INTERVAL, 101.0));
        assert!(!take_turn(&mut last, "idle_prompt", INTERVAL, 102.0));
    }

    #[test]
    fn a_time_from_before_a_reboot_holds_nothing_back() {
        let mut last = LastAlerts::from([("idle_prompt".to_string(), 5000.0)]);
        assert!(take_turn(&mut last, "idle_prompt", INTERVAL, 60.0));
        assert_eq!(last["idle_prompt"], 60.0);
    }
}

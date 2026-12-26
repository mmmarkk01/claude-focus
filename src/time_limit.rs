//! Questions to other programs, with a limit on the time they may take. What is
//! asked can hang, and an alert must not wait for that.

use std::fmt::Display;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::debug_log::debug;

/// How long what we ask gets to answer, connecting to it included.
const LIMIT: Duration = Duration::from_secs(1);

/// The same for `doctor`, which nobody's alert is waiting for: something that is
/// only slow shouldn't be reported as not answering.
pub(crate) const DOCTOR_LIMIT: Duration = Duration::from_secs(3);

/// An answer that is still on its way.
struct Pending<T> {
    answer: Option<Receiver<T>>,
    deadline: Instant,
}

impl<T: Send + 'static> Pending<T> {
    /// Run `work` on a thread of its own, giving it until `limit` from now. A
    /// thread that is out of time is left behind; it ends with the process.
    fn start(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Self {
        let deadline = Instant::now() + limit;
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new().spawn(move || {
            let _ = tx.send(work());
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

/// What `work` returns. `None` if that takes longer than `limit`, or if it
/// panics.
pub(crate) fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    Pending::start(limit, work).wait()
}

/// The answer that `question` gets from `whom`. `None` when there is none in
/// time; the debug log says why.
pub(crate) fn ask<T: Send + 'static, E: Display + Send + 'static>(
    whom: &str,
    question: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Option<T> {
    match within(LIMIT, question) {
        Some(Ok(answer)) => return Some(answer),
        Some(Err(e)) => debug!("asking {whom} failed: {e:#}"),
        None => debug!("{whom} didn't answer within {LIMIT:?}"),
    }
    None
}

/// Exit with 0 after `limit`, whatever the rest is still doing by then.
pub(crate) fn exit_after(limit: Duration) {
    let _ = std::thread::Builder::new().spawn(move || {
        std::thread::sleep(limit);
        try_to_log(format!("giving up: not done within {limit:?}"));
        std::process::exit(0);
    });
}

/// `debug!` for when something went wrong that may have to do with the log: don't
/// wait for it long.
pub(crate) fn try_to_log(line: String) {
    within(Duration::from_millis(200), move || debug!("{line}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_answer_is_given_up_on_at_its_deadline() {
        let start = Instant::now();
        let never = Pending::start(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(60));
        });
        assert_eq!(never.wait(), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_answer_that_came_in_time_counts_after_the_deadline() {
        let pending = Pending::start(Duration::from_millis(100), || 7);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(pending.wait(), Some(7));
    }

    #[test]
    fn a_question_that_panics_has_no_answer() {
        assert_eq!(within(LIMIT, || -> u8 { panic!("on purpose") }), None);
    }
}

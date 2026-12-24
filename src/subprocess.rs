//! Waiting for a helper program without letting it hold up the hook.

use std::process::{Child, Output};
use std::time::{Duration, Instant};

/// What `child` printed, once it exits. `None` when it is still running at
/// `deadline` (it is then killed) or can't be read. A child that has already
/// exited is read even after the deadline. Only for programs whose few lines of
/// output fit in the pipes: they are read after the exit.
pub(crate) fn output_by(mut child: Child, deadline: Instant) -> Option<Output> {
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if Instant::now() >= deadline {
            kill(&mut child);
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    child.wait_with_output().ok()
}

/// Stop `child`, if it still runs, and reap it.
pub(crate) fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

//! Running helper programs without letting them hold up the hook.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::debug_log::{self, debug};

/// Start `cmd` and leave it to run on its own: apart from our terminal's
/// signals, without input, and with only the debug log to read its errors.
pub(crate) fn start_detached(cmd: &mut Command) -> Result<()> {
    spawn_detached(cmd.stdin(Stdio::null()).stderr(debug_log::stderr())).map(drop)
}

/// Start this program again with `args`, to go on after the hook has exited. It
/// can read `input`.
pub(crate) fn start_ourselves(args: &[String], input: &str) -> Result<()> {
    let exe = std::env::current_exe()
        .inspect_err(|e| debug!("can't find our own program to start it again: {e}"))?;
    let mut cmd = Command::new(exe);
    // It writes its errors to the debug log by itself.
    cmd.args(args).stdin(Stdio::piped()).stderr(Stdio::null());
    let mut child = spawn_detached(&mut cmd)?;
    let mut stdin = child.stdin.take().ok_or(ErrorKind::BrokenPipe)?;
    stdin.write_all(input.as_bytes())
}

fn spawn_detached(cmd: &mut Command) -> Result<Child> {
    let child = cmd.process_group(0).stdout(Stdio::null()).spawn();
    // Not its arguments: notify-send's hold what Claude says.
    let program = cmd.get_program().display();
    match &child {
        Ok(child) => debug!("started {program} [{}]", child.id()),
        Err(e) => debug!("can't start {program}: {e}"),
    }
    child
}

/// Run `cmd` to its end and return what it printed. After `limit` it is killed,
/// which is an error. The debug log tells how it went, `cmd`'s arguments included.
pub(crate) fn output_within(cmd: &mut Command, limit: Duration) -> Result<Output> {
    let output = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|child| {
            output_by(child, Instant::now() + limit).ok_or_else(|| {
                Error::new(ErrorKind::TimedOut, format!("no answer within {limit:?}"))
            })
        });
    match &output {
        Ok(out) => debug!(
            "{cmd:?}: {} {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => debug!("{cmd:?}: {e}"),
    }
    output
}

/// Wait until `deadline` for `child` to exit and return its output. When it
/// doesn't, it is killed and the answer is `None`. That is also the answer when
/// it leaves a program behind that keeps its output open. A child that has
/// already exited is read even after the deadline.
pub(crate) fn output_by(mut child: Child, deadline: Instant) -> Option<Output> {
    let stdout = read_in_background(child.stdout.take());
    let stderr = read_in_background(child.stderr.take());
    let status = loop {
        // It isn't ours to wait for, or to kill, when we ignore SIGCHLD.
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if Instant::now() >= deadline {
            kill(&mut child);
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    // All it printed is in the pipes by now, so this only has to be long enough
    // for the threads to get their turn, on a very busy computer too.
    let deadline = deadline.max(Instant::now() + Duration::from_secs(1));
    let time_left = || deadline.saturating_duration_since(Instant::now());
    Some(Output {
        status,
        stdout: stdout.recv_timeout(time_left()).ok()?,
        stderr: stderr.recv_timeout(time_left()).ok()?,
    })
}

/// Read `pipe` to its end on a thread, which sends what it read.
fn read_in_background(pipe: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    // If no thread can be started, the receiver finds the sender gone.
    let _ = std::thread::Builder::new().spawn(move || {
        let mut all = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut all);
        }
        let _ = sender.send(all);
    });
    receiver
}

/// Stop `child`, if it still runs, and reap it.
pub(crate) fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_answers_in_time_is_read() {
        let mut cmd = Command::new("sh");
        let out = output_within(cmd.args(["-c", "echo hi"]), Duration::from_secs(5)).unwrap();
        assert_eq!(out.stdout, b"hi\n");
    }

    #[test]
    fn a_program_that_is_done_is_read_after_the_deadline() {
        let mut cmd = Command::new("echo");
        let mut child = cmd.arg("hi").stdout(Stdio::piped()).spawn().unwrap();
        child.wait().unwrap();
        let out = output_by(child, Instant::now()).unwrap();
        assert_eq!(out.stdout, b"hi\n");
    }

    #[test]
    fn output_that_does_not_fit_in_the_pipe_is_read() {
        let mut cmd = Command::new("head");
        cmd.args(["-c", "1000000", "/dev/zero"]);
        let out = output_within(&mut cmd, Duration::from_secs(5)).unwrap();
        assert_eq!(out.stdout.len(), 1_000_000);
    }

    #[test]
    fn a_program_left_behind_does_not_extend_the_limit() {
        let start = Instant::now();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 5 & echo hi"]);
        let e = output_within(&mut cmd, Duration::from_millis(200)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_program_that_hangs_is_an_error() {
        let start = Instant::now();
        let mut cmd = Command::new("sleep");
        let e = output_within(cmd.arg("30"), Duration::from_millis(50)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
        assert_eq!(e.to_string(), "no answer within 50ms");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

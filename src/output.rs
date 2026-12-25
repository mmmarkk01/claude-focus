//! Printing that copes with a reader that is gone.
//!
//! `println!` and `eprintln!` panic when they can't write, so
//! `claude-focus doctor | head -n 1` would end in a crash message and exit
//! code 101. Clippy keeps both out of the code (see `[lints]` in Cargo.toml).

use std::fmt::Arguments;
use std::io::{self, ErrorKind, Write};

use crate::debug_log::debug;

/// `println!` for commands. It doesn't matter if nobody reads the output any
/// more, but not being able to write it for another reason (a full disk) ends
/// the program. The hook must not use it: see `hook_line`.
macro_rules! outln {
    ($($arg:tt)*) => { $crate::output::print_line(format_args!($($arg)*)) };
}

/// `eprintln!`, except that a message nobody can read is dropped. It goes in the
/// debug log too, since nobody sees what the hook prints.
macro_rules! errln {
    ($($arg:tt)*) => { $crate::output::print_error_line(format_args!($($arg)*)) };
}

pub(crate) use {errln, outln};

/// Behind `outln!`.
pub fn print_line(line: Arguments) {
    match writeln!(io::stdout(), "{line}") {
        // The reader has all it wanted. The command goes on, so that it still
        // does its work, and its exit code still says whether that went well.
        Err(e) if e.kind() == ErrorKind::BrokenPipe => {}
        Err(e) => {
            errln!("claude-focus: can't write the output: {e}");
            std::process::exit(1);
        }
        Ok(()) => {}
    }
}

/// Behind `errln!`.
pub fn print_error_line(line: Arguments) {
    let _ = writeln!(io::stderr(), "{line}");
    debug!("{line}");
}

/// Print a line for Claude Code. Failing to is only logged, because the hook
/// always exits 0.
pub fn hook_line(line: &str) {
    if let Err(e) = writeln!(io::stdout(), "{line}") {
        debug!("can't give Claude Code the title: {e}");
    }
}

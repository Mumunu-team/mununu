//! What a command does when its output cannot be written (mununu#1527).
//!
//! `println!` panics when the write fails, so `mununu … | head` could end with a panic message
//! and exit 101. [`run`] wraps a program's `main`: a reader that closed the pipe ends the run
//! with no message and [`CLOSED_OUTPUT_EXIT`]; any other failed write (a full disk) is one line
//! on stderr and exit 1.
//!
//! `SIGPIPE` is deliberately not reset to its default: mununu writes to the stdin of solvers,
//! and one that exits early must not kill the run. The panic is caught, and not turned into an
//! `exit` inside the hook, so that what the run holds (a solver process, a scratch directory)
//! is dropped; for the same reason a request of `mununu server` whose log line cannot be
//! written ends alone.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::OnceLock;

/// Exit code of a run whose output was closed before it was complete: what a shell reports for
/// a program ended by `SIGPIPE` (128 + 13). No verdict has this code, so a cut report never
/// reads as a pass.
pub const CLOSED_OUTPUT_EXIT: i32 = 141;

/// Why an output could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Failure {
    /// The reader closed the pipe.
    Closed,
    /// Anything else, with the system's words.
    Other(String),
}

/// The first failed write of this process.
static FAILURE: OnceLock<Failure> = OnceLock::new();

/// The failed write a panic message is about, `None` for any other panic. The standard library
/// gives the error only as text, so the code of a closed pipe is read from it.
fn failed_write(message: &str) -> Option<Failure> {
    let error = ["stdout", "stderr"]
        .iter()
        .find_map(|s| message.strip_prefix(&format!("failed printing to {s}: ")))?;
    // EPIPE; on Windows ERROR_BROKEN_PIPE and ERROR_NO_DATA.
    let closed: &[&str] = if cfg!(windows) {
        &["(os error 109)", "(os error 232)"]
    } else {
        &["(os error 32)"]
    };
    Some(if closed.iter().any(|code| error.ends_with(code)) {
        Failure::Closed
    } else {
        Failure::Other(error.to_string())
    })
}

/// Runs the body of `main`. Returns when `body` does; ends the process when an output of the
/// run could not be written. Any other panic goes on as it would without this.
pub fn run(body: impl FnOnce()) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        match info
            .payload()
            .downcast_ref::<String>()
            .and_then(|m| failed_write(m))
        {
            Some(failure) => {
                let _ = FAILURE.set(failure);
            }
            None => previous(info),
        }
    }));
    let Err(panic) = catch_unwind(AssertUnwindSafe(body)) else {
        return;
    };
    match FAILURE.get() {
        Some(Failure::Closed) => std::process::exit(CLOSED_OUTPUT_EXIT),
        Some(Failure::Other(error)) => {
            use std::io::Write;
            // Not `eprintln!`: stderr may be the output that cannot be written.
            let _ = writeln!(
                std::io::stderr(),
                "the output could not be written, so the report is not complete: {error}"
            );
            std::process::exit(1)
        }
        None => resume_unwind(panic),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x1527_a_panic_is_read_as_a_failed_write_only_when_it_is_one() {
        let closed = if cfg!(windows) { 232 } else { 32 };
        for (message, expected) in [
            (
                format!("failed printing to stdout: closed (os error {closed})"),
                Some(Failure::Closed),
            ),
            (
                format!("failed printing to stderr: closed (os error {closed})"),
                Some(Failure::Closed),
            ),
            (
                "failed printing to stdout: No space left on device (os error 28)".to_string(),
                Some(Failure::Other(
                    "No space left on device (os error 28)".to_string(),
                )),
            ),
            (format!("a solver said: closed (os error {closed})"), None),
            ("index out of bounds".to_string(), None),
        ] {
            assert_eq!(failed_write(&message), expected, "{message}");
        }
    }
}

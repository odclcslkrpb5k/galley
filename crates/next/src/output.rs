//! The only place this program writes to stdout or stderr, as the app's `output.rs`.
#![expect(
    clippy::disallowed_methods,
    reason = "this module is the one sanctioned writer to stdout and stderr"
)]

use std::fmt::Display;
use std::io::Write as _;

pub(crate) fn report_error(message: impl Display) {
    #[expect(
        clippy::let_underscore_must_use,
        reason = "if stderr cannot be written there is nowhere left to report that"
    )]
    let _ = writeln!(std::io::stderr().lock(), "galley-next: {message}");
}

/// Writes one line. Returns whether it was written.
#[must_use]
pub(crate) fn print_line(line: impl Display) -> bool {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}").is_ok() && stdout.flush().is_ok()
}

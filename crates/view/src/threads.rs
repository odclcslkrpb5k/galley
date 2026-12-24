//! What a panic ends. One in our own code ends the program, on whichever thread it comes: a window whose
//! loader or layout thread is gone would stand there half working. One in work on what strangers made (an
//! image) ends that work alone, where the caller says so.
//!
//! Galley's release build aborts at any panic, so there this changes nothing. `galley-next` unwinds, so that
//! `contained` can work, and needs `start` (clippy.toml refuses the standard library's own ways).

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::abort;
use std::thread::{Builder, JoinHandle};

/// Does the work, or gives `None` if it panics. Nothing it was changing may be used afterwards.
pub fn contained<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// Does the work; a panic in it ends the program.
pub fn whole<T>(work: impl FnOnce() -> T) -> T {
    // What went wrong has been written to stderr by then (the panic hook).
    contained(work).unwrap_or_else(|| abort())
}

/// Starts a thread, a panic on which ends the program.
///
/// # Panics
/// If the system gives no thread, as `std::thread::spawn`.
pub fn start<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    #[expect(
        clippy::disallowed_methods,
        reason = "one of the two places that start threads: a panic ends the program"
    )]
    std::thread::spawn(move || whole(work))
}

/// `start` with a name for the thread.
///
/// # Errors
/// If the system gives no thread.
pub fn start_named<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    let thread = Builder::new().name(name.to_owned());
    #[expect(
        clippy::disallowed_methods,
        reason = "one of the two places that start threads: a panic ends the program"
    )]
    thread.spawn(move || whole(work))
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::Command;

    use super::*;

    /// Set in a copy of this test's process that is to panic, to where.
    const PANIC: &str = "GALLEY_TEST_PANIC";
    const SIGABRT: i32 = 6;

    #[test]
    fn a_contained_panic_costs_its_work_alone() {
        assert_eq!(contained(|| 7), Some(7));
        assert_eq!(contained(|| -> u8 { panic!("on purpose") }), None);
        // One on a thread that the work started and waits for, as the JPEG decoder does.
        let threaded = contained(|| {
            std::thread::scope(|scope| {
                scope.spawn(|| panic!("on purpose"));
            });
        });
        assert_eq!(threaded, None);
        assert_eq!(start(|| 7).join().ok(), Some(7));
        let named = start_named("seven", || std::thread::current().name().map(str::to_owned));
        let name = named.expect("a thread").join().expect("its end");
        assert_eq!(name.as_deref(), Some("seven"));
    }

    #[test]
    fn a_panic_elsewhere_ends_the_program() {
        let bad = || -> u8 { panic!("on purpose") };
        match std::env::var(PANIC).as_deref() {
            Ok("whole") => drop(whole(bad)),
            Ok("start") => drop(start(bad).join()),
            Ok("named") => drop(start_named("bad", bad).map(JoinHandle::join)),
            Ok(_) | Err(_) => {
                for place in ["whole", "start", "named"] {
                    let copy = Command::new(std::env::current_exe().expect("this program"))
                        .args([
                            "--exact",
                            "threads::tests::a_panic_elsewhere_ends_the_program",
                        ])
                        .env(PANIC, place)
                        .output()
                        .expect("a copy that ran");
                    assert_eq!(copy.status.signal(), Some(SIGABRT), "{place}: {copy:?}");
                }
            }
        }
    }
}

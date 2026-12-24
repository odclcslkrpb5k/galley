//! Watching a file, and reading it again when it was saved. A thread waits on the file's folder
//! (its target's, if it is a symlink), which sees an editor's way of saving, a new file renamed over
//! the old one, as well as a file written in place. `galley_view::saving` says how long to wait for
//! more; reading and parsing happen on the thread too.

use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use galley_view::loading::{LoadError, Loaded, load};
use galley_view::saving::{CONFIRM_EMPTY, Change, delay};
use galley_view::threads;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

/// Room for a few hundred events at once.
const BUFFER: usize = 16 * 1024;

/// How often to look whether a folder that went away is back, and how many times: ten minutes.
const RETRY_EVERY: Duration = Duration::from_secs(1);
const RETRIES: u32 = 600;

/// What became of a file that was read again.
pub(crate) type Reread = Result<Loaded, LoadError>;

/// Watches a file on a thread, and calls `tell` each time it was changed, until that returns false.
///
/// # Errors
/// When it cannot be watched.
pub(crate) fn watch(path: &Path, tell: impl Fn() -> bool + Send + 'static) -> Result<(), Errno> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_missing| path.to_path_buf());
    let folder = target.parent().unwrap_or_else(|| Path::new("/"));
    let name = target.file_name().ok_or(Errno::ISDIR)?.to_owned();
    let folder = folder.to_owned();
    let mut events = begin(&folder)?;
    drop(threads::start(move || {
        loop {
            while let Ok(()) = wait(&events, &name) {
                if !tell() {
                    return;
                }
            }
            // The folder is gone, which is told, and may come back: a checkout or a build made it anew.
            if !tell() {
                return;
            }
            let Some(again) = (0..RETRIES).find_map(|_| {
                thread::sleep(RETRY_EVERY);
                begin(&folder).ok()
            }) else {
                return;
            };
            events = again;
            if !tell() {
                return;
            }
        }
    }));
    Ok(())
}

/// Has the kernel tell of what happens in a folder.
fn begin(folder: &Path) -> Result<OwnedFd, Errno> {
    let events = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    let kinds = WatchFlags::CLOSE_WRITE
        | WatchFlags::MODIFY
        | WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_TO
        | WatchFlags::MOVE_SELF
        | WatchFlags::MOVED_FROM;
    inotify::add_watch(&events, folder, kinds | WatchFlags::ONLYDIR)?;
    Ok(events)
}

/// Reads a file that was saved. An empty one is read once more after a while: a writer that empties a
/// file before it fills it has not come far.
pub(crate) fn reread(path: &Path) -> Reread {
    let loaded = load(path)?;
    if loaded.paints.is_empty() {
        thread::sleep(CONFIRM_EMPTY);
        return load(path);
    }
    Ok(loaded)
}

/// Returns when the file called `name` has changed and is worth reading.
fn wait(events: &OwnedFd, name: &OsStr) -> Result<(), Errno> {
    // When it is to be read, and when the first change was seen.
    let mut due: Option<(Instant, Instant)> = None;
    loop {
        let now = Instant::now();
        let left = due.map(|(at, _)| at.saturating_duration_since(now));
        if left == Some(Duration::ZERO) {
            return Ok(());
        }
        // Rounded up by a millisecond, so that a wait never ends just before its time again and again.
        let left = left.and_then(|left| Timespec::try_from(left + Duration::from_millis(1)).ok());
        match poll(&mut [PollFd::new(events, PollFlags::IN)], left.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(why) => return Err(why),
        }
        if let Some(change) = changes(events, name)? {
            let now = Instant::now();
            let first = due.map_or(now, |(_, first)| first);
            due = Some((now + delay(change, first, now), first));
        }
    }
}

/// The last change of the file among the events that wait, if any.
fn changes(events: &OwnedFd, name: &OsStr) -> Result<Option<Change>, Errno> {
    let mut buffer = [MaybeUninit::uninit(); BUFFER];
    let mut reader = inotify::Reader::new(events, &mut buffer);
    let mut last = None;
    loop {
        match reader.next() {
            Ok(event) => {
                // The folder itself is gone, and with it the watch; or it has another name now.
                if event
                    .events()
                    .intersects(ReadFlags::IGNORED | ReadFlags::MOVE_SELF)
                {
                    return Err(Errno::NOENT);
                }
                let is_ours = event
                    .file_name()
                    .is_some_and(|of| of.to_bytes() == name.as_bytes());
                // Too many to keep: ours may have been among them.
                if is_ours || event.events().contains(ReadFlags::QUEUE_OVERFLOW) {
                    last = Some(if event.events().contains(ReadFlags::MODIFY) {
                        Change::Writing
                    } else {
                        Change::Done
                    });
                }
            }
            Err(Errno::AGAIN) => return Ok(last),
            Err(Errno::INTR) => {}
            Err(why) => return Err(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Receiver};

    const LONG: Duration = Duration::from_secs(10);

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("galley-next-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    /// The leaves of the file each time it was read, or `None` when it could not be.
    fn watched(path: &Path) -> Receiver<Option<usize>> {
        let (sender, receiver) = mpsc::channel();
        let file = path.to_path_buf();
        watch(path, move || {
            sender
                .send(reread(&file).ok().map(|loaded| loaded.paints.len()))
                .is_ok()
        })
        .expect("watched");
        receiver
    }

    /// Whether this is what is read in the end; a folder may be looked at while it is being made.
    fn comes(read: &Receiver<Option<usize>>, wanted: Option<usize>) -> bool {
        (0..4).any(|_| read.recv_timeout(LONG) == Ok(wanted))
    }

    #[test]
    fn a_file_is_read_again_however_it_is_saved() {
        let folder = folder("saved");
        let file = folder.join("a.md");
        std::fs::write(&file, "one\n").expect("written");
        let read = watched(&file);
        // In place.
        std::fs::write(&file, "one\n\ntwo\n").expect("written");
        assert_eq!(read.recv_timeout(LONG), Ok(Some(2)));
        // Another file: nothing.
        std::fs::write(folder.join("b.md"), "x\n").expect("written");
        assert!(read.recv_timeout(Duration::from_millis(600)).is_err());
        // A new file renamed over it.
        std::fs::write(folder.join("new"), "1\n\n2\n\n3\n").expect("written");
        std::fs::rename(folder.join("new"), &file).expect("renamed");
        assert_eq!(read.recv_timeout(LONG), Ok(Some(3)));
        // Removed, and back.
        std::fs::remove_file(&file).expect("removed");
        assert_eq!(read.recv_timeout(LONG), Ok(None));
        std::fs::write(&file, "back\n").expect("written");
        assert_eq!(read.recv_timeout(LONG), Ok(Some(1)));
        std::fs::remove_dir_all(&folder).expect("clean up");
    }

    #[test]
    fn a_folder_made_anew_is_watched_again() {
        let folder = folder("anew");
        let (docs, old) = (folder.join("docs"), folder.join("old"));
        std::fs::create_dir_all(&docs).expect("a folder");
        let file = docs.join("a.md");
        std::fs::write(&file, "one\n").expect("written");
        let read = watched(&file);
        // Out of the way under another name, and there again with other contents.
        std::fs::rename(&docs, &old).expect("moved");
        std::fs::create_dir_all(&docs).expect("a folder");
        std::fs::write(&file, "one\n\ntwo\n").expect("written");
        assert!(comes(&read, Some(2)));
        // And watched as before.
        std::fs::write(&file, "1\n\n2\n\n3\n").expect("written");
        assert!(comes(&read, Some(3)));
        // Removed, which is told, and there again.
        std::fs::remove_dir_all(&docs).expect("removed");
        assert!(comes(&read, None));
        std::fs::create_dir_all(&docs).expect("a folder");
        std::fs::write(&file, "back\n").expect("written");
        assert!(comes(&read, Some(1)));
        std::fs::remove_dir_all(&folder).expect("clean up");
    }

    #[test]
    fn a_link_is_watched_where_it_leads() {
        let folder = folder("link");
        std::fs::create_dir_all(folder.join("there")).expect("a folder");
        let (file, link) = (folder.join("there/a.md"), folder.join("link.md"));
        std::fs::write(&file, "one\n").expect("written");
        std::os::unix::fs::symlink(&file, &link).expect("linked");
        let read = watched(&link);
        std::fs::write(&file, "one\n\ntwo\n").expect("written");
        assert_eq!(read.recv_timeout(LONG), Ok(Some(2)));
        std::fs::remove_dir_all(&folder).expect("clean up");
    }

    #[test]
    fn a_file_in_no_folder_cannot_be_watched() {
        let nowhere = Path::new("/nonexistent/galley/a.md");
        assert_eq!(watch(nowhere, || true), Err(Errno::NOENT));
    }
}

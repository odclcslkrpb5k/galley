//! Opening things in other programs: web links in the browser, files with their application, and
//! the document in the text editor. The desktop's own commands do it (`xdg-open`, `gio`,
//! `gtk-launch`), started with the desktop's leave to come up in front. They run on a thread: some
//! take a while.
//!
//! The rules are the GTK version's (`galley_view::links`): nothing that is a program or launcher is
//! opened, and what an application might run as one is not opened by itself. That version then lets
//! the user choose the application; here the file's folder opens.

use std::ffi::OsStr;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use galley_view::links::{self, Launch};
use paranoid_ui::LaunchToken;

/// Ourselves, never the editor.
const OURS: &str = "galley.desktop";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outside {
    Uri(String),
    File(PathBuf),
    /// The document, in the text editor.
    Editor(PathBuf),
}

impl std::fmt::Display for Outside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Uri(uri) => f.write_str(uri),
            Self::File(path) | Self::Editor(path) => path.display().fmt(f),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum OutsideError {
    #[error("cannot open {0}: {1}")]
    Read(PathBuf, std::io::ErrorKind),
    #[error("not opening {0}: it is a program or launcher")]
    Program(PathBuf),
    #[error("not opening {0:?}: its name has control characters")]
    Name(PathBuf),
    #[error("no application to edit text with (set one for plain text files)")]
    NoEditor,
    #[error("{0} is needed to open that ({1})")]
    NoCommand(&'static str, std::io::ErrorKind),
    #[error("{0} could not open {1}")]
    Failed(&'static str, String),
}

/// Whether a file may be opened at all. A name with a line end could pass for a line of what `gio`
/// prints about it, if `gio` did not show line ends as arrows (2.88.0 does).
pub(crate) fn check(path: &Path) -> Result<(), OutsideError> {
    if path.as_os_str().as_bytes().iter().any(u8::is_ascii_control) {
        return Err(OutsideError::Name(path.to_path_buf()));
    }
    let metadata = std::fs::metadata(path)
        .map_err(|why| OutsideError::Read(path.to_path_buf(), why.kind()))?;
    if links::safe_to_open(path, &metadata) {
        Ok(())
    } else {
        Err(OutsideError::Program(path.to_path_buf()))
    }
}

/// Opens it. Returns what the user should know: that something else was opened instead.
pub(crate) fn open(what: &Outside, token: &LaunchToken) -> Result<Option<String>, OutsideError> {
    let opened = match what {
        Outside::Uri(uri) => start("xdg-open", &[uri.as_ref()], token).map(|()| None),
        Outside::File(path) => open_file(path, token),
        Outside::Editor(path) => edit(path, token).map(|()| None),
    };
    opened.inspect_err(|_| token.failed())
}

fn open_file(path: &Path, token: &LaunchToken) -> Result<Option<String>, OutsideError> {
    // An absolute path never looks like an option.
    let path = std::path::absolute(path)
        .map_err(|why| OutsideError::Read(path.to_path_buf(), why.kind()))?;
    // Looked at again: the click was a while ago.
    check(&path)?;
    let args = ["info", "-a", "standard::content-type"].map(OsStr::new);
    let info = ask("gio", &[&args[..], &[path.as_os_str()]].concat())?;
    if links::launch(content_type(&info)) == Launch::Default {
        return start("xdg-open", &[path.as_os_str()], token).map(|()| None);
    }
    let folder = path.parent().unwrap_or_else(|| Path::new("/"));
    start("xdg-open", &[folder.as_os_str()], token)?;
    Ok(Some(format!(
        "{} might be run by its application: its folder is open instead",
        path.display()
    )))
}

fn edit(path: &Path, token: &LaunchToken) -> Result<(), OutsideError> {
    let path = std::path::absolute(path)
        .map_err(|why| OutsideError::Read(path.to_path_buf(), why.kind()))?;
    let known = ask("gio", &["mime", "text/plain"].map(OsStr::new))?;
    let (default, handlers) = applications(&known);
    let editor = links::editor(default, &handlers, OURS).ok_or(OutsideError::NoEditor)?;
    start("gtk-launch", &[editor.as_ref(), path.as_os_str()], token)
}

/// Runs a command that opens something, and waits for it: it ends when that is on its way.
fn start(name: &'static str, args: &[&OsStr], token: &LaunchToken) -> Result<(), OutsideError> {
    let mut command = Command::new(name);
    command.args(args).stdin(Stdio::null());
    token.give_to(&mut command);
    let ended = command
        .status()
        .map_err(|why| OutsideError::NoCommand(name, why.kind()))?;
    if ended.success() {
        return Ok(());
    }
    let what = args.last().map(|last| last.to_string_lossy().into_owned());
    Err(OutsideError::Failed(name, what.unwrap_or_default()))
}

/// What a command prints, in English.
fn ask(name: &'static str, args: &[&OsStr]) -> Result<String, OutsideError> {
    let mut command = Command::new(name);
    command
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null());
    paranoid_ui::without_token(&mut command);
    let output = command
        .output()
        .map_err(|why| OutsideError::NoCommand(name, why.kind()))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The type in what `gio info` printed: the last line, after those that name the file. None is one that no application gets by itself.
fn content_type(info: &str) -> &str {
    info.lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("standard::content-type:"))
        .map_or("", str::trim)
}

/// The default application and all of them, by their desktop files, in what `gio mime` printed.
fn applications(known: &str) -> (Option<&str>, Vec<&str>) {
    let is_name = |name: &&str| name.ends_with(".desktop") && !name.starts_with('-');
    let mut lines = known.lines();
    let first = lines.next().and_then(|line| line.rsplit_once(": "));
    let default = first.map(|(_, name)| name.trim()).filter(is_name);
    let listed = lines.filter(|line| line.starts_with('\t')).map(str::trim);
    (default, listed.filter(is_name).collect())
}

/// The files of this machine in a `text/uri-list`, which another program wrote.
pub(crate) fn dropped_files(list: &[u8]) -> Vec<PathBuf> {
    list.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let line = line.trim_ascii();
            let path = line
                .strip_prefix(b"file://localhost/")
                .or_else(|| line.strip_prefix(b"file:///"))?;
            let mut bytes = b"/".to_vec();
            bytes.extend(unescaped(path)?);
            (!bytes.contains(&0)).then(|| PathBuf::from(std::ffi::OsString::from_vec(bytes)))
        })
        .collect()
}

/// `%20` and the like as bytes; `None` for one that is not whole.
fn unescaped(text: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.iter();
    while let Some(&byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let mut digit = || char::from(*rest.next()?).to_digit(16);
        let (high, low) = (digit()?, digit()?);
        bytes.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_gio_prints_is_understood() {
        let known = "Default application for “text/plain”: org.xfce.mousepad.desktop\n\
                     Registered applications:\n\torg.xfce.mousepad.desktop\n\tvim.desktop\n\
                     Recommended applications:\n\tvim.desktop\n";
        let (default, all) = applications(known);
        assert_eq!(default, Some("org.xfce.mousepad.desktop"));
        assert_eq!(
            all,
            ["org.xfce.mousepad.desktop", "vim.desktop", "vim.desktop"]
        );
        let none = "No default applications for “text/plain”\nNo registered applications\n";
        assert_eq!(applications(none), (None, vec![]));
        assert_eq!(applications(""), (None, vec![]));
        let info = "uri: file:///x\nattributes:\n  standard::content-type: image/png\n";
        assert_eq!(content_type(info), "image/png");
        assert_eq!(links::launch(content_type("")), Launch::Ask);
        // A file's name cannot say what its type is.
        let info = "local path: /a\nstandard::content-type: image/png\nb.exe\nattributes:\n  \
                    standard::content-type: application/x-dosexec\n";
        assert_eq!(content_type(info), "application/x-dosexec");
    }

    #[test]
    fn dropped_files_are_those_of_this_machine() {
        let list = b"# a comment\r\nfile:///a/b%20c.md\r\nfile://localhost/d.md\r\n\
                     file://elsewhere/e.md\r\nhttps://x.org/f.md\r\nfile:///g%2\r\nfile:///h%00\r\n\
                     file:///%C3%A9%ff.md";
        let files = dropped_files(list);
        let odd = PathBuf::from(std::ffi::OsString::from_vec(b"/\xc3\xa9\xff.md".to_vec()));
        assert_eq!(files, [PathBuf::from("/a/b c.md"), "/d.md".into(), odd]);
        assert_eq!(dropped_files(b""), Vec::<PathBuf>::new());
    }

    #[test]
    fn programs_and_missing_files_are_not_opened() {
        assert!(matches!(
            check(Path::new("/bin/sh")),
            Err(OutsideError::Program(_))
        ));
        assert!(matches!(
            check(Path::new("/nonexistent/x")),
            Err(OutsideError::Read(..))
        ));
        assert!(check(Path::new("/etc")).is_ok());
        assert!(matches!(
            check(Path::new("/etc/a\nb")),
            Err(OutsideError::Name(_))
        ));
    }
}

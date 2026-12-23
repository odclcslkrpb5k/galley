//! Command-line arguments, parsed once at the boundary.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use crate::navigation;

pub const USAGE: &str = "\
usage: galley [OPTIONS] [--] [FILE]

With no FILE, the window waits for one: drop a Markdown file on it, or press Ctrl+O.

  --help                    show this and exit
  --version                 show the build (its commit) and exit
  --licenses                show the licences of the program and of what is built into it

options:
  --anchor=NAME             open at the heading or anchor NAME (as in FILE#NAME)
  --offline                 show remote images as placeholders: fetch nothing
  --theme=system|light|dark light or dark (default system: as the desktop says)
  --zoom=PERCENT            text size, 50 to 400 (default 100; Ctrl+plus, Ctrl+minus,
                            Ctrl+0 and Ctrl+wheel change it)
  --renderer=cairo|gl       GTK's renderer (default cairo, faster to first frame); overrides
                            GSK_RENDERER
  --exit-after-first-frame  print the probe report after the first frame and exit
  --bench-scroll            after the first frame, scroll to the end, report frame times, exit
  --t0=NS                   spawn time in CLOCK_REALTIME nanoseconds, for the startup report
  --screenshot=PATH         save the first frame as PNG
  --link-at=X,Y             with --exit-after-first-frame, report the link at that point
  --wait-images             with --exit-after-first-frame, report and screenshot once no image
                            is loading
  --wait-highlights         highlight all code; with --exit-after-first-frame, report and
                            screenshot once it is, with --check-heights compare after it is
  --press=KEY[,KEY...]      with --exit-after-first-frame, press GDK keys (Page_Down,
                            ctrl+plus) after the first frame, then report and screenshot the
                            next frame
  --report-after=SECONDS    with --exit-after-first-frame, report the view's state that many
                            seconds after the first frame (real input, from xdotool, in between)
  --rewrite-with=PATH       with --exit-after-first-frame, write PATH's contents over FILE after
                            the first frame, then report and screenshot once it has reloaded
  --click-at=X,Y            with --exit-after-first-frame, click there after the first frame
                            (links outside the document are reported, not opened), then
                            report and screenshot the next frame
  --drop=PATH               with --exit-after-first-frame, open PATH as a file dropped on the
                            window would be, then report and screenshot once it is shown
  --menu-at=X,Y             with --exit-after-first-frame, open the copy menu there, then
                            report its items and screenshot the next frame
  --copy=N                  with --menu-at, copy as the menu's item N (from 0) does
  --clipboard-to=PATH       with --exit-after-first-frame, write the clipboard's text to PATH
                            after acting (or at --report-after), then report
  --find=TEXT               with --exit-after-first-frame, open the find bar and type TEXT
                            (before any --press), then report the match and screenshot
  --empty-window            show no document, for measuring GTK's startup floor (no FILE)
  --check-heights           when the height worker finishes, compare its heights with layouts
                            made here, report mismatches and exit
  --no-prepare              do not lay out the first screen before allocation (measurement)
  --application             start with gtk::Application instead of gtk::init (measurement)

keys:
  Up, Down                  scroll a few lines
  Page Up, Page Down, Space, Shift+Space
                            scroll a page
  Home, End                 the top, the end
  Alt+Left, Backspace       back to where a link inside the document was followed from (the
                            mouse's back button too)
  Alt+Right                 forward again (the mouse's forward button too)
  right-click               copy: the code, link, image, paragraph or table row there, or the
                            whole document (code blocks also have a copy button)
  Ctrl+F                    find: type to find as you go; Return, Shift+Return (F3, Shift+F3,
                            Ctrl+G, Ctrl+Shift+G) for the next and previous match; Escape
                            closes
  Ctrl+O                    open another file in the window (or drop one on it; more than one
                            dropped, the rest open in windows of their own)
  Ctrl+E                    open the file in the text editor (plain text's default application)
  Ctrl+plus, Ctrl+minus, Ctrl+0, Ctrl+wheel
                            text size
  Ctrl+R, F5                reload (the file is also reloaded when it changes)
  Ctrl+W, Ctrl+Q            close";

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub file: Option<PathBuf>,
    /// Where to open the file: a heading's or `<a id>`'s name.
    pub anchor: Option<String>,
    /// Fetch no remote images.
    pub offline: bool,
    pub theme: Theme,
    /// Text size, as a factor.
    pub zoom: f64,
    pub mode: Mode,
    /// `None`: not given (see `renderer::env_changes`).
    pub renderer: Option<Renderer>,
    pub startup: Startup,
    pub probe: ProbeArgs,
}

/// The value of `--theme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// As the desktop says.
    #[default]
    System,
    Light,
    Dark,
}

/// The value of `--renderer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    Cairo,
    Gl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Document,
    /// No FILE: the logo, and a window waiting for a file to be dropped or chosen.
    Welcome,
    /// No document: GTK's startup floor (docs/perf-baseline.md).
    EmptyWindow,
    /// Print the usage and exit.
    Help,
    /// Print the build and exit.
    Version,
    /// Print the licence and third-party notices and exit.
    Licenses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    Application,
    PlainInit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent measurement switches, each its own option"
)]
pub struct ProbeArgs {
    pub exit_after_first_frame: bool,
    pub bench_scroll: bool,
    pub check_heights: bool,
    pub no_prepare: bool,
    /// Spawn time since the Unix epoch, as passed by scripts/bench-startup.
    pub t0: Option<Duration>,
    pub screenshot: Option<PathBuf>,
    /// A point of the window, in whole pixels, to report the link at after the first frame.
    pub link_at: Option<(i32, i32)>,
    /// A point to click after the first frame.
    pub click_at: Option<(i32, i32)>,
    /// Wait until no image is loading before reporting.
    pub wait_images: bool,
    /// Highlight all code, and wait until it is before reporting or checking heights.
    pub wait_highlights: bool,
    /// GDK key names (`Page_Down`, `ctrl+plus`) to press after the first frame.
    pub press: Vec<String>,
    /// A file whose contents are written over the document after the first frame.
    pub rewrite_with: Option<PathBuf>,
    /// Report the view's state this long after the first frame.
    pub report_after: Option<Duration>,
    /// A file opened after the first frame as a dropped one is.
    pub drop: Option<PathBuf>,
    /// A point to report the copy menu's items at, and the item to copy.
    pub menu_at: Option<(i32, i32)>,
    pub copy: Option<usize>,
    /// Where to write the clipboard's text once the probe has acted.
    pub clipboard_to: Option<PathBuf>,
    /// Text to type into the find bar after the first frame.
    pub find: Option<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum UsageError {
    #[error("unknown option {0}")]
    UnknownOption(String),
    #[error("an option is not valid UTF-8")]
    OptionNotUtf8,
    #[error("--t0 needs a whole number of nanoseconds")]
    BadT0,
    #[error("--link-at and --click-at need X,Y in whole pixels")]
    BadPoint,
    #[error("--renderer must be cairo or gl")]
    BadRenderer,
    #[error("--theme must be system, light or dark")]
    BadTheme,
    #[error("--zoom must be a whole percentage from 50 to 400")]
    BadZoom,
    #[error("--press needs key names, separated by commas")]
    BadKeys,
    #[error("--report-after needs a whole number of seconds")]
    BadReportAfter,
    #[error("--copy needs a menu item's number, from 0")]
    BadCopy,

    #[error("more than one FILE given")]
    ExtraFile,
}

/// Parses the arguments after the program name.
///
/// # Errors
/// An option that is unknown or has a value it cannot take, or a second FILE.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Args, UsageError> {
    let mut file = None;
    let mut anchor = None;
    let mut offline = false;
    let mut theme = Theme::System;
    let mut zoom = 1.0;
    let mut options_ended = false;
    let mut mode = Mode::Document;
    let mut renderer = None;
    // Plain gtk::init is the default: it skips GApplication's session-bus connection, measured
    // 20-45 ms faster to first frame in M0 (docs/perf-baseline.md).
    let mut startup = Startup::PlainInit;
    let mut probe = ProbeArgs::default();

    for arg in args {
        if !options_ended && arg == "--" {
            options_ended = true;
            continue;
        }
        if options_ended || !arg.as_encoded_bytes().starts_with(b"--") {
            if file.replace(PathBuf::from(arg)).is_some() {
                return Err(UsageError::ExtraFile);
            }
            continue;
        }
        let arg = arg
            .into_string()
            .map_err(|_not_utf8| UsageError::OptionNotUtf8)?;
        let (name, value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        match (name, value) {
            ("--application", None) => startup = Startup::Application,
            _ if probe_option(&mut probe, name, value)? => {}
            ("--anchor", Some(name)) => anchor = Some(name.to_owned()),
            ("--offline", None) => offline = true,
            ("--theme", Some("system")) => theme = Theme::System,
            ("--theme", Some("light")) => theme = Theme::Light,
            ("--theme", Some("dark")) => theme = Theme::Dark,
            ("--theme", Some(_)) => return Err(UsageError::BadTheme),
            ("--zoom", Some(percent)) => {
                zoom = percent
                    .parse::<u32>()
                    .ok()
                    .and_then(navigation::zoom_from_percent)
                    .ok_or(UsageError::BadZoom)?;
            }
            ("--empty-window", None) => mode = Mode::EmptyWindow,
            ("--help", None) => mode = Mode::Help,
            ("--version", None) => mode = Mode::Version,
            ("--licenses", None) => mode = Mode::Licenses,
            ("--renderer", Some("cairo")) => renderer = Some(Renderer::Cairo),
            ("--renderer", Some("gl")) => renderer = Some(Renderer::Gl),
            ("--renderer", Some(_)) => return Err(UsageError::BadRenderer),
            _ => return Err(UsageError::UnknownOption(name.to_owned())),
        }
    }

    if file.is_none() && mode == Mode::Document {
        mode = Mode::Welcome;
    }
    Ok(Args {
        file,
        anchor,
        offline,
        theme,
        zoom,
        mode,
        renderer,
        startup,
        probe,
    })
}

/// A measurement option (`ProbeArgs`): sets it and says so, or says it is not one.
fn probe_option(
    probe: &mut ProbeArgs,
    name: &str,
    value: Option<&str>,
) -> Result<bool, UsageError> {
    match (name, value) {
        ("--exit-after-first-frame", None) => probe.exit_after_first_frame = true,
        ("--bench-scroll", None) => probe.bench_scroll = true,
        ("--check-heights", None) => probe.check_heights = true,
        ("--no-prepare", None) => probe.no_prepare = true,
        ("--wait-images", None) => probe.wait_images = true,
        ("--wait-highlights", None) => probe.wait_highlights = true,
        ("--t0", Some(value)) => {
            let nanos = value
                .parse::<u64>()
                .map_err(|_not_a_number| UsageError::BadT0)?;
            probe.t0 = Some(Duration::from_nanos(nanos));
        }
        ("--screenshot", Some(path)) => probe.screenshot = Some(PathBuf::from(path)),
        ("--rewrite-with", Some(path)) => probe.rewrite_with = Some(PathBuf::from(path)),
        ("--drop", Some(path)) => probe.drop = Some(PathBuf::from(path)),
        ("--menu-at", Some(point)) => probe.menu_at = Some(parse_point(point)?),
        ("--copy", Some(index)) => {
            probe.copy = Some(index.parse().map_err(|_not_a_number| UsageError::BadCopy)?);
        }
        ("--clipboard-to", Some(path)) => probe.clipboard_to = Some(PathBuf::from(path)),
        ("--find", Some(text)) => probe.find = Some(text.to_owned()),
        ("--report-after", Some(seconds)) => {
            let seconds = seconds
                .parse::<u64>()
                .map_err(|_not_a_number| UsageError::BadReportAfter)?;
            probe.report_after = Some(Duration::from_secs(seconds));
        }
        ("--press", Some(keys)) => {
            probe.press = keys.split(',').map(str::trim).map(str::to_owned).collect();
            if probe.press.iter().any(String::is_empty) {
                return Err(UsageError::BadKeys);
            }
        }
        ("--link-at", Some(point)) => probe.link_at = Some(parse_point(point)?),
        ("--click-at", Some(point)) => probe.click_at = Some(parse_point(point)?),
        _ => return Ok(false),
    }
    Ok(true)
}

/// `X,Y` in whole pixels.
fn parse_point(point: &str) -> Result<(i32, i32), UsageError> {
    let (x, y) = point.split_once(',').ok_or(UsageError::BadPoint)?;
    let number = |text: &str| {
        text.trim()
            .parse::<i32>()
            .map_err(|_nan| UsageError::BadPoint)
    };
    Ok((number(x)?, number(y)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Args, UsageError> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn a_file_alone_uses_the_defaults() {
        let args = parse_strs(&["README.md"]).expect("valid");
        assert_eq!(args.file, Some(PathBuf::from("README.md")));
        assert_eq!(args.anchor, None);
        assert!(!args.offline);
        assert_eq!(args.theme, Theme::System);
        assert!((args.zoom - 1.0).abs() < f64::EPSILON);
        assert_eq!(args.mode, Mode::Document);
        assert_eq!(args.renderer, None);
        assert_eq!(args.startup, Startup::PlainInit);
        assert_eq!(args.probe, ProbeArgs::default());
    }

    #[test]
    fn theme_zoom_and_keys_are_read_and_checked() {
        let args = parse_strs(&[
            "--theme=dark",
            "--zoom=150",
            "--press=Page_Down, ctrl+plus",
            "a.md",
        ])
        .expect("valid");
        assert_eq!(args.theme, Theme::Dark);
        assert!((args.zoom - 1.5).abs() < f64::EPSILON);
        assert_eq!(args.probe.press, vec!["Page_Down", "ctrl+plus"]);
        assert_eq!(
            parse_strs(&["--rewrite-with=b.md", "a.md"]).map(|args| args.probe.rewrite_with),
            Ok(Some(PathBuf::from("b.md")))
        );
        assert_eq!(
            parse_strs(&["--report-after=4", "a.md"]).map(|args| args.probe.report_after),
            Ok(Some(Duration::from_secs(4)))
        );
        assert_eq!(
            parse_strs(&["--report-after=soon", "a.md"]),
            Err(UsageError::BadReportAfter)
        );
        assert_eq!(
            parse_strs(&["--theme=light", "a.md"]).map(|a| a.theme),
            Ok(Theme::Light)
        );
        assert_eq!(
            parse_strs(&["--theme=system", "a.md"]).map(|a| a.theme),
            Ok(Theme::System)
        );
        assert_eq!(
            parse_strs(&["--theme=blue", "a.md"]),
            Err(UsageError::BadTheme)
        );
        assert_eq!(parse_strs(&["--zoom=49", "a.md"]), Err(UsageError::BadZoom));
        assert_eq!(
            parse_strs(&["--zoom=1.5", "a.md"]),
            Err(UsageError::BadZoom)
        );
        assert_eq!(
            parse_strs(&["--press=a,,b", "a.md"]),
            Err(UsageError::BadKeys)
        );
        assert_eq!(parse_strs(&["--press=", "a.md"]), Err(UsageError::BadKeys));
    }

    #[test]
    fn probe_options_are_read() {
        let args = parse_strs(&[
            "--t0=1500",
            "--exit-after-first-frame",
            "--screenshot=/tmp/a.png",
            "--application",
            "--bench-scroll",
            "--no-prepare",
            "--check-heights",
            "--wait-images",
            "--wait-highlights",
            "x.md",
        ])
        .expect("valid");
        assert!(args.probe.wait_images);
        assert!(args.probe.wait_highlights);
        assert!(args.probe.bench_scroll);
        assert!(args.probe.no_prepare);
        assert!(args.probe.check_heights);
        assert_eq!(args.probe.t0, Some(Duration::from_nanos(1500)));
        assert!(args.probe.exit_after_first_frame);
        assert_eq!(args.probe.screenshot, Some(PathBuf::from("/tmp/a.png")));
        assert_eq!(args.startup, Startup::Application);
        let args = parse_strs(&["--link-at=10,20", "--click-at=3, 4", "x.md"]).expect("valid");
        assert_eq!(args.probe.link_at, Some((10, 20)));
        assert_eq!(args.probe.click_at, Some((3, 4)));
        for bad in [
            "--link-at=10",
            "--link-at=a,1",
            "--link-at=1,",
            "--link-at=1.5,2",
        ] {
            assert_eq!(parse_strs(&[bad, "x.md"]), Err(UsageError::BadPoint));
        }
    }

    #[test]
    fn the_renderer_can_be_chosen_and_the_last_choice_wins() {
        let args = parse_strs(&["--renderer=gl", "a.md"]).expect("valid");
        assert_eq!(args.renderer, Some(Renderer::Gl));
        let args = parse_strs(&["--renderer=gl", "--renderer=cairo", "a.md"]).expect("valid");
        assert_eq!(args.renderer, Some(Renderer::Cairo));
        assert_eq!(
            parse_strs(&["--renderer=vulkan", "a.md"]),
            Err(UsageError::BadRenderer)
        );
        assert_eq!(
            parse_strs(&["--renderer", "a.md"]),
            Err(UsageError::UnknownOption("--renderer".to_owned()))
        );
    }

    #[test]
    fn an_anchor_and_a_file_after_the_options_end() {
        assert!(parse_strs(&["--offline", "a.md"]).expect("valid").offline);
        let args = parse_strs(&["--anchor=install", "--", "--odd name.md"]).expect("valid");
        assert_eq!(args.anchor, Some("install".to_owned()));
        assert_eq!(args.file, Some(PathBuf::from("--odd name.md")));
        assert_eq!(
            parse_strs(&["--", "a.md", "--"]),
            Err(UsageError::ExtraFile)
        );
    }

    #[test]
    fn copy_options() {
        let args = parse_strs(&["--menu-at=10,20", "--copy=2", "--clipboard-to=out", "a.md"])
            .expect("valid");
        assert_eq!(args.probe.menu_at, Some((10, 20)));
        assert_eq!(args.probe.copy, Some(2));
        assert_eq!(args.probe.clipboard_to, Some(PathBuf::from("out")));
        assert_eq!(parse_strs(&["--copy=x", "a.md"]), Err(UsageError::BadCopy));
        let args = parse_strs(&["--find=two words", "a.md"]).expect("valid");
        assert_eq!(args.probe.find, Some("two words".to_owned()));
    }

    #[test]
    fn no_file_is_the_welcome() {
        let args = parse_strs(&[]).expect("valid");
        assert_eq!((args.mode, args.file), (Mode::Welcome, None));
        let args = parse_strs(&["--theme=dark", "--drop=a.md"]).expect("valid");
        assert_eq!(args.mode, Mode::Welcome);
        assert_eq!(args.probe.drop, Some(PathBuf::from("a.md")));
        assert_eq!(
            parse_strs(&["a.md"]).map(|args| args.mode),
            Ok(Mode::Document)
        );
    }

    #[test]
    fn the_empty_window_needs_no_file() {
        let args = parse_strs(&["--empty-window"]).expect("valid");
        assert_eq!(args.mode, Mode::EmptyWindow);
        assert_eq!(
            parse_strs(&["--help"]).map(|args| args.mode),
            Ok(Mode::Help)
        );
        assert_eq!(
            parse_strs(&["--version"]).map(|args| args.mode),
            Ok(Mode::Version)
        );
        assert_eq!(
            parse_strs(&["--licenses"]).map(|args| args.mode),
            Ok(Mode::Licenses)
        );
        assert_eq!(args.file, None);
    }

    #[test]
    fn refusals() {
        assert_eq!(parse_strs(&["a.md", "b.md"]), Err(UsageError::ExtraFile));
        assert_eq!(parse_strs(&["--t0=soon", "a.md"]), Err(UsageError::BadT0));
        assert_eq!(
            parse_strs(&["--t0", "a.md"]),
            Err(UsageError::UnknownOption("--t0".to_owned()))
        );
        assert_eq!(
            parse_strs(&["--empty-window=yes"]),
            Err(UsageError::UnknownOption("--empty-window".to_owned()))
        );
        assert_eq!(
            parse_strs(&["--verbose", "a.md"]),
            Err(UsageError::UnknownOption("--verbose".to_owned()))
        );
    }
}

//! galley-next: a trial of galley on the paranoid-ui toolkit (docs/paranoid-ui-plan.md, stage 3).
//!
//! A viewer to read with: text, code in colours, tables, images, links inside a document and to
//! others, going back, details, zoom, light and dark, and reading the file again when it is saved.
//! There is no copying, no find and no menu, and nothing is opened outside galley: that is stage 4.
//! It takes galley's command line, and passes over the options for what it does not have.

mod colors;
mod desktop;
mod output;
mod page;
mod pictures;
mod probe;
mod tops;
mod typeset;
mod watch;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use colors::Colors;
use galley_view::args::{self, Args, Mode, Theme};
use galley_view::loading::load;
use output::report_error;
use page::{AllLaid, Opened, Page};
use paranoid_ui::{
    App, FrameNews, Id, Launch, LaunchToken, MouseButton, Options, Program, Response, RunError,
    Size, UiError, Window, WindowId, run, theme,
};
use pictures::Made;
use probe::{Frames, Report, say};
use watch::Reread;

/// The window's default size and least size.
const SIZE: Size = Size::new(900, 1000);
const LEAST: Size = Size::new(200, 150);

/// What was read, handed over once: messages are cloned, a document is not.
type Parcel = Arc<Mutex<Option<Reread>>>;

/// Another Markdown file, to open in a window of its own.
#[derive(Debug, Clone)]
struct Other {
    path: PathBuf,
    fragment: Option<String>,
    zoom: f64,
}

#[derive(Debug, Clone)]
enum Message {
    Frame(FrameNews),
    /// Threads have laid out the whole document.
    AllLaid(AllLaid),
    /// A picture was made in the size it is drawn at.
    Made(Made),
    /// The benchmark's scrolling is at the end.
    ReachedEnd,
    /// Go back to before a jump, or forward again.
    Travel {
        back: bool,
    },
    Reload,
    /// The file as it is now.
    Reread(Parcel),
    /// The desktop's settings have changed.
    Desktop,
    OpenFile {
        path: PathBuf,
        fragment: Option<String>,
        zoom: f64,
    },
    /// The desktop's leave to open it in front.
    Start(LaunchToken, Other),
    /// Look whether the probe's report can be made.
    Probe,
    Close,
}

/// How far the program has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Nothing has been seen yet.
    Opening,
    Reading,
    /// The benchmark scrolls, and is at the end.
    Scrolling,
    AtEnd,
}

struct Viewer {
    page: Id<Page>,
    window: WindowId,
    file: PathBuf,
    args: Args,
    started: Instant,
    /// How long the first window waited for the file to be read and parsed.
    loader_wait: Duration,
    is_dark: bool,
    stage: Stage,
    frames: Frames,
    report: Option<Report>,
}

impl Viewer {
    fn page<'p>(
        &self,
        program: &'p mut Program<Message>,
    ) -> Result<&'p mut paranoid_ui::Ui<Message>, UiError> {
        program.window(self.window).ok_or(UiError::Gone)
    }

    /// Changes the page.
    fn change(
        &self,
        program: &mut Program<Message>,
        change: impl FnOnce(&mut Page) -> Response<Message>,
    ) -> Result<(), UiError> {
        self.page(program)?.update_view(self.page, change)
    }

    /// The first frame, if this is it.
    fn first_frame(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        if self.stage != Stage::Opening {
            return Ok(());
        }
        self.stage = Stage::Reading;
        // A short document is laid out by the first frame, with no threads to wait for.
        if self.page(program)?.view(self.page)?.is_complete() {
            self.complete(program, Duration::ZERO)?;
        }
        if self.args.probe.exit_after_first_frame {
            let counts = self.page(program)?.view(self.page)?.counts();
            let report = Report::new(&self.args.probe, self.started, self.loader_wait, counts);
            if probe::is_ready_at_once(&self.args.probe) {
                say(&report.start)?;
                program.quit();
                return Ok(());
            }
            self.report = Some(report);
        }
        self.watch(program);
        if self.report.is_some() {
            probe::tick(program.proxy());
            if let Some((x, y)) = self.args.probe.click_at {
                let at = paranoid_ui::Point::new(x, y);
                self.change(program, |page| page.click(at))?;
            }
            if let Some(new) = &self.args.probe.rewrite_with
                && let Err(why) = std::fs::copy(new, &self.file)
            {
                report_error(why);
            }
        }
        Ok(())
    }

    /// Watches the file, and what says whether the desktop is dark.
    fn watch(&self, program: &Program<Message>) {
        let (proxy, file) = (program.proxy(), self.file.clone());
        let watched = watch::watch(&self.file, move || proxy.send(reread(&file)).is_ok());
        if let Err(why) = watched {
            report_error(format_args!("changes of the file will not be seen: {why}"));
        }
        if self.args.theme == Theme::System {
            let proxy = program.proxy();
            for file in desktop::files() {
                let proxy = proxy.clone();
                let watched = watch::watch(&file, move || proxy.send(Message::Desktop).is_ok());
                if let Err(why) = watched {
                    report_error(format_args!("dark or light will not be followed: {why}"));
                }
            }
        }
    }

    /// The whole document is laid out: reports how long that took.
    fn complete(&mut self, program: &mut Program<Message>, took: Duration) -> Result<(), UiError> {
        if self.args.probe.check_heights {
            let page = self.page(program)?.view(self.page)?;
            let (height, mismatches) = (page.height(), page.counts().mismatches);
            say(format_args!(
                "height_mismatches={mismatches} whole_layout_us={} document_height={height} \
                 since_main_us={}",
                took.as_micros(),
                self.started.elapsed().as_micros()
            ))?;
            program.quit();
        }
        Ok(())
    }

    fn frame(&mut self, program: &mut Program<Message>, news: FrameNews) -> Result<(), UiError> {
        let FrameNews::Sent { at, spent } = news else {
            return Ok(());
        };
        if matches!(self.stage, Stage::Scrolling | Stage::AtEnd) {
            self.frames.add(at, spent);
            if self.stage == Stage::AtEnd {
                match self.frames.report() {
                    Some(report) => say(report)?,
                    None => report_error("--bench-scroll: no frames were recorded"),
                }
                program.quit();
                return Ok(());
            }
        }
        self.first_frame(program)?;
        self.change(program, Page::after_frame)?;
        if self.args.probe.bench_scroll && self.stage == Stage::Reading {
            self.stage = Stage::Scrolling;
            self.change(program, Page::start_bench)?;
        }
        Ok(())
    }

    /// Prints the probe's report and ends, if all it waits for has come.
    fn probe(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        let Some(report) = &self.report else {
            return Ok(());
        };
        let page = self.page(program)?.view(self.page)?;
        if let Some(line) = report.finished(&self.args.probe, page) {
            say(line)?;
            program.quit();
        }
        Ok(())
    }

    fn open_other(&mut self, program: &mut Program<Message>, other: Other) {
        if let Some(report) = &mut self.report {
            report.opened = Some(other.path);
            return;
        }
        program.launch(Launch::new("Galley"), move |token| {
            Message::Start(token, other)
        });
    }

    /// Starts a viewer for another file, with this one's options.
    fn start_other(&self, token: &LaunchToken, other: &Other) -> std::io::Result<()> {
        let mut command = Command::new(own_program(&std::env::current_exe()?));
        command.args(options_for(&self.args, other));
        command.stdin(Stdio::null());
        token.give_to(&mut command);
        let mut child = command.spawn().inspect_err(|_| token.failed())?;
        // Waited for, so that no dead process is left behind.
        drop(thread::spawn(move || child.wait()));
        Ok(())
    }
}

/// This program's path: replaced since it started (a new build), Linux names it "... (deleted)", and
/// the new one is where the old one was.
fn own_program(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(|name| name.strip_suffix(" (deleted)"))
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// The command line that shows another file as this one is shown.
fn options_for(args: &Args, other: &Other) -> Vec<OsString> {
    let mut options: Vec<OsString> = Vec::new();
    match args.theme {
        Theme::System => {}
        Theme::Light => options.push("--theme=light".into()),
        Theme::Dark => options.push("--theme=dark".into()),
    }
    if args.offline {
        options.push("--offline".into());
    }
    options.push(format!("--zoom={:.0}", other.zoom * 100.0).into());
    if let Some(fragment) = &other.fragment {
        options.push(format!("--anchor={fragment}").into());
    }
    options.push("--".into());
    options.push(other.path.clone().into_os_string());
    options
}

/// Reads the file again, for the message that brings it.
fn reread(file: &Path) -> Message {
    Message::Reread(Arc::new(Mutex::new(Some(watch::reread(file)))))
}

impl App for Viewer {
    type Message = Message;

    fn update(
        &mut self,
        program: &mut Program<Message>,
        _from: Option<WindowId>,
        message: Message,
    ) -> Result<(), UiError> {
        match message {
            Message::Frame(news) => self.frame(program, news),
            Message::AllLaid(laid) => {
                self.change(program, |page| page.take(&laid))?;
                self.complete(program, laid.took)
            }
            Message::Made(made) => self.change(program, |page| page.take_picture(made)),
            Message::ReachedEnd => {
                self.stage = Stage::AtEnd;
                Ok(())
            }
            Message::Travel { back } => self.change(program, |page| page.travel(back)),
            Message::Reload => {
                let (proxy, file) = (program.proxy(), self.file.clone());
                // If the program ends meanwhile, there is nobody to tell.
                drop(thread::spawn(move || drop(proxy.send(reread(&file)))));
                Ok(())
            }
            Message::Reread(parcel) => {
                let read = parcel.lock().unwrap_or_else(PoisonError::into_inner).take();
                match read {
                    Some(Ok(loaded)) => self.change(program, |page| page.replace(loaded)),
                    Some(Err(why)) => self.change(program, |page| {
                        page.show_notice(format!("shown as it was before: {why}"))
                    }),
                    None => Ok(()),
                }
            }
            Message::Desktop => {
                let is_dark = desktop::is_dark();
                if is_dark == self.is_dark {
                    return Ok(());
                }
                self.is_dark = is_dark;
                let colors = Colors::new(is_dark);
                program.set_theme(look(colors));
                self.change(program, |page| page.recolor(colors))
            }
            Message::OpenFile {
                path,
                fragment,
                zoom,
            } => {
                let other = Other {
                    path,
                    fragment,
                    zoom,
                };
                self.open_other(program, other);
                Ok(())
            }
            Message::Start(token, other) => match self.start_other(&token, &other) {
                Ok(()) => Ok(()),
                Err(why) => self.change(program, |page| {
                    page.show_notice(format!("cannot open {}: {why}", other.path.display()))
                }),
            },
            Message::Probe => self.probe(program),
            Message::Close => {
                program.close(self.window);
                Ok(())
            }
        }
    }
}

/// The toolkit's look for a page of these colours.
fn look(colors: Colors) -> theme::Theme {
    let mut look = theme::CLASSIC;
    look.view = colors.page;
    look.text_on_view = colors.ink;
    // The page is the window: no frame of panel around it.
    look.panel_padding = 0;
    if colors.dark {
        // The scrollbar, beside a dark page.
        look.face = colors.faint(25);
        look.light = colors.faint(40);
        look.shade = colors.faint(10);
        look.trough = colors.faint(8);
        look.text = colors.ink;
    }
    look
}

fn show(args: Args, file: PathBuf, started: Instant) -> Result<bool, RunError> {
    let title = file.file_name().map_or_else(
        || "Galley".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    // Read and parsed while the toolkit connects.
    let path = file.clone();
    let reading = thread::spawn(move || load(&path).map_err(|why| why.to_string()));
    let is_dark = match args.theme {
        Theme::System => desktop::is_dark(),
        Theme::Light => false,
        Theme::Dark => true,
    };
    let colors = Colors::new(is_dark);
    let mut options = Options::new("galley-next");
    options.theme = look(colors);
    let mut loaded_well = true;
    run(options, |program| {
        let asked = Instant::now();
        let loaded = match reading.join() {
            Ok(Ok(loaded)) => loaded,
            Ok(Err(why)) => {
                report_error(why);
                loaded_well = false;
                return Err(UiError::Gone);
            }
            Err(_panicked) => {
                report_error("the document could not be laid out");
                loaded_well = false;
                return Err(UiError::Gone);
            }
        };
        let loader_wait = asked.elapsed();
        let proxy = program.proxy();
        let opened = Opened {
            path: file.clone(),
            anchor: args.anchor.clone(),
            offline: args.offline,
            colors,
            zoom: args.zoom,
            bare: args.probe.check_heights,
            color_all: args.probe.wait_highlights,
        };
        let opened = program.open(Window::new(title).size(SIZE), |ui| {
            ui.on_frame(|news| Some(Message::Frame(news)));
            ui.on_button(|button| match button {
                MouseButton::Back => Some(Message::Travel { back: true }),
                MouseButton::Forward => Some(Message::Travel { back: false }),
                MouseButton::Left | MouseButton::Middle | MouseButton::Right => None,
            });
            let root = ui.root();
            let page = ui.add_view(root, Page::new(loaded, opened, proxy), LEAST)?;
            ui.focus(page)?;
            Ok(page)
        })?;
        let (window, page) = opened.ok_or(UiError::Gone)?;
        Ok(Viewer {
            page,
            window,
            file,
            args,
            started,
            loader_wait,
            is_dark,
            stage: Stage::Opening,
            frames: Frames::default(),
            report: None,
        })
    })
    .map(|()| true)
    .or_else(|why| if loaded_well { Err(why) } else { Ok(false) })
}

fn main() -> ExitCode {
    let started = Instant::now();
    let args = match args::parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(why) => {
            report_error(why);
            return ExitCode::from(2);
        }
    };
    let Some(file) = args.file.clone().filter(|_| args.mode == Mode::Document) else {
        report_error("this trial shows a FILE, and nothing else");
        return ExitCode::from(2);
    };
    match show(args, file, started) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(why) => {
            report_error(why);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_file_opens_as_this_one_is_shown() {
        let given = ["--theme=dark", "--offline", "a.md"].map(OsString::from);
        let args = args::parse(given).expect("parsed");
        let other = Other {
            path: PathBuf::from("-b.md"),
            fragment: Some("use".to_owned()),
            zoom: 1.25,
        };
        let options = options_for(&args, &other);
        assert_eq!(
            options,
            [
                "--theme=dark",
                "--offline",
                "--zoom=125",
                "--anchor=use",
                "--",
                "-b.md"
            ]
        );
        let again = args::parse(options).expect("parsed");
        assert_eq!(again.file, Some(other.path));
        assert_eq!((again.theme, again.offline), (Theme::Dark, true));
    }

    #[test]
    fn a_rebuilt_program_is_found_where_it_was() {
        let path = |name: &str| own_program(Path::new(name));
        assert_eq!(path("/x/galley (deleted)"), Path::new("/x/galley"));
        assert_eq!(path("/x/galley"), Path::new("/x/galley"));
    }
}

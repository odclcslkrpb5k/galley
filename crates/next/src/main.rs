//! galley-next: galley on the paranoid-ui toolkit, on trial (docs/paranoid-ui-plan.md).
//!
//! It does what galley does, and text can be selected. It takes galley's command line, and refuses the
//! probe's options that it has nothing for.

mod bar;
mod desktop;
mod output;
mod outside;
mod probe;
mod watch;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bar::Bar;
use galley_page::{AllLaid, COPY_SELECTED, Colors, Made, News, Opened, Page, Tell};
use galley_view::args::{self, Args, Mode, ProbeArgs, Theme};
use galley_view::copying::{COPY_DOCUMENT, Choice};
use galley_view::loading::{LoadError, Loaded, load};
use galley_view::navigation::Action;
use galley_view::threads;
use output::{print_line, report_error};
use outside::Outside;
use paranoid_ui::{
    App, FileAnswer, FileDialog, FileEvent, FileRequest, FrameNews, Id, Key, Launch, LaunchToken,
    Menu, MenuItem, Modifiers, MouseButton, Offer, Options, Program, Proxy, Response, RunError,
    Size, UiError, Want, Window, WindowId, run, theme,
};
use probe::{Frames, Report, say};
use watch::Reread;

// An image that its decoder panics at must cost that image only (`galley_view::threads`).
#[cfg(panic = "abort")]
compile_error!("galley-next must unwind: build it with --profile release-next");

/// The commit this was built from (scripts/check sets it for the gate's build), or "dev".
const VERSION: &str = match option_env!("GBK_VERSION") {
    Some(version) => version,
    None => "dev",
};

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
    /// A file as it is now.
    Reread(PathBuf, u64, Parcel),
    /// Show these files: the first here, the others in windows of their own.
    Open(Vec<PathBuf>),
    /// The file to show here from now on.
    Opened(PathBuf, u64, Parcel),
    /// The first file, if the window was there before it was read.
    Loaded(Parcel),
    /// Ask for a file to open.
    Ask,
    Asked(FileEvent),
    /// The desktop's settings have changed.
    Desktop,
    OpenFile {
        path: PathBuf,
        fragment: Option<String>,
        zoom: f64,
    },
    /// The desktop's leave to open it in front.
    Start(LaunchToken, Other),
    /// Open something in another program.
    Outside(Outside),
    /// The desktop's leave for that to come up in front.
    StartOutside(LaunchToken, Outside),
    /// What there is to say of it.
    Told(String),
    /// Open the document in the text editor.
    Edit,
    Menu(Vec<Choice>),
    Copy(String),
    CopyDocument,
    /// Text was selected: the middle button pastes it.
    Selected(String),
    OpenFind,
    CloseFind,
    /// The query was changed.
    Find(String),
    FindStep(isize),
    /// A key that nothing in the find bar had a use for.
    Key(Key, Modifiers),
    /// Look whether the probe's report can be made.
    Probe,
    /// The clipboard's text, for the probe.
    Pasted(Option<String>),
    /// The page shows this notice now.
    Noticed(String),
    Close,
}

impl From<News> for Message {
    fn from(news: News) -> Self {
        match news {
            News::AllLaid(laid) => Self::AllLaid(laid),
            News::Made(made) => Self::Made(made),
            News::ReachedEnd => Self::ReachedEnd,
            News::Reload => Self::Reload,
            News::Open(files) => Self::Open(files),
            News::OpenFile {
                path,
                fragment,
                zoom,
            } => Self::OpenFile {
                path,
                fragment,
                zoom,
            },
            News::OtherFile(path) => Self::Outside(Outside::File(path)),
            News::Uri(uri) => Self::Outside(Outside::Uri(uri)),
            News::Told(what) => Self::Told(what),
            News::Noticed(notice) => Self::Noticed(notice),
            // Those of a page that is alone, which this one is not.
            News::Laid
            | News::TryAgain(_)
            | News::WantImage(..)
            | News::Follow(_)
            | News::Under(_)
            | News::Moved { .. } => {
                Self::Told("the page asked for something that this window does not do".to_owned())
            }
            News::Menu(_, choices) => Self::Menu(choices),
            News::Copy(text) => Self::Copy(text),
            News::Selected(text) => Self::Selected(text),
            News::Close => Self::Close,
        }
    }
}

/// How the page's threads reach `update`.
fn teller(proxy: Proxy<Message>) -> Tell {
    Arc::new(move |news| proxy.send(news.into()).is_ok())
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

/// Numbers the reads of files, from any thread.
#[derive(Debug, Clone, Default)]
struct Reads(Arc<AtomicU64>);

impl Reads {
    fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }
}

struct Viewer {
    page: Id<Page>,
    window: WindowId,
    bar: Bar,
    /// None: the welcome.
    file: Option<PathBuf>,
    /// The number of the file shown, which ends the watching of those before it.
    showing: Arc<AtomicU64>,
    /// How many reads were begun, and which of them is shown: an older one that ends later is dropped.
    reads: Reads,
    shown_read: u64,
    /// The read that the file shown was opened with.
    opened_read: u64,
    /// The window is there, and its file is still being read.
    is_loading: bool,
    /// When it was handed to the page.
    loaded_at: Instant,
    /// Told to `main`: the file could not be read after all.
    has_failed: Arc<AtomicBool>,
    dialog: Option<FileDialog<Message>>,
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
        change: impl FnOnce(&mut Page) -> Response<News>,
    ) -> Result<(), UiError> {
        self.page(program)?
            .update_view(self.page, |page| change(page).map(Message::from))
    }

    /// The file was saved, or is gone.
    fn take_reread(&self, program: &mut Program<Message>, parcel: &Parcel) -> Result<(), UiError> {
        match unpacked(parcel) {
            Some(Ok(loaded)) => self.find(program, |page| page.replace(loaded)),
            Some(Err(LoadError::Read(std::io::ErrorKind::NotFound))) => self.tell(
                program,
                "the file was removed; this is its last version".to_owned(),
            ),
            Some(Err(why)) => self.tell(
                program,
                format!("the file changed but could not be read again: {why}"),
            ),
            None => Ok(()),
        }
    }

    /// The first file was read, after the window was made.
    fn take_first(
        &mut self,
        program: &mut Program<Message>,
        parcel: &Parcel,
    ) -> Result<(), UiError> {
        // Another file was opened meanwhile.
        if !std::mem::take(&mut self.is_loading) {
            return Ok(());
        }
        match unpacked(parcel) {
            Some(Ok(loaded)) => {
                self.loaded_at = Instant::now();
                self.loader_wait = self.started.elapsed().saturating_sub(self.loader_wait);
                let (opened, proxy) = (self.opened(), program.proxy());
                self.change(program, |page| {
                    *page = Page::new(loaded, opened, teller(proxy));
                    Response::none().layout()
                })
            }
            failed => {
                if let Some(Err(why)) = failed {
                    report_error(why);
                }
                self.has_failed.store(true, Ordering::Relaxed);
                program.quit();
                Ok(())
            }
        }
    }

    /// Opens another file in its own window, or says why not.
    fn start_told(
        &self,
        program: &mut Program<Message>,
        token: &LaunchToken,
        other: &Other,
    ) -> Result<(), UiError> {
        match self.start_other(token, other) {
            Ok(()) => Ok(()),
            Err(why) => {
                let notice = format!("cannot open {}: {why}", other.path.display());
                self.tell(program, notice)
            }
        }
    }

    /// Reads the file again, though nothing says that it changed.
    fn reload(&self, program: &Program<Message>) {
        // The first read is not even done.
        let Some(file) = self.file.clone().filter(|_| !self.is_loading) else {
            return;
        };
        let (proxy, reads) = (program.proxy(), self.reads.clone());
        // If the program ends meanwhile, there is nobody to tell.
        drop(threads::start(move || {
            drop(proxy.send(reread(&file, &reads)));
        }));
    }

    /// What the page is told of the first file.
    fn opened(&self) -> Opened {
        opened(&self.args, self.file.clone(), Colors::new(self.is_dark))
    }

    /// Another file was read, to be shown here.
    fn take_opened(
        &mut self,
        program: &mut Program<Message>,
        path: PathBuf,
        number: u64,
        parcel: &Parcel,
    ) -> Result<(), UiError> {
        // One asked for later is shown already.
        if number < self.opened_read {
            return Ok(());
        }
        match unpacked(parcel) {
            Some(Ok(loaded)) => {
                (self.opened_read, self.shown_read) = (number, number);
                self.show_file(program, path, loaded)
            }
            Some(Err(why)) => self.tell(program, format!("cannot open {}: {why}", path.display())),
            None => Ok(()),
        }
    }

    /// Enter, with the keyboard in the page or the find bar.
    fn enter(&self, program: &mut Program<Message>, held: Modifiers) -> Result<(), UiError> {
        if self.page(program)?.view(self.page)?.is_finding() {
            let step = if held.shift { -1 } else { 1 };
            return self.find(program, |page| page.find_step(step));
        }
        Ok(())
    }

    /// The desktop's settings have changed.
    fn follow_desktop(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        let is_dark = desktop::is_dark();
        if is_dark == self.is_dark {
            return Ok(());
        }
        self.is_dark = is_dark;
        let colors = Colors::new(is_dark);
        program.set_theme(look(colors));
        self.page(program)?.set_theme(page_look(colors));
        self.change(program, |page| page.recolor(colors))
    }

    /// What the clipboard has, for the probe.
    fn write_clipboard(&self, text: Option<String>) {
        if let Some(path) = &self.args.probe.clipboard_to
            && let Err(why) = std::fs::write(path, text.unwrap_or_default())
        {
            report_error(why);
        }
    }

    /// Shows a notice.
    fn tell(&self, program: &mut Program<Message>, what: String) -> Result<(), UiError> {
        self.change(program, |page| page.show_notice(what))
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
        self.watch_file(program)?;
        self.watch_desktop(program);
        if self.report.is_some() {
            probe::tick(program.proxy());
            if let Some((x, y)) = self.args.probe.click_at {
                let at = paranoid_ui::Point::new(x, y);
                self.change(program, |page| page.click(at))?;
            }
            self.act_for_probe(program)?;
            if let (Some(new), Some(file)) = (&self.args.probe.rewrite_with, &self.file)
                && let Err(why) = std::fs::copy(new, file)
            {
                report_error(why);
            }
        }
        Ok(())
    }

    /// What the probe is told to do with the document, but for clicking.
    fn act_for_probe(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        let probe = self.args.probe.clone();
        if let Some(query) = probe.find {
            self.open_find(program)?;
            let ui = self.page(program)?;
            self.bar.set_query(ui, &query)?;
            self.find(program, |page| page.find(query))?;
        }
        if let Some((x, y)) = probe.menu_at {
            let at = paranoid_ui::Point::new(x, y);
            let choices = self.page(program)?.view(self.page)?.choices(at);
            let labels = choices.iter().map(|choice| choice.label);
            let labels = labels
                .chain([COPY_DOCUMENT])
                .map(|label| label.replace(' ', "_"));
            if let Some(report) = &mut self.report {
                report.menu = Some(labels.collect::<Vec<_>>().join("|"));
            }
            if let Some(index) = probe.copy {
                match choices.into_iter().nth(index) {
                    Some(choice) => self.copy(program, choice.text)?,
                    None => self.copy_document(program)?,
                }
            }
        }
        if let Some(path) = probe.drop {
            self.open(program, vec![path]);
        }
        Ok(())
    }

    /// Watches the file, until another is shown.
    fn watch_file(&self, program: &mut Program<Message>) -> Result<(), UiError> {
        let Some(file) = self.file.clone() else {
            return Ok(());
        };
        let (proxy, showing) = (program.proxy(), Arc::clone(&self.showing));
        let number = showing.load(Ordering::Relaxed);
        let (read, reads) = (file.clone(), self.reads.clone());
        let watched = watch::watch(&file, move || {
            showing.load(Ordering::Relaxed) == number && proxy.send(reread(&read, &reads)).is_ok()
        });
        if let Err(why) = watched {
            let notice = format!(
                "changes to the file will not show by themselves ({why}); Ctrl+R reloads it"
            );
            self.tell(program, notice)?;
        }
        Ok(())
    }

    /// Watches what says whether the desktop is dark.
    fn watch_desktop(&self, program: &Program<Message>) {
        if self.args.theme != Theme::System {
            return;
        }
        let proxy = program.proxy();
        for file in desktop::files() {
            let proxy = proxy.clone();
            let watched = watch::watch(&file, move || proxy.send(Message::Desktop).is_ok());
            if let Err(why) = watched {
                report_error(format_args!("dark or light will not be followed: {why}"));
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
        if self.report.is_some() || matches!(self.stage, Stage::Scrolling | Stage::AtEnd) {
            self.frames.add(at, spent);
        }
        if self.stage == Stage::AtEnd {
            match self.frames.report() {
                Some(report) => say(report)?,
                None => report_error("--bench-scroll: no frames were recorded"),
            }
            program.quit();
            return Ok(());
        }
        // A frame of the empty window, while a large file is read, is not the first that counts.
        if self.is_loading
            || at
                .checked_sub(spent)
                .is_none_or(|begun| begun < self.loaded_at)
        {
            return Ok(());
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
        let Some(line) = report.finished(&self.args.probe, page, &self.frames) else {
            return Ok(());
        };
        self.report = None;
        say(line)?;
        if self.args.probe.clipboard_to.is_none() {
            program.quit();
            return Ok(());
        }
        // Read back as another program would, before ending.
        self.page(program)?
            .paste(Want::text(), |got| Message::Pasted(got.text()));
        Ok(())
    }

    /// Shows files: the first in this window.
    fn open(&mut self, program: &mut Program<Message>, files: Vec<PathBuf>) {
        let mut files = files.into_iter();
        if let Some(path) = files.next() {
            let (proxy, path, number) = (program.proxy(), absolute(path), self.reads.next());
            drop(threads::start(move || {
                let parcel = Arc::new(Mutex::new(Some(load(&path))));
                // If the program has ended, nobody wants it.
                drop(proxy.send(Message::Opened(path, number, parcel)));
            }));
        }
        for path in files {
            let other = Other {
                path,
                fragment: None,
                zoom: self.args.zoom,
            };
            self.open_other(program, other);
        }
    }

    fn show_file(
        &mut self,
        program: &mut Program<Message>,
        path: PathBuf,
        loaded: Loaded,
    ) -> Result<(), UiError> {
        self.showing.fetch_add(1, Ordering::Relaxed);
        self.is_loading = false;
        self.loaded_at = Instant::now();
        self.file = Some(path.clone());
        self.page(program)?.set_title(title_of(Some(&path)));
        self.find(program, |page| page.show(loaded, path))?;
        self.watch_file(program)
    }

    /// Asks for a file, beside the one shown.
    fn ask(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        if self.dialog.is_some() {
            return Ok(());
        }
        let mut request = FileRequest::open()
            .only("Markdown files", &["md", "markdown"])
            .follows(self.window);
        let beside = self.file.as_ref().and_then(|file| {
            let file = std::path::absolute(file).ok()?;
            file.parent().map(Path::to_path_buf)
        });
        if let Some(folder) = beside {
            request = request.folder(folder);
        }
        self.dialog = request.start(program, Message::Asked)?;
        Ok(())
    }

    fn asked(&mut self, program: &mut Program<Message>, event: FileEvent) -> Result<(), UiError> {
        let Some(dialog) = &mut self.dialog else {
            return Ok(());
        };
        match dialog.update(program, event)? {
            FileAnswer::Waiting => return Ok(()),
            FileAnswer::Open(files) => self.open(program, files),
            FileAnswer::Cancelled | FileAnswer::Save { .. } => {}
        }
        self.dialog = None;
        Ok(())
    }

    // The clipboard.

    fn copy(&self, program: &mut Program<Message>, text: String) -> Result<(), UiError> {
        self.page(program)?.copy(Offer::new().text(text));
        Ok(())
    }

    /// Copies the document's Markdown, as the file has it now.
    fn copy_document(&self, program: &mut Program<Message>) -> Result<(), UiError> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        match std::fs::read(file) {
            Ok(bytes) => self.copy(program, String::from_utf8_lossy(&bytes).into_owned()),
            Err(why) => {
                let notice = format!("cannot copy {}: {why}", file.display());
                self.change(program, |page| page.show_notice(notice))
            }
        }
    }

    fn open_menu(
        &self,
        program: &mut Program<Message>,
        choices: Vec<Choice>,
    ) -> Result<(), UiError> {
        let mut menu = Menu::new();
        let has_choices = !choices.is_empty();
        for Choice { label, text } in choices {
            let item = MenuItem::new(label, Message::Copy(text));
            let is_selection = label == COPY_SELECTED;
            menu = menu.item(if is_selection {
                item.shortcut("Ctrl+C")
            } else {
                item
            });
        }
        if has_choices {
            menu = menu.separator();
        }
        menu = menu.item(MenuItem::new(COPY_DOCUMENT, Message::CopyDocument));
        self.page(program)?.open_menu(menu);
        Ok(())
    }

    // Finding.

    fn open_find(&self, program: &mut Program<Message>) -> Result<(), UiError> {
        if self.file.is_none() {
            return Ok(());
        }
        self.bar.open(self.page(program)?)?;
        self.find(program, Page::open_find)
    }

    /// Escape: closes the find bar; without one, takes the selection away.
    fn close_find(&self, program: &mut Program<Message>) -> Result<(), UiError> {
        let ui = self.page(program)?;
        if !ui.view(self.page)?.is_finding() {
            return self.change(program, |page| {
                if page.unselect() {
                    Response::none().redraw()
                } else {
                    Response::none()
                }
            });
        }
        self.bar.close(ui)?;
        ui.focus(self.page)?;
        self.find(program, Page::close_find)
    }

    /// Changes what is found, and says in the bar how many there are.
    fn find(
        &self,
        program: &mut Program<Message>,
        change: impl FnOnce(&mut Page) -> Response<News>,
    ) -> Result<(), UiError> {
        self.change(program, change)?;
        let ui = self.page(program)?;
        let found = ui.view(self.page)?.found();
        self.bar.set_found(ui, &found)
    }

    // Other programs.

    fn open_outside(
        &mut self,
        program: &mut Program<Message>,
        what: Outside,
    ) -> Result<(), UiError> {
        if let Outside::File(path) = &what
            && let Err(why) = outside::check(path)
        {
            return self.tell(program, why.to_string());
        }
        // The probe opens nothing.
        if let Some(report) = &mut self.report {
            report.opened = Some(what.to_string());
            return Ok(());
        }
        program.launch(Launch::new(what.to_string()), move |token| {
            Message::StartOutside(token, what)
        });
        Ok(())
    }

    fn open_other(&mut self, program: &mut Program<Message>, other: Other) {
        if let Some(report) = &mut self.report {
            report.opened = Some(other.path.display().to_string());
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
        drop(threads::start(move || child.wait()));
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
fn reread(file: &Path, reads: &Reads) -> Message {
    // Numbered before it is read: what it finds is no older than that.
    let number = reads.next();
    let parcel = Arc::new(Mutex::new(Some(watch::reread(file))));
    Message::Reread(file.to_path_buf(), number, parcel)
}

fn unpacked(parcel: &Parcel) -> Option<Reread> {
    parcel.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// The path from the root: a link to `/x` in a document is looked up in the folders above it.
fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// Options that ask for what this program does not do, which would otherwise be passed over.
fn unsupported(probe: &ProbeArgs) -> Option<&'static str> {
    // Named one by one, so that a new one has to be decided on here.
    let ProbeArgs {
        exit_after_first_frame: _,
        bench_scroll: _,
        check_heights: _,
        no_prepare,
        t0: _,
        screenshot,
        link_at,
        click_at: _,
        wait_images: _,
        wait_highlights: _,
        press,
        rewrite_with: _,
        report_after: _,
        drop: _,
        menu_at: _,
        copy: _,
        clipboard_to: _,
        find: _,
    } = probe;
    [
        (*no_prepare, "--no-prepare"),
        (screenshot.is_some(), "--screenshot"),
        (link_at.is_some(), "--link-at"),
        (!press.is_empty(), "--press"),
    ]
    .into_iter()
    .find_map(|(is_given, name)| is_given.then_some(name))
}

/// What the page is told.
fn opened(args: &Args, path: Option<PathBuf>, colors: Colors) -> Opened {
    Opened {
        path,
        anchor: args.anchor.clone(),
        offline: args.offline,
        colors,
        zoom: args.zoom,
        bare: args.probe.check_heights,
        alone: false,
        color_all: args.probe.wait_highlights,
    }
}

/// The window's title.
fn title_of(file: Option<&Path>) -> String {
    file.and_then(Path::file_name).map_or_else(
        || "Galley".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// What a key means to the window, that the page or the find bar had no use for.
fn window_key(key: Key, held: Modifiers) -> Message {
    let only_ctrl = held.ctrl && !held.shift && !held.alt && !held.logo;
    if key == Key::Escape {
        return Message::CloseFind;
    }
    if only_ctrl && matches!(key, Key::Char('o' | 'O')) {
        return Message::Ask;
    }
    match galley_page::action(key, held) {
        Some(Action::Find) => Message::OpenFind,
        Some(Action::FindNext) => Message::FindStep(1),
        Some(Action::FindPrevious) => Message::FindStep(-1),
        Some(Action::Edit) => Message::Edit,
        // The page's.
        Some(_) | None => Message::Key(key, held),
    }
}

/// Opens something in another program, and has the user told what there is to say.
fn start_outside(proxy: Proxy<Message>, token: LaunchToken, what: Outside) {
    drop(threads::start(move || {
        let told = match outside::open(&what, &token) {
            Ok(told) => told,
            Err(why) => Some(why.to_string()),
        };
        if let Some(told) = told {
            // If the program has ended, there is nobody to tell.
            drop(proxy.send(Message::Told(told)));
        }
    }));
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
                self.reload(program);
                Ok(())
            }
            // Read before another file was shown, or before the file was read again.
            Message::Reread(file, number, _)
                if self.file.as_ref() != Some(&file) || number < self.shown_read =>
            {
                Ok(())
            }
            Message::Reread(_, number, parcel) => {
                self.shown_read = number;
                self.take_reread(program, &parcel)
            }
            Message::Open(files) => {
                self.open(program, files);
                Ok(())
            }
            Message::Opened(path, number, parcel) => {
                self.take_opened(program, path, number, &parcel)
            }
            Message::Loaded(parcel) => self.take_first(program, &parcel),
            Message::Ask => self.ask(program),
            Message::Asked(event) => self.asked(program, event),
            Message::Noticed(notice) => {
                report_error(notice);
                Ok(())
            }
            Message::Outside(what) => self.open_outside(program, what),
            Message::StartOutside(token, what) => {
                start_outside(program.proxy(), token, what);
                Ok(())
            }
            Message::Told(what) => self.tell(program, what),
            Message::Edit => match self.file.clone() {
                Some(file) => self.open_outside(program, Outside::Editor(file)),
                None => Ok(()),
            },
            Message::Menu(choices) => self.open_menu(program, choices),
            Message::Copy(text) => self.copy(program, text),
            Message::CopyDocument => self.copy_document(program),
            Message::Selected(text) => {
                self.page(program)?.offer_selected_text(text);
                Ok(())
            }
            Message::OpenFind => self.open_find(program),
            Message::CloseFind => self.close_find(program),
            Message::Find(query) => self.find(program, |page| page.find(query)),
            Message::FindStep(step) => {
                if self.page(program)?.view(self.page)?.is_finding() {
                    self.find(program, |page| page.find_step(step))
                } else {
                    self.open_find(program)
                }
            }
            // Backspace leads back, but not out of an empty find bar.
            Message::Key(Key::Backspace, _) => Ok(()),
            Message::Key(Key::Enter, held) => self.enter(program, held),
            Message::Key(key, held) => self.change(program, |page| page.key(key, held)),
            Message::Desktop => self.follow_desktop(program),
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
            Message::Start(token, other) => self.start_told(program, &token, &other),
            Message::Probe => self.probe(program),
            Message::Pasted(text) => {
                self.write_clipboard(text);
                program.quit();
                Ok(())
            }
            Message::Close => {
                program.close(self.window);
                Ok(())
            }
        }
    }
}

/// The toolkit's look beside a page of these colours: its classic one, and in the dark one made of
/// the page's.
fn look(colors: Colors) -> theme::Theme {
    let mut look = theme::CLASSIC;
    look.view = colors.page;
    look.text_on_view = colors.ink;
    if colors.dark {
        look.face = colors.faint(25);
        look.light = colors.faint(40);
        look.shade = colors.faint(10);
        look.trough = colors.faint(8);
        look.text = colors.ink;
        look.text_disabled = colors.faint(55);
        look.tip = look.face;
        look.text_on_tip = colors.ink;
        // Fields, toggles that are on, and what is selected; then the field with the keyboard.
        let blue = colors.link.over(colors.page, 100);
        look.field = blue;
        look.field_disabled = colors.faint(15);
        look.text_on_field = colors.ink;
        look.active = colors.page;
        look.text_on_active = colors.ink;
        look.selection = blue;
        look.text_on_selection = colors.ink;
        look.selected = blue;
        look.selected_inactive = colors.faint(20);
        look.text_on_selected = colors.ink;
    }
    look
}

/// The look of the page's window: the page fills it, with no frame around.
fn page_look(colors: Colors) -> theme::Theme {
    let mut look = look(colors);
    look.panel_padding = 0;
    look
}

/// The icon that window lists show, as the desktop file names it for the installed Galley.
const ICON: &[u8] = include_bytes!("../../../data/io.github.odclcslkrpb5k.Galley.svg");
const ICON_SIZE: Size = Size::new(48, 48);

fn show(args: Args, started: Instant) -> Result<bool, RunError> {
    let file = args.file.clone().map(absolute);
    let title = title_of(file.as_deref());
    // Read and parsed while the toolkit connects.
    let path = file.clone();
    let reading = threads::start(move || match path {
        Some(path) => load(&path),
        None => Ok(galley_view::loading::nothing()),
    });
    let icon = threads::start(|| galley_page::drawing(ICON, ICON_SIZE));
    let is_dark = match args.theme {
        Theme::System => desktop::is_dark(),
        Theme::Light => false,
        Theme::Dark => true,
    };
    let colors = Colors::new(is_dark);
    let mut options = Options::new("galley-next");
    options.theme = look(colors);
    // Without one the window list shows its own.
    options.icon = icon.join().ok().flatten();
    let has_failed = Arc::new(AtomicBool::new(false));
    let failing = Arc::clone(&has_failed);
    let result = run(options, |program| {
        let asked = Instant::now();
        let proxy = program.proxy();
        // A large file is still being read by now: the window does not wait for it.
        let is_loading = !reading.is_finished();
        let loaded = if is_loading {
            let proxy = proxy.clone();
            drop(threads::start(move || {
                let parcel = Arc::new(Mutex::new(reading.join().ok()));
                // If the program has ended, nobody wants it.
                drop(proxy.send(Message::Loaded(parcel)));
            }));
            galley_view::loading::nothing()
        } else {
            match reading.join() {
                Ok(Ok(loaded)) => loaded,
                failed => {
                    match failed {
                        Ok(Err(why)) => report_error(why),
                        Ok(Ok(_)) | Err(_) => report_error("the document could not be laid out"),
                    }
                    failing.store(true, Ordering::Relaxed);
                    return Err(UiError::Gone);
                }
            }
        };
        let opened = opened(&args, file.clone(), colors);
        let opened = program.open(Window::new(title).size(SIZE), |ui| {
            ui.set_theme(page_look(colors));
            ui.on_frame(|news| Some(Message::Frame(news)));
            ui.on_button(|button| match button {
                MouseButton::Back => Some(Message::Travel { back: true }),
                MouseButton::Forward => Some(Message::Travel { back: false }),
                MouseButton::Left | MouseButton::Middle | MouseButton::Right => None,
            });
            ui.on_key(|key, held| Some(window_key(key, held)));
            let root = ui.root();
            let bar = Bar::add(ui, root)?;
            let page = ui.add_view(root, Page::new(loaded, opened, teller(proxy)), LEAST)?;
            ui.focus(page)?;
            Ok((page, bar))
        })?;
        let (window, (page, bar)) = opened.ok_or(UiError::Gone)?;
        Ok(Viewer {
            page,
            window,
            bar,
            file,
            showing: Arc::default(),
            dialog: None,
            args,
            started,
            // While it is still loading: when that began to matter.
            loader_wait: if is_loading {
                asked.duration_since(started)
            } else {
                asked.elapsed()
            },
            reads: Reads::default(),
            shown_read: 0,
            opened_read: 0,
            is_loading,
            loaded_at: started,
            has_failed: failing,
            is_dark,
            stage: Stage::Opening,
            frames: Frames::default(),
            report: None,
        })
    });
    match result {
        Err(_) | Ok(()) if has_failed.load(Ordering::Relaxed) => Ok(false),
        Ok(()) => Ok(true),
        Err(why) => Err(why),
    }
}

fn main() -> ExitCode {
    threads::whole(program)
}

fn program() -> ExitCode {
    let started = Instant::now();
    let args = match args::parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(why) => {
            report_error(why);
            report_error(args::USAGE);
            return ExitCode::from(2);
        }
    };
    if let Some(option) = unsupported(&args.probe) {
        report_error(format_args!("{option} is not among what this program does"));
        return ExitCode::from(2);
    }
    let text = match args.mode {
        Mode::Help => Some(args::USAGE.to_owned()),
        Mode::Version => Some(format!("galley-next {VERSION}")),
        // It is not released, and so has no notices of its own yet.
        Mode::Licenses => Some("galley-next is a trial build: see galley --licenses".to_owned()),
        Mode::Document | Mode::Welcome | Mode::EmptyWindow => None,
    };
    if let Some(text) = text {
        return if print_line(text) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    match show(args, started) {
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

    /// What a key does to the window; "Key" if that is for the page to say.
    fn key(key: Key, ctrl: bool, shift: bool, alt: bool) -> String {
        let held = Modifiers {
            shift,
            ctrl,
            alt,
            logo: false,
        };
        let message = format!("{:?}", window_key(key, held));
        if message.starts_with("Key(") {
            "Key".to_owned()
        } else {
            message
        }
    }

    #[test]
    fn keys_do_what_they_do_in_the_gtk_version() {
        assert_eq!(key(Key::Escape, false, false, false), "CloseFind");
        let ctrl = |typed| key(Key::Char(typed), true, false, false);
        let done = ['f', 'F', 'g', 'e', 'o', 'r'].map(ctrl);
        let wanted = ["OpenFind", "OpenFind", "FindStep(1)", "Edit", "Ask", "Key"];
        assert_eq!(done, wanted);
        assert_eq!(key(Key::Char('G'), true, true, false), "FindStep(-1)");
        assert_eq!(key(Key::F(3), false, false, false), "FindStep(1)");
        assert_eq!(key(Key::F(3), false, true, false), "FindStep(-1)");
        // With other keys held they are not these.
        assert_eq!(key(Key::F(3), true, false, false), "Key");
        assert_eq!(key(Key::Char('o'), true, true, false), "Key");
        assert_eq!(key(Key::Char('o'), true, false, true), "Key");
        assert_eq!(key(Key::Char('o'), false, false, false), "Key");
    }

    #[test]
    fn what_this_program_does_not_do_is_named() {
        let named = |option: &str| {
            let given = ["--exit-after-first-frame", option].map(OsString::from);
            unsupported(&args::parse(given).expect("parsed").probe)
        };
        assert_eq!(named("--screenshot=a.png"), Some("--screenshot"));
        assert_eq!(named("--link-at=1,1"), Some("--link-at"));
        assert_eq!(named("--press=F5"), Some("--press"));
        assert_eq!(named("--find=x"), None);
    }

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

    #[test]
    fn keys_nobody_else_has_are_the_windows() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let none = Modifiers::default();
        let is = |key, held, wanted: fn(&Message) -> bool| wanted(&window_key(key, held));
        assert!(is(Key::Char('f'), ctrl, |m| matches!(m, Message::OpenFind)));
        assert!(is(Key::Char('o'), ctrl, |m| matches!(m, Message::Ask)));
        assert!(is(Key::Char('e'), ctrl, |m| matches!(m, Message::Edit)));
        assert!(is(Key::Escape, none, |m| matches!(m, Message::CloseFind)));
        assert!(is(Key::F(3), shift, |m| matches!(m, Message::FindStep(-1))));
        assert!(is(Key::Enter, none, |m| matches!(m, Message::Key(..))));
        assert!(is(Key::PageDown, none, |m| matches!(m, Message::Key(..))));
        assert!(is(Key::Char('f'), none, |m| matches!(m, Message::Key(..))));
    }
}

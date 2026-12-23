//! galley-next: a trial of galley on the paranoid-ui toolkit (docs/paranoid-ui-plan.md, stage 2).
//!
//! Shows a document's text, code and tables, and scrolls it. Images are boxes with their alt text;
//! code has no colours; there is no find, copying, links, reload or zoom key. It takes galley's
//! command line, and passes over the options for what it does not have.

mod colors;
mod output;
mod page;
mod tops;
mod typeset;

use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use colors::Colors;
use galley_view::args::{self, Args, Mode, Theme};
use galley_view::loading::load;
use output::{print_line, report_error};
use page::{AllLaid, Page, REFRESH};
use paranoid_ui::{
    App, FrameNews, Id, Options, Program, RunError, Size, UiError, Window, WindowId, run, theme,
};

/// The window's default size and least size.
const SIZE: Size = Size::new(900, 1000);
const LEAST: Size = Size::new(200, 150);

#[derive(Debug, Clone)]
enum Message {
    Frame(FrameNews),
    /// Threads have laid out the whole document.
    AllLaid(AllLaid),
    /// The benchmark's scrolling is at the end.
    ReachedEnd,
    Close,
}

/// What the benchmark records: when each frame was sent and what it took.
#[derive(Debug, Default)]
struct Frames {
    sent: Vec<Instant>,
    spent: Vec<Duration>,
}

struct Viewer {
    page: Id<Page>,
    window: WindowId,
    args: Args,
    started: Instant,
    /// How long the first window waited for the file to be read and parsed.
    loader_wait: Duration,
    shown: bool,
    scrolling: bool,
    at_end: bool,
    frames: Frames,
}

impl Viewer {
    fn page<'p>(
        &self,
        program: &'p mut Program<Message>,
    ) -> Result<&'p mut paranoid_ui::Ui<Message>, UiError> {
        program.window(self.window).ok_or(UiError::Gone)
    }

    /// The first frame, if this is it.
    fn first_frame(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        if self.shown {
            return Ok(());
        }
        self.shown = true;
        // A short document is laid out by the first frame, with no threads to wait for.
        if self.page(program)?.view(self.page)?.is_complete() {
            self.complete(program, Duration::ZERO)?;
        }
        if !self.args.probe.exit_after_first_frame {
            return Ok(());
        }
        let since_t0 = self
            .args
            .probe
            .t0
            .and_then(|t0| {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
                now.checked_sub(t0)
            })
            .map_or_else(
                || "unknown".to_owned(),
                |since| since.as_micros().to_string(),
            );
        let counts = self.page(program)?.view(self.page)?.counts();
        say(format_args!(
            "first_frame_us={since_t0} since_main_us={} loader_wait_us={} laid_out_before_first_frame={} \
             bytes_laid_out_before_first_frame={} leaves={}",
            self.started.elapsed().as_micros(),
            self.loader_wait.as_micros(),
            counts.laid_in_view,
            counts.bytes_in_view,
            counts.leaves,
        ))?;
        program.quit();
        Ok(())
    }

    /// The whole document is laid out: reports how long that took, or starts to scroll.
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

    fn start_scroll(&mut self, program: &mut Program<Message>) -> Result<(), UiError> {
        if self.args.probe.bench_scroll && !self.scrolling {
            self.scrolling = true;
            let page = self.page;
            self.page(program)?.update_view(page, Page::start_bench)?;
        }
        Ok(())
    }

    fn scroll_report(&self) -> Option<String> {
        let mut gaps: Vec<_> = self
            .frames
            .sent
            .windows(2)
            .filter_map(|pair| match pair {
                [before, after] => Some(after.duration_since(*before)),
                _ => None,
            })
            .collect();
        let mut busy = self.frames.spent.clone();
        gaps.sort_unstable();
        busy.sort_unstable();
        // As in the GTK version: over one and a half refresh intervals, a frame was missed.
        let dropped = gaps.iter().filter(|&&gap| gap * 2 > REFRESH * 3).count();
        Some(format!(
            "scroll_frames={} reached_end={} refresh_us={} refresh_known=false \
             median_interval_us={} p99_interval_us={} max_interval_us={} dropped={dropped} \
             p50_busy_us={} p99_busy_us={} max_busy_us={}",
            gaps.len(),
            self.at_end,
            REFRESH.as_micros(),
            percentile(&gaps, 50)?.as_micros(),
            percentile(&gaps, 99)?.as_micros(),
            gaps.last()?.as_micros(),
            percentile(&busy, 50)?.as_micros(),
            percentile(&busy, 99)?.as_micros(),
            busy.last()?.as_micros(),
        ))
    }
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
            Message::Frame(FrameNews::Sent { at, spent }) => {
                if self.scrolling {
                    self.frames.sent.push(at);
                    self.frames.spent.push(spent);
                    if self.at_end {
                        if let Some(report) = self.scroll_report() {
                            say(report)?;
                        } else {
                            report_error("--bench-scroll: no frames were recorded");
                        }
                        program.quit();
                    }
                    return Ok(());
                }
                self.first_frame(program)?;
                self.start_scroll(program)
            }
            Message::Frame(FrameNews::Read { .. }) => Ok(()),
            Message::AllLaid(laid) => {
                let page = self.page;
                self.page(program)?
                    .update_view(page, |page| page.take(&laid))?;
                self.complete(program, laid.took)
            }
            Message::ReachedEnd => {
                self.at_end = true;
                Ok(())
            }
            Message::Close => {
                program.close(self.window);
                Ok(())
            }
        }
    }
}

/// Prints a report. One that cannot be printed ends the program with an error.
fn say(report: impl std::fmt::Display) -> Result<(), UiError> {
    print_line(report).then_some(()).ok_or(UiError::Gone)
}

/// The value at `percent` in sorted `values`, nearest-rank.
fn percentile<T: Copy>(sorted: &[T], percent: usize) -> Option<T> {
    let rank = (sorted.len().saturating_mul(percent)).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied()
}

fn show(args: Args, file: std::path::PathBuf, started: Instant) -> Result<bool, RunError> {
    let title = file.file_name().map_or_else(
        || "Galley".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    // Read and parsed while the toolkit connects.
    let reading = thread::spawn(move || load(&file).map_err(|why| why.to_string()));
    let colors = Colors::new(args.theme == Theme::Dark);
    let mut options = Options::new("galley-next");
    let mut look = theme::CLASSIC;
    look.view = colors.page;
    look.text_on_view = colors.ink;
    // The page is the window: no frame of panel around it.
    look.panel_padding = 0;
    options.theme = look;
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
        let zoom = args.zoom;
        let opened = program.open(Window::new(title).size(SIZE), |ui| {
            ui.on_frame(|news| Some(Message::Frame(news)));
            let root = ui.root();
            let page = ui.add_view(root, Page::new(loaded, colors, zoom, proxy), LEAST)?;
            ui.focus(page)?;
            Ok(page)
        })?;
        let (window, page) = opened.ok_or(UiError::Gone)?;
        Ok(Viewer {
            page,
            window,
            args,
            started,
            loader_wait,
            shown: false,
            scrolling: false,
            at_end: false,
            frames: Frames::default(),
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
    fn percentile_is_nearest_rank() {
        let values = [10, 20, 30, 40];
        assert_eq!(percentile(&values, 50), Some(20));
        assert_eq!(percentile(&values, 99), Some(40));
        assert_eq!(percentile::<i32>(&[], 50), None);
    }
}

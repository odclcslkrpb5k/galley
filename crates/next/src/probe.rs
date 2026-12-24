//! The reports for scripts: start-up, scrolling, and the state of the page after a click or a while.
//! Their names are those of the GTK version's reports.

use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use galley_view::args::ProbeArgs;
use galley_view::threads;
use paranoid_ui::{Proxy, UiError};

use crate::Message;
use crate::output::print_line;
use crate::page::{Counts, Page, REFRESH};

/// How often to look whether the report can be made, and how long after an action at least: its
/// effect has been drawn by then.
const LOOK_EVERY: Duration = Duration::from_millis(20);
const LET_ACT: Duration = Duration::from_millis(200);

/// Prints a report. One that cannot be printed ends the program with an error.
pub(crate) fn say(report: impl std::fmt::Display) -> Result<(), UiError> {
    print_line(report).then_some(()).ok_or(UiError::Gone)
}

/// Has `update` look again and again, until the program ends.
pub(crate) fn tick(proxy: Proxy<Message>) {
    drop(threads::start(move || {
        while proxy.send(Message::Probe).is_ok() {
            thread::sleep(LOOK_EVERY);
        }
    }));
}

/// Whether nothing is to be waited for after the first frame.
pub(crate) fn is_ready_at_once(probe: &ProbeArgs) -> bool {
    probe.click_at.is_none()
        && probe.report_after.is_none()
        && probe.rewrite_with.is_none()
        && !probe.wait_images
        && probe.menu_at.is_none()
        && probe.find.is_none()
        && probe.drop.is_none()
        && probe.clipboard_to.is_none()
        && !probe.wait_highlights
}

/// What `--exit-after-first-frame` prints.
pub(crate) struct Report {
    /// What was known at the first frame.
    pub(crate) start: String,
    since: Instant,
    /// The file that a click would have opened in another window.
    pub(crate) opened: Option<String>,
    /// The menu's items, for --menu-at.
    pub(crate) menu: Option<String>,
}

impl Report {
    pub(crate) fn new(
        probe: &ProbeArgs,
        started: Instant,
        loader_wait: Duration,
        counts: Counts,
    ) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
        let since_t0 = probe.t0.and_then(|t0| now?.checked_sub(t0)).map_or_else(
            || "unknown".to_owned(),
            |since| since.as_micros().to_string(),
        );
        let start = format!(
            "first_frame_us={since_t0} since_main_us={} loader_wait_us={} \
             laid_out_before_first_frame={} bytes_laid_out_before_first_frame={} leaves={}",
            started.elapsed().as_micros(),
            loader_wait.as_micros(),
            counts.laid_in_view,
            counts.bytes_in_view,
            counts.leaves,
        );
        Self {
            start,
            since: Instant::now(),
            opened: None,
            menu: None,
        }
    }

    /// The whole report, once all that was asked for has happened.
    pub(crate) fn finished(
        &self,
        probe: &ProbeArgs,
        page: &Page,
        frames: &Frames,
    ) -> Option<String> {
        let counts = page.counts();
        let waits = self.since.elapsed() < probe.report_after.unwrap_or(LET_ACT)
            || (probe.rewrite_with.is_some() && counts.reloads == 0)
            // Until the threads are done, the height is part guess.
            || !page.is_complete()
            || ((probe.wait_images || probe.wait_highlights) && page.is_busy());
        if waits {
            return None;
        }
        let (images, code) = (page.images(), page.highlights());
        let button = page.first_button();
        let button = button.map(|at| format!("{},{}", at.x, at.y));
        let or_none = |text: &Option<String>| text.clone().unwrap_or_else(|| "none".to_owned());
        Some(format!(
            "{} document_height={} top_leaf={} notices={} reloads={} images_loaded={} \
             images_failed={} images_loading={} code_highlighted={} code_no_grammar={} \
             code_stopped={} code_pending={} dark={} opened={} menu={} copy_button={} laid_out={} frames={} longest_us={} found={:?}",
            self.start,
            page.height(),
            page.top_leaf(),
            counts.notices,
            counts.reloads,
            images.loaded,
            images.failed,
            images.loading,
            code.highlighted,
            code.no_grammar,
            code.stopped,
            code.pending,
            page.is_dark(),
            or_none(&self.opened),
            or_none(&self.menu),
            or_none(&button),
            counts.laid_in_view,
            frames.spent.len(),
            frames.spent.iter().max().map_or(0, Duration::as_micros),
            page.found(),
        ))
    }
}

/// What the benchmark records: when each frame was sent and what it took.
#[derive(Debug, Default)]
pub(crate) struct Frames {
    sent: Vec<Instant>,
    spent: Vec<Duration>,
}

impl Frames {
    pub(crate) fn add(&mut self, at: Instant, spent: Duration) {
        self.sent.push(at);
        self.spent.push(spent);
    }

    /// The report, once the scrolling has reached the end.
    pub(crate) fn report(&self) -> Option<String> {
        let mut gaps: Vec<_> = self
            .sent
            .windows(2)
            .filter_map(|pair| match pair {
                [before, after] => Some(after.duration_since(*before)),
                _ => None,
            })
            .collect();
        let mut busy = self.spent.clone();
        gaps.sort_unstable();
        busy.sort_unstable();
        // As in the GTK version: over one and a half refresh intervals, a frame was missed.
        let dropped = gaps.iter().filter(|&&gap| gap * 2 > REFRESH * 3).count();
        Some(format!(
            "scroll_frames={} reached_end=true refresh_us={} refresh_known=false \
             median_interval_us={} p99_interval_us={} max_interval_us={} dropped={dropped} \
             p50_busy_us={} p99_busy_us={} max_busy_us={}",
            gaps.len(),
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

/// The value at `percent` in sorted `values`, nearest-rank.
fn percentile<T: Copy>(sorted: &[T], percent: usize) -> Option<T> {
    let rank = (sorted.len().saturating_mul(percent)).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied()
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

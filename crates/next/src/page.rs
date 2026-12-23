//! The document in a view: which leaves are in sight, where they are, and scrolling them.
//!
//! What is in sight is laid out at once. Threads then lay out every leaf for its exact height:
//! estimates are used only until that is done. Of the layouts only those near the view are kept,
//! since a screen of them takes well under a millisecond and all of them a lot of memory. The place in the document is kept as a leaf and an offset in it, so nothing moves on the
//! screen when the heights above become exact.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use galley_view::geometry::Metrics;
use galley_view::image::ImageTable;
use galley_view::loading::Loaded;
use galley_view::navigation::{self, Action};
use galley_view::paint::LeafPaint;
use galley_view::units;
use paranoid_ui::{
    Context, Key, Measure, Modifiers, Painter, Point, Proxy, Rect, Response, Scroll, Size,
    TextSize, Typefaces, Typesetter, View, ViewEvent,
};

use crate::Message;
use crate::colors::Colors;
use crate::tops::Tops;
use crate::typeset::{ColumnWidths, Laid, Setup, px};

/// Space around the document, in em, as in the GTK version.
const MARGIN_EM: f64 = 2.0;
/// Threads that lay out the whole document.
const THREADS: usize = 4;
/// A document estimated to be this many times as high as the view has a scrollbar for certain.
const SURELY_LONGER: i64 = 3;
/// More layouts than this, and those further than `NEAR` leaves from the view go.
const KEPT: usize = 512;
const NEAR: usize = 128;
/// The timer that moves the benchmark on.
const BENCH: u32 = 0;
/// `--bench-scroll`'s speed, in pixels per second, and the most frames it is made for: the GTK
/// version's.
const BENCH_SPEED: f64 = 3000.0;
const BENCH_FRAMES: f64 = 3000.0;
/// A frame of a 60 Hz screen. The toolkit does not say what the screen's is.
pub(crate) const REFRESH: Duration = Duration::from_micros(16_667);

/// The document, shared with the threads that lay it out.
struct Document {
    /// Without those inside closed `<details>`: opening them is stage 3.
    paints: Vec<LeafPaint>,
    details: Vec<bool>,
    images: ImageTable,
}

impl Document {
    fn new(loaded: Loaded) -> Self {
        let details = loaded.details;
        let is_open =
            |id: &galley_core::units::DetailsId| details.get(id.index()).copied().unwrap_or(true);
        let mut paints = loaded.paints;
        paints.retain(|paint| paint.details.iter().all(is_open));
        Self {
            paints,
            images: ImageTable::new(loaded.images),
            details,
        }
    }

    fn lay(
        &self,
        paint: &LeafPaint,
        look: Look,
        columns: &mut ColumnWidths,
        lay_out: &mut crate::typeset::LayOut<'_>,
    ) -> Laid {
        let setup = Setup {
            metrics: look.metrics,
            colors: look.colors,
            images: &self.images,
        };
        let open = paint
            .summary_of
            .is_some_and(|id| self.details.get(id.index()).copied().unwrap_or(true));
        setup.lay(paint, look.width, open, columns, lay_out)
    }

    /// Every leaf's height, by `THREADS` threads that lay it out.
    fn heights(&self, look: Look, typefaces: &Typefaces) -> Vec<i64> {
        let share = self.paints.len().div_ceil(THREADS).max(1);
        thread::scope(|scope| {
            let threads: Vec<_> = self
                .paints
                .chunks(share)
                .map(|paints| {
                    scope.spawn(move || {
                        let mut typesetter = Typesetter::new(typefaces.clone());
                        let mut columns = ColumnWidths::new();
                        let mut lay_out = |text: &_, room| typesetter.lay_out(text, room);
                        paints
                            .iter()
                            .map(|paint| self.lay(paint, look, &mut columns, &mut lay_out).height)
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|thread| thread.join().unwrap_or_default())
                .collect()
        })
    }
}

/// What a layout depends on besides the leaf.
#[derive(Debug, Clone, Copy)]
struct Look {
    metrics: Metrics,
    colors: Colors,
    /// The width of the view's text.
    width: i64,
}

/// The exact height of every leaf, from threads.
#[derive(Debug, Clone)]
pub(crate) struct AllLaid {
    /// Which layout of the view this answers.
    epoch: u64,
    heights: Arc<Vec<i64>>,
    pub(crate) took: Duration,
}

/// `--bench-scroll` under way.
#[derive(Debug, Clone, Copy)]
struct Bench {
    /// Pixels per second.
    speed: f64,
    last: Instant,
    /// When the next step is due: a refresh after the last one was, not after it was made.
    due: Instant,
}

/// What has been done, for the reports.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counts {
    pub(crate) leaves: usize,
    /// Leaves laid out by the view itself, and the bytes of their text.
    pub(crate) laid_in_view: usize,
    pub(crate) bytes_in_view: usize,
    /// Leaves that the threads and the view gave different heights.
    pub(crate) mismatches: usize,
}

pub(crate) struct Page {
    document: Arc<Document>,
    colors: Colors,
    zoom: f64,
    proxy: Proxy<Message>,
    look: Option<Look>,
    /// The text width, and the fonts' generation, that everything below was laid out for.
    laid_for: Option<(i64, u64)>,
    view: Size,
    epoch: u64,
    /// The first of two calls of `layout` was answered without any work: the scrollbar that takes
    /// some of the width is certain to come.
    awaits_bar: bool,
    /// The leaves in sight laid out, and others near them.
    near: BTreeMap<usize, Laid>,
    /// Whether every height is exact.
    exact: bool,
    tops: Tops,
    columns: ColumnWidths,
    /// The leaf at the top of the view, and how far into it that is (above the first: negative).
    place: (usize, i64),
    counts: Counts,
    /// When the benchmark last moved the document, and how fast it goes.
    bench: Option<Bench>,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

impl Page {
    pub(crate) fn new(loaded: Loaded, colors: Colors, zoom: f64, proxy: Proxy<Message>) -> Self {
        let document = Document::new(loaded);
        let leaves = document.paints.len();
        Self {
            document: Arc::new(document),
            colors,
            zoom,
            proxy,
            look: None,
            laid_for: None,
            view: Size::new(0, 0),
            epoch: 0,
            awaits_bar: false,
            near: BTreeMap::new(),
            exact: false,
            tops: Tops::new(std::iter::empty()),
            columns: ColumnWidths::new(),
            place: (0, i64::MIN),
            counts: Counts {
                leaves,
                ..Counts::default()
            },
            bench: None,
        }
    }

    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }

    /// Whether every leaf's height is exact.
    pub(crate) fn is_complete(&self) -> bool {
        self.exact
    }

    /// The document's height without its margins, as the GTK version reports it.
    pub(crate) fn height(&self) -> i64 {
        self.tops.end()
    }

    fn margin(&self) -> i64 {
        self.look.map_or(0, |look| look.metrics.px(MARGIN_EM))
    }

    /// The height of the document with its margins.
    fn length(&self) -> i64 {
        self.tops.end() + 2 * self.margin()
    }

    fn end(&self) -> i64 {
        (self.length() - i64::from(self.view.h())).max(0)
    }

    /// How far down the document the view is.
    fn position(&self) -> i64 {
        let (leaf, into) = self.place;
        let top = self.tops.start(leaf).unwrap_or(0);
        top.saturating_add(self.margin())
            .saturating_add(into)
            .clamp(0, self.end())
    }

    fn go_to(&mut self, position: i64) {
        let y = position.clamp(0, self.end()) - self.margin();
        let leaf = self.tops.leaf_at(y);
        self.place = (leaf, y - self.tops.start(leaf).unwrap_or(0));
    }

    /// The leaves in sight, for the view at its place.
    fn in_sight(&self) -> std::ops::Range<usize> {
        let top = self.position() - self.margin();
        let bottom = top + i64::from(self.view.h());
        self.tops.between(top, bottom)
    }

    fn sight_is_laid(&self) -> bool {
        self.in_sight().all(|leaf| self.near.contains_key(&leaf))
    }

    /// Lays out one leaf, unless it is already, and gives its height.
    fn lay_leaf(
        &mut self,
        leaf: usize,
        look: Look,
        text: &mut Measure<'_>,
    ) -> Option<(usize, i64)> {
        let paint = self.document.paints.get(leaf)?;
        if self.near.contains_key(&leaf) {
            return None;
        }
        let mut typeset = |rich: &_, room| text.lay_out(rich, room);
        let laid = self
            .document
            .lay(paint, look, &mut self.columns, &mut typeset);
        self.counts.laid_in_view += 1;
        self.counts.bytes_in_view += paint.text.len();
        let height = laid.height;
        self.near.insert(leaf, laid);
        Some((leaf, height))
    }

    /// Lays out what is in sight and is not yet. Heights that turn out different move the rest, so it
    /// looks again until nothing is missing.
    fn lay_sight(&mut self, look: Look, text: &mut Measure<'_>) {
        while !self.sight_is_laid() {
            let mut heights = Vec::new();
            for leaf in self.in_sight() {
                heights.extend(self.lay_leaf(leaf, look, text));
            }
            self.tops.set(&heights);
        }
        if self.near.len() > KEPT {
            let sight = self.in_sight();
            let near = sight.start.saturating_sub(NEAR)..sight.end.saturating_add(NEAR);
            self.near.retain(|leaf, _| near.contains(leaf));
        }
    }

    /// Starts over for a new width or new fonts.
    fn start(&mut self, look: Look) {
        self.epoch += 1;
        self.look = Some(look);
        self.exact = false;
        self.columns.clear();
        self.near.clear();
        let estimates = self.document.paints.iter();
        let estimates = estimates.map(|paint| look.metrics.estimate(paint, look.width));
        self.tops = Tops::new(estimates);
    }

    /// Has threads lay out every leaf, and the result sent to `update`.
    fn lay_rest(&self, look: Look, typefaces: Typefaces) {
        let (document, proxy) = (Arc::clone(&self.document), self.proxy.clone());
        let epoch = self.epoch;
        drop(thread::spawn(move || {
            let started = Instant::now();
            let heights = Arc::new(document.heights(look, &typefaces));
            let took = started.elapsed();
            let sent = proxy.send(Message::AllLaid(AllLaid {
                epoch,
                heights,
                took,
            }));
            // The program has ended: there is nobody to tell.
            drop(sent);
        }));
    }

    /// Takes what the threads made.
    pub(crate) fn take(&mut self, laid: &AllLaid) -> Response<Message> {
        // An answer to a width that is no more, or from a thread that failed.
        if laid.epoch != self.epoch || laid.heights.len() != self.document.paints.len() {
            return Response::none();
        }
        self.counts.mismatches = self
            .near
            .iter()
            .filter(|(leaf, own)| laid.heights.get(**leaf) != Some(&own.height))
            .count();
        self.tops = Tops::new(laid.heights.iter().copied());
        self.exact = true;
        // What is in sight was exact already, unless the view is at the end and moved.
        Response::none().redraw()
    }

    /// Scrolls to a position. What is in sight then is laid out before the next frame.
    fn scroll_to(&mut self, position: i64) -> Response<Message> {
        let before = self.position();
        self.go_to(position);
        if self.position() == before {
            Response::none()
        } else if self.sight_is_laid() {
            Response::none().redraw()
        } else {
            Response::none().layout()
        }
    }

    pub(crate) fn start_bench(&mut self) -> Response<Message> {
        let speed = BENCH_SPEED.max(units::px_to_f64(self.end()) / BENCH_FRAMES * 60.0);
        let last = Instant::now();
        let due = last + REFRESH;
        self.bench = Some(Bench { speed, last, due });
        Response::none().timer(BENCH, REFRESH)
    }

    /// One step of the benchmark: as far as the time since the last one says.
    fn bench_step(&mut self) -> Response<Message> {
        let Some(Bench { speed, last, due }) = self.bench else {
            return Response::none();
        };
        let now = Instant::now();
        let step = units::round_px(speed * now.duration_since(last).as_secs_f64());
        // A step missed is not made up for.
        let due = (due + REFRESH).max(now);
        let last = now;
        self.bench = Some(Bench { speed, last, due });
        let response = self.scroll_to(self.position() + step);
        if self.position() >= self.end() {
            self.bench = None;
            return response.message(Message::ReachedEnd);
        }
        response.timer(BENCH, due.saturating_duration_since(Instant::now()))
    }

    fn key(&mut self, key: Key, held: Modifiers) -> Response<Message> {
        let Some(action) = known(key).and_then(|key| {
            let held = navigation::Modifiers {
                control: held.ctrl,
                shift: held.shift,
                alt: held.alt,
                desktop: held.logo,
            };
            navigation::action(key, held)
        }) else {
            return Response::unused();
        };
        match action {
            Action::Scroll(scroll) => {
                let em = self.look.map_or(16.0, |look| look.metrics.em_px);
                let target = navigation::scroll_target(
                    scroll,
                    units::px_to_f64(self.position()),
                    f64::from(self.view.h()),
                    units::px_to_f64(self.length()),
                    em,
                );
                self.scroll_to(units::round_px(target))
            }
            Action::Close => Response::none().message(Message::Close),
            // Stages 3 and 4.
            Action::Back
            | Action::Forward
            | Action::Edit
            | Action::Zoom(_)
            | Action::Reload
            | Action::Find
            | Action::FindNext
            | Action::FindPrevious => Response::unused(),
        }
    }
}

fn known(key: Key) -> Option<navigation::Key> {
    use navigation::Key as Known;
    Some(match key {
        Key::Char(typed) => Known::Char(typed.to_ascii_lowercase()),
        Key::Up => Known::Up,
        Key::Down => Known::Down,
        Key::Left => Known::Left,
        Key::Right => Known::Right,
        Key::PageUp => Known::PageUp,
        Key::PageDown => Known::PageDown,
        Key::Home => Known::Home,
        Key::End => Known::End,
        Key::Backspace => Known::Backspace,
        Key::F(3) => Known::F3,
        Key::F(5) => Known::F5,
        Key::Tab | Key::Enter | Key::Escape | Key::Delete | Key::Menu | Key::F(_) => return None,
    })
}

/// The body's em in pixels. The GTK version takes the desktop's font size, which GTK 4 gives in
/// pixels, for points, and so shows text a third larger than the desktop's (2026-12-23); the trial
/// does the same, so that the two can be compared.
fn em_px(size: TextSize) -> f64 {
    // The toolkit does not say what a size is in pixels, but sizes can be compared.
    let (mut low, mut high) = (0_u16, u16::MAX);
    while low < high {
        let middle = low + (high - low) / 2;
        if TextSize::parts(middle) < size {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    f64::from(low) / 64.0 * 96.0 / 72.0
}

/// How far one step of the wheel goes, as in GTK: the view's height to the power of two thirds.
fn wheel_step(height: i32) -> f64 {
    f64::from(height.max(1)).powf(2.0 / 3.0)
}

impl View<Message> for Page {
    fn layout(&mut self, cx: &Context<'_>, text: &mut Measure<'_>) -> Response<Message> {
        let metrics = Metrics {
            em_px: em_px(text.typefaces().size()) * self.zoom,
        };
        let look = Look {
            metrics,
            colors: self.colors,
            width: (i64::from(cx.size.w()) - 2 * metrics.px(MARGIN_EM)).max(1),
        };
        self.view = cx.size;
        // Called first with all the room, and again with less if there is a scrollbar. If one is
        // certain, the first layout would be thrown away.
        let content = (look.width, text.generation());
        if self.look.is_none() {
            self.start(look);
        }
        let long = self.length() > SURELY_LONGER * i64::from(cx.size.h());
        self.awaits_bar = long && !self.awaits_bar;
        if self.awaits_bar {
            return Response::none();
        }
        let changed = self.laid_for != Some(content);
        if changed {
            self.laid_for = Some(content);
            self.start(look);
        }
        self.lay_sight(look, text);
        if changed {
            if long {
                self.lay_rest(look, text.typefaces());
            } else {
                self.lay_short(look, text);
            }
        }
        Response::none()
    }

    fn scroll(&self) -> Scroll {
        Scroll {
            length: self.length(),
            page: i64::from(self.view.h()),
            position: self.position(),
            step: units::round_px(wheel_step(self.view.h())),
            ..Scroll::default()
        }
    }

    fn event(&mut self, _cx: &Context<'_>, event: ViewEvent) -> Response<Message> {
        match event {
            ViewEvent::Wheel { amount, .. } => {
                let by = f64::from(amount) / 120.0 * wheel_step(self.view.h());
                self.scroll_to(self.position() + units::round_px(by))
            }
            ViewEvent::ScrollTo(position) => self.scroll_to(position),
            ViewEvent::Key(key, held) => self.key(key, held),
            ViewEvent::Timer(BENCH) => self.bench_step(),
            // Clicks are stage 4's.
            ViewEvent::Pressed { .. }
            | ViewEvent::Released { .. }
            | ViewEvent::Moved { .. }
            | ViewEvent::Cancelled
            | ViewEvent::Focus(_)
            | ViewEvent::Timer(_)
            | _ => Response::none(),
        }
    }

    fn paint(&self, _cx: &Context<'_>, painter: &mut Painter<'_>) {
        let exposed = painter.exposed();
        let (from, to) = (i64::from(exposed.y()), i64::from(exposed.bottom()));
        let left = px(self.margin());
        let above = self.margin() - self.position();
        for leaf in self.in_sight() {
            let (Some(start), Some(laid)) = (self.tops.start(leaf), self.near.get(&leaf)) else {
                continue;
            };
            let top = start + above;
            if top + laid.height <= from || top >= to {
                continue;
            }
            let at = Point::new(left, px(top));
            for (rect, color) in &laid.fills {
                painter.fill(rect.moved(at.x, at.y), *color);
            }
            let place = |point: &Point| Point::new(point.x + at.x, point.y + at.y);
            for (point, layout) in &laid.texts {
                painter.layout(place(point), layout);
            }
            for (room, point, layout) in &laid.captions {
                let room: Rect = room.moved(at.x, at.y);
                painter.clipped(room, |painter| painter.layout(place(point), layout));
            }
        }
    }
}

impl Page {
    /// Lays out all of a document of a few pages at once: no thread is worth it.
    fn lay_short(&mut self, look: Look, text: &mut Measure<'_>) {
        let mut heights = Vec::new();
        for leaf in 0..self.document.paints.len() {
            heights.extend(self.lay_leaf(leaf, look, text));
        }
        self.tops.set(&heights);
        self.exact = true;
    }
}

//! The document in a view: which leaves are in sight, where they are, and moving through them.
//!
//! What is in sight is laid out at once. Threads then lay out every leaf for its exact height:
//! estimates are used only until that is done. Of the layouts only those near the view are kept,
//! since a screen of them takes well under a millisecond and all of them a lot of memory. The place
//! in the document is kept as a leaf and an offset in it, so nothing moves on the screen when
//! heights above it change: when they become exact, an image arrives or details close.
//!
//! What can wait until there is something to see (images, code's colours) starts after a frame, and
//! is collected by a timer that runs only while something is under way.

mod find;
mod hover;
mod select;
mod welcome;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use galley_core::model::anchor_name;
use galley_core::units::{CodeBlockId, DetailsId, ImageId, LeafId, TableId};
use galley_view::copying::code_block_ranges;
use galley_view::geometry::Metrics;
use galley_view::highlighting::{HighlightCounts, Highlighting};
use galley_view::image::ImageTable;
use galley_view::images::{Gallery, ImageCounts, ImageState, PICTURE_BUDGET};
use galley_view::links::{self, Opening};
use galley_view::loading::Loaded;
use galley_view::navigation::{self, Action, History, WheelZoom};
use galley_view::paint::{LeafPaint, Target, first_paint_of};
use galley_view::units;
use paranoid_ui::{
    Action as DropAction, Context, DragOver, DrawingFonts, Family, Got, Image, Key, Measure,
    Modifiers, MouseButton, Painter, Point, Pointer, Proxy, Rect, Response, RichText, Scroll, Size,
    Taking, TextFace, TextSize, Typefaces, Typesetter, Verdict, View, ViewEvent,
};

use crate::Message;
use crate::colors::Colors;
use crate::outside::{self, Outside};
use crate::pictures::{Made, Maker, Picture, decode};
use crate::tops::Tops;
use crate::typeset::{ColumnWidths, Laid, LayOut, Now, Placed, Setup, px};

pub(crate) use hover::COPY_SELECTED;

/// Space around the document, in em, as in the GTK version.
const MARGIN_EM: f64 = 2.0;
/// Threads that lay out the whole document.
const THREADS: usize = 4;
/// A document estimated to be this many times as high as the view has a scrollbar for certain.
const SURELY_LONGER: i64 = 3;
/// More layouts than this, and those further than `NEAR` leaves from the view go.
const KEPT: usize = 512;
const NEAR: usize = 128;
/// Leaves laid out again at once when their images arrive. More are left to the threads.
const FEW: usize = 64;

/// The timers: the benchmark's next step, a look at what threads have found, the view having been
/// still for a while, the end of a notice, a look whether the pointer is still there, the end of a
/// copy button's tick, and scrolling while text is selected beyond the view.
const BENCH: u32 = 0;
const COLLECT: u32 = 1;
const STILL: u32 = 2;
const NOTICE: u32 = 3;
const HOVER: u32 = 4;
const COPIED: u32 = 5;
const SCROLL: u32 = 6;

/// How files come when they are dropped.
const FILES: &str = "text/uri-list";

const COLLECT_EVERY: Duration = Duration::from_millis(16);
/// Images are asked for when the view has not moved for this long: not all that a fling passes.
const STILL_FOR: Duration = Duration::from_millis(100);
/// How long a notice stays.
const NOTICE_FOR: Duration = Duration::from_secs(6);

/// `--bench-scroll`'s speed, in pixels per second, and the most frames it is made for: the GTK
/// version's.
const BENCH_SPEED: f64 = 3000.0;
const BENCH_FRAMES: f64 = 3000.0;
/// A frame of a 60 Hz screen. The toolkit does not say what the screen's is.
pub(crate) const REFRESH: Duration = Duration::from_micros(16_667);

/// The document, shared with the threads that lay it out.
struct Document {
    paints: Vec<LeafPaint>,
    images: Arc<ImageTable>,
}

impl Document {
    fn lay(
        &self,
        paint: &LeafPaint,
        look: Look,
        now: &Now<'_>,
        columns: &mut ColumnWidths,
        typeset: &mut LayOut<'_>,
    ) -> Laid {
        let setup = Setup {
            metrics: look.metrics,
            colors: look.colors,
            images: &self.images,
        };
        setup.lay(paint, look.width, now, columns, typeset)
    }

    /// Every leaf's height, by `THREADS` threads that lay it out.
    fn heights(&self, look: Look, typefaces: &Typefaces) -> Vec<i64> {
        let share = self.paints.len().div_ceil(THREADS).max(1);
        let lay = |paints: &[LeafPaint]| -> Vec<i64> {
            let mut typesetter = Typesetter::new(typefaces.clone());
            let mut columns = ColumnWidths::new();
            let mut typeset = |text: &_, room| typesetter.lay_out(text, room);
            let now = Now {
                open: true,
                tokens: Vec::new(),
                failed: &|_| false,
            };
            paints
                .iter()
                .map(|paint| {
                    self.lay(paint, look, &now, &mut columns, &mut typeset)
                        .height
                })
                .collect()
        };
        thread::scope(|scope| {
            let threads: Vec<_> = self
                .paints
                .chunks(share)
                .map(|paints| scope.spawn(move || lay(paints)))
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

impl Look {
    /// The font of notices and the like: a little smaller than the body's.
    fn caption(self) -> TextFace {
        let parts = units::round_px(self.metrics.em_px * 0.85 * 64.0);
        TextFace {
            family: Family::Sans,
            bold: false,
            italic: false,
            size: TextSize::parts(u16::try_from(parts).unwrap_or(u16::MAX)),
        }
    }
}

/// The exact height of every leaf, from threads.
#[derive(Debug, Clone)]
pub(crate) struct AllLaid {
    /// Which question this answers.
    epoch: u64,
    /// The version of the image sizes that the threads began with.
    images: u64,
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
    pub(crate) notices: usize,
    pub(crate) reloads: usize,
}

/// What a click would act on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hit {
    /// The copy button of a code block.
    Copy(CodeBlockId),
    Link(Target),
    Summary(DetailsId),
}

/// A place in the document that a change of size leaves where it is: a leaf, and how much of it is
/// above the view's top. `None` is the very top.
type Spot = Option<(usize, f64)>;

/// What is shown, how, and from where: what the program is told to do.
#[derive(Debug, Clone)]
pub(crate) struct Opened {
    /// None: the welcome.
    pub(crate) path: Option<PathBuf>,
    pub(crate) anchor: Option<String>,
    pub(crate) offline: bool,
    pub(crate) colors: Colors,
    pub(crate) zoom: f64,
    /// Load no images, and colour no code: `--check-heights`.
    pub(crate) bare: bool,
    /// Colour all code at once: `--wait-highlights`.
    pub(crate) color_all: bool,
}

pub(crate) struct Page {
    opened: Opened,
    proxy: Proxy<Message>,
    document: Arc<Document>,
    anchors: HashMap<String, LeafId>,
    gallery: Gallery<Picture>,
    highlighting: Highlighting,
    /// The paints that are pieces of each table.
    tables: HashMap<TableId, Vec<usize>>,
    /// Which details are open.
    open: Vec<bool>,
    code_texts: Vec<String>,
    /// The paints of each code block.
    code_blocks: HashMap<CodeBlockId, Range<usize>>,

    look: Option<Look>,
    /// The text width, the fonts' generation and the zoom that all below was laid out for.
    laid_for: Option<(i64, u64, u64)>,
    view: Size,
    epoch: u64,
    /// The first of two calls of `layout` was answered without any work: the scrollbar that takes
    /// some of the width is certain to come.
    awaits_bar: bool,
    /// The leaves in sight laid out, and others near them.
    near: BTreeMap<usize, Laid>,
    /// Every leaf's height when it is shown: estimated, until it was laid out.
    heights: Vec<i64>,
    /// Whether every height is exact.
    exact: bool,
    /// Leaves whose image has arrived, to lay out again.
    dirty: BTreeSet<usize>,
    tops: Tops,
    columns: ColumnWidths,

    /// The leaf at the top of the view, and how far into it that is (above the first: negative).
    place: (usize, i64),
    /// Where the view is to be once it is laid out anew.
    spot: Option<Spot>,
    history: History<Spot>,
    /// What the left button went down on.
    pressed: Option<Hit>,
    wheel_zoom: WheelZoom,

    /// The fonts for the text of drawings, known once there are fonts at all.
    fonts: Arc<OnceLock<Arc<DrawingFonts>>>,
    maker: Maker,
    /// Pictures made in the size they are drawn at. `None` while that is under way, or if it failed.
    made: HashMap<ImageId, (Size, Option<Arc<Image>>)>,
    collecting: bool,
    /// Where the view was at the last frame.
    framed_at: Option<i64>,
    notice: Option<String>,
    selecting: select::Selecting,
    /// What selected text is painted over with.
    tint: Option<Image>,
    finding: find::Finding,
    /// What the pointer is over: noted where the toolkit only asks (`hover`).
    hover: RefCell<hover::Hover>,
    /// The code block whose button was just used.
    copied: Option<CodeBlockId>,
    welcome: Option<welcome::Welcome>,
    counts: Counts,
    bench: Option<Bench>,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

/// The parts of a page that a file is made into.
fn parts(
    loaded: Loaded,
    opened: &Opened,
    fonts: &Arc<OnceLock<Arc<DrawingFonts>>>,
) -> (Document, Gallery<Picture>, Highlighting) {
    let fonts = Arc::clone(fonts);
    let gallery = Gallery::new(
        loaded.images,
        &loaded.paints,
        opened.path.clone(),
        opened.offline,
        !opened.bare,
        Arc::new(move |bytes: &[u8]| {
            let fonts = fonts.get_or_init(Arc::default);
            decode(bytes, fonts)
        }),
    );
    let highlighting = Highlighting::new(loaded.code, &loaded.paints, !opened.bare);
    let document = Document {
        paints: loaded.paints,
        images: Arc::clone(gallery.table()),
    };
    (document, gallery, highlighting)
}

/// Each table's pieces.
fn pieces(paints: &[LeafPaint]) -> HashMap<TableId, Vec<usize>> {
    let mut tables: HashMap<TableId, Vec<usize>> = HashMap::new();
    for (index, paint) in paints.iter().enumerate() {
        if let Some(table) = &paint.table {
            tables.entry(table.columns.table).or_default().push(index);
        }
    }
    tables
}

impl Page {
    pub(crate) fn new(mut loaded: Loaded, opened: Opened, proxy: Proxy<Message>) -> Self {
        let fonts = Arc::new(OnceLock::new());
        let anchors = std::mem::take(&mut loaded.anchors);
        let open = std::mem::take(&mut loaded.details);
        let code_texts = std::mem::take(&mut loaded.code_texts);
        let (document, gallery, highlighting) = parts(loaded, &opened, &fonts);
        let leaves = document.paints.len();
        let mut page = Self {
            tables: pieces(&document.paints),
            code_blocks: code_block_ranges(&document.paints),
            code_texts,
            tint: select::tint(opened.colors),
            opened,
            proxy,
            document: Arc::new(document),
            anchors,
            gallery,
            highlighting,
            open,
            look: None,
            laid_for: None,
            view: Size::new(0, 0),
            epoch: 0,
            awaits_bar: false,
            near: BTreeMap::new(),
            heights: Vec::new(),
            exact: false,
            dirty: BTreeSet::new(),
            tops: Tops::new(std::iter::empty()),
            columns: ColumnWidths::new(),
            place: (0, i64::MIN),
            spot: None,
            history: History::default(),
            pressed: None,
            wheel_zoom: WheelZoom::default(),
            fonts,
            maker: Maker::default(),
            made: HashMap::new(),
            collecting: false,
            framed_at: None,
            notice: None,
            selecting: select::Selecting::default(),
            finding: find::Finding::default(),
            hover: RefCell::default(),
            copied: None,
            welcome: None,
            counts: Counts {
                leaves,
                ..Counts::default()
            },
            bench: None,
        };
        // One that is not there is told of after the first frame.
        let asked = page.opened.anchor.as_ref();
        if let Some(paint) = asked.and_then(|name| page.anchor(name)) {
            page.opened.anchor = None;
            page.open_around(paint);
            page.place = (paint, 0);
        }
        page
    }

    /// Shows what the file holds now: from the same leaf on, with the remote images and the colours
    /// that are still good.
    pub(crate) fn replace(&mut self, mut loaded: Loaded) -> Response<Message> {
        self.anchors = std::mem::take(&mut loaded.anchors);
        self.open = std::mem::take(&mut loaded.details);
        self.code_texts = std::mem::take(&mut loaded.code_texts);
        let (document, mut gallery, mut highlighting) = parts(loaded, &self.opened, &self.fonts);
        gallery.adopt(&self.gallery);
        highlighting.adopt(&self.highlighting);
        (self.gallery, self.highlighting) = (gallery, highlighting);
        self.tables = pieces(&document.paints);
        self.code_blocks = code_block_ranges(&document.paints);
        let last = document.paints.len().saturating_sub(1);
        self.document = Arc::new(document);
        self.made.clear();
        self.pressed = None;
        self.notice = None;
        self.copied = None;
        self.hover.take();
        self.forget_selection();
        self.framed_at = None;
        self.laid_for = None;
        self.counts.reloads += 1;
        self.counts.leaves = self.document.paints.len();
        if self.position() > 0 {
            self.place = (self.place.0.min(last), 0);
        }
        // Not where the old file's leaves would put it.
        self.spot = Some((self.position() > 0).then_some((self.place.0, 0.0)));
        self.find_again();
        Response::none().layout()
    }

    /// Shows another file, from its top.
    pub(crate) fn show(&mut self, loaded: Loaded, path: PathBuf) -> Response<Message> {
        self.opened.path = Some(path);
        self.welcome = None;
        self.history = History::default();
        self.place = (0, i64::MIN);
        let response = self.replace(loaded);
        self.counts.reloads = 0;
        response
    }

    /// Takes other colours: the desktop turned dark, or light.
    pub(crate) fn recolor(&mut self, colors: Colors) -> Response<Message> {
        self.opened.colors = colors;
        self.tint = select::tint(colors);
        self.welcome = None;
        self.near.clear();
        Response::none().layout()
    }

    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }

    pub(crate) fn is_dark(&self) -> bool {
        self.opened.colors.dark
    }

    pub(crate) fn images(&self) -> ImageCounts {
        self.gallery.counts()
    }

    pub(crate) fn highlights(&self) -> HighlightCounts {
        self.highlighting.counts()
    }

    /// Whether images are loading, or code is being coloured.
    pub(crate) fn is_busy(&self) -> bool {
        self.gallery.busy()
            || self.highlighting.busy()
            || self.made.values().any(|(_, image)| image.is_none())
    }

    /// Whether every leaf's height is exact.
    pub(crate) fn is_complete(&self) -> bool {
        self.exact
    }

    /// The document's height without its margins, as the GTK version reports it.
    pub(crate) fn height(&self) -> i64 {
        self.tops.end()
    }

    /// The leaf at the top of the view.
    pub(crate) fn top_leaf(&self) -> usize {
        self.tops.leaf_at(self.position() - self.margin())
    }

    // Where things are.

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

    /// The place as it is kept over a change of size.
    fn here(&self) -> Spot {
        if self.position() == 0 {
            return None;
        }
        let y = self.position() - self.margin();
        let leaf = self.tops.leaf_at(y);
        let into = y - self.tops.start(leaf)?;
        let height = self.heights.get(leaf).copied().unwrap_or(1).max(1);
        Some((
            leaf,
            units::px_to_f64(into.max(0)) / units::px_to_f64(height),
        ))
    }

    fn go_to_spot(&mut self, spot: Spot) {
        self.place = spot.map_or((0, i64::MIN), |(leaf, share)| {
            let height = self.heights.get(leaf).copied().unwrap_or(0);
            (leaf, units::round_px(units::px_to_f64(height) * share))
        });
    }

    /// Whether a leaf is shown: all details it is in are open.
    fn is_shown(&self, leaf: usize) -> bool {
        let is_open = |id: &DetailsId| self.open.get(id.index()).copied().unwrap_or(true);
        self.document
            .paints
            .get(leaf)
            .is_some_and(|paint| paint.details.iter().all(is_open))
    }

    /// The leaves in sight, for the view at its place.
    fn in_sight(&self) -> Vec<usize> {
        let top = self.position() - self.margin();
        let bottom = top + i64::from(self.view.h());
        let leaves = self.tops.between(top, bottom);
        leaves.filter(|&leaf| self.is_shown(leaf)).collect()
    }

    fn sight_is_laid(&self) -> bool {
        self.in_sight()
            .iter()
            .all(|leaf| self.near.contains_key(leaf))
    }

    /// Works out where the leaves start, from their heights and which of them are shown.
    fn stack(&mut self) {
        let heights = self.heights.iter().enumerate();
        self.tops = Tops::new(heights.map(
            |(leaf, &height)| {
                if self.is_shown(leaf) { height } else { 0 }
            },
        ));
    }

    // Layout.

    /// Lays out one leaf, unless it is already. Returns whether its height is another than was thought.
    fn lay_leaf(&mut self, leaf: usize, look: Look, text: &mut Measure<'_>) -> bool {
        let Some(paint) = self.document.paints.get(leaf) else {
            return false;
        };
        if self.near.contains_key(&leaf) {
            return false;
        }
        let tokens = paint.code.map(|code| {
            let table = self.highlighting.table();
            table.attrs(code, paint.text.len())
        });
        let mut tokens = tokens.unwrap_or_default();
        tokens.extend(self.marks_in(leaf));
        let table = self.marked_table(leaf);
        let gallery = &self.gallery;
        let now = Now {
            open: paint
                .summary_of
                .is_none_or(|id| self.open.get(id.index()).copied().unwrap_or(true)),
            tokens,
            failed: &|image| matches!(gallery.state(image), Some(ImageState::Failed(_))),
        };
        let mut typeset = |rich: &_, room| text.lay_out(rich, room);
        let laid = self.document.lay(
            table.as_ref().unwrap_or(paint),
            look,
            &now,
            &mut self.columns,
            &mut typeset,
        );
        self.counts.laid_in_view += 1;
        self.counts.bytes_in_view += paint.text.len();
        let height = laid.height;
        self.near.insert(leaf, laid);
        let known = self.heights.get_mut(leaf);
        known.is_some_and(|known| std::mem::replace(known, height) != height)
    }

    /// Lays out what is in sight and is not yet. Heights that turn out different move the rest, so it
    /// looks again until nothing is missing.
    fn lay_sight(&mut self, look: Look, text: &mut Measure<'_>) {
        while !self.sight_is_laid() {
            let mut moved = false;
            for leaf in self.in_sight() {
                moved |= self.lay_leaf(leaf, look, text);
            }
            if moved {
                self.stack();
            }
        }
        if self.near.len() > KEPT {
            let sight = self.in_sight();
            let first = sight.first().copied().unwrap_or(0).saturating_sub(NEAR);
            let last = sight.last().copied().unwrap_or(0).saturating_add(NEAR);
            self.near.retain(|leaf, _| (first..=last).contains(leaf));
        }
    }

    /// Lays out all of a document of a few pages at once: no thread is worth it.
    fn lay_all(&mut self, look: Look, text: &mut Measure<'_>) {
        for leaf in 0..self.document.paints.len() {
            self.lay_leaf(leaf, look, text);
        }
        self.stack();
        self.exact = true;
    }

    /// Starts over for a new width, new fonts or another size of text.
    fn start(&mut self, look: Look) {
        self.epoch += 1;
        self.look = Some(look);
        self.exact = false;
        self.columns.clear();
        self.near.clear();
        self.dirty.clear();
        let paints = self.document.paints.iter();
        let estimates = paints.map(|paint| look.metrics.estimate(paint, look.width));
        self.heights = estimates.collect();
        self.stack();
    }

    /// Lays out what is seen from a spot, and has the rest laid out.
    fn lay_anew(&mut self, look: Look, spot: Option<Spot>, text: &mut Measure<'_>) {
        self.start(look);
        if let Some(spot) = spot {
            // Its leaf first: how far into it depends on its height.
            if let Some((leaf, _)) = spot
                && self.lay_leaf(leaf, look, text)
            {
                self.stack();
            }
            self.go_to_spot(spot);
        }
        self.reveal_match(look, text);
        self.lay_sight(look, text);
        if self.length() > SURELY_LONGER * i64::from(self.view.h()) {
            self.lay_rest(look, text.typefaces());
        } else {
            self.lay_all(look, text);
        }
    }

    /// Lays out what is missing: come into sight, or changed by an image.
    fn catch_up(&mut self, look: Look, text: &mut Measure<'_>) {
        let dirty = std::mem::take(&mut self.dirty);
        if dirty.len() > FEW {
            self.exact = false;
            self.lay_rest(look, text.typefaces());
        } else {
            let mut moved = false;
            for leaf in dirty {
                moved |= self.lay_leaf(leaf, look, text);
            }
            if moved {
                self.stack();
            }
        }
        self.reveal_match(look, text);
        self.lay_sight(look, text);
    }

    /// Has threads lay out every leaf, and the result sent to `update`.
    fn lay_rest(&mut self, look: Look, typefaces: Typefaces) {
        self.epoch += 1;
        let (document, proxy) = (Arc::clone(&self.document), self.proxy.clone());
        let (epoch, images) = (self.epoch, document.images.version());
        drop(thread::spawn(move || {
            let started = Instant::now();
            let heights = Arc::new(document.heights(look, &typefaces));
            let took = started.elapsed();
            let sent = proxy.send(Message::AllLaid(AllLaid {
                epoch,
                images,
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
        self.heights.clone_from(&laid.heights);
        self.exact = true;
        // Images that arrived while the threads were at it: some were laid out as boxes.
        let ids = self.document.paints.iter().flat_map(|paint| &paint.images);
        let late = ids.filter(|&&id| self.document.images.arrived(&[id]) > laid.images);
        let late: Vec<ImageId> = late.copied().collect();
        self.lay_again(&late);
        self.stack();
        // What is in sight was exact already, unless the view is at the end and moved.
        Response::none().layout()
    }

    /// Lays out again what shows these images: their leaves, and for one that a table's columns are
    /// measured from, all of the table.
    fn lay_again(&mut self, images: &[ImageId]) {
        for &image in images {
            for &leaf in self.gallery.paints_of(image) {
                self.dirty.insert(leaf);
                let paint = self.document.paints.get(leaf);
                let table = paint.and_then(|paint| paint.table.as_ref());
                if let Some(sample) = table.map(|table| &table.columns)
                    && sample.images.contains(&image)
                {
                    self.columns.remove(&sample.table);
                    self.dirty
                        .extend(self.tables.get(&sample.table).into_iter().flatten());
                }
            }
        }
        self.near.retain(|leaf, _| !self.dirty.contains(leaf));
    }

    // After a frame.

    /// A frame was sent: asks for the colours and, once the view is still, the images of what it shows.
    pub(crate) fn after_frame(&mut self) -> Response<Message> {
        let position = self.position();
        let is_first = self.framed_at.is_none();
        let has_moved = self.framed_at.replace(position) != Some(position);
        if self.opened.color_all {
            self.highlighting.want_all();
        }
        for leaf in self.in_sight() {
            if let Some(paint) = self.document.paints.get(leaf) {
                self.highlighting.want(paint);
            }
        }
        self.highlighting.dispatch();
        if is_first || !has_moved {
            let response = self.load_images();
            return match self.opened.anchor.take() {
                Some(name) => self.with_notice(response, no_anchor(&name)),
                None => response,
            };
        }
        self.collect_soon(Response::none().timer(STILL, STILL_FOR))
    }

    /// Asks for the images in sight, and forgets those far away if there are too many.
    fn load_images(&mut self) -> Response<Message> {
        let sight = self.in_sight();
        for leaf in &sight {
            if let Some(paint) = self.document.paints.get(*leaf) {
                self.gallery.want(paint);
            }
        }
        self.gallery.dispatch(Instant::now());
        let kept: BTreeSet<ImageId> = sight
            .iter()
            .filter_map(|leaf| self.document.paints.get(*leaf))
            .flat_map(|paint| paint.images.iter().copied())
            .collect();
        self.gallery
            .trim(PICTURE_BUDGET, &|image| kept.contains(&image));
        self.made.retain(|image, _| kept.contains(image));
        self.make_pictures(&sight);
        self.collect_soon(Response::none())
    }

    /// Has the pictures in sight made in the size they are drawn at, where that is not their own.
    fn make_pictures(&mut self, sight: &[usize]) {
        let placed = sight
            .iter()
            .filter_map(|leaf| self.near.get(leaf))
            .flat_map(|laid| &laid.images);
        for &Placed { id, room, .. } in placed {
            let size = room.size();
            let Some(ImageState::Ready(picture)) = self.gallery.state(id) else {
                continue;
            };
            let has_made = self.made.get(&id).is_some_and(|(made, _)| *made == size);
            if picture.at(size).is_none() && !has_made {
                self.made.insert(id, (size, None));
                self.maker.ask(&self.proxy, id, picture.clone(), size);
            }
        }
    }

    /// A picture was made in the size it is drawn at.
    pub(crate) fn take_picture(&mut self, made: Made) -> Response<Message> {
        match (self.made.get_mut(&made.id), made.image) {
            (Some((size, image)), Some(new)) if *size == made.size => {
                *image = Some(new);
                Response::none().redraw()
            }
            (Some((size, _)), None) if *size == made.size => {
                self.made.remove(&made.id);
                Response::none()
            }
            _ => Response::none(),
        }
    }

    fn collect_soon(&mut self, response: Response<Message>) -> Response<Message> {
        if self.collecting || !(self.gallery.busy() || self.highlighting.busy()) {
            return response;
        }
        self.collecting = true;
        response.timer(COLLECT, COLLECT_EVERY)
    }

    /// Takes the images and colours that threads have found.
    fn collect(&mut self) -> Response<Message> {
        self.collecting = false;
        let mut response = Response::none();
        let arrived = self.gallery.collect(Instant::now());
        if !arrived.is_empty() {
            self.lay_again(&arrived);
            response = response.layout();
        }
        let mut colored = false;
        for leaf in self.highlighting.collect() {
            colored |= self.near.remove(&leaf).is_some();
        }
        if colored {
            response = response.layout();
        }
        self.collect_soon(response)
    }

    // Moving.

    /// Scrolls to a position. What is in sight then is laid out before the next frame.
    fn scroll_to(&mut self, position: i64) -> Response<Message> {
        let before = self.position();
        self.go_to(position);
        self.moved_from(before)
    }

    fn moved_from(&self, before: i64) -> Response<Message> {
        if self.position() == before {
            Response::none()
        } else if self.sight_is_laid() {
            Response::none().redraw()
        } else {
            Response::none().layout()
        }
    }

    /// Goes back to where the view was before a jump, or forward again.
    pub(crate) fn travel(&mut self, back: bool) -> Response<Message> {
        let here = self.here();
        let to = if back {
            self.history.back(here)
        } else {
            self.history.forward(here)
        };
        let Some(to) = to else {
            return Response::none();
        };
        let before = self.position();
        self.go_to_spot(to);
        self.moved_from(before)
    }

    fn zoom(&mut self, zoom: navigation::Zoom) -> Response<Message> {
        let Some(zoom) = navigation::zoomed(self.opened.zoom, zoom) else {
            return Response::none();
        };
        self.opened.zoom = zoom;
        Response::none().layout()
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

    /// Does what a key does here. The window's other keys are left unused.
    pub(crate) fn key(&mut self, key: Key, held: Modifiers) -> Response<Message> {
        if held.ctrl && !held.shift && !held.alt && !held.logo {
            if matches!(key, Key::Char('c' | 'C')) {
                return match self.selected_text() {
                    Some(text) => Response::none().message(Message::Copy(text)),
                    None => Response::none(),
                };
            }
            if matches!(key, Key::Char('a' | 'A')) {
                return self.select_all();
            }
        }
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
            Action::Back => self.travel(true),
            Action::Forward => self.travel(false),
            Action::Zoom(zoom) => self.zoom(zoom),
            Action::Reload => Response::none().message(Message::Reload),
            // The window's.
            Action::Edit | Action::Find | Action::FindNext | Action::FindPrevious => {
                Response::unused()
            }
        }
    }

    // Links and details.

    fn hit(&self, at: Point) -> Option<Hit> {
        if let Some(block) = self.button_at(at) {
            return Some(Hit::Copy(block));
        }
        let (leaf, local) = self.leaf_under(at)?;
        let paint = self.document.paints.get(leaf)?;
        let link = self
            .near
            .get(&leaf)
            .and_then(|laid| laid.link_at(paint, local));
        link.map(|target| Hit::Link(target.clone()))
            .or_else(|| paint.summary_of.map(Hit::Summary))
    }

    /// Does what a click at a point does.
    pub(crate) fn click(&mut self, at: Point) -> Response<Message> {
        match self.hit(at) {
            None => Response::none(),
            Some(Hit::Copy(block)) => self.copy_code(block),
            Some(Hit::Summary(details)) => self.toggle(details),
            Some(Hit::Link(target)) => self.follow(target),
        }
    }

    fn follow(&mut self, target: Target) -> Response<Message> {
        match target {
            Target::Leaf(leaf) => match first_paint_of(&self.document.paints, leaf.index()) {
                Some(paint) => self.reveal(paint),
                None => Response::none(),
            },
            Target::Missing(name) => self.show_notice(no_anchor(&name)),
            Target::Uri(uri) => Response::none().message(Message::Outside(Outside::Uri(uri))),
            Target::Relative { path, fragment } => {
                let is_repository = |folder: &Path| folder.join(".git").exists();
                let Some(document) = self.opened.path.as_ref() else {
                    return Response::none();
                };
                match links::resolve(document, &path, fragment.as_deref(), &is_repository) {
                    Opening::Viewer { path, fragment } if is_same_file(&path, document) => {
                        fragment.map_or_else(Response::none, |name| self.go_to_anchor(&name))
                    }
                    Opening::Viewer { path, fragment } => {
                        let zoom = self.opened.zoom;
                        Response::none().message(Message::OpenFile {
                            path,
                            fragment,
                            zoom,
                        })
                    }
                    Opening::System(path) => match outside::check(&path) {
                        Ok(()) => Response::none().message(Message::Outside(Outside::File(path))),
                        Err(why) => self.show_notice(why.to_string()),
                    },
                }
            }
        }
    }

    /// The paint that a heading's or anchor's name leads to.
    fn anchor(&self, name: &str) -> Option<usize> {
        let leaf = self.anchors.get(anchor_name(name))?;
        first_paint_of(&self.document.paints, leaf.index())
    }

    fn go_to_anchor(&mut self, name: &str) -> Response<Message> {
        match self.anchor(name) {
            Some(paint) => self.reveal(paint),
            None => self.show_notice(no_anchor(name)),
        }
    }

    /// Shows a paint at the top of the view, and remembers where that was.
    fn reveal(&mut self, paint: usize) -> Response<Message> {
        let here = self.here();
        self.history.jumped(here);
        let opened = self.open_around(paint);
        let before = self.position();
        self.place = (paint, 0);
        if opened {
            Response::none().layout()
        } else {
            self.moved_from(before)
        }
    }

    /// Opens the details around a paint. Returns whether any was closed.
    fn open_around(&mut self, paint: usize) -> bool {
        let around = self.document.paints.get(paint);
        let around = around.map(|paint| paint.details.clone());
        let mut opened = false;
        for details in around.unwrap_or_default() {
            if self.open.get(details.index()) == Some(&false) {
                self.turn(details);
                opened = true;
            }
        }
        opened
    }

    /// Opens details or closes them, and works out where that leaves everything.
    fn turn(&mut self, details: DetailsId) {
        let Some(open) = self.open.get_mut(details.index()) else {
            return;
        };
        *open = !*open;
        // Its triangle turns.
        let paints = &self.document.paints;
        self.near.retain(|&leaf, _| {
            let paint = paints.get(leaf);
            paint.is_some_and(|paint| paint.summary_of != Some(details))
        });
        if self.look.is_some() {
            self.stack();
        }
    }

    fn toggle(&mut self, details: DetailsId) -> Response<Message> {
        self.turn(details);
        // The leaf at the top went away with the rest: from the last one before it that is shown.
        let shown = (0..=self.place.0).rev().find(|&leaf| self.is_shown(leaf));
        if let Some(leaf) = shown.filter(|&leaf| leaf != self.place.0) {
            self.place = (leaf, 0);
        }
        Response::none().layout()
    }

    // Notices.

    /// Shows a message at the bottom of the view for a while, and on stderr.
    pub(crate) fn show_notice(&mut self, notice: String) -> Response<Message> {
        self.with_notice(Response::none(), notice)
    }

    fn with_notice(&mut self, response: Response<Message>, notice: String) -> Response<Message> {
        crate::output::report_error(&notice);
        self.notice = Some(notice);
        self.counts.notices += 1;
        response.redraw().timer(NOTICE, NOTICE_FOR)
    }

    fn paint_notice(&self, look: Look, painter: &mut Painter<'_>) {
        let Some(notice) = &self.notice else {
            return;
        };
        let (view, pad) = (self.view, px(look.metrics.px(0.6)));
        let text = RichText::new(notice.as_str(), look.caption(), look.colors.page);
        let room = (view.w() - 8 * pad).max(1);
        let layout = painter.measure().lay_out(&text, Some(room));
        let (w, h) = (layout.size().w(), layout.size().h());
        let at = Point::new((view.w() - w) / 2, view.h() - h - 3 * pad);
        let around = Rect::new(at.x - 2 * pad, at.y - pad, w + 4 * pad, h + 2 * pad);
        painter.fill(around, look.colors.ink);
        painter.layout(at, &layout);
    }

    // Painting.

    fn paint_image(&self, placed: &Placed, at: Point, colors: Colors, painter: &mut Painter<'_>) {
        let room = placed.room.moved(at.x, at.y);
        let corner = Point::new(room.x(), room.y());
        if let Some(ImageState::Ready(picture)) = self.gallery.state(placed.id) {
            let made = || {
                let (size, image) = self.made.get(&placed.id)?;
                image.as_ref().filter(|_| *size == room.size())
            };
            if let Some(image) = picture.at(room.size()).or_else(made) {
                painter.image(corner, image);
                return;
            }
        }
        painter.fill(room, colors.faint(5));
        hover::frame(room, colors.faint(25), painter);
        if let Some((point, caption)) = &placed.caption {
            let point = Point::new(point.x + at.x, point.y + at.y);
            painter.clipped(room, |painter| painter.layout(point, caption));
        }
    }
}

fn no_anchor(name: &str) -> String {
    format!("no heading or anchor named {name:?} in this document")
}

/// Whether two paths name the same file.
fn is_same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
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
        self.fonts
            .get_or_init(|| Arc::new(text.typefaces().for_drawings()));
        let metrics = Metrics {
            em_px: em_px(text.typefaces().size()) * self.opened.zoom,
        };
        let look = Look {
            metrics,
            colors: self.opened.colors,
            width: (i64::from(cx.size.w()) - 2 * metrics.px(MARGIN_EM)).max(1),
        };
        if self.opened.path.is_none() {
            self.lay_welcome(look, text);
        }
        if self.look.is_none() {
            self.view = cx.size;
            self.start(look);
        }
        // Called first with all the room, and again with less if there is a scrollbar. If one is
        // certain, the first layout would be thrown away.
        let long = self.length() > SURELY_LONGER * i64::from(cx.size.h());
        self.awaits_bar = long && !self.awaits_bar;
        if self.awaits_bar {
            self.view = cx.size;
            return Response::none();
        }
        let content = (look.width, text.generation(), self.opened.zoom.to_bits());
        if self.laid_for == Some(content) {
            self.view = cx.size;
            self.look = Some(look);
            self.catch_up(look, text);
        } else {
            // Where the view is, before the sizes change; at the start it is where it was put.
            let spot = match (self.spot.take(), self.laid_for) {
                (Some(spot), _) => Some(spot),
                (None, Some(_)) => Some(self.here()),
                (None, None) => None,
            };
            self.view = cx.size;
            self.laid_for = Some(content);
            self.lay_anew(look, spot, text);
        }
        Response::none().redraw()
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

    fn pointer(&self, at: Point) -> Pointer {
        self.look_at(at)
    }

    fn drag_over(
        &mut self,
        _cx: &Context<'_>,
        over: Option<&DragOver>,
    ) -> (Verdict, Response<Message>) {
        let has_files = over.is_some_and(|over| over.formats.iter().any(|format| format == FILES));
        let verdict = if has_files {
            Verdict::Yes(DropAction::Copy)
        } else {
            Verdict::No
        };
        (verdict, Response::none())
    }

    fn dropped(&mut self, _cx: &Context<'_>, _over: &DragOver) -> Taking<Message> {
        Taking::read(&[FILES], |got| {
            let files = match got {
                Got::Data { bytes, .. } => outside::dropped_files(&bytes),
                Got::Formats(_) | Got::Nothing => Vec::new(),
            };
            Message::Open(files)
        })
    }

    fn event(&mut self, cx: &Context<'_>, event: ViewEvent) -> Response<Message> {
        match event {
            ViewEvent::Wheel { amount, held } if held.ctrl => {
                let notches = f64::from(amount) / 120.0;
                match self.wheel_zoom.scrolled(notches, false) {
                    Some(zoom) => self.zoom(zoom),
                    None => Response::none(),
                }
            }
            ViewEvent::Wheel { amount, .. } => {
                let by = f64::from(amount) / 120.0 * wheel_step(self.view.h());
                self.scroll_to(self.position() + units::round_px(by))
            }
            ViewEvent::ScrollTo(position) => self.scroll_to(position),
            ViewEvent::Key(key, held) => self.key(key, held),
            ViewEvent::Pressed {
                at,
                button: MouseButton::Left,
                held,
                count,
            } => {
                self.pressed = self.hit(at).filter(|_| count == 1 && !held.shift);
                self.press_text(at, held, count)
            }
            ViewEvent::Pressed {
                at,
                button: MouseButton::Right,
                ..
            } if self.opened.path.is_some() => {
                Response::none().message(Message::Menu(self.choices(at)))
            }
            ViewEvent::Moved { at, .. } => self.drag_text(cx, at),
            // Only where it went down: a press moved away was thought better of.
            ViewEvent::Released {
                at,
                button: MouseButton::Left,
            } => {
                let pressed = self.pressed.take();
                if pressed.is_some() && pressed == self.hit(at) {
                    self.cancel_drag();
                    self.click(at).stop_timer(SCROLL)
                } else {
                    self.release_text()
                }
            }
            ViewEvent::Cancelled => {
                self.pressed = None;
                self.cancel_drag();
                Response::none()
            }
            ViewEvent::Timer(BENCH) => self.bench_step(),
            ViewEvent::Timer(COLLECT) => self.collect(),
            ViewEvent::Timer(STILL) => self.load_images(),
            ViewEvent::Timer(HOVER) => self.look_again(cx),
            ViewEvent::Timer(SCROLL) => self.drag_on(cx),
            ViewEvent::Timer(COPIED) => {
                self.copied = None;
                Response::none().redraw()
            }
            ViewEvent::Timer(NOTICE) => {
                self.notice = None;
                Response::none().redraw()
            }
            ViewEvent::Pressed { .. }
            | ViewEvent::Released { .. }
            | ViewEvent::Focus(_)
            | ViewEvent::Timer(_)
            | _ => Response::none(),
        }
    }

    fn paint(&self, _cx: &Context<'_>, painter: &mut Painter<'_>) {
        let Some(look) = self.look else {
            return;
        };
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
            for text in &laid.texts {
                let place = Point::new(text.at.x + at.x, text.at.y + at.y);
                painter.layout(place, &text.layout);
            }
            for placed in &laid.images {
                self.paint_image(placed, at, look.colors, painter);
            }
            self.paint_selection(leaf, laid, at, painter);
        }
        self.paint_button(look, painter);
        self.paint_welcome(painter);
        self.paint_note(look, painter);
        self.paint_notice(look, painter);
    }
}

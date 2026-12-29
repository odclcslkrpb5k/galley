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

mod alone;
mod find;
mod hover;
mod select;
mod welcome;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use galley_core::model::anchor_name;
use galley_core::units::{CodeBlockId, DetailsId, ImageId, LeafId, TableId};
use galley_view::copying::code_block_ranges;
use galley_view::geometry::Metrics;
use galley_view::highlighting::{HighlightCounts, Highlighting, Step};
use galley_view::image::ImageTable;
use galley_view::images::{Gallery, ImageCounts, ImageState, PICTURE_BUDGET};
use galley_view::keeping::{self, Lines};
use galley_view::links::{self, Opening};
use galley_view::loading::Loaded;
use galley_view::navigation::{self, Action, History, WheelZoom};
use galley_view::paint::{LeafPaint, Target, first_paint_of};
use galley_view::threads;
use galley_view::units;
use paranoid_ui::{
    Action as DropAction, Context, DragOver, DrawingFonts, Family, Got, Image, Key, Measure,
    Modifiers, MouseButton, Painter, Point, Pointer, Rect, Response, RichText, Scroll, Size,
    Taking, TextFace, TextSize, Typefaces, Typesetter, Verdict, View, ViewEvent,
};

use crate::colors::Colors;
use crate::drops::dropped_files;
use crate::news::{News, Tell};
use crate::pictures::{Made, Maker, Picture, decode};
use crate::tops::Tops;
use crate::typeset::{ColumnWidths, Laid, LayOut, Now, Placed, Setup, px};

pub use hover::COPY_SELECTED;

/// Space around the document, in em, as in the GTK version.
const MARGIN_EM: f64 = 2.0;
/// Threads that lay out the whole document.
const THREADS: usize = 4;
/// A document estimated to be this many times as high as the view has a scrollbar for certain.
const SURELY_LONGER: i64 = 3;
/// More layouts than this, and those further than `NEAR` leaves from the view go.
const KEPT: usize = 96;
const NEAR: usize = 24;
/// A document with no more text than this is laid out at once: no thread is worth it.
const AT_ONCE: usize = 32 * 1024;
/// Bytes of pictures made in the size they are drawn at, kept when they are out of sight.
const MADE_BUDGET: usize = 32 * 1024 * 1024;
/// Leaves laid out again at once when their images arrive. More are left to the threads.
const FEW: usize = 64;

/// The timers: the benchmark's next step, a look at what threads have found, the view having been
/// still for a while, the end of a notice, the end of a copy button's tick, and scrolling while text
/// is selected beyond the view.
const BENCH: u32 = 0;
const COLLECT: u32 = 1;
const STILL: u32 = 2;
const NOTICE: u32 = 3;
const COPIED: u32 = 4;
const SCROLL: u32 = 5;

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
pub const REFRESH: Duration = Duration::from_micros(16_667);

/// The document, shared with the threads that lay it out.
struct Document {
    paints: Vec<LeafPaint>,
    images: Arc<ImageTable>,
}

/// What the height does not depend on: closed details are measured open, and colours have no size.
const FOR_HEIGHT: Now<'_> = Now {
    open: true,
    tokens: Vec::new(),
    failed: &|_| false,
};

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
    ///
    /// Stops once it is not wanted any more: the answer is then of no use.
    fn heights(
        &self,
        look: Look,
        typefaces: &Typefaces,
        is_wanted: &(dyn Fn() -> bool + Sync),
    ) -> Vec<i64> {
        let share = self.paints.len().div_ceil(THREADS).max(1);
        let lay = |paints: &[LeafPaint]| -> Vec<i64> {
            let mut typesetter = Typesetter::new(typefaces.clone());
            let mut columns = ColumnWidths::new();
            let mut typeset = |text: &_, room| typesetter.lay_out(text, room);
            paints
                .iter()
                .take_while(|_| is_wanted())
                .map(|paint| {
                    self.lay(paint, look, &FOR_HEIGHT, &mut columns, &mut typeset)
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

/// Every leaf's height, by the page itself: how far it has come.
struct Rest {
    look: Look,
    /// The version of the image sizes that it began with.
    images: u64,
    typesetter: Typesetter,
    columns: ColumnWidths,
    /// Of the leaves so far.
    heights: Vec<i64>,
}

/// What `Page::work` has just done. The kinds cost very different amounts of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Laid out a leaf with so many bytes of text.
    Leaf(usize),
    /// Did a step of colouring code.
    Code(Step),
    /// Decoded an image's file of so many bytes, or found out that there is none.
    Image(usize),
    /// Made a picture of so many pixels.
    Picture(usize),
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
pub struct AllLaid {
    /// Which question this answers.
    epoch: u64,
    /// The version of the image sizes that the threads began with.
    images: u64,
    heights: Arc<Vec<i64>>,
    pub took: Duration,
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
pub struct Counts {
    pub leaves: usize,
    /// Leaves laid out by the view itself, and the bytes of their text.
    pub laid_in_view: usize,
    pub bytes_in_view: usize,
    /// Leaves that the threads and the view gave different heights.
    pub mismatches: usize,
    pub notices: usize,
    pub reloads: usize,
}

/// What a click would act on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hit {
    /// The copy button of a code block.
    Copy(CodeBlockId),
    Link(Target),
    Summary(DetailsId),
    /// An image that was left out, whose link is of no use before it is seen.
    Image(ImageId),
}

/// A place in the document that a change of size leaves where it is: a leaf, and how much of it is
/// above the view's top. `None` is the very top.
type Spot = Option<(usize, f64)>;

/// What is shown, how, and from where: what the program is told to do.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent choices, not one state"
)]
pub struct Opened {
    /// None: the welcome.
    pub path: Option<PathBuf>,
    pub anchor: Option<String>,
    pub offline: bool,
    pub colors: Colors,
    pub zoom: f64,
    /// Load no images, and colour no code: `--check-heights`.
    pub bare: bool,
    /// Colour all code at once: `--wait-highlights`.
    pub color_all: bool,
    /// Start no thread and ask for no time: what takes long is done in `Page::work`, and images
    /// are asked for with `News::WantImage`.
    pub alone: bool,
}

/// Everything that belongs to the document shown. It is made whole from what was loaded: a file read
/// again or another one takes nothing over but what `replace` names.
struct Shown {
    document: Arc<Document>,
    lines: Lines,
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
    /// The bytes of all text: how much work it is to lay out.
    bytes: usize,

    /// The text width, the fonts' generation and the zoom that all below was laid out for.
    laid_for: Option<Content>,
    /// The leaves in sight laid out, and others near them.
    near: BTreeMap<usize, Laid>,
    /// Every leaf's height when it is shown: estimated, until it was laid out.
    heights: Vec<i64>,
    /// Whether every height is exact.
    exact: bool,
    /// Finding them out, if the page does that itself.
    rest: Option<Rest>,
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
    /// Pictures made in the size they are drawn at.
    made: HashMap<ImageId, Making>,
    /// Images' files that `work` is to decode.
    files: VecDeque<(ImageId, Option<Vec<u8>>)>,
    /// Where the view was at the last frame.
    framed_at: Option<i64>,
    notice: Option<String>,
    selecting: select::Selecting,
    hover: hover::Hover,
    /// The code block whose button was just used.
    copied: Option<CodeBlockId>,
}

/// The text width, the fonts' generation and the zoom.
type Content = (i64, u64, u64);

/// A picture that is made, or was, in the size it is drawn at.
#[derive(Debug)]
struct Making {
    size: Size,
    /// The last one made: until `size` is, one of another size.
    image: Option<Arc<Image>>,
    /// It cannot be made: it is too large, or the thread is gone.
    failed: bool,
}

impl Making {
    fn is_under_way(&self) -> bool {
        !self.failed
            && self
                .image
                .as_ref()
                .is_none_or(|image| image.size() != self.size)
    }
}

impl Shown {
    fn for_keeping(&self) -> keeping::Shown<'_> {
        keeping::Shown {
            lines: &self.lines,
            paints: &self.document.paints,
        }
    }

    fn new(mut loaded: Loaded, opened: &Opened, fonts: &Arc<OnceLock<Arc<DrawingFonts>>>) -> Self {
        let anchors = std::mem::take(&mut loaded.anchors);
        let open = std::mem::take(&mut loaded.details);
        let code_texts = std::mem::take(&mut loaded.code_texts);
        let lines = std::mem::take(&mut loaded.lines);
        let (document, gallery, highlighting) = parts(loaded, opened, fonts);
        Self {
            tables: pieces(&document.paints),
            code_blocks: code_block_ranges(&document.paints),
            bytes: document.paints.iter().map(bytes_of).sum(),
            document: Arc::new(document),
            lines,
            anchors,
            gallery,
            highlighting,
            open,
            code_texts,
            laid_for: None,
            near: BTreeMap::new(),
            heights: Vec::new(),
            exact: false,
            rest: None,
            dirty: BTreeSet::new(),
            tops: Tops::new(std::iter::empty()),
            columns: ColumnWidths::new(),
            place: (0, i64::MIN),
            spot: None,
            history: History::default(),
            pressed: None,
            made: HashMap::new(),
            files: VecDeque::new(),
            framed_at: None,
            notice: None,
            selecting: select::Selecting::default(),
            hover: hover::Hover::default(),
            copied: None,
        }
    }
}

/// The bytes of a paint's text, with its cells'.
fn bytes_of(paint: &LeafPaint) -> usize {
    let cells = paint.table.iter().flat_map(|table| &table.rows);
    let cells = cells.flat_map(|row| &row.cells).map(|cell| cell.text.len());
    paint.text.len() + cells.sum::<usize>()
}

pub struct Page {
    opened: Opened,
    tell: Tell,
    shown: Shown,

    look: Option<Look>,
    view: Size,
    /// The number of the newest layout by threads: those before it stop.
    epoch: Arc<AtomicU64>,
    wheel_zoom: WheelZoom,

    /// The fonts for the text of drawings, known once there are fonts at all.
    fonts: Arc<OnceLock<Arc<DrawingFonts>>>,
    maker: Maker,
    collecting: bool,
    /// The last event led to another place by a link.
    jumped: bool,
    /// What selected text is painted over with.
    tint: Option<Image>,
    finding: find::Finding,
    welcome: Option<welcome::Welcome>,
    counts: Counts,
    bench: Option<Bench>,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("place", &self.shown.place)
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
    let mut highlighting = Highlighting::new(loaded.code, &loaded.paints, !opened.bare);
    if opened.alone {
        highlighting = highlighting.without_thread();
    }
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
    pub fn new(loaded: Loaded, opened: Opened, tell: Tell) -> Self {
        let fonts = Arc::new(OnceLock::new());
        let shown = Shown::new(loaded, &opened, &fonts);
        let mut page = Self {
            tint: select::tint(opened.colors),
            opened,
            tell,
            look: None,
            view: Size::new(0, 0),
            epoch: Arc::default(),
            wheel_zoom: WheelZoom::default(),
            fonts,
            maker: Maker::default(),
            collecting: false,
            jumped: false,
            finding: find::Finding::default(),
            welcome: None,
            counts: Counts {
                leaves: shown.document.paints.len(),
                ..Counts::default()
            },
            bench: None,
            shown,
        };
        // One that is not there is told of after the first frame.
        let asked = page.opened.anchor.as_ref();
        if let Some(paint) = asked.and_then(|name| page.anchor(name)) {
            page.opened.anchor = None;
            page.open_around(paint);
            page.shown.place = (paint, 0);
        }
        page
    }

    /// Shows what the file holds now: from the same place on, with the details around it open, and
    /// with the remote images and the colours that are still good.
    pub fn replace(&mut self, loaded: Loaded) -> Response<News> {
        // Read again twice before a layout: still the place that the first one kept.
        let here = self.shown.spot.unwrap_or_else(|| self.here());
        let mut shown = Shown::new(loaded, &self.opened, &self.fonts);
        shown.gallery.adopt(&self.shown.gallery);
        shown.highlighting.adopt(&self.shown.highlighting);
        let spot = here
            .and_then(|place| keeping::kept(self.shown.for_keeping(), shown.for_keeping(), place));
        self.shown = shown;
        if let Some((leaf, _)) = spot {
            self.shown.place = (leaf, 0);
            self.open_around(leaf);
        }
        self.shown.spot = Some(spot);
        self.counts.reloads += 1;
        self.counts.leaves = self.shown.document.paints.len();
        self.find_again();
        Response::none().layout()
    }

    /// Shows another file, from its top.
    pub fn show(&mut self, loaded: Loaded, path: PathBuf) -> Response<News> {
        self.opened.path = Some(path);
        self.welcome = None;
        self.shown = Shown::new(loaded, &self.opened, &self.fonts);
        self.shown.spot = Some(None);
        self.counts.reloads = 0;
        self.counts.leaves = self.shown.document.paints.len();
        self.find_again();
        Response::none().layout()
    }

    /// Takes other colours: the desktop turned dark, or light.
    pub fn recolor(&mut self, colors: Colors) -> Response<News> {
        self.opened.colors = colors;
        self.tint = select::tint(colors);
        self.welcome = None;
        self.shown.near.clear();
        Response::none().layout()
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn is_dark(&self) -> bool {
        self.opened.colors.dark
    }

    pub fn images(&self) -> ImageCounts {
        self.shown.gallery.counts()
    }

    pub fn highlights(&self) -> HighlightCounts {
        self.shown.highlighting.counts()
    }

    /// Whether images are loading, or code is being coloured.
    pub fn is_busy(&self) -> bool {
        self.shown.gallery.busy()
            || self.shown.highlighting.busy()
            || self.shown.made.values().any(Making::is_under_way)
    }

    /// Whether every leaf's height is exact.
    pub fn is_complete(&self) -> bool {
        self.shown.exact
    }

    /// The document's height without its margins, as the GTK version reports it.
    pub fn height(&self) -> i64 {
        self.shown.tops.end()
    }

    /// The leaf at the top of the view.
    pub fn top_leaf(&self) -> usize {
        self.shown.tops.leaf_at(self.position() - self.margin())
    }

    // Where things are.

    fn margin(&self) -> i64 {
        self.look.map_or(0, |look| look.metrics.px(MARGIN_EM))
    }

    /// The height of the document with its margins.
    fn length(&self) -> i64 {
        self.shown.tops.end() + 2 * self.margin()
    }

    fn end(&self) -> i64 {
        (self.length() - i64::from(self.view.h())).max(0)
    }

    /// How far down the document the view is.
    fn position(&self) -> i64 {
        let (leaf, into) = self.shown.place;
        let top = self.shown.tops.start(leaf).unwrap_or(0);
        top.saturating_add(self.margin())
            .saturating_add(into)
            .clamp(0, self.end())
    }

    fn go_to(&mut self, position: i64) {
        let y = position.clamp(0, self.end()) - self.margin();
        let leaf = self.shown.tops.leaf_at(y);
        self.shown.place = (leaf, y - self.shown.tops.start(leaf).unwrap_or(0));
    }

    /// The place as it is kept over a change of size.
    fn here(&self) -> Spot {
        if self.position() == 0 {
            return None;
        }
        let y = self.position() - self.margin();
        let leaf = self.shown.tops.leaf_at(y);
        let into = y - self.shown.tops.start(leaf)?;
        let height = self.shown.heights.get(leaf).copied().unwrap_or(1).max(1);
        Some((
            leaf,
            units::px_to_f64(into.max(0)) / units::px_to_f64(height),
        ))
    }

    /// Goes to a spot now, or, in a document that is not laid out yet, once it is. The document
    /// matters and not the page, which may have laid out another before (2026-12-28).
    fn put(&mut self, spot: Spot) {
        if self.shown.laid_for.is_some() {
            self.go_to_spot(spot);
        } else {
            self.shown.place = spot.map_or((0, i64::MIN), |(leaf, _)| (leaf, 0));
            self.shown.spot = Some(spot);
        }
    }

    fn go_to_spot(&mut self, spot: Spot) {
        self.shown.place = spot.map_or((0, i64::MIN), |(leaf, share)| {
            let height = self.shown.heights.get(leaf).copied().unwrap_or(0);
            (leaf, units::round_px(units::px_to_f64(height) * share))
        });
    }

    /// Whether a leaf is shown: all details it is in are open.
    fn is_shown(&self, leaf: usize) -> bool {
        let is_open = |id: &DetailsId| self.shown.open.get(id.index()).copied().unwrap_or(true);
        self.shown
            .document
            .paints
            .get(leaf)
            .is_some_and(|paint| paint.details.iter().all(is_open))
    }

    /// The leaves in sight, for the view at its place.
    fn in_sight(&self) -> Vec<usize> {
        let top = self.position() - self.margin();
        let bottom = top + i64::from(self.view.h());
        let leaves = self.shown.tops.between(top, bottom);
        leaves.filter(|&leaf| self.is_shown(leaf)).collect()
    }

    fn sight_is_laid(&self) -> bool {
        self.in_sight()
            .iter()
            .all(|leaf| self.shown.near.contains_key(leaf))
    }

    /// Works out where the leaves start, from their heights and which of them are shown.
    fn stack(&mut self) {
        let heights = self.shown.heights.iter().enumerate();
        self.shown.tops = Tops::new(heights.map(
            |(leaf, &height)| {
                if self.is_shown(leaf) { height } else { 0 }
            },
        ));
    }

    // Layout.

    /// Lays out one leaf, unless it is already. Returns whether its height is another than was thought.
    fn lay_leaf(&mut self, leaf: usize, look: Look, text: &mut Measure<'_>) -> bool {
        let Some(paint) = self.shown.document.paints.get(leaf) else {
            return false;
        };
        if self.shown.near.contains_key(&leaf) {
            return false;
        }
        let tokens = paint.code.map(|code| {
            let table = self.shown.highlighting.table();
            table.attrs(code, paint.text.len())
        });
        let mut tokens = tokens.unwrap_or_default();
        tokens.extend(self.marks_in(leaf));
        let table = self.marked_table(leaf);
        let gallery = &self.shown.gallery;
        let now = Now {
            open: paint
                .summary_of
                .is_none_or(|id| self.shown.open.get(id.index()).copied().unwrap_or(true)),
            tokens,
            failed: &|image| matches!(gallery.state(image), Some(ImageState::Failed(_))),
        };
        let mut typeset = |rich: &_, room| text.lay_out(rich, room);
        let laid = self.shown.document.lay(
            table.as_ref().unwrap_or(paint),
            look,
            &now,
            &mut self.shown.columns,
            &mut typeset,
        );
        self.counts.laid_in_view += 1;
        self.counts.bytes_in_view += paint.text.len();
        let height = laid.height;
        self.shown.near.insert(leaf, laid);
        let known = self.shown.heights.get_mut(leaf);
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
        if self.shown.near.len() > KEPT {
            let sight = self.in_sight();
            let first = sight.first().copied().unwrap_or(0).saturating_sub(NEAR);
            let last = sight.last().copied().unwrap_or(0).saturating_add(NEAR);
            self.shown
                .near
                .retain(|leaf, _| (first..=last).contains(leaf));
        }
    }

    /// Lays out all of a document of a few pages at once: no thread is worth it.
    fn lay_all(&mut self, look: Look, text: &mut Measure<'_>) {
        for leaf in 0..self.shown.document.paints.len() {
            self.lay_leaf(leaf, look, text);
        }
        self.stack();
        self.shown.exact = true;
    }

    /// Starts over for a new width, new fonts or another size of text.
    fn start(&mut self, look: Look) {
        self.next_epoch();
        self.look = Some(look);
        self.shown.exact = false;
        self.shown.rest = None;
        self.shown.columns.clear();
        self.shown.near.clear();
        self.shown.dirty.clear();
        let paints = self.shown.document.paints.iter();
        let estimates = paints.map(|paint| look.metrics.estimate(paint, look.width));
        self.shown.heights = estimates.collect();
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
        // Closed details are work too, though they have no height.
        let is_long = self.length() > SURELY_LONGER * i64::from(self.view.h());
        if is_long || self.shown.bytes > AT_ONCE {
            self.lay_rest(look, text.typefaces());
        } else {
            self.lay_all(look, text);
        }
    }

    /// Lays out what is missing: come into sight, or changed by an image.
    fn catch_up(&mut self, look: Look, text: &mut Measure<'_>) {
        let dirty = std::mem::take(&mut self.shown.dirty);
        if dirty.len() > FEW {
            self.shown.exact = false;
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

    /// Makes the layouts that threads are at out of date, and numbers the next.
    fn next_epoch(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Has threads lay out every leaf, and the result sent to `update`; or leaves it to `work`.
    fn lay_rest(&mut self, look: Look, typefaces: Typefaces) {
        if self.opened.alone {
            self.shown.rest = Some(Rest {
                look,
                images: self.shown.document.images.version(),
                typesetter: Typesetter::new(typefaces),
                columns: ColumnWidths::new(),
                heights: Vec::new(),
            });
            return;
        }
        let epoch = self.next_epoch();
        let (document, tell) = (Arc::clone(&self.shown.document), Arc::clone(&self.tell));
        let (newest, images) = (Arc::clone(&self.epoch), document.images.version());
        drop(threads::start(move || {
            let started = Instant::now();
            let is_wanted = || newest.load(Ordering::Relaxed) == epoch;
            let heights = Arc::new(document.heights(look, &typefaces, &is_wanted));
            if !is_wanted() {
                return;
            }
            let took = started.elapsed();
            // False if the program has ended: there is nobody to tell.
            tell(News::AllLaid(AllLaid {
                epoch,
                images,
                heights,
                took,
            }));
        }));
    }

    /// Whether `work` has something to do.
    #[must_use]
    pub fn has_work(&self) -> bool {
        self.shown.highlighting.has_work()
            || self.shown.rest.is_some()
            || !self.shown.files.is_empty()
            || (self.opened.alone && self.shown.made.values().any(Making::is_under_way))
    }

    /// For a page that is `alone`: does what threads do for another one, telling `go_on` of each step
    /// it has done, until that says no or nothing is left. The colours come first: they are of what
    /// is in sight, where the heights are known already.
    pub fn work(&mut self, go_on: &mut dyn FnMut(Work) -> bool) -> Response<News> {
        let mut goes_on = true;
        let found = self.shown.highlighting.work(&mut |step| {
            goes_on = go_on(Work::Code(step));
            goes_on
        });
        let mut colored = false;
        for leaf in found {
            colored |= self.shown.near.remove(&leaf).is_some();
        }
        let mut response = Response::none();
        if colored {
            response = response.layout();
        }
        while goes_on && let Some((image, file)) = self.shown.files.pop_front() {
            let arrived = self.shown.gallery.answer(image, file.as_deref());
            if !arrived.is_empty() {
                self.lay_again(&arrived);
                response = response.layout();
            }
            goes_on = go_on(Work::Image(file.map_or(0, |file| file.len())));
        }
        while goes_on && let Some(pixels) = self.make_picture() {
            response = response.redraw();
            goes_on = go_on(Work::Picture(pixels));
        }
        while goes_on && let Some(rest) = &mut self.shown.rest {
            let Some(paint) = self.shown.document.paints.get(rest.heights.len()) else {
                break;
            };
            let laid = self.shown.document.lay(
                paint,
                rest.look,
                &FOR_HEIGHT,
                &mut rest.columns,
                &mut |text, room| rest.typesetter.lay_out(text, room),
            );
            rest.heights.push(laid.height);
            goes_on = go_on(Work::Leaf(bytes_of(paint)));
        }
        let all = self.shown.document.paints.len();
        let Some(rest) = self.shown.rest.take_if(|rest| rest.heights.len() == all) else {
            return response;
        };
        let laid = AllLaid {
            epoch: self.epoch.load(Ordering::Relaxed),
            images: rest.images,
            heights: Arc::new(rest.heights),
            took: Duration::ZERO,
        };
        // It asks for a layout, as the colours do.
        self.take(&laid)
    }

    /// Takes what the threads made.
    pub fn take(&mut self, laid: &AllLaid) -> Response<News> {
        // An answer to a width that is no more, or from a thread that failed.
        if laid.epoch != self.epoch.load(Ordering::Relaxed)
            || laid.heights.len() != self.shown.document.paints.len()
        {
            return Response::none();
        }
        self.counts.mismatches = self
            .shown
            .near
            .iter()
            .filter(|(leaf, own)| laid.heights.get(**leaf) != Some(&own.height))
            .count();
        self.shown.heights.clone_from(&laid.heights);
        self.shown.exact = true;
        // Images that arrived while the threads were at it: some were laid out as boxes.
        let ids = self
            .shown
            .document
            .paints
            .iter()
            .flat_map(|paint| &paint.images);
        let late = ids.filter(|&&id| self.shown.document.images.arrived(&[id]) > laid.images);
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
            for &leaf in self.shown.gallery.paints_of(image) {
                self.shown.dirty.insert(leaf);
                let paint = self.shown.document.paints.get(leaf);
                let table = paint.and_then(|paint| paint.table.as_ref());
                if let Some(sample) = table.map(|table| &table.columns)
                    && sample.images.contains(&image)
                {
                    self.shown.columns.remove(&sample.table);
                    self.shown
                        .dirty
                        .extend(self.shown.tables.get(&sample.table).into_iter().flatten());
                }
            }
        }
        self.shown
            .near
            .retain(|leaf, _| !self.shown.dirty.contains(leaf));
    }

    // After a frame.

    /// A frame was sent: asks for the colours and, once the view is still, the images of what it shows.
    pub fn after_frame(&mut self) -> Response<News> {
        let position = self.position();
        let is_first = self.shown.framed_at.is_none();
        let has_moved = self.shown.framed_at.replace(position) != Some(position);
        if self.opened.color_all {
            self.shown.highlighting.want_all();
        }
        for leaf in self.in_sight() {
            if let Some(paint) = self.shown.document.paints.get(leaf) {
                self.shown.highlighting.want(paint);
            }
        }
        self.shown.highlighting.dispatch();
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
    fn load_images(&mut self) -> Response<News> {
        let sight = self.in_sight();
        for leaf in &sight {
            if let Some(paint) = self.shown.document.paints.get(*leaf) {
                self.shown.gallery.want(paint);
            }
        }
        let mut response = Response::none();
        if self.opened.alone {
            for (image, source) in self.shown.gallery.ask() {
                response = response.message(News::WantImage(image, source));
            }
        } else {
            self.shown.gallery.dispatch(Instant::now());
        }
        let kept: BTreeSet<ImageId> = sight
            .iter()
            .filter_map(|leaf| self.shown.document.paints.get(*leaf))
            .flat_map(|paint| paint.images.iter().copied())
            .collect();
        self.shown
            .gallery
            .trim(PICTURE_BUDGET, &|image| kept.contains(&image));
        // Those scrolled past stay while there is room: they would show a box again.
        let size_of = |making: &Making| {
            making
                .image
                .as_ref()
                .map_or(0, |image| image.pixels().len() * 4)
        };
        if self.shown.made.values().map(size_of).sum::<usize>() > MADE_BUDGET {
            self.shown.made.retain(|image, _| kept.contains(image));
        }
        self.make_pictures(&sight);
        self.collect_soon(response)
    }

    /// Has the pictures in sight made in the size they are drawn at, where that is not their own.
    fn make_pictures(&mut self, sight: &[usize]) {
        let placed = sight
            .iter()
            .filter_map(|leaf| self.shown.near.get(leaf))
            .flat_map(|laid| &laid.images);
        for &Placed { id, room, .. } in placed {
            let size = room.size();
            let Some(ImageState::Ready(picture)) = self.shown.gallery.state(id) else {
                continue;
            };
            let asked = self.shown.made.get(&id);
            if picture.at(size).is_some() || asked.is_some_and(|making| making.size == size) {
                continue;
            }
            // Until it is made, the one of another size is better than a box.
            let image = self.shown.made.remove(&id).and_then(|making| making.image);
            // Alone it is made in `work`.
            let failed =
                !self.opened.alone && !self.maker.ask(&self.tell, id, picture.clone(), size);
            let making = Making {
                size,
                image,
                failed,
            };
            self.shown.made.insert(id, making);
        }
    }

    /// The file of an image that `News::WantImage` asked for, or that there is none. `work` decodes it.
    /// After a file was read again or another shown, answers for the one before must not come here.
    pub fn take_image(&mut self, image: ImageId, file: Option<Vec<u8>>) {
        self.shown.files.push_back((image, file));
    }

    /// Leaves an image out that was asked for, and says so in its place. A click asks for it again.
    pub fn leave_out(&mut self, image: ImageId) -> Response<News> {
        let images = self.shown.gallery.leave_out(image);
        self.lay_again(&images);
        Response::none().layout()
    }

    /// The drawing that `work` makes next in the size it is shown at, once no files are left to decode.
    /// `None` also for an image of pixels, which never takes long.
    #[must_use]
    pub fn next_drawing(&self) -> Option<ImageId> {
        let mut made = self.shown.made.iter();
        let (&id, _) = made.find(|(_, making)| making.is_under_way())?;
        let state = self.shown.gallery.state(id);
        matches!(state, Some(ImageState::Ready(picture)) if picture.is_drawing()).then_some(id)
    }

    /// Whether `work` has code to colour.
    #[must_use]
    pub fn has_code(&self) -> bool {
        self.shown.highlighting.has_work()
    }

    /// The number of the code block that `work` colours next, and no other until this is asked again.
    pub fn next_code(&mut self) -> Option<usize> {
        self.shown.highlighting.next_block().map(CodeBlockId::index)
    }

    /// Leaves code blocks plain, by their numbers, in a document that was just shown.
    pub fn leave_code(&mut self, blocks: &BTreeSet<usize>) {
        for &block in blocks {
            self.shown.highlighting.leave_out(block);
        }
    }

    /// Makes one of the pictures that are still to be made in the size they are drawn at. Returns how
    /// many pixels it has.
    fn make_picture(&mut self) -> Option<usize> {
        let mut made = self.shown.made.iter_mut();
        let (&id, making) = made.find(|(_, making)| making.is_under_way())?;
        // One that was forgotten meanwhile is asked for again when it is in sight.
        let image = match self.shown.gallery.state(id) {
            Some(ImageState::Ready(picture)) => picture.in_size(making.size),
            _ => None,
        };
        making.failed = image.is_none();
        making.image = image;
        let pixels = making.image.as_ref().map(|image| image.pixels().len());
        Some(pixels.unwrap_or(0))
    }

    /// A picture was made in the size it is drawn at.
    pub fn take_picture(&mut self, made: Made) -> Response<News> {
        let Some(making) = self.shown.made.get_mut(&made.id) else {
            return Response::none();
        };
        if making.size != made.size {
            return Response::none();
        }
        making.failed = made.image.is_none();
        making.image = made.image;
        Response::none().redraw()
    }

    fn collect_soon(&mut self, response: Response<News>) -> Response<News> {
        if self.opened.alone
            || self.collecting
            || !(self.shown.gallery.busy() || self.shown.highlighting.busy())
        {
            return response;
        }
        self.collecting = true;
        response.timer(COLLECT, COLLECT_EVERY)
    }

    /// Takes the images and colours that threads have found.
    fn collect(&mut self) -> Response<News> {
        self.collecting = false;
        let mut response = Response::none();
        let arrived = self.shown.gallery.collect(Instant::now());
        if !arrived.is_empty() {
            self.lay_again(&arrived);
            response = response.layout();
        }
        let mut colored = false;
        for leaf in self.shown.highlighting.collect() {
            colored |= self.shown.near.remove(&leaf).is_some();
        }
        if colored {
            response = response.layout();
        }
        self.collect_soon(response)
    }

    // Moving.

    /// Scrolls to a position. What is in sight then is laid out before the next frame.
    fn scroll_to(&mut self, position: i64) -> Response<News> {
        let before = self.position();
        self.go_to(position);
        self.moved_from(before)
    }

    fn moved_from(&self, before: i64) -> Response<News> {
        if self.position() == before {
            Response::none()
        } else if self.sight_is_laid() {
            Response::none().redraw()
        } else {
            Response::none().layout()
        }
    }

    /// Goes back to where the view was before a jump, or forward again.
    pub fn travel(&mut self, back: bool) -> Response<News> {
        let here = self.here();
        let to = if back {
            self.shown.history.back(here)
        } else {
            self.shown.history.forward(here)
        };
        let Some(to) = to else {
            return Response::none();
        };
        let before = self.position();
        self.go_to_spot(to);
        self.moved_from(before)
    }

    fn zoom(&mut self, zoom: navigation::Zoom) -> Response<News> {
        let Some(zoom) = navigation::zoomed(self.opened.zoom, zoom) else {
            return Response::none();
        };
        self.opened.zoom = zoom;
        Response::none().layout()
    }

    pub fn start_bench(&mut self) -> Response<News> {
        let speed = BENCH_SPEED.max(units::px_to_f64(self.end()) / BENCH_FRAMES * 60.0);
        let last = Instant::now();
        let due = last + REFRESH;
        self.bench = Some(Bench { speed, last, due });
        Response::none().timer(BENCH, REFRESH)
    }

    /// One step of the benchmark: as far as the time since the last one says.
    fn bench_step(&mut self) -> Response<News> {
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
            return response.message(News::ReachedEnd);
        }
        response.timer(BENCH, due.saturating_duration_since(Instant::now()))
    }

    /// Does what a key does here. The window's other keys are left unused.
    pub fn key(&mut self, key: Key, held: Modifiers) -> Response<News> {
        if held.ctrl && !held.shift && !held.alt && !held.logo {
            if matches!(key, Key::Char('c' | 'C')) {
                return match self.selected_text() {
                    Some(text) => Response::none().message(News::Copy(text)),
                    None => Response::none(),
                };
            }
            if matches!(key, Key::Char('a' | 'A')) {
                return self.select_all();
            }
        }
        if self.opened.alone
            && let Some(menu) = self.menu_key(key, held)
        {
            return menu;
        }
        let Some(action) = action(key, held) else {
            return Response::unused();
        };
        match action {
            // The host's.
            Action::Close | Action::Back | Action::Forward | Action::Reload
                if self.opened.alone =>
            {
                Response::unused()
            }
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
            Action::Close => Response::none().message(News::Close),
            Action::Back => self.travel(true),
            Action::Forward => self.travel(false),
            Action::Zoom(zoom) => self.zoom(zoom),
            Action::Reload => Response::none().message(News::Reload),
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
        let image = self.image_at(at);
        if let Some(image) = image.filter(|&image| self.shown.gallery.is_left_out(image)) {
            return Some(Hit::Image(image));
        }
        let (leaf, local) = self.leaf_under(at)?;
        let paint = self.shown.document.paints.get(leaf)?;
        let link = self
            .shown
            .near
            .get(&leaf)
            .and_then(|laid| laid.link_at(paint, local));
        link.map(|target| Hit::Link(target.clone()))
            .or_else(|| paint.summary_of.map(Hit::Summary))
    }

    /// Does what a click at a point does.
    pub fn click(&mut self, at: Point) -> Response<News> {
        match self.hit(at) {
            None => Response::none(),
            Some(Hit::Copy(block)) => self.copy_code(block),
            Some(Hit::Summary(details)) => self.toggle(details),
            Some(Hit::Link(target)) => self.follow(target),
            Some(Hit::Image(image)) => {
                let images = self.shown.gallery.try_again(image);
                self.lay_again(&images);
                Response::none().message(News::TryAgain(images)).layout()
            }
        }
    }

    fn follow(&mut self, target: Target) -> Response<News> {
        match target {
            Target::Uri(_) | Target::Relative { .. } if self.opened.alone => {
                self.follow_alone(&target)
            }
            Target::Leaf(leaf) => match first_paint_of(&self.shown.document.paints, leaf.index()) {
                Some(paint) => self.reveal(paint),
                None => Response::none(),
            },
            Target::Missing(name) => self.show_notice(no_anchor(&name)),
            Target::Uri(uri) => Response::none().message(News::Uri(uri)),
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
                        Response::none().message(News::OpenFile {
                            path,
                            fragment,
                            zoom,
                        })
                    }
                    Opening::System(path) => Response::none().message(News::OtherFile(path)),
                }
            }
        }
    }

    /// The paint that a heading's or anchor's name leads to.
    fn anchor(&self, name: &str) -> Option<usize> {
        let leaf = self.shown.anchors.get(anchor_name(name))?;
        first_paint_of(&self.shown.document.paints, leaf.index())
    }

    /// Goes to a heading or anchor, by the name that addresses have for it.
    pub fn go_to_heading(&mut self, name: &str) -> Response<News> {
        if self.shown.laid_for.is_some() {
            return self.go_to_anchor(name);
        }
        // Where it is opened, and so no jump that one can go back from.
        let Some(paint) = self.anchor(name) else {
            return self.show_notice(no_anchor(name));
        };
        self.open_around(paint);
        self.put(Some((paint, 0.0)));
        Response::none().layout()
    }

    fn go_to_anchor(&mut self, name: &str) -> Response<News> {
        match self.anchor(name) {
            Some(paint) => self.reveal(paint),
            None => self.show_notice(no_anchor(name)),
        }
    }

    /// Shows a paint at the top of the view, and remembers where that was.
    fn reveal(&mut self, paint: usize) -> Response<News> {
        let here = self.here();
        self.shown.history.jumped(here);
        self.jumped = true;
        let opened = self.open_around(paint);
        let before = self.position();
        self.shown.place = (paint, 0);
        if opened {
            Response::none().layout()
        } else {
            self.moved_from(before)
        }
    }

    /// Opens the details around a paint. Returns whether any was closed.
    fn open_around(&mut self, paint: usize) -> bool {
        let around = self.shown.document.paints.get(paint);
        let around = around.map(|paint| paint.details.clone());
        let mut opened = false;
        for details in around.unwrap_or_default() {
            if self.shown.open.get(details.index()) == Some(&false) {
                self.turn(details);
                opened = true;
            }
        }
        opened
    }

    /// Opens details or closes them, and works out where that leaves everything.
    fn turn(&mut self, details: DetailsId) {
        let Some(open) = self.shown.open.get_mut(details.index()) else {
            return;
        };
        *open = !*open;
        // Its triangle turns.
        let paints = &self.shown.document.paints;
        self.shown.near.retain(|&leaf, _| {
            let paint = paints.get(leaf);
            paint.is_some_and(|paint| paint.summary_of != Some(details))
        });
        if self.look.is_some() {
            self.stack();
        }
    }

    fn toggle(&mut self, details: DetailsId) -> Response<News> {
        self.turn(details);
        // The leaf at the top went away with the rest: from the last one before it that is shown.
        let shown = (0..=self.shown.place.0)
            .rev()
            .find(|&leaf| self.is_shown(leaf));
        if let Some(leaf) = shown.filter(|&leaf| leaf != self.shown.place.0) {
            self.shown.place = (leaf, 0);
        }
        Response::none().layout()
    }

    // Notices.

    /// Shows a message at the bottom of the view for a while, and tells the program of it.
    pub fn show_notice(&mut self, notice: String) -> Response<News> {
        self.with_notice(Response::none(), notice)
    }

    fn with_notice(&mut self, response: Response<News>, notice: String) -> Response<News> {
        self.shown.notice = Some(notice.clone());
        self.counts.notices += 1;
        response
            .message(News::Noticed(notice))
            .redraw()
            .timer(NOTICE, NOTICE_FOR)
    }

    fn paint_notice(&self, look: Look, painter: &mut Painter<'_>) {
        let Some(notice) = &self.shown.notice else {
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
        if let Some(ImageState::Ready(picture)) = self.shown.gallery.state(placed.id) {
            let made = || self.shown.made.get(&placed.id)?.image.as_ref();
            if let Some(image) = picture.at(room.size()).or_else(made) {
                painter.clipped(room, |painter| painter.image(corner, image));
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

/// What a key does, by the rules both programs have.
#[must_use]
pub fn action(key: Key, held: Modifiers) -> Option<Action> {
    let held = navigation::Modifiers {
        control: held.ctrl,
        shift: held.shift,
        alt: held.alt,
        desktop: held.logo,
    };
    navigation::action(known(key)?, held)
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

/// The view's larger parts, in the page's own messages.
impl Page {
    fn lay_out(&mut self, cx: &Context<'_>, text: &mut Measure<'_>) -> Response<News> {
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
        // The toolkit gives all the room first, and at once again with less if the page is higher than
        // that. Of a long page the first would be thrown away. Only the very first time is it certain
        // that there is no scrollbar yet: one that is there is kept, and nothing is asked twice.
        if self.look.is_none() {
            self.view = cx.size;
            self.start(look);
            if self.length() > SURELY_LONGER * i64::from(cx.size.h()) {
                return Response::none();
            }
        }
        let content = (look.width, text.generation(), self.opened.zoom.to_bits());
        if self.shown.laid_for == Some(content) {
            self.view = cx.size;
            self.look = Some(look);
            self.catch_up(look, text);
        } else {
            // Where the view is, before the sizes change; at the start it is where it was put.
            let spot = match (self.shown.spot.take(), self.shown.laid_for) {
                (Some(spot), _) => Some(spot),
                (None, Some(_)) => Some(self.here()),
                (None, None) => None,
            };
            self.view = cx.size;
            self.shown.laid_for = Some(content);
            self.lay_anew(look, spot, text);
        }
        Response::none().redraw()
    }

    fn take_event(&mut self, cx: &Context<'_>, event: ViewEvent) -> Response<News> {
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
                self.shown.pressed = self.hit(at).filter(|_| count == 1 && !held.shift);
                self.press_text(at, held, count)
            }
            ViewEvent::Pressed {
                at,
                button: MouseButton::Right,
                ..
            } if self.opened.path.is_some() => {
                Response::none().message(News::Menu(at, self.choices(at)))
            }
            ViewEvent::Moved { at, .. } => self.drag_text(cx, at),
            // Only where it went down: a press moved away was thought better of.
            ViewEvent::Released {
                at,
                button: MouseButton::Left,
            } => {
                let pressed = self.shown.pressed.take();
                if pressed.is_some() && pressed == self.hit(at) {
                    self.cancel_drag();
                    self.click(at).stop_timer(SCROLL)
                } else {
                    self.release_text()
                }
            }
            ViewEvent::Cancelled => {
                self.shown.pressed = None;
                self.cancel_drag();
                Response::none()
            }
            ViewEvent::Timer(BENCH) => self.bench_step(),
            ViewEvent::Timer(COLLECT) => self.collect(),
            ViewEvent::Timer(STILL) => self.load_images(),
            ViewEvent::Hover(at) => self.hover(at),
            ViewEvent::Timer(SCROLL) => self.drag_on(cx),
            ViewEvent::Timer(COPIED) => {
                self.shown.copied = None;
                Response::none().redraw()
            }
            ViewEvent::Timer(NOTICE) => {
                self.shown.notice = None;
                Response::none().redraw()
            }
            ViewEvent::Pressed { .. }
            | ViewEvent::Released { .. }
            | ViewEvent::Focus(_)
            | ViewEvent::Timer(_)
            | _ => Response::none(),
        }
    }
}

/// What was dropped here.
fn news_of(got: Got) -> News {
    let files = match got {
        Got::Data { bytes, .. } => dropped_files(&bytes),
        Got::Formats(_) | Got::Nothing => Vec::new(),
    };
    if files.is_empty() {
        return News::Told("nothing was dropped that can be opened here".to_owned());
    }
    News::Open(files)
}

impl<M: From<News> + 'static> View<M> for Page {
    fn layout(&mut self, cx: &Context<'_>, text: &mut Measure<'_>) -> Response<M> {
        if !self.opened.alone {
            return self.lay_out(cx, text).map(M::from);
        }
        // The page is the host's, with its colour; the text on it is ours, for a light or a dark one.
        if self.opened.colors.page != cx.theme.view {
            // What it asks for is the layout that comes now.
            drop(self.recolor(Colors::on(cx.theme.view)));
        }
        let response = self.lay_out(cx, text).message(News::Laid);
        response.map(M::from)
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
        self.shape(at)
    }

    fn hovers(&self) -> bool {
        true
    }

    fn drag_over(&mut self, _cx: &Context<'_>, over: Option<&DragOver>) -> (Verdict, Response<M>) {
        let has_files = over.is_some_and(|over| over.formats.iter().any(|format| format == FILES));
        let verdict = if has_files {
            Verdict::Yes(DropAction::Copy)
        } else {
            Verdict::No
        };
        (verdict, Response::none())
    }

    fn dropped(&mut self, _cx: &Context<'_>, _over: &DragOver) -> Taking<M> {
        Taking::read(&[FILES], |got| M::from(news_of(got)))
    }

    fn event(&mut self, cx: &Context<'_>, event: ViewEvent) -> Response<M> {
        let response = if self.opened.alone {
            self.tell_host(|page| page.take_event(cx, event))
        } else {
            self.take_event(cx, event)
        };
        response.map(M::from)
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
            let (Some(start), Some(laid)) =
                (self.shown.tops.start(leaf), self.shown.near.get(&leaf))
            else {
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

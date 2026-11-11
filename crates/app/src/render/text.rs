//! Turning a `LeafPaint` into a Pango layout (docs/plan.md §4.5).
//!
//! Used on the main thread by the widget and on the height worker, through the same
//! `Typesetter::measure`, so both measure the same height. Colours do not change a layout's
//! size; the worker uses a default palette and no highlights.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk::pango;
use gtk::prelude::*;

use super::geometry::{LeafGeometry, Metrics, Rect};
use super::highlight::{Highlights, TokenClass};
use super::image::ImageTable;
use super::paint::{AttrKind, FontRole, LeafPaint, LinkSpan, Target, TextAttr};
use super::table::{self, CELL_PAD_X_EM, CELL_PAD_Y_EM, ColumnSample, Grid, MIN_COLUMN_EM};
use crate::units;
use galley_core::model::{AlertKind, Align, HeadingLevel};
use galley_core::units::ImageId;
use galley_core::units::TableId;

/// Body text is sans-serif and code monospace, at the desktop font's size: the desktop font may
/// itself be monospace (this host's is Source Code Pro), which suits a terminal, not a document.
const BODY_FAMILY: &str = "sans-serif";
const CODE_FAMILY: &str = "monospace";
/// An image placeholder's caption, relative to the body font.
const CAPTION_SCALE: f64 = 0.8;

/// Everything that decides how text is laid out, copied from the widget's Pango context so the
/// height worker's own context matches it. Plain data, so it can cross to the worker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextSetup {
    /// Body font size in points.
    pub(crate) size_pt: f64,
    /// Pixels per inch.
    pub(crate) resolution: f64,
    pub(crate) antialias: gtk::cairo::Antialias,
    pub(crate) hint_style: gtk::cairo::HintStyle,
    pub(crate) hint_metrics: gtk::cairo::HintMetrics,
    pub(crate) round_glyph_positions: bool,
}

impl TextSetup {
    /// The setup a widget lays text out with.
    ///
    /// Resolution, font size and glyph rounding are read from the widget's Pango context. Its
    /// cairo font options cannot be read back (pangocairo has no binding for the getter), so
    /// they are derived from GTK's settings as GTK derives them: in the default "automatic"
    /// font-rendering mode grey antialiasing, slight hinting and no metric hinting; in "manual"
    /// mode the `gtk-xft-*` settings. The `--check-heights` smoke run proves the result matches.
    pub(crate) fn of(widget: &impl IsA<gtk::Widget>) -> Self {
        let context = widget.pango_context();
        let size = context
            .font_description()
            .map_or(10.0, |font| units::from_pango_units(font.size()));
        let resolution = pangocairo::functions::context_get_resolution(&context);
        let (antialias, hint_style, hint_metrics) = font_options(&widget.settings());
        Self {
            size_pt: if size > 0.0 { size } else { 10.0 },
            resolution: if resolution > 0.0 { resolution } else { 96.0 },
            antialias,
            hint_style,
            hint_metrics,
            round_glyph_positions: context.is_round_glyph_positions(),
        }
    }

    /// This setup with its text `zoom` times larger.
    pub(crate) fn zoomed(self, zoom: f64) -> Self {
        Self {
            size_pt: self.size_pt * zoom,
            ..self
        }
    }

    /// Applies this setup to a context the worker made.
    pub(crate) fn apply(self, context: &pango::Context) {
        pangocairo::functions::context_set_resolution(context, self.resolution);
        if let Ok(mut options) = gtk::cairo::FontOptions::new() {
            options.set_antialias(self.antialias);
            options.set_hint_style(self.hint_style);
            options.set_hint_metrics(self.hint_metrics);
            pangocairo::functions::context_set_font_options(context, Some(&options));
        }
        context.set_round_glyph_positions(self.round_glyph_positions);
    }

    pub(crate) fn metrics(self) -> Metrics {
        Metrics {
            em_px: self.size_pt * self.resolution / 72.0,
        }
    }

    fn font(self, role: FontRole) -> pango::FontDescription {
        let mut font = pango::FontDescription::new();
        font.set_family(match role {
            FontRole::Body | FontRole::Heading(_) => BODY_FAMILY,
            FontRole::Code => CODE_FAMILY,
        });
        font.set_size(units::to_pango_units(self.size_pt * role.scale()));
        font
    }
}

/// Colours for text attributes, from the widget's foreground and a light or dark scheme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Palette {
    pub(crate) foreground: gtk::gdk::RGBA,
    pub(crate) link: gtk::gdk::RGBA,
    pub(crate) dark: bool,
}

impl Default for Palette {
    fn default() -> Self {
        Self::for_foreground(gtk::gdk::RGBA::BLACK)
    }
}

impl Palette {
    pub(crate) fn for_foreground(foreground: gtk::gdk::RGBA) -> Self {
        let dark = foreground.red() + foreground.green() + foreground.blue() > 1.5;
        Self {
            foreground,
            link: if dark {
                rgba(0x44, 0x93, 0xf8)
            } else {
                rgba(0x09, 0x69, 0xda)
            },
            dark,
        }
    }

    /// Text on a box of the foreground colour (a notice): black on a light box, else white.
    pub(crate) fn inverse(self) -> gtk::gdk::RGBA {
        if self.dark {
            gtk::gdk::RGBA::BLACK
        } else {
            gtk::gdk::RGBA::WHITE
        }
    }

    /// The foreground at `alpha` opacity: rules, bars, code backgrounds.
    pub(crate) fn faint(self, alpha: f32) -> gtk::gdk::RGBA {
        self.foreground.with_alpha(alpha)
    }

    /// A find match's background: the current one orange, the others a tint of the links'.
    pub(crate) fn found(self, current: bool) -> gtk::gdk::RGBA {
        match (current, self.dark) {
            (true, false) => rgba(0xff, 0x96, 0x32).with_alpha(0.8),
            (true, true) => rgba(0xd2, 0x7a, 0x00).with_alpha(0.9),
            (false, _) => self.link.with_alpha(0.25),
        }
    }

    /// GitHub's alert colours.
    pub(crate) fn alert(self, kind: AlertKind) -> gtk::gdk::RGBA {
        let (light, dark) = match kind {
            AlertKind::Note => ((0x09, 0x69, 0xda), (0x44, 0x93, 0xf8)),
            AlertKind::Tip => ((0x1a, 0x7f, 0x37), (0x3f, 0xb9, 0x50)),
            AlertKind::Important => ((0x82, 0x50, 0xdf), (0xab, 0x7d, 0xf8)),
            AlertKind::Warning => ((0x9a, 0x67, 0x00), (0xd2, 0x99, 0x22)),
            AlertKind::Caution => ((0xcf, 0x22, 0x2e), (0xf8, 0x51, 0x49)),
        };
        let (r, g, b) = if self.dark { dark } else { light };
        rgba(r, g, b)
    }

    /// GitHub's colours for highlighted code.
    pub(crate) fn token(self, class: TokenClass) -> gtk::gdk::RGBA {
        let (light, dark) = match class {
            TokenClass::Comment => ((0x59, 0x63, 0x6e), (0x91, 0x98, 0xa1)),
            TokenClass::Keyword => ((0xcf, 0x22, 0x2e), (0xff, 0x7b, 0x72)),
            TokenClass::String => ((0x0a, 0x30, 0x69), (0xa5, 0xd6, 0xff)),
            TokenClass::Escape | TokenClass::Tag | TokenClass::Inserted => {
                ((0x11, 0x63, 0x29), (0x7e, 0xe7, 0x87))
            }
            TokenClass::Constant => ((0x05, 0x50, 0xae), (0x79, 0xc0, 0xff)),
            TokenClass::Function => ((0x66, 0x39, 0xba), (0xd2, 0xa8, 0xff)),
            TokenClass::Type | TokenClass::Variable => ((0x95, 0x38, 0x00), (0xff, 0xa6, 0x57)),
            TokenClass::Deleted => ((0x82, 0x07, 0x1e), (0xff, 0xa1, 0x98)),
        };
        let (r, g, b) = if self.dark { dark } else { light };
        rgba(r, g, b)
    }
}

/// Cairo font options as GTK sets them for its widgets (see `TextSetup::of`).
fn font_options(
    settings: &gtk::Settings,
) -> (
    gtk::cairo::Antialias,
    gtk::cairo::HintStyle,
    gtk::cairo::HintMetrics,
) {
    use gtk::cairo::{Antialias, HintMetrics, HintStyle};
    if settings.gtk_font_rendering() == gtk::FontRendering::Manual {
        let antialias = match settings.gtk_xft_antialias() {
            0 => Antialias::None,
            _ => Antialias::Gray,
        };
        let hint_style = match settings.gtk_xft_hintstyle().as_deref() {
            Some("hintnone") => HintStyle::None,
            Some("hintslight") => HintStyle::Slight,
            Some("hintmedium") => HintStyle::Medium,
            Some("hintfull") => HintStyle::Full,
            _ => HintStyle::Default,
        };
        let hint_metrics = if settings.is_gtk_hint_font_metrics() {
            HintMetrics::On
        } else {
            HintMetrics::Off
        };
        (antialias, hint_style, hint_metrics)
    } else {
        (Antialias::Gray, HintStyle::Slight, HintMetrics::Off)
    }
}

fn rgba(red: u8, green: u8, blue: u8) -> gtk::gdk::RGBA {
    gtk::gdk::RGBA::new(
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
        1.0,
    )
}

/// Lays out text the one way the widget and the worker both use.
#[derive(Debug, Clone)]
pub(crate) struct Typesetter {
    pub(crate) context: pango::Context,
    pub(crate) setup: TextSetup,
    pub(crate) palette: Palette,
    /// The document's images, for the size of the box each takes in the text.
    pub(crate) images: Arc<ImageTable>,
    /// Code's tokens found so far, coloured. Only the widget's has any: the height worker
    /// measures without them (colours cannot change a height).
    pub(crate) highlights: Rc<Highlights>,
}

/// A laid-out leaf: its text, or its table's cells and grid; and the height of either.
#[derive(Debug)]
pub(crate) struct Measured {
    pub(crate) content: Content,
    pub(crate) height: i64,
}

#[derive(Debug)]
pub(crate) enum Content {
    Text(pango::Layout),
    Table {
        /// Row by row; a row with fewer cells than columns has empty ones.
        /// `None` for a cell that starts past the view's right edge: with no sideways
        /// scrolling it can never be seen, so it is not laid out (a 100-column table made
        /// 1600 layouts before the first frame, nearly all of them off screen).
        cells: Vec<Vec<Option<pango::Layout>>>,
        grid: Grid,
    },
}

impl Measured {
    pub(crate) fn grid(&self) -> Option<&Grid> {
        match &self.content {
            Content::Text(_) => None,
            Content::Table { grid, .. } => Some(grid),
        }
    }
}

/// Each table's natural column widths (its sample's widest cells, unwrapped), measured once per
/// text setup: they do not depend on the view's width, so a resize only fits them again
/// (`table::column_widths`, arithmetic). Every piece of a table uses them, so its columns line
/// up. Whoever measures keeps one, and clears it when the text setup changes.
#[derive(Debug, Default)]
pub(crate) struct ColumnWidths {
    /// Each table's natural widths, and the image table's version they were measured at: an
    /// image in the table's sample arriving after that can widen a column.
    natural: HashMap<TableId, (Vec<i64>, u64)>,
}

impl ColumnWidths {
    pub(crate) fn clear(&mut self) {
        self.natural.clear();
    }
}

impl Typesetter {
    /// Lays out a leaf for a view `view_text_width` wide. `counted` is told the bytes laid out
    /// (the widget's probe counts them).
    pub(crate) fn measure(
        &self,
        paint: &LeafPaint,
        view_text_width: i64,
        columns: &mut ColumnWidths,
        counted: &mut dyn FnMut(usize),
    ) -> Measured {
        let width = self.setup.metrics().text_width(paint, view_text_width);
        if let Some(table) = paint.table.as_ref() {
            return self.measure_table(table, width, columns, counted);
        }
        let attrs = match paint.code {
            Some(code) => Cow::Owned(
                [
                    paint.attrs.as_slice(),
                    &self.highlights.attrs(code, paint.text.len()),
                ]
                .concat(),
            ),
            None => Cow::Borrowed(paint.attrs.as_slice()),
        };
        let layout = self.layout(
            &paint.text,
            &attrs,
            paint.font,
            paint.align,
            Some(width),
            counted,
        );
        let height = i64::from(layout.pixel_size().1);
        Measured {
            content: Content::Text(layout),
            height,
        }
    }

    fn measure_table(
        &self,
        table: &table::TablePaint,
        width: i64,
        columns: &mut ColumnWidths,
        counted: &mut dyn FnMut(usize),
    ) -> Measured {
        let metrics = self.setup.metrics();
        let (pad_x, pad_y) = (metrics.px(CELL_PAD_X_EM), metrics.px(CELL_PAD_Y_EM));
        let arrived = self.images.arrived(&table.columns.images);
        let stale = columns
            .natural
            .get(&table.columns.table)
            .is_none_or(|(_widths, measured)| *measured < arrived);
        if stale {
            let version = self.images.version();
            let natural = self.natural_widths(&table.columns, pad_x, counted);
            columns
                .natural
                .insert(table.columns.table, (natural, version));
        }
        let natural = columns
            .natural
            .get(&table.columns.table)
            .map(|(widths, _version)| widths.as_slice())
            .unwrap_or_default();
        let widths = table::column_widths(natural, width, metrics.px(MIN_COLUMN_EM));
        let mut cells = Vec::with_capacity(table.rows.len());
        let mut heights = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            let mut layouts = Vec::with_capacity(widths.len());
            let mut row_heights = Vec::with_capacity(widths.len());
            let mut left = table::LINE_PX;
            for (column, column_width) in widths.iter().enumerate() {
                let layout = if left >= width {
                    None
                } else {
                    let text = row.cells.get(column);
                    Some(self.layout(
                        text.map_or("", |cell| cell.text.as_str()),
                        text.map_or(&[], |cell| cell.attrs.as_slice()),
                        FontRole::Body,
                        text.map_or(Align::Start, |cell| cell.align),
                        Some((column_width - 2 * pad_x).max(1)),
                        counted,
                    ))
                };
                left += column_width + table::LINE_PX;
                row_heights.push(
                    layout
                        .as_ref()
                        .map_or(0, |layout| i64::from(layout.pixel_size().1)),
                );
                layouts.push(layout);
            }
            cells.push(layouts);
            heights.push(row_heights);
        }
        let grid = table::grid(table, &widths, &heights, pad_x, pad_y);
        Measured {
            height: grid.height,
            content: Content::Table { cells, grid },
        }
    }

    /// Each column's widest sampled cell, unwrapped, with its padding, in whole pixels.
    fn natural_widths(
        &self,
        sample: &ColumnSample,
        pad_x: i64,
        counted: &mut dyn FnMut(usize),
    ) -> Vec<i64> {
        let mut natural = vec![0; sample.count];
        for row in &sample.rows {
            for (cell, widest) in row.cells.iter().zip(natural.iter_mut()) {
                let layout = self.layout(
                    &cell.text,
                    &cell.attrs,
                    FontRole::Body,
                    cell.align,
                    None,
                    counted,
                );
                // Rounded up, so the cell laid out at this width does not wrap.
                let scale = i64::from(pango::SCALE);
                let text = (i64::from(layout.size().0) + scale - 1) / scale;
                *widest = (*widest).max(text + 2 * pad_x);
            }
        }
        natural
    }

    /// The link at `(x, y)` (leaf coordinates) in a leaf laid out as `measured` and placed by
    /// `geometry`: on a linked marker (a footnote's number), or on linked text.
    pub(crate) fn link_at(
        &self,
        paint: &LeafPaint,
        measured: &Measured,
        geometry: &LeafGeometry,
        (x, y): (i64, i64),
        counted: &mut dyn FnMut(usize),
    ) -> Option<Target> {
        for marker in &geometry.markers {
            let Some(link) = marker.link.as_ref() else {
                continue;
            };
            let (width, height) = self.marker(&marker.text, counted).pixel_size();
            let (width, height) = (i64::from(width), i64::from(height));
            if (marker.right - width..marker.right).contains(&x)
                && (marker.top..marker.top + height).contains(&y)
            {
                return Some(link.clone());
            }
        }
        match &measured.content {
            Content::Text(layout) => link_in_layout(
                layout,
                &paint.links,
                (x - geometry.text_x, y - geometry.text_y),
            ),
            Content::Table { cells, .. } => {
                let rows = paint
                    .table
                    .as_ref()
                    .map(|table| table.rows.as_slice())
                    .unwrap_or_default();
                cells
                    .iter()
                    .zip(&geometry.cells)
                    .zip(rows)
                    .find_map(|((layouts, origins), row)| {
                        layouts.iter().zip(origins).zip(&row.cells).find_map(
                            |((layout, &(left, top)), cell)| {
                                link_in_layout(layout.as_ref()?, &cell.links, (x - left, y - top))
                            },
                        )
                    })
            }
        }
    }

    /// The image at `(x, y)` (leaf coordinates) in a laid-out leaf, if any.
    pub(crate) fn image_at(
        paint: &LeafPaint,
        measured: &Measured,
        geometry: &LeafGeometry,
        (x, y): (i64, i64),
    ) -> Option<ImageId> {
        let inside = |layout: &pango::Layout, attrs: &[TextAttr], (left, top): (i64, i64)| {
            image_boxes(layout, attrs)
                .into_iter()
                .find_map(|(image, place)| {
                    let (x, y) = (x - left, y - top);
                    ((place.x..place.x + place.width).contains(&x)
                        && (place.y..place.y + place.height).contains(&y))
                    .then_some(image)
                })
        };
        match &measured.content {
            Content::Text(layout) => {
                inside(layout, &paint.attrs, (geometry.text_x, geometry.text_y))
            }
            Content::Table { cells, .. } => {
                let rows = paint
                    .table
                    .as_ref()
                    .map(|table| table.rows.as_slice())
                    .unwrap_or_default();
                cells
                    .iter()
                    .zip(&geometry.cells)
                    .zip(rows)
                    .find_map(|((layouts, origins), row)| {
                        layouts.iter().zip(origins).zip(&row.cells).find_map(
                            |((layout, &origin), cell)| {
                                inside(layout.as_ref()?, &cell.attrs, origin)
                            },
                        )
                    })
            }
        }
    }

    /// An image placeholder's caption (its alt text), one line in a smaller body font,
    /// ellipsized at `width` pixels.
    pub(crate) fn caption(
        &self,
        text: &str,
        width: i64,
        counted: &mut dyn FnMut(usize),
    ) -> pango::Layout {
        let layout = new_layout(&self.context, text, counted);
        let mut font = self.setup.font(FontRole::Body);
        font.set_size(units::to_pango_units(self.setup.size_pt * CAPTION_SCALE));
        layout.set_font_description(Some(&font));
        layout.set_width(units::to_pango_units(units::px_to_f64(width.max(1))));
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout
    }

    /// A marker (list bullet, number, summary triangle) in the body font.
    pub(crate) fn marker(&self, text: &str, counted: &mut dyn FnMut(usize)) -> pango::Layout {
        let layout = new_layout(&self.context, text, counted);
        layout.set_font_description(Some(&self.setup.font(FontRole::Body)));
        layout
    }
}

/// Where a layout placed each of its images: the image and its box, in layout pixels. Each
/// image's shape attribute makes it a run of its own, whose extents are the box.
pub(crate) fn image_boxes(layout: &pango::Layout, attrs: &[TextAttr]) -> Vec<(ImageId, Rect)> {
    let images: Vec<(usize, ImageId)> = attrs
        .iter()
        .filter_map(|attr| attr.kind.image().map(|image| (attr.start, image)))
        .collect();
    let mut boxes = Vec::with_capacity(images.len());
    if images.is_empty() {
        return boxes;
    }
    let px = |units: i32| units::round_px(units::from_pango_units(units));
    let mut iter = layout.iter();
    loop {
        let offset = iter
            .run_readonly()
            .and_then(|run| usize::try_from(run.item().offset()).ok());
        if let Some(&(_start, image)) =
            offset.and_then(|offset| images.iter().find(|&&(start, _)| start == offset))
        {
            let (_ink, logical) = iter.run_extents();
            boxes.push((
                image,
                Rect {
                    x: px(logical.x()),
                    y: px(logical.y()),
                    width: px(logical.width()),
                    height: px(logical.height()),
                },
            ));
        }
        if !iter.next_run() {
            return boxes;
        }
    }
}

/// The link at `(x, y)` in a layout (layout coordinates), if the point is on its text.
fn link_in_layout(
    layout: &pango::Layout,
    links: &[LinkSpan],
    (x, y): (i64, i64),
) -> Option<Target> {
    if links.is_empty() {
        return None;
    }
    let index = index_in_layout(layout, (x, y))?;
    links
        .iter()
        .find(|link| (link.start..link.end).contains(&index))
        .map(|link| link.target.clone())
}

/// The byte of a layout's text under `(x, y)` (layout coordinates), if a character is there.
fn index_in_layout(layout: &pango::Layout, (x, y): (i64, i64)) -> Option<usize> {
    if x < 0 || y < 0 || y >= i64::from(layout.pixel_size().1) {
        return None;
    }
    let (inside, index, _trailing) = layout.xy_to_index(
        units::to_pango_units(units::px_to_f64(x)),
        units::to_pango_units(units::px_to_f64(y)),
    );
    usize::try_from(index).ok().filter(|_| inside)
}

/// Where a point falls in a laid-out leaf's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TextPoint {
    /// For a table piece: the row (of the piece's rows) and cell the point is in.
    pub(crate) row: Option<usize>,
    pub(crate) cell: Option<usize>,
    /// The byte of the text (a table's: the cell's) under the point, if a character is there.
    pub(crate) byte: Option<usize>,
}

/// Where `(x, y)` (leaf coordinates) falls in a laid-out leaf: the character under it, and in a
/// table the row and cell (the last whose top-left corner is above and left of it).
pub(crate) fn text_at(
    measured: &Measured,
    geometry: &LeafGeometry,
    (x, y): (i64, i64),
) -> TextPoint {
    match &measured.content {
        Content::Text(layout) => TextPoint {
            byte: index_in_layout(layout, (x - geometry.text_x, y - geometry.text_y)),
            ..TextPoint::default()
        },
        Content::Table { cells, .. } => {
            let row = geometry.cells.iter().rposition(|origins| {
                origins
                    .iter()
                    .map(|&(_left, top)| top)
                    .min()
                    .is_some_and(|top| top <= y)
            });
            let Some(row) = row else {
                return TextPoint::default();
            };
            let origins = geometry
                .cells
                .get(row)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let cell = origins.iter().rposition(|&(left, _top)| left <= x);
            let byte = cell.and_then(|cell| {
                let (left, top) = *origins.get(cell)?;
                let layout = cells.get(row)?.get(cell)?.as_ref()?;
                index_in_layout(layout, (x - left, y - top))
            });
            TextPoint {
                row: Some(row),
                cell,
                byte,
            }
        }
    }
}

/// Loads the fonts documents use (body, bold, italic, headings, code, markers) by laying out a
/// sample in each, until `done` (the loader has finished). A font's first use costs 3-15 ms of
/// fontconfig matching (M2 review), which otherwise falls into the first screen's layout.
pub(crate) fn warm_up(
    widget: &impl IsA<gtk::Widget>,
    done: &dyn Fn() -> bool,
    counted: &mut dyn FnMut(usize),
) {
    let typesetter = Typesetter {
        context: widget.pango_context(),
        setup: TextSetup::of(widget),
        palette: Palette::default(),
        images: Arc::default(),
        highlights: Rc::default(),
    };
    let text = "Ag 1. •◦▪☑☐▾▸";
    let styled = |kind| {
        vec![TextAttr {
            start: 0,
            end: text.len(),
            kind,
        }]
    };
    let samples = [
        LeafPaint::plain(text, FontRole::Body, Vec::new()),
        LeafPaint::plain(text, FontRole::Body, styled(AttrKind::Bold)),
        LeafPaint::plain(text, FontRole::Code, Vec::new()),
        LeafPaint::plain(text, FontRole::Body, styled(AttrKind::Italic)),
        LeafPaint::plain(
            text,
            FontRole::Heading(HeadingLevel::H1),
            styled(AttrKind::Bold),
        ),
        LeafPaint::plain(
            text,
            FontRole::Heading(HeadingLevel::H2),
            styled(AttrKind::Bold),
        ),
        LeafPaint::plain(
            text,
            FontRole::Heading(HeadingLevel::H3),
            styled(AttrKind::Bold),
        ),
    ];
    for sample in &samples {
        if done() {
            return;
        }
        drop(typesetter.measure(sample, 600, &mut ColumnWidths::default(), counted));
    }
}

impl Typesetter {
    /// Lays out text in a font, wrapped at `width` logical pixels (or not at all).
    fn layout(
        &self,
        text: &str,
        text_attrs: &[TextAttr],
        font: FontRole,
        align: Align,
        width: Option<i64>,
        counted: &mut dyn FnMut(usize),
    ) -> pango::Layout {
        let (setup, palette) = (self.setup, self.palette);
        let layout = new_layout(&self.context, text, counted);
        layout.set_font_description(Some(&setup.font(font)));
        if let Some(width) = width {
            layout.set_width(units::to_pango_units(units::px_to_f64(width)));
        }
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(match align {
            Align::Start => pango::Alignment::Left,
            Align::Center => pango::Alignment::Center,
            Align::End => pango::Alignment::Right,
        });
        let attrs = pango::AttrList::new();
        let em = units::to_pango_units(setup.metrics().em_px);
        for attr in text_attrs {
            let (start, end) = (units::text_index(attr.start), units::text_index(attr.end));
            let add = |mut attribute: pango::Attribute| {
                attribute.set_start_index(start);
                attribute.set_end_index(end);
                attrs.insert(attribute);
            };
            match attr.kind {
                AttrKind::Bold => add(pango::AttrInt::new_weight(pango::Weight::Bold).into()),
                AttrKind::Italic => add(pango::AttrInt::new_style(pango::Style::Italic).into()),
                AttrKind::Strikethrough => add(pango::AttrInt::new_strikethrough(true).into()),
                AttrKind::Underline => {
                    add(pango::AttrInt::new_underline(pango::Underline::Single).into());
                }
                AttrKind::Code => {
                    add(pango::AttrString::new_family(CODE_FAMILY).into());
                    add(pango::AttrFloat::new_scale(FontRole::Code.scale()).into());
                    for attribute in background(palette.faint(0.08)) {
                        add(attribute);
                    }
                }
                AttrKind::Link => {
                    for attribute in foreground(palette.link) {
                        add(attribute);
                    }
                    add(pango::AttrInt::new_underline(pango::Underline::Single).into());
                }
                AttrKind::Subscript | AttrKind::Superscript => {
                    let rise = if attr.kind == AttrKind::Superscript {
                        em / 3
                    } else {
                        -em / 5
                    };
                    add(pango::AttrInt::new_rise(rise).into());
                    add(pango::AttrFloat::new_scale(0.75).into());
                }
                AttrKind::Highlight => {
                    for attribute in background(gtk::gdk::RGBA::new(1.0, 0.85, 0.2, 0.5)) {
                        add(attribute);
                    }
                }
                AttrKind::Image(image) => {
                    // The image's box, standing on the baseline.
                    let (width, height) = self.images.display_size(image, width, setup.metrics());
                    let rect = pango::Rectangle::new(
                        0,
                        -units::to_pango_units(units::px_to_f64(height)),
                        units::to_pango_units(units::px_to_f64(width)),
                        units::to_pango_units(units::px_to_f64(height)),
                    );
                    add(pango::AttrShape::new(&rect, &rect).into());
                }
                AttrKind::AlertTitle(kind) => {
                    for attribute in foreground(palette.alert(kind)) {
                        add(attribute);
                    }
                }
                AttrKind::Token(class) => {
                    for attribute in foreground(palette.token(class)) {
                        add(attribute);
                    }
                }
                AttrKind::Found | AttrKind::FoundCurrent => {
                    let current = attr.kind == AttrKind::FoundCurrent;
                    for attribute in background(palette.found(current)) {
                        add(attribute);
                    }
                }
            }
        }
        layout.set_attributes(Some(&attrs));
        layout
    }
}

/// A text colour, as Pango has it: the colour and, if not opaque, its alpha.
fn foreground(color: gtk::gdk::RGBA) -> Vec<pango::Attribute> {
    let (red, green, blue, alpha) = units::rgba_u16(color);
    let mut attributes = vec![pango::AttrColor::new_foreground(red, green, blue).into()];
    if alpha < u16::MAX {
        attributes.push(pango::AttrInt::new_foreground_alpha(alpha).into());
    }
    attributes
}

/// A background colour, as Pango has it.
fn background(color: gtk::gdk::RGBA) -> Vec<pango::Attribute> {
    let (red, green, blue, alpha) = units::rgba_u16(color);
    let mut attributes = vec![pango::AttrColor::new_background(red, green, blue).into()];
    if alpha < u16::MAX {
        attributes.push(pango::AttrInt::new_background_alpha(alpha).into());
    }
    attributes
}

/// The one way the viewer creates a Pango layout, so all layout work is counted.
fn new_layout(
    context: &pango::Context,
    text: &str,
    counted: &mut dyn FnMut(usize),
) -> pango::Layout {
    counted(text.len());
    #[expect(
        clippy::disallowed_methods,
        reason = "the counted constructor; everything else must call this"
    )]
    let layout = pango::Layout::new(context);
    layout.set_text(text);
    layout
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typesetter() -> Typesetter {
        use gtk::prelude::FontMapExt as _;
        let setup = TextSetup {
            size_pt: 12.0,
            resolution: 96.0,
            antialias: gtk::cairo::Antialias::Gray,
            hint_style: gtk::cairo::HintStyle::Slight,
            hint_metrics: gtk::cairo::HintMetrics::Off,
            round_glyph_positions: false,
        };
        let context = pangocairo::FontMap::new().create_context();
        setup.apply(&context);
        Typesetter {
            context,
            setup,
            palette: Palette::default(),
            images: Arc::default(),
            highlights: Rc::default(),
        }
    }

    /// Lays out every paint of `markdown` at 600 px.
    fn laid_out(markdown: &str) -> Vec<(LeafPaint, Measured, LeafGeometry)> {
        let doc = galley_core::load(markdown.as_bytes());
        let typesetter = Typesetter {
            images: Arc::new(ImageTable::new(crate::render::paint::image_infos(&doc))),
            ..typesetter()
        };
        let mut columns = ColumnWidths::default();
        crate::render::paint::paint_document(&doc)
            .into_iter()
            .map(|paint| {
                let measured = typesetter.measure(&paint, 600, &mut columns, &mut |_| {});
                let geometry = typesetter.setup.metrics().geometry(
                    &paint,
                    measured.height,
                    measured.grid(),
                    600,
                );
                (paint, measured, geometry)
            })
            .collect()
    }

    /// The middle of byte `index`'s character in a layout, in layout coordinates.
    fn middle_of(layout: &pango::Layout, index: usize) -> (i64, i64) {
        let rect = layout.index_to_pos(i32::try_from(index).expect("small"));
        let px = |units: i32| units::round_px(units::from_pango_units(units));
        (
            px(rect.x() + rect.width() / 2),
            px(rect.y() + rect.height() / 2),
        )
    }

    #[test]
    fn links_are_found_under_the_pointer_and_nowhere_else() {
        let typesetter = typesetter();
        let leaves = laid_out("see [the site](https://x.org) here\n");
        let (paint, measured, geometry) = leaves.first().expect("paragraph");
        let Content::Text(layout) = &measured.content else {
            panic!("text");
        };
        let at = |index: usize| {
            let (x, y) = middle_of(layout, index);
            typesetter.link_at(
                paint,
                measured,
                geometry,
                (x + geometry.text_x, y + geometry.text_y),
                &mut |_| {},
            )
        };
        let site = Some(Target::Uri("https://x.org".to_owned()));
        assert_eq!(at(paint.text.find("the").expect("link text")), site);
        assert_eq!(at(paint.text.find("site").expect("link text") + 3), site);
        assert_eq!(at(0), None);
        assert_eq!(at(paint.text.find("here").expect("after")), None);
        // Past the end of the line, and outside the leaf.
        assert_eq!(
            typesetter.link_at(paint, measured, geometry, (590, 2), &mut |_| {}),
            None
        );
        assert_eq!(
            typesetter.link_at(paint, measured, geometry, (5, -3), &mut |_| {}),
            None
        );
        assert_eq!(
            typesetter.link_at(paint, measured, geometry, (5, 500), &mut |_| {}),
            None
        );
    }

    #[test]
    fn links_in_table_cells_and_on_footnote_numbers_are_found() {
        let typesetter = typesetter();
        let leaves =
            laid_out("| A | B |\n|---|---|\n| x | [y](#top) |\n\nNote[^1]\n\n[^1]: Text.\n");
        let (paint, measured, geometry) = leaves.first().expect("table");
        let Content::Table { cells, .. } = &measured.content else {
            panic!("a table");
        };
        let cell = cells
            .get(1)
            .and_then(|row| row.get(1))
            .and_then(Option::as_ref)
            .expect("cell y");
        let origin = geometry
            .cells
            .get(1)
            .and_then(|row| row.get(1))
            .expect("origin");
        let (x, y) = middle_of(cell, 0);
        assert_eq!(
            typesetter.link_at(
                paint,
                measured,
                geometry,
                (x + origin.0, y + origin.1),
                &mut |_| {}
            ),
            Some(Target::Missing("top".to_owned()))
        );
        let first = geometry
            .cells
            .get(1)
            .and_then(|row| row.first())
            .expect("cell x");
        assert_eq!(
            typesetter.link_at(
                paint,
                measured,
                geometry,
                (first.0 + 2, first.1 + 2),
                &mut |_| {}
            ),
            None
        );
        let (paint, measured, geometry) = leaves.last().expect("footnote");
        let marker = geometry.markers.first().expect("number");
        assert_eq!(
            typesetter
                .link_at(
                    paint,
                    measured,
                    geometry,
                    (marker.right - 2, marker.top + 4),
                    &mut |_| {}
                )
                .map(|target| target.label()),
            Some("leaf:1".to_owned())
        );
        assert_eq!(
            typesetter.link_at(
                paint,
                measured,
                geometry,
                (marker.right + 40, marker.top + 4),
                &mut |_| {}
            ),
            None
        );
    }

    #[test]
    fn each_image_gets_its_own_box_even_side_by_side() {
        let leaves = laid_out("a ![x](x.png)![y](y.png) b\n");
        let (paint, measured, geometry) = leaves.first().expect("paragraph");
        let Content::Text(layout) = &measured.content else {
            panic!("text");
        };
        let boxes = image_boxes(layout, &paint.attrs);
        assert_eq!(boxes.len(), 2);
        let (first, second) = (boxes[0].1, boxes[1].1);
        // Placeholders for one-letter alt text: 1 × 8 + 32 = 40 px wide, 20 high, on one line,
        // the second starting where the first ends.
        assert_eq!((first.width, first.height), (40, 20));
        assert_eq!(second.x, first.x + first.width);
        assert_eq!(second.y, first.y);
        assert_eq!(paint.images, vec![boxes[0].0, boxes[1].0]);
        assert_eq!(
            Typesetter::image_at(paint, measured, geometry, (first.x + 1, first.y + 1)),
            Some(boxes[0].0)
        );
    }

    #[test]
    fn colours_do_not_change_a_code_paints_height() {
        use crate::render::highlight::{Highlights, Token};
        // Long enough to wrap at 200 px, so colour runs fall across line breaks.
        let code =
            "let total: u32 = values.iter().map(|value| value * 2).sum(); // doubled\n".repeat(6);
        let doc = galley_core::load(format!("```rust\n{code}```\n").as_bytes());
        let paint = crate::render::paint::paint_document(&doc)
            .into_iter()
            .next()
            .expect("code");
        let span = paint.code.expect("a span");
        // A token every few bytes, alternating classes.
        let mut highlights = Highlights::default();
        let classes = [TokenClass::Keyword, TokenClass::Comment, TokenClass::Type];
        highlights.extend(
            span.block,
            (0..paint.text.len() / 3)
                .zip(classes.iter().cycle())
                .map(|(index, &class)| Token {
                    start: index * 3,
                    end: index * 3 + 2,
                    class,
                })
                .collect(),
        );
        let plain = typesetter();
        let coloured = Typesetter {
            highlights: Rc::new(highlights),
            ..typesetter()
        };
        let measure = |typesetter: &Typesetter| {
            let measured =
                typesetter.measure(&paint, 200, &mut ColumnWidths::default(), &mut |_| {});
            let Content::Text(layout) = &measured.content else {
                panic!("text");
            };
            (
                measured.height,
                layout.line_count(),
                layout
                    .attributes()
                    .map_or(0, |attrs| attrs.attributes().len()),
            )
        };
        let (plain_height, plain_lines, plain_attrs) = measure(&plain);
        let (height, lines, attrs) = measure(&coloured);
        assert!(lines > 6);
        assert_eq!((height, lines), (plain_height, plain_lines));
        assert_eq!(plain_attrs, 0);
        assert_eq!(attrs, paint.text.len() / 3);
    }

    #[test]
    fn cells_past_the_right_edge_are_not_laid_out() {
        let header = (0..30)
            .map(|c| format!(" c{c} |"))
            .collect::<Vec<_>>()
            .concat();
        let rule = "---|".repeat(30);
        let row = (0..30)
            .map(|c| format!(" {c} |"))
            .collect::<Vec<_>>()
            .concat();
        let leaves = laid_out(&format!("|{header}\n|{rule}\n|{row}\n"));
        let (_paint, measured, _geometry) = leaves.first().expect("table");
        let Content::Table { cells, grid } = &measured.content else {
            panic!("a table");
        };
        assert!(grid.width > 600, "{}", grid.width);
        let laid: Vec<usize> = cells
            .iter()
            .map(|row| row.iter().filter(|cell| cell.is_some()).count())
            .collect();
        // 3 em (48 px) columns from 1 px in: the 13th starts at 1 + 12 × 49 = 589, the 14th at 638.
        assert_eq!(laid, vec![13, 13]);
        assert!(
            cells
                .iter()
                .all(|row| row.iter().take(13).all(Option::is_some))
        );
    }

    #[test]
    fn table_columns_fit_their_text_and_rows_their_tallest_cell() {
        let leaves = laid_out("| Name | Value |\n|---|---|\n| a | b<br>c |\n");
        let (_paint, measured, _geometry) = leaves.first().expect("table");
        let Content::Table { cells, grid } = &measured.content else {
            panic!("a table");
        };
        // Natural widths: the table is narrower than the view, and no header cell wraps.
        assert!(grid.width < 300, "{}", grid.width);
        for layout in cells.first().expect("header") {
            assert_eq!(layout.as_ref().map(pango::Layout::line_count), Some(1));
        }
        let row = cells.get(1).expect("body row");
        let tall = row.get(1).and_then(Option::as_ref).expect("two lines");
        assert_eq!(tall.line_count(), 2);
        // Two rows of padding and lines, plus the tallest cell of each row.
        let one = i64::from(
            row.first()
                .and_then(Option::as_ref)
                .expect("one line")
                .pixel_size()
                .1,
        );
        let two = i64::from(tall.pixel_size().1);
        let pad = typesetter().setup.metrics().px(CELL_PAD_Y_EM);
        assert_eq!(grid.height, (1 + one + 2 * pad) + (1 + two + 2 * pad) + 1);
    }

    #[test]
    fn a_light_foreground_means_a_dark_scheme() {
        let light_text = Palette::for_foreground(gtk::gdk::RGBA::WHITE);
        let dark_text = Palette::default();
        assert_eq!(light_text.inverse(), gtk::gdk::RGBA::BLACK);
        assert_eq!(dark_text.inverse(), gtk::gdk::RGBA::WHITE);
        assert!(light_text.dark);
        assert!(!dark_text.dark);
        assert_eq!(light_text.link, rgba(0x44, 0x93, 0xf8));
        assert_eq!(dark_text.link, rgba(0x09, 0x69, 0xda));
        assert_eq!(light_text.alert(AlertKind::Caution), rgba(0xf8, 0x51, 0x49));
        assert_eq!(dark_text.alert(AlertKind::Tip), rgba(0x1a, 0x7f, 0x37));
    }

    #[test]
    fn faint_keeps_the_colour_and_sets_alpha() {
        let faint = Palette::default().faint(0.25);
        assert!((faint.alpha() - 0.25).abs() < f32::EPSILON);
        assert!(faint.red().abs() < f32::EPSILON);
    }

    #[test]
    fn colour_attributes_add_alpha_only_when_translucent() {
        assert_eq!(foreground(gtk::gdk::RGBA::BLACK).len(), 1);
        assert_eq!(foreground(gtk::gdk::RGBA::new(0.0, 0.0, 0.0, 0.5)).len(), 2);
        assert_eq!(background(gtk::gdk::RGBA::BLACK).len(), 1);
        assert_eq!(background(gtk::gdk::RGBA::new(0.0, 0.0, 0.0, 0.5)).len(), 2);
    }

    #[test]
    fn metrics_follow_size_and_resolution() {
        let setup = TextSetup {
            size_pt: 12.0,
            resolution: 96.0,
            antialias: gtk::cairo::Antialias::Gray,
            hint_style: gtk::cairo::HintStyle::Slight,
            hint_metrics: gtk::cairo::HintMetrics::Off,
            round_glyph_positions: false,
        };
        assert!((setup.metrics().em_px - 16.0).abs() < f64::EPSILON);
        let code = setup.font(FontRole::Code);
        assert_eq!(code.family().as_deref(), Some(CODE_FAMILY));
        assert_eq!(
            code.size(),
            units::to_pango_units(12.0 * FontRole::Code.scale())
        );
    }
}

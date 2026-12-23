//! Turning a `LeafPaint` into what the toolkit draws: the counterpart of the app's `render/text.rs`.
//! The result is plain data, so threads make it.

use std::collections::HashMap;

use galley_core::model::Align;
use galley_core::units::TableId;
use galley_view::geometry::{MarkerPlace, Metrics};
use galley_view::image::ImageTable;
use galley_view::paint::{AttrKind, FontRole, LeafPaint, TextAttr};
use galley_view::table::{
    self, CELL_PAD_X_EM, CELL_PAD_Y_EM, ColumnSample, Grid, MIN_COLUMN_EM, TablePaint,
};
use galley_view::units;
use paranoid_ui::{
    Align as LineAlign, Color, Family, Layout, Mark, Point, Rect, RichText, Size, TextFace,
    TextSize,
};

use crate::colors::Colors;

/// An image placeholder's caption, relative to the body font.
const CAPTION_SCALE: f64 = 0.8;
/// Space between a placeholder's edge and its caption, in pixels.
const CAPTION_PAD: i32 = 4;

/// What lays a text out: the window's fonts, or a thread's own.
pub(crate) type LayOut<'a> = dyn FnMut(&RichText, Option<i32>) -> Layout + 'a;

/// Each table's natural column widths, measured once by whoever lays out.
pub(crate) type ColumnWidths = HashMap<TableId, Vec<i64>>;

/// A leaf laid out: everything drawn in it, from its top left corner.
#[derive(Debug)]
pub(crate) struct Laid {
    pub(crate) height: i64,
    pub(crate) fills: Vec<(Rect, Color)>,
    pub(crate) texts: Vec<(Point, Layout)>,
    /// Text cut off at a box's edge: the captions of images not shown.
    pub(crate) captions: Vec<(Rect, Point, Layout)>,
}

/// How to lay out: the body's size, the colours, and the images' sizes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Setup<'a> {
    pub(crate) metrics: Metrics,
    pub(crate) colors: Colors,
    pub(crate) images: &'a ImageTable,
}

pub(crate) fn px(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

fn rect(from: galley_view::geometry::Rect) -> Rect {
    Rect::new(
        px(from.x),
        px(from.y),
        px(from.width.max(0)),
        px(from.height.max(0)),
    )
}

fn point(x: i64, y: i64) -> Point {
    Point::new(px(x), px(y))
}

/// `share` in whole percent.
fn percent(share: f64) -> u16 {
    u16::try_from(units::round_px(share * 100.0)).unwrap_or(u16::MAX)
}

/// A text, or a table's cells, waiting for the leaf's geometry to say where it goes.
enum Content {
    Text(Layout),
    Table {
        cells: Vec<Vec<Option<Layout>>>,
        grid: Grid,
    },
}

impl Setup<'_> {
    /// A font size: the body's, `scale` times larger.
    fn size(self, scale: f64) -> TextSize {
        let parts = units::round_px(self.metrics.em_px * scale * 64.0);
        TextSize::parts(u16::try_from(parts).unwrap_or(u16::MAX))
    }

    /// Lays out a leaf for a view whose text is `width` wide. `open` says whether a summary's
    /// details are.
    pub(crate) fn lay(
        self,
        paint: &LeafPaint,
        width: i64,
        open: bool,
        columns: &mut ColumnWidths,
        typeset: &mut LayOut<'_>,
    ) -> Laid {
        let own_width = self.metrics.text_width(paint, width);
        let (content, height) = if let Some(table) = paint.table.as_ref() {
            let (cells, grid) = self.table(table, own_width, columns, typeset);
            let height = grid.height;
            (Content::Table { cells, grid }, height)
        } else {
            let text = self.rich(
                &paint.text,
                &paint.attrs,
                paint.font,
                paint.align,
                Some(own_width),
            );
            let layout = typeset(&text, Some(px(own_width)));
            let height = i64::from(layout.size().h());
            (Content::Text(layout), height)
        };
        let grid = match &content {
            Content::Text(_) => None,
            Content::Table { grid, .. } => Some(grid),
        };
        let geometry = self.metrics.geometry(paint, height, grid, width);
        let mut laid = Laid {
            height: geometry.height,
            fills: geometry
                .fills
                .iter()
                .map(|&(place, shade)| (rect(place), self.colors.shade(shade)))
                .collect(),
            texts: Vec::new(),
            captions: Vec::new(),
        };
        for MarkerPlace {
            text, right, top, ..
        } in &geometry.markers
        {
            self.marker(&mut laid, text, (*right, *top), typeset);
        }
        if let Some(place) = geometry.disclosure {
            self.marker(&mut laid, if open { "▾" } else { "▸" }, place, typeset);
        }
        match content {
            Content::Text(layout) => {
                let at = point(geometry.text_x, geometry.text_y);
                self.place(&mut laid, at, layout, &paint.attrs, typeset);
            }
            Content::Table { cells, .. } => {
                let rows = paint.table.iter().flat_map(|table| &table.rows);
                for ((layouts, origins), row) in cells.into_iter().zip(&geometry.cells).zip(rows) {
                    let attrs = row.cells.iter().map(|cell| cell.attrs.as_slice());
                    let attrs = attrs.chain(std::iter::repeat(&[][..]));
                    for ((layout, &(x, y)), attrs) in layouts.into_iter().zip(origins).zip(attrs) {
                        if let Some(layout) = layout {
                            self.place(&mut laid, point(x, y), layout, attrs, typeset);
                        }
                    }
                }
            }
        }
        laid
    }

    /// A marker in the body font, right-aligned to end at `right`.
    fn marker(
        self,
        laid: &mut Laid,
        text: &str,
        (right, top): (i64, i64),
        typeset: &mut LayOut<'_>,
    ) {
        let text = self.rich(text, &[], FontRole::Body, Align::Start, None);
        let layout = typeset(&text, None);
        let left = right - i64::from(layout.size().w());
        laid.texts.push((point(left, top), layout));
    }

    /// Puts a text in the leaf, with a faint box and the alt text where it has an image.
    fn place(
        self,
        laid: &mut Laid,
        at: Point,
        layout: Layout,
        attrs: &[TextAttr],
        typeset: &mut LayOut<'_>,
    ) {
        let has_images = attrs.iter().any(|attr| attr.kind.image().is_some());
        // Collected first: placing a caption needs the leaf that the rooms borrow nothing of.
        let rooms: Vec<_> = if has_images {
            layout.rooms().collect()
        } else {
            Vec::new()
        };
        for (bytes, room) in rooms {
            let of_room = |attr: &&TextAttr| attr.start == bytes.start;
            let image = attrs
                .iter()
                .filter(of_room)
                .find_map(|attr| attr.kind.image());
            let room = room.moved(at.x, at.y);
            self.placeholder(
                laid,
                room,
                image
                    .and_then(|image| self.images.info(image))
                    .map_or("", |info| &info.alt),
                typeset,
            );
        }
        laid.texts.push((at, layout));
    }

    fn placeholder(self, laid: &mut Laid, room: Rect, alt: &str, typeset: &mut LayOut<'_>) {
        let (x, y, w, h) = (room.x(), room.y(), room.w(), room.h());
        let line = self.colors.faint(25);
        laid.fills.extend([
            (room, self.colors.faint(5)),
            (Rect::new(x, y, w, 1), line),
            (Rect::new(x, y + h - 1, w, 1), line),
            (Rect::new(x, y, 1, h), line),
            (Rect::new(x + w - 1, y, 1, h), line),
        ]);
        if alt.is_empty() || w < 8 || h < 8 {
            return;
        }
        let face = self.face(Family::Sans, CAPTION_SCALE);
        // One line: a line end in an alt text is a space.
        let alt = alt.replace('\n', " ");
        let layout = typeset(&RichText::new(alt, face, self.colors.faint(60)), None);
        let top = y + (h - layout.size().h()) / 2;
        laid.captions
            .push((room, Point::new(x + CAPTION_PAD, top), layout));
    }

    fn face(self, family: Family, scale: f64) -> TextFace {
        TextFace {
            family,
            bold: false,
            italic: false,
            size: self.size(scale),
        }
    }

    fn table(
        self,
        table: &TablePaint,
        width: i64,
        columns: &mut ColumnWidths,
        typeset: &mut LayOut<'_>,
    ) -> (Vec<Vec<Option<Layout>>>, Grid) {
        let (pad_x, pad_y) = (
            self.metrics.px(CELL_PAD_X_EM),
            self.metrics.px(CELL_PAD_Y_EM),
        );
        let natural = columns
            .entry(table.columns.table)
            .or_insert_with(|| self.natural_widths(&table.columns, pad_x, typeset));
        let widths = table::column_widths(natural, width, self.metrics.px(MIN_COLUMN_EM));
        let mut cells = Vec::with_capacity(table.rows.len());
        let mut heights = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            let mut layouts = Vec::with_capacity(widths.len());
            let mut row_heights = Vec::with_capacity(widths.len());
            let mut left = table::LINE_PX;
            for (column, column_width) in widths.iter().enumerate() {
                // A cell past the view's right edge can never be seen: it is not laid out.
                let cell = row.cells.get(column).filter(|_| left < width);
                let layout = cell.map(|cell| {
                    let room = (column_width - 2 * pad_x).max(1);
                    let text = self.rich(
                        &cell.text,
                        &cell.attrs,
                        FontRole::Body,
                        cell.align,
                        Some(room),
                    );
                    typeset(&text, Some(px(room)))
                });
                left += column_width + table::LINE_PX;
                let height = layout
                    .as_ref()
                    .map_or(0, |layout| i64::from(layout.size().h()));
                row_heights.push(height);
                layouts.push(layout);
            }
            cells.push(layouts);
            heights.push(row_heights);
        }
        let grid = table::grid(table, &widths, &heights, pad_x, pad_y);
        (cells, grid)
    }

    /// Each column's widest sampled cell, unwrapped, with its padding.
    fn natural_widths(
        self,
        sample: &ColumnSample,
        pad_x: i64,
        typeset: &mut LayOut<'_>,
    ) -> Vec<i64> {
        let mut natural = vec![0; sample.count];
        for row in &sample.rows {
            for (cell, widest) in row.cells.iter().zip(natural.iter_mut()) {
                let text = self.rich(&cell.text, &cell.attrs, FontRole::Body, cell.align, None);
                let width = i64::from(typeset(&text, None).size().w());
                *widest = (*widest).max(width + 2 * pad_x);
            }
        }
        natural
    }

    /// A paint's or cell's text with its attributes as the toolkit's marks.
    fn rich(
        self,
        text: &str,
        attrs: &[TextAttr],
        font: FontRole,
        align: Align,
        width: Option<i64>,
    ) -> RichText {
        let family = match font {
            FontRole::Body | FontRole::Heading(_) => Family::Sans,
            FontRole::Code => Family::Mono,
        };
        let colors = self.colors;
        let mut rich =
            RichText::new(text, self.face(family, font.scale()), colors.ink).align(match align {
                Align::Start => LineAlign::Left,
                Align::Center => LineAlign::Center,
                Align::End => LineAlign::Right,
            });
        for attr in attrs {
            let bytes = attr.start..attr.end;
            let marks: &[Mark] = match attr.kind {
                AttrKind::Bold => &[Mark::Bold],
                AttrKind::Italic => &[Mark::Italic],
                AttrKind::Strikethrough => &[Mark::Strike],
                AttrKind::Underline => &[Mark::Underline],
                AttrKind::Code => &[
                    Mark::Family(Family::Mono),
                    Mark::Scale(percent(FontRole::Code.scale())),
                    Mark::Behind(colors.faint(8)),
                ],
                AttrKind::Link => &[Mark::Color(colors.link), Mark::Underline],
                AttrKind::Subscript => {
                    &[Mark::Scale(75), Mark::Rise(px(-self.metrics.px(1.0) / 5))]
                }
                AttrKind::Superscript => {
                    &[Mark::Scale(75), Mark::Rise(px(self.metrics.px(1.0) / 3))]
                }
                AttrKind::Highlight => &[Mark::Behind(colors.highlight())],
                AttrKind::Image(image) => {
                    let (width, height) = self.images.display_size(image, width, self.metrics);
                    &[Mark::Room(Size::new(px(width), px(height)))]
                }
                AttrKind::AlertTitle(kind) => &[Mark::Color(colors.alert(kind))],
                // Code's colours and finding are stages 3 and 4.
                AttrKind::Token(_) | AttrKind::Found | AttrKind::FoundCurrent => &[],
            };
            for &mark in marks {
                rich = rich.mark(bytes.clone(), mark);
            }
        }
        rich
    }
}

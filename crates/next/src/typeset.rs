//! Turning a `LeafPaint` into what the toolkit draws: the counterpart of the app's `render/text.rs`.
//! The result is plain data, so threads make it.

use std::collections::HashMap;

use galley_core::model::Align;
use galley_core::units::{ImageId, TableId};
use galley_view::geometry::{MarkerPlace, Metrics};
use galley_view::image::ImageTable;
use galley_view::paint::{AttrKind, FontRole, LeafPaint, Target, TextAttr};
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
#[derive(Debug, Default)]
pub(crate) struct Laid {
    pub(crate) height: i64,
    pub(crate) fills: Vec<(Rect, Color)>,
    pub(crate) texts: Vec<Text>,
    pub(crate) images: Vec<Placed>,
}

/// A text in a leaf, and where the links in it are found.
#[derive(Debug)]
pub(crate) struct Text {
    pub(crate) at: Point,
    pub(crate) layout: Layout,
    links: Links,
}

#[derive(Debug, Clone)]
enum Links {
    None,
    /// The leaf's own.
    Body,
    /// Those of a table's cell.
    Cell {
        row: usize,
        column: usize,
    },
    /// All of the text is one: a footnote's number.
    All(Target),
}

/// An image's place, and its alt text for when it is not shown (cut off at the place's edge).
#[derive(Debug)]
pub(crate) struct Placed {
    pub(crate) id: ImageId,
    pub(crate) room: Rect,
    pub(crate) caption: Option<(Point, Layout)>,
}

/// What a leaf looks like now, of no matter to its height.
pub(crate) struct Now<'a> {
    /// Whether the details that it is the summary of are open.
    pub(crate) open: bool,
    /// The colours of its code found so far, and the marks of a search.
    pub(crate) tokens: Vec<TextAttr>,
    /// Whether an image could not be loaded.
    pub(crate) failed: &'a dyn Fn(ImageId) -> bool,
}

impl Text {
    /// Whether it can be selected: a marker cannot.
    fn is_selectable(&self) -> bool {
        match self.links {
            Links::Body | Links::Cell { .. } => true,
            Links::None | Links::All(_) => false,
        }
    }

    /// The row and column of the cell it is in, if it is in a table.
    fn cell(&self) -> Option<(usize, usize)> {
        match self.links {
            Links::Cell { row, column } => Some((row, column)),
            Links::Body | Links::None | Links::All(_) => None,
        }
    }
}

/// A point moved by another. A document can make a leaf higher than an `i32` holds (images in a
/// table's cell): it saturates, and never overflows.
pub(crate) fn moved(point: Point, by: Point) -> Point {
    Point::new(point.x.saturating_add(by.x), point.y.saturating_add(by.y))
}

/// A point as seen from another.
pub(crate) fn seen_from(point: Point, origin: Point) -> Point {
    Point::new(
        point.x.saturating_sub(origin.x),
        point.y.saturating_sub(origin.y),
    )
}

/// How far a number is from a stretch of them.
fn outside(at: i32, from: i32, length: i32) -> i32 {
    let after = at.saturating_sub(from.saturating_add(length));
    from.saturating_sub(at).max(after).max(0)
}

impl Laid {
    /// The texts that can be selected, each with its cell if it is in a table.
    pub(crate) fn selectable(&self) -> impl Iterator<Item = (Option<(usize, usize)>, &Text)> {
        self.texts
            .iter()
            .filter(|text| text.is_selectable())
            .map(|text| (text.cell(), text))
    }

    /// The leaf's own text, or that of a cell.
    pub(crate) fn text_in(&self, cell: Option<(usize, usize)>) -> Option<&Text> {
        self.selectable()
            .find_map(|(of, text)| (of == cell).then_some(text))
    }

    /// The place between two characters nearest to a point: in the text nearest to it, first by
    /// height, so that beside a table's row the row counts.
    pub(crate) fn nearest(&self, at: Point) -> Option<(Option<(usize, usize)>, usize)> {
        let (cell, text) = self.selectable().min_by_key(|(_, text)| {
            let size = text.layout.size();
            (
                outside(at.y, text.at.y, size.h()),
                outside(at.x, text.at.x, size.w()),
            )
        })?;
        let local = seen_from(at, text.at);
        Some((cell, text.layout.nearest(local)))
    }

    /// The link at a point.
    pub(crate) fn link_at<'p>(&'p self, paint: &'p LeafPaint, at: Point) -> Option<&'p Target> {
        self.texts.iter().find_map(|text| {
            let local = seen_from(at, text.at);
            let spans = match &text.links {
                Links::None => return None,
                Links::Body => &paint.links,
                Links::Cell { row, column } => {
                    let row = paint.table.as_ref()?.rows.get(*row)?;
                    &row.cells.get(*column)?.links
                }
                Links::All(target) => {
                    return Rect::of(text.layout.size())
                        .contains(local)
                        .then_some(target);
                }
            };
            if spans.is_empty() {
                return None;
            }
            let byte = text.layout.index_at(local)?;
            let span = spans
                .iter()
                .find(|span| (span.start..span.end).contains(&byte))?;
            Some(&span.target)
        })
    }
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

    /// Lays out a leaf for a view whose text is `width` wide.
    pub(crate) fn lay(
        self,
        paint: &LeafPaint,
        width: i64,
        now: &Now<'_>,
        columns: &mut ColumnWidths,
        typeset: &mut LayOut<'_>,
    ) -> Laid {
        let own_width = self.metrics.text_width(paint, width);
        let (content, height) = if let Some(table) = paint.table.as_ref() {
            let (cells, grid) = self.table(table, own_width, columns, typeset);
            let height = grid.height;
            (Content::Table { cells, grid }, height)
        } else {
            let attrs: Vec<TextAttr> = paint.attrs.iter().chain(&now.tokens).copied().collect();
            let text = self.rich(
                &paint.text,
                &attrs,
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
            ..Laid::default()
        };
        for MarkerPlace {
            text,
            right,
            top,
            link,
        } in &geometry.markers
        {
            let links = link.clone().map_or(Links::None, Links::All);
            self.marker(&mut laid, text, (*right, *top), links, typeset);
        }
        if let Some(place) = geometry.disclosure {
            let text = if now.open { "▾" } else { "▸" };
            self.marker(&mut laid, text, place, Links::None, typeset);
        }
        match content {
            Content::Text(layout) => {
                let at = point(geometry.text_x, geometry.text_y);
                let text = Text {
                    at,
                    layout,
                    links: Links::Body,
                };
                self.place(&mut laid, text, &paint.attrs, now, typeset);
            }
            Content::Table { cells, .. } => {
                let rows = paint.table.iter().flat_map(|table| &table.rows);
                for (row, ((layouts, origins), of)) in
                    cells.into_iter().zip(&geometry.cells).zip(rows).enumerate()
                {
                    let attrs = of.cells.iter().map(|cell| cell.attrs.as_slice());
                    let attrs = attrs.chain(std::iter::repeat(&[][..]));
                    for (column, ((layout, &(x, y)), attrs)) in
                        layouts.into_iter().zip(origins).zip(attrs).enumerate()
                    {
                        if let Some(layout) = layout {
                            let text = Text {
                                at: point(x, y),
                                layout,
                                links: Links::Cell { row, column },
                            };
                            self.place(&mut laid, text, attrs, now, typeset);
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
        links: Links,
        typeset: &mut LayOut<'_>,
    ) {
        let text = self.rich(text, &[], FontRole::Body, Align::Start, None);
        let layout = typeset(&text, None);
        let left = right - i64::from(layout.size().w());
        laid.texts.push(Text {
            at: point(left, top),
            layout,
            links,
        });
    }

    /// Puts a text in the leaf, and the images that have room in it.
    fn place(
        self,
        laid: &mut Laid,
        text: Text,
        attrs: &[TextAttr],
        now: &Now<'_>,
        typeset: &mut LayOut<'_>,
    ) {
        let images = attrs
            .iter()
            .filter_map(|attr| Some((attr.start, attr.kind.image()?)));
        for (start, id) in images {
            let room = text.layout.rooms().find(|(bytes, _)| bytes.start == start);
            let Some((_, room)) = room else {
                continue;
            };
            let room = room.moved(text.at.x, text.at.y);
            let caption = self.caption(room, id, (now.failed)(id), typeset);
            laid.images.push(Placed { id, room, caption });
        }
        laid.texts.push(text);
    }

    /// The alt text of an image not shown, marked if it could not be loaded.
    fn caption(
        self,
        room: Rect,
        id: ImageId,
        failed: bool,
        typeset: &mut LayOut<'_>,
    ) -> Option<(Point, Layout)> {
        // One line: a line end in an alt text is a space.
        let alt = self.images.info(id)?.alt.replace('\n', " ");
        let text = match (failed, alt.is_empty()) {
            (true, true) => "⚠".to_owned(),
            (true, false) => format!("⚠ {alt}"),
            (false, _) => alt,
        };
        if text.is_empty() || room.w() < 8 || room.h() < 8 {
            return None;
        }
        let face = self.face(Family::Sans, CAPTION_SCALE);
        let layout = typeset(&RichText::new(text, face, self.colors.faint(60)), None);
        let top = room.y() + (room.h() - layout.size().h()) / 2;
        Some((Point::new(room.x() + CAPTION_PAD, top), layout))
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
                AttrKind::Token(class) => &[Mark::Color(colors.token(class))],
                AttrKind::Found => &[Mark::Behind(colors.found(false))],
                AttrKind::FoundCurrent => &[Mark::Behind(colors.found(true))],
            };
            for &mark in marks {
                rich = rich.mark(bytes.clone(), mark);
            }
        }
        rich
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_on_places_stops_at_the_ends() {
        let (high, low) = (Point::new(5, i32::MAX), Point::new(-7, i32::MIN));
        assert_eq!(moved(Point::new(1, 2), Point::new(3, 5)), Point::new(4, 7));
        assert_eq!(moved(high, high), Point::new(10, i32::MAX));
        assert_eq!(
            seen_from(Point::new(9, 7), Point::new(3, 5)),
            Point::new(6, 2)
        );
        assert_eq!(seen_from(low, high), Point::new(-12, i32::MIN));
        // Before, in, at the end of, and after a stretch from 10 on, 5 long.
        assert_eq!([4, 12, 15, 18].map(|at| outside(at, 10, 5)), [6, 0, 0, 3]);
        assert_eq!(outside(i32::MIN, i32::MAX, i32::MAX), i32::MAX);
        assert_eq!(outside(0, i32::MIN, 5), i32::MAX - 4);
    }
}

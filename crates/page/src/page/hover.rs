//! What shows while the pointer is over something: a code block's copy button, and at the bottom
//! where a link leads or why an image is missing. And the menu of the right button.

use std::path::Path;
use std::time::Duration;

use galley_core::model::AlertKind;
use galley_core::units::{CodeBlockId, ImageId};
use galley_view::copying::{self, Choice, TextPoint, Under, image_address, link_address};
use galley_view::images::ImageState;
use galley_view::links::{self, Opening};
use galley_view::paint::Target;
use paranoid_ui::{Color, Painter, Point, Pointer, Rect, Response, RichText, Size};

use super::{COPIED, Hit, Look, Page};
use crate::news::News;
use crate::typeset::{px, seen_from};

/// The copy button's size and its distance from the block's edges, in em, as in the GTK version.
const BUTTON_EM: f64 = 1.6;
const INSET_EM: f64 = 0.3;
/// How long the button shows a tick.
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// How many characters of an address or a reason are shown.
const MOST_NOTED: usize = 500;

/// The menu's item for what is selected.
pub const COPY_SELECTED: &str = "Copy";

/// What the pointer is over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Hover {
    code: Option<CodeBlockId>,
    pub(super) link: Option<Target>,
    image: Option<ImageId>,
}

impl Page {
    /// The pointer moved without a button, or something else came under it, or it left.
    pub(super) fn hover(&mut self, at: Option<Point>) -> Response<News> {
        let hover = at.map_or_else(Hover::default, |at| Hover {
            code: self.code_at(at),
            link: match self.hit(at) {
                Some(Hit::Link(target)) => Some(target),
                Some(Hit::Copy(_) | Hit::Summary(_) | Hit::Image(_)) | None => None,
            },
            image: self.image_at(at),
        });
        if self.shown.hover == hover {
            return Response::none();
        }
        self.shown.hover = hover;
        Response::none().redraw()
    }

    /// What the pointer looks like at a point.
    pub(super) fn shape(&self, at: Point) -> Pointer {
        if self.hit(at).is_some() {
            Pointer::Link
        } else if self.is_text(at) {
            Pointer::Text
        } else {
            Pointer::Arrow
        }
    }

    /// The leaf at a point, and where in it that is.
    pub(super) fn leaf_under(&self, at: Point) -> Option<(usize, Point)> {
        let y = i64::from(at.y) + self.position() - self.margin();
        let leaf = self.shown.tops.leaf_at(y);
        let start = self.shown.tops.start(leaf)?;
        // Not in the margin above the document, nor past its end.
        let is_in = (start..self.shown.tops.start(leaf + 1)?).contains(&y);
        is_in.then(|| (leaf, Point::new(at.x - px(self.margin()), px(y - start))))
    }

    fn is_text(&self, at: Point) -> bool {
        self.leaf_under(at).is_some_and(|(leaf, at)| {
            let laid = self.shown.near.get(&leaf);
            laid.is_some_and(|laid| {
                laid.selectable().any(|(_, text)| {
                    Rect::of(text.layout.size())
                        .moved(text.at.x, text.at.y)
                        .contains(at)
                })
            })
        })
    }

    pub(super) fn image_at(&self, at: Point) -> Option<ImageId> {
        let (leaf, at) = self.leaf_under(at)?;
        let mut images = self.shown.near.get(&leaf)?.images.iter();
        images
            .find(|image| image.room.contains(at))
            .map(|image| image.id)
    }

    fn code_at(&self, at: Point) -> Option<CodeBlockId> {
        self.shown
            .document
            .paints
            .get(self.leaf_under(at)?.0)?
            .code_block
    }

    // The copy button.

    /// The code block whose button is at a point.
    pub(super) fn button_at(&self, at: Point) -> Option<CodeBlockId> {
        let block = self.code_at(at)?;
        self.button(block)?.contains(at).then_some(block)
    }

    /// Where a block's button is: at its top right, or at the top of the view while that is scrolled
    /// past. `None` if it would not be seen.
    fn button(&self, block: CodeBlockId) -> Option<Rect> {
        // A host lets a page copy only by its menu and keys.
        let look = self.look.filter(|_| !self.opened.alone)?;
        let range = self.shown.code_blocks.get(&block)?;
        let first = self.shown.document.paints.get(range.start)?;
        let last = self.shown.document.paints.get(range.end.checked_sub(1)?)?;
        let above = self.margin() - self.position();
        let em = |count| look.metrics.px(count);
        let top = self.shown.tops.start(range.start)? + em(first.gap_above_em) + above;
        let bottom = self.shown.tops.start(range.end)? - em(last.gap_below_em) + above;
        let (size, inset) = (em(BUTTON_EM), em(INSET_EM));
        let y = (top.max(0) + inset).min(bottom - inset - size);
        if y < top || y + size <= 0 || y >= i64::from(self.view.h()) {
            return None;
        }
        let x = self.margin() + look.width - inset - size;
        Some(Rect::new(px(x), px(y), px(size), px(size)))
    }

    /// The middle of the first button there is, for the probe.
    pub fn first_button(&self) -> Option<Point> {
        let blocks = self
            .shown
            .code_blocks
            .keys()
            .filter_map(|&block| self.button(block));
        let first = blocks.min_by_key(|rect| rect.y())?;
        Some(Point::new(
            first.x() + first.w() / 2,
            first.y() + first.h() / 2,
        ))
    }

    pub(super) fn copy_code(&mut self, block: CodeBlockId) -> Response<News> {
        let Some(text) = copying::block_text(&self.shown.code_texts, block) else {
            return Response::none();
        };
        self.shown.copied = Some(block);
        Response::none()
            .redraw()
            .timer(COPIED, COPIED_FOR)
            .message(News::Copy(text))
    }

    pub(super) fn paint_button(&self, look: Look, painter: &mut Painter<'_>) {
        let hovered = self.shown.hover.code;
        let Some(block) = self.shown.copied.or(hovered) else {
            return;
        };
        let Some(rect) = self.button(block) else {
            return;
        };
        let colors = look.colors;
        painter.fill(rect, colors.page);
        frame(rect, colors.faint(30), painter);
        // The sign, in a square of half the button's side.
        let side = rect.w() / 2;
        let (x, y) = (rect.x() + rect.w() / 4, rect.y() + rect.h() / 4);
        if self.shown.copied == Some(block) {
            tick(
                Rect::new(x, y, side, side),
                colors.alert(AlertKind::Tip),
                painter,
            );
        } else {
            // Two sheets, one behind the other.
            let sheet = side * 2 / 3;
            let ink = colors.faint(75);
            frame(Rect::new(x + side - sheet, y, sheet, sheet), ink, painter);
            let front = Rect::new(x, y + side - sheet, sheet, sheet);
            painter.fill(front, colors.page);
            frame(front, ink, painter);
        }
    }

    // The line at the bottom.

    fn note(&self) -> Option<String> {
        let hover = &self.shown.hover;
        let document = self.document();
        // Alone, the host shows it.
        let link = hover.link.as_ref().filter(|_| !self.opened.alone);
        let of_link = link.and_then(|link| describe(link, document));
        of_link.or_else(|| self.image_note(hover.image?))
    }

    /// Why an image is not shown.
    fn image_note(&self, image: ImageId) -> Option<String> {
        let info = self.shown.gallery.table().info(image);
        let alt = info
            .map(|info| info.alt.as_str())
            .filter(|alt| !alt.is_empty());
        let alt = alt.unwrap_or("image");
        let why = match self.shown.gallery.state(image)? {
            ImageState::Ready(_) => {
                if !self.shown.made.get(&image)?.failed {
                    return None;
                }
                "too large to show at this size".to_owned()
            }
            ImageState::Waiting | ImageState::Wanted | ImageState::Loading { .. } => {
                "loading".to_owned()
            }
            ImageState::Failed(why) => why.to_string(),
            ImageState::Offline => "not fetched (--offline)".to_owned(),
            ImageState::NoSource => "nothing to load it from".to_owned(),
        };
        Some(format!("{alt}: {why}"))
    }

    pub(super) fn paint_note(&self, look: Look, painter: &mut Painter<'_>) {
        // A notice is there already.
        let Some(note) = self.note().filter(|_| self.shown.notice.is_none()) else {
            return;
        };
        // An address may be a megabyte, and only so much of it can be seen.
        let note: String = note.chars().take(MOST_NOTED).collect();
        let text = RichText::new(note.replace('\n', " "), look.caption(), look.colors.ink);
        let layout = painter.measure().lay_out(&text, None);
        let pad = px(look.metrics.px(0.4));
        let size = Size::new(
            (layout.size().w() + 2 * pad).min(self.view.w()),
            layout.size().h() + pad,
        );
        let rect = Rect::new(0, self.view.h() - size.h(), size.w(), size.h());
        painter.fill(rect, look.colors.page);
        frame(rect, look.colors.faint(30), painter);
        painter.clipped(rect, |painter| {
            painter.layout(Point::new(pad, rect.y() + pad / 2), &layout);
        });
    }

    // The menu.

    /// What the menu offers at a point: what is selected, then what is there.
    pub fn choices(&self, at: Point) -> Vec<Choice> {
        let document = self.document();
        let selected = self.selected_text().map(|text| Choice {
            label: COPY_SELECTED,
            text,
        });
        let there = self.leaf_under(at).map(|(leaf, local)| {
            let image = self.image_at(at);
            let info = image.and_then(|image| self.shown.gallery.table().info(image));
            let source = info.and_then(|info| info.source.as_ref());
            let link = match self.hit(at) {
                // Alone, the host offers it itself.
                Some(Hit::Link(target)) if !self.opened.alone => {
                    link_address(&target, document, &self.shown.anchors)
                }
                Some(_) | None => None,
            };
            let under = Under {
                point: self.point_in(leaf, local),
                link,
                image: source.map(|source| image_address(source, document)),
            };
            copying::choices(
                &self.shown.document.paints,
                leaf,
                &under,
                &self.shown.code_texts,
            )
        });
        selected
            .into_iter()
            .chain(there.unwrap_or_default())
            .collect()
    }

    /// Where a point falls in a leaf's text.
    fn point_in(&self, leaf: usize, at: Point) -> TextPoint {
        let Some(laid) = self.shown.near.get(&leaf) else {
            return TextPoint::default();
        };
        let byte = laid.selectable().find_map(|(cell, text)| {
            let local = seen_from(at, text.at);
            Some((cell, text.layout.index_at(local)?))
        });
        // Beside a cell's text, the row is still the nearest one.
        let cell = byte.map_or_else(
            || laid.nearest(at).and_then(|(cell, _)| cell),
            |(cell, _)| cell,
        );
        TextPoint {
            row: cell.map(|(row, _)| row),
            cell: cell.map(|(_, column)| column),
            byte: byte.map(|(_, byte)| byte),
        }
    }
}

/// The outline of a rectangle, a pixel wide.
pub(super) fn frame(rect: Rect, color: Color, painter: &mut Painter<'_>) {
    let (x, y, w, h) = (rect.x(), rect.y(), rect.w(), rect.h());
    for edge in [
        Rect::new(x, y, w, 1),
        Rect::new(x, y + h - 1, w, 1),
        Rect::new(x, y, 1, h),
        Rect::new(x + w - 1, y, 1, h),
    ] {
        painter.fill(edge, color);
    }
}

/// A tick, two pixels thick: down a third of the way, then up.
fn tick(rect: Rect, color: Color, painter: &mut Painter<'_>) {
    let turn = rect.w() / 3;
    for step in 0..rect.w() {
        let down = if step < turn { step } else { 2 * turn - step };
        let y = rect.y() + rect.h() / 2 + down;
        painter.fill(Rect::new(rect.x() + step, y, 2, 2), color);
    }
}

/// Where a link leads, when that is not in this document. A relative path is shown as a click
/// resolves it.
fn describe(target: &Target, document: Option<&Path>) -> Option<String> {
    match target {
        Target::Leaf(_) => None,
        Target::Missing(name) => Some(format!("#{name} (not in this document)")),
        Target::Uri(uri) => Some(uri.clone()),
        Target::Relative { path, fragment } => {
            let is_repository = |folder: &Path| folder.join(".git").exists();
            let opening = links::resolve(document?, path, fragment.as_deref(), &is_repository);
            let (Opening::Viewer { path, .. } | Opening::System(path)) = opening;
            let path = path.display();
            Some(match fragment {
                Some(fragment) => format!("{path}#{fragment}"),
                None => path.to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_described_by_where_it_leads() {
        let document = Some(Path::new("/x/a.md"));
        let relative = |fragment: Option<&str>| Target::Relative {
            path: "b.md".to_owned(),
            fragment: fragment.map(str::to_owned),
        };
        let uri = Target::Uri("https://x.org/".to_owned());
        assert_eq!(describe(&uri, None), Some("https://x.org/".to_owned()));
        assert_eq!(
            describe(&relative(None), document),
            Some("/x/b.md".to_owned())
        );
        assert_eq!(
            describe(&relative(Some("use")), document),
            Some("/x/b.md#use".to_owned())
        );
        let missing = Target::Missing("no".to_owned());
        assert_eq!(
            describe(&missing, document),
            Some("#no (not in this document)".to_owned())
        );
    }
}

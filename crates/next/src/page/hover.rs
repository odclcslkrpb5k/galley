//! What shows while the pointer is over something: a code block's copy button, and at the bottom
//! where a link leads or why an image is missing. And the menu of the right button.
//!
//! The toolkit tells a view of no movement without a button (stage 3 asked for it), but it asks for
//! the pointer's shape at each: `pointer` notes what is there, and sends a message if that changed.
//! Leaving is not told at all, so while something shows, a timer looks whether the pointer is still
//! there.

use std::path::Path;
use std::time::Duration;

use galley_core::model::AlertKind;
use galley_core::units::{CodeBlockId, ImageId};
use galley_view::copying::{self, Choice, TextPoint, Under, image_address, link_address};
use galley_view::images::ImageState;
use galley_view::links::{self, Opening};
use galley_view::paint::Target;
use paranoid_ui::{Color, Context, Painter, Point, Pointer, Rect, Response, RichText, Size};

use super::{COPIED, HOVER, Hit, Look, Page};
use crate::Message;
use crate::typeset::px;

/// The copy button's size and its distance from the block's edges, in em, as in the GTK version.
const BUTTON_EM: f64 = 1.6;
const INSET_EM: f64 = 0.3;
/// How long the button shows a tick.
const COPIED_FOR: Duration = Duration::from_millis(1500);
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// The menu's item for what is selected.
pub(crate) const COPY_SELECTED: &str = "Copy";

/// What the pointer is over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Hover {
    code: Option<CodeBlockId>,
    link: Option<Target>,
    image: Option<ImageId>,
}

impl Page {
    /// Notes what is under the pointer, and says what it looks like there.
    pub(super) fn look_at(&self, at: Point) -> Pointer {
        let hit = self.hit(at);
        let inside = Rect::of(self.view).contains(at);
        let hover = Hover {
            code: self.code_at(at).filter(|_| inside),
            link: match &hit {
                Some(Hit::Link(target)) => Some(target.clone()),
                Some(Hit::Copy(_) | Hit::Summary(_)) | None => None,
            },
            image: self.image_at(at),
        };
        let has_changed = *self.hover.borrow() != hover;
        if has_changed {
            *self.hover.borrow_mut() = hover;
            // If the program has ended, nothing is to be shown.
            drop(self.proxy.send(Message::Hovered));
        }
        if hit.is_some() {
            Pointer::Link
        } else if self.is_text(at) {
            Pointer::Text
        } else {
            Pointer::Arrow
        }
    }

    /// The pointer came over something else.
    pub(crate) fn hovered(&self) -> Response<Message> {
        let response = Response::none().redraw();
        if *self.hover.borrow() == Hover::default() {
            response
        } else {
            response.timer(HOVER, LOOK_EVERY)
        }
    }

    /// Looks whether the pointer is still in the view.
    pub(super) fn look_again(&self, cx: &Context<'_>) -> Response<Message> {
        if cx.pointer.is_some() {
            return Response::none().timer(HOVER, LOOK_EVERY);
        }
        self.hover.take();
        Response::none().redraw()
    }

    /// The leaf at a point, and where in it that is.
    pub(super) fn leaf_under(&self, at: Point) -> Option<(usize, Point)> {
        let y = i64::from(at.y) + self.position() - self.margin();
        let leaf = self.tops.leaf_at(y);
        let start = self.tops.start(leaf)?;
        // Not in the margin above the document, nor past its end.
        let is_in = (start..self.tops.start(leaf + 1)?).contains(&y);
        is_in.then(|| (leaf, Point::new(at.x - px(self.margin()), px(y - start))))
    }

    fn is_text(&self, at: Point) -> bool {
        self.leaf_under(at).is_some_and(|(leaf, at)| {
            let laid = self.near.get(&leaf);
            laid.is_some_and(|laid| {
                laid.selectable().any(|(_, text)| {
                    Rect::of(text.layout.size())
                        .moved(text.at.x, text.at.y)
                        .contains(at)
                })
            })
        })
    }

    fn image_at(&self, at: Point) -> Option<ImageId> {
        let (leaf, at) = self.leaf_under(at)?;
        let mut images = self.near.get(&leaf)?.images.iter();
        images
            .find(|image| image.room.contains(at))
            .map(|image| image.id)
    }

    fn code_at(&self, at: Point) -> Option<CodeBlockId> {
        self.document.paints.get(self.leaf_under(at)?.0)?.code_block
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
        let look = self.look?;
        let range = self.code_blocks.get(&block)?;
        let first = self.document.paints.get(range.start)?;
        let last = self.document.paints.get(range.end.checked_sub(1)?)?;
        let above = self.margin() - self.position();
        let em = |count| look.metrics.px(count);
        let top = self.tops.start(range.start)? + em(first.gap_above_em) + above;
        let bottom = self.tops.start(range.end)? - em(last.gap_below_em) + above;
        let (size, inset) = (em(BUTTON_EM), em(INSET_EM));
        let y = (top.max(0) + inset).min(bottom - inset - size);
        if y < top || y + size <= 0 || y >= i64::from(self.view.h()) {
            return None;
        }
        let x = self.margin() + look.width - inset - size;
        Some(Rect::new(px(x), px(y), px(size), px(size)))
    }

    /// The middle of the first button there is, for the probe.
    pub(crate) fn first_button(&self) -> Option<Point> {
        let blocks = self
            .code_blocks
            .keys()
            .filter_map(|&block| self.button(block));
        let first = blocks.min_by_key(|rect| rect.y())?;
        Some(Point::new(
            first.x() + first.w() / 2,
            first.y() + first.h() / 2,
        ))
    }

    pub(super) fn copy_code(&mut self, block: CodeBlockId) -> Response<Message> {
        let Some(text) = copying::block_text(&self.code_texts, block) else {
            return Response::none();
        };
        self.copied = Some(block);
        Response::none()
            .redraw()
            .timer(COPIED, COPIED_FOR)
            .message(Message::Copy(text))
    }

    pub(super) fn paint_button(&self, look: Look, painter: &mut Painter<'_>) {
        let hovered = self.hover.borrow().code;
        let Some(block) = self.copied.or(hovered) else {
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
        if self.copied == Some(block) {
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
        let hover = self.hover.borrow();
        let document = self.opened.path.as_deref();
        let of_link = hover
            .link
            .as_ref()
            .and_then(|link| describe(link, document));
        of_link.or_else(|| self.image_note(hover.image?))
    }

    /// Why an image is not shown.
    fn image_note(&self, image: ImageId) -> Option<String> {
        let info = self.gallery.table().info(image);
        let alt = info
            .map(|info| info.alt.as_str())
            .filter(|alt| !alt.is_empty());
        let alt = alt.unwrap_or("image");
        let why = match self.gallery.state(image)? {
            ImageState::Ready(_) => return None,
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
        let Some(note) = self.note().filter(|_| self.notice.is_none()) else {
            return;
        };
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
    pub(crate) fn choices(&self, at: Point) -> Vec<Choice> {
        let document = self.opened.path.as_deref();
        let selected = self.selected_text().map(|text| Choice {
            label: COPY_SELECTED,
            text,
        });
        let there = self.leaf_under(at).map(|(leaf, local)| {
            let image = self.image_at(at);
            let info = image.and_then(|image| self.gallery.table().info(image));
            let source = info.and_then(|info| info.source.as_ref());
            let link = match self.hit(at) {
                Some(Hit::Link(target)) => link_address(&target, document, &self.anchors),
                Some(Hit::Copy(_) | Hit::Summary(_)) | None => None,
            };
            let under = Under {
                point: self.point_in(leaf, local),
                link,
                image: source.map(|source| image_address(source, document)),
            };
            copying::choices(&self.document.paints, leaf, &under, &self.code_texts)
        });
        selected
            .into_iter()
            .chain(there.unwrap_or_default())
            .collect()
    }

    /// Where a point falls in a leaf's text.
    fn point_in(&self, leaf: usize, at: Point) -> TextPoint {
        let Some(laid) = self.near.get(&leaf) else {
            return TextPoint::default();
        };
        let byte = laid.selectable().find_map(|(cell, text)| {
            let local = Point::new(at.x - text.at.x, at.y - text.at.y);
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

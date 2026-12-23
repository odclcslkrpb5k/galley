//! Selecting text with the mouse, and copying it. A selection is two places in the text and nothing
//! else, so it stays where it is when the page is scrolled, zoomed or laid out again.

use std::time::Duration;

use galley_view::copying::{self, Place};
use paranoid_ui::{Context, Image, Modifiers, Painter, Point, Rect, Response, Size};

use super::{Page, SCROLL};
use crate::Message;
use crate::colors::Colors;
use crate::typeset::{Laid, moved};

/// While the pointer is held above or below the view, it scrolls this often.
const SCROLL_EVERY: Duration = Duration::from_millis(16);
/// How opaque the colour over selected text is, out of 255.
const OPACITY: u8 = 90;
/// The side of the picture it is painted with, over and over.
const TILE: i32 = 64;

/// What a press began.
#[derive(Debug)]
pub(super) struct Dragging {
    /// Where the button went down.
    at: Point,
    /// What was selected then: a place, a word or a whole text. It stays selected.
    first: (Place, Place),
    count: u8,
}

#[derive(Debug, Default)]
pub(super) struct Selecting {
    selected: Option<(Place, Place)>,
    dragging: Option<Dragging>,
    /// What was last pressed on without Shift: a click with it selects from there.
    anchor: Option<(Place, Place)>,
}

/// The picture that tints selected text: painted over it, so that it also shows on code's
/// background and on images.
pub(super) fn tint(colors: Colors) -> Option<Image> {
    let [red, green, blue] = colors.selection();
    let count = usize::try_from(TILE * TILE).unwrap_or(0);
    Image::new(
        Size::new(TILE, TILE),
        vec![[red, green, blue, OPACITY]; count],
    )
}

impl Page {
    /// The place in the text nearest to a point of the view.
    fn place_at(&self, at: Point) -> Option<Place> {
        let y = i64::from(at.y.clamp(0, self.view.h() - 1)) + self.position() - self.margin();
        let sight = self.in_sight();
        let (first, last) = (*sight.first()?, *sight.last()?);
        let mut leaf = self.shown.tops.leaf_at(y).clamp(first, last);
        // A closed leaf has no text to point at: the one before it has.
        while leaf > first && !self.shown.near.contains_key(&leaf) {
            leaf -= 1;
        }
        let laid = self.shown.near.get(&leaf)?;
        let top = self.shown.tops.start(leaf)?;
        let local = Point::new(
            at.x - crate::typeset::px(self.margin()),
            crate::typeset::px(y - top),
        );
        let (cell, byte) = laid.nearest(local).unwrap_or((None, 0));
        Some(Place {
            paint: leaf,
            cell,
            byte,
        })
    }

    /// What a press selects around a place: nothing yet, a word, or all of the text it is in.
    fn around(&self, place: Place, count: u8) -> (Place, Place) {
        let text = self
            .shown
            .near
            .get(&place.paint)
            .and_then(|laid| laid.text_in(place.cell));
        let range = match (count, text) {
            (0 | 1, _) | (_, None) => place.byte..place.byte,
            (2, Some(text)) => text.layout.word_at(place.byte),
            (_, Some(text)) => 0..text.layout.text().len(),
        };
        (
            Place {
                byte: range.start,
                ..place
            },
            Place {
                byte: range.end,
                ..place
            },
        )
    }

    pub(super) fn press_text(
        &mut self,
        at: Point,
        held: Modifiers,
        count: u8,
    ) -> Response<Message> {
        let Some(place) = self.place_at(at) else {
            return Response::none();
        };
        let before = self.shown.selecting.selected;
        // Shift goes on from what was last pressed on without it.
        let anchor = self
            .shown
            .selecting
            .anchor
            .or(before.map(|(from, _)| (from, from)));
        let first = anchor
            .filter(|_| held.shift)
            .unwrap_or_else(|| self.around(place, count));
        self.shown.selecting.anchor = Some(first);
        self.shown.selecting.dragging = Some(Dragging {
            at,
            first,
            count: if held.shift { 1 } else { count },
        });
        self.select(if held.shift {
            join(first, place)
        } else {
            first
        });
        if before.is_some() || self.shown.selecting.selected.is_some() {
            Response::none().redraw()
        } else {
            Response::none()
        }
    }

    fn select(&mut self, (from, to): (Place, Place)) {
        self.shown.selecting.selected = (from < to).then_some((from, to));
    }

    /// The pointer moved with the button down.
    pub(super) fn drag_text(&mut self, cx: &Context<'_>, at: Point) -> Response<Message> {
        let Some(dragging) = &self.shown.selecting.dragging else {
            return Response::none();
        };
        let (from, first, count) = (dragging.at, dragging.first, dragging.count);
        if self.shown.pressed.is_some() {
            // A click on a link whose hand trembles stays one.
            let (x, y) = ((at.x - from.x).abs(), (at.y - from.y).abs());
            if x.max(y) <= cx.drag_threshold {
                return Response::none();
            }
            self.shown.pressed = None;
        }
        let Some(place) = self.place_at(at) else {
            return Response::none();
        };
        let (from, to) = self.around(place, count);
        let (from, to) = (from.min(first.0), to.max(first.1));
        let before = self.shown.selecting.selected;
        self.select((from, to));
        let response = if self.shown.selecting.selected == before {
            Response::none()
        } else {
            Response::none().redraw()
        };
        if (0..self.view.h()).contains(&at.y) {
            response.stop_timer(SCROLL)
        } else {
            response.timer(SCROLL, SCROLL_EVERY)
        }
    }

    /// The pointer is still held above or below the view.
    pub(super) fn drag_on(&mut self, cx: &Context<'_>) -> Response<Message> {
        let Some(at) = cx
            .pointer
            .filter(|_| self.shown.selecting.dragging.is_some())
        else {
            return Response::none();
        };
        let beyond = at.y - at.y.clamp(0, self.view.h() - 1);
        if beyond == 0 {
            return Response::none();
        }
        // The further away, the faster. It is laid out before the next step.
        let step = beyond.signum() * (beyond.abs().min(120) + 1) / 2;
        self.go_to(self.position() + i64::from(step));
        // Whatever that selects: the leaf come into sight may not be laid out yet.
        self.drag_text(cx, at).layout().timer(SCROLL, SCROLL_EVERY)
    }

    /// The button came up. What is selected can be pasted with the middle button.
    pub(super) fn release_text(&mut self) -> Response<Message> {
        if self.shown.selecting.dragging.take().is_none() {
            return Response::none();
        }
        let response = Response::none().stop_timer(SCROLL);
        match self.selected_text() {
            Some(text) => response.message(Message::Selected(text)),
            None => response,
        }
    }

    pub(super) fn cancel_drag(&mut self) {
        self.shown.selecting.dragging = None;
    }

    /// Takes the selection away. Returns whether there was one.
    pub(crate) fn unselect(&mut self) -> bool {
        self.shown.selecting.selected.take().is_some()
    }

    pub(super) fn select_all(&mut self) -> Response<Message> {
        self.select((Place::START, Place::END));
        Response::none().redraw()
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let (from, to) = self.shown.selecting.selected?;
        let shown = |leaf| self.is_shown(leaf);
        let text = copying::selected_text(&self.shown.document.paints, from, to, &shown);
        (!text.is_empty()).then_some(text)
    }

    /// Tints what is selected of a leaf, which is painted at `at`.
    pub(super) fn paint_selection(
        &self,
        leaf: usize,
        laid: &Laid,
        at: Point,
        painter: &mut Painter<'_>,
    ) {
        let (Some((from, to)), Some(tint)) = (self.shown.selecting.selected, &self.tint) else {
            return;
        };
        if leaf < from.paint || leaf > to.paint {
            return;
        }
        let exposed = painter.exposed();
        for (cell, text) in laid.selectable() {
            let length = text.layout.text().len();
            let Some(bytes) = Place::range_in(from, to, leaf, cell, length) else {
                continue;
            };
            for rect in text.layout.rects(&bytes) {
                let place = moved(at, text.at);
                let rect = rect.moved(place.x, place.y).intersect(exposed);
                tile(rect, tint, painter);
            }
        }
    }
}

fn join((from, to): (Place, Place), place: Place) -> (Place, Place) {
    (from.min(place), to.max(place))
}

/// Fills a rectangle with a picture put side by side.
fn tile(rect: Rect, image: &Image, painter: &mut Painter<'_>) {
    let step = usize::try_from(TILE).unwrap_or(1);
    painter.clipped(rect, |painter| {
        for y in (rect.y()..rect.bottom()).step_by(step) {
            for x in (rect.x()..rect.x() + rect.w()).step_by(step) {
                painter.image(Point::new(x, y), image);
            }
        }
    });
}

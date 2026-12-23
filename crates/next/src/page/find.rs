//! Finding: which matches there are, which is the current one, and bringing it into view. The bar
//! itself is made of the toolkit's widgets, in `main`.

use galley_view::finding::{self, Found, Index, Marks};
use galley_view::paint::{AttrKind, TextAttr};
use paranoid_ui::{Measure, Response};

use super::{Look, Page};
use crate::Message;
use crate::typeset::Laid;

/// A match is scrolled to unless it is between these parts of the view's height; then it goes to
/// `SCROLL_TO`. The GTK version's.
const SHOWN: (i64, i64) = (15, 85);
const SCROLL_TO: i64 = 33;

#[derive(Debug, Default)]
pub(super) struct Finding {
    is_open: bool,
    query: String,
    /// The document's text, folded: made at the first search, dropped with the document.
    index: Option<Index>,
    found: Vec<Found>,
    current: Option<usize>,
    /// Where a new query looks from.
    origin: usize,
    marks: Marks,
    /// The current match is to be brought into view at the next layout.
    is_awaited: bool,
}

impl Page {
    pub(crate) fn is_finding(&self) -> bool {
        self.finding.is_open
    }

    /// Opens the search from the top of the view on, with the query it had.
    pub(crate) fn open_find(&mut self) -> Response<Message> {
        if self.finding.is_open {
            return Response::none();
        }
        self.finding.is_open = true;
        self.finding.origin = self.top_leaf();
        self.search(true)
    }

    pub(crate) fn close_find(&mut self) -> Response<Message> {
        self.finding.is_open = false;
        self.finding.index = None;
        self.search(false)
    }

    pub(crate) fn find(&mut self, query: String) -> Response<Message> {
        self.finding.query = query;
        self.search(true)
    }

    /// The next match, or with -1 the one before.
    pub(crate) fn find_step(&mut self, step: isize) -> Response<Message> {
        let finding = &mut self.finding;
        finding.current = finding::stepped(finding.found.len(), finding.current, step);
        if let Some(at) = finding
            .current
            .and_then(|current| finding.found.get(current))
        {
            finding.origin = at.paint;
        }
        self.show_matches(true)
    }

    /// What the bar says: "3 of 17". Nothing while it is closed.
    pub(crate) fn found(&self) -> String {
        let finding = &self.finding;
        match (finding.current, finding.found.len()) {
            _ if finding.query.is_empty() || !finding.is_open => String::new(),
            (Some(current), all) => format!("{} of {all}", current + 1),
            (None, _) => "No matches".to_owned(),
        }
    }

    /// Looks through a new document, from the top of the view, which stays where it is.
    pub(super) fn find_again(&mut self) {
        self.finding.index = None;
        self.finding.origin = self.shown.place.0;
        // No layout is asked for: the document's first is still to come.
        drop(self.search(false));
    }

    fn search(&mut self, scroll: bool) -> Response<Message> {
        let finding = &mut self.finding;
        finding.found = if finding.is_open && !finding.query.is_empty() {
            let index = finding
                .index
                .get_or_insert_with(|| Index::new(&self.shown.document.paints));
            index.search(&finding.query)
        } else {
            Vec::new()
        };
        finding.current = finding::first_from(&finding.found, finding.origin);
        self.show_matches(scroll)
    }

    fn show_matches(&mut self, scroll: bool) -> Response<Message> {
        let marks = finding::marks(&self.finding.found, self.finding.current);
        for leaf in finding::changed(&self.finding.marks, &marks) {
            self.shown.near.remove(&leaf);
        }
        self.finding.marks = marks;
        if scroll && let Some(leaf) = self.current_match().map(|found| found.paint) {
            self.open_around(leaf);
            self.finding.is_awaited = true;
        }
        Response::none().layout()
    }

    fn current_match(&self) -> Option<&Found> {
        self.finding.found.get(self.finding.current?)
    }

    /// Brings the current match into view, if a search has just found it.
    pub(super) fn reveal_match(&mut self, look: Look, text: &mut Measure<'_>) {
        if !std::mem::take(&mut self.finding.is_awaited) {
            return;
        }
        let Some(leaf) = self.current_match().map(|found| found.paint) else {
            return;
        };
        if self.lay_leaf(leaf, look, text) {
            self.stack();
        }
        let Some((down, high)) = self
            .shown
            .near
            .get(&leaf)
            .and_then(|laid| self.match_in(laid))
        else {
            return;
        };
        let Some(start) = self.shown.tops.start(leaf) else {
            return;
        };
        let y = start + self.margin() + down;
        let page = i64::from(self.view.h());
        let (top, bottom) = (y - self.position(), y + high - self.position());
        if top * 100 < page * SHOWN.0 || bottom * 100 > page * SHOWN.1 {
            self.go_to(y - page * SCROLL_TO / 100);
        }
    }

    /// How far down in its leaf the current match is, and how high.
    fn match_in(&self, laid: &Laid) -> Option<(i64, i64)> {
        let found = self.current_match()?;
        let text = laid.text_in(found.row.zip(found.cell))?;
        let rect = text.layout.rects(&found.range).into_iter().next()?;
        Some((i64::from(text.at.y + rect.y()), rect.h().into()))
    }

    /// The marks of a leaf without cells, to be laid out last: over the colours of code.
    pub(super) fn marks_in(&self, leaf: usize) -> Vec<TextAttr> {
        let marks = self.finding.marks.get(&leaf).map_or(&[][..], Vec::as_slice);
        let own = marks.iter().filter(|mark| mark.cell.is_none());
        own.map(|mark| TextAttr {
            start: mark.range.start,
            end: mark.range.end,
            kind: if mark.current {
                AttrKind::FoundCurrent
            } else {
                AttrKind::Found
            },
        })
        .collect()
    }

    /// The table piece `leaf` with the marks in its cells, if there are any.
    pub(super) fn marked_table(&self, leaf: usize) -> Option<galley_view::paint::LeafPaint> {
        let marks = self.finding.marks.get(&leaf)?;
        let paint = self.shown.document.paints.get(leaf)?;
        paint.table.as_ref()?;
        Some(finding::marked(paint, marks))
    }
}

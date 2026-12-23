//! The find bar (docs/plan.md §4.5 "Find"). Ctrl+F opens it at the view's top right; typing
//! finds as it goes, Return and Shift+Return (F3, Ctrl+G) step through the matches, Escape
//! closes it. Drawn by the view like the copy menu: a theme's entry style is not ours to rely
//! on. Typing goes through an input method, so composed and dead-key characters work.
//! `finding.rs` finds and marks; this reads the keys, draws the bar and scrolls to the match.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use super::{DocumentView, KEY_SCROLL_BUDGET};
use crate::render::text::{Content, Palette};
use crate::units;
use galley_view::finding::{self, Found, Index};

/// Space inside the bar and between its query and count, in em.
const PAD_X_EM: f64 = 0.7;
const PAD_Y_EM: f64 = 0.4;
const GAP_EM: f64 = 1.0;
const RADIUS_EM: f64 = 0.4;
/// Its distance from the view's top and right edges (clear of the scroll indicator), in em.
const TOP_EM: f64 = 0.6;
const RIGHT_EM: f64 = 1.2;
/// Its narrowest and widest, in em; a longer query scrolls inside it.
const MIN_WIDTH_EM: f64 = 18.0;
const MAX_WIDTH_EM: f64 = 32.0;
/// A match is scrolled to unless it is between these fractions of the view's height (the top
/// one clear of the bar); then it goes to `SCROLL_TO`.
const SHOWN_FROM: f64 = 0.15;
const SHOWN_TO: f64 = 0.85;
const SCROLL_TO: f64 = 1.0 / 3.0;
/// Scrolling lays out where it lands, which can move the match: it is placed again, this many
/// times at most.
const REVEAL_TRIES: usize = 3;

/// The view's finding state.
#[derive(Debug, Default)]
pub(in crate::document_view) struct Finding {
    open: bool,
    /// The open bar's text.
    bar: Option<Bar>,
    /// The query, kept when the bar closes for the next Ctrl+F.
    query: String,
    /// What the input method is composing, shown after the query.
    preedit: String,
    /// The whole query is selected: typing replaces it.
    selected: bool,
    /// The document's text, folded; built at the first search, dropped with the document.
    index: Option<Index>,
    found: Vec<Found>,
    current: Option<usize>,
    /// Where a new query looks from: the paint at the top when the bar opened, or the current
    /// match's.
    origin: usize,
    /// The input method that types into the bar, given to the view's key controller while the
    /// bar is open (closed, a key like space is the view's own).
    im: Option<gtk::IMMulticontext>,
    pub(super) keys: Option<gtk::EventControllerKey>,
}

/// The open bar's text, laid out when it changes (never in a frame).
#[derive(Debug)]
struct Bar {
    text: pango::Layout,
    /// "3 of 17", "No matches", or nothing before anything is typed.
    count: pango::Layout,
    /// `text` is the placeholder: nothing typed yet.
    empty: bool,
    no_matches: bool,
}

/// Where the bar and its parts are, in the view.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    bounds: graphene::Rect,
    /// The query's visible part: its left edge and width; and where the query's text starts
    /// (left of the field when it is too long, so its end shows).
    field: (f32, f32),
    text_x: f32,
    count_x: f32,
    text_y: f32,
    radius: f32,
}

impl Place {
    /// A bar holding a query `text` wide (pixels) and a count `count` wide, its text `height`
    /// high, in a view `view_width` wide.
    fn arranged(text: f32, count: f32, height: f32, em: f64, view_width: f64) -> Self {
        let px = |em_count: f64| units::to_f32(em * em_count);
        let (pad_x, pad_y, gap) = (px(PAD_X_EM), px(PAD_Y_EM), px(GAP_EM));
        let gap = if count > 0.0 { gap } else { 0.0 };
        // The caret, after the text.
        let text = text + 1.0;
        let room = units::to_f32(view_width) - px(TOP_EM) - px(RIGHT_EM);
        let width = (text + gap + count + 2.0 * pad_x)
            .max(px(MIN_WIDTH_EM))
            .min(px(MAX_WIDTH_EM))
            .min(room)
            .max(0.0);
        let left = units::to_f32(view_width) - px(RIGHT_EM) - width;
        let field_width = (width - 2.0 * pad_x - gap - count).max(0.0);
        let field_x = left + pad_x;
        Self {
            bounds: graphene::Rect::new(left, px(TOP_EM), width, height + 2.0 * pad_y),
            field: (field_x, field_width),
            text_x: field_x + (field_width - text).min(0.0),
            count_x: left + width - pad_x - count,
            text_y: px(TOP_EM) + pad_y,
            radius: px(RADIUS_EM),
        }
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        self.bounds
            .contains_point(&graphene::Point::new(units::to_f32(x), units::to_f32(y)))
    }
}

impl DocumentView {
    /// Ctrl+F: opens the bar with the last query selected (typing replaces it), and shows its
    /// matches; on an open bar, selects the query.
    pub(in crate::document_view) fn find(&self) {
        if self.find_open() {
            let mut finding = self.finding.borrow_mut();
            finding.selected = !finding.query.is_empty();
            drop(finding);
            self.update_bar();
            return;
        }
        let origin = self.top_paint();
        let im = self
            .finding
            .borrow()
            .im
            .clone()
            .unwrap_or_else(|| self.input_method());
        {
            let mut finding = self.finding.borrow_mut();
            finding.open = true;
            finding.origin = origin;
            finding.selected = !finding.query.is_empty();
            if let Some(keys) = finding.keys.as_ref() {
                keys.set_im_context(Some(&im));
            }
            finding.im = Some(im.clone());
        }
        im.focus_in();
        self.search(true);
    }

    /// The input method that types into the bar.
    fn input_method(&self) -> gtk::IMMulticontext {
        let im = gtk::IMMulticontext::new();
        im.set_client_widget(Some(&*self.obj()));
        im.connect_commit(glib::clone!(
            #[weak(rename_to = view)]
            self.obj(),
            move |_im, text| view.imp().find_typed(text)
        ));
        im.connect_preedit_changed(glib::clone!(
            #[weak(rename_to = view)]
            self.obj(),
            move |im| {
                let (preedit, _attrs, _cursor) = im.preedit_string();
                view.imp().finding.borrow_mut().preedit = preedit.to_string();
                view.imp().update_bar();
            }
        ));
        im
    }

    pub(in crate::document_view) fn find_open(&self) -> bool {
        self.finding.borrow().open
    }

    /// Escape: closes the bar and takes its marks away; the query is kept.
    pub(in crate::document_view) fn close_find(&self) {
        let im = {
            let mut finding = self.finding.borrow_mut();
            if !std::mem::take(&mut finding.open) {
                return;
            }
            finding.bar = None;
            if let Some(keys) = finding.keys.as_ref() {
                keys.set_im_context(None::<&gtk::IMContext>);
            }
            finding.preedit.clear();
            finding.found.clear();
            finding.current = None;
            finding.im.clone()
        };
        if let Some(im) = im {
            im.reset();
            im.focus_out();
        }
        self.update_marks();
        self.obj().queue_draw();
    }

    /// F3, Ctrl+G, Return: the next match (`step` 1) or the previous (-1). On a closed bar,
    /// opens it, at the first match from the view.
    pub(in crate::document_view) fn find_step(&self, step: isize) {
        if !self.find_open() {
            self.find();
            return;
        }
        {
            let mut finding = self.finding.borrow_mut();
            let count = finding.found.len();
            finding.current = finding::stepped(count, finding.current, step);
            if let Some(at) = finding.current.and_then(|index| finding.found.get(index)) {
                finding.origin = at.paint;
            }
        }
        self.update_marks();
        self.update_bar();
        self.reveal_match();
    }

    /// Text the input method (or a paste) typed into the bar.
    fn find_typed(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        {
            let mut finding = self.finding.borrow_mut();
            if !finding.open {
                return;
            }
            if std::mem::take(&mut finding.selected) {
                finding.query.clear();
            }
            finding.query.push_str(text);
        }
        self.search(true);
    }

    /// A key while the bar is open (printable ones went to the input method): Return steps,
    /// Backspace and Ctrl+Backspace delete, Ctrl+V pastes, Ctrl+A selects, Escape closes. `None`
    /// for any other key, or no bar.
    pub(in crate::document_view) fn find_key(
        &self,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> Option<glib::Propagation> {
        if !self.find_open() {
            return None;
        }
        let modifiers = modifiers
            & (gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::SHIFT_MASK
                | gdk::ModifierType::ALT_MASK);
        let control = modifiers == gdk::ModifierType::CONTROL_MASK;
        let shift = modifiers == gdk::ModifierType::SHIFT_MASK;
        let plain = modifiers.is_empty();
        match key {
            gdk::Key::Escape => self.close_find(),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter if plain => {
                self.find_step(1);
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter if shift => {
                self.find_step(-1);
            }
            gdk::Key::BackSpace if plain || control => {
                self.edit_query(|query, selected| {
                    if selected {
                        String::new()
                    } else if control {
                        finding::without_last_word(query)
                    } else {
                        finding::without_last_char(query)
                    }
                });
            }
            gdk::Key::v | gdk::Key::V if control => self.paste_query(),
            gdk::Key::a | gdk::Key::A if control => {
                let mut finding = self.finding.borrow_mut();
                finding.selected = !finding.query.is_empty();
                drop(finding);
                self.update_bar();
            }
            _ => return None,
        }
        Some(glib::Propagation::Stop)
    }

    /// Changes the query by `edit` (given it and whether it is selected), and finds again.
    fn edit_query(&self, edit: impl FnOnce(&str, bool) -> String) {
        {
            let mut finding = self.finding.borrow_mut();
            let selected = std::mem::take(&mut finding.selected);
            finding.query = edit(&finding.query, selected);
        }
        self.search(true);
    }

    /// Ctrl+V: the clipboard's first line, typed into the bar.
    fn paste_query(&self) {
        self.obj().clipboard().read_text_async(
            gtk::gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = view)]
                self.obj(),
                move |text| {
                    if let Ok(Some(text)) = text {
                        view.imp().find_typed(finding::pasted(&text));
                    }
                }
            ),
        );
    }

    /// The paint at the top of the view.
    fn top_paint(&self) -> usize {
        let top = self.viewport().map_or(0, |(top, _page)| top);
        self.document
            .borrow()
            .as_ref()
            .and_then(|doc| doc.positions.anchor(top - doc.margin()))
            .unwrap_or(0)
    }

    /// Finds the query; the current match is the first from where the search started.
    /// `scroll`: and shows it.
    fn search(&self, scroll: bool) {
        {
            let document = self.document.borrow();
            let mut finding = self.finding.borrow_mut();
            let finding = &mut *finding;
            finding.found = match document.as_ref() {
                Some(doc) if finding.open => finding
                    .index
                    .get_or_insert_with(|| Index::new(&doc.paints))
                    .search(&finding.query),
                _ => Vec::new(),
            };
            finding.current = finding::first_from(&finding.found, finding.origin);
        }
        self.update_marks();
        self.update_bar();
        if scroll {
            self.reveal_match();
        }
        self.obj().queue_draw();
    }

    /// A new document (a reload, or another file): an open bar finds its query in it, from
    /// the top of the view, without moving it.
    pub(in crate::document_view) fn find_again(&self) {
        {
            let mut finding = self.finding.borrow_mut();
            finding.index = None;
            finding.found.clear();
            finding.current = None;
            if !finding.open {
                return;
            }
        }
        let origin = self.top_paint();
        self.finding.borrow_mut().origin = origin;
        self.search(false);
    }

    /// Gives the paints their matches' marks; those whose marks changed are drawn again, now
    /// if near the view.
    fn update_marks(&self) {
        let changed = {
            let finding = self.finding.borrow();
            let mut document = self.document.borrow_mut();
            let Some(doc) = document.as_mut() else {
                return;
            };
            let marks = finding::marks(&finding.found, finding.current);
            let changed = finding::changed(&doc.marks, &marks);
            for paint in &changed {
                doc.cache.remove(paint);
            }
            doc.marks = marks;
            // Not before the view has a width: nothing is laid out yet.
            !changed.is_empty() && doc.width > 0
        };
        if changed {
            self.prefetch(KEY_SCROLL_BUDGET);
            self.obj().queue_draw();
        }
    }

    /// Lays out the bar's text for its query and count.
    fn update_bar(&self) {
        let (text, count, empty, no_matches) = {
            let finding = self.finding.borrow();
            let typed = format!("{}{}", finding.query, finding.preedit);
            let count = match (finding.current, finding.found.len()) {
                _ if typed.is_empty() => String::new(),
                (_, 0) => "No matches".to_owned(),
                (Some(current), total) => format!("{} of {total}", current + 1),
                (None, total) => format!("{total}"),
            };
            let empty = typed.is_empty();
            let no_matches = !empty && finding.found.is_empty();
            (
                if empty { "Find".to_owned() } else { typed },
                count,
                empty,
                no_matches,
            )
        };
        let widget = self.obj();
        let bar = {
            let document = self.document.borrow();
            let Some(doc) = document.as_ref() else {
                return;
            };
            let probe = std::rc::Rc::clone(&doc.probe);
            let typesetter = doc.typesetter(widget.pango_context());
            let mut counted = |bytes: usize| probe.layout_created(bytes);
            Bar {
                text: typesetter.caption(&text, i64::MAX / 4, &mut counted),
                count: typesetter.caption(&count, i64::MAX / 4, &mut counted),
                empty,
                no_matches,
            }
        };
        let mut finding = self.finding.borrow_mut();
        if !finding.open {
            return;
        }
        finding.bar = Some(bar);
        let place = finding.bar.as_ref().and_then(|bar| self.bar_place(bar));
        if let (Some(im), Some(place)) = (finding.im.as_ref(), place) {
            let caret = place.text_x
                + units::to_f32(f64::from(finding.bar.as_ref().map_or(0, |bar| {
                    if bar.empty {
                        0
                    } else {
                        bar.text.pixel_size().0
                    }
                })));
            im.set_cursor_location(&gdk::Rectangle::new(
                units::round_px(f64::from(caret)).try_into().unwrap_or(0),
                units::round_px(f64::from(place.bounds.y()))
                    .try_into()
                    .unwrap_or(0),
                1,
                units::round_px(f64::from(place.bounds.height()))
                    .try_into()
                    .unwrap_or(0),
            ));
        }
        drop(finding);
        widget.queue_draw();
    }

    /// Where the bar is, for its text as laid out.
    fn bar_place(&self, bar: &Bar) -> Option<Place> {
        let em = self
            .document
            .borrow()
            .as_ref()
            .map(|doc| doc.setup.metrics().em_px)?;
        let (text_width, height) = bar.text.pixel_size();
        let text_width = if bar.empty { 0 } else { text_width };
        Some(Place::arranged(
            units::to_f32(f64::from(text_width)),
            units::to_f32(f64::from(bar.count.pixel_size().0)),
            units::to_f32(f64::from(height)),
            em,
            f64::from(self.obj().width()),
        ))
    }

    /// Whether a point of the view is on the open bar.
    pub(in crate::document_view) fn on_find_bar(&self, x: f64, y: f64) -> bool {
        let finding = self.finding.borrow();
        finding
            .bar
            .as_ref()
            .and_then(|bar| self.bar_place(bar))
            .is_some_and(|place| place.contains(x, y))
    }

    /// A press on the bar does nothing (nor does its release): it is not a click on the
    /// document under it. Whether the press was the bar's.
    pub(in crate::document_view) fn find_press(&self, x: f64, y: f64) -> bool {
        let on = self.on_find_bar(x, y);
        if on {
            self.swallow_release.set(true);
        }
        on
    }

    /// Scrolls the current match into the middle of the view, opening any `<details>` closed
    /// around it, unless it is in view already.
    fn reveal_match(&self) {
        let at = {
            let finding = self.finding.borrow();
            finding
                .current
                .and_then(|index| finding.found.get(index))
                .cloned()
        };
        let Some(at) = at else {
            return;
        };
        let closed = self
            .document
            .borrow()
            .as_ref()
            .map(|doc| doc.closed_around(at.paint))
            .unwrap_or_default();
        for details in closed {
            self.toggle(details);
        }
        self.stop_kinetic();
        for _ in 0..REVEAL_TRIES {
            let adjustment = self.vadjustment.borrow().clone();
            let (Some((y, height)), Some(adjustment)) = (self.match_in_view(&at), adjustment)
            else {
                break;
            };
            let page = adjustment.page_size();
            if y >= page * SHOWN_FROM && y + height <= page * SHOWN_TO {
                break;
            }
            self.configure_vadjustment(Some(adjustment.value() + y - page * SCROLL_TO));
            // Lays out where it landed, which may move the match.
            self.prefetch(KEY_SCROLL_BUDGET);
        }
        self.obj().queue_draw();
    }

    /// A match's top and height in the view, its paint laid out for it.
    fn match_in_view(&self, at: &Found) -> Option<(f64, f64)> {
        let (top, _page) = self.viewport()?;
        let context = self.obj().pango_context();
        let mut document = self.document.borrow_mut();
        let doc = document.as_mut()?;
        let paint_top = doc.margin() + doc.positions.start(at.paint) - top;
        let (measured, geometry) = doc.hit_layout(&context, at.paint)?;
        let (layout, (_x, y)) = match (&measured.content, at.row, at.cell) {
            (Content::Text(layout), None, None) => {
                (Some(layout), (geometry.text_x, geometry.text_y))
            }
            (Content::Table { cells, .. }, Some(row), Some(cell)) => (
                cells.get(row)?.get(cell)?.as_ref(),
                *geometry.cells.get(row)?.get(cell)?,
            ),
            _ => return None,
        };
        let line = layout.map(|layout| {
            let index = i32::try_from(at.range.start).unwrap_or(i32::MAX);
            layout.index_to_pos(index)
        });
        let (offset, height) = line.map_or((0.0, doc.setup.metrics().em_px), |rect| {
            (
                units::from_pango_units(rect.y()),
                units::from_pango_units(rect.height()),
            )
        });
        Some((units::px_to_f64(paint_top + y) + offset, height))
    }

    /// Draws the open bar: a box like the menu's, its query (or a faint "Find") with a caret or
    /// selected, and the count.
    pub(in crate::document_view) fn draw_find_bar(
        &self,
        snapshot: &gtk::Snapshot,
        palette: Palette,
    ) {
        let finding = self.finding.borrow();
        let Some(bar) = finding.bar.as_ref() else {
            return;
        };
        let Some(place) = self.bar_place(bar) else {
            return;
        };
        let bounds = place.bounds;
        let rounded = gsk::RoundedRect::from_rect(bounds, place.radius);
        snapshot.append_outset_shadow(
            &rounded,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.3),
            0.0,
            place.radius / 2.0,
            0.0,
            place.radius * 2.0,
        );
        snapshot.push_rounded_clip(&rounded);
        snapshot.append_color(&palette.inverse(), &bounds);
        let (text_width, text_height) = bar.text.pixel_size();
        let (text_width, text_height) = (
            units::to_f32(f64::from(text_width)),
            units::to_f32(f64::from(text_height)),
        );
        let (field_x, field_width) = place.field;
        snapshot.push_clip(&graphene::Rect::new(
            field_x,
            bounds.y(),
            field_width,
            bounds.height(),
        ));
        if finding.selected && !bar.empty {
            snapshot.append_color(
                &palette.link.with_alpha(0.3),
                &graphene::Rect::new(place.text_x, place.text_y, text_width, text_height),
            );
        }
        let text_color = if bar.empty {
            palette.faint(0.45)
        } else {
            palette.foreground
        };
        append_at(
            snapshot,
            &bar.text,
            (place.text_x, place.text_y),
            text_color,
        );
        if !finding.selected {
            let caret_x = if bar.empty {
                place.text_x
            } else {
                place.text_x + text_width
            };
            snapshot.append_color(
                &palette.foreground,
                &graphene::Rect::new(caret_x, place.text_y, 1.0, text_height),
            );
        }
        snapshot.pop();
        let count_color = if bar.no_matches {
            palette.alert(galley_core::model::AlertKind::Caution)
        } else {
            palette.faint(0.6)
        };
        append_at(
            snapshot,
            &bar.count,
            (place.count_x, place.text_y),
            count_color,
        );
        snapshot.pop();
        let border = palette.faint(0.25);
        snapshot.append_border(&rounded, &[1.0; 4], &[border, border, border, border]);
    }

    /// For --find: opens the bar and types `text` into it.
    pub(in crate::document_view) fn probe_find(&self, text: &str) {
        self.find();
        self.find_typed(text);
    }

    /// For the probe: the current match (from 1; 0 for none) and how many there are, while
    /// the bar is open.
    pub(in crate::document_view) fn probe_found(&self) -> Option<(usize, usize)> {
        let finding = self.finding.borrow();
        if !finding.open {
            return None;
        }
        Some((
            finding.current.map_or(0, |current| current + 1),
            finding.found.len(),
        ))
    }
}

fn append_at(
    snapshot: &gtk::Snapshot,
    layout: &pango::Layout,
    (x, y): (f32, f32),
    color: gdk::RGBA,
) {
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    snapshot.append_layout(layout, &color);
    snapshot.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_sits_top_right_and_keeps_a_long_query_s_end_in_view() {
        // 16 px em, an 800 px view.
        let short = Place::arranged(40.0, 50.0, 18.0, 16.0, 800.0);
        assert_eq!(short.bounds.width(), 18.0 * 16.0);
        assert_eq!(short.bounds.x() + short.bounds.width(), 800.0 - 1.2 * 16.0);
        assert_eq!(short.text_x, short.field.0);
        assert!(short.count_x > short.field.0 + short.field.1);
        // Too long for the widest bar: the text starts left of the field, so its end shows.
        let long = Place::arranged(900.0, 50.0, 18.0, 16.0, 800.0);
        assert_eq!(long.bounds.width(), 32.0 * 16.0);
        assert!(long.text_x < long.field.0);
        assert!((long.text_x + 901.0 - (long.field.0 + long.field.1)).abs() < 0.01);
        // A narrow view: the bar fits inside it.
        let narrow = Place::arranged(40.0, 50.0, 18.0, 16.0, 200.0);
        assert!(narrow.bounds.x() >= 0.0);
        assert!(narrow.contains(f64::from(narrow.bounds.x()) + 1.0, 20.0));
        assert!(!narrow.contains(1.0, 1.0));
    }
}

//! What is different for a page inside another program's window (`Opened::alone`), which may not even
//! look at the disk: its host resolves and shows the addresses of links, goes back and forward, and
//! keeps where the reader is.

use std::fmt::Write as _;
use std::path::Path;

use galley_view::links;
use galley_view::paint::Target;
use galley_view::units;
use paranoid_ui::{Key, Modifiers, Point, Response};

use super::Page;
use crate::news::News;

/// The first word of a state, which says how the rest is written.
const STATE: &str = "1";
/// How far into a leaf the view begins is written in thousandths of its height.
const PARTS: f64 = 1000.0;

impl Page {
    /// Where the reader is, for `go` at another time: the line of the file at the top, how much of what
    /// was made from it is above that, and which details are open. The line, and not the leaf, as
    /// another version of Galley may make other leaves of the same file.
    #[must_use]
    pub fn state(&self) -> String {
        let mut state = STATE.to_owned();
        let place = self.here().and_then(|(paint, share)| {
            let line = self.shown.for_keeping().line_of(paint)?;
            Some((line, units::round_px(share * PARTS)))
        });
        let (line, share) = place.map_or((None, 0), |(line, share)| (Some(line), share));
        // Writing to a string cannot fail.
        let written = match line {
            Some(line) => write!(state, " {line} {share}"),
            None => write!(state, " top 0"),
        };
        let open = self.shown.open.iter().enumerate();
        let written = open
            .filter(|(_, is_open)| **is_open)
            .fold(written, |written, (index, _)| {
                written.and_then(|()| write!(state, " {index}"))
            });
        written.map_or_else(|_never| String::new(), |()| state)
    }

    /// Goes to a state. One that is none, or of another file, changes nothing or leads somewhere.
    pub fn go(&mut self, state: &str) -> Response<News> {
        let mut words = state.split(' ');
        if words.next() != Some(STATE) {
            return Response::none();
        }
        let (Some(line), Some(share)) = (words.next(), words.next()) else {
            return Response::none();
        };
        let open: Vec<usize> = words.filter_map(|word| word.parse().ok()).collect();
        for (index, is_open) in self.shown.open.iter_mut().enumerate() {
            // They were written in their order.
            *is_open = open.binary_search(&index).is_ok();
        }
        let line = line.parse().ok();
        let paint = line.and_then(|line| self.shown.for_keeping().paint_at(line));
        let share = share
            .parse::<u16>()
            .map_or(0.0, |share| (f64::from(share) / PARTS).min(1.0));
        let spot = paint.map(|paint| (paint, share));
        // The triangles of the details turn too.
        self.shown.near.clear();
        if self.look.is_some() {
            self.stack();
            self.go_to_spot(spot);
        } else {
            self.shown.place = paint.map_or((0, i64::MIN), |paint| (paint, 0));
            self.shown.spot = Some(spot);
        }
        Response::none().layout()
    }

    /// An event, and what the host is to know after it.
    pub(super) fn tell_host(
        &mut self,
        event: impl FnOnce(&mut Self) -> Response<News>,
    ) -> Response<News> {
        let (state, link) = (self.state(), self.link_hovered());
        self.jumped = false;
        let mut response = event(self);
        if self.link_hovered() != link {
            response = response.message(News::Under(self.link_hovered()));
        }
        if self.state() != state {
            let jumped = self.jumped;
            response = response.message(News::Moved { jumped });
        }
        response
    }

    fn link_hovered(&self) -> Option<String> {
        address(self.shown.hover.link.as_ref()?)
    }

    /// Follows a link out of this document.
    pub(super) fn follow_alone(&mut self, target: &Target) -> Response<News> {
        if let (Target::Relative { path, fragment }, Some(document)) = (target, &self.opened.path)
            && !path.starts_with('/')
            && links::resolve_path(document, path, &|_| false) == *document
        {
            return match fragment.clone() {
                Some(name) => self.go_to_anchor(&name),
                None => Response::none(),
            };
        }
        match address(target) {
            Some(address) => Response::none().message(News::Follow(address)),
            None => Response::none(),
        }
    }

    /// The menu from the keyboard, at the top left of the page's text.
    pub(super) fn menu_key(&self, key: Key, held: Modifiers) -> Option<Response<News>> {
        let is_plain = held == Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        if !(key == Key::Menu && is_plain || key == Key::F(10) && held == shift) {
            return None;
        }
        // The first leaf that shows any of itself below the edge.
        let at = Point::new(crate::typeset::px(self.margin()), 1);
        let at = (at.y..self.view.h())
            .map(|y| Point::new(at.x, y))
            .find(|&at| self.leaf_under(at).is_some())
            .unwrap_or(at);
        Some(Response::none().message(News::Menu(at, self.choices(at))))
    }

    /// The document for resolving addresses; none for a page that may not look at the disk, which
    /// gives them as they are written.
    pub(super) fn document(&self) -> Option<&Path> {
        self.opened.path.as_deref().filter(|_| !self.opened.alone)
    }
}

/// A link's address for the host, as in the file; none for one within the document.
fn address(target: &Target) -> Option<String> {
    match target {
        Target::Leaf(_) | Target::Missing(_) => None,
        Target::Uri(uri) => Some(uri.clone()),
        Target::Relative { path, fragment } => {
            let mut address = String::with_capacity(path.len());
            for character in path.chars() {
                // The path was decoded when it was read, so what would mean something else in an
                // address is written as it must have been.
                match character {
                    '%' => address.push_str("%25"),
                    '#' => address.push_str("%23"),
                    '?' => address.push_str("%3F"),
                    ' ' => address.push_str("%20"),
                    other => address.push(other),
                }
            }
            if let Some(fragment) = fragment {
                address.push('#');
                address.push_str(fragment);
            }
            Some(address)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_as_it_was_written() {
        let relative = |path: &str, fragment: Option<&str>| {
            address(&Target::Relative {
                path: path.to_owned(),
                fragment: fragment.map(str::to_owned),
            })
        };
        assert_eq!(relative("b.md", Some("x")).as_deref(), Some("b.md#x"));
        assert_eq!(
            relative("a b/100%#?.md", None).as_deref(),
            Some("a%20b/100%25%23%3F.md")
        );
        assert_eq!(
            address(&Target::Uri("https://x.org/?a=%20".to_owned())).as_deref(),
            Some("https://x.org/?a=%20")
        );
        assert_eq!(address(&Target::Missing("x".to_owned())), None);
    }
}

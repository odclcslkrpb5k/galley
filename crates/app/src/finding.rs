//! Find (docs/plan.md §4.5 "Find"): where a query is in the text the document shows, ignoring
//! case, and the marks that show the matches. Pure: the view reads the keys, draws the bar and
//! scrolls to the match.
//!
//! The text searched is the text shown (no Markdown punctuation), paint by paint and, in a
//! table, cell by cell; a match does not cross from one to the next. Case is folded a character
//! at a time (`char::to_lowercase`), the same for the query and the text.

use std::collections::HashMap;
use std::ops::Range;

use crate::render::paint::{AttrKind, LeafPaint, TextAttr};

/// A match: bytes `range` of a paint's text, or of a cell's in a table piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) paint: usize,
    pub(crate) row: Option<usize>,
    pub(crate) cell: Option<usize>,
    pub(crate) range: Range<usize>,
}

/// A match as a paint shows it: marked, and set apart when it is the current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mark {
    pub(crate) row: Option<usize>,
    pub(crate) cell: Option<usize>,
    pub(crate) range: Range<usize>,
    pub(crate) current: bool,
}

/// The document's text folded for matching, built when it is first searched.
#[derive(Debug)]
pub(crate) struct Index {
    units: Vec<Unit>,
}

/// One text searched: a paint's, or a table cell's.
#[derive(Debug)]
struct Unit {
    paint: usize,
    row: Option<usize>,
    cell: Option<usize>,
    folded: Folded,
}

#[derive(Debug, PartialEq, Eq)]
struct Folded {
    text: String,
    /// For each byte of `text`, the bytes of the original character it came from; `None` when
    /// folding kept every character's length (the bytes are the same).
    map: Option<Vec<(usize, usize)>>,
}

impl Index {
    pub(crate) fn new(paints: &[LeafPaint]) -> Self {
        let mut units = Vec::new();
        for (paint, leaf) in paints.iter().enumerate() {
            match &leaf.table {
                Some(table) => {
                    for (row, cells) in table.rows.iter().enumerate() {
                        for (cell, text) in cells.cells.iter().enumerate() {
                            units.push(Unit {
                                paint,
                                row: Some(row),
                                cell: Some(cell),
                                folded: fold(&text.text),
                            });
                        }
                    }
                }
                None => units.push(Unit {
                    paint,
                    row: None,
                    cell: None,
                    folded: fold(&leaf.text),
                }),
            }
        }
        Self { units }
    }

    /// Every match of `query`, in document order; none for an empty query.
    pub(crate) fn search(&self, query: &str) -> Vec<Found> {
        let query = fold(query).text;
        if query.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for unit in &self.units {
            for (start, matched) in unit.folded.text.match_indices(&query) {
                let end = start + matched.len();
                let range = match &unit.folded.map {
                    None => start..end,
                    Some(map) => {
                        let (Some(&(from, _)), Some(&(_, to))) = (
                            map.get(start),
                            end.checked_sub(1).and_then(|last| map.get(last)),
                        ) else {
                            continue;
                        };
                        from..to
                    }
                };
                found.push(Found {
                    paint: unit.paint,
                    row: unit.row,
                    cell: unit.cell,
                    range,
                });
            }
        }
        found
    }
}

/// Text folded a character at a time, and where each folded byte came from if lengths changed.
fn fold(text: &str) -> Folded {
    let same_length = text
        .chars()
        .all(|c| c.to_lowercase().map(char::len_utf8).sum::<usize>() == c.len_utf8());
    let folded: String = text.chars().flat_map(char::to_lowercase).collect();
    if same_length {
        return Folded {
            text: folded,
            map: None,
        };
    }
    let mut map = Vec::with_capacity(folded.len());
    for (start, c) in text.char_indices() {
        let bytes = c.to_lowercase().map(char::len_utf8).sum::<usize>();
        map.extend(std::iter::repeat_n((start, start + c.len_utf8()), bytes));
    }
    Folded {
        text: folded,
        map: Some(map),
    }
}

/// The match to show first: the first at or after paint `from`, else (past the last) the first.
pub(crate) fn first_from(found: &[Found], from: usize) -> Option<usize> {
    if found.is_empty() {
        return None;
    }
    Some(found.iter().position(|at| at.paint >= from).unwrap_or(0))
}

/// The match `step` (1 or -1) from `current`, wrapping at either end.
pub(crate) fn stepped(count: usize, current: Option<usize>, step: isize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match current {
        None if step < 0 => count - 1,
        None => 0,
        Some(at) => (at % count + count).saturating_add_signed(step) % count,
    })
}

/// Each paint's marks.
pub(crate) fn marks(found: &[Found], current: Option<usize>) -> HashMap<usize, Vec<Mark>> {
    let mut marks: HashMap<usize, Vec<Mark>> = HashMap::new();
    for (index, at) in found.iter().enumerate() {
        marks.entry(at.paint).or_default().push(Mark {
            row: at.row,
            cell: at.cell,
            range: at.range.clone(),
            current: current == Some(index),
        });
    }
    marks
}

/// The paints whose marks differ between `old` and `new`: they are drawn again.
pub(crate) fn changed(
    old: &HashMap<usize, Vec<Mark>>,
    new: &HashMap<usize, Vec<Mark>>,
) -> Vec<usize> {
    old.keys()
        .chain(new.keys().filter(|paint| !old.contains_key(paint)))
        .copied()
        .filter(|paint| old.get(paint) != new.get(paint))
        .collect()
}

/// A paint with its marks added to its text's (or cells') attributes, last, so they are drawn
/// over the text's own backgrounds.
pub(crate) fn marked(paint: &LeafPaint, marks: &[Mark]) -> LeafPaint {
    let mut paint = paint.clone();
    for mark in marks {
        let attr = TextAttr {
            start: mark.range.start,
            end: mark.range.end,
            kind: if mark.current {
                AttrKind::FoundCurrent
            } else {
                AttrKind::Found
            },
        };
        let cell = paint
            .table
            .as_mut()
            .and_then(|table| table.rows.get_mut(mark.row?)?.cells.get_mut(mark.cell?));
        match cell {
            Some(cell) => cell.attrs.push(attr),
            None => paint.attrs.push(attr),
        }
    }
    paint
}

/// The query with its last character taken off.
pub(crate) fn without_last_char(query: &str) -> String {
    let mut query = query.to_owned();
    query.pop();
    query
}

/// The query with its last word taken off, and the spaces after it (Ctrl+Backspace).
pub(crate) fn without_last_word(query: &str) -> String {
    let trimmed = query.trim_end();
    let kept = trimmed
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, c)| at + c.len_utf8());
    trimmed.get(..kept).unwrap_or_default().to_owned()
}

/// What a paste adds to the query: its first line.
pub(crate) fn pasted(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::paint::paint_document;

    fn index(markdown: &str) -> (Vec<LeafPaint>, Index) {
        let paints = paint_document(&galley_core::load(markdown.as_bytes()));
        let index = Index::new(&paints);
        (paints, index)
    }

    fn texts<'a>(paints: &'a [LeafPaint], found: &[Found]) -> Vec<&'a str> {
        found
            .iter()
            .map(|at| {
                let text = match (&paints[at.paint].table, at.row, at.cell) {
                    (Some(table), Some(row), Some(cell)) => &table.rows[row].cells[cell].text,
                    _ => &paints[at.paint].text,
                };
                text.get(at.range.clone())
                    .expect("a match is on character boundaries")
            })
            .collect()
    }

    #[test]
    fn finds_shown_text_ignoring_case_in_order() {
        let (paints, index) = index(
            "# A *Needle*\n\nNo needle here? A NEEDLE.\n\n| x | y |\n|---|---|\n| needle | `needle` |\n\n```\nneedle\n```\n",
        );
        let found = index.search("needle");
        assert_eq!(
            texts(&paints, &found),
            ["Needle", "needle", "NEEDLE", "needle", "needle", "needle"]
        );
        assert!(found.windows(2).all(|pair| pair[0].paint <= pair[1].paint));
        // In a table: by row and cell.
        let cells: Vec<_> = found.iter().filter_map(|at| at.cell).collect();
        assert_eq!(cells, [0, 1]);
        // Markdown punctuation is not shown, so not found; nor is an empty query anything.
        assert_eq!(index.search("*needle"), []);
        assert_eq!(index.search(""), []);
        assert_eq!(index.search("NEEDLE here").len(), 1);
    }

    #[test]
    fn folding_that_changes_lengths_maps_back() {
        // 'İ' folds to two characters, 'ẞ' to a shorter one: matches still cover whole
        // characters of the original.
        let (paints, index) = index("xİy and STRAẞE and straße\n");
        assert_eq!(texts(&paints, &index.search("i̇y")), ["İy"]);
        assert_eq!(
            texts(&paints, &index.search("straße")),
            ["STRAẞE", "straße"]
        );
        // Part of a character's folding matches the whole character.
        assert_eq!(texts(&paints, &index.search("xi")), ["xİ"]);
    }

    #[test]
    fn steps_wrap_and_start_from_the_view() {
        assert_eq!(stepped(3, Some(2), 1), Some(0));
        assert_eq!(stepped(3, Some(0), -1), Some(2));
        assert_eq!(stepped(3, None, -1), Some(2));
        assert_eq!(stepped(3, None, 1), Some(0));
        assert_eq!(stepped(0, Some(0), 1), None);
        let at = |paint| Found {
            paint,
            row: None,
            cell: None,
            range: 0..1,
        };
        let found = [at(1), at(4), at(9)];
        assert_eq!(first_from(&found, 0), Some(0));
        assert_eq!(first_from(&found, 4), Some(1));
        assert_eq!(first_from(&found, 5), Some(2));
        assert_eq!(first_from(&found, 10), Some(0));
        assert_eq!(first_from(&[], 0), None);
    }

    #[test]
    fn marks_change_only_where_the_current_match_moves() {
        let (paints, index) = index("one\n\ntwo one\n\nthree\n\none\n");
        let found = index.search("one");
        let old = marks(&found, Some(0));
        let new = marks(&found, Some(1));
        let mut changed = changed(&old, &new);
        changed.sort_unstable();
        assert_eq!(changed, [0, 1]);
        let gone = super::changed(&new, &HashMap::new());
        assert_eq!(gone.len(), 3);
        // Marked, a paint keeps its text and gains the marks last.
        let marked = marked(&paints[1], &new[&1]);
        assert_eq!(marked.text, paints[1].text);
        let last = marked.attrs.last().expect("a mark");
        assert_eq!(
            (last.start, last.end, last.kind),
            (4, 7, AttrKind::FoundCurrent)
        );
    }

    #[test]
    fn a_table_cell_is_marked_in_its_cell() {
        let (paints, index) = index("| a | b |\n|---|---|\n| x | hit |\n");
        let found = index.search("hit");
        let marks = marks(&found, None);
        let marked = marked(&paints[0], &marks[&0]);
        let cell = &marked.table.expect("a table").rows[1].cells[1];
        assert_eq!(
            cell.attrs.last().map(|attr| attr.kind),
            Some(AttrKind::Found)
        );
    }

    #[test]
    fn editing_the_query() {
        assert_eq!(without_last_char("abç"), "ab");
        assert_eq!(without_last_char(""), "");
        assert_eq!(without_last_word("cargo build  "), "cargo ");
        assert_eq!(without_last_word("cargo"), "");
        assert_eq!(without_last_word("a  b"), "a  ");
        assert_eq!(pasted("first\nsecond"), "first");
        assert_eq!(pasted(""), "");
    }
}

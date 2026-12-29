//! Where a place in the document is after its file was changed.
//!
//! A leaf's number says nothing then: a paragraph added above moves every leaf below it. So the place
//! goes by the lines of the file. What is before the first change and after the last one is the
//! same text as before. In between, the nearest line that is there once before and once after tells
//! how far the text around it has moved.

use std::collections::HashMap;
use std::ops::Range;

use galley_core::Document;

use crate::paint::LeafPaint;
use crate::units::count_to_f64;

/// A file's text, and the lines of it that each leaf was made from.
#[derive(Debug, Clone, Default)]
pub struct Lines {
    text: String,
    leaves: Vec<Range<usize>>,
}

impl Lines {
    #[must_use]
    pub fn of(doc: &Document) -> Self {
        let leaves = doc.leaves().iter();
        Self {
            text: doc.source().to_owned(),
            leaves: leaves
                .map(|leaf| leaf.lines().start.index()..leaf.lines().end.index())
                .collect(),
        }
    }
}

/// A document as it is shown: its lines, and what is painted of them.
#[derive(Debug, Clone, Copy)]
pub struct Shown<'a> {
    pub lines: &'a Lines,
    pub paints: &'a [LeafPaint],
}

impl Shown<'_> {
    /// The first line that a paint was made from.
    #[must_use]
    pub fn line_of(&self, paint: usize) -> Option<usize> {
        self.lines_of(paint).map(|lines| lines.start)
    }

    /// The first paint made from the smallest leaf that a line is in, or else from the next one.
    #[must_use]
    pub fn paint_at(&self, line: usize) -> Option<usize> {
        self.made_from(self.around(line)?).first().copied()
    }

    fn lines_of(&self, paint: usize) -> Option<&Range<usize>> {
        self.lines.leaves.get(self.paints.get(paint)?.source)
    }

    /// The paints made from exactly these lines: several for a long table or paragraph, and for a
    /// block of HTML.
    fn made_from(&self, lines: &Range<usize>) -> Vec<usize> {
        let all = 0..self.paints.len();
        all.filter(|&paint| self.lines_of(paint) == Some(lines))
            .collect()
    }

    /// The lines of the smallest leaf that a line is in, or else of the next one after it.
    fn around(&self, line: usize) -> Option<&Range<usize>> {
        let leaves = self.lines.leaves.iter();
        let holding = leaves.clone().filter(|lines| lines.contains(&line));
        let after = leaves.filter(|lines| lines.start > line);
        holding
            .min_by_key(|lines| lines.len())
            .or_else(|| after.min_by_key(|lines| lines.start))
    }
}

/// Where a place is in the document as it is now: a paint, and how much of it is above. `None` if
/// there is nothing left to be at.
#[must_use]
pub fn kept(old: Shown<'_>, new: Shown<'_>, (paint, share): (usize, f64)) -> Option<(usize, f64)> {
    let last = new.paints.len().checked_sub(1)?;
    let lines = old.lines_of(paint)?;
    let group = old.made_from(lines);
    let nth = group.iter().position(|&member| member == paint)?;
    let (was, is) = (split(&old.lines.text), split(&new.lines.text));
    let moves = Moves::between(&was, &is);

    // The same text, somewhere else: the very same place in it.
    let start = moves.line(lines.start);
    let there = start..start + lines.len();
    if was.get(lines.clone()) == is.get(there.clone()) {
        let now = new.made_from(&there);
        if now.len() == group.len()
            && let Some(&paint) = now.get(nth)
        {
            return Some((paint, share));
        }
    }

    // Changed: by the line, as if each took the same room.
    let above = (count_to_f64(nth) + share) / count_to_f64(group.len().max(1));
    let (line, part) = whole(above * count_to_f64(lines.len()), lines.len());
    let line = moves.line(lines.start + line);
    let Some(there) = new.around(line) else {
        return Some((last, 0.0));
    };
    if !there.contains(&line) {
        return Some((new.made_from(there).first().copied()?, 0.0));
    }
    let now = new.made_from(there);
    let above = (count_to_f64(line - there.start) + part) / count_to_f64(there.len());
    let (nth, share) = whole(above * count_to_f64(now.len()), now.len());
    Some((now.get(nth).copied()?, share))
}

fn split(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// A number below `count` in its whole and its broken part.
fn whole(number: f64, count: usize) -> (usize, f64) {
    let whole = (1..count)
        .take_while(|&step| count_to_f64(step) <= number)
        .last()
        .unwrap_or(0);
    (whole, (number - count_to_f64(whole)).clamp(0.0, 1.0))
}

/// How lines have moved from one text to another.
struct Moves {
    /// The changed lines, before and after: those above are the same, and those below.
    was: Range<usize>,
    is: Range<usize>,
    /// Lines that are once in each of the two, by their number before.
    landmarks: Vec<(usize, usize)>,
}

impl Moves {
    fn between(was: &[&str], is: &[&str]) -> Self {
        let same = |(a, b): &(&&str, &&str)| a == b;
        let above = was.iter().zip(is).take_while(same).count();
        // A line counts once: those above are not below as well.
        let room = was.len().min(is.len()) - above;
        let below = was.iter().rev().zip(is.iter().rev());
        let below = below.take(room).take_while(same).count();
        let (was_changed, is_changed) = (above..was.len() - below, above..is.len() - below);

        let mut once_now = once(is, &is_changed);
        let mut landmarks: Vec<(usize, usize)> = once(was, &was_changed)
            .into_iter()
            .filter_map(|(text, before)| Some((before?, once_now.remove(text)??)))
            .collect();
        landmarks.sort_unstable();
        Self {
            was: was_changed,
            is: is_changed,
            landmarks,
        }
    }

    /// Where a line is now, or what is there in its stead.
    fn line(&self, line: usize) -> usize {
        if line < self.was.start {
            return line;
        }
        if line >= self.was.end {
            return self.is.end + (line - self.was.end);
        }
        let nearest = self
            .landmarks
            .iter()
            .min_by_key(|(before, _now)| before.abs_diff(line));
        let moved = nearest.map_or(line, |&(before, now)| (now + line).saturating_sub(before));
        let last = self.is.end.saturating_sub(1).max(self.is.start);
        moved.clamp(self.is.start, last)
    }
}

/// The number of each line in a range that is there only once; `None` for one that is there again.
fn once<'a>(lines: &[&'a str], range: &Range<usize>) -> HashMap<&'a str, Option<usize>> {
    let mut found = HashMap::new();
    for number in range.clone() {
        if let Some(&text) = lines.get(number) {
            found
                .entry(text)
                .and_modify(|before| *before = None)
                .or_insert(Some(number));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::paint_document;

    struct Made(Lines, Vec<LeafPaint>);

    impl Made {
        fn of(markdown: &str) -> Self {
            let doc = galley_core::load(markdown.as_bytes());
            Self(Lines::of(&doc), paint_document(&doc))
        }

        fn shown(&self) -> Shown<'_> {
            Shown {
                lines: &self.0,
                paints: &self.1,
            }
        }

        fn at(&self, text: &str) -> usize {
            let found = self.1.iter().position(|paint| paint.text.contains(text));
            found.expect("no paint has the text")
        }
    }

    /// The text of the paint that `text`'s place is kept at, and the share of it above.
    fn moved(old: &str, new: &str, text: &str, share: f64) -> (String, f64) {
        let (old, new) = (Made::of(old), Made::of(new));
        let place = (old.at(text), share);
        let (paint, share) = kept(old.shown(), new.shown(), place).expect("a place");
        let paint = new.1.get(paint).expect("a paint");
        (paint.text.clone(), share)
    }

    fn assert_moved(old: &str, new: &str, text: &str, expected: &str) {
        let (at, share) = moved(old, new, text, 0.25);
        assert!(at.contains(expected), "at {at:?}, not {expected:?}");
        assert!((share - 0.25).abs() < 1e-9, "{share} of it above");
    }

    const OLD: &str = "# Top\n\none\n\ntwo\n\nthree\n\nfour\n\nfive\n";

    #[test]
    fn text_added_or_taken_away_above_or_below_leaves_the_place() {
        assert_moved(OLD, &format!("new\n\nnewer\n\n{OLD}"), "three", "three");
        assert_moved(OLD, &OLD.replace("one\n\n", ""), "three", "three");
        assert_moved(OLD, &format!("{OLD}\nsix\n"), "three", "three");
        assert_moved(OLD, OLD, "three", "three");
    }

    #[test]
    fn changes_above_and_below_at_once_leave_the_place() {
        let new = "# Title\n\nzero\n\none\n\ntwo\n\nthree\n\nfour\n\n5\n";
        assert_moved(OLD, new, "three", "three");
        assert_moved(OLD, new, "two", "two");
    }

    #[test]
    fn a_changed_paragraph_keeps_the_place_and_a_deleted_one_gives_it_to_what_follows() {
        assert_moved(
            OLD,
            &OLD.replace("three", "three and more"),
            "three",
            "and more",
        );
        let (at, _share) = moved(OLD, &OLD.replace("three\n\n", ""), "three", 0.25);
        assert_eq!(at, "four");
        let (at, _share) = moved(OLD, "# Top\n", "five", 0.5);
        assert_eq!(at, "Top");
    }

    #[test]
    fn lines_that_are_there_twice_tell_nothing() {
        let old = "same\n\nhere\n\nsame\n\nend\n";
        let new = "x\n\nsame\n\nsame\n\nhere\n\nsame\n\nstop\n";
        assert_moved(old, new, "here", "here");
    }

    #[test]
    fn a_long_block_of_code_keeps_its_line() {
        use std::fmt::Write as _;

        let mut code = String::from("```\n");
        for line in 0..1000 {
            writeln!(code, "line {line};").expect("a string");
        }
        code.push_str("```\n");
        let new = code.replace("line 3;\n", "line 3;\nadded\nadded too\n");
        // The second leaf starts with line 200; a quarter into its 200 lines is line 250.
        let (at, share) = moved(&code, &new, "line 250;", 0.25);
        let lines: Vec<&str> = at.lines().collect();
        let line = share * count_to_f64(lines.len());
        let place = lines.iter().position(|&line| line == "line 250;");
        let place = count_to_f64(place.expect("the line is in it"));
        // The fence is a line of the leaf at the end only, so it is off by less than one line.
        assert!((line - place).abs() < 1.0, "line {line}, not {place}");
    }

    #[test]
    fn a_part_of_a_long_paragraph_stays_the_same_part() {
        let words: Vec<String> = (0..10_000).map(|word| format!("w{word}")).collect();
        let old = format!("before\n\n{}\n", words.join(" "));
        assert_moved(&old, &format!("more\n\n{old}"), "w9000 ", "w9000 ");
    }

    #[test]
    fn there_is_a_place_as_long_as_there_is_a_paint() {
        let texts = [
            OLD,
            "",
            "one\n",
            "<details>\n\n<summary>S</summary>\n\ntext[^1]\n\n</details>\n\n[^1]: note\n",
            "| a |\n|---|\n| b |\n\n- x\n- \n- y\n\n```\n```\n",
            "---\nkey: value\n---\n\n> [!NOTE]\n> text\n",
        ];
        for (old, new) in texts.iter().flat_map(|a| texts.iter().map(move |b| (a, b))) {
            let (old, new) = (Made::of(old), Made::of(new));
            for paint in 0..old.1.len() {
                let place = kept(old.shown(), new.shown(), (paint, 0.5));
                assert_eq!(place.is_some(), !new.1.is_empty());
                assert!(place.is_none_or(|(at, share)| at < new.1.len() && share <= 1.0));
            }
        }
    }
}

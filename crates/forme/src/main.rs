//! Galley's page in the window of another program, its host (docs/chase-plan.md, and docs/forme.md of
//! paranoid-ui). A host starts this program, which is locked in before it hears of any file: it can
//! compute, and nothing else. Whatever it needs it asks the host for.
//!
//! The page does what is Galley's; this passes on what page and host say to each other.

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use galley_core::units::ImageId;
use galley_page::{Colors, News, Opened, Page as Sheet, Work};
use galley_view::copying::{COPY_DOCUMENT, Choice};
use galley_view::highlighting::{Step, before_the_lock};
use galley_view::image::ImageSource;
use galley_view::links;
use galley_view::loading::{loaded, nothing};
use paranoid_ui::{Id, Point, Response, Size, Ui, UiError};
use paranoid_ui_forme_program::forme::{Action, Board, Place, Text, Where};
use paranoid_ui_forme_program::{Arena, Ask, Desk, Opened as File, Page, Slice, start};

// An image that its decoder panics at must cost that image only.
#[cfg(panic = "abort")]
compile_error!("galley-forme must unwind: build it with --profile release-next");

#[global_allocator]
static ARENA: Arena = Arena::new();

/// The menu's first number. The others follow, in the menu's order.
const FIRST: u32 = 1;

/// Before the number of an image in a state: it was about to be decoded, or did end a process like this.
/// The page's own words are all numbers but the first few, and it passes over this one.
const DOUBTED: char = 'i';
/// The same for a code block. Without a number: some block was being coloured. To name each in every
/// state would be much to tell a host, so that is done only by a process that was given such a state.
const DOUBTED_CODE: char = 'c';

/// The kinds of work, each with a cost of its own (`Slice`), and what is counted of it.
const LAY_OUT: u8 = 1;
const LOAD_GRAMMARS: u8 = 2;
const FIRST_LINE: u8 = 3;
const COLOR: u8 = 4;
const DECODE: u8 = 5;
const DRAW: u8 = 6;
/// Bytes or pixels to a unit, as single ones cost less than the least that a `Slice` counts. One is
/// added for what a leaf, a line or a picture costs however small it is.
const TO_A_UNIT: usize = 64;

struct Galley {
    sheet: Id<Sheet>,
    /// The file's name and text; none before the first.
    file: Option<(String, Vec<u8>)>,
    /// The images asked for, for the text shown now.
    asked: Vec<(Ask, ImageId)>,
    /// Files of images that are still to be decoded.
    arrived: VecDeque<(ImageId, Vec<u8>)>,
    /// The one that is being decoded or drawn. The state says so before it begins: if it takes longer than the
    /// host waits, the next process is given that state, and leaves this image out.
    trying: Option<ImageId>,
    /// Those that were left out, by their numbers.
    left_out: BTreeSet<usize>,
    /// The code that is being coloured, as the last state had it.
    coloring: Coloring,
    /// Name each block before it is coloured.
    is_careful: bool,
    /// The code blocks that are left plain, by their numbers.
    plain: BTreeSet<usize>,
    /// What the menu offered last can copy.
    choices: Vec<String>,
    /// The page is as it was when it was last asked what it needs for what is in sight.
    is_looked_at: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Coloring {
    #[default]
    Nothing,
    Something,
    Block(usize),
}

type Said<'a> = Desk<'a, News>;

impl Galley {
    /// Has the page do something.
    fn sheet(
        &self,
        desk: &mut Said<'_>,
        change: impl FnOnce(&mut Sheet) -> Response<News>,
    ) -> Result<(), UiError> {
        desk.ui.update_view(self.sheet, change)
    }

    /// Something else may be in sight: colours and images are seen to in `work`.
    fn look_again(&mut self, desk: &mut Said<'_>) {
        self.is_looked_at = false;
        desk.begin_work();
    }

    fn want(
        &mut self,
        desk: &mut Said<'_>,
        image: ImageId,
        source: &ImageSource,
    ) -> Result<(), UiError> {
        if self.left_out.contains(&image.index()) {
            return self.sheet(desk, |sheet| sheet.leave_out(image));
        }
        let ask = match source {
            ImageSource::Path(path) => desk.want_file(&links::written(path)),
            ImageSource::Url(address) => desk.want_image(address),
        };
        if let Some(ask) = ask {
            self.asked.push((ask, image));
            return Ok(());
        }
        // Too many, or no name that a host takes.
        self.give(desk, image, None)
    }

    fn give(
        &self,
        desk: &mut Said<'_>,
        image: ImageId,
        file: Option<Vec<u8>>,
    ) -> Result<(), UiError> {
        desk.begin_work();
        self.sheet(desk, |sheet| {
            sheet.take_image(image, file);
            Response::none()
        })
    }

    fn open_menu(&mut self, desk: &mut Said<'_>, at: Point, choices: Vec<Choice>) {
        let source = self.file.as_ref();
        let source = source.map(|(_, text)| String::from_utf8_lossy(text).into_owned());
        let whole = source.map(|text| Choice {
            label: COPY_DOCUMENT,
            text,
        });
        let choices: Vec<Choice> = choices.into_iter().chain(whole).collect();
        let numbers = FIRST..;
        let actions = numbers
            .clone()
            .zip(&choices)
            .map(|(number, choice)| Action {
                number,
                // The host writes "Copy" itself.
                label: Text::cut(choice.label.trim_start_matches("Copy").trim_start()),
                shortcut: Text::default(),
                is_usable: true,
                check: None,
                copies: true,
            });
        desk.actions(actions.collect());
        let place = Place { x: at.x, y: at.y };
        desk.menu(place, numbers.take(choices.len()).collect());
        self.choices = choices.into_iter().map(|choice| choice.text).collect();
    }

    fn tell_state(&self, desk: &mut Said<'_>, jumped: bool) -> Result<(), UiError> {
        let state = desk.ui.view(self.sheet)?.state();
        let trying = self.trying.map(ImageId::index);
        let mut doubted = String::new();
        for image in self.left_out.iter().copied().chain(trying) {
            // Writing to a string cannot fail.
            write!(doubted, " {DOUBTED}{image}").unwrap_or_default();
        }
        let block = match self.coloring {
            Coloring::Block(block) => Some(block),
            Coloring::Something | Coloring::Nothing => None,
        };
        for block in self.plain.iter().copied().chain(block) {
            write!(doubted, " {DOUBTED_CODE}{block}").unwrap_or_default();
        }
        if self.coloring == Coloring::Something {
            write!(doubted, " {DOUBTED_CODE}").unwrap_or_default();
        }
        if !desk.state(format!("{state}{doubted}").as_bytes(), jumped) {
            // Thousands of open details. Where the reader is matters more.
            let place: Vec<&str> = state.split(' ').take(3).collect();
            desk.state(format!("{}{doubted}", place.join(" ")).as_bytes(), jumped);
        }
        Ok(())
    }

    /// Announces the code that is coloured next. Returns whether it did, which ends the answer too.
    fn next_code(&mut self, desk: &mut Said<'_>) -> Result<bool, UiError> {
        let mut next = Coloring::Nothing;
        if self.is_careful {
            self.sheet(desk, |sheet| {
                next = sheet.next_code().map_or(Coloring::Nothing, Coloring::Block);
                Response::none()
            })?;
        } else if desk.ui.view(self.sheet)?.has_code() {
            next = Coloring::Something;
        }
        if next == self.coloring {
            return Ok(false);
        }
        self.coloring = next;
        self.tell_state(desk, false)?;
        Ok(next != Coloring::Nothing)
    }

    /// Announces the next image, or has the page decode the one that was. Returns whether it only
    /// announced: that is to reach the host first, and so ends the answer.
    fn next_image(&mut self, desk: &mut Said<'_>) -> Result<bool, UiError> {
        let next = match self.arrived.front() {
            Some((image, _)) => Some(*image),
            // A drawing is made once more, in the size it is shown at.
            None => desk.ui.view(self.sheet)?.next_drawing(),
        };
        let Some(image) = next else {
            return Ok(false);
        };
        if self.trying != Some(image) {
            self.trying = Some(image);
            self.tell_state(desk, false)?;
            return Ok(true);
        }
        if let Some((image, file)) = self.arrived.pop_front() {
            self.give(desk, image, Some(file))?;
        }
        Ok(false)
    }
}

/// What a state has doubts about: the numbers of the images, or of the code blocks.
fn doubted(state: &[u8], mark: char) -> BTreeSet<usize> {
    let words = str::from_utf8(state).unwrap_or_default().split(' ');
    words
        .filter_map(|word| word.strip_prefix(mark)?.parse().ok())
        .collect()
}

/// What a step was, and how much of it, for `Slice`.
fn cost(work: Work) -> (u8, u64) {
    let units = |count: usize| u64::try_from(count / TO_A_UNIT).unwrap_or(u64::MAX - 1) + 1;
    match work {
        Work::Leaf(bytes) => (LAY_OUT, units(bytes)),
        Work::Code(Step::Grammars) => (LOAD_GRAMMARS, 1),
        Work::Code(Step::First) => (FIRST_LINE, 1),
        Work::Code(Step::Bytes(bytes)) => (COLOR, units(bytes)),
        Work::Image(bytes) => (DECODE, units(bytes)),
        Work::Picture(pixels) => (DRAW, units(pixels)),
    }
}

/// Whether the size of such work says little of the time it takes, so that no measure of it holds. One
/// of these is done to a slice, or several would keep the host waiting until it gives up. The first
/// line in a language makes its patterns, for up to a fifth of a second, and in one seen before it
/// takes nothing. An image of 600 KB may have 40 million pixels, and a drawing of 1 KB may take
/// seconds (all measured, 2026-12-28).
const fn is_unforeseeable(kind: u8) -> bool {
    matches!(kind, LOAD_GRAMMARS | FIRST_LINE | DECODE | DRAW)
}

impl Page for Galley {
    type Message = News;

    fn new(ui: &mut Ui<News>) -> Result<Self, UiError> {
        let opened = Opened {
            // One without a file would show the welcome.
            path: Some(PathBuf::new()),
            anchor: None,
            offline: false,
            colors: Colors::new(false),
            zoom: 1.0,
            bare: false,
            color_all: false,
            alone: true,
        };
        // Nobody is told anything by a thread, as there is none.
        let sheet = Sheet::new(nothing(), opened, Arc::new(|_| false));
        let sheet = ui.add_view(ui.root(), sheet, Size::new(1, 1))?;
        ui.focus(sheet)?;
        Ok(Self {
            sheet,
            file: None,
            asked: Vec::new(),
            arrived: VecDeque::new(),
            trying: None,
            left_out: BTreeSet::new(),
            coloring: Coloring::Nothing,
            is_careful: false,
            plain: BTreeSet::new(),
            choices: Vec::new(),
            is_looked_at: false,
        })
    }

    fn open(&mut self, desk: &mut Said<'_>, file: File) -> Result<(), UiError> {
        self.asked.clear();
        self.arrived.clear();
        self.trying = None;
        self.choices.clear();
        self.look_again(desk);
        let document = loaded(&file.contents);
        let is_again = self
            .file
            .as_ref()
            .is_some_and(|(name, _)| *name == file.name);
        self.file = Some((file.name.clone(), file.contents));
        // Of another text the numbers mean other images.
        let state = if is_again { &[] } else { file.state.as_slice() };
        self.left_out = doubted(state, DOUBTED);
        self.plain = doubted(state, DOUBTED_CODE);
        self.coloring = Coloring::Nothing;
        let mut words = str::from_utf8(state).unwrap_or_default().split(' ');
        self.is_careful = words.any(|word| word.starts_with(DOUBTED_CODE));
        if is_again {
            // It was saved: from the text that is in sight on.
            return self.sheet(desk, |sheet| sheet.replace(document));
        }
        desk.title(&file.name);
        let plain = &self.plain;
        self.sheet(desk, |sheet| {
            let shown = sheet.show(document, file.name.into());
            if plain.is_empty() {
                return shown;
            }
            sheet.leave_code(plain);
            sheet.show_notice("Some code has no colours, as that took too long.".to_owned())
        })?;
        if !file.state.is_empty() {
            return self.go(desk, &file.state);
        }
        if !file.place.is_empty() {
            return self.sheet(desk, |sheet| sheet.go_to_heading(&file.place));
        }
        Ok(())
    }

    fn update(&mut self, desk: &mut Said<'_>, message: News) -> Result<(), UiError> {
        match message {
            News::Laid => self.look_again(desk),
            News::Moved { jumped } => {
                self.look_again(desk);
                self.tell_state(desk, jumped)?;
            }
            News::WantImage(image, source) => self.want(desk, image, &source)?,
            News::TryAgain(images) => {
                for image in images {
                    self.left_out.remove(&image.index());
                }
                self.look_again(desk);
                self.tell_state(desk, false)?;
            }
            News::Follow(address) => desk.follow(&address, Where::Here),
            News::Under(address) => desk.link_under_mouse(address.as_deref()),
            News::Menu(at, choices) => self.open_menu(desk, at, choices),
            News::Copy(text) => {
                if !desk.copy(Board::Clipboard, text) {
                    desk.notice("That is too much to copy.");
                }
            }
            News::Selected(text) => {
                // Too much is not worth a word: the clipboard is the one that was asked for.
                desk.copy(Board::Primary, text);
            }
            News::Told(what) => self.sheet(desk, |sheet| sheet.show_notice(what))?,
            // The page shows its notices itself. The rest is for a page with a window or threads.
            News::Noticed(_)
            | News::AllLaid(_)
            | News::Made(_)
            | News::ReachedEnd
            | News::Reload
            | News::Open(_)
            | News::OpenFile { .. }
            | News::OtherFile(_)
            | News::Uri(_)
            | News::Close => {}
        }
        Ok(())
    }

    fn go(&mut self, desk: &mut Said<'_>, state: &[u8]) -> Result<(), UiError> {
        self.look_again(desk);
        // What is no text is no state of ours.
        let state = str::from_utf8(state).unwrap_or_default();
        self.sheet(desk, |sheet| sheet.go(state))
    }

    fn act(&mut self, desk: &mut Said<'_>, number: u32) -> Result<(), UiError> {
        let index = number.checked_sub(FIRST);
        let index = index.and_then(|index| usize::try_from(index).ok());
        if let Some(text) = index.and_then(|index| self.choices.get(index))
            && !desk.copy(Board::Clipboard, text.clone())
        {
            desk.notice("That is too much to copy.");
        }
        Ok(())
    }

    fn answer(
        &mut self,
        desk: &mut Said<'_>,
        ask: Ask,
        bytes: Option<Vec<u8>>,
    ) -> Result<(), UiError> {
        // One for the text before this one is no longer known.
        let Some(index) = self.asked.iter().position(|(asked, _)| *asked == ask) else {
            return Ok(());
        };
        let (_, image) = self.asked.swap_remove(index);
        let Some(bytes) = bytes else {
            return self.give(desk, image, None);
        };
        self.arrived.push_back((image, bytes));
        desk.begin_work();
        Ok(())
    }

    fn work(&mut self, desk: &mut Said<'_>, slice: &mut Slice) -> Result<bool, UiError> {
        if !std::mem::replace(&mut self.is_looked_at, true) {
            self.sheet(desk, Sheet::after_frame)?;
        }
        if self.next_code(desk)? || self.next_image(desk)? {
            return Ok(true);
        }
        let mut is_tried = false;
        self.sheet(desk, |sheet| {
            sheet.work(&mut |work| {
                let (kind, units) = cost(work);
                is_tried |= matches!(kind, DECODE | DRAW);
                slice.go_on(kind, units) && !is_unforeseeable(kind)
            })
        })?;
        if is_tried && self.trying.take().is_some() {
            self.tell_state(desk, false)?;
        }
        if self.coloring != Coloring::Nothing && !desk.ui.view(self.sheet)?.has_code() {
            self.coloring = Coloring::Nothing;
            self.tell_state(desk, false)?;
        }
        Ok(!self.arrived.is_empty() || desk.ui.view(self.sheet)?.has_work())
    }
}

fn main() {
    before_the_lock();
    start::<Galley>(&ARENA)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_names_what_is_doubted() {
        let state = b"1 54 29 0 2 i7 i12 c3 c";
        assert_eq!(doubted(state, DOUBTED), BTreeSet::from([7, 12]));
        assert_eq!(doubted(state, DOUBTED_CODE), BTreeSet::from([3]));
        assert_eq!(doubted(b"1 top 0", DOUBTED), BTreeSet::new());
        assert_eq!(doubted(b"i i-1 ix \xff i3", DOUBTED), BTreeSet::new());
    }

    #[test]
    fn no_step_is_free_and_more_of_it_costs_more() {
        // One that cost nothing could be repeated for ever in one slice.
        let of_size: [fn(usize) -> Work; 4] = [
            Work::Leaf,
            |bytes| Work::Code(Step::Bytes(bytes)),
            Work::Image,
            Work::Picture,
        ];
        let mut kinds = Vec::new();
        for work in of_size {
            let (kind, least) = cost(work(0));
            assert_eq!(least, 1);
            assert_eq!(cost(work(10 * TO_A_UNIT)), (kind, 11));
            kinds.push(kind);
        }
        for step in [Step::Grammars, Step::First] {
            let (kind, units) = cost(Work::Code(step));
            assert_eq!(units, 1);
            kinds.push(kind);
        }
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), 6, "each kind is timed by itself");
    }
}

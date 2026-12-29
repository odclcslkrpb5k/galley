//! The page in a real `Ui`, without a display: that it is laid out whatever the toolkit asks first.
#![expect(clippy::expect_used, reason = "a test stops at what should not happen")]

use std::fmt::Write as _;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use galley_page::{Colors, News, Opened, Page, Work};
use galley_view::image::ImageSource;
use galley_view::loading::loaded;
use paranoid_ui::{
    Event, Fonts, Id, Key, Modifiers, MouseButton, Point, Response, Size, TextSize, Ui,
};

const SIZE: Size = Size::new(600, 400);
/// Far more than threads need to lay these documents out, on a busy machine too.
const PATIENCE: Duration = Duration::from_secs(20);

/// So many paragraphs that wrap, so that the width matters.
fn text(paragraphs: usize) -> Vec<u8> {
    let mut text = String::new();
    for number in 0..paragraphs {
        writeln!(
            text,
            "Paragraph {number}. {}\n",
            "Some words to wrap. ".repeat(20)
        )
        .expect("a string takes all");
    }
    text.into_bytes()
}

struct Shown {
    ui: Ui<News>,
    page: Id<Page>,
    news: Receiver<News>,
}

impl Shown {
    fn new(text: &[u8]) -> Self {
        Self::with(text, false)
    }

    fn with(text: &[u8], alone: bool) -> Self {
        let fonts = Fonts::system("DejaVu Sans", TextSize::pixels(13)).expect("fonts");
        let mut ui = Ui::new(fonts).expect("a ui");
        let (tell, news) = channel();
        let tell = Mutex::new(tell);
        let opened = Opened {
            path: Some("/nonexistent/a.md".into()),
            anchor: None,
            offline: !alone,
            colors: Colors::new(false),
            zoom: 1.0,
            bare: false,
            color_all: true,
            alone,
        };
        let page = Page::new(
            loaded(text),
            opened,
            Arc::new(move |news| tell.lock().expect("a sender").send(news).is_ok()),
        );
        let page = ui.add_view(ui.root(), page, Size::new(1, 1)).expect("room");
        ui.focus(page).expect("the page is there");
        Self { ui, page, news }
    }

    /// The height of the whole page once all of it is laid out, in a window of this size.
    fn height(&mut self, size: Size) -> i64 {
        self.ui.layout(size);
        while !self.page().is_complete() {
            let news = self
                .news
                .recv_timeout(PATIENCE)
                .expect("nobody lays it out");
            if let News::AllLaid(laid) = news {
                self.ui
                    .update_view(self.page, |page| page.take(&laid))
                    .expect("the page is there");
            }
            self.ui.layout(size);
        }
        self.page().height()
    }

    /// Lays it out once, or until all of it is done.
    fn begin(&mut self, is_done: bool) {
        self.ui.layout(SIZE);
        if is_done {
            self.height(SIZE);
        }
    }

    fn page(&self) -> &Page {
        self.ui.view(self.page).expect("the page is there")
    }

    fn replace(&mut self, text: &[u8]) {
        self.ui
            .update_view(self.page, |page| page.replace(loaded(text)))
            .expect("the page is there");
    }
}

/// Short enough for no scrollbar; a little and far too high for the view; and long enough for threads.
const LENGTHS: [usize; 4] = [1, 8, 30, 100];

#[test]
fn a_file_read_again_is_laid_out_as_if_it_were_opened() {
    let fresh = LENGTHS.map(|length| Shown::new(&text(length)).height(SIZE));
    assert!(fresh.is_sorted_by(|a, b| a < b), "{fresh:?}");
    for from in LENGTHS {
        for (to, height) in LENGTHS.into_iter().zip(fresh) {
            // Saved so many times, once all was laid out or before.
            for (saves, is_done) in [(1, true), (1, false), (2, true), (2, false)] {
                let mut shown = Shown::new(&text(from));
                shown.begin(is_done);
                for _ in 1..saves {
                    shown.replace(&text(to));
                    shown.begin(is_done);
                }
                shown.replace(&text(to));
                let what = format!("from {from} to {to} paragraphs, {saves} saves, {is_done}");
                assert_eq!(shown.height(SIZE), height, "{what}");
            }
        }
    }
}

#[test]
fn a_window_of_another_size_has_the_page_laid_out_for_it() {
    let wide = Size::new(900, 500);
    for length in LENGTHS {
        let fresh = Shown::new(&text(length)).height(wide);
        for is_done in [true, false] {
            let mut shown = Shown::new(&text(length));
            shown.begin(is_done);
            assert_eq!(shown.height(wide), fresh, "{length} paragraphs, {is_done}");
        }
    }
}

/// Code, tables and closed details among the text.
fn mixed(parts: usize) -> Vec<u8> {
    let mut mixed = Vec::new();
    for number in 0..parts {
        mixed.extend(text(3));
        let part = format!(
            "```rust\nfn f{number}() -> u8 {{ 1 }}\n// Done.\n```\n\n\
             | a | b |\n|---|---|\n| {number} | some words in a cell |\n\n\
             <details><summary>More</summary>\n\nHidden {number}.\n\n</details>\n\n"
        );
        mixed.extend(part.into_bytes());
    }
    mixed
}

#[test]
fn alone_it_comes_to_the_same_a_step_at_a_time() {
    let text = mixed(40);
    let mut threaded = Shown::new(&text);
    let height = threaded.height(SIZE);
    for steps in [1, 7, usize::MAX] {
        let mut shown = Shown::with(&text, true);
        shown.ui.layout(SIZE);
        shown
            .ui
            .update_view(shown.page, Page::after_frame)
            .expect("the page is there");
        let (mut slices, mut leaves, mut code) = (0, 0, 0);
        while shown.page().has_work() {
            slices += 1;
            assert!(slices < 10_000, "it never ends");
            let mut left = steps;
            let mut go_on = |work| {
                match work {
                    Work::Leaf(_) => leaves += 1,
                    Work::Code(_) => code += 1,
                    Work::Image(_) | Work::Picture(_) => {}
                }
                assert!(left > 0, "it went on when told not to");
                left -= 1;
                left > 0
            };
            shown
                .ui
                .update_view(shown.page, |page| page.work(&mut go_on))
                .expect("the page is there");
            shown.ui.layout(SIZE);
        }
        assert!(shown.page().is_complete());
        assert_eq!(shown.page().height(), height, "{steps} steps at a time");
        assert_eq!(leaves, shown.page().counts().leaves);
        assert_eq!(shown.page().counts().mismatches, 0);
        // The grammars, and two lines in each of the forty blocks.
        assert_eq!((code, shown.page().highlights().highlighted), (81, 40));
        assert!(
            shown.news.try_recv().is_err(),
            "a thread had something to say"
        );
    }
}

#[test]
fn alone_it_asks_for_images_and_draws_them() {
    const DOT: &[u8] = include_bytes!("data/dot.png");
    let text = "![a](dot.png)\n\n<img src=\"dot.png\" width=\"50\">\n\n![b](https://x.org/b.png)\n";
    let mut shown = Shown::with(text.as_bytes(), true);
    shown.ui.layout(SIZE);
    let (mut asked, mut pixels) = (Vec::new(), 0);
    for _ in 0..4 {
        // What a host does: a picture is painted, then its answers are given, then there is time to work.
        shown
            .ui
            .update_view(shown.page, Page::after_frame)
            .expect("the page is there");
        for news in shown.ui.take_messages() {
            if matches!(news, News::Laid) {
                continue;
            }
            let News::WantImage(image, source) = news else {
                panic!("something else: {news:?}");
            };
            let file = matches!(&source, ImageSource::Path(_)).then(|| DOT.to_vec());
            asked.push(source);
            shown
                .ui
                .update_view(shown.page, |page| {
                    page.take_image(image, file);
                    Response::none()
                })
                .expect("the page is there");
        }
        let mut go_on = |work| {
            if let Work::Picture(made) = work {
                pixels += made;
            }
            false
        };
        while shown.page().has_work() {
            shown
                .ui
                .update_view(shown.page, |page| page.work(&mut go_on))
                .expect("the page is there");
        }
        shown.ui.layout(SIZE);
    }
    let url = ImageSource::Url("https://x.org/b.png".to_owned());
    assert_eq!(asked, [ImageSource::Path("dot.png".to_owned()), url]);
    let counts = shown.page().images();
    assert_eq!((counts.loaded, counts.failed, counts.loading), (2, 1, 0));
    assert!(pixels >= 50, "the wide one was made in its size: {pixels}");
    assert!(
        shown.news.try_recv().is_err(),
        "a thread had something to say"
    );
}

impl Shown {
    fn event(&mut self, event: Event) -> Vec<News> {
        self.ui.event(event);
        self.ui.layout(SIZE);
        let mut news = self.ui.take_messages();
        news.retain(|news| !matches!(news, News::Laid));
        news
    }

    fn key(&mut self, key: Key, held: Modifiers) -> Vec<News> {
        self.event(Event::Key(key, held))
    }

    fn go(&mut self, state: &str) {
        self.ui
            .update_view(self.page, |page| page.go(state))
            .expect("the page is there");
        self.ui.layout(SIZE);
    }
}

#[test]
fn alone_it_can_be_left_and_gone_back_to() {
    let text = mixed(30);
    let mut shown = Shown::with(&text, true);
    shown.ui.layout(SIZE);
    assert_eq!(shown.page().state(), "1 top 0");
    let mut states = Vec::new();
    for _ in 0..3 {
        let news = shown.key(Key::PageDown, Modifiers::default());
        assert!(
            matches!(news.as_slice(), [News::Moved { jumped: false }]),
            "{news:?}"
        );
        states.push((shown.page().state(), shown.page().top_leaf()));
    }
    // In the same page, and in one that is not laid out yet.
    for (state, leaf) in &states {
        shown.go(state);
        assert_eq!(
            (&shown.page().state(), shown.page().top_leaf()),
            (state, *leaf)
        );
        let mut anew = Shown::with(&text, true);
        anew.go(state);
        assert_eq!(
            (&anew.page().state(), anew.page().top_leaf()),
            (state, *leaf)
        );
    }
    // In one that shows another file by then, as a host has it.
    for (state, leaf) in &states {
        let mut other = Shown::with(b"", true);
        other.ui.layout(SIZE);
        other
            .ui
            .update_view(other.page, |page| page.show(loaded(&text), "/b.md".into()))
            .expect("the page is there");
        other.go(state);
        assert_eq!(
            (&other.page().state(), other.page().top_leaf()),
            (state, *leaf)
        );
    }
    // With details open, which are part of it.
    shown.go("1 top 0 0 2");
    assert_eq!(shown.page().state(), "1 top 0 0 2");
    // What is none, or from another file.
    for odd in [
        "",
        "2 5 0",
        "1",
        "1 5",
        "1 99999999999999999999 0",
        "1 -1 x 7777",
    ] {
        shown.go(odd);
    }
    shown.go("1 123456 1000");
    assert!(shown.page().top_leaf() < shown.page().counts().leaves);
}

#[test]
fn a_file_is_opened_at_a_heading() {
    let mut text = text(60);
    text.extend_from_slice(b"# There\n\n");
    text.extend(self::text(60));
    let mut shown = Shown::with(b"", true);
    shown.ui.layout(SIZE);
    let open = |page: &mut Page| {
        drop(page.show(loaded(&text), "/b.md".into()));
        page.go_to_heading("there")
    };
    shown
        .ui
        .update_view(shown.page, open)
        .expect("the page is there");
    shown.ui.layout(SIZE);
    assert_eq!(shown.page().top_leaf(), 60);
}

#[test]
fn alone_it_leaves_to_the_host_what_is_the_hosts() {
    let mut shown = Shown::with(b"[a link](other.md#x) and [out](https://x.org/)\n", true);
    shown.ui.layout(SIZE);
    let control = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    // Closing and reading again.
    for (key, held) in [(Key::Char('w'), control), (Key::F(5), Modifiers::default())] {
        assert!(shown.key(key, held).is_empty(), "{key:?}");
    }
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    for (key, held) in [(Key::Menu, Modifiers::default()), (Key::F(10), shift)] {
        let news = shown.key(key, held);
        let [News::Menu(_, choices)] = news.as_slice() else {
            panic!("no menu: {news:?}");
        };
        // The host offers a link's address itself, so that it is the one that was seen.
        let labels: Vec<_> = choices.iter().map(|choice| choice.label).collect();
        assert_eq!(labels, ["Copy paragraph"], "{key:?}");
    }
    // The first link is at the start of the first line: found by moving over it, then clicked.
    let at = (0..60).step_by(4).map(|y| Point::new(60, y));
    let mut under = at.map(|at| (at, shown.event(Event::PointerMoved(at))));
    let (at, news) = under
        .find(|(_, news)| !news.is_empty())
        .expect("a link under the pointer");
    drop(under);
    assert!(
        matches!(news.as_slice(), [News::Under(Some(address))] if address == "other.md#x"),
        "{news:?}"
    );
    shown.event(Event::Pressed(
        at,
        MouseButton::Left,
        Modifiers::default(),
        0,
    ));
    let news = shown.event(Event::Released(at, MouseButton::Left));
    assert!(
        matches!(news.as_slice(), [News::Follow(address)] if address == "other.md#x"),
        "{news:?}"
    );
    let news = shown.event(Event::PointerMoved(Point::new(40, 300)));
    assert!(matches!(news.as_slice(), [News::Under(None)]), "{news:?}");
}

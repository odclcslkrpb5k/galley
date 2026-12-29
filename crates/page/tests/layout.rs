//! The page in a real `Ui`, without a display: that it is laid out whatever the toolkit asks first.
#![expect(clippy::expect_used, reason = "a test stops at what should not happen")]

use std::fmt::Write as _;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use galley_page::{Colors, News, Opened, Page};
use galley_view::loading::loaded;
use paranoid_ui::{Fonts, Id, Size, TextSize, Ui};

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
        let fonts = Fonts::system("DejaVu Sans", TextSize::pixels(13)).expect("fonts");
        let mut ui = Ui::new(fonts).expect("a ui");
        let (tell, news) = channel();
        let tell = Mutex::new(tell);
        let opened = Opened {
            path: Some("/nonexistent/a.md".into()),
            anchor: None,
            offline: true,
            colors: Colors::new(false),
            zoom: 1.0,
            bare: false,
            color_all: false,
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

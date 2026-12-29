//! The program as a host has it: a process of its own, locked in. Whatever it does that the lock
//! forbids ends it, and the host says so; each test here fails when it does.
#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::wildcard_enum_match_arm,
    reason = "a test stops at what should not happen"
)]

use std::fmt::Write as _;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paranoid_ui::{
    Canvas, Event, Family, Fonts, GivenFont, Id, Key, Modifiers, MouseButton, Point, Rect,
    Response, Size, TextSize, Ui,
};
use paranoid_ui_chase::{Chase, ChaseNews, Formes, Program, Shown, Told};

const ROOM: Size = Size::new(500, 400);
/// Far more than any of this needs, on a busy machine too.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long to wait for news before looking at the picture again.
const A_MOMENT: Duration = Duration::from_millis(10);
const PLAIN: Modifiers = Modifiers {
    shift: false,
    ctrl: false,
    alt: false,
    logo: false,
};
/// How far apart a pixel's strongest and weakest colour are, at least, in a coloured word. The page,
/// its plain text and its frames are nearly grey.
const COLORFUL: u8 = 100;

#[derive(Clone, Debug)]
enum Message {
    Chase(ChaseNews),
    Told(Told),
}

struct Host {
    ui: Ui<Message>,
    chase: Id<Chase<Message>>,
    news: Receiver<Message>,
    told: Vec<Told>,
    /// How often it may end and be started again.
    may_end: usize,
}

fn font(file: &str, family: Family) -> GivenFont {
    let path = format!("/usr/share/fonts/truetype/dejavu/{file}.ttf");
    GivenFont {
        data: std::fs::read(path).expect("the container has it").into(),
        index: 0,
        family,
        bold: false,
        italic: false,
    }
}

impl Host {
    fn open(contents: &str, state: &[u8]) -> Self {
        let fonts = [
            font("DejaVuSans", Family::Interface),
            font("DejaVuSansMono", Family::Mono),
        ];
        let (sender, news) = channel();
        let sender = Mutex::new(sender);
        let send = move |message| sender.lock().expect("a sender").send(message).is_ok();
        let chase = Chase::new(Message::Chase, send).on_told(Message::Told);
        let given = Fonts::given(&fonts, Vec::new(), TextSize::pixels(13)).expect("fonts");
        let mut ui = Ui::new(given).expect("a ui");
        let chase = ui
            .add_view(ui.root(), chase, Size::new(10, 10))
            .expect("room");
        ui.focus(chase).expect("it is there");
        ui.layout(ROOM);
        let formes = Formes::new(&fonts, ROOM).expect("fonts for formes");
        let program = Program::new("Galley", env!("CARGO_BIN_EXE_galley-forme"));
        let file = Shown {
            name: "a.md".into(),
            media: "text/markdown".into(),
            place: String::new(),
            state: state.to_vec(),
            contents: Arc::new(contents.as_bytes().to_vec()),
        };
        ui.update_view(chase, |chase| chase.open(&formes, &program, file))
            .expect("it is there");
        Self {
            ui,
            chase,
            news,
            told: Vec::new(),
            may_end: 0,
        }
    }

    /// Passes on what has come, once.
    fn turn(&mut self) {
        self.ui.layout(ROOM);
        let news = self.news.recv_timeout(A_MOMENT).ok();
        for message in self.ui.take_messages().into_iter().chain(news) {
            match message {
                Message::Chase(news) => self
                    .ui
                    .update_view(self.chase, |chase| chase.hear(news))
                    .expect("it is there"),
                Message::Told(Told::Restarted { .. }) if self.may_end > 0 => self.may_end -= 1,
                Message::Told(Told::Restarted { why, log } | Told::GivenUp { why, log }) => {
                    panic!("it ended: {why}\n{log}")
                }
                Message::Told(told) => self.told.push(told),
            }
        }
        self.ui
            .advance(self.ui.next_due().unwrap_or_default().min(A_MOMENT));
    }

    /// The first that is told and that `find` takes. What came before it is forgotten.
    fn until<T>(&mut self, find: impl Fn(&Told) -> Option<T>) -> T {
        let begun = Instant::now();
        loop {
            if let Some((index, found)) = self
                .told
                .iter()
                .enumerate()
                .find_map(|(index, told)| Some((index, find(told)?)))
            {
                self.told.drain(..=index);
                return found;
            }
            assert!(begun.elapsed() < PATIENCE, "only {:?}", self.told);
            self.turn();
        }
    }

    fn picture(&mut self) -> Vec<u8> {
        self.ui.layout(ROOM);
        self.ui.event(Event::Exposed(Rect::of(ROOM)));
        let mut canvas = Canvas::new(ROOM).expect("memory");
        self.ui.paint(&mut canvas);
        canvas.rows(Rect::of(ROOM)).to_vec()
    }

    fn until_picture(&mut self, what: &str, is_it: impl Fn(&[u8]) -> bool) {
        let begun = Instant::now();
        while !is_it(&self.picture()) {
            assert!(begun.elapsed() < PATIENCE, "never seen: {what}");
            self.turn();
        }
    }

    fn answer(&mut self, ask: u32, bytes: Option<Vec<u8>>) {
        self.ui
            .update_view(self.chase, |chase| {
                chase.answer(ask, bytes);
                Response::none()
            })
            .expect("it is there");
    }
}

fn colorful(picture: &[u8]) -> usize {
    let is_colorful = |pixel: &&[u8; 4]| {
        let colors = pixel.iter().take(3);
        let most = colors.clone().max().copied().unwrap_or_default();
        most.saturating_sub(colors.min().copied().unwrap_or_default()) >= COLORFUL
    };
    picture
        .as_chunks::<4>()
        .0
        .iter()
        .filter(is_colorful)
        .count()
}

/// A picture without the scrollbar at its right, whose size depends on how much is laid out by then.
fn text_of(picture: &[u8]) -> Vec<&[[u8; 4]]> {
    const SCROLLBAR: usize = 40;
    let pixels = picture.as_chunks::<4>().0;
    let width = usize::try_from(ROOM.w()).expect("a small width");
    let rows = pixels.chunks_exact(width);
    rows.filter_map(|row| row.get(..width - SCROLLBAR))
        .collect()
}

fn paragraphs() -> String {
    (0..200).fold(String::new(), |mut all, number| {
        writeln!(all, "Paragraph {number}.\n").expect("a string takes all");
        all
    })
}

#[test]
fn code_is_colored_in_the_lock() {
    // Grammars of several kinds, as each may be the one that needs something of the system.
    let text = "```rust\nfn main() { let a = \"b\"; }\n```\n\n```python\ndef a(): return 'b'\n```\n\n\
                ```html\n<p class=\"a\"><script>let a = 1;</script></p>\n```\n\n\
                ```sh\nif true; then echo \"$HOME\"; fi\n```\n";
    let mut host = Host::open(text, b"");
    host.until(|told| (*told == Told::Title("a.md".into())).then_some(()));
    host.until_picture("coloured code", |picture| colorful(picture) > 0);
    // All of it: nothing more changes, and it still answers.
    host.ui.event(Event::Key(Key::F(5), PLAIN));
    host.until(|told| matches!(told, Told::Unused(Key::F(5), _)).then_some(()));
}

#[test]
fn images_are_asked_for_and_shown() {
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"90\" height=\"70\">\
               <path d=\"M0 0h90v70H0z\" fill=\"red\"/><text x=\"9\" y=\"50\">a</text></svg>";
    let text = "<img src=\"my%20dot.svg\" width=\"180\">\n\n![b](https://example.org/b.png)\n";
    let mut host = Host::open(text, b"");
    let (ask, name) = host.until(|told| match told {
        Told::WantFile { ask, name } => Some((*ask, name.clone())),
        _ => None,
    });
    assert_eq!(name, "my%20dot.svg", "as an address: the host decodes it");
    host.answer(ask, Some(svg.as_bytes().to_vec()));
    // Most of 90 by 70 pixels.
    host.until_picture("the drawing", |picture| colorful(picture) > 5000);
    // Twice its own size, for which it is drawn anew.
    // It was named each time before it could take too long: as a file, and in its size on the page.
    for expected in ["1 top 0 i0", "1 top 0", "1 top 0 i0", "1 top 0"] {
        assert_eq!(host.until(state), expected);
    }
}

#[test]
fn a_link_is_shown_and_followed() {
    let mut host = Host::open(&"[a link](b.md#c) ".repeat(200), b"");
    host.until_picture("links", |picture| colorful(picture) > 100);
    let at = Point::new(200, 200);
    host.ui.event(Event::PointerMoved(at));
    let shown = host.until(|told| match told {
        Told::Link(Some(address)) => Some(address.clone()),
        _ => None,
    });
    assert_eq!(shown, "b.md#c");
    // A link counts only once the user could read where it goes.
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_millis(500) {
        host.turn();
    }
    host.ui
        .event(Event::Pressed(at, MouseButton::Left, PLAIN, 0));
    host.ui.event(Event::Released(at, MouseButton::Left));
    let followed = host.until(|told| match told {
        Told::Follow { address, .. } => Some(address.clone()),
        _ => None,
    });
    assert_eq!(followed, "b.md#c");
}

#[test]
fn a_new_process_shows_the_place_that_the_last_one_told() {
    let mut host = Host::open(&paragraphs(), b"");
    host.until(|told| matches!(told, Told::Title(_)).then_some(()));
    let top = host.picture();
    for _ in 0..3 {
        host.ui.event(Event::Key(Key::PageDown, PLAIN));
    }
    host.ui.event(Event::Key(Key::F(5), PLAIN));
    // What was told last before the answer to F5 is where it stays.
    let mut state = Vec::new();
    while let Some(next) = host.until(|told| match told {
        Told::State { state, .. } => Some(Some(state.clone())),
        Told::Unused(..) => Some(None),
        _ => None,
    }) {
        state = next;
    }
    let there = host.picture();
    assert!(text_of(&there) != text_of(&top), "it has scrolled");
    let mut other = Host::open(&paragraphs(), &state);
    other.until_picture("the same place", |picture| {
        text_of(picture) == text_of(&there)
    });
}

#[test]
fn the_menu_offers_what_can_be_copied() {
    let mut host = Host::open(&"Some words. ".repeat(300), b"");
    host.until(|told| matches!(told, Told::Title(_)).then_some(()));
    let at = Point::new(200, 200);
    host.ui.event(Event::PointerMoved(at));
    host.ui
        .event(Event::Pressed(at, MouseButton::Right, PLAIN, 0));
    let labels = host.until(|told| match told {
        Told::Actions(actions) if !actions.is_empty() => {
            assert!(actions.iter().all(|action| action.copies));
            let label = |action: &paranoid_ui_chase::Action| action.label.as_str().to_owned();
            Some(actions.iter().map(label).collect::<Vec<_>>())
        }
        _ => None,
    });
    // The host writes "Copy" before each.
    assert_eq!(labels, ["paragraph", "document as Markdown"]);
}

#[test]
fn an_image_that_takes_too_long_costs_that_image_only() {
    // Each is blurred by itself, all of them far longer than the host waits.
    const BLURS: usize = 3000;
    let blur = "<path filter=\"url(#f)\" d=\"M0 0h2000v2000H0z\"/>";
    let slow = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2000\" height=\"2000\">\
         <filter id=\"f\"><feGaussianBlur stdDeviation=\"40\"/></filter>{}</svg>",
        blur.repeat(BLURS)
    );
    let good = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"90\" height=\"70\">\
                <path d=\"M0 0h90v70H0z\" fill=\"red\"/></svg>";
    let mut host = Host::open("![a](slow.svg)\n\n![b](good.svg)\n", b"");
    host.may_end = 1;
    let begun = Instant::now();
    while colorful(&host.picture()) < 5000 || host.may_end > 0 {
        let red = colorful(&host.picture());
        let left = host.may_end;
        assert!(begun.elapsed() < PATIENCE, "{red} red, {left} ends to come");
        host.turn();
        for told in std::mem::take(&mut host.told) {
            if let Told::WantFile { ask, name } = told {
                let file = if name == "good.svg" { good } else { &slow };
                host.answer(ask, Some(file.as_bytes().to_vec()));
            }
        }
    }
    // A click in its place asks for it again: by now the file may be another.
    let at = Point::new(56, 60);
    host.ui.event(Event::PointerMoved(at));
    host.ui
        .event(Event::Pressed(at, MouseButton::Left, PLAIN, 0));
    host.ui.event(Event::Released(at, MouseButton::Left));
    let ask = host.until(|told| match told {
        Told::WantFile { ask, name } if name == "slow.svg" => Some(*ask),
        _ => None,
    });
    host.answer(ask, Some(good.as_bytes().to_vec()));
    host.until_picture("both drawings", |picture| colorful(picture) > 10_000);
}

/// The next state that is told, as text.
fn state(told: &Told) -> Option<String> {
    match told {
        Told::State { state, .. } => Some(String::from_utf8_lossy(state).into_owned()),
        _ => None,
    }
}

#[test]
fn code_that_is_colored_is_named_in_the_state_meanwhile() {
    let text = "```rust\nfn a() {}\n```\n\n```python\ndef a(): pass\n```\n";
    let mut host = Host::open(text, b"");
    assert_eq!(host.until(state), "1 top 0 c", "before it begins");
    assert_eq!(host.until(state), "1 top 0", "once it is done");
    let both = colorful(&host.picture());
    // One that is given the first of these was ended by it, and names each block.
    let mut careful = Host::open(text, b"1 top 0 c");
    let mut states = Vec::new();
    while states.last().is_none_or(|last| last != "1 top 0") {
        states.push(careful.until(state));
    }
    states.sort();
    assert_eq!(states, ["1 top 0", "1 top 0 c0", "1 top 0 c1"]);
    careful.until_picture("all colours", |picture| colorful(picture) == both);
    // One that was ended by a block leaves that plain, and says so again.
    let mut without = Host::open(text, b"1 top 0 c0");
    assert_eq!(without.until(state), "1 top 0 c0 c1");
    assert_eq!(without.until(state), "1 top 0 c0");
    let one = colorful(&without.picture());
    assert!(0 < one && one < both, "{one} of {both}");
}

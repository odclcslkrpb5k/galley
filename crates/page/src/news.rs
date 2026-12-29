//! What the page has to tell the program that shows it.

use std::path::PathBuf;
use std::sync::Arc;

use galley_core::units::ImageId;
use galley_view::copying::Choice;
use galley_view::image::ImageSource;
use paranoid_ui::Point;

use crate::page::AllLaid;
use crate::pictures::Made;

/// Something that the page wants done, or that the program should know. The page neither opens nor
/// writes anything itself.
#[derive(Debug, Clone)]
pub enum News {
    /// Threads have laid out the whole document: for `Page::take`.
    AllLaid(AllLaid),
    /// A picture was made in the size it is drawn at: for `Page::take_picture`.
    Made(Made),
    /// The benchmark's scrolling is at the end.
    ReachedEnd,
    /// The reader asks for the file to be read again.
    Reload,
    /// Files were dropped here, to be shown.
    Open(Vec<PathBuf>),
    /// A link to another Markdown file was followed.
    OpenFile {
        path: PathBuf,
        fragment: Option<String>,
        zoom: f64,
    },
    /// A link to a file of another kind was followed. Nobody has looked yet whether it is there, or
    /// safe to open.
    OtherFile(PathBuf),
    /// A link out of this machine was followed.
    Uri(String),
    /// Something to tell the reader, for `Page::show_notice`.
    Told(String),
    /// The page shows this notice now.
    Noticed(String),
    /// A page that is `alone` was laid out: something else may be in sight, or there may be work.
    Laid,
    /// A page that is `alone` needs an image's file: for `Page::take_image`.
    WantImage(ImageId, ImageSource),
    /// The user wants images after all that were left out (`Page::leave_out`). They are asked for next.
    TryAgain(Vec<ImageId>),
    /// A page that is `alone`: a link out of the document was followed. Its address is as in the file.
    Follow(String),
    /// A page that is `alone`: the address of the link under the pointer, if there is one.
    Under(Option<String>),
    /// A page that is `alone`: `Page::state` is another. `jumped`: by a link within the document.
    Moved {
        jumped: bool,
    },
    /// A menu was asked for at this place; it can copy these.
    Menu(Point, Vec<Choice>),
    Copy(String),
    /// Text was selected: the middle button pastes it.
    Selected(String),
    Close,
}

/// Tells the program something from another thread. False once the program has ended.
pub type Tell = Arc<dyn Fn(News) -> bool + Send + Sync>;

//! Galley's page: a document in a view of paranoid-ui, without a window around it.
//!
//! Two programs are to show it, whose messages differ: `galley-next`, and one that shows it inside
//! another program's window (docs/chase-plan.md). So the page has messages of its own, `News`, and a
//! program that shows it says what each means there (`From<News>`).

mod colors;
mod drops;
mod news;
mod page;
mod pictures;
mod tops;
mod typeset;

pub use colors::Colors;
pub use news::{News, Tell};
pub use page::{AllLaid, COPY_SELECTED, Counts, Opened, Page, REFRESH, Work, action};
pub use pictures::{Made, drawing};

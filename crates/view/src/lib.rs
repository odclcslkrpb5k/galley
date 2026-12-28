//! What galley shows, up to the toolkit that draws it: what each leaf looks like (`paint`), where
//! its parts go (`geometry`, `table`, `image`), where every leaf starts and how the view stays
//! anchored while heights change (`positions`, over `fenwick`), code's tokens and their
//! highlighter (`highlight`, `highlighting`), what copying takes (`copying`), the find bar's
//! matches (`finding`), where a place is once the file has changed (`keeping`), where links lead (`links`), fetching images (`images`) and their formats
//! (`sniff`), the scroll indicator (`indicator`), keys and zoom (`navigation`), the command line
//! (`args`), reading a file into all this (`loading`) and when to read it again (`saving`), and what
//! a panic ends (`threads`).
//!
//! No GTK, GDK, Pango or cairo, not even through a dependency: scripts/check-boundaries looks at
//! the whole tree. Two viewers share it (docs/paranoid-ui-plan.md).

pub mod args;
pub mod copying;
mod fenwick;
pub mod finding;
pub mod geometry;
pub mod highlight;
pub mod highlighting;
pub mod image;
pub mod images;
pub mod indicator;
pub mod keeping;
pub mod links;
pub mod loading;
pub mod navigation;
pub mod paint;
pub mod positions;
pub mod saving;
pub mod sniff;
pub mod table;
pub mod threads;
pub mod units;

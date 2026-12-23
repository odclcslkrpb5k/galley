//! Drawing the document with Pango (docs/plan.md §4.5): how its text is laid out (`text`), and its
//! height measured off the main thread (`heights`). What to draw, and where, is `galley_view`'s.

pub(crate) mod heights;
pub(crate) mod text;

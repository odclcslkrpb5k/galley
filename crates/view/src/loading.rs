//! Reading a file into what the view shows (docs/plan.md §4.1): on a thread, at startup while
//! GTK starts, and again when the file changes (`document_view` reloads it).

use std::collections::HashMap;
use std::path::Path;

use galley_core::units::{CodeBlockId, LeafId};

/// Why the file could not be shown.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("cannot read the file ({0})")]
    Read(std::io::ErrorKind),
    #[error("the file loader stopped unexpectedly")]
    LoaderPanicked,
}

/// What the loader thread makes of the file.
#[derive(Debug)]
pub struct Loaded {
    pub paints: Vec<crate::paint::LeafPaint>,
    /// Anchor names and the leaves they name.
    pub anchors: HashMap<String, LeafId>,
    /// Whether each `<details>` starts open.
    pub details: Vec<bool>,
    pub images: Vec<crate::image::ImageInfo>,
    pub code: HashMap<CodeBlockId, crate::highlight::CodeSource>,
    /// Every code block's text, for copying.
    pub code_texts: Vec<String>,
    /// For keeping the place when the file changes.
    pub lines: crate::keeping::Lines,
}

/// An empty document: for a window that has no file yet.
#[must_use]
pub fn nothing() -> Loaded {
    Loaded {
        paints: Vec::new(),
        anchors: HashMap::new(),
        details: Vec::new(),
        images: Vec::new(),
        code: HashMap::new(),
        code_texts: Vec::new(),
        lines: crate::keeping::Lines::default(),
    }
}

/// Reads, parses and paints the document: everything up to its text layout, off the main thread.
///
/// # Errors
/// When the file cannot be read.
pub fn load(path: &Path) -> Result<Loaded, LoadError> {
    let bytes = std::fs::read(path).map_err(|error| LoadError::Read(error.kind()))?;
    Ok(loaded(&bytes))
}

/// The same for what was read already.
#[must_use]
pub fn loaded(bytes: &[u8]) -> Loaded {
    let doc = galley_core::load(bytes);
    let paints = crate::paint::paint_document(&doc);
    let anchors = crate::paint::anchor_leaves(&doc);
    let details = crate::paint::details_open(&doc);
    let images = crate::paint::image_infos(&doc);
    let code = crate::highlight::code_sources(&doc);
    let code_texts = crate::copying::code_texts(&doc);
    Loaded {
        paints,
        anchors,
        details,
        images,
        code,
        code_texts,
        lines: crate::keeping::Lines::of(&doc),
    }
}

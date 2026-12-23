//! The find bar: a row above the page, of the toolkit's widgets. It takes no room while it is
//! closed. Whether it is open is the page's to know (`Page::is_finding`).

use paranoid_ui::{Container, Entry, Id, Label, Panel, Row, Ui, UiError};

use crate::Message;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Bar {
    panel: Id<Panel>,
    query: Id<Entry<Message>>,
    found: Id<Label>,
}

impl Bar {
    /// Adds it, closed.
    pub(crate) fn add(ui: &mut Ui<Message>, parent: Id<impl Container>) -> Result<Self, UiError> {
        let panel = ui.add(parent, Panel::notice())?;
        let row = ui.add(panel, Row::new())?;
        ui.add(row, Label::new("Find:"))?;
        // Enter is left to the window (`Viewer::enter`): what an entry sends at it knows no Shift.
        let query = Entry::new().on_change(|text| Message::Find(text.to_owned()));
        let query = ui.add_expanding(row, query)?;
        let found = ui.add(row, Label::new(""))?;
        ui.set_visible(panel, false)?;
        Ok(Self {
            panel,
            query,
            found,
        })
    }

    /// Shows it, with the last query selected, so that typing replaces it.
    pub(crate) fn open(self, ui: &mut Ui<Message>) -> Result<(), UiError> {
        ui.set_visible(self.panel, true)?;
        ui.select(self.query, 0..usize::MAX)?;
        ui.focus(self.query)
    }

    pub(crate) fn close(self, ui: &mut Ui<Message>) -> Result<(), UiError> {
        ui.set_visible(self.panel, false)
    }

    pub(crate) fn set_query(self, ui: &mut Ui<Message>, query: &str) -> Result<(), UiError> {
        ui.set_text(self.query, query)
    }

    pub(crate) fn set_found(self, ui: &mut Ui<Message>, found: &str) -> Result<(), UiError> {
        ui.set_text(self.found, found)
    }
}

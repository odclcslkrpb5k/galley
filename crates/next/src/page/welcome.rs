//! With no file: the logo, and how to open one.

use std::sync::Arc;

use paranoid_ui::{Align, Image, Layout, Measure, Painter, Point, RichText, Size};

use super::{Look, Page};
use crate::pictures;

/// The logo, for light and dark pages. Its letters are outlines.
const LIGHT: &[u8] = include_bytes!("../../../../docs/logo/galley-light.svg");
const DARK: &[u8] = include_bytes!("../../../../docs/logo/galley-dark.svg");
/// Its size, as in the GTK version.
const LOGO: Size = Size::new(360, 104);
const GAP: i32 = 24;
const HINT: &str = "Drop a Markdown file here, or press Ctrl+O to open one.";

#[derive(Debug)]
pub(super) struct Welcome {
    logo: Option<Arc<Image>>,
    hint: Layout,
}

impl Page {
    pub(super) fn lay_welcome(&mut self, look: Look, text: &mut Measure<'_>) {
        let ink = look.colors.faint(60);
        let hint = RichText::new(HINT, look.caption(), ink).align(Align::Center);
        let hint = text.lay_out(&hint, Some(crate::typeset::px(look.width)));
        let known = self.welcome.take().and_then(|welcome| welcome.logo);
        let file = if look.colors.dark { DARK } else { LIGHT };
        let logo = known.or_else(|| pictures::drawing(file, LOGO).map(Arc::new));
        self.welcome = Some(Welcome { logo, hint });
    }

    pub(super) fn paint_welcome(&self, painter: &mut Painter<'_>) {
        let Some(Welcome { logo, hint }) = &self.welcome else {
            return;
        };
        let view = self.view;
        let height = LOGO.h() + GAP + hint.size().h();
        let top = ((view.h() - height) / 2).max(0);
        if let Some(logo) = logo {
            painter.image(Point::new((view.w() - LOGO.w()) / 2, top), logo);
        }
        let margin = crate::typeset::px(self.margin());
        painter.layout(Point::new(margin, top + LOGO.h() + GAP), hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_logos_are_drawn() {
        for file in [LIGHT, DARK] {
            let logo = pictures::drawing(file, LOGO).expect("a drawing");
            assert_eq!(logo.size(), LOGO);
        }
    }
}

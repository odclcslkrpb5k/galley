//! The page's colours: those of the GTK version, mixed with the page beforehand, since the toolkit
//! draws no opacity.

use galley_core::model::AlertKind;
use galley_view::geometry::Shade;
use galley_view::highlight::TokenClass;
use galley_view::paint::BarColor;
use paranoid_ui::Color;

#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub dark: bool,
    pub page: Color,
    pub ink: Color,
    pub link: Color,
}

impl Colors {
    /// The page and text of GTK's default theme, light or dark, as galley shows them.
    #[must_use]
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                page: Color::rgb(0x35, 0x35, 0x35),
                ink: Color::rgb(0xee, 0xee, 0xec),
                link: Color::rgb(0x44, 0x93, 0xf8),
            }
        } else {
            Self {
                dark,
                page: Color::rgb(0xf6, 0xf5, 0xf4),
                ink: Color::rgb(0x2e, 0x34, 0x36),
                link: Color::rgb(0x09, 0x69, 0xda),
            }
        }
    }

    /// Those for a page of another colour: light text if that is dark.
    pub(crate) fn on(page: Color) -> Self {
        Self {
            page,
            ..Self::new(page.luma() < 128)
        }
    }

    /// The ink on the page at `percent` opacity.
    #[must_use]
    pub fn faint(self, percent: u16) -> Color {
        let alpha = (percent.min(100) * 255 + 50) / 100;
        self.ink
            .over(self.page, u8::try_from(alpha).unwrap_or(u8::MAX))
    }

    /// `==marked==` text's background.
    #[must_use]
    pub fn highlight(self) -> Color {
        Color::rgb(0xff, 0xd9, 0x33).over(self.page, 128)
    }

    /// Behind what was found, as in the GTK version.
    pub(crate) fn found(self, is_current: bool) -> Color {
        match (is_current, self.dark) {
            (true, false) => Color::rgb(0xff, 0x96, 0x32).over(self.page, 204),
            (true, true) => Color::rgb(0xd2, 0x7a, 0x00).over(self.page, 230),
            (false, _) => self.link.over(self.page, 64),
        }
    }

    /// The tint over selected text.
    pub(crate) fn selection(self) -> [u8; 3] {
        if self.dark {
            [0x44, 0x93, 0xf8]
        } else {
            [0x09, 0x69, 0xda]
        }
    }

    pub(crate) fn alert(self, kind: AlertKind) -> Color {
        let (light, dark) = match kind {
            AlertKind::Note => ((0x09, 0x69, 0xda), (0x44, 0x93, 0xf8)),
            AlertKind::Tip => ((0x1a, 0x7f, 0x37), (0x3f, 0xb9, 0x50)),
            AlertKind::Important => ((0x82, 0x50, 0xdf), (0xab, 0x7d, 0xf8)),
            AlertKind::Warning => ((0x9a, 0x67, 0x00), (0xd2, 0x99, 0x22)),
            AlertKind::Caution => ((0xcf, 0x22, 0x2e), (0xf8, 0x51, 0x49)),
        };
        let (red, green, blue) = if self.dark { dark } else { light };
        Color::rgb(red, green, blue)
    }

    /// GitHub's colours for highlighted code.
    pub(crate) fn token(self, class: TokenClass) -> Color {
        let (light, dark) = match class {
            TokenClass::Comment => ((0x59, 0x63, 0x6e), (0x91, 0x98, 0xa1)),
            TokenClass::Keyword => ((0xcf, 0x22, 0x2e), (0xff, 0x7b, 0x72)),
            TokenClass::String => ((0x0a, 0x30, 0x69), (0xa5, 0xd6, 0xff)),
            TokenClass::Escape | TokenClass::Tag | TokenClass::Inserted => {
                ((0x11, 0x63, 0x29), (0x7e, 0xe7, 0x87))
            }
            TokenClass::Constant => ((0x05, 0x50, 0xae), (0x79, 0xc0, 0xff)),
            TokenClass::Function => ((0x66, 0x39, 0xba), (0xd2, 0xa8, 0xff)),
            TokenClass::Type | TokenClass::Variable => ((0x95, 0x38, 0x00), (0xff, 0xa6, 0x57)),
            TokenClass::Deleted => ((0x82, 0x07, 0x1e), (0xff, 0xa1, 0x98)),
        };
        let (red, green, blue) = if self.dark { dark } else { light };
        Color::rgb(red, green, blue)
    }

    pub(crate) fn shade(self, shade: Shade) -> Color {
        match shade {
            Shade::CodeBackground => self.faint(6),
            Shade::Bar(BarColor::Quote) => self.faint(25),
            Shade::Bar(BarColor::Alert(kind)) => self.alert(kind),
            Shade::Rule | Shade::TableLine => self.faint(20),
            Shade::HeadingRule => self.faint(15),
            Shade::TableStripe => self.faint(4),
        }
    }
}

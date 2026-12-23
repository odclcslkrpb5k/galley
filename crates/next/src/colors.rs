//! The page's colours: those of the GTK version, mixed with the page beforehand, since the toolkit
//! draws no opacity.

use galley_core::model::AlertKind;
use galley_view::geometry::Shade;
use galley_view::paint::BarColor;
use paranoid_ui::Color;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) dark: bool,
    pub(crate) page: Color,
    pub(crate) ink: Color,
    pub(crate) link: Color,
}

impl Colors {
    /// The page and text of GTK's default theme, light or dark, as galley shows them.
    pub(crate) fn new(dark: bool) -> Self {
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

    /// The ink on the page at `percent` opacity.
    pub(crate) fn faint(self, percent: u16) -> Color {
        let alpha = (percent.min(100) * 255 + 50) / 100;
        self.ink
            .over(self.page, u8::try_from(alpha).unwrap_or(u8::MAX))
    }

    /// `==marked==` text's background.
    pub(crate) fn highlight(self) -> Color {
        Color::rgb(0xff, 0xd9, 0x33).over(self.page, 128)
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

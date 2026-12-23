//! Whether the desktop wants dark windows. The toolkit does not say, so this reads what Xfce and GTK
//! keep in files: a theme named `*-dark`, or GTK's own setting for preferring dark.

use std::path::{Path, PathBuf};

/// Xfce's settings, which name the theme.
const XFCE: &str = "xfce4/xfconf/xfce-perchannel-xml/xsettings.xml";
const GTK: [&str; 2] = ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"];

pub(crate) fn is_dark() -> bool {
    folder().is_some_and(|folder| is_dark_in(&folder))
}

/// The files that say it, or would: where there is a folder for them.
pub(crate) fn files() -> Vec<PathBuf> {
    let names = std::iter::once(XFCE).chain(GTK);
    folder()
        .map(|folder| {
            let files = names.map(|name| folder.join(name));
            files
                .filter(|file| file.parent().is_some_and(Path::is_dir))
                .collect()
        })
        .unwrap_or_default()
}

/// Where programs keep their settings.
fn folder() -> Option<PathBuf> {
    let set = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute());
    set.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
}

fn is_dark_in(folder: &Path) -> bool {
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
    has_dark_theme(&read(XFCE)) || GTK.iter().any(|name| prefers_dark(&read(name)))
}

fn has_dark_theme(xml: &str) -> bool {
    let value = xml
        .split_once("name=\"ThemeName\"")
        .and_then(|(_, rest)| rest.split_once('>'))
        .and_then(|(property, _)| property.split_once("value=\""))
        .and_then(|(_, value)| value.split_once('"'));
    value.is_some_and(|(name, _)| name.to_lowercase().trim_end().ends_with("-dark"))
}

fn prefers_dark(ini: &str) -> bool {
    ini.lines()
        .filter_map(|line| line.split_once('='))
        .any(|(key, value)| {
            key.trim() == "gtk-application-prefer-dark-theme"
                && matches!(value.trim(), "1" | "true" | "TRUE" | "yes")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_named_dark_is_dark() {
        let xml = |name: &str| {
            format!(
                "<property name=\"Net\" type=\"empty\">\n<property name=\"ThemeName\" \
                 type=\"string\" value=\"{name}\"/>\n<property name=\"IconThemeName\" \
                 type=\"string\" value=\"Moon-dark\"/>"
            )
        };
        assert!(has_dark_theme(&xml("Greybird-dark")));
        assert!(has_dark_theme(&xml("Adwaita-Dark")));
        assert!(!has_dark_theme(&xml("Classic-1.0")));
        assert!(!has_dark_theme(&xml("darkness")));
        // Never set: the icons' name is not the theme's.
        let unset = "<property name=\"ThemeName\" type=\"empty\"/>\n<property \
                     name=\"IconThemeName\" type=\"string\" value=\"Moon-dark\"/>";
        assert!(!has_dark_theme(unset));
        assert!(!has_dark_theme(""));
    }

    #[test]
    fn gtk_can_be_told_to_prefer_dark() {
        assert!(prefers_dark(
            "[Settings]\ngtk-application-prefer-dark-theme = 1\n"
        ));
        assert!(prefers_dark("gtk-application-prefer-dark-theme=true"));
        assert!(!prefers_dark("gtk-application-prefer-dark-theme=0"));
        assert!(!prefers_dark("#gtk-application-prefer-dark-theme=1"));
        assert!(!prefers_dark(""));
    }
}

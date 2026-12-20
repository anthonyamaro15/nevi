//! Bundled themes compiled into the binary
//!
//! Uses include_str! to embed theme TOML files at compile time.

use super::Theme;
use super::loader::load_theme_from_toml;

// Bundled theme TOML files
const ONEDARK_TOML: &str = include_str!("../../themes/onedark.toml");
const ONEDARK_DARKER_TOML: &str = include_str!("../../themes/onedark-darker.toml");
const DRACULA_TOML: &str = include_str!("../../themes/dracula.toml");
const GRUVBOX_TOML: &str = include_str!("../../themes/gruvbox.toml");
const NORD_TOML: &str = include_str!("../../themes/nord.toml");
const TOKYONIGHT_TOML: &str = include_str!("../../themes/tokyonight.toml");
const CATPPUCCIN_MOCHA_TOML: &str = include_str!("../../themes/catppuccin-mocha.toml");
const ROSE_PINE_TOML: &str = include_str!("../../themes/rose-pine.toml");
const SOLARIZED_DARK_TOML: &str = include_str!("../../themes/solarized-dark.toml");
const KANAGAWA_TOML: &str = include_str!("../../themes/kanagawa.toml");
const MONOKAI_TOML: &str = include_str!("../../themes/monokai.toml");
const EVERFOREST_TOML: &str = include_str!("../../themes/everforest.toml");
const GITHUB_DARK_TOML: &str = include_str!("../../themes/github-dark.toml");
const GITHUB_LIGHT_TOML: &str = include_str!("../../themes/github-light.toml");
const AYU_DARK_TOML: &str = include_str!("../../themes/ayu-dark.toml");
const PALENIGHT_TOML: &str = include_str!("../../themes/palenight.toml");
const NIGHTFOX_TOML: &str = include_str!("../../themes/nightfox.toml");

/// Get all bundled themes
pub fn get_bundled_themes() -> Vec<Theme> {
    let mut themes = Vec::new();

    // Load each bundled theme, falling back to hardcoded if TOML fails
    if let Some(theme) = load_theme_from_toml("onedark", ONEDARK_TOML) {
        themes.push(theme);
    } else {
        themes.push(Theme::onedark());
    }

    if let Some(theme) = load_theme_from_toml("onedark-darker", ONEDARK_DARKER_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("dracula", DRACULA_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("gruvbox", GRUVBOX_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("nord", NORD_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("tokyonight", TOKYONIGHT_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("catppuccin-mocha", CATPPUCCIN_MOCHA_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("rose-pine", ROSE_PINE_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("solarized-dark", SOLARIZED_DARK_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("kanagawa", KANAGAWA_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("monokai", MONOKAI_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("everforest", EVERFOREST_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("github-dark", GITHUB_DARK_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("github-light", GITHUB_LIGHT_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("ayu-dark", AYU_DARK_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("palenight", PALENIGHT_TOML) {
        themes.push(theme);
    }

    if let Some(theme) = load_theme_from_toml("nightfox", NIGHTFOX_TOML) {
        themes.push(theme);
    }

    themes
}

/// Get the names of bundled themes in display order
pub fn bundled_theme_names() -> Vec<&'static str> {
    vec![
        "onedark",
        "onedark-darker",
        "dracula",
        "gruvbox",
        "nord",
        "tokyonight",
        "catppuccin-mocha",
        "rose-pine",
        "solarized-dark",
        "kanagawa",
        "monokai",
        "everforest",
        "github-dark",
        "ayu-dark",
        "palenight",
        "nightfox",
        // The only light theme goes last, so stepping through the picker
        // with j does not flash it between the dark ones.
        "github-light",
    ]
}

#[cfg(test)]
mod tests {
    use super::load_theme_from_toml;
    use super::{bundled_theme_names, get_bundled_themes};
    use crossterm::style::Color;

    #[test]
    fn statusline_section_bg_falls_back_to_cursor_line() {
        // No bundled theme defines section_bg yet, so every theme must
        // resolve it to its own cursor_line color.
        for theme in get_bundled_themes() {
            assert_eq!(
                theme.ui.statusline_section_bg, theme.ui.cursor_line,
                "theme {} should fall back to cursor_line",
                theme.name
            );
        }
    }

    #[test]
    fn every_bundled_theme_gives_the_current_search_match_its_own_color() {
        for theme in get_bundled_themes() {
            assert_ne!(
                theme.ui.search_current_bg, theme.ui.search_match_bg,
                "theme {} should set [ui.search] current_bg",
                theme.name
            );
        }
    }

    #[test]
    fn current_search_colors_fall_back_to_the_themes_own_match_colors() {
        let toml = r##"
[ui.search]
match_bg = "#123456"
match_fg = "#abcdef"
"##;
        let theme = load_theme_from_toml("test-theme", toml).expect("theme should load");
        assert_eq!(theme.ui.search_current_bg, theme.ui.search_match_bg);
        assert_eq!(theme.ui.search_current_fg, theme.ui.search_match_fg);
        assert_eq!(
            theme.ui.search_current_bg,
            Color::Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56
            }
        );
    }

    #[test]
    fn statusline_section_bg_parses_when_present() {
        let toml = r##"
[palette]
bg = "#101010"

[ui.statusline]
section_bg = "#24283b"
"##;
        let theme = load_theme_from_toml("test-theme", toml).expect("theme should load");
        assert_eq!(
            theme.ui.statusline_section_bg,
            Color::Rgb {
                r: 0x24,
                g: 0x28,
                b: 0x3b
            }
        );
    }

    #[test]
    fn github_light_is_the_last_bundled_theme() {
        // The picker lists bundled themes in this order; the only light
        // theme goes last so stepping through the dark ones stays dark.
        let names = bundled_theme_names();
        assert_eq!(names.last(), Some(&"github-light"));
        let rest: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| *name != "github-light")
            .collect();
        assert_eq!(
            rest,
            [
                "onedark",
                "onedark-darker",
                "dracula",
                "gruvbox",
                "nord",
                "tokyonight",
                "catppuccin-mocha",
                "rose-pine",
                "solarized-dark",
                "kanagawa",
                "monokai",
                "everforest",
                "github-dark",
                "ayu-dark",
                "palenight",
                "nightfox",
            ]
        );
    }

    #[test]
    fn github_light_is_a_complete_bundled_theme() {
        assert!(bundled_theme_names().contains(&"github-light"));

        let themes = get_bundled_themes();
        let theme = themes
            .iter()
            .find(|theme| theme.name == "github-light")
            .expect("github-light should load");

        assert_eq!(
            theme.ui.background,
            Color::Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(
            theme.ui.foreground,
            Color::Rgb {
                r: 31,
                g: 35,
                b: 40
            }
        );
        assert_eq!(
            theme.ui.popup_bg,
            Color::Rgb {
                r: 246,
                g: 248,
                b: 250
            }
        );
        assert_eq!(
            theme.ui.completion_bg,
            Color::Rgb {
                r: 246,
                g: 248,
                b: 250
            }
        );
        assert_eq!(
            theme.syntax.keyword.fg,
            Color::Rgb {
                r: 207,
                g: 34,
                b: 46
            }
        );
    }
}

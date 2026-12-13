//! 内置主题清单。
//!
//! 每套主题有一个稳定的 id（存进 `settings.json`）、一个显示名的 i18n 键和一组基本颜色。
//! 清单按外观分成两组：浅色的一组、深色的一组——用户分别为浅色与深色各选一套（参考
//! Winc 的主题清单：浅色与深色各有一份自己的选择）。

use super::tokens::{self, ThemeTokens};
use super::{Palette, Theme};

/// 一套内置主题。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeEntry {
    /// 稳定标识，存进 `settings.json`。
    pub id: &'static str,
    /// 显示名的 i18n 键。
    pub label_key: &'static str,
    /// 这套主题的基本颜色。
    pub tokens: ThemeTokens,
}

/// 内置主题清单：先列浅色的一组，再列深色的一组。
pub const BUILT_IN_THEMES: [ThemeEntry; 10] = [
    ThemeEntry {
        id: "dbeaver-light",
        label_key: "theme.builtin.dbeaver_light",
        tokens: tokens::LIGHT,
    },
    ThemeEntry {
        id: "blue-light",
        label_key: "theme.builtin.blue_light",
        tokens: tokens::BLUE_LIGHT,
    },
    ThemeEntry {
        id: "green-light",
        label_key: "theme.builtin.green_light",
        tokens: tokens::GREEN_LIGHT,
    },
    ThemeEntry {
        id: "warm-light",
        label_key: "theme.builtin.warm_light",
        tokens: tokens::WARM_LIGHT,
    },
    ThemeEntry {
        id: "contrast-light",
        label_key: "theme.builtin.contrast_light",
        tokens: tokens::CONTRAST_LIGHT,
    },
    ThemeEntry {
        id: "dbeaver-dark",
        label_key: "theme.builtin.dbeaver_dark",
        tokens: tokens::DARK,
    },
    ThemeEntry {
        id: "blue-dark",
        label_key: "theme.builtin.blue_dark",
        tokens: tokens::BLUE_DARK,
    },
    ThemeEntry {
        id: "green-dark",
        label_key: "theme.builtin.green_dark",
        tokens: tokens::GREEN_DARK,
    },
    ThemeEntry {
        id: "warm-dark",
        label_key: "theme.builtin.warm_dark",
        tokens: tokens::WARM_DARK,
    },
    ThemeEntry {
        id: "contrast-dark",
        label_key: "theme.builtin.contrast_dark",
        tokens: tokens::CONTRAST_DARK,
    },
];

/// 某套主题的基本颜色；不认识这个 id 时返回 `None`。
pub fn tokens_of(id: &str) -> Option<ThemeTokens> {
    BUILT_IN_THEMES
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.tokens)
}

/// 按 id 取一套配色；不认识这个 id 时返回 `None`。
pub fn built_in(id: &str) -> Option<Theme> {
    tokens_of(id).map(|tokens| Palette::build(&tokens))
}

/// 浅色外观下的内置主题清单。
pub fn light_themes() -> impl Iterator<Item = &'static ThemeEntry> {
    BUILT_IN_THEMES.iter().filter(|entry| !entry.tokens.dark)
}

/// 深色外观下的内置主题清单。
pub fn dark_themes() -> impl Iterator<Item = &'static ThemeEntry> {
    BUILT_IN_THEMES.iter().filter(|entry| entry.tokens.dark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_appearances_have_their_own_list() {
        assert_eq!(light_themes().count(), 5);
        assert_eq!(dark_themes().count(), 5);
    }

    #[test]
    fn every_id_resolves_to_its_own_palette() {
        for entry in BUILT_IN_THEMES {
            let theme = built_in(entry.id).expect("每套内置主题都能按 id 取到");
            assert_eq!(theme.is_dark(), entry.tokens.dark, "{}", entry.id);
        }
    }

    #[test]
    fn an_unknown_id_resolves_to_nothing() {
        assert!(built_in("no-such-theme").is_none());
    }
}

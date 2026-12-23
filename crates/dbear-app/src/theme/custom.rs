//! 用户主题文件：JSON，写几行基本颜色就能派生出一套配色。
//!
//! 文件放在配置目录的 `themes` 子目录里，每个文件一套主题。格式：
//!
//! ```json
//! {
//!   "name": "我的蓝",
//!   "base": "blue-light",
//!   "colors": { "frame": "#f2f7fd", "accent": "#1d4ed8" }
//! }
//! ```
//!
//! `base` 指出这套主题从哪套内置主题继承（不写就是同外观的默认主题），`colors` 里只写
//! 要改的基本颜色，其余从 `base` 继承。写错的值按提示跳过，不影响其余颜色（参考 Winc
//! 的用户主题解析：认不出的键与非法颜色只报提示，其余照常生效）。

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::Theme;
use super::catalog;
use super::tokens::ThemeTokens;

/// 用户主题文件里 `colors` 可以写的键，顺序即写出时的顺序。
pub const USER_THEME_COLOR_KEYS: [&str; 16] = [
    "frame",
    "card",
    "popup",
    "text",
    "textMuted",
    "textDim",
    "accent",
    "accentFill",
    "error",
    "warning",
    "success",
    "syntaxKeyword",
    "syntaxFunction",
    "syntaxString",
    "syntaxNumber",
    "syntaxComment",
];

/// 一套用户主题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserTheme {
    /// 标识：文件名去掉扩展名。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 这套主题的基本颜色。
    pub tokens: ThemeTokens,
    /// 解析过程中的提示：写错的键与非法颜色。
    pub problems: Vec<String>,
}

/// 解析一套用户主题。
///
/// `text` 是文件内容，`id` 是文件名（没有扩展名），只用于提示里指出是哪个文件。
pub fn parse_user_theme(id: &str, text: &str) -> Result<UserTheme, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let Some(root) = value.as_object() else {
        return Err("主题文件的顶层必须是一个对象".to_string());
    };

    let mut problems = Vec::new();
    let name = match root.get("name") {
        Some(Value::String(name)) => name.clone(),
        Some(_) => {
            problems.push("name 必须是字符串".to_string());
            id.to_string()
        }
        None => id.to_string(),
    };

    // 继承哪一套内置主题：没写 base 时，同外观的默认主题。
    let base_id = match root.get("base") {
        Some(Value::String(base)) => base.clone(),
        Some(_) => {
            problems.push("base 必须是字符串".to_string());
            String::new()
        }
        None => String::new(),
    };
    let base_tokens = if base_id.is_empty() {
        default_tokens(false)
    } else {
        match catalog::tokens_of(&base_id) {
            Some(tokens) => tokens,
            None => {
                problems.push(format!("未知的基础主题 `{base_id}`，改用默认主题"));
                default_tokens(false)
            }
        }
    };

    let mut tokens = base_tokens;
    let mut syntax = tokens.syntax;
    if let Some(colors) = root.get("colors") {
        let Some(colors) = colors.as_object() else {
            problems.push("colors 必须是一个对象".to_string());
            return Ok(UserTheme {
                id: id.to_string(),
                name,
                tokens,
                problems,
            });
        };
        for (key, value) in colors {
            let Some(color) = value.as_str().and_then(parse_color) else {
                problems.push(format!("`{key}` 不是合法的颜色"));
                continue;
            };
            match key.as_str() {
                "frame" => tokens.frame = color,
                "card" => tokens.card = color,
                "popup" => tokens.popup = color,
                "text" => tokens.text = color,
                "textMuted" => tokens.text_muted = color,
                "textDim" => tokens.text_dim = color,
                "accent" => tokens.accent = color,
                "accentFill" => tokens.accent_fill = color,
                "error" => tokens.error = color,
                "warning" => tokens.warning = color,
                "success" => tokens.success = color,
                "syntaxKeyword" => syntax.keyword = color,
                "syntaxFunction" => syntax.function = color,
                "syntaxString" => syntax.string = color,
                "syntaxNumber" => syntax.number = color,
                "syntaxComment" => syntax.comment = color,
                _ => problems.push(format!(
                    "未知的颜色 `{key}`（可写：{}）",
                    USER_THEME_COLOR_KEYS.join("、")
                )),
            }
        }
    }
    tokens.syntax = syntax;

    Ok(UserTheme {
        id: id.to_string(),
        name,
        tokens,
        problems,
    })
}

/// 某套用户主题推出的配色。
pub fn palette_of(theme: &UserTheme) -> Theme {
    super::Palette::build(&theme.tokens)
}

/// 同外观的默认内置主题的基本颜色。
fn default_tokens(dark: bool) -> ThemeTokens {
    catalog::tokens_of(if dark {
        "dbeaver-dark"
    } else {
        "dbeaver-light"
    })
    .expect("默认主题是内置的")
}

/// 解析 `#RGB` 或 `#RRGGBB`。
fn parse_color(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#')?;
    if !matches!(digits.len(), 3 | 6) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    if digits.len() == 6 {
        return Some(value);
    }
    let red = (value >> 8) * 17;
    let green = ((value >> 4) & 0xf) * 17;
    let blue = (value & 0xf) * 17;
    Some((red << 16) | (green << 8) | blue)
}

/// 供写出主题文件用：把基本颜色写成 `#RRGGBB`。
pub fn format_color(color: u32) -> String {
    format!("#{color:06x}")
}

/// 写出一份主题文件的内容：把所有基本颜色都写出来，用户改哪种就改哪一行。
///
/// `base` 是这套主题继承的内置主题；颜色都已写出，`base` 只说明它从哪套配色改来的。
pub fn theme_file(name: &str, base: &str, tokens: &ThemeTokens) -> String {
    let mut colors = Vec::new();
    for key in USER_THEME_COLOR_KEYS {
        let color = match key {
            "frame" => tokens.frame,
            "card" => tokens.card,
            "popup" => tokens.popup,
            "text" => tokens.text,
            "textMuted" => tokens.text_muted,
            "textDim" => tokens.text_dim,
            "accent" => tokens.accent,
            "accentFill" => tokens.accent_fill,
            "error" => tokens.error,
            "warning" => tokens.warning,
            "success" => tokens.success,
            "syntaxKeyword" => tokens.syntax.keyword,
            "syntaxFunction" => tokens.syntax.function,
            "syntaxString" => tokens.syntax.string,
            "syntaxNumber" => tokens.syntax.number,
            _ => tokens.syntax.comment,
        };
        colors.push(format!("    \"{key}\": \"{}\"", format_color(color)));
    }
    let mut file = vec![
        "{".to_string(),
        format!("  \"name\": \"{name}\","),
        format!("  \"base\": \"{base}\","),
        format!("  \"colors\": {{"),
        colors.join(",\n"),
        "  }".to_string(),
        "}".to_string(),
    ];
    file.push(String::new());
    file.join("\n")
}

/// 读取配置目录 `themes` 子目录里的用户主题。
///
/// 文件名去掉扩展名就是主题的标识；读不出来的文件只报提示，其余照常列出。
pub fn load_user_themes(dir: &Path) -> (Vec<UserTheme>, Vec<String>) {
    let mut themes = Vec::new();
    let mut problems = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return (themes, problems);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            problems.push(format!("{}: 读不出来", path.display()));
            continue;
        };
        match parse_user_theme(id, &text) {
            Ok(mut theme) => {
                problems.extend(
                    theme
                        .problems
                        .drain(..)
                        .map(|problem| format!("{}: {problem}", path.display())),
                );
                themes.push(theme);
            }
            Err(message) => problems.push(format!("{}: {message}", path.display())),
        }
    }
    themes.sort_by(|a, b| a.name.cmp(&b.name));
    (themes, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_inherits_everything_it_does_not_override() {
        let text = r##"{"name": "我的蓝", "base": "blue-light", "colors": {"accent": "#ff0000"}}"##;
        let theme = parse_user_theme("mine", text).expect("能解析");
        assert_eq!(theme.name, "我的蓝");
        assert!(theme.problems.is_empty(), "{:?}", theme.problems);
        assert_eq!(theme.tokens.accent, 0xff0000);
        assert_eq!(
            theme.tokens.frame,
            catalog::tokens_of("blue-light").unwrap().frame
        );
    }

    #[test]
    fn invalid_colors_are_reported_and_the_rest_still_apply() {
        let text = r##"{"name": "x", "colors": {"accent": "not-a-color", "frame": "#123456"}}"##;
        let theme = parse_user_theme("mine", text).expect("能解析");
        assert_eq!(theme.problems.len(), 1, "{:?}", theme.problems);
        assert!(theme.problems[0].contains("accent"));
        assert_eq!(theme.tokens.frame, 0x123456);
    }

    #[test]
    fn an_unknown_base_falls_back_to_the_default_theme() {
        let text = r#"{"base": "no-such-theme"}"#;
        let theme = parse_user_theme("mine", text).expect("能解析");
        assert_eq!(theme.problems.len(), 1);
        assert_eq!(
            theme.tokens.frame,
            catalog::tokens_of("dbeaver-light").unwrap().frame
        );
    }

    #[test]
    fn colors_need_three_or_six_hex_digits() {
        assert_eq!(parse_color("#abc"), Some(0xaabbcc));
        assert_eq!(parse_color("#AABBCC"), Some(0xaabbcc));
        assert!(parse_color("aabbcc").is_none());
        assert!(parse_color("#abcd").is_none());
        assert!(parse_color("#gg0011").is_none());
    }

    #[test]
    fn a_written_theme_file_reads_back_unchanged() {
        let base = catalog::tokens_of("blue-light").unwrap();
        let file = theme_file("我的蓝", "blue-light", &base);
        let theme = parse_user_theme("mine", &file).expect("能解析");
        assert_eq!(theme.name, "我的蓝");
        assert!(theme.problems.is_empty(), "{:?}", theme.problems);
        assert_eq!(theme.tokens.frame, base.frame);
        assert_eq!(theme.tokens.accent, base.accent);
        assert_eq!(theme.tokens.syntax.number, base.syntax.number);
    }

    #[test]
    fn a_theme_file_round_trips_through_its_own_colors() {
        let base = catalog::tokens_of("blue-light").unwrap();
        let file = format!(
            r#"{{"name": "x", "colors": {{"frame": "{}", "card": "{}", "text": "{}"}}}}"#,
            format_color(base.frame),
            format_color(base.card),
            format_color(base.text)
        );
        let theme = parse_user_theme("mine", &file).expect("能解析");
        assert_eq!(theme.tokens.frame, base.frame);
        assert_eq!(theme.tokens.card, base.card);
        assert_eq!(theme.tokens.text, base.text);
    }
}

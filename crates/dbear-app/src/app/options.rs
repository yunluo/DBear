//! The Options window (设置): a separate OS window, opened from the titlebar's settings button.
//!
//! It hosts the 常规 page (the language selector, 启动时恢复 and 保留对象搜索), the 数据 page (where
//! connections, queries, backups and the session are stored), the 编辑器 page, which configures the
//! SQL editor (a live preview, font family, font size, the Ctrl + wheel zoom, and the line-number /
//! word-wrap toggles), the 快捷键 page (the query editor's 运行 / 运行已选 keystrokes), the 表格
//! page (grid display) and 关于. Every edit is staged and only applied on 确定, so 取消 discards
//! them — and 确定 pushes the 编辑器 settings into the editors that are already open instead of
//! leaving them for the next tab. Like the Export/Import/User windows, `AppView` owns the state and
//! this module renders it; `AppView::sync_dialog` is not involved.

use std::path::{Path, PathBuf};

use super::sql_safety::RuleId;
use super::sql_templates;
use super::*;
use crate::theme::ThemeEntry;
use dbear_config::{
    BooleanStyleAlign, BooleanStyleFont, BooleanStyleMode, BooleanStyleSettings, BooleanValueStyle,
    ConfigError, GridDoubleClickBehavior, PendingDataDir, SqlSafetyLevel,
};
use gpui_kit::component::switch::Switch;
use rfd::AsyncFileDialog;

use super::toolbar::{REPO_URL, open_in_browser};
use super::update::APP_VERSION;

/// The sentinel combo value for "use the built-in default font".
const DEFAULT_FONT_VALUE: &str = "__default_font__";

/// The monospace families offered by the editor font dropdown. A family that is not installed
/// falls back to gpui's default, so the list can stay static across platforms.
const EDITOR_FONTS: &[&str] = &[
    "Consolas",
    "Cascadia Code",
    "Cascadia Mono",
    "JetBrains Mono",
    "Fira Code",
    "Source Code Pro",
    "IBM Plex Mono",
    "Victor Mono",
    "Menlo",
    "Monaco",
    "DejaVu Sans Mono",
    "Ubuntu Mono",
    "Courier New",
];

/// The font sizes offered by the editor size dropdown, in px. Also the ladder the query editor's
/// Ctrl + wheel zoom steps along (see `AppView::zoom_editor_font`).
pub(super) const EDITOR_FONT_SIZES: &[u32] = &[10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24];

/// The SQL sample shown in the editor page's live preview.
const EDITOR_PREVIEW_SQL: &str = "SELECT u.id, u.name\nFROM users u\nORDER BY u.id LIMIT 5;";

/// The languages dropdown offers, in display order.
const LANGUAGE_SETTINGS: [LanguageSetting; 2] = [LanguageSetting::ZhCn, LanguageSetting::En];

fn language_label(setting: LanguageSetting) -> String {
    match setting {
        LanguageSetting::En => "English".to_string(),
        LanguageSetting::ZhCn => "简体中文".to_string(),
    }
}

/// The selectable languages as combo rows, keyed by locale code.
fn language_options() -> Vec<ComboOption> {
    LANGUAGE_SETTINGS
        .into_iter()
        .map(|setting| ComboOption::new(setting.locale(), language_label(setting)))
        .collect()
}

fn language_from_locale(locale: &str) -> LanguageSetting {
    LANGUAGE_SETTINGS
        .into_iter()
        .find(|setting| setting.locale() == locale)
        .unwrap_or_default()
}

/// The theme dropdown's rows, using the titlebar menu's labels.
fn theme_options() -> Vec<ComboOption> {
    vec![
        ComboOption::new("system", t!("theme.follow_system").to_string()),
        ComboOption::new("light", t!("theme.light_mode").to_string()),
        ComboOption::new("dark", t!("theme.dark_mode").to_string()),
    ]
}

fn theme_value(setting: ThemeSetting) -> &'static str {
    match setting {
        ThemeSetting::System => "system",
        ThemeSetting::Light => "light",
        ThemeSetting::Dark => "dark",
    }
}

fn theme_from_value(value: &str) -> ThemeSetting {
    match value {
        "light" => ThemeSetting::Light,
        "dark" => ThemeSetting::Dark,
        _ => ThemeSetting::System,
    }
}

/// The 表格 page's double-click action choices (DBeaver's `Spreadsheet.DoubleClickBehavior`).
fn double_click_options() -> Vec<ComboOption> {
    vec![
        ComboOption::new("none", t!("options.grid.double_click_none").to_string()),
        ComboOption::new("editor", t!("options.grid.double_click_editor").to_string()),
        ComboOption::new(
            "inline_editor",
            t!("options.grid.double_click_inline_editor").to_string(),
        ),
        ComboOption::new(
            "copy_value",
            t!("options.grid.double_click_copy_value").to_string(),
        ),
        ComboOption::new(
            "copy_paste_value",
            t!("options.grid.double_click_copy_paste_value").to_string(),
        ),
    ]
}

fn double_click_value(behavior: GridDoubleClickBehavior) -> &'static str {
    match behavior {
        GridDoubleClickBehavior::None => "none",
        GridDoubleClickBehavior::Editor => "editor",
        GridDoubleClickBehavior::InlineEditor => "inline_editor",
        GridDoubleClickBehavior::CopyValue => "copy_value",
        GridDoubleClickBehavior::CopyPasteValue => "copy_paste_value",
    }
}

fn double_click_from_value(value: &str) -> GridDoubleClickBehavior {
    match value {
        "none" => GridDoubleClickBehavior::None,
        "editor" => GridDoubleClickBehavior::Editor,
        "inline_editor" => GridDoubleClickBehavior::InlineEditor,
        "copy_value" => GridDoubleClickBehavior::CopyValue,
        "copy_paste_value" => GridDoubleClickBehavior::CopyPasteValue,
        _ => GridDoubleClickBehavior::InlineEditor,
    }
}

/// The SQL template context choices (DBeaver's `SQLContextTypeRegistry`), preserving an unknown
/// custom context from the settings so editing never silently rewrites it.
fn template_context_options(extra: Option<&str>) -> Vec<ComboOption> {
    let mut options: Vec<ComboOption> = sql_templates::TEMPLATE_CONTEXT_OPTIONS
        .iter()
        .map(|(value, label)| ComboOption::new(*value, *label))
        .collect();
    if let Some(extra) = extra {
        let extra = extra.trim();
        if !extra.is_empty()
            && !options
                .iter()
                .any(|option| option.value.eq_ignore_ascii_case(extra))
        {
            options.push(ComboOption::new(extra, extra));
        }
    }
    options
}

/// One of DBeaver's `BooleanState` styles (checked / unchecked / NULL).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BooleanStyleState {
    Checked,
    Unchecked,
    Null,
}

impl BooleanStyleState {
    const ALL: [BooleanStyleState; 3] = [
        BooleanStyleState::Checked,
        BooleanStyleState::Unchecked,
        BooleanStyleState::Null,
    ];

    fn title_key(self) -> &'static str {
        match self {
            BooleanStyleState::Checked => "options.grid.boolean_style_checked",
            BooleanStyleState::Unchecked => "options.grid.boolean_style_unchecked",
            BooleanStyleState::Null => "options.grid.boolean_style_null",
        }
    }
}

#[derive(Clone)]
pub(super) struct BooleanStyleRowControls {
    text: Entity<TextInput>,
    align: Entity<ComboBox>,
    font: Entity<ComboBox>,
    color: Entity<TextInput>,
}

#[derive(Clone)]
pub(super) struct BooleanStyleControls {
    mode: Entity<ComboBox>,
    rows: [BooleanStyleRowControls; 3],
}

fn boolean_style_row(
    settings: &BooleanStyleSettings,
    state: BooleanStyleState,
) -> &BooleanValueStyle {
    match state {
        BooleanStyleState::Checked => &settings.checked,
        BooleanStyleState::Unchecked => &settings.unchecked,
        BooleanStyleState::Null => &settings.null,
    }
}

fn boolean_style_row_mut(
    settings: &mut BooleanStyleSettings,
    state: BooleanStyleState,
) -> &mut BooleanValueStyle {
    match state {
        BooleanStyleState::Checked => &mut settings.checked,
        BooleanStyleState::Unchecked => &mut settings.unchecked,
        BooleanStyleState::Null => &mut settings.null,
    }
}

fn boolean_style_mode_value(mode: BooleanStyleMode) -> &'static str {
    match mode {
        BooleanStyleMode::Icon => "icon",
        BooleanStyleMode::Text => "text",
    }
}

fn boolean_style_mode_from_value(value: &str) -> BooleanStyleMode {
    match value {
        "text" => BooleanStyleMode::Text,
        _ => BooleanStyleMode::Icon,
    }
}

fn boolean_style_mode_options() -> Vec<ComboOption> {
    vec![
        ComboOption::new("icon", t!("options.grid.boolean_mode_icon").to_string()),
        ComboOption::new("text", t!("options.grid.boolean_mode_text").to_string()),
    ]
}

fn boolean_style_align_value(align: BooleanStyleAlign) -> &'static str {
    match align {
        BooleanStyleAlign::Left => "left",
        BooleanStyleAlign::Center => "center",
        BooleanStyleAlign::Right => "right",
    }
}

fn boolean_style_align_from_value(value: &str) -> BooleanStyleAlign {
    match value {
        "left" => BooleanStyleAlign::Left,
        "right" => BooleanStyleAlign::Right,
        _ => BooleanStyleAlign::Center,
    }
}

fn boolean_style_align_options() -> Vec<ComboOption> {
    [
        BooleanStyleAlign::Left,
        BooleanStyleAlign::Center,
        BooleanStyleAlign::Right,
    ]
    .into_iter()
    .map(|align| {
        let label = match align {
            BooleanStyleAlign::Left => t!("options.grid.boolean_align_left"),
            BooleanStyleAlign::Center => t!("options.grid.boolean_align_center"),
            BooleanStyleAlign::Right => t!("options.grid.boolean_align_right"),
        };
        ComboOption::new(boolean_style_align_value(align), label.to_string())
    })
    .collect()
}

fn boolean_style_font_value(font: BooleanStyleFont) -> &'static str {
    match font {
        BooleanStyleFont::Normal => "normal",
        BooleanStyleFont::Bold => "bold",
        BooleanStyleFont::Italic => "italic",
    }
}

fn boolean_style_font_from_value(value: &str) -> BooleanStyleFont {
    match value {
        "bold" => BooleanStyleFont::Bold,
        "italic" => BooleanStyleFont::Italic,
        _ => BooleanStyleFont::Normal,
    }
}

fn boolean_style_font_options() -> Vec<ComboOption> {
    [
        BooleanStyleFont::Normal,
        BooleanStyleFont::Bold,
        BooleanStyleFont::Italic,
    ]
    .into_iter()
    .map(|font| {
        let label = match font {
            BooleanStyleFont::Normal => t!("options.grid.boolean_font_normal"),
            BooleanStyleFont::Bold => t!("options.grid.boolean_font_bold"),
            BooleanStyleFont::Italic => t!("options.grid.boolean_font_italic"),
        };
        ComboOption::new(boolean_style_font_value(font), label.to_string())
    })
    .collect()
}

fn make_boolean_style_row(
    theme: Theme,
    state: BooleanStyleState,
    style: &BooleanValueStyle,
    weak: WeakEntity<AppView>,
    cx: &mut Context<'_, AppView>,
) -> BooleanStyleRowControls {
    let text_weak = weak.clone();
    let text = cx.new(|cx| {
        TextInput::new(theme, style.text.clone(), TextInputOptions::default(), cx).on_change(
            Rc::new(move |value, _window, cx| {
                let _ = text_weak.update(cx, |app, cx| {
                    boolean_style_row_mut(&mut app.options_boolean_style, state).text =
                        value.to_string();
                    cx.notify();
                });
            }),
        )
    });
    let align_weak = weak.clone();
    let align_selected = boolean_style_align_value(style.align).to_string();
    let align = cx.new(|cx| {
        ComboBox::new(
            theme,
            boolean_style_align_options(),
            align_selected,
            80.0,
            cx,
        )
        .searchable(false)
        .field_width(74.0)
        .height(22.0)
        .text_size(11.0)
        .radius(0.0)
        .on_select(Rc::new(move |value, _window, cx| {
            let align = boolean_style_align_from_value(value);
            let _ = align_weak.update(cx, |app, cx| {
                boolean_style_row_mut(&mut app.options_boolean_style, state).align = align;
                cx.notify();
            });
        }))
    });
    let font_weak = weak.clone();
    let font_selected = boolean_style_font_value(style.font).to_string();
    let font = cx.new(|cx| {
        ComboBox::new(theme, boolean_style_font_options(), font_selected, 86.0, cx)
            .searchable(false)
            .field_width(80.0)
            .height(22.0)
            .text_size(11.0)
            .radius(0.0)
            .on_select(Rc::new(move |value, _window, cx| {
                let font = boolean_style_font_from_value(value);
                let _ = font_weak.update(cx, |app, cx| {
                    boolean_style_row_mut(&mut app.options_boolean_style, state).font = font;
                    cx.notify();
                });
            }))
    });
    let color_weak = weak;
    let color = cx.new(|cx| {
        TextInput::new(
            theme,
            style.color.clone().unwrap_or_default(),
            TextInputOptions {
                placeholder: "#RRGGBB".into(),
                ..Default::default()
            },
            cx,
        )
        .on_change(Rc::new(move |value, _window, cx| {
            let _ = color_weak.update(cx, |app, cx| {
                let trimmed = value.trim();
                boolean_style_row_mut(&mut app.options_boolean_style, state).color =
                    (!trimmed.is_empty()).then(|| trimmed.to_string());
                cx.notify();
            });
        }))
    });
    BooleanStyleRowControls {
        text,
        align,
        font,
        color,
    }
}

/// The editor font families, the built-in default first.
fn editor_font_options() -> Vec<ComboOption> {
    let mut options = vec![ComboOption::new(
        DEFAULT_FONT_VALUE,
        t!("options.editor.font_default").to_string(),
    )];
    options.extend(
        EDITOR_FONTS
            .iter()
            .map(|family| ComboOption::new(*family, *family)),
    );
    options
}

fn font_option_value(family: &str) -> String {
    if family.is_empty() {
        DEFAULT_FONT_VALUE.to_string()
    } else {
        family.to_string()
    }
}

fn font_from_value(value: &str) -> String {
    if value == DEFAULT_FONT_VALUE {
        String::new()
    } else {
        value.to_string()
    }
}

fn editor_size_options() -> Vec<ComboOption> {
    EDITOR_FONT_SIZES
        .iter()
        .map(|size| ComboOption::new(size.to_string(), format!("{size}px")))
        .collect()
}

/// The UI font families offered by the 常规 / 数据 pages, the built-in system default first.
const PANEL_FONTS: &[&str] = &[
    "Segoe UI",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "PingFang SC",
    "Noto Sans CJK SC",
    "Arial",
    "Helvetica Neue",
    "Verdana",
    "Consolas",
    "Cascadia Code",
    "JetBrains Mono",
    "DejaVu Sans Mono",
    "Ubuntu Mono",
];

fn panel_font_options() -> Vec<ComboOption> {
    let mut options = vec![ComboOption::new(
        DEFAULT_FONT_VALUE,
        t!("options.font.default").to_string(),
    )];
    options.extend(
        PANEL_FONTS
            .iter()
            .map(|family| ComboOption::new(*family, *family)),
    );
    options
}

/// The combo value for a panel font size: the shortest exact spelling (`12`, not `12.0`).
fn panel_size_value(size: f32) -> String {
    if size.fract() == 0.0 {
        format!("{size:.0}")
    } else {
        size.to_string()
    }
}

fn panel_size_options() -> Vec<ComboOption> {
    super::UI_FONT_SIZES
        .iter()
        .map(|size| ComboOption::new(panel_size_value(*size), format!("{size}px")))
        .collect()
}

/// A panel font-family dropdown whose selection stages `set`.
fn panel_font_combo(
    cx: &mut Context<'_, AppView>,
    theme: Theme,
    selected: &str,
    set: impl Fn(&mut AppView, String) + 'static,
) -> Entity<ComboBox> {
    let weak = cx.weak_entity();
    let selected = font_option_value(selected);
    cx.new(|cx| {
        ComboBox::new(theme, panel_font_options(), selected, 200.0, cx)
            .full_width()
            .on_select(Rc::new(move |value, _window, cx| {
                let family = font_from_value(value);
                let _ = weak.update(cx, |app, cx| {
                    set(app, family);
                    cx.notify();
                });
            }))
    })
}

/// A panel font-size dropdown whose selection stages `set`.
fn panel_size_combo(
    cx: &mut Context<'_, AppView>,
    theme: Theme,
    selected: f32,
    set: impl Fn(&mut AppView, f32) + 'static,
) -> Entity<ComboBox> {
    let weak = cx.weak_entity();
    let selected = panel_size_value(selected);
    cx.new(|cx| {
        ComboBox::new(theme, panel_size_options(), selected, 120.0, cx)
            .field_width(88.0)
            .on_select(Rc::new(move |value, _window, cx| {
                let size = value.parse().unwrap_or(dbear_config::DEFAULT_NAV_FONT_SIZE);
                let _ = weak.update(cx, |app, cx| {
                    set(app, size);
                    cx.notify();
                });
            }))
    })
}

pub(super) fn resolve_editor_font(family: &str) -> String {
    if family.is_empty() {
        super::default_editor_font().to_string()
    } else {
        family.to_string()
    }
}

/// A failed data-directory move. It stays typed until it reaches the UI, so the directory
/// conflicts get a translated message instead of the config store's English one.
enum DataDirMoveFailure {
    Conflict(String),
    Nested,
    OutsideHome,
    Other(String),
}

impl From<ConfigError> for DataDirMoveFailure {
    fn from(error: ConfigError) -> Self {
        match error {
            ConfigError::DataDirConflict(path) => Self::Conflict(path),
            ConfigError::DataDirNested => Self::Nested,
            ConfigError::DataDirOutsideHome => Self::OutsideHome,
            other => Self::Other(other.to_string()),
        }
    }
}

impl DataDirMoveFailure {
    fn message(self) -> String {
        match self {
            Self::Conflict(path) => t!("options.data.err_conflict", path = path).to_string(),
            Self::Nested => t!("options.data.err_nested").to_string(),
            Self::OutsideHome => t!("options.data.err_outside_home").to_string(),
            Self::Other(error) => t!("options.data.move_failed", error = error).to_string(),
        }
    }
}

/// The widest the settings column grows on a wide window. The reference layout keeps the
/// controls in one readable column instead of stretching them across the whole pane.
const OPTIONS_CONTENT_WIDTH: f32 = 620.0;

/// A small, muted section heading above a settings card.
pub(super) fn section_label(theme: Theme, label: String) -> impl IntoElement {
    div()
        .flex_none()
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_muted))
        .child(label)
}

/// The bordered card that groups related setting rows. A row's own bottom divider supplies the
/// separation inside; `overflow_hidden` keeps that divider inside the rounded corners.
pub(super) fn settings_card(theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .border_1()
        .border_color(rgb(theme.border))
        .bg(rgb(theme.dialog_face))
        .overflow_hidden()
}

/// One setting row: the title on the left, its control on the right. `divider` draws the hairline
/// to the next row; the last row of a card passes `false`.
///
/// The row deliberately carries no description line: the Options window stays compact and every
/// option's meaning is documented on the website's Settings page (`site/guide/settings.md`).
pub(super) fn setting_row(
    id: &'static str,
    theme: Theme,
    title: String,
    _hint: Option<String>,
    control: AnyElement,
    divider: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .w_full()
        .px(px(14.0))
        .py(px(11.0))
        .when(divider, move |row| {
            row.border_b_1().border_color(rgb(theme.border))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text))
                        .child(title),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_none()
                .child(control),
        )
}

/// A setting row whose control is a switch. The row owns the click (the switch is an inert
/// indicator), so the whole line toggles and the control only reflects the state.
pub(super) fn toggle_row(
    theme: Theme,
    id: &'static str,
    title: String,
    hint: Option<String>,
    checked: bool,
    divider: bool,
) -> Stateful<Div> {
    setting_row(
        id,
        theme,
        title,
        hint,
        Switch::new(SharedString::from(format!("{id}-switch")))
            .checked(checked)
            .with_size(gpui_kit::component::Size::Small)
            .tab_stop(false)
            .into_any_element(),
        divider,
    )
    .cursor_pointer()
}

/// A row's font family and size dropdowns, kept at the same widths on every page.
fn font_controls(font: AnyElement, size: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_none()
        .child(div().w(px(190.0)).flex_none().child(font))
        .child(div().w(px(88.0)).flex_none().child(size))
        .into_any_element()
}

/// The root view of the Options OS window. It re-renders whenever `AppView` changes.
pub(super) struct OptionsWindow {
    app: WeakEntity<AppView>,
    _subscription: Subscription,
}

impl OptionsWindow {
    pub(super) fn new(
        app: WeakEntity<AppView>,
        app_entity: &Entity<AppView>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let subscription = cx.observe(app_entity, |_, _, cx| cx.notify());
        Self {
            app,
            _subscription: subscription,
        }
    }
}

impl Render for OptionsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let Some(app) = self.app.upgrade() else {
            return div().into_any_element();
        };
        app.update(cx, |app, cx| app.options_window_contents(window, cx))
    }
}

impl AppView {
    /// Open the Options window, or raise it if it is already open.
    pub(super) fn open_options(&mut self, cx: &mut Context<'_, Self>) {
        if self.options_window.is_some() {
            self.focus_options_window(cx);
            return;
        }
        self.options_language = self.language;
        self.options_theme = self.theme_setting;
        self.options_section = OptionsSection::General;
        self.options_editor_font_family = self.editor_font_family.clone();
        self.options_editor_font_size = self.editor_font_size;
        self.options_nav_font_family = self.nav_font_family.clone();
        self.options_nav_font_size = self.nav_font_size;
        self.options_main_font_family = self.main_font_family.clone();
        self.options_main_font_size = self.main_font_size;
        self.options_grid_font_family = self.grid_font_family.clone();
        self.options_grid_font_size = self.grid_font_size;
        self.options_ui_ctrl_wheel_zoom = self.ui_ctrl_wheel_zoom;
        self.options_compact_layout = self.compact_layout;
        self.options_editor_line_numbers = self.editor_line_numbers;
        self.options_editor_word_wrap = self.editor_word_wrap;
        self.options_editor_ctrl_wheel_zoom = self.editor_ctrl_wheel_zoom;
        self.options_grid_show_comments = self.grid_show_comments;
        self.options_grid_show_whitespace = self.grid_show_whitespace;
        self.options_grid_mark_value_occurrences = self.grid_mark_value_occurrences;
        self.options_grid_colorize_types = self.grid_colorize_types;
        self.options_grid_show_column_position = self.grid_show_column_position;
        self.options_grid_show_attribute_ordering = self.grid_show_attribute_ordering;
        self.options_grid_visualize_complex_columns = self.grid_visualize_complex_columns;
        self.options_grid_show_odd_rows = self.grid_show_odd_rows;
        self.set_options_grid_row_batch_size(self.grid_row_batch_size.to_string(), cx);
        self.options_grid_highlight_selected_rows = self.grid_highlight_selected_rows;
        self.options_grid_show_boolean_as_checkbox = self.grid_show_boolean_as_checkbox;
        self.options_grid_click_toggle_boolean = self.grid_click_toggle_boolean;
        self.options_boolean_style = (*self.boolean_style).clone();
        self.options_sql_templates = self.sql_templates.clone();
        self.options_sql_template_selected = None;
        self.options_sql_template_error = None;
        self.options_grid_right_justify_numbers = self.grid_right_justify_numbers;
        self.options_grid_right_justify_datetime = self.grid_right_justify_datetime;
        self.options_grid_double_click_behavior = self.grid_double_click_behavior;
        self.ensure_grid_double_click_combo(cx);
        self.options_grid_inline_enter = self.grid_inline_enter;
        self.options_grid_calc_column_width_by_values = self.grid_calc_column_width_by_values;
        self.set_options_grid_max_column_def_width(self.grid_max_column_def_width.to_string(), cx);
        self.set_options_grid_value_max_text_kb(self.grid_value_max_text_kb.to_string(), cx);
        self.options_grid_value_auto_apply = self.grid_value_auto_apply;
        self.options_grid_value_auto_format = self.grid_value_auto_format;
        self.options_shortcuts = self.shortcuts.clone();
        self.options_preserve_object_search = self.preserve_object_search;
        self.options_restore_session = self.restore_session;
        self.options_single_click_open = self.single_click_open;
        self.options_stop_on_error = self.stop_on_error;
        self.options_sql_output_auto_show = self.sql_output_auto_show;
        self.options_sql_output_clear_before_execute = self.sql_output_clear_before_execute;
        self.options_sql_safety_enabled = self.sql_safety_enabled;
        self.options_sql_safety_rules = self.sql_safety_rules.clone();
        self.options_audit_log_enabled = self.audit_log_enabled;
        self.options_audit_log_days = self.audit_log_days.to_string();
        self.options_ai_api_style = self.ai_api_style.clone();
        self.options_ai_base_url = self.ai_base_url.clone();
        self.options_ai_model = self.ai_model.clone();
        self.options_ai_api_key = self.ai_api_key.clone();
        self.options_ai_schema_context = self.ai_schema_context;
        self.options_mcp_enabled = self.mcp_enabled;
        self.options_mcp_port = self.mcp_port.to_string();
        self.options_mcp_token = self.mcp_token.clone();
        if self.options_mcp_token.is_empty() {
            self.options_mcp_token = super::ai::generate_token();
        }
        self.options_ai_error = None;
        self.options_mcp_copied = None;
        self.ensure_ai_options_controls(cx);
        self.options_update_repo_url = self.update_repo_url.clone();
        self.options_update_auto_check = self.update_auto_check;
        self.ensure_update_options_controls(cx);
        self.options_data_dir = self.config.root().display().to_string();
        self.options_data_dir_error = None;
        self.options_data_dir_moving = false;
        self.options_data_dir_close = false;
        self.set_options_max_statements(self.max_statements_per_run.to_string(), cx);
        self.set_options_query_max_rows(self.query_max_rows.to_string(), cx);
        self.recording_shortcut = None;
        self.ensure_shortcut_search(cx);
        self.ensure_language_combo(cx);
        self.ensure_theme_combo(cx);
        self.ensure_editor_combos(cx);
        self.ensure_boolean_style_controls(cx);
        self.ensure_sql_template_controls(cx);
        self.select_default_sql_template();
        self.sync_sql_template_controls(cx);
        self.ensure_data_dir_input(cx);
        self.set_options_data_dir(self.options_data_dir.clone(), cx);
        let weak = cx.weak_entity();
        let app_entity = cx.entity();
        let focus = self.options_focus.clone();
        let title = t!("options.title").to_string();
        cx.defer(move |cx: &mut App| {
            let Some(_app) = weak.upgrade() else {
                return;
            };
            let bounds = Bounds::centered(None, size(px(860.0), px(620.0)), cx);
            let view_weak = weak.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // Below this the font controls no longer fit beside their labels.
                    window_min_size: Some(size(px(720.0), px(480.0))),
                    ..ui::window_options(title)
                },
                move |window, cx| {
                    #[cfg(target_os = "windows")]
                    crate::win_resize::install(window);
                    // `open_window` does not raise what it opens, so the window can otherwise
                    // appear behind the main window.
                    window.activate_window();
                    let view = cx.new(|cx| OptionsWindow::new(view_weak.clone(), &app_entity, cx));
                    let root = cx.new(|cx| gpui_kit::component::Root::new(view, window, cx));
                    // Focus the window root so ESC reaches its handler before any control is
                    // focused.
                    window.focus(&focus, cx);
                    root
                },
            );
            store_opened_window(weak.clone(), opened, cx, |app, handle| {
                app.options_window = Some(handle);
            });
        });
    }

    /// Raise the already-open Options window.
    fn focus_options_window(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(handle) = self.options_window {
            let _ = handle.update(cx, |_, window, _| {
                window.activate_window();
                window.refresh();
            });
        }
    }

    /// Close the Options window (called from its footer/ESC, where the window is at hand).
    pub(super) fn close_options(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        // A data-directory move cannot be cancelled safely: let it finish first, then close.
        if self.options_data_dir_moving {
            return;
        }
        self.options_window = None;
        window.remove_window();
        cx.notify();
    }

    fn ensure_language_combo(&mut self, cx: &mut Context<'_, Self>) {
        if self.language_combo.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let combo = cx.new(|cx| {
            ComboBox::new(theme, language_options(), self.language.locale(), 220.0, cx)
                // The language picker is the only setting on this page whose value is a full
                // sentence-like label; give it a slightly taller field than the compact 20px
                // default so the selected name is comfortable to read.
                .field_width(170.0)
                .height(28.0)
                .text_size(12.5)
                .on_select(Rc::new(move |value, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.options_language = language_from_locale(value);
                        cx.notify();
                    });
                }))
        });
        self.language_combo = Some(combo);
    }

    /// Build the 常规 page's theme dropdown on the first open, mirroring `ensure_language_combo`.
    /// It stages the same setting the titlebar's theme menu switches, so 取消 leaves both alone.
    fn ensure_theme_combo(&mut self, cx: &mut Context<'_, Self>) {
        if self.theme_combo.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let selected = theme_value(self.options_theme);
        let combo = cx.new(|cx| {
            ComboBox::new(theme, theme_options(), selected, 170.0, cx)
                .field_width(170.0)
                .height(28.0)
                .text_size(12.5)
                .searchable(false)
                .on_select(Rc::new(move |value, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        // The appearance mode takes effect at once (参考 Winc: the mode picker and
                        // the theme list both repaint the app straight away), so the dropdown and
                        // the titlebar menu stay in step.
                        app.set_theme(theme_from_value(value), cx);
                        cx.notify();
                    });
                }))
        });
        self.theme_combo = Some(combo);
    }

    /// The 表格 page's 双击行为 dropdown, created on first open and reused afterwards.
    fn ensure_grid_double_click_combo(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(combo) = self.grid_double_click_combo.clone() {
            let selected = double_click_value(self.options_grid_double_click_behavior).to_string();
            combo.update(cx, |combo, cx| {
                combo.set_options(double_click_options(), cx);
                combo.set_selected(selected, cx);
            });
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let selected = double_click_value(self.options_grid_double_click_behavior);
        let combo = cx.new(|cx| {
            ComboBox::new(theme, double_click_options(), selected, 200.0, cx)
                .field_width(200.0)
                .height(24.0)
                .text_size(12.5)
                .searchable(false)
                .on_select(Rc::new(move |value, _window, cx| {
                    let behavior = double_click_from_value(value);
                    let _ = weak.update(cx, |app, cx| {
                        app.options_grid_double_click_behavior = behavior;
                        cx.notify();
                    });
                }))
        });
        self.grid_double_click_combo = Some(combo);
    }

    /// Keep the 表格 page's 双击行为 dropdown in step with the staged value (used by 恢复默认).
    fn sync_grid_double_click_combo(&mut self, cx: &mut Context<'_, Self>) {
        let Some(combo) = self.grid_double_click_combo.clone() else {
            return;
        };
        let selected = double_click_value(self.options_grid_double_click_behavior).to_string();
        combo.update(cx, |combo, cx| {
            combo.set_options(double_click_options(), cx);
            combo.set_selected(selected, cx);
        });
    }

    /// The 常规 page's theme list (参考 Winc's Appearance page): one row per appearance, each
    /// row a list of theme thumbnails. The staged mode decides which rows show — 跟随系统 shows
    /// both, so the user picks a theme for each appearance.
    fn theme_scheme_picker(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut picker = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .px(px(14.0))
            .py(px(11.0))
            .border_b_1()
            .border_color(rgb(theme.border));
        if matches!(
            self.options_theme,
            ThemeSetting::Light | ThemeSetting::System
        ) {
            picker = picker.child(self.theme_scheme_section(
                t!("options.general.light_theme").to_string(),
                false,
                cx,
            ));
        }
        if matches!(
            self.options_theme,
            ThemeSetting::Dark | ThemeSetting::System
        ) {
            picker = picker.child(self.theme_scheme_section(
                t!("options.general.dark_theme").to_string(),
                true,
                cx,
            ));
        }
        picker
    }

    /// One appearance's list of themes, with the selected one framed in its own accent colour.
    fn theme_scheme_section(
        &self,
        label: String,
        dark: bool,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selected = if dark {
            self.theme_scheme_dark.clone()
        } else {
            self.theme_scheme_light.clone()
        };
        let entries: Vec<&'static ThemeEntry> = if dark {
            crate::theme::catalog::dark_themes().collect()
        } else {
            crate::theme::catalog::light_themes().collect()
        };
        // The user themes follow the built-in ones, each in the appearance it declares.
        let user: Vec<crate::theme::UserTheme> = self
            .user_themes
            .iter()
            .filter(|theme| theme.tokens.dark == dark)
            .cloned()
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .w_full()
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.text_muted))
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .children(
                        entries.into_iter().map(|entry| {
                            self.theme_scheme_card(entry, dark, selected == entry.id, cx)
                        }),
                    )
                    .children(user.into_iter().map(|user| {
                        let id = user.id.clone();
                        self.user_theme_card(user, dark, selected == id, cx)
                    })),
            )
            // 新建主题 writes a user theme file next to the config and selects it; the user then
            // edits the few colours that should differ (参考 Winc's theme files).
            .child(
                div()
                    .id(SharedString::from(format!(
                        "theme-new-{}",
                        if dark { "dark" } else { "light" }
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.brand))
                    .hover(move |style| style.text_color(rgb(theme.text)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.new_user_theme(dark, cx);
                    }))
                    .child(t!("theme.new").to_string()),
            )
    }

    /// One theme thumbnail: a miniature window drawn in the theme's own colours (a sidebar with a
    /// selected row, an editor with a tab and a few lines), with the theme's name below.
    /// Clicking applies the theme at once (参考 Winc: the pick repaints the app immediately).
    fn theme_scheme_card(
        &self,
        entry: &'static ThemeEntry,
        dark: bool,
        selected: bool,
        cx: &mut Context<'_, Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let palette = Theme::from_tokens(entry.tokens);
        let border = if selected {
            palette.brand
        } else {
            palette.border
        };
        let id = SharedString::from(format!("theme-scheme-{}", entry.id));
        let label = t!(entry.label_key).to_string();
        let theme_id = entry.id;
        div()
            .id(id)
            .flex()
            .flex_col()
            .gap_1()
            .w(px(122.0))
            .flex_none()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| {
                // A palette is a visual preference: it takes effect at once, so the thumbnail the
                // user picked is the palette on screen.
                this.set_theme_scheme(dark, theme_id, cx);
                cx.notify();
            }))
            .child(theme_thumbnail(palette, border))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if selected {
                        palette.brand
                    } else {
                        theme.text_muted
                    }))
                    .child(label),
            )
    }

    /// One user theme's thumbnail: the same miniature window, drawn in the colours of the theme
    /// file. Clicking applies it at once.
    fn user_theme_card(
        &self,
        user: crate::theme::UserTheme,
        dark: bool,
        selected: bool,
        cx: &mut Context<'_, Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let palette = crate::theme::palette_of(&user);
        let border = if selected {
            palette.brand
        } else {
            palette.border
        };
        let id = SharedString::from(format!("theme-user-{}", user.id));
        let label = user.name.clone();
        let theme_id = user.id.clone();
        div()
            .id(id)
            .flex()
            .flex_col()
            .gap_1()
            .w(px(122.0))
            .flex_none()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.set_theme_scheme(dark, &theme_id, cx);
                cx.notify();
            }))
            .child(theme_thumbnail(palette, border))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if selected {
                        palette.brand
                    } else {
                        theme.text_muted
                    }))
                    .child(label),
            )
    }

    /// Build the 快捷键 page's search box on the first open; its text filters the command list by
    /// label, command id or bound keystroke.
    fn ensure_shortcut_search(&mut self, cx: &mut Context<'_, Self>) {
        self.options_shortcut_filter.clear();
        if let Some(search) = self.options_shortcut_search.clone() {
            search.update(cx, |input, cx| input.set_text("", cx));
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let search = cx.new(move |cx| {
            TextInput::new(
                theme,
                "",
                TextInputOptions {
                    placeholder: t!("keymap.search").to_string().into(),
                    icon: Some("icons/search.svg"),
                    clearable: true,
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.options_shortcut_filter = text.to_string();
                    cx.notify();
                });
            }))
        });
        self.options_shortcut_search = Some(search);
    }

    /// Build the editor and panel font dropdowns on the first open, mirroring
    /// `ensure_language_combo`.
    fn ensure_editor_combos(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.editor_font_combo.is_none() {
            let weak = cx.weak_entity();
            let selected = font_option_value(&self.options_editor_font_family);
            let combo = cx.new(|cx| {
                ComboBox::new(theme, editor_font_options(), selected, 200.0, cx)
                    .full_width()
                    .on_select(Rc::new(move |value, _window, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.options_editor_font_family = font_from_value(value);
                            cx.notify();
                        });
                    }))
            });
            self.editor_font_combo = Some(combo);
        }
        if self.editor_size_combo.is_none() {
            let weak = cx.weak_entity();
            let selected = self.options_editor_font_size.to_string();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, editor_size_options(), selected, 120.0, cx)
                    .field_width(88.0)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let size = value.parse().unwrap_or(DEFAULT_EDITOR_FONT_SIZE);
                        let _ = weak.update(cx, |app, cx| {
                            app.options_editor_font_size = size;
                            cx.notify();
                        });
                    }))
            });
            self.editor_size_combo = Some(combo);
        }
        if self.nav_font_combo.is_none() {
            self.nav_font_combo = Some(panel_font_combo(
                cx,
                theme,
                &self.options_nav_font_family,
                |app, family| app.options_nav_font_family = family,
            ));
        }
        if self.nav_size_combo.is_none() {
            self.nav_size_combo = Some(panel_size_combo(
                cx,
                theme,
                self.options_nav_font_size,
                |app, size| app.options_nav_font_size = size,
            ));
        }
        if self.main_font_combo.is_none() {
            self.main_font_combo = Some(panel_font_combo(
                cx,
                theme,
                &self.options_main_font_family,
                |app, family| app.options_main_font_family = family,
            ));
        }
        if self.main_size_combo.is_none() {
            self.main_size_combo = Some(panel_size_combo(
                cx,
                theme,
                self.options_main_font_size,
                |app, size| app.options_main_font_size = size,
            ));
        }
        if self.grid_font_combo.is_none() {
            self.grid_font_combo = Some(panel_font_combo(
                cx,
                theme,
                &self.options_grid_font_family,
                |app, family| app.options_grid_font_family = family,
            ));
        }
        if self.grid_size_combo.is_none() {
            self.grid_size_combo = Some(panel_size_combo(
                cx,
                theme,
                self.options_grid_font_size,
                |app, size| app.options_grid_font_size = size,
            ));
        }
    }

    pub(super) fn sync_language_combo(&mut self, cx: &mut Context<'_, Self>) {
        let Some(combo) = self.language_combo.clone() else {
            return;
        };
        let selected = self.options_language.locale().to_string();
        combo.update(cx, |combo, cx| {
            combo.set_options(language_options(), cx);
            combo.set_selected(selected, cx);
        });
    }

    /// Keep the theme dropdown's labels (the UI language can change while Options is open) and its
    /// staged selection in step with `options_theme`.
    pub(super) fn sync_theme_combo(&mut self, cx: &mut Context<'_, Self>) {
        let Some(combo) = self.theme_combo.clone() else {
            return;
        };
        let selected = theme_value(self.options_theme).to_string();
        // Deferred: `set_theme` runs from inside the dropdown's own `on_select` (the pick lands
        // while the combo is mid-update), and updating it re-entrantly there double-leases the
        // entity and aborts the app. The next tick is visually indistinguishable.
        cx.defer(move |cx| {
            combo.update(cx, |combo, cx| {
                combo.set_options(theme_options(), cx);
                combo.set_selected(selected, cx);
            });
        });
    }

    /// Keep the editor dropdowns' rows and selection in step with the staged settings.
    pub(super) fn sync_editor_combos(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(combo) = self.editor_font_combo.clone() {
            let selected = font_option_value(&self.options_editor_font_family);
            combo.update(cx, |combo, cx| {
                combo.set_options(editor_font_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.editor_size_combo.clone() {
            let selected = self.options_editor_font_size.to_string();
            combo.update(cx, |combo, cx| {
                combo.set_options(editor_size_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.nav_font_combo.clone() {
            let selected = font_option_value(&self.options_nav_font_family);
            combo.update(cx, |combo, cx| {
                combo.set_options(panel_font_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.nav_size_combo.clone() {
            let selected = panel_size_value(self.options_nav_font_size);
            combo.update(cx, |combo, cx| {
                combo.set_options(panel_size_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.main_font_combo.clone() {
            let selected = font_option_value(&self.options_main_font_family);
            combo.update(cx, |combo, cx| {
                combo.set_options(panel_font_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.main_size_combo.clone() {
            let selected = panel_size_value(self.options_main_font_size);
            combo.update(cx, |combo, cx| {
                combo.set_options(panel_size_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.grid_font_combo.clone() {
            let selected = font_option_value(&self.options_grid_font_family);
            combo.update(cx, |combo, cx| {
                combo.set_options(panel_font_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
        if let Some(combo) = self.grid_size_combo.clone() {
            let selected = panel_size_value(self.options_grid_font_size);
            combo.update(cx, |combo, cx| {
                combo.set_options(panel_size_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
    }

    /// Build the 数据 page's path field on the first open.
    fn ensure_data_dir_input(&mut self, cx: &mut Context<'_, Self>) {
        if self.options_data_dir_input.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let text = self.options_data_dir.clone();
        let input = cx.new(move |cx| {
            TextInput::new(
                theme,
                text,
                TextInputOptions {
                    placeholder: t!("options.data.directory").to_string().into(),
                    icon: Some("icons/folder.svg"),
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.options_data_dir = text.to_string();
                    app.options_data_dir_error = None;
                    cx.notify();
                });
            }))
        });
        self.options_data_dir_input = Some(input);
    }

    /// Stage a data directory (from the field or the folder picker) and clear any old error.
    fn set_options_data_dir(&mut self, value: String, cx: &mut Context<'_, Self>) {
        self.options_data_dir = value.clone();
        self.options_data_dir_error = None;
        if let Some(input) = self.options_data_dir_input.clone() {
            input.update(cx, |input, cx| input.set_text(value, cx));
        }
        cx.notify();
    }

    /// Whether the staged 数据 page directory differs from the active one. An empty field counts
    /// as changed so 应用 / 确定 can report it instead of silently ignoring it.
    fn options_data_dir_changed(&self) -> bool {
        let target = self.options_data_dir.trim();
        target.is_empty() || Path::new(target) != self.config.root()
    }

    /// Open the native folder picker for the 数据 page.
    fn browse_data_dir(&mut self, cx: &mut Context<'_, Self>) {
        if self.options_data_dir_moving {
            return;
        }
        let start = self.options_data_dir.trim().to_string();
        let title = t!("options.data.directory").to_string();
        cx.spawn(async move |this, cx| {
            let mut dialog = AsyncFileDialog::new().set_title(title);
            if !start.is_empty() && Path::new(&start).is_dir() {
                dialog = dialog.set_directory(&start);
            }
            let Some(handle) = dialog.pick_folder().await else {
                return;
            };
            let directory = handle.path().to_string_lossy().into_owned();
            let _ = this.update(cx, move |app, cx| app.set_options_data_dir(directory, cx));
        })
        .detach();
    }

    fn restore_default_data_dir(&mut self, cx: &mut Context<'_, Self>) {
        self.set_options_data_dir(self.config.home().display().to_string(), cx);
    }

    /// Apply the footer's 应用 / 确定. A staged data-directory change moves the user data on the
    /// blocking pool first, because the backup tree can be large; the other settings are applied
    /// once the store has been re-rooted.
    fn apply_options_or_move(
        &mut self,
        close: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.options_data_dir_moving {
            return;
        }
        if !self.options_data_dir_changed() {
            if self.apply_options(window, cx) && close {
                self.close_options(window, cx);
            }
            return;
        }
        let target = self.options_data_dir.trim().to_string();
        if target.is_empty() {
            self.options_data_dir_error = Some(t!("options.data.empty").to_string());
            cx.notify();
            return;
        }
        // A backup/restore/dump run writes under the current data directory from its own task;
        // moving that directory underneath it would leave the in-flight file behind.
        if self.backup_run_in_progress() {
            self.options_data_dir_error = Some(t!("options.data.busy").to_string());
            cx.notify();
            return;
        }
        self.options_data_dir_moving = true;
        self.options_data_dir_close = close;
        self.options_data_dir_error = None;
        cx.notify();
        let config = self.config.clone();
        let runtime = self.runtime.clone();
        let old_root = self.config.root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn_blocking(move || config.copy_data_dir(target))
                .await;
            let result = match result {
                Ok(Ok(pending)) => Ok(pending),
                Ok(Err(error)) => Err(DataDirMoveFailure::from(error)),
                Err(error) => Err(DataDirMoveFailure::Other(error.to_string())),
            };
            let _ = this.update(cx, move |app, cx| {
                app.finish_data_dir_move(result, old_root, cx)
            });
        })
        .detach();
    }

    /// The store has been re-rooted (or the move failed): refresh the paths that were resolved
    /// against the old directory, then apply the remaining staged settings.
    fn finish_data_dir_move(
        &mut self,
        result: Result<PendingDataDir, DataDirMoveFailure>,
        old_root: PathBuf,
        cx: &mut Context<'_, Self>,
    ) {
        self.options_data_dir_moving = false;
        // `finish` reconciles edits made while the copy ran and writes the pointer. It runs here,
        // on the UI thread, so nothing can be edited between the reconcile and the switch.
        let result = match result {
            Ok(pending) => pending.finish().map_err(DataDirMoveFailure::from),
            Err(error) => Err(error),
        };
        let store = match result {
            Ok(store) => store,
            Err(error) => {
                self.options_data_dir_error = Some(error.message());
                self.options_data_dir_close = false;
                cx.notify();
                return;
            }
        };
        self.config = Arc::new(store);
        let new_root = self.config.root().to_path_buf();
        self.options_data_dir = new_root.display().to_string();
        self.options_data_dir_error = None;
        if let Some(input) = self.options_data_dir_input.clone() {
            let path = self.options_data_dir.clone();
            input.update(cx, |input, cx| input.set_text(path, cx));
        }
        // Open query tabs keep the absolute `.sql` path they were bound to; move it with the data.
        for tab in &mut self.queries {
            if let Some(path) = tab.saved_path.as_ref()
                && let Ok(relative) = path.strip_prefix(&old_root)
            {
                tab.saved_path = Some(new_root.join(relative));
            }
        }
        self.refresh_query_files(cx);
        // The list selection is keyed by the old absolute `.sql` paths.
        self.query_selection = ListSelection::default();
        self.saved_query_selected = None;
        // The backup list stores absolute paths and the clipboard may point at a moved file.
        self.refresh_backups(cx);
        self.backup_clipboard = None;
        let close = std::mem::take(&mut self.options_data_dir_close);
        cx.notify();
        self.apply_after_data_move(close, cx);
    }

    /// Finish an applied data-directory move with the Options window that is still open.
    fn apply_after_data_move(&mut self, close: bool, cx: &mut Context<'_, Self>) {
        let Some(handle) = self.options_window else {
            return;
        };
        let weak = cx.weak_entity();
        // Read the window from the Options window's own update, outside this AppView update. A
        // nested `weak.update` here would borrow AppView twice (the tree-row pitfall).
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    if app.apply_options(window, cx) && close {
                        app.close_options(window, cx);
                    }
                });
            });
        });
    }

    fn apply_options(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> bool {
        if let Some(error) = sql_templates::validate_templates(&self.options_sql_templates) {
            self.options_sql_template_error = Some(error);
            self.options_section = OptionsSection::Templates;
            self.select_default_sql_template();
            self.sync_sql_template_controls(cx);
            cx.notify();
            return false;
        }
        self.options_sql_template_error = None;
        // Validate the AI/MCP fields before applying any other setting so an invalid Base URL or
        // MCP port cannot leave the window half-applied.
        let ai_base_url = match super::ai::validate_base_url(&self.options_ai_base_url) {
            Ok(url) => url,
            Err(error) => {
                self.options_ai_error = Some(error);
                self.options_section = OptionsSection::Ai;
                cx.notify();
                return false;
            }
        };
        let mcp_port = match self.options_mcp_port.trim().parse::<u16>() {
            Ok(port) if port > 0 => port,
            _ => {
                self.options_ai_error = Some(t!("options.ai.invalid_port").to_string());
                self.options_section = OptionsSection::Ai;
                cx.notify();
                return false;
            }
        };
        self.options_ai_error = None;
        self.editor_font_family = self.options_editor_font_family.clone();
        self.editor_font_size = self.options_editor_font_size;
        self.nav_font_family = self.options_nav_font_family.clone();
        self.nav_font_size = self.options_nav_font_size;
        self.main_font_family = self.options_main_font_family.clone();
        self.main_font_size = self.options_main_font_size;
        self.grid_font_family = self.options_grid_font_family.clone();
        self.grid_font_size = self.options_grid_font_size;
        self.ui_ctrl_wheel_zoom = self.options_ui_ctrl_wheel_zoom;
        self.compact_layout = self.options_compact_layout;
        self.notify_tab_bar(cx);
        self.tree_pane.update(cx, |_, cx| cx.notify());
        for grid in &self.grids {
            grid.update(cx, |_, cx| cx.notify());
        }
        self.editor_line_numbers = self.options_editor_line_numbers;
        self.editor_word_wrap = self.options_editor_word_wrap;
        self.editor_ctrl_wheel_zoom = self.options_editor_ctrl_wheel_zoom;
        self.grid_show_comments = self.options_grid_show_comments;
        self.grid_show_whitespace = self.options_grid_show_whitespace;
        self.grid_mark_value_occurrences = self.options_grid_mark_value_occurrences;
        self.grid_colorize_types = self.options_grid_colorize_types;
        self.grid_show_column_position = self.options_grid_show_column_position;
        self.grid_show_attribute_ordering = self.options_grid_show_attribute_ordering;
        self.grid_visualize_complex_columns = self.options_grid_visualize_complex_columns;
        self.grid_show_odd_rows = self.options_grid_show_odd_rows;
        if let Ok(size) = self.options_grid_row_batch_size.trim().parse::<u32>() {
            self.grid_row_batch_size = size.max(1);
        }
        self.grid_highlight_selected_rows = self.options_grid_highlight_selected_rows;
        self.grid_show_boolean_as_checkbox = self.options_grid_show_boolean_as_checkbox;
        self.grid_click_toggle_boolean = self.options_grid_click_toggle_boolean;
        let boolean_style_changed = self.options_boolean_style != *self.boolean_style;
        if boolean_style_changed {
            self.boolean_style = Arc::new(self.options_boolean_style.clone());
        }
        if self.options_sql_templates != self.sql_templates {
            self.sql_templates = self.options_sql_templates.clone();
            self.sql_template_source.replace(&self.sql_templates);
        }
        self.grid_right_justify_numbers = self.options_grid_right_justify_numbers;
        self.grid_right_justify_datetime = self.options_grid_right_justify_datetime;
        self.grid_double_click_behavior = self.options_grid_double_click_behavior;
        self.grid_inline_enter = self.options_grid_inline_enter;
        self.grid_calc_column_width_by_values = self.options_grid_calc_column_width_by_values;
        if let Ok(width) = self.options_grid_max_column_def_width.trim().parse::<u32>() {
            self.grid_max_column_def_width = width.min(100);
        }
        if let Ok(kb) = self.options_grid_value_max_text_kb.trim().parse::<u32>() {
            let (min, max) = dbear_config::VALUE_MAX_TEXT_KB_RANGE;
            self.grid_value_max_text_kb = if kb == 0 {
                dbear_config::DEFAULT_VALUE_MAX_TEXT_KB
            } else {
                kb.clamp(min, max)
            };
        }
        self.grid_value_auto_apply = self.options_grid_value_auto_apply;
        self.grid_value_auto_format = self.options_grid_value_auto_format;
        self.shortcuts = self.options_shortcuts.clone();
        self.preserve_object_search = self.options_preserve_object_search;
        self.restore_session = self.options_restore_session;
        self.single_click_open = self.options_single_click_open;
        self.stop_on_error = self.options_stop_on_error;
        self.sql_output_auto_show = self.options_sql_output_auto_show;
        self.sql_output_clear_before_execute = self.options_sql_output_clear_before_execute;
        self.sql_safety_enabled = self.options_sql_safety_enabled;
        self.sql_safety_rules = self.options_sql_safety_rules.clone();
        // The audit log: apply the retention window at once (stale daily files go); the toggle
        // gates every later statement write. An unreadable number keeps the current value.
        self.audit_log_days = self
            .options_audit_log_days
            .trim()
            .parse::<u32>()
            .unwrap_or(self.audit_log_days);
        self.audit_log_enabled = self.options_audit_log_enabled;
        if self.audit_log_enabled {
            super::audit::purge_old_logs(self.config.root(), self.audit_log_days);
        }
        // AI assistant / local MCP: the staged fields were validated above; persist the API key
        // and token in the encrypted secrets store, then start/stop/restart the loopback MCP
        // endpoint.
        self.ai_api_style = super::ai::ApiStyle::from_setting(&self.options_ai_api_style)
            .setting_value()
            .to_string();
        self.ai_base_url = ai_base_url;
        self.ai_model = self.options_ai_model.trim().to_string();
        self.ai_api_key = self.options_ai_api_key.trim().to_string();
        self.ai_schema_context = self.options_ai_schema_context;
        self.ai_chat.schema_cache = None;
        self.mcp_enabled = self.options_mcp_enabled;
        self.mcp_port = mcp_port;
        let mut token = self.options_mcp_token.trim().to_string();
        if token.is_empty() && self.mcp_enabled {
            token = super::ai::generate_token();
        }
        self.mcp_token = token;
        self.options_mcp_token = self.mcp_token.clone();
        self.persist_secrets(cx);
        self.sync_mcp_server(cx);
        self.update_repo_url =
            dbear_config::normalize_update_repo_url(&self.options_update_repo_url);
        self.update_auto_check = self.options_update_auto_check;
        // The 编辑器 settings reach the editors that are already open, not only the next one: the
        // font is rendered from the wrapper's options every frame, and 显示行号 / 自动换行 are
        // pushed into each editor's state here.
        self.apply_editor_display_settings(window, cx);
        if boolean_style_changed {
            for grid in &self.grids {
                grid.update(cx, |_, cx| cx.notify());
            }
        }
        // An empty or invalid entry keeps the current limit.
        if let Ok(limit) = self.options_max_statements.trim().parse::<u32>() {
            self.max_statements_per_run = limit;
        }
        // Same for the row limit, which the drivers read while collecting (publish it so a
        // running query picks the new value up on its next run).
        if let Ok(limit) = self.options_query_max_rows.trim().parse::<u32>() {
            self.query_max_rows = limit;
            dbear_core::set_query_row_limit(limit);
        }
        self.recording_shortcut = None;
        // Re-bind every command: the previously bound keystrokes are shadowed by a `NoAction`
        // so a changed or cleared shortcut stops firing.
        self.bound_keys = keymap::bind_keymap(cx, &self.shortcuts, &self.bound_keys);
        // The theme and its variants are applied the moment they are picked (see `set_theme` /
        // `set_theme_scheme`), so there is nothing to stage here any more.
        let theme = self.options_theme;
        self.set_theme(theme, cx);
        let language = self.options_language;
        self.set_language(language, cx);
        self.schedule_settings_save(cx);
        cx.notify();
        true
    }

    /// One entry of the left navigation: an icon and the page name in a rounded pill. The active
    /// page keeps a filled pill, exactly like the reference layout; the others only tint on hover.
    fn options_nav_item(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        active: bool,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let text = if active { theme.text } else { theme.text_muted };
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(30.0))
            .px(px(10.0))
            .flex_none()
            .cursor_pointer()
            .text_size(px(12.5))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(rgb(text))
            .when(active, move |style| style.bg(rgb(theme.button_hover_bg)))
            .when(!active, move |style| {
                style.hover(move |style| style.bg(rgba((theme.text << 8) | 0x0d)))
            })
            .child(
                svg()
                    .path(icon)
                    .w(px(15.0))
                    .h(px(15.0))
                    .flex_none()
                    .text_color(rgb(if active { theme.text } else { theme.text_muted })),
            )
            .child(label)
    }

    fn language_combo(&self, _cx: &mut Context<'_, Self>) -> AnyElement {
        match self.language_combo.clone() {
            Some(combo) => combo.into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn editor_font_combo(&self) -> AnyElement {
        match self.editor_font_combo.clone() {
            Some(combo) => combo.into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn editor_size_combo(&self) -> AnyElement {
        match self.editor_size_combo.clone() {
            Some(combo) => combo.into_any_element(),
            None => div().into_any_element(),
        }
    }

    pub(super) fn combo_element(combo: &Option<Entity<ComboBox>>) -> AnyElement {
        match combo.clone() {
            Some(combo) => combo.into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// The Options window's contents: a titlebar, the left nav, the active page and the footer.
    pub(super) fn options_window_contents(
        &self,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let radii = ui::window_radii(window, cx);
        // The shortcuts page keeps its search box fixed and scrolls only the command list, so it
        // owns its scrolling; every other page scrolls as one column.
        let pane = if self.options_section == OptionsSection::Shortcuts {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .bg(rgb(theme.dialog_bg))
                .child(self.options_page(cx))
                .into_any_element()
        } else {
            div()
                .id("options-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .overflow_y_scroll()
                .bg(rgb(theme.dialog_bg))
                .child(self.options_page(cx))
                .into_any_element()
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.dialog_face))
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .text_color(rgb(theme.text))
            .track_focus(&self.options_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_options(window, cx);
                }
            }))
            .child(ui::window_title_bar(
                t!("options.title").to_string(),
                theme,
                None,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .child(self.options_nav(cx))
                    .child(pane),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .h(px(52.0))
                    .px(px(20.0))
                    .bg(rgb(theme.header_bg))
                    .rounded_bl(radii.bottom_left)
                    .rounded_br(radii.bottom_right)
                    .border_t_1()
                    .border_color(rgb(theme.border))
                    .child(self.options_footer(cx)),
            )
            .children(self.options_copy_menu_element(cx))
            .into_any_element()
    }

    /// The centred settings column: the page title above the section cards. Its width is capped so
    /// the rows stay readable on a maximised window. The pages carry no descriptive paragraphs:
    /// the website's Settings page documents every option.
    fn options_page(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        // 数据 is the one page with no title: its navigation row already names it, and the page
        // starts directly with 存储位置.
        let header = (self.options_section != OptionsSection::Data).then(|| {
            let title = match self.options_section {
                OptionsSection::General => t!("options.general").to_string(),
                OptionsSection::Data => String::new(),
                OptionsSection::Editor => t!("options.editor").to_string(),
                OptionsSection::Templates => t!("options.templates").to_string(),
                OptionsSection::Security => t!("options.security").to_string(),
                OptionsSection::Shortcuts => t!("options.shortcuts").to_string(),
                OptionsSection::Grid => t!("options.grid").to_string(),
                OptionsSection::Ai => t!("options.ai").to_string(),
                OptionsSection::Update => t!("options.update").to_string(),
                OptionsSection::About => t!("options.about").to_string(),
            };
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .mb(px(18.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.text))
                        .child(title),
                )
                .into_any_element()
        });

        let column = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(OPTIONS_CONTENT_WIDTH))
            .px(px(28.0))
            .py(px(22.0));
        // 快捷键 scrolls its own list under a fixed search box; every other page lets the whole
        // column scroll in the pane.
        if self.options_section == OptionsSection::Shortcuts {
            div()
                .flex()
                .flex_row()
                .justify_center()
                .w_full()
                .h_full()
                .min_h(px(0.0))
                .child(
                    column.h_full().min_h(px(0.0)).children(header).child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.0))
                            .child(self.options_body(cx)),
                    ),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_row()
                .justify_center()
                .w_full()
                .child(column.children(header).child(self.options_body(cx)))
                .into_any_element()
        }
    }

    /// A right-click handler for a setting's row: offers to copy its name, or its path for sharing
    /// ("Options › General › …").
    pub(super) fn copy_label_menu(
        &self,
        label: String,
        cx: &mut Context<'_, Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
            cx.stop_propagation();
            this.options_copy_menu = Some((event.position, label.clone()));
            cx.notify();
        })
    }

    /// The setting's right-click menu, when open.
    fn options_copy_menu_element(&self, cx: &mut Context<'_, Self>) -> Option<AnyElement> {
        let (position, label) = self.options_copy_menu.clone()?;
        let path = format!(
            "{} › {} › {label}",
            t!("options.title"),
            options_section_label(self.options_section)
        );
        let copy = |text: String| {
            cx.listener(move |this, _event, _window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.options_copy_menu = None;
                cx.notify();
            })
        };
        let items = div()
            .flex()
            .flex_col()
            .w(px(190.0))
            .p_0p5()
            .child(self.menu_row(
                "options-copy-name",
                t!("options.copy_name").to_string(),
                copy(label),
            ))
            .child(self.menu_row(
                "options-copy-path",
                t!("options.copy_path").to_string(),
                copy(path),
            ));
        Some(
            ui::popup_panel(self.theme)
                .id("options-copy-menu")
                .left(position.x)
                .top(position.y)
                .on_mouse_down_out(cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                    this.options_copy_menu = None;
                    cx.notify();
                }))
                .child(items)
                .into_any_element(),
        )
    }

    /// Open the Options window on `section` and point out the setting `highlight` (an element id)
    /// for a few seconds.
    pub(super) fn open_options_at(
        &mut self,
        section: OptionsSection,
        highlight: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_options(cx);
        self.options_section = section;
        self.options_highlight = Some(highlight);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(4))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.options_highlight == Some(highlight) {
                    app.options_highlight = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The left navigation: 常规, 数据, 编辑器, 快捷键, 表格 and 关于.
    fn options_nav(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .w(px(184.0))
            .flex_none()
            .h_full()
            .gap(px(2.0))
            .px(px(8.0))
            .py(px(12.0))
            .bg(rgb(theme.header_bg))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                self.options_nav_item(
                    "options-general",
                    "icons/settings.svg",
                    t!("options.general").to_string(),
                    self.options_section == OptionsSection::General,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::General;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-data",
                    "icons/database.svg",
                    t!("options.data").to_string(),
                    self.options_section == OptionsSection::Data,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Data;
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-editor",
                    "icons/code.svg",
                    t!("options.editor").to_string(),
                    self.options_section == OptionsSection::Editor,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Editor;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-templates",
                    "icons/script.svg",
                    t!("options.templates").to_string(),
                    self.options_section == OptionsSection::Templates,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Templates;
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-security",
                    "icons/lock.svg",
                    t!("options.security").to_string(),
                    self.options_section == OptionsSection::Security,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Security;
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-shortcuts",
                    "icons/keyboard.svg",
                    t!("options.shortcuts").to_string(),
                    self.options_section == OptionsSection::Shortcuts,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Shortcuts;
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-grid",
                    "icons/table.svg",
                    t!("options.grid").to_string(),
                    self.options_section == OptionsSection::Grid,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Grid;
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-ai",
                    "icons/zap.svg",
                    t!("options.ai").to_string(),
                    self.options_section == OptionsSection::Ai,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Ai;
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-update",
                    "icons/update.svg",
                    t!("options.update").to_string(),
                    self.options_section == OptionsSection::Update,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::Update;
                    cx.notify();
                })),
            )
            .child(
                self.options_nav_item(
                    "options-about",
                    "icons/info.svg",
                    t!("options.about").to_string(),
                    self.options_section == OptionsSection::About,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_section = OptionsSection::About;
                    cx.notify();
                })),
            )
    }

    /// The 关于 page: app identity, feature highlights, supported engines, build information and
    /// project links. The online update check lives on the 更新 page; a shortcut here starts it
    /// and jumps there.
    fn options_about_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        fn open_directory(path: &std::path::Path) {
            #[cfg(target_os = "windows")]
            {
                let _ = std::process::Command::new("explorer").arg(path).spawn();
            }
            #[cfg(target_os = "macos")]
            {
                let _ = std::process::Command::new("open").arg(path).spawn();
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                let _ = std::process::Command::new("xdg-open").arg(path).spawn();
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
            {
                let _ = path;
            }
        }

        let theme = self.theme;
        let channel = if cfg!(debug_assertions) {
            t!("about.build.debug").to_string()
        } else {
            t!("about.build.release").to_string()
        };
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => t!("about.platform.windows_x64").to_string(),
            (os, arch) => format!("{os} ({arch})"),
        };
        let config_path = self.config.root().to_path_buf();
        let config_display = config_path.display().to_string();
        let open_config = config_path.clone();

        let hero = settings_card(theme).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_4()
                .w_full()
                .px(px(20.0))
                .py(px(18.0))
                .child(
                    img(ImageSource::Resource(Resource::Embedded("logo.png".into())))
                        .w(px(52.0))
                        .h(px(52.0))
                        .flex_none(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(17.0))
                                        .font_weight(FontWeight::BOLD)
                                        .child(t!("app.title").to_string()),
                                )
                                .child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(1.0))
                                        .bg(rgb(theme.header_bg))
                                        .text_size(px(11.0))
                                        .text_color(rgb(theme.text_muted))
                                        .child(
                                            t!("about.version", version = APP_VERSION).to_string(),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(theme.text_muted))
                                .child(t!("about.description").to_string()),
                        ),
                ),
        );

        let feature_row = |text: String, divider: bool| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .w_full()
                .px(px(14.0))
                .py(px(9.0))
                .when(divider, |row| {
                    row.border_b_1().border_color(rgb(theme.border))
                })
                .child(
                    svg()
                        .path("icons/check.svg")
                        .w(px(13.0))
                        .h(px(13.0))
                        .mt(px(2.0))
                        .flex_none()
                        .text_color(rgb(theme.primary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text))
                        .child(text),
                )
        };
        let features = [
            t!("about.feature.connections").to_string(),
            t!("about.feature.editor").to_string(),
            t!("about.feature.grid").to_string(),
            t!("about.feature.objects").to_string(),
            t!("about.feature.tools").to_string(),
            t!("about.feature.native").to_string(),
        ];
        let last = features.len() - 1;
        let mut features_card = settings_card(theme);
        for (index, feature) in features.into_iter().enumerate() {
            features_card = features_card.child(feature_row(feature, index != last));
        }

        let engines = [
            ("icons/drivers/postgresql.png", "PostgreSQL"),
            ("icons/drivers/mysql.png", "MySQL / MariaDB"),
            ("icons/drivers/sqlserver.png", "SQL Server"),
            ("icons/drivers/oracle.png", "Oracle"),
            ("icons/drivers/sqlite.png", "SQLite"),
            ("icons/drivers/redis.png", "Redis"),
            ("icons/drivers/access.png", "Access"),
            ("icons/drivers/odbc.png", "ODBC"),
        ];
        let engines_card = settings_card(theme).child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .w_full()
                .px(px(14.0))
                .py(px(12.0))
                .children(engines.into_iter().map(move |(icon, name)| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px(px(9.0))
                        .py(px(6.0))
                        .bg(rgb(theme.header_bg))
                        .border_1()
                        .border_color(rgb(theme.border))
                        .child(img(icon).w(px(18.0)).h(px(18.0)).flex_none())
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.text))
                                .child(name),
                        )
                })),
        );

        let value = |text: String| -> AnyElement {
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .child(text)
                .into_any_element()
        };
        let build_card = settings_card(theme)
            .child(setting_row(
                "about-build-version",
                theme,
                t!("about.build.version").to_string(),
                None,
                value(APP_VERSION.to_string()),
                true,
            ))
            .child(setting_row(
                "about-build-channel",
                theme,
                t!("about.build.channel").to_string(),
                None,
                value(channel),
                true,
            ))
            .child(setting_row(
                "about-build-platform",
                theme,
                t!("about.build.platform").to_string(),
                None,
                value(platform),
                true,
            ))
            .child(setting_row(
                "about-build-stack",
                theme,
                t!("about.build.stack").to_string(),
                None,
                value("Rust · GPUI · gpui-kit".to_string()),
                true,
            ))
            .child(setting_row(
                "about-build-license",
                theme,
                t!("about.build.license").to_string(),
                None,
                value("Apache-2.0".to_string()),
                true,
            ))
            .child(
                div()
                    .id("about-build-config-dir")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .w_full()
                    .px(px(14.0))
                    .py(px(11.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                    .tooltip(ui::text_tooltip(config_display.clone()))
                    .on_click(move |_event, _window, _cx| open_directory(&open_config))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text))
                            .child(t!("about.build.config_dir").to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(rgb(theme.text_muted))
                                    .child(config_display.clone()),
                            )
                            .child(
                                svg()
                                    .path("icons/folder.svg")
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_none()
                                    .text_color(rgb(theme.text_muted)),
                            ),
                    ),
            );

        let links_card = settings_card(theme)
            .child(setting_row(
                "about-check-update",
                theme,
                t!("about.check_update").to_string(),
                None,
                ui::button(
                    "about-check-update-button",
                    t!("options.update.check_now").to_string(),
                    ButtonKind::Normal,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.open_update_page_and_check(cx)),
                )
                .into_any_element(),
                true,
            ))
            .child(Self::about_link_row(
                theme,
                "about-repo",
                "icons/github.svg",
                t!("about.repository").to_string(),
                "gitee.com/yunluo/dbear",
                REPO_URL,
                true,
            ))
            .child(Self::about_link_row(
                theme,
                "about-issues",
                "icons/info.svg",
                t!("about.issues").to_string(),
                "gitee.com/yunluo/dbear/issues",
                "https://gitee.com/yunluo/dbear/issues",
                true,
            ))
            .child(Self::about_link_row(
                theme,
                "about-upstream",
                "icons/github.svg",
                t!("about.upstream").to_string(),
                "github.com/yisier/rustgrid",
                "https://github.com/yisier/rustgrid",
                false,
            ));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .child(hero)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(section_label(
                        theme,
                        t!("about.section.features").to_string(),
                    ))
                    .child(features_card),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(section_label(
                        theme,
                        t!("about.section.engines").to_string(),
                    ))
                    .child(engines_card),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(section_label(theme, t!("about.section.build").to_string()))
                    .child(build_card),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(section_label(theme, t!("about.section.links").to_string()))
                    .child(links_card),
            )
            .child(
                div()
                    .flex()
                    .justify_center()
                    .w_full()
                    .pt_1()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("about.footer").to_string()),
            )
    }

    /// One clickable link row of 关于's project links card: icon, label, address and a chevron.
    #[allow(clippy::too_many_arguments)]
    fn about_link_row(
        theme: Theme,
        id: &'static str,
        icon: &'static str,
        label: String,
        address: &'static str,
        url: &'static str,
        divider: bool,
    ) -> impl IntoElement {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .when(divider, |row| {
                row.border_b_1().border_color(rgb(theme.border))
            })
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
            .on_click(move |_event, _window, _cx| open_in_browser(url))
            .child(
                svg()
                    .path(icon)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_none()
                    .text_color(rgb(theme.text_muted)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.text))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(address),
            )
            .child(
                svg()
                    .path("icons/chevron-right.svg")
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_none()
                    .text_color(rgb(theme.text_muted)),
            )
    }

    fn options_body(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        match self.options_section {
            OptionsSection::General => self.options_general_body(cx).into_any_element(),
            OptionsSection::Data => self.options_data_body(cx).into_any_element(),
            OptionsSection::Editor => self.options_editor_body(cx).into_any_element(),
            OptionsSection::Templates => self.options_templates_body(cx).into_any_element(),
            OptionsSection::Security => self.options_security_body(cx).into_any_element(),
            OptionsSection::Shortcuts => self.options_shortcuts_body(cx).into_any_element(),
            OptionsSection::Grid => self.options_grid_body(cx).into_any_element(),
            OptionsSection::Ai => self.options_ai_body(cx).into_any_element(),
            OptionsSection::Update => self.options_update_body(cx).into_any_element(),
            OptionsSection::About => self.options_about_body(cx).into_any_element(),
        }
    }

    /// The 快捷键 page: every keymap command, grouped and filtered by the search box, plus the
    /// Ctrl + wheel zoom toggle. Clicking a command's field starts recording and the next keystroke
    /// replaces its shortcuts; the row's reset button restores the built-in ones, its clear button
    /// unbinds it, and 默认 resets all.
    fn options_shortcuts_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let os = cx.platform_info().os;
        let filter = self.options_shortcut_filter.trim().to_lowercase();
        let matches = |command: &keymap::Command| {
            filter.is_empty()
                || t!(command.label_key).to_lowercase().contains(&filter)
                || command.id.contains(&filter)
                || keymap::keys_for(command, &self.options_shortcuts)
                    .iter()
                    .any(|key| shortcut_label(key, os).to_lowercase().contains(&filter))
        };

        let mut list = div()
            .id("options-shortcut-list")
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .child(section_label(
                theme,
                t!("options.shortcuts.mouse").to_string(),
            ))
            .child(
                settings_card(theme).child(
                    toggle_row(
                        theme,
                        "options-ui-ctrl-wheel-zoom",
                        t!("options.shortcuts.ctrl_wheel_zoom").to_string(),
                        Some(t!("options.shortcuts.ctrl_wheel_zoom_hint").to_string()),
                        self.options_ui_ctrl_wheel_zoom,
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        self.copy_label_menu(
                            t!("options.shortcuts.ctrl_wheel_zoom").to_string(),
                            cx,
                        ),
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.options_ui_ctrl_wheel_zoom = !this.options_ui_ctrl_wheel_zoom;
                        cx.notify();
                    })),
                ),
            );
        let mut any = false;
        for group in keymap::CommandGroup::ALL {
            let commands: Vec<(usize, &'static keymap::Command)> = keymap::COMMANDS
                .iter()
                .enumerate()
                .filter(|(_, command)| command.group == group && matches(command))
                .collect();
            if commands.is_empty() {
                continue;
            }
            any = true;
            let last = commands.len() - 1;
            let mut card = settings_card(theme);
            for (position, (index, command)) in commands.into_iter().enumerate() {
                card = card.child(self.shortcut_row(index, command, theme, cx, position != last));
            }
            list = list
                .child(section_label(theme, t!(group.label_key()).to_string()))
                .child(card);
        }
        if !any {
            list = list.child(
                div()
                    .py_2()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("keymap.no_match").to_string()),
            );
        }

        // Only the search box stays put; the command cards scroll together beneath it.
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .children(
                self.options_shortcut_search
                    .clone()
                    .map(|search| div().flex_none().w_full().child(search)),
            )
            .child(list)
    }

    /// One 快捷键 row: the command's label (and any conflict), the field that captures its
    /// keystroke, and its reset / clear buttons.
    fn shortcut_row(
        &self,
        index: usize,
        command: &'static keymap::Command,
        theme: Theme,
        cx: &mut Context<'_, Self>,
        divider: bool,
    ) -> AnyElement {
        let id = command.id;
        let recording = self.recording_shortcut == Some(id);
        let focus = self.options_shortcut_focus[index].clone();
        let capture_focus = focus.clone();
        let keys = keymap::keys_for(command, &self.options_shortcuts);
        let overridden = self.options_shortcuts.contains_key(id);
        let conflicts = keymap::conflicts(command, &self.options_shortcuts, cx.platform_info().os);

        let field_text = if recording {
            t!("options.shortcuts.press").to_string()
        } else if keys.is_empty() {
            t!("keymap.unbound").to_string()
        } else {
            keys.iter()
                .map(|key| shortcut_label(key, cx.platform_info().os))
                .collect::<Vec<_>>()
                .join(", ")
        };

        let mut label = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.text))
                    .truncate()
                    .child(t!(command.label_key).to_string()),
            );
        if !conflicts.is_empty() {
            let names = conflicts
                .iter()
                .map(|other| t!(other.label_key).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            label = label.child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.danger))
                    .truncate()
                    .child(t!("keymap.conflict", names = names).to_string()),
            );
        }

        let icon_button = |element_id: String, glyph: &'static str, visible: bool| {
            div()
                .id(SharedString::from(element_id))
                .flex()
                .items_center()
                .justify_center()
                .w(px(22.0))
                .h(px(22.0))
                .flex_none()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .when(visible, |button| {
                    button
                        .cursor_pointer()
                        .hover(move |style| {
                            style
                                .bg(rgb(theme.button_hover_bg))
                                .text_color(rgb(theme.text))
                        })
                        .child(glyph)
                })
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .min_h(px(36.0))
            .px(px(14.0))
            .py(px(8.0))
            .when(divider, move |row| {
                row.border_b_1().border_color(rgb(theme.border))
            })
            .hover(move |style| style.bg(rgb(theme.header_bg)))
            .child(label)
            .child(
                div()
                    .id(SharedString::from(format!("options-shortcut-{id}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(180.0))
                    .h(px(24.0))
                    .px_2()
                    .flex_none()
                    .border_1()
                    .border_color(rgb(if recording {
                        theme.brand
                    } else {
                        theme.button_border
                    }))
                    .bg(rgb(theme.button_bg))
                    .text_size(px(11.5))
                    .text_color(rgb(if recording || keys.is_empty() {
                        theme.text_muted
                    } else {
                        theme.text
                    }))
                    .truncate()
                    .cursor_pointer()
                    .hover(move |style| style.border_color(rgb(theme.brand)))
                    .track_focus(&focus)
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        this.recording_shortcut = Some(id);
                        window.focus(&capture_focus, cx);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                        if this.recording_shortcut != Some(id) {
                            return;
                        }
                        // Escape cancels the capture, and must not reach the window's own
                        // "Escape closes the Options window" handler.
                        if event.keystroke.key == "escape" {
                            this.recording_shortcut = None;
                        } else if let Some(shortcut) = shortcut_from_keystroke(&event.keystroke) {
                            keymap::set_keys(command, vec![shortcut], &mut this.options_shortcuts);
                            this.recording_shortcut = None;
                        }
                        // A bare modifier (or an unusable key) keeps the capture open; either way
                        // the keystroke is ours while the row is recording.
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(field_text),
            )
            .child(
                icon_button(format!("options-shortcut-reset-{id}"), "↺", overridden).on_click(
                    cx.listener(move |this, _event, _window, cx| {
                        this.options_shortcuts.remove(id);
                        this.recording_shortcut = None;
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_button(
                    format!("options-shortcut-clear-{id}"),
                    "✕",
                    !keys.is_empty(),
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    keymap::set_keys(command, Vec::new(), &mut this.options_shortcuts);
                    this.recording_shortcut = None;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    /// The 安全 page: the global SQL safety switch and the per-rule off/confirm/block pickers.
    fn options_security_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut rules = settings_card(theme);
        let total = RuleId::CONFIGURABLE.len();
        for (index, rule) in RuleId::CONFIGURABLE.into_iter().enumerate() {
            let current = self
                .options_sql_safety_rules
                .get(rule.key())
                .copied()
                .unwrap_or_else(|| rule.default_level());
            let title_key = rule.title_key();
            let description_key = rule.description_key();
            let mut picker = div().flex().flex_row().items_center().gap_1().flex_none();
            for (level, label_key) in [
                (SqlSafetyLevel::Off, "options.security.off"),
                (SqlSafetyLevel::Confirm, "options.security.confirm"),
                (SqlSafetyLevel::Block, "options.security.block"),
            ] {
                let active = current == level;
                let label = t!(label_key).to_string();
                picker = picker.child(
                    div()
                        .id(SharedString::from(format!(
                            "options-safety-{}-{}",
                            rule.key(),
                            label_key
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .h(px(24.0))
                        .px(px(10.0))
                        .border_1()
                        .border_color(rgb(if active { theme.primary } else { theme.border }))
                        .when(active, move |style| {
                            style
                                .bg(rgb(theme.primary))
                                .text_color(rgb(theme.primary_foreground))
                        })
                        .when(!active, move |style| {
                            style
                                .bg(rgb(theme.dialog_face))
                                .text_color(rgb(theme.text_muted))
                        })
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            if rule.default_level() == level {
                                this.options_sql_safety_rules.remove(rule.key());
                            } else {
                                this.options_sql_safety_rules
                                    .insert(rule.key().to_string(), level);
                            }
                            cx.notify();
                        })),
                );
            }
            rules = rules.child(
                div()
                    .id(SharedString::from(format!("options-safety-{}", rule.key())))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .when(index + 1 < total, move |row| {
                        row.border_b_1().border_color(rgb(theme.border))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.text))
                                    .child(t!(title_key).to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.text_muted))
                                    .child(t!(description_key).to_string()),
                            ),
                    )
                    .child(picker),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                settings_card(theme).child(
                    toggle_row(
                        theme,
                        "options-sql-safety-enabled",
                        t!("options.security.enable").to_string(),
                        Some(t!("options.security.enable_hint").to_string()),
                        self.options_sql_safety_enabled,
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        self.copy_label_menu(t!("options.security.enable").to_string(), cx),
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.options_sql_safety_enabled = !this.options_sql_safety_enabled;
                        cx.notify();
                    })),
                ),
            )
            // 审计日志 — DBeaver's Query Manager "Save log to file(s)" (`qm.storeLogs`): every
            // executed statement lands in a daily file under the data directory's logs folder.
            .child(
                settings_card(theme).child(
                    toggle_row(
                        theme,
                        "options-audit-log-enabled",
                        t!("options.security.audit").to_string(),
                        Some(t!("options.security.audit_hint").to_string()),
                        self.options_audit_log_enabled,
                        false,
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.options_audit_log_enabled = !this.options_audit_log_enabled;
                        cx.notify();
                    })),
                ),
            )
            .child(
                settings_card(theme).child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .w_full()
                        .px(px(14.0))
                        .py(px(10.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme.text))
                                        .child(t!("options.security.audit_days").to_string()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(theme.text_muted))
                                        .child(t!("options.security.audit_days_hint").to_string()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(90.0))
                                .h(px(32.0))
                                .children(self.options_audit_log_days_input.clone()),
                        ),
                ),
            )
            .child(section_label(
                theme,
                t!("options.security.rules").to_string(),
            ))
            .child(rules)
    }

    /// The 数据 page: where the connections, queries, backups and session are stored.
    fn options_data_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let busy = self.options_data_dir_moving;
        let chose_other = self.options_data_dir_changed();
        let at_default = Path::new(self.options_data_dir.trim()) == self.config.home();
        let default_kind = if busy || at_default {
            ButtonKind::Disabled
        } else {
            ButtonKind::Normal
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(section_label(
                theme,
                t!("options.data.location").to_string(),
            ))
            .child(
                settings_card(theme).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .px(px(14.0))
                        .py(px(11.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.text))
                                .child(t!("options.data.directory").to_string()),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(24.0))
                                .children(self.options_data_dir_input.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .w_full()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(120.0))
                                        .text_size(px(11.0))
                                        .text_color(rgb(if self.options_data_dir_error.is_some() {
                                            theme.danger
                                        } else {
                                            theme.text_muted
                                        }))
                                        .when(busy, |hint| {
                                            hint.child(t!("options.data.migrating").to_string())
                                        })
                                        .when(!busy && chose_other, |hint| {
                                            hint.child(t!("options.data.will_move").to_string())
                                        }),
                                )
                                .child(self.win_button(
                                    "options-data-default",
                                    t!("options.data.default").to_string(),
                                    default_kind,
                                    cx.listener(|this, _event, _window, cx| {
                                        this.restore_default_data_dir(cx)
                                    }),
                                ))
                                .child(self.win_button(
                                    "options-data-browse",
                                    t!("options.data.browse").to_string(),
                                    if busy {
                                        ButtonKind::Disabled
                                    } else {
                                        ButtonKind::Default
                                    },
                                    cx.listener(|this, _event, _window, cx| {
                                        this.browse_data_dir(cx)
                                    }),
                                )),
                        )
                        .when_some(self.options_data_dir_error.clone(), |card, error| {
                            card.child(
                                div()
                                    .w_full()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.danger))
                                    .child(error),
                            )
                        }),
                ),
            )
    }

    /// One switch row of the 表格 page: the whole line toggles the staged value through `set`.
    fn grid_toggle_row(
        &self,
        theme: Theme,
        id: &'static str,
        title: String,
        hint: String,
        checked: bool,
        set: fn(&mut AppView, bool),
        cx: &mut Context<'_, Self>,
    ) -> Stateful<Div> {
        toggle_row(theme, id, title.clone(), Some(hint), checked, true)
            .on_mouse_down(MouseButton::Right, self.copy_label_menu(title, cx))
            .on_click(cx.listener(move |this, _event, _window, cx| {
                set(this, !checked);
                cx.notify();
            }))
    }

    fn selected_staged_sql_template(&self) -> Option<dbear_config::SqlTemplate> {
        let id = self.options_sql_template_selected.as_deref()?;
        sql_templates::effective_templates(&self.options_sql_templates)
            .into_iter()
            .find(|template| template.id == id)
    }

    fn select_default_sql_template(&mut self) {
        let templates = sql_templates::effective_templates(&self.options_sql_templates);
        let missing = self
            .options_sql_template_selected
            .as_deref()
            .is_none_or(|id| templates.iter().all(|template| template.id != id));
        if missing {
            self.options_sql_template_selected =
                templates.first().map(|template| template.id.clone());
        }
    }

    fn update_selected_staged_template(
        &mut self,
        cx: &mut Context<'_, Self>,
        mutate: impl FnOnce(&mut dbear_config::SqlTemplate),
    ) {
        let Some(id) = self.options_sql_template_selected.clone() else {
            return;
        };
        let mut templates = sql_templates::effective_templates(&self.options_sql_templates);
        let Some(template) = templates.iter_mut().find(|template| template.id == id) else {
            return;
        };
        mutate(template);
        let updated = template.clone();
        sql_templates::store_template(&mut self.options_sql_templates, updated);
        self.options_sql_template_error = None;
        cx.notify();
    }

    fn ensure_sql_template_controls(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.options_sql_template_name_input.is_none() {
            let weak = cx.weak_entity();
            let input = cx.new(|cx| {
                TextInput::new(theme, "", TextInputOptions::default(), cx).on_change(Rc::new(
                    move |text, _window, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.update_selected_staged_template(cx, |template| {
                                template.name = text.to_string();
                            });
                        });
                    },
                ))
            });
            self.options_sql_template_name_input = Some(input);
        }
        if self.options_sql_template_desc_input.is_none() {
            let weak = cx.weak_entity();
            let input = cx.new(|cx| {
                TextInput::new(theme, "", TextInputOptions::default(), cx).on_change(Rc::new(
                    move |text, _window, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.update_selected_staged_template(cx, |template| {
                                template.description = text.to_string();
                            });
                        });
                    },
                ))
            });
            self.options_sql_template_desc_input = Some(input);
        }
        if self.options_sql_template_context_combo.is_none() {
            let weak = cx.weak_entity();
            let options = template_context_options(None);
            let combo = cx.new(|cx| {
                ComboBox::new(theme, options, "sql", 150.0, cx)
                    .searchable(false)
                    .field_width(144.0)
                    .height(22.0)
                    .text_size(11.0)
                    .radius(0.0)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let context = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.update_selected_staged_template(cx, |template| {
                                template.context = context;
                            });
                        });
                    }))
            });
            self.options_sql_template_context_combo = Some(combo);
        }
        if self.options_sql_template_pattern_editor.is_none() {
            let weak = cx.weak_entity();
            let font = self.editor_font();
            let font_size = self.editor_font_size();
            let editor = cx.new(|cx| {
                ui::SqlEditor::new(cx)
                    .options(ui::SqlEditorOptions {
                        language: "sql".into(),
                        font_family: font.into(),
                        font_size,
                        line_number: true,
                        readonly: false,
                    })
                    .on_change(Rc::new(move |text, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.update_selected_staged_template(cx, |template| {
                                template.pattern = text.to_string();
                            });
                        });
                    }))
            });
            self.options_sql_template_pattern_editor = Some(editor);
        }
    }

    fn sync_sql_template_controls(&mut self, cx: &mut Context<'_, Self>) {
        let selected = self.selected_staged_sql_template();
        let name = selected
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let description = selected
            .as_ref()
            .map(|t| t.description.clone())
            .unwrap_or_default();
        let pattern = selected
            .as_ref()
            .map(|t| t.pattern.clone())
            .unwrap_or_default();
        let context = selected
            .as_ref()
            .map(|t| t.context.clone())
            .unwrap_or_else(|| "sql".to_string());
        if let Some(input) = self.options_sql_template_name_input.clone() {
            input.update(cx, |input, cx| input.set_text(name, cx));
        }
        if let Some(input) = self.options_sql_template_desc_input.clone() {
            input.update(cx, |input, cx| input.set_text(description, cx));
        }
        if let Some(editor) = self.options_sql_template_pattern_editor.clone() {
            editor.update(cx, |editor, cx| editor.set_text(pattern, cx));
        }
        if let Some(combo) = self.options_sql_template_context_combo.clone() {
            let options = template_context_options(Some(context.as_str()));
            combo.update(cx, |combo, cx| {
                combo.set_options(options, cx);
                combo.set_selected(context, cx);
            });
        }
    }

    fn sql_template_new(&mut self, cx: &mut Context<'_, Self>) {
        let template = sql_templates::new_custom_template(&self.options_sql_templates);
        let id = template.id.clone();
        sql_templates::store_template(&mut self.options_sql_templates, template);
        self.options_sql_template_selected = Some(id);
        self.options_sql_template_error = None;
        self.sync_sql_template_controls(cx);
        cx.notify();
    }

    fn sql_template_delete(&mut self, cx: &mut Context<'_, Self>) {
        let Some(id) = self.options_sql_template_selected.clone() else {
            return;
        };
        sql_templates::delete_template(&mut self.options_sql_templates, &id);
        self.options_sql_template_selected = None;
        self.select_default_sql_template();
        self.options_sql_template_error = None;
        self.sync_sql_template_controls(cx);
        cx.notify();
    }

    fn sql_template_restore_defaults(&mut self, cx: &mut Context<'_, Self>) {
        self.options_sql_templates = dbear_config::SqlTemplateSettings::default();
        self.options_sql_template_selected = None;
        self.select_default_sql_template();
        self.options_sql_template_error = None;
        self.sync_sql_template_controls(cx);
        cx.notify();
    }

    /// The SQL 模板 page (DBeaver's SQL Editor → Templates): the template list, New/Delete/
    /// Restore defaults, and the selected template's name, context, description and pattern.
    fn options_templates_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let templates = sql_templates::effective_templates(&self.options_sql_templates);
        let selected_id = self.options_sql_template_selected.clone();
        let mut list = div()
            .id("options-template-list")
            .flex()
            .flex_col()
            .w_full()
            .max_h(px(170.0))
            .overflow_y_scroll()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.dialog_face));
        for (index, template) in templates.iter().enumerate() {
            let selected = selected_id.as_deref() == Some(template.id.as_str());
            let id = template.id.clone();
            let context = template_context_options(Some(template.context.as_str()))
                .into_iter()
                .find(|option| option.value == template.context)
                .map(|option| option.label)
                .unwrap_or_else(|| template.context.clone());
            list = list.child(
                div()
                    .id(SharedString::from(format!("options-template-row-{index}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .min_h(px(28.0))
                    .px(px(10.0))
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .cursor_pointer()
                    .when(selected, move |row| row.bg(rgb(theme.grid_selection_bg)))
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.options_sql_template_selected = Some(id.clone());
                        this.options_sql_template_error = None;
                        this.sync_sql_template_controls(cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text))
                            .child(template.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(context),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(template.description.clone()),
                    ),
            );
        }

        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(self.dialog_button(
                "options-template-new",
                t!("sql_template.new").to_string(),
                false,
                cx.listener(|this, _event, _window, cx| this.sql_template_new(cx)),
            ))
            .child(self.dialog_button(
                "options-template-delete",
                t!("sql_template.delete").to_string(),
                false,
                cx.listener(|this, _event, _window, cx| this.sql_template_delete(cx)),
            ))
            .child(self.dialog_button(
                "options-template-restore",
                t!("sql_template.restore_defaults").to_string(),
                false,
                cx.listener(|this, _event, _window, cx| this.sql_template_restore_defaults(cx)),
            ));

        let mut form = settings_card(theme)
            .child(
                setting_row(
                    "options-template-name",
                    theme,
                    t!("sql_template.name").to_string(),
                    None,
                    div()
                        .w(px(220.0))
                        .flex_none()
                        .children(self.options_sql_template_name_input.clone())
                        .into_any_element(),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Right,
                    self.copy_label_menu(t!("sql_template.name").to_string(), cx),
                ),
            )
            .child(
                setting_row(
                    "options-template-context",
                    theme,
                    t!("sql_template.context").to_string(),
                    None,
                    div()
                        .w(px(150.0))
                        .flex_none()
                        .children(self.options_sql_template_context_combo.clone())
                        .into_any_element(),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Right,
                    self.copy_label_menu(t!("sql_template.context").to_string(), cx),
                ),
            )
            .child(
                setting_row(
                    "options-template-description",
                    theme,
                    t!("sql_template.description").to_string(),
                    None,
                    div()
                        .w(px(320.0))
                        .flex_none()
                        .children(self.options_sql_template_desc_input.clone())
                        .into_any_element(),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Right,
                    self.copy_label_menu(t!("sql_template.description").to_string(), cx),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text))
                            .child(t!("sql_template.pattern").to_string()),
                    )
                    .child(
                        div()
                            .h(px(150.0))
                            .w_full()
                            .flex()
                            .flex_col()
                            .border_1()
                            .border_color(rgb(theme.border))
                            .overflow_hidden()
                            .children(self.options_sql_template_pattern_editor.clone()),
                    ),
            );
        if let Some(error) = self.options_sql_template_error.as_ref() {
            form = form.child(
                div()
                    .px(px(14.0))
                    .pb(px(10.0))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(section_label(
                theme,
                t!("sql_template.section_manage").to_string(),
            ))
            .child(toolbar)
            .child(list)
            .child(section_label(
                theme,
                t!("sql_template.section_edit").to_string(),
            ))
            .child(form)
    }

    /// Build (or re-sync) the 表格 page's `BooleanStyleSet` editors.
    fn ensure_boolean_style_controls(&mut self, cx: &mut Context<'_, Self>) {
        if self.options_boolean_style_controls.is_some() {
            self.sync_boolean_style_controls(cx);
            return;
        }
        let theme = self.theme;
        let selected = boolean_style_mode_value(self.options_boolean_style.mode).to_string();
        let weak = cx.weak_entity();
        let mode = cx.new(|cx| {
            ComboBox::new(theme, boolean_style_mode_options(), selected, 110.0, cx)
                .searchable(false)
                .field_width(108.0)
                .height(22.0)
                .text_size(11.0)
                .radius(0.0)
                .on_select(Rc::new(move |value, _window, cx| {
                    let mode = boolean_style_mode_from_value(value);
                    let _ = weak.update(cx, |app, cx| {
                        app.options_boolean_style.mode = mode;
                        cx.notify();
                    });
                }))
        });
        let checked = make_boolean_style_row(
            theme,
            BooleanStyleState::Checked,
            &self.options_boolean_style.checked,
            cx.weak_entity(),
            cx,
        );
        let unchecked = make_boolean_style_row(
            theme,
            BooleanStyleState::Unchecked,
            &self.options_boolean_style.unchecked,
            cx.weak_entity(),
            cx,
        );
        let null = make_boolean_style_row(
            theme,
            BooleanStyleState::Null,
            &self.options_boolean_style.null,
            cx.weak_entity(),
            cx,
        );
        self.options_boolean_style_controls = Some(BooleanStyleControls {
            mode,
            rows: [checked, unchecked, null],
        });
    }

    /// Propagate a theme switch to the 表格 page's boolean style editors.
    pub(super) fn theme_boolean_style_controls(&self, theme: Theme, cx: &mut Context<'_, Self>) {
        let Some(controls) = self.options_boolean_style_controls.clone() else {
            return;
        };
        controls
            .mode
            .update(cx, |combo, cx| combo.set_theme(theme, cx));
        for row in controls.rows {
            row.text.update(cx, |input, cx| input.set_theme(theme, cx));
            row.align.update(cx, |combo, cx| combo.set_theme(theme, cx));
            row.font.update(cx, |combo, cx| combo.set_theme(theme, cx));
            row.color.update(cx, |input, cx| input.set_theme(theme, cx));
        }
    }

    /// Mirror the staged boolean style into the 表格 page's editors (恢复默认).
    fn sync_boolean_style_controls(&mut self, cx: &mut Context<'_, Self>) {
        let Some(controls) = self.options_boolean_style_controls.clone() else {
            return;
        };
        let style = self.options_boolean_style.clone();
        controls.mode.update(cx, |combo, cx| {
            combo.set_selected(boolean_style_mode_value(style.mode), cx)
        });
        for (row, state) in controls.rows.iter().zip(BooleanStyleState::ALL) {
            let value = boolean_style_row(&style, state).clone();
            row.text
                .update(cx, |input, cx| input.set_text(value.text, cx));
            row.align.update(cx, |combo, cx| {
                combo.set_selected(boolean_style_align_value(value.align), cx)
            });
            row.font.update(cx, |combo, cx| {
                combo.set_selected(boolean_style_font_value(value.font), cx)
            });
            row.color.update(cx, |input, cx| {
                input.set_text(value.color.unwrap_or_default(), cx)
            });
        }
    }

    /// The 表格 page's `BooleanStyleSet` card (DBeaver Preferences → Boolean values style).
    fn boolean_style_card(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut card = settings_card(theme);
        let Some(controls) = self.options_boolean_style_controls.as_ref() else {
            return card;
        };
        card = card.child(
            setting_row(
                "options-grid-boolean-style-mode",
                theme,
                t!("options.grid.boolean_style").to_string(),
                Some(t!("options.grid.boolean_style_hint").to_string()),
                div()
                    .w(px(112.0))
                    .flex_none()
                    .child(controls.mode.clone())
                    .into_any_element(),
                self.options_boolean_style.mode == BooleanStyleMode::Text,
            )
            .on_mouse_down(
                MouseButton::Right,
                self.copy_label_menu(t!("options.grid.boolean_style").to_string(), cx),
            ),
        );
        if self.options_boolean_style.mode == BooleanStyleMode::Text {
            let label = |text: String, width: f32| {
                div()
                    .w(px(width))
                    .flex_none()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(text)
            };
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .w_full()
                    .px(px(14.0))
                    .py(px(6.0))
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(label(
                        t!("options.grid.boolean_text_label").to_string(),
                        96.0,
                    ))
                    .child(label(
                        t!("options.grid.boolean_align_label").to_string(),
                        74.0,
                    ))
                    .child(label(
                        t!("options.grid.boolean_font_label").to_string(),
                        80.0,
                    ))
                    .child(label(
                        t!("options.grid.boolean_color_label").to_string(),
                        82.0,
                    )),
            );
            let last = BooleanStyleState::ALL.len() - 1;
            for (index, state) in BooleanStyleState::ALL.into_iter().enumerate() {
                let row = &controls.rows[index];
                let row_id = match state {
                    BooleanStyleState::Checked => "options-grid-boolean-checked",
                    BooleanStyleState::Unchecked => "options-grid-boolean-unchecked",
                    BooleanStyleState::Null => "options-grid-boolean-null",
                };
                let row_controls = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_none()
                    .child(div().w(px(96.0)).flex_none().child(row.text.clone()))
                    .child(div().w(px(74.0)).flex_none().child(row.align.clone()))
                    .child(div().w(px(80.0)).flex_none().child(row.font.clone()))
                    .child(div().w(px(82.0)).flex_none().child(row.color.clone()))
                    .into_any_element();
                card = card.child(
                    setting_row(
                        row_id,
                        theme,
                        t!(state.title_key()).to_string(),
                        None,
                        row_controls,
                        index != last,
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        self.copy_label_menu(t!(state.title_key()).to_string(), cx),
                    ),
                );
            }
        }
        card
    }

    /// The 表格 page: how the grid presents a table's data.
    fn options_grid_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                settings_card(theme)
                    .child(
                        setting_row(
                            "options-grid-font",
                            theme,
                            t!("options.grid.font").to_string(),
                            Some(t!("options.grid.font_hint").to_string()),
                            font_controls(
                                Self::combo_element(&self.grid_font_combo),
                                Self::combo_element(&self.grid_size_combo),
                            ),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.grid.font").to_string(), cx),
                        ),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-show-comments",
                            t!("options.grid.show_comments").to_string(),
                            Some(t!("options.grid.show_comments_hint").to_string()),
                            self.options_grid_show_comments,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.grid.show_comments").to_string(), cx),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_show_comments = !this.options_grid_show_comments;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-show-whitespace",
                            t!("options.grid.show_whitespace").to_string(),
                            Some(t!("options.grid.show_whitespace_hint").to_string()),
                            self.options_grid_show_whitespace,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.show_whitespace").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_show_whitespace =
                                    !this.options_grid_show_whitespace;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-mark-occurrences",
                            t!("options.grid.mark_value_occurrences").to_string(),
                            Some(t!("options.grid.mark_value_occurrences_hint").to_string()),
                            self.options_grid_mark_value_occurrences,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.mark_value_occurrences").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_mark_value_occurrences =
                                    !this.options_grid_mark_value_occurrences;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-colorize-types",
                            t!("options.grid.colorize_types").to_string(),
                            Some(t!("options.grid.colorize_types_hint").to_string()),
                            self.options_grid_colorize_types,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.grid.colorize_types").to_string(), cx),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_colorize_types =
                                    !this.options_grid_colorize_types;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-show-position",
                            t!("options.grid.show_column_position").to_string(),
                            Some(t!("options.grid.show_column_position_hint").to_string()),
                            self.options_grid_show_column_position,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.show_column_position").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_show_column_position =
                                    !this.options_grid_show_column_position;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-show-ordering",
                            t!("options.grid.show_attribute_ordering").to_string(),
                            Some(t!("options.grid.show_attribute_ordering_hint").to_string()),
                            self.options_grid_show_attribute_ordering,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.show_attribute_ordering").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_show_attribute_ordering =
                                    !this.options_grid_show_attribute_ordering;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-grid-visualize-complex-columns",
                            t!("options.grid.visualize_complex_columns").to_string(),
                            Some(t!("options.grid.visualize_complex_columns_hint").to_string()),
                            self.options_grid_visualize_complex_columns,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.visualize_complex_columns").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_grid_visualize_complex_columns =
                                    !this.options_grid_visualize_complex_columns;
                                cx.notify();
                            },
                        )),
                    )
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-show-odd-rows",
                        t!("options.grid.show_odd_rows").to_string(),
                        t!("options.grid.show_odd_rows_hint").to_string(),
                        self.options_grid_show_odd_rows,
                        |app, value| app.options_grid_show_odd_rows = value,
                        cx,
                    ))
                    .child(
                        setting_row(
                            "options-grid-row-batch-size",
                            theme,
                            t!("options.grid.row_batch_size").to_string(),
                            Some(t!("options.grid.row_batch_size_hint").to_string()),
                            div()
                                .w(px(80.0))
                                .flex_none()
                                .children(self.options_grid_row_batch_size_input.clone())
                                .into_any_element(),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.grid.row_batch_size").to_string(), cx),
                        ),
                    )
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-highlight-selected-rows",
                        t!("options.grid.highlight_selected_rows").to_string(),
                        t!("options.grid.highlight_selected_rows_hint").to_string(),
                        self.options_grid_highlight_selected_rows,
                        |app, value| app.options_grid_highlight_selected_rows = value,
                        cx,
                    ))
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-show-boolean-checkbox",
                        t!("options.grid.show_boolean_as_checkbox").to_string(),
                        t!("options.grid.show_boolean_as_checkbox_hint").to_string(),
                        self.options_grid_show_boolean_as_checkbox,
                        |app, value| app.options_grid_show_boolean_as_checkbox = value,
                        cx,
                    ))
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-click-toggle-boolean",
                        t!("options.grid.click_toggle_boolean").to_string(),
                        t!("options.grid.click_toggle_boolean_hint").to_string(),
                        self.options_grid_click_toggle_boolean,
                        |app, value| app.options_grid_click_toggle_boolean = value,
                        cx,
                    ))
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-right-justify-numbers",
                        t!("options.grid.right_justify_numbers").to_string(),
                        t!("options.grid.right_justify_numbers_hint").to_string(),
                        self.options_grid_right_justify_numbers,
                        |app, value| app.options_grid_right_justify_numbers = value,
                        cx,
                    ))
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-right-justify-datetime",
                        t!("options.grid.right_justify_datetime").to_string(),
                        t!("options.grid.right_justify_datetime_hint").to_string(),
                        self.options_grid_right_justify_datetime,
                        |app, value| app.options_grid_right_justify_datetime = value,
                        cx,
                    ))
                    .child(
                        setting_row(
                            "options-grid-double-click",
                            theme,
                            t!("options.grid.double_click_behavior").to_string(),
                            Some(t!("options.grid.double_click_behavior_hint").to_string()),
                            div()
                                .w(px(200.0))
                                .flex_none()
                                .child(Self::combo_element(&self.grid_double_click_combo))
                                .into_any_element(),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.double_click_behavior").to_string(),
                                cx,
                            ),
                        ),
                    )
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-inline-enter",
                        t!("options.grid.inline_enter").to_string(),
                        t!("options.grid.inline_enter_hint").to_string(),
                        self.options_grid_inline_enter,
                        |app, value| app.options_grid_inline_enter = value,
                        cx,
                    ))
                    .child(self.grid_toggle_row(
                        theme,
                        "options-grid-calc-width-by-values",
                        t!("options.grid.calc_column_width_by_values").to_string(),
                        t!("options.grid.calc_column_width_by_values_hint").to_string(),
                        self.options_grid_calc_column_width_by_values,
                        |app, value| app.options_grid_calc_column_width_by_values = value,
                        cx,
                    ))
                    .child(
                        setting_row(
                            "options-grid-max-column-def-width",
                            theme,
                            t!("options.grid.max_column_def_width").to_string(),
                            Some(t!("options.grid.max_column_def_width_hint").to_string()),
                            div()
                                .w(px(80.0))
                                .flex_none()
                                .children(self.options_grid_max_column_def_width_input.clone())
                                .into_any_element(),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.grid.max_column_def_width").to_string(),
                                cx,
                            ),
                        ),
                    ),
            )
            .child(section_label(
                theme,
                t!("options.grid.value_viewer_section").to_string(),
            ))
            .child(
                setting_row(
                    "options-grid-value-max-text-kb",
                    theme,
                    t!("options.grid.value_max_text_kb").to_string(),
                    Some(t!("options.grid.value_max_text_kb_hint").to_string()),
                    div()
                        .w(px(80.0))
                        .flex_none()
                        .children(self.options_grid_value_max_text_kb_input.clone())
                        .into_any_element(),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Right,
                    self.copy_label_menu(t!("options.grid.value_max_text_kb").to_string(), cx),
                ),
            )
            .child(self.grid_toggle_row(
                theme,
                "options-grid-value-auto-apply",
                t!("grid.value.auto_apply").to_string(),
                t!("options.grid.value_auto_apply_hint").to_string(),
                self.options_grid_value_auto_apply,
                |app, value| app.options_grid_value_auto_apply = value,
                cx,
            ))
            .child(self.grid_toggle_row(
                theme,
                "options-grid-value-auto-format",
                t!("grid.value.auto_format").to_string(),
                t!("options.grid.value_auto_format_hint").to_string(),
                self.options_grid_value_auto_format,
                |app, value| app.options_grid_value_auto_format = value,
                cx,
            ))
            .child(section_label(
                theme,
                t!("options.grid.boolean_style_section").to_string(),
            ))
            .child(self.boolean_style_card(cx))
    }

    /// The 常规 page: the language and theme, the navigation/main panel fonts, and the start-up
    /// behaviour.
    fn options_general_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let max_statements_row = setting_row(
            OPTIONS_MAX_STATEMENTS,
            theme,
            t!("options.general.max_statements").to_string(),
            Some(t!("options.general.max_statements_hint").to_string()),
            div()
                .w(px(80.0))
                .flex_none()
                .children(self.options_max_statements_input.clone())
                .into_any_element(),
            true,
        )
        .on_mouse_down(
            MouseButton::Right,
            self.copy_label_menu(t!("options.general.max_statements").to_string(), cx),
        )
        // Pointed out (from the query's statement-limit notice): an accent frame.
        .when(
            self.options_highlight == Some(OPTIONS_MAX_STATEMENTS),
            |row| {
                row.border_1()
                    .border_color(rgb(theme.primary))
                    .bg(rgba(theme.primary << 8 | 0x1f))
            },
        );
        let query_max_rows_row = setting_row(
            OPTIONS_QUERY_MAX_ROWS,
            theme,
            t!("options.general.query_max_rows").to_string(),
            Some(t!("options.general.query_max_rows_hint").to_string()),
            div()
                .w(px(80.0))
                .flex_none()
                .children(self.options_query_max_rows_input.clone())
                .into_any_element(),
            true,
        )
        .on_mouse_down(
            MouseButton::Right,
            self.copy_label_menu(t!("options.general.query_max_rows").to_string(), cx),
        )
        .when(
            self.options_highlight == Some(OPTIONS_QUERY_MAX_ROWS),
            |row| {
                row.border_1()
                    .border_color(rgb(theme.primary))
                    .bg(rgba(theme.primary << 8 | 0x1f))
            },
        );

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(section_label(
                theme,
                t!("options.general.appearance").to_string(),
            ))
            .child(
                settings_card(theme)
                    .child(
                        setting_row(
                            "options-language",
                            theme,
                            t!("options.language_label").to_string(),
                            Some(t!("options.language_hint").to_string()),
                            self.language_combo(cx),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.language_label").to_string(), cx),
                        ),
                    )
                    .child(
                        setting_row(
                            "options-theme",
                            theme,
                            t!("options.general.theme").to_string(),
                            Some(t!("options.general.theme_hint").to_string()),
                            Self::combo_element(&self.theme_combo),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.general.theme").to_string(), cx),
                        ),
                    )
                    .child(self.theme_scheme_picker(cx))
                    .child(
                        toggle_row(
                            theme,
                            "options-compact-layout",
                            t!("options.general.compact_layout").to_string(),
                            Some(t!("options.general.compact_layout_hint").to_string()),
                            self.options_compact_layout,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.general.compact_layout").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_compact_layout = !this.options_compact_layout;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        setting_row(
                            "options-nav-font",
                            theme,
                            t!("options.general.nav_panel").to_string(),
                            Some(t!("options.general.nav_panel_hint").to_string()),
                            font_controls(
                                Self::combo_element(&self.nav_font_combo),
                                Self::combo_element(&self.nav_size_combo),
                            ),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.general.nav_panel").to_string(), cx),
                        ),
                    )
                    .child(
                        setting_row(
                            "options-main-font",
                            theme,
                            t!("options.general.main_panel").to_string(),
                            Some(t!("options.general.main_panel_hint").to_string()),
                            font_controls(
                                Self::combo_element(&self.main_font_combo),
                                Self::combo_element(&self.main_size_combo),
                            ),
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.general.main_panel").to_string(), cx),
                        ),
                    ),
            )
            .child(section_label(
                theme,
                t!("options.general.workspace").to_string(),
            ))
            .child(
                settings_card(theme)
                    .child(
                        toggle_row(
                            theme,
                            "options-restore-session",
                            t!("options.general.restore_session").to_string(),
                            Some(t!("options.general.restore_session_hint").to_string()),
                            self.options_restore_session,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.general.restore_session").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_restore_session = !this.options_restore_session;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-single-click-open",
                            t!("options.general.single_click_open").to_string(),
                            Some(t!("options.general.single_click_open_hint").to_string()),
                            self.options_single_click_open,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.general.single_click_open").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_single_click_open = !this.options_single_click_open;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-preserve-object-search",
                            t!("options.general.preserve_object_search").to_string(),
                            Some(t!("options.general.preserve_object_search_hint").to_string()),
                            self.options_preserve_object_search,
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.general.preserve_object_search").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_preserve_object_search =
                                    !this.options_preserve_object_search;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(section_label(
                theme,
                t!("options.general.execution").to_string(),
            ))
            .child(
                settings_card(theme)
                    .child(max_statements_row)
                    .child(query_max_rows_row)
                    .child(
                        toggle_row(
                            theme,
                            "options-stop-on-error",
                            t!("options.general.stop_on_error").to_string(),
                            Some(t!("options.general.stop_on_error_hint").to_string()),
                            self.options_stop_on_error,
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.general.stop_on_error").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_stop_on_error = !this.options_stop_on_error;
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    /// Stage the statement limit and show it in its field (built on first use).
    fn set_options_max_statements(&mut self, value: String, cx: &mut Context<'_, Self>) {
        self.options_max_statements = value.clone();
        if let Some(input) = self.options_max_statements_input.clone() {
            input.update(cx, |input, cx| input.set_text(value, cx));
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let input = cx.new(move |cx| {
            TextInput::new(theme, value, TextInputOptions::default(), cx).on_change(Rc::new(
                move |text, _window, cx| {
                    // Keep only the digits, so the field always holds a valid count.
                    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                    let _ = weak.update(cx, |app, cx| {
                        app.options_max_statements = digits;
                        cx.notify();
                    });
                },
            ))
        });
        self.options_max_statements_input = Some(input);
    }

    /// Stage the query row limit and show it in its field (built on first use).
    fn set_options_query_max_rows(&mut self, value: String, cx: &mut Context<'_, Self>) {
        self.options_query_max_rows = value.clone();
        if let Some(input) = self.options_query_max_rows_input.clone() {
            input.update(cx, |input, cx| input.set_text(value, cx));
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let input = cx.new(move |cx| {
            TextInput::new(theme, value, TextInputOptions::default(), cx).on_change(Rc::new(
                move |text, _window, cx| {
                    // Keep only the digits, so the field always holds a valid count.
                    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                    let _ = weak.update(cx, |app, cx| {
                        app.options_query_max_rows = digits;
                        cx.notify();
                    });
                },
            ))
        });
        self.options_query_max_rows_input = Some(input);
    }

    /// Stage the row-batch size and show it in its field (built on first use).
    fn set_options_grid_row_batch_size(&mut self, value: String, cx: &mut Context<'_, Self>) {
        self.options_grid_row_batch_size = value.clone();
        if let Some(input) = self.options_grid_row_batch_size_input.clone() {
            input.update(cx, |input, cx| input.set_text(value, cx));
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let input = cx.new(move |cx| {
            TextInput::new(theme, value, TextInputOptions::default(), cx).on_change(Rc::new(
                move |text, _window, cx| {
                    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                    let _ = weak.update(cx, |app, cx| {
                        app.options_grid_row_batch_size = digits;
                        cx.notify();
                    });
                },
            ))
        });
        self.options_grid_row_batch_size_input = Some(input);
    }

    /// Stage the maximum default column width (%) and show it in its field (built on first use).
    fn set_options_grid_max_column_def_width(&mut self, value: String, cx: &mut Context<'_, Self>) {
        self.options_grid_max_column_def_width = value.clone();
        if let Some(input) = self.options_grid_max_column_def_width_input.clone() {
            input.update(cx, |input, cx| input.set_text(value, cx));
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let input = cx.new(move |cx| {
            TextInput::new(theme, value, TextInputOptions::default(), cx).on_change(Rc::new(
                move |text, _window, cx| {
                    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                    let _ = weak.update(cx, |app, cx| {
                        app.options_grid_max_column_def_width = digits;
                        cx.notify();
                    });
                },
            ))
        });
        self.options_grid_max_column_def_width_input = Some(input);
    }

    /// Stage the value viewer's text limit (KB) and show it in its field (built on first use).
    fn set_options_grid_value_max_text_kb(&mut self, value: String, cx: &mut Context<'_, Self>) {
        self.options_grid_value_max_text_kb = value.clone();
        if let Some(input) = self.options_grid_value_max_text_kb_input.clone() {
            input.update(cx, |input, cx| input.set_text(value, cx));
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let input = cx.new(move |cx| {
            TextInput::new(theme, value, TextInputOptions::default(), cx).on_change(Rc::new(
                move |text, _window, cx| {
                    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                    let _ = weak.update(cx, |app, cx| {
                        app.options_grid_value_max_text_kb = digits;
                        cx.notify();
                    });
                },
            ))
        });
        self.options_grid_value_max_text_kb_input = Some(input);
    }

    /// The 编辑器 page: a live preview plus the editor settings.
    fn options_editor_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let preview_meta = format!(
            "{} · {}px",
            resolve_editor_font(&self.options_editor_font_family),
            self.options_editor_font_size
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                settings_card(theme)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .px(px(12.0))
                            .py(px(6.0))
                            .bg(rgb(theme.header_bg))
                            .border_b_1()
                            .border_color(rgb(theme.border))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(theme.text_muted))
                                    .child(t!("options.editor.preview").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(theme.text_muted))
                                    .truncate()
                                    .child(preview_meta),
                            ),
                    )
                    .child(self.editor_preview()),
            )
            .child(
                settings_card(theme)
                    .child(
                        setting_row(
                            "options-editor-font",
                            theme,
                            t!("options.editor.font").to_string(),
                            Some(t!("options.editor.font_hint").to_string()),
                            font_controls(self.editor_font_combo(), self.editor_size_combo()),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.editor.font").to_string(), cx),
                        ),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-editor-line-numbers",
                            t!("options.editor.line_numbers").to_string(),
                            Some(t!("options.editor.line_numbers_hint").to_string()),
                            self.options_editor_line_numbers,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.editor.line_numbers").to_string(), cx),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_editor_line_numbers =
                                    !this.options_editor_line_numbers;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-editor-word-wrap",
                            t!("options.editor.word_wrap").to_string(),
                            Some(t!("options.editor.word_wrap_hint").to_string()),
                            self.options_editor_word_wrap,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.editor.word_wrap").to_string(), cx),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_editor_word_wrap = !this.options_editor_word_wrap;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-editor-ctrl-wheel-zoom",
                            t!("options.editor.ctrl_wheel_zoom").to_string(),
                            Some(t!("options.editor.ctrl_wheel_zoom_hint").to_string()),
                            self.options_editor_ctrl_wheel_zoom,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.editor.ctrl_wheel_zoom").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_editor_ctrl_wheel_zoom =
                                    !this.options_editor_ctrl_wheel_zoom;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-sql-output-auto-show",
                            t!("options.editor.output_auto_show").to_string(),
                            Some(t!("options.editor.output_auto_show_hint").to_string()),
                            self.options_sql_output_auto_show,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.editor.output_auto_show").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_sql_output_auto_show =
                                    !this.options_sql_output_auto_show;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-sql-output-clear-before-execute",
                            t!("options.editor.output_clear_before_execute").to_string(),
                            Some(t!("options.editor.output_clear_before_execute_hint").to_string()),
                            self.options_sql_output_clear_before_execute,
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(
                                t!("options.editor.output_clear_before_execute").to_string(),
                                cx,
                            ),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_sql_output_clear_before_execute =
                                    !this.options_sql_output_clear_before_execute;
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    /// The live preview: the sample SQL painted with the app theme's SQL colors and the staged
    /// font. (The editor's syntax colors themselves come from gpui-kit's theme.)
    fn editor_preview(&self) -> AnyElement {
        let theme = self.theme;
        let mut highlights = Vec::new();
        for span in sql::highlight(EDITOR_PREVIEW_SQL) {
            let color = match span.token {
                SqlToken::Keyword => theme.sql_keyword,
                SqlToken::String => theme.sql_string,
                SqlToken::Number => theme.sql_number,
                SqlToken::Comment => theme.sql_comment,
                SqlToken::Identifier => theme.text,
            };
            highlights.push((
                span.start..span.end,
                HighlightStyle {
                    color: Some(rgb(color).into()),
                    ..Default::default()
                },
            ));
        }
        let size = self.options_editor_font_size.clamp(8, 48) as f32;
        div()
            .id("options-editor-preview")
            .w_full()
            .h(px(140.0))
            .bg(rgb(theme.editor_bg))
            .overflow_hidden()
            .px(px(14.0))
            .py(px(12.0))
            .font_family(resolve_editor_font(&self.options_editor_font_family))
            .text_size(px(size))
            .line_height(px((size * 1.5).max(16.0)))
            .text_color(rgb(theme.text))
            .child(StyledText::new(EDITOR_PREVIEW_SQL.to_string()).with_highlights(highlights))
            .into_any_element()
    }

    /// Whether a staged Options value differs from the applied settings: 应用 is only clickable
    /// while there is something to apply. Every edit is staged, so this compares the staged fields
    /// with the ones `apply_options` would overwrite; the statement limit counts only when the
    /// typed text parses to a different number, because an empty or invalid entry applies nothing.
    fn options_changed(&self) -> bool {
        self.options_language != self.language
            || self.options_editor_font_family != self.editor_font_family
            || self.options_editor_font_size != self.editor_font_size
            || self.options_nav_font_family != self.nav_font_family
            || self.options_nav_font_size != self.nav_font_size
            || self.options_main_font_family != self.main_font_family
            || self.options_main_font_size != self.main_font_size
            || self.options_grid_font_family != self.grid_font_family
            || self.options_grid_font_size != self.grid_font_size
            || self.options_ui_ctrl_wheel_zoom != self.ui_ctrl_wheel_zoom
            || self.options_compact_layout != self.compact_layout
            || self.options_editor_line_numbers != self.editor_line_numbers
            || self.options_editor_word_wrap != self.editor_word_wrap
            || self.options_editor_ctrl_wheel_zoom != self.editor_ctrl_wheel_zoom
            || self.options_grid_show_comments != self.grid_show_comments
            || self.options_grid_show_whitespace != self.grid_show_whitespace
            || self.options_grid_mark_value_occurrences != self.grid_mark_value_occurrences
            || self.options_grid_colorize_types != self.grid_colorize_types
            || self.options_grid_show_column_position != self.grid_show_column_position
            || self.options_grid_show_attribute_ordering != self.grid_show_attribute_ordering
            || self.options_grid_visualize_complex_columns != self.grid_visualize_complex_columns
            || self.options_grid_show_odd_rows != self.grid_show_odd_rows
            || self
                .options_grid_row_batch_size
                .trim()
                .parse::<u32>()
                .is_ok_and(|size| size.max(1) != self.grid_row_batch_size)
            || self.options_grid_highlight_selected_rows != self.grid_highlight_selected_rows
            || self.options_grid_show_boolean_as_checkbox != self.grid_show_boolean_as_checkbox
            || self.options_grid_click_toggle_boolean != self.grid_click_toggle_boolean
            || self.options_boolean_style != *self.boolean_style
            || self.options_sql_templates != self.sql_templates
            || self.options_grid_right_justify_numbers != self.grid_right_justify_numbers
            || self.options_grid_right_justify_datetime != self.grid_right_justify_datetime
            || self.options_grid_double_click_behavior != self.grid_double_click_behavior
            || self.options_grid_inline_enter != self.grid_inline_enter
            || self.options_grid_calc_column_width_by_values
                != self.grid_calc_column_width_by_values
            || self
                .options_grid_max_column_def_width
                .trim()
                .parse::<u32>()
                .is_ok_and(|width| width.min(100) != self.grid_max_column_def_width)
            || self
                .options_grid_value_max_text_kb
                .trim()
                .parse::<u32>()
                .is_ok_and(|kb| {
                    let (min, max) = dbear_config::VALUE_MAX_TEXT_KB_RANGE;
                    let applied = if kb == 0 {
                        dbear_config::DEFAULT_VALUE_MAX_TEXT_KB
                    } else {
                        kb.clamp(min, max)
                    };
                    applied != self.grid_value_max_text_kb
                })
            || self.options_grid_value_auto_apply != self.grid_value_auto_apply
            || self.options_grid_value_auto_format != self.grid_value_auto_format
            || self.options_shortcuts != self.shortcuts
            || self.options_preserve_object_search != self.preserve_object_search
            || self.options_restore_session != self.restore_session
            || self.options_single_click_open != self.single_click_open
            || self.options_stop_on_error != self.stop_on_error
            || self.options_sql_output_auto_show != self.sql_output_auto_show
            || self.options_sql_output_clear_before_execute != self.sql_output_clear_before_execute
            || self.options_sql_safety_enabled != self.sql_safety_enabled
            || self.options_sql_safety_rules != self.sql_safety_rules
            || self.options_audit_log_enabled != self.audit_log_enabled
            || self
                .options_audit_log_days
                .trim()
                .parse::<u32>()
                .is_ok_and(|days| days != self.audit_log_days)
            || self.options_ai_api_style != self.ai_api_style
            || self.options_ai_base_url.trim() != self.ai_base_url.trim()
            || self.options_ai_model.trim() != self.ai_model.trim()
            || self.options_ai_api_key.trim() != self.ai_api_key.trim()
            || self.options_ai_schema_context != self.ai_schema_context
            || self.options_mcp_enabled != self.mcp_enabled
            || self
                .options_mcp_port
                .trim()
                .parse::<u16>()
                .is_ok_and(|port| port != self.mcp_port)
            || self.options_mcp_token.trim() != self.mcp_token.trim()
            || self.options_update_repo_url != self.update_repo_url
            || self.options_update_auto_check != self.update_auto_check
            || self.options_data_dir_changed()
            || self
                .options_max_statements
                .trim()
                .parse::<u32>()
                .is_ok_and(|limit| limit != self.max_statements_per_run)
            || self
                .options_query_max_rows
                .trim()
                .parse::<u32>()
                .is_ok_and(|limit| limit != self.query_max_rows)
    }

    /// The footer: reset-to-default on the left, OK/Cancel on the right.
    fn options_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .child(self.dialog_button(
                "options-default",
                t!("options.default").to_string(),
                false,
                cx.listener(|this, _event, _window, cx| {
                    this.options_language = detect_system_language();
                    // The theme and its variants are applied the moment they are picked, so
                    // 恢复默认 has to put them back on screen as well (not just into the
                    // staged fields).
                    this.set_theme(ThemeSetting::default(), cx);
                    this.set_theme_scheme(
                        false,
                        crate::theme::catalog::light_themes()
                            .next()
                            .map(|entry| entry.id)
                            .unwrap_or_default(),
                        cx,
                    );
                    this.set_theme_scheme(
                        true,
                        crate::theme::catalog::dark_themes()
                            .next()
                            .map(|entry| entry.id)
                            .unwrap_or_default(),
                        cx,
                    );
                    this.options_editor_font_family.clear();
                    this.options_editor_font_size = DEFAULT_EDITOR_FONT_SIZE;
                    this.options_editor_line_numbers = true;
                    this.options_editor_word_wrap = true;
                    this.options_editor_ctrl_wheel_zoom = true;
                    this.options_nav_font_family.clear();
                    this.options_nav_font_size = dbear_config::DEFAULT_NAV_FONT_SIZE;
                    this.options_main_font_family.clear();
                    this.options_main_font_size = dbear_config::DEFAULT_NAV_FONT_SIZE;
                    this.options_grid_font_family.clear();
                    this.options_grid_font_size = dbear_config::DEFAULT_GRID_FONT_SIZE;
                    this.options_ui_ctrl_wheel_zoom = true;
                    this.options_compact_layout = false;
                    this.options_grid_show_comments = false;
                    this.options_grid_show_whitespace = false;
                    this.options_grid_mark_value_occurrences = false;
                    this.options_grid_colorize_types = false;
                    this.options_grid_show_column_position = false;
                    this.options_grid_show_attribute_ordering = false;
                    this.options_grid_visualize_complex_columns = true;
                    this.options_grid_show_odd_rows = true;
                    this.set_options_grid_row_batch_size("1".to_string(), cx);
                    this.options_grid_highlight_selected_rows = true;
                    this.options_grid_show_boolean_as_checkbox = true;
                    this.options_grid_click_toggle_boolean = true;
                    this.options_boolean_style = BooleanStyleSettings::default();
                    this.sync_boolean_style_controls(cx);
                    this.options_sql_templates = dbear_config::SqlTemplateSettings::default();
                    this.options_sql_template_selected = None;
                    this.options_sql_template_error = None;
                    this.select_default_sql_template();
                    this.sync_sql_template_controls(cx);
                    this.options_grid_right_justify_numbers = true;
                    this.options_grid_right_justify_datetime = true;
                    this.options_grid_double_click_behavior = GridDoubleClickBehavior::InlineEditor;
                    this.options_grid_inline_enter = false;
                    this.options_grid_calc_column_width_by_values = false;
                    this.set_options_grid_max_column_def_width("30".to_string(), cx);
                    this.set_options_grid_value_max_text_kb(
                        dbear_config::DEFAULT_VALUE_MAX_TEXT_KB.to_string(),
                        cx,
                    );
                    this.options_grid_value_auto_apply = true;
                    this.options_grid_value_auto_format = false;
                    this.options_shortcuts.clear();
                    this.options_preserve_object_search = true;
                    this.options_restore_session = true;
                    this.options_single_click_open = false;
                    this.options_stop_on_error = false;
                    this.options_sql_output_auto_show = true;
                    this.options_sql_output_clear_before_execute = false;
                    this.options_sql_safety_enabled = true;
                    this.options_sql_safety_rules.clear();
                    this.options_audit_log_enabled = false;
                    this.options_audit_log_days = dbear_config::DEFAULT_AUDIT_LOG_DAYS.to_string();
                    this.options_update_repo_url =
                        dbear_config::DEFAULT_UPDATE_REPO_URL.to_string();
                    this.options_update_auto_check = true;
                    this.restore_default_data_dir(cx);
                    this.set_options_max_statements(
                        dbear_config::DEFAULT_MAX_STATEMENTS.to_string(),
                        cx,
                    );
                    this.set_options_query_max_rows(
                        dbear_config::DEFAULT_QUERY_MAX_ROWS.to_string(),
                        cx,
                    );
                    this.recording_shortcut = None;
                    this.sync_language_combo(cx);
                    this.sync_theme_combo(cx);
                    this.sync_editor_combos(cx);
                    this.sync_grid_double_click_combo(cx);
                    this.ensure_update_options_controls(cx);
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(self.win_button(
                        "options-ok",
                        t!("form.ok").to_string(),
                        if self.options_data_dir_moving {
                            ButtonKind::Disabled
                        } else {
                            ButtonKind::Default
                        },
                        cx.listener(|this, _event, window, cx| {
                            this.apply_options_or_move(true, window, cx)
                        }),
                    ))
                    .child(self.win_button(
                        "options-cancel",
                        t!("form.cancel").to_string(),
                        if self.options_data_dir_moving {
                            ButtonKind::Disabled
                        } else {
                            ButtonKind::Normal
                        },
                        cx.listener(|this, _event, window, cx| this.close_options(window, cx)),
                    ))
                    .child(self.win_button(
                        "options-apply",
                        t!("form.apply").to_string(),
                        if self.options_changed() && !self.options_data_dir_moving {
                            ButtonKind::Normal
                        } else {
                            ButtonKind::Disabled
                        },
                        cx.listener(|this, _event, window, cx| {
                            this.apply_options_or_move(false, window, cx);
                        }),
                    )),
            )
            .text_color(rgb(theme.text))
    }
}

/// The keystroke string for a captured key, or `None` when it cannot stand as a shortcut on its
/// own: a bare modifier, or a character the user would only ever type (with or without Shift).
/// Function and navigation keys are accepted alone; everything else needs Ctrl/Alt/⌘.
fn shortcut_from_keystroke(keystroke: &Keystroke) -> Option<String> {
    let key = keystroke.key.as_str();
    if matches!(key, "control" | "shift" | "alt" | "platform" | "function") {
        return None;
    }
    let modifiers = keystroke.modifiers;
    if !(modifiers.control || modifiers.alt || modifiers.platform)
        && !is_function_key(key)
        && !is_navigation_key(key)
    {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.control {
        parts.push("ctrl");
    }
    if modifiers.alt {
        parts.push("alt");
    }
    if modifiers.shift {
        parts.push("shift");
    }
    if modifiers.platform {
        parts.push("cmd");
    }
    parts.push(key);
    Some(parts.join("-"))
}

/// Whether `key` moves rather than types, so it may be a shortcut without Ctrl/Alt/⌘ (F5-style
/// navigation: Page Down, Home, Tab, ...). Enter, Backspace and Space stay typing keys.
fn is_navigation_key(key: &str) -> bool {
    matches!(
        key,
        "up" | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "tab"
            | "insert"
            | "delete"
    )
}

/// Whether `key` is one of the F1..F24 function keys.
fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number))
}

/// The element id of the statement-limit setting, so other views can point it out.
pub(super) const OPTIONS_MAX_STATEMENTS: &str = "options-max-statements";

/// The element id of the query-row-limit setting, so other views can point it out.
pub(super) const OPTIONS_QUERY_MAX_ROWS: &str = "options-query-max-rows";

/// A section's name in the Options navigation.
fn options_section_label(section: OptionsSection) -> String {
    match section {
        OptionsSection::General => t!("options.general"),
        OptionsSection::Data => t!("options.data"),
        OptionsSection::Editor => t!("options.editor"),
        OptionsSection::Templates => t!("options.templates"),
        OptionsSection::Security => t!("options.security"),
        OptionsSection::Shortcuts => t!("options.shortcuts"),
        OptionsSection::Grid => t!("options.grid"),
        OptionsSection::Ai => t!("options.ai"),
        OptionsSection::Update => t!("options.update"),
        OptionsSection::About => t!("options.about"),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(keystroke: &str) -> Option<String> {
        shortcut_from_keystroke(
            &Keystroke::parse_with_os(keystroke, OperatingSystem::Windows).expect("keystroke"),
        )
    }

    #[test]
    fn recording_accepts_navigation_and_function_keys_alone() {
        assert_eq!(record("pagedown").as_deref(), Some("pagedown"));
        assert_eq!(record("shift-home").as_deref(), Some("shift-home"));
        assert_eq!(record("f5").as_deref(), Some("f5"));
        assert_eq!(record("ctrl-q").as_deref(), Some("ctrl-q"));
    }

    #[test]
    fn recording_rejects_plain_typing() {
        assert_eq!(record("a"), None);
        assert_eq!(record("shift-a"), None);
        assert_eq!(record("enter"), None);
        assert_eq!(record("space"), None);
    }
}

/// A theme thumbnail: a miniature window drawn in the theme's own colours — a top chrome bar,
/// a sidebar with one selected row, and an editor with an accent tab and a few lines.
fn theme_thumbnail(palette: Theme, border: u32) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .w_full()
        .h(px(58.0))
        .overflow_hidden()
        .border_2()
        .border_color(rgb(border))
        .bg(rgb(palette.window_bg))
        // Top chrome: a slim toolbar strip with the accent "tab" mark.
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .w_full()
                .h(px(11.0))
                .flex_none()
                .px(px(4.0))
                .bg(rgb(palette.toolbar_bg))
                .border_b_1()
                .border_color(rgb(palette.border))
                .child(div().h(px(4.0)).w(px(14.0)).bg(rgb(palette.brand)))
                .child(thumb_row(palette, 8.0, palette.text_muted))
                .child(thumb_row(palette, 6.0, palette.text_muted)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    div()
                        .w(px(26.0))
                        .h_full()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(4.0))
                        .py(px(5.0))
                        .bg(rgb(palette.sidebar_bg))
                        .border_r_1()
                        .border_color(rgb(palette.border))
                        .child(thumb_row(palette, 10.0, palette.text_muted))
                        .child(
                            div()
                                .h(px(5.0))
                                .w(px(14.0))
                                .bg(rgb(palette.tree_selected_bg))
                                .border_l_1()
                                .border_color(rgb(palette.brand)),
                        )
                        .child(thumb_row(palette, 7.0, palette.text_muted)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .min_w(px(0.0))
                        .px(px(6.0))
                        .py(px(4.0))
                        .bg(rgb(palette.editor_bg))
                        // A header band, then a selected row and a plain row.
                        .child(div().h(px(4.0)).w(px(38.0)).bg(rgb(palette.header_bg)))
                        .child(
                            div()
                                .h(px(5.0))
                                .w(px(46.0))
                                .bg(rgb(palette.grid_selection_bg)),
                        )
                        .child(thumb_row(palette, 52.0, palette.text_muted))
                        .child(thumb_row(palette, 30.0, palette.text_null)),
                ),
        )
}

/// One bar in the thumbnail: a short line in the given colour.
fn thumb_row(_palette: Theme, width: f32, color: u32) -> impl IntoElement {
    div().h(px(3.0)).w(px(width)).flex_none().bg(rgb(color))
}

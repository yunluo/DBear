//! The 属性 pane's bottom-bar extensions, translated from DBeaver's `ItemListControl` toolbar:
//! the `ProgressPageControl` search field (`SearcherFilter` / `SQLUtils.makeLikePattern`), the
//! `Filter settings` action (`EditObjectFilterDialog` / `DBSObjectFilter`) and the `Configure
//! columns` action (`ViewerColumnController.ConfigDialog`). They apply to the pane's editable
//! property grids (列/约束/外键/索引/触发器/分区).

use super::dialogs::{DIALOG_ENTRANCE, take_dialog_focus};
use super::*;
use gpui_kit::component::WindowExt;
use regex::{Regex, RegexBuilder};

/// A configurable column of one editable 属性 grid page (DBeaver's `ViewerColumnRegistry`
/// column state: id, label, width, required = cannot be hidden).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PropsColumnSpec {
    pub id: &'static str,
    pub label_key: &'static str,
    pub width: f32,
    pub required: bool,
}

pub(super) fn props_page_key(page: GridPropsPage) -> &'static str {
    match page {
        GridPropsPage::Columns => "columns",
        GridPropsPage::Constraints => "constraints",
        GridPropsPage::ForeignKeys => "foreign_keys",
        GridPropsPage::Indexes => "indexes",
        GridPropsPage::Triggers => "triggers",
        GridPropsPage::Partitions => "partitions",
        _ => "other",
    }
}

pub(super) fn props_page_label_key(page: GridPropsPage) -> &'static str {
    match page {
        GridPropsPage::Columns => "tree.folder.columns",
        GridPropsPage::Constraints => "tree.folder.constraints",
        GridPropsPage::ForeignKeys => "tree.folder.foreign_keys",
        GridPropsPage::Indexes => "tree.folder.indexes",
        GridPropsPage::Triggers => "tree.folder.triggers",
        GridPropsPage::Partitions => "tree.folder.partitions",
        _ => "grid.props.page_virtual",
    }
}

/// The page's editable grid columns (in header/cell order). The 约束 page owns two grids, so its
/// ids are prefixed (`unique_*` / `check_*`).
pub(super) fn props_column_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("num", "grid.props.col_number", 36.0, true),
        spec("name", "grid.columns.name", 200.0, false),
        spec("type", "grid.columns.type", 150.0, false),
        spec("length", "grid.props.col_length", 60.0, false),
        spec("decimals", "grid.props.col_decimals", 50.0, false),
        spec("default", "grid.props.col_default", 220.0, false),
        spec("comment", "grid.columns.comment", 0.0, false),
        spec("not_null", "grid.props.col_not_null", 48.0, false),
        spec("pk", "grid.props.col_pk", 48.0, false),
        spec("identity", "grid.props.col_identity", 48.0, false),
    ]
}

pub(super) fn props_index_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("num", "grid.props.col_number", 36.0, true),
        spec("name", "grid.props.col_index_name", 170.0, false),
        spec("columns", "grid.props.col_columns", 0.0, false),
        spec("type", "grid.props.col_type", 90.0, false),
        spec("comment", "grid.columns.comment", 170.0, false),
        spec("pk", "grid.props.col_pk", 44.0, false),
        spec("unique", "grid.props.col_unique", 44.0, false),
    ]
}

pub(super) fn props_foreign_key_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("num", "grid.props.col_number", 36.0, true),
        spec("name", "grid.props.col_name", 150.0, false),
        spec("columns", "grid.props.col_columns", 130.0, false),
        spec("ref_schema", "design.fk.schema", 100.0, false),
        spec("ref_table", "design.fk.ref_table", 130.0, false),
        spec("ref_columns", "design.fk.ref_columns", 130.0, false),
        spec("on_delete", "design.fk.delete", 85.0, false),
        spec("on_update", "design.fk.update", 0.0, false),
    ]
}

pub(super) fn props_constraint_unique_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("unique_num", "grid.props.col_number", 36.0, true),
        spec("unique_name", "grid.props.col_name", 220.0, false),
        spec("unique_columns", "grid.props.col_columns", 0.0, false),
    ]
}

pub(super) fn props_constraint_check_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("check_num", "grid.props.col_number", 36.0, true),
        spec("check_name", "grid.props.col_name", 220.0, false),
        spec("check_expression", "grid.props.col_expression", 0.0, false),
    ]
}

pub(super) fn props_trigger_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("num", "grid.props.col_number", 36.0, true),
        spec("name", "grid.props.col_name", 170.0, false),
        spec("timing", "grid.props.col_timing", 80.0, false),
        spec("event", "grid.props.col_manipulation", 90.0, false),
        spec("statement", "grid.props.col_statement", 0.0, false),
    ]
}

pub(super) fn props_partition_specs() -> Vec<PropsColumnSpec> {
    vec![
        spec("num", "grid.props.col_number", 36.0, true),
        spec("clause", "grid.props.partition_clause", 220.0, false),
        spec("value", "grid.props.col_value", 0.0, false),
    ]
}

const fn spec(
    id: &'static str,
    label_key: &'static str,
    width: f32,
    required: bool,
) -> PropsColumnSpec {
    PropsColumnSpec {
        id,
        label_key,
        width,
        required,
    }
}

/// All configurable columns of a page, in the Configure columns dialog's row order.
pub(super) fn props_dialog_specs(page: GridPropsPage) -> Vec<PropsColumnSpec> {
    match page {
        GridPropsPage::Columns => props_column_specs(),
        GridPropsPage::Constraints => {
            let mut specs = props_constraint_unique_specs();
            specs.extend(props_constraint_check_specs());
            specs
        }
        GridPropsPage::ForeignKeys => props_foreign_key_specs(),
        GridPropsPage::Indexes => props_index_specs(),
        GridPropsPage::Triggers => props_trigger_specs(),
        GridPropsPage::Partitions => props_partition_specs(),
        _ => Vec::new(),
    }
}

/// Whether a page's property grid supports the bottom-bar search/filter/column actions.
pub(super) fn props_page_filterable(page: GridPropsPage) -> bool {
    matches!(
        page,
        GridPropsPage::Columns
            | GridPropsPage::Constraints
            | GridPropsPage::ForeignKeys
            | GridPropsPage::Indexes
            | GridPropsPage::Triggers
    )
}

/// DBeaver's `DBSObjectFilter`: enabled include/exclude wildcard patterns matched against the
/// object name (`*`/`%` = any run, `?`/`_` = one char; whole-name match; case-insensitive).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PropsFilter {
    pub enabled: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Clone, Debug)]
enum PropsPattern {
    Exact(String),
    Like(Regex),
}

impl PropsPattern {
    fn compile(pattern: &str) -> Option<Self> {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return None;
        }
        if pattern.contains(['%', '*', '_', '?']) {
            let body = props_like_regex(pattern);
            RegexBuilder::new(&format!("^{body}$"))
                .case_insensitive(true)
                .build()
                .ok()
                .map(PropsPattern::Like)
        } else {
            Some(PropsPattern::Exact(pattern.to_lowercase()))
        }
    }

    fn matches(&self, name: &str) -> bool {
        match self {
            PropsPattern::Exact(pattern) => name.to_lowercase() == *pattern,
            PropsPattern::Like(regex) => regex.is_match(name),
        }
    }
}

/// The active row-name filter of one 属性 page: the bottom-bar search query (substring like
/// DBeaver's `SearchFilter`) plus the Filter settings include/exclude masks.
pub(super) struct PropsRowFilter {
    search: Option<Regex>,
    include: Vec<PropsPattern>,
    exclude: Vec<PropsPattern>,
    active: bool,
}

impl Default for PropsRowFilter {
    fn default() -> Self {
        Self {
            search: None,
            include: Vec::new(),
            exclude: Vec::new(),
            active: false,
        }
    }
}

impl PropsRowFilter {
    pub(super) fn new(search: Option<Regex>, filter: &PropsFilter) -> Self {
        let compile = |patterns: &[String]| -> Vec<PropsPattern> {
            patterns
                .iter()
                .filter_map(|pattern| PropsPattern::compile(pattern))
                .collect()
        };
        let include = if filter.enabled {
            compile(&filter.include)
        } else {
            Vec::new()
        };
        let exclude = if filter.enabled {
            compile(&filter.exclude)
        } else {
            Vec::new()
        };
        let active = search.is_some() || !include.is_empty() || !exclude.is_empty();
        Self {
            search,
            include,
            exclude,
            active,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn matches(&self, name: &str) -> bool {
        if let Some(search) = &self.search
            && !search.is_match(name)
        {
            return false;
        }
        if !self.include.is_empty() && !self.include.iter().any(|p| p.matches(name)) {
            return false;
        }
        if self.exclude.iter().any(|p| p.matches(name)) {
            return false;
        }
        true
    }
}

/// Port of DBeaver's `SQLUtils.makeLikePattern`: converts `*`/`%` to `.*`, `?`/`_` to `.`, and
/// escapes the regex metacharacters (including the `\` escape rules).
pub(super) fn props_like_regex(like: &str) -> String {
    let mut result = String::with_capacity(like.len() * 2);
    let chars: Vec<char> = like.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        let c = chars[index];
        match c {
            '*' | '%' => result.push_str(".*"),
            '?' | '_' => result.push('.'),
            '(' | ')' | '[' | ']' | '+' | '^' | '$' | '.' | '|' | '{' | '}' => {
                result.push('\\');
                result.push(c);
            }
            '\\' => {
                if index + 1 < chars.len() {
                    let next = chars[index + 1];
                    if matches!(next, '_' | '*' | '?' | '.' | '%') {
                        result.push('\\');
                        result.push(next);
                        index += 1;
                    } else {
                        result.push_str("\\\\");
                    }
                } else {
                    result.push_str("\\\\");
                }
            }
            other => {
                // Escape other regex-significant ASCII punctuation defensively; letters/digits
                // and ordinary characters pass through like the Java original.
                if other.is_ascii() && !other.is_ascii_alphanumeric() && other != ' ' {
                    result.push('\\');
                }
                result.push(other);
            }
        }
        index += 1;
    }
    result
}

pub(super) fn props_search_regex(query: &str) -> Option<Regex> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    RegexBuilder::new(&props_like_regex(query))
        .case_insensitive(true)
        .build()
        .ok()
}

pub(super) struct PropsFilterDialog {
    pub grid_id: u64,
    pub page: GridPropsPage,
    pub enabled: bool,
    pub include_text: String,
    pub exclude_text: String,
    pub include_input: Entity<TextInput>,
    pub exclude_input: Entity<TextInput>,
}

pub(super) struct PropsColumnsDialog {
    pub page: GridPropsPage,
    /// Column id -> checked (visible).
    pub draft: BTreeMap<String, bool>,
}

/// Parse a comma/semicolon/newline separated mask list (the dialog edits patterns in one text
/// field instead of DBeaver's per-row table).
fn parse_props_patterns(text: &str) -> Vec<String> {
    text.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

impl AppView {
    pub(super) fn props_column_visible(&self, page: GridPropsPage, id: &str) -> bool {
        !self
            .props_hidden_columns
            .get(props_page_key(page))
            .is_some_and(|hidden| hidden.iter().any(|item| item == id))
    }

    /// The translated header columns for one editable grid, with the Configure columns hidden
    /// columns removed.
    pub(super) fn props_visible_header(
        &self,
        page: GridPropsPage,
        specs: &[PropsColumnSpec],
    ) -> Vec<(String, f32)> {
        specs
            .iter()
            .filter(|spec| self.props_column_visible(page, spec.id))
            .map(|spec| (t!(spec.label_key).to_string(), spec.width))
            .collect()
    }

    /// The active row filter (search + Filter settings) of an editable 属性 page.
    pub(super) fn props_row_filter(&self, grid_id: u64, page: GridPropsPage) -> PropsRowFilter {
        let filter = self
            .props_filters
            .get(&(grid_id, page))
            .cloned()
            .unwrap_or_default();
        let search_active = self.props_search_open
            && self.props_search_grid == Some(grid_id)
            && self.props_search_page == Some(page);
        let search = search_active
            .then(|| props_search_regex(&self.props_search_query))
            .flatten();
        PropsRowFilter::new(search, &filter)
    }

    /// Whether the bottom-bar search field is showing for this grid/page.
    pub(super) fn props_search_shown(&self, grid_id: u64, page: GridPropsPage) -> bool {
        self.props_search_open
            && self.props_search_grid == Some(grid_id)
            && self.props_search_page == Some(page)
    }

    /// Whether a Filter settings rule is active for this grid/page (the funnel button highlight).
    pub(super) fn props_filter_active(&self, grid_id: u64, page: GridPropsPage) -> bool {
        self.props_filters
            .get(&(grid_id, page))
            .is_some_and(|filter| {
                filter.enabled && (!filter.include.is_empty() || !filter.exclude.is_empty())
            })
    }

    pub(super) fn toggle_props_search(
        &mut self,
        grid_id: u64,
        page: GridPropsPage,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.props_search_shown(grid_id, page) {
            self.props_search_open = false;
            self.props_search_grid = None;
            self.props_search_page = None;
            self.props_search_query.clear();
            self.props_search_input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
        } else {
            self.props_search_open = true;
            self.props_search_grid = Some(grid_id);
            self.props_search_page = Some(page);
            self.props_search_query.clear();
            self.props_search_input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            self.props_search_input
                .update(cx, |input, cx| input.focus_state(window, cx));
        }
        self.close_props_cell_edit();
        cx.notify();
    }

    pub(super) fn props_search_changed(&mut self, text: String, cx: &mut Context<'_, Self>) {
        if self.props_search_open {
            self.props_search_query = text;
            cx.notify();
        }
    }

    /// Close and clear the 属性 bottom-bar search (page switch, reload, closing the pane).
    pub(super) fn close_props_search(&mut self, cx: &mut Context<'_, Self>) {
        if self.props_search_open || !self.props_search_query.is_empty() {
            self.props_search_open = false;
            self.props_search_grid = None;
            self.props_search_page = None;
            self.props_search_query.clear();
            self.props_search_input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            cx.notify();
        }
    }

    pub(super) fn open_props_filter_dialog(
        &mut self,
        grid_id: u64,
        page: GridPropsPage,
        cx: &mut Context<'_, Self>,
    ) {
        let existing = self
            .props_filters
            .get(&(grid_id, page))
            .cloned()
            .unwrap_or_default();
        let theme = self.theme;
        let weak = cx.weak_entity();
        let make_input = |placeholder_key: &'static str,
                          initial: String,
                          is_include: bool,
                          cx: &mut Context<'_, Self>| {
            let weak = weak.clone();
            cx.new(move |cx| {
                let weak = weak.clone();
                TextInput::new(
                    theme,
                    initial,
                    TextInputOptions {
                        placeholder: t!(placeholder_key).to_string().into(),
                        text_size: Some(12.0),
                        size: Some(gpui_kit::component::Size::XSmall),
                        ..Default::default()
                    },
                    cx,
                )
                .on_change(Rc::new(move |text, _window, cx| {
                    let text = text.to_string();
                    let _ = weak.update(cx, |app, cx| {
                        if let Some(dialog) = app.props_filter_dialog.as_mut() {
                            if is_include {
                                dialog.include_text = text;
                            } else {
                                dialog.exclude_text = text;
                            }
                        }
                        cx.notify();
                    });
                }))
            })
        };
        let include_input = make_input(
            "grid.props.filter_include_placeholder",
            existing.include.join(", "),
            true,
            cx,
        );
        let exclude_input = make_input(
            "grid.props.filter_exclude_placeholder",
            existing.exclude.join(", "),
            false,
            cx,
        );
        self.props_filter_dialog = Some(PropsFilterDialog {
            grid_id,
            page,
            enabled: existing.enabled,
            include_text: existing.include.join(", "),
            exclude_text: existing.exclude.join(", "),
            include_input,
            exclude_input,
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn props_filter_toggle(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.props_filter_dialog.as_mut() {
            dialog.enabled = !dialog.enabled;
        }
        cx.notify();
    }

    pub(super) fn props_filter_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.props_filter_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    pub(super) fn props_filter_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.props_filter_dialog.take() else {
            return false;
        };
        self.dialog_focus_done = false;
        let filter = PropsFilter {
            enabled: dialog.enabled,
            include: parse_props_patterns(&dialog.include_text),
            exclude: parse_props_patterns(&dialog.exclude_text),
        };
        let key = (dialog.grid_id, dialog.page);
        if filter == PropsFilter::default() {
            self.props_filters.remove(&key);
        } else {
            self.props_filters.insert(key, filter);
        }
        cx.notify();
        true
    }

    pub(super) fn open_props_columns_dialog(
        &mut self,
        _grid_id: u64,
        page: GridPropsPage,
        cx: &mut Context<'_, Self>,
    ) {
        let specs = props_dialog_specs(page);
        let draft = specs
            .iter()
            .map(|spec| {
                (
                    spec.id.to_string(),
                    self.props_column_visible(page, spec.id),
                )
            })
            .collect();
        self.props_columns_dialog = Some(PropsColumnsDialog { page, draft });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn props_columns_toggle(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.props_columns_dialog.as_mut() else {
            return;
        };
        let required = props_dialog_specs(dialog.page)
            .iter()
            .any(|spec| spec.id == id && spec.required);
        if required {
            return;
        }
        let entry = dialog.draft.entry(id.to_string()).or_insert(true);
        *entry = !*entry;
        cx.notify();
    }

    fn props_columns_reset(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.props_columns_dialog.as_mut() {
            for value in dialog.draft.values_mut() {
                *value = true;
            }
            cx.notify();
        }
    }

    pub(super) fn props_columns_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.props_columns_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    pub(super) fn props_columns_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.props_columns_dialog.take() else {
            return false;
        };
        self.dialog_focus_done = false;
        let specs = props_dialog_specs(dialog.page);
        let hidden: Vec<String> = specs
            .iter()
            .filter(|spec| !spec.required && !dialog.draft.get(spec.id).copied().unwrap_or(true))
            .map(|spec| spec.id.to_string())
            .collect();
        let key = props_page_key(dialog.page).to_string();
        if hidden.is_empty() {
            self.props_hidden_columns.remove(&key);
        } else {
            self.props_hidden_columns.insert(key, hidden);
        }
        self.close_props_cell_edit();
        self.schedule_settings_save(cx);
        cx.notify();
        true
    }

    pub(super) fn open_props_filter_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let title = app.props_filter_dialog.as_ref().map_or_else(
                    || t!("grid.props.filter_settings").to_string(),
                    |dialog| {
                        format!(
                            "{}: {}",
                            t!("grid.props.filter_settings"),
                            t!(props_page_label_key(dialog.page))
                        )
                    },
                );
                (title, app.props_filter_footer(cx).into_any_element())
            });
            let content_app = app.clone();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(460.0))
                .centered()
                .content(move |content, _window, cx| {
                    let body = content_app
                        .update(cx, |app, cx| app.props_filter_body(cx).into_any_element());
                    content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done));
                    content.child(body)
                })
                .footer(footer)
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.props_filter_cancel(cx));
                })
        });
    }

    fn props_filter_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_2()
            .w_full()
            .h(px(46.0))
            .child(ui::button(
                "props-filter-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.props_filter_cancel(cx)),
            ))
            .child(ui::button(
                "props-filter-ok",
                t!("form.ok").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.props_filter_submit(cx);
                }),
            ))
    }

    fn props_filter_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let Some(dialog) = self.props_filter_dialog.as_ref() else {
            return div();
        };
        let enabled = dialog.enabled;
        let enabled_weak = cx.weak_entity();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .text_size(px(12.0))
            .text_color(rgb(theme.text))
            .child(
                div()
                    .id("props-filter-enable")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(move |_event, _window, cx| {
                        let _ = enabled_weak.update(cx, |app, cx| app.props_filter_toggle(cx));
                    })
                    .child(checkbox_box(enabled, theme))
                    .child(t!("grid.props.filter_enable").to_string()),
            );
        for (label_key, input) in [
            ("grid.props.filter_include", dialog.include_input.clone()),
            ("grid.props.filter_exclude", dialog.exclude_input.clone()),
        ] {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(64.0))
                            .text_color(rgb(theme.text_muted))
                            .child(t!(label_key).to_string()),
                    )
                    .child(div().flex_1().min_w(px(0.0)).h(px(24.0)).child(input)),
            );
        }
        body.child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(theme.text_muted))
                .child(t!("grid.props.filter_hint").to_string()),
        )
    }

    pub(super) fn open_props_columns_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                (
                    t!("grid.props.configure_columns").to_string(),
                    app.props_columns_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(420.0))
                .centered()
                .content(move |content, _window, cx| {
                    let body = content_app
                        .update(cx, |app, cx| app.props_columns_body(cx).into_any_element());
                    content.child(body)
                })
                .footer(footer)
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.props_columns_cancel(cx));
                })
        });
    }

    fn props_columns_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(46.0))
            .child(ui::button(
                "props-columns-reset",
                t!("grid.props.reset_defaults").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.props_columns_reset(cx)),
            ))
            .child(div().flex_1())
            .child(ui::button(
                "props-columns-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.props_columns_cancel(cx)),
            ))
            .child(ui::button(
                "props-columns-ok",
                t!("form.ok").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.props_columns_submit(cx);
                }),
            ))
    }

    fn props_columns_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let Some(dialog) = self.props_columns_dialog.as_ref() else {
            return div();
        };
        let specs = props_dialog_specs(dialog.page);
        let body = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .text_size(px(12.0))
            .text_color(rgb(theme.text))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.props.select_columns").to_string()),
            );
        let mut list = div()
            .id("props-columns-list")
            .flex()
            .flex_col()
            .w_full()
            .max_h(px(330.0))
            .overflow_y_scroll()
            .border_1()
            .border_color(rgb(theme.border))
            .rounded_sm();
        for spec in &specs {
            let checked = dialog.draft.get(spec.id).copied().unwrap_or(true);
            let id = SharedString::from(format!("props-col-{}", spec.id));
            let toggle_id = spec.id.to_string();
            let weak = cx.weak_entity();
            let required = spec.required;
            let mut row = div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(24.0))
                .px_2()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .when(!required, |row| {
                    row.cursor_pointer()
                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                });
            if required {
                row = row.child(checkbox_box(checked, theme));
            } else {
                row =
                    row.child(checkbox_box(checked, theme))
                        .on_click(move |_event, _window, cx| {
                            let _ = weak.update(cx, |app, cx| {
                                app.props_columns_toggle(&toggle_id, cx);
                            });
                        });
            }
            row = row
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(t!(spec.label_key).to_string()),
                )
                .when(required, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(t!("grid.props.column_required").to_string()),
                    )
                });
            list = list.child(row);
        }
        body.child(list)
    }
}

/// The bottom bar's search trigger (magnifier icon button) for an editable 属性 page.
pub(super) fn props_search_trigger(
    grid_id: u64,
    page: GridPropsPage,
    weak: WeakEntity<AppView>,
    theme: Theme,
) -> AnyElement {
    div()
        .id(ui::grid_element_id(b"psrc", grid_id, page as u32, 0))
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.0))
        .h(px(22.0))
        .rounded_sm()
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
        .tooltip(ui::text_tooltip(SharedString::from(
            t!("grid.props.search").to_string(),
        )))
        .on_click(move |_event, window, cx| {
            let _ = weak.update(cx, |app, cx| {
                app.toggle_props_search(grid_id, page, window, cx);
            });
        })
        .child(
            svg()
                .path("icons/search.svg")
                .w(px(13.0))
                .h(px(13.0))
                .flex_none()
                .text_color(rgb(theme.text_muted)),
        )
        .into_any_element()
}

/// The open bottom-bar search field (DBeaver's `ProgressPageControl.createSearchControls`) with
/// its close button.
pub(super) fn props_search_field(
    grid_id: u64,
    page: GridPropsPage,
    input: &Entity<TextInput>,
    weak: WeakEntity<AppView>,
    theme: Theme,
) -> AnyElement {
    let close_weak = weak;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_none()
        .child(div().w(px(170.0)).h(px(22.0)).child(input.clone()))
        .child(
            div()
                .id(ui::grid_element_id(b"pscl", grid_id, page as u32, 0))
                .flex()
                .items_center()
                .justify_center()
                .w(px(18.0))
                .h(px(22.0))
                .rounded_sm()
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                .on_click(move |_event, _window, cx| {
                    let _ = close_weak.update(cx, |app, cx| app.close_props_search(cx));
                })
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child("✕"),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_regex_matches_dbeaver_masks() {
        let exact = PropsPattern::compile("users").unwrap();
        assert!(exact.matches("USERS"));
        assert!(!exact.matches("users_old"));

        let mask = PropsPattern::compile("user*").unwrap();
        assert!(mask.matches("users"));
        assert!(mask.matches("USER_ACCOUNT"));
        assert!(!mask.matches("app_user"));

        let single = PropsPattern::compile("col_?").unwrap();
        assert!(single.matches("col_1"));
        assert!(!single.matches("col_12"));

        let percent = PropsPattern::compile("%tmp%").unwrap();
        assert!(percent.matches("my_tmp_table"));
        assert!(!percent.matches("plain"));
    }

    #[test]
    fn row_filter_combines_search_include_and_exclude() {
        let search = props_search_regex("name").unwrap();
        let filter = PropsFilter {
            enabled: true,
            include: vec!["n*".to_string()],
            exclude: vec!["*old".to_string()],
        };
        let row_filter = PropsRowFilter::new(Some(search), &filter);
        assert!(row_filter.matches("name"));
        assert!(row_filter.matches("name_new"));
        assert!(!row_filter.matches("name_old"));
        assert!(!row_filter.matches("other_name"));

        // Disabled filters keep include/exclude text but do not filter rows.
        let disabled = PropsFilter {
            enabled: false,
            include: filter.include.clone(),
            exclude: filter.exclude.clone(),
        };
        let row_filter = PropsRowFilter::new(None, &disabled);
        assert!(!row_filter.is_active());
        assert!(row_filter.matches("anything"));

        // Search patterns are DBeaver like-patterns (substring match).
        let search = props_search_regex("a*b").unwrap();
        assert!(search.is_match("xxa123bxx"));
    }

    #[test]
    fn pattern_list_parses_commas_semicolons_and_newlines() {
        assert_eq!(
            parse_props_patterns(" a*, b? ; ;\n c_ "),
            vec!["a*".to_string(), "b?".to_string(), "c_".to_string()]
        );
    }
}

//! The grid column header's funnel menu (DBeaver's `showColumnMenu`): the column's ordering, 按数值
//! 过滤 (the 值清单 popup), filters against the current cell's value and against a typed one, the
//! null checks, the column's own filter, the table's saved default filter, 移除所有过滤/排序 and
//! the 排序/过滤设置 dialog.
//!
//! The grid takes a [`ColumnMenuModel`] snapshot of the column when its funnel is clicked and owns
//! the actions the rows call; `AppView` draws the menu itself (like every context menu) and hosts
//! the two dialogs the menu opens.

use super::grid_value_filter::remove_column_conditions;
use super::widgets::MenuItemList;
use super::*;
use dbear_core::filter_is_effective;
use gpui_kit::component::Icon;
use gpui_kit::component::IconName;

/// One comparison the column menu offers: a small closed set rather than [`FilterOperator`],
/// because every row needs an SQL spelling for its label and the null checks take no value at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColumnFilter {
    Equal,
    NotEqual,
    Greater,
    Less,
    /// A substring match: the filter tree's `Contains`, which the drivers render as `LIKE '%v%'`.
    Like,
    IsNull,
    IsNotNull,
}

impl ColumnFilter {
    /// The filter tree's operator this comparison installs.
    fn operator(self) -> FilterOperator {
        match self {
            ColumnFilter::Equal => FilterOperator::Equal,
            ColumnFilter::NotEqual => FilterOperator::NotEqual,
            ColumnFilter::Greater => FilterOperator::GreaterThan,
            ColumnFilter::Less => FilterOperator::LessThan,
            ColumnFilter::Like => FilterOperator::Contains,
            ColumnFilter::IsNull => FilterOperator::IsNull,
            ColumnFilter::IsNotNull => FilterOperator::IsNotNull,
        }
    }

    /// How DBeaver spells the comparison in the row label.
    pub(super) fn sql(self) -> &'static str {
        match self {
            ColumnFilter::Equal => "=",
            ColumnFilter::NotEqual => "<>",
            ColumnFilter::Greater => ">",
            ColumnFilter::Less => "<",
            ColumnFilter::Like => "LIKE",
            ColumnFilter::IsNull => "IS NULL",
            ColumnFilter::IsNotNull => "IS NOT NULL",
        }
    }

    /// Whether the comparison is made against a value (the null checks are not).
    pub(super) fn needs_value(self) -> bool {
        !matches!(self, ColumnFilter::IsNull | ColumnFilter::IsNotNull)
    }
}

const ORDERED: [ColumnFilter; 4] = [
    ColumnFilter::Equal,
    ColumnFilter::NotEqual,
    ColumnFilter::Greater,
    ColumnFilter::Less,
];

/// The value comparisons a column's type offers, in DBeaver's order (`getDefaultOperators`): a
/// boolean only compares for equality, a number or a date also for order, and text additionally
/// with `LIKE`. The same set serves the 单元格的值 rows and the 自定义 rows.
pub(super) fn column_value_filters(data_type: &str) -> &'static [ColumnFilter] {
    match grid_column_alignment(data_type) {
        GridColumnAlign::Center => &[ColumnFilter::Equal, ColumnFilter::NotEqual],
        GridColumnAlign::Right => &ORDERED,
        GridColumnAlign::Left => &[
            ColumnFilter::Equal,
            ColumnFilter::NotEqual,
            ColumnFilter::Greater,
            ColumnFilter::Less,
            ColumnFilter::Like,
        ],
    }
}

/// The longest cell value a menu row shows, in characters (DBeaver shortens its labels too).
const LABEL_VALUE_CHARS: usize = 32;

/// One row's label, the way DBeaver writes it: `course_id = '113'` for the cell's value, the bare
/// `course_id = ..` for a row that asks for the value, and no value at all for a null check.
pub(super) fn column_filter_label(
    column: &str,
    filter: ColumnFilter,
    value: Option<&str>,
) -> String {
    if !filter.needs_value() {
        return format!("{column} {}", filter.sql());
    }
    match value {
        Some(value) => {
            let value = short_filter_value(value);
            if filter == ColumnFilter::Like {
                format!("{column} LIKE '%{value}%'")
            } else {
                format!("{column} {} '{value}'", filter.sql())
            }
        }
        None => format!("{column} {} ..", filter.sql()),
    }
}

/// The system clipboard's text when it holds a non-blank value, for the 剪贴板的值 filter rows.
fn clipboard_filter_value(cx: &App) -> Option<String> {
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// A cell value for a menu label: on one line, and cut with an ellipsis once it would crowd the row.
fn short_filter_value(value: &str) -> String {
    let mut text = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > LABEL_VALUE_CHARS {
        let head: String = text.chars().take(LABEL_VALUE_CHARS).collect();
        text = format!("{head}…");
    }
    text
}

/// The rule set with `column` ordered `descending`, following DBeaver's `toggleSortOrder`: a
/// column already in the `ORDER BY` flips in place (keeping its position among the keys), any
/// other is appended as the last key.
pub(super) fn sort_with(rules: &[SortRule], column: &str, descending: bool) -> Vec<SortRule> {
    let mut rules = rules.to_vec();
    match rules
        .iter()
        .position(|rule| rule.enabled && rule.column == column)
    {
        Some(index) => rules[index].descending = descending,
        None => {
            let mut rule = SortRule::new(column);
            rule.descending = descending;
            rules.push(rule);
        }
    }
    rules
}

/// The rule set with `column` no longer ordered; the other keys keep their places.
pub(super) fn sort_without(rules: &[SortRule], column: &str) -> Vec<SortRule> {
    rules
        .iter()
        .filter(|rule| !(rule.enabled && rule.column == column))
        .cloned()
        .collect()
}

/// `nodes` with every condition on `column` replaced by `filter` against `value`, joined with
/// `AND` like the 值清单 popup's condition. DBeaver keeps one constraint per column, so a new
/// comparison replaces the column's old one instead of piling up beside it.
pub(super) fn with_column_filter(
    nodes: &[FilterNode],
    column: &str,
    filter: ColumnFilter,
    value: &str,
) -> Vec<FilterNode> {
    let mut nodes = without_column_filters(nodes, column);
    let mut condition = FilterCondition::new(column);
    condition.operator = filter.operator();
    condition.value = value.to_string();
    nodes.push(FilterNode::Condition(condition));
    nodes
}

/// `nodes` with every condition on `column` removed (groups left empty disappear with it).
pub(super) fn without_column_filters(nodes: &[FilterNode], column: &str) -> Vec<FilterNode> {
    remove_column_conditions(nodes, column, &|_| true)
}

/// Whether an enabled condition anywhere in the tree tests `column`.
pub(super) fn column_has_filter(nodes: &[FilterNode], column: &str) -> bool {
    nodes.iter().any(|node| match node {
        FilterNode::Condition(condition) => condition.enabled && condition.column == column,
        FilterNode::Group(group) => group.enabled && column_has_filter(&group.children, column),
        FilterNode::Expression(_) => false,
    })
}

/// Format one sort column for the 排序字段 field, quoting names that contain whitespace, commas
/// or quote characters so the round trip through [`parse_order_by_text`] is lossless.
fn format_order_column(name: &str) -> String {
    let needs_quote = name.chars().any(|character| {
        character.is_whitespace() || matches!(character, ',' | '"' | '`' | '[' | ']')
    });
    if needs_quote {
        format!("\"{}\"", name.replace('"', "\"\""))
    } else {
        name.to_string()
    }
}

/// The 排序字段 field's text for `rules`: `title DESC, course_id` (ascending is left implicit).
pub(super) fn order_by_text(rules: &[SortRule]) -> String {
    rules
        .iter()
        .filter(|rule| rule.enabled && !rule.column.is_empty())
        .map(|rule| {
            let name = format_order_column(&rule.column);
            if rule.descending {
                format!("{name} DESC")
            } else {
                name
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Split the ordering field on top-level commas, keeping quoted identifiers (with doubled quote
/// escapes) intact.
fn split_order_entries(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        match quote {
            Some(close) => {
                if character == close {
                    if chars.peek().is_some_and(|(_, next)| *next == close) {
                        chars.next();
                    } else {
                        quote = None;
                    }
                }
            }
            None => match character {
                '"' | '`' => quote = Some(character),
                '[' => quote = Some(']'),
                ',' => {
                    parts.push(&text[start..index]);
                    start = index + character.len_utf8();
                }
                _ => {}
            },
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Parse one `column [ASC|DESC]` entry. Returns the unquoted column text and its direction.
fn parse_order_entry(entry: &str) -> Option<(String, bool)> {
    let trimmed = entry.trim();
    let (name, rest) = match trimmed.chars().next()? {
        open @ ('"' | '`' | '[') => {
            let close = if open == '[' { ']' } else { open };
            let mut name = String::new();
            let mut chars = trimmed[open.len_utf8()..].char_indices().peekable();
            let mut closed_at = None;
            while let Some((index, character)) = chars.next() {
                if character == close {
                    if chars.peek().is_some_and(|(_, next)| *next == close) {
                        chars.next();
                        name.push(close);
                    } else {
                        closed_at = Some(open.len_utf8() + index + character.len_utf8());
                        break;
                    }
                } else {
                    name.push(character);
                }
            }
            let end = closed_at?;
            let after = &trimmed[end..];
            if !after.is_empty() && !after.starts_with(char::is_whitespace) {
                return None;
            }
            (name, after.trim())
        }
        _ => {
            let split = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
            (
                trimmed[..split]
                    .trim_matches(|c: char| matches!(c, '"' | '`' | '[' | ']'))
                    .to_string(),
                trimmed[split..].trim(),
            )
        }
    };
    let mut words = rest.split_whitespace();
    let descending = match words.next() {
        None => false,
        Some(word) if word.eq_ignore_ascii_case("asc") => false,
        Some(word) if word.eq_ignore_ascii_case("desc") => true,
        Some(_) => return None,
    };
    if words.next().is_some() {
        return None;
    }
    Some((name, descending))
}

/// Parse the 排序/过滤设置 dialog's ordering field: comma-separated `column [ASC|DESC]`, each name
/// matched against `columns` ignoring case (and ignoring the identifier's quotes) so the rule
/// carries the column's own spelling. `Err` holds the first entry that is not a column of the
/// table or does not read as `column [ASC|DESC]`.
pub(super) fn parse_order_by_text(
    text: &str,
    columns: &[ColumnInfo],
) -> Result<Vec<SortRule>, String> {
    let mut rules: Vec<SortRule> = Vec::new();
    for part in split_order_entries(text) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, descending)) = parse_order_entry(part) else {
            return Err(part.to_string());
        };
        let Some(column) = columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(&name))
        else {
            return Err(part.to_string());
        };
        if rules.iter().any(|rule| rule.column == column.name) {
            return Err(part.to_string());
        }
        let mut rule = SortRule::new(column.name.clone());
        rule.descending = descending;
        rules.push(rule);
    }
    Ok(rules)
}

/// The column F11 / Ctrl+F11 act on: the selected cell's column, else the column whose menu was
/// opened last, else the first. A freshly loaded page selects its first cell by default, and that
/// default must not pull the menu away from the column whose rows (a filter, an ordering) just
/// reloaded the page. A click or a key move that lands on a cell explicitly clears the memory
/// instead (`GridView::grid_select_cell`).
pub(super) fn keyboard_menu_column(
    selection: Option<&CellSelection>,
    menu_column: Option<usize>,
) -> usize {
    selection
        .filter(|selection| !(selection.is_single_cell() && selection.active_cursor() == (0, 0)))
        .map(|selection| selection.active_cursor().1)
        .or(menu_column)
        .unwrap_or(0)
}

/// Everything the column menu shows about one column, read once when its funnel is clicked.
pub(super) struct ColumnMenuModel {
    pub column: String,
    /// The column's direction in the `ORDER BY` (`Some(true)`: descending); `None` when unsorted.
    pub sort: Option<bool>,
    /// The current row's value of the column as the cells display it. `None` (a NULL cell, or no
    /// rows to read) hides the 单元格的值 rows.
    pub cell_value: Option<String>,
    /// The system clipboard's text, trimmed, when it holds one; hides the 剪贴板的值 rows when
    /// `None`.
    pub clipboard_value: Option<String>,
    /// The value comparisons the column's type offers, for every value section.
    pub filters: Vec<ColumnFilter>,
    /// The column may be NULL, so the menu offers the `IS NULL` / `IS NOT NULL` rows.
    pub nullable: bool,
    /// The column carries a filter of its own, so its 删除过滤器 row is shown.
    pub filtered: bool,
}

impl GridView {
    pub(super) fn column_menu_model(
        &self,
        index: usize,
        clipboard_value: Option<String>,
    ) -> Option<ColumnMenuModel> {
        let column = self.state.columns.get(index)?;
        Some(ColumnMenuModel {
            column: column.name.clone(),
            sort: self.column_sort_direction(&column.name),
            cell_value: self.current_cell_text(index),
            clipboard_value,
            filters: column_value_filters(&column.data_type).to_vec(),
            nullable: column.nullable,
            filtered: self.column_has_filter(&column.name),
        })
    }

    /// The current row's value of the display column `index`, as the cells show it: the selected
    /// row's, or the first row's when no cell is selected. `None` for a NULL cell or no rows.
    pub(super) fn current_cell_text(&self, index: usize) -> Option<String> {
        let row = self
            .state
            .selection
            .as_ref()
            .map(|selection| selection.active_cursor().0)
            .unwrap_or(0);
        if let Some(staged) = self.staged_value(row, index) {
            return staged.clone();
        }
        match self.row_at(row)? {
            GridRow::Data(data) => match self
                .state
                .rows
                .get(data)?
                .get(self.state.source_col(index))?
            {
                CellValue::Null => None,
                value => Some(value.as_display().to_string()),
            },
            GridRow::Insert(_) | GridRow::ComplexChild { .. } => None,
        }
    }

    /// [`Self::current_cell_text`] by column name (the 过滤值 prompt knows only the name).
    pub(super) fn current_cell_text_of(&self, column: &str) -> Option<String> {
        let index = self
            .state
            .columns
            .iter()
            .position(|candidate| candidate.name == column)?;
        self.current_cell_text(index)
    }

    /// The column's direction in the `ORDER BY`, when it is ordered.
    pub(super) fn column_sort_direction(&self, column: &str) -> Option<bool> {
        self.state
            .sort_rules
            .iter()
            .find(|rule| rule.enabled && rule.column == column)
            .map(|rule| rule.descending)
    }

    /// Whether the column carries a filter of its own.
    pub(super) fn column_has_filter(&self, column: &str) -> bool {
        column_has_filter(&self.state.filters, column)
    }

    /// Whether any filter (a structured condition or the filter bar's expression) or any ordering
    /// is applied to the grid.
    pub(super) fn has_any_filter_or_sort(&self) -> bool {
        !self.state.sort_columns().is_empty()
            || !self.state.filter_expression.trim().is_empty()
            || filter_is_effective(&self.state.filters)
    }

    /// Open the column menu for the header cell at `index`, at the pointer that clicked its
    /// funnel (DBeaver's `showColumnMenu`). `AppView` draws the menu.
    pub(super) fn open_column_menu(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if index >= self.state.visible_columns {
            return;
        }
        self.column_menu_index = Some(index);
        // A click on the funnel stops mouse-up propagation, so clear any press the header drag
        // listener may have recorded before the release could reach the grid.
        self.column_header_drag = None;
        if self.cell_editor.is_some() {
            self.finish_cell_editor(cx);
        }
        self.selecting_cells = false;
        window.focus(&self.focus, cx);
        let grid_id = self.state.id;
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.context_menu = Some(ContextMenu {
                    target: ContextTarget::GridColumnMenu {
                        grid_id,
                        column: index,
                    },
                    position,
                });
                cx.notify();
            });
        }
        cx.notify();
    }

    /// F11 (DBeaver's filter menu): the selected column's menu, opening under its header cell.
    pub(super) fn open_column_menu_for_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(index) = self.menu_column() else {
            return;
        };
        let pane = *self.grid_pane_bounds.borrow();
        let position = self
            .value_filter_anchors
            .borrow()
            .get(&index)
            .map(|rect| Point::new(rect.left(), rect.bottom()))
            .unwrap_or_else(|| {
                Point::new(
                    pane.left() + px(8.0),
                    pane.top() + px(GRID_TOOLBAR_HEIGHT + self.header_height(cx) + 2.0),
                )
            });
        self.open_column_menu(index, position, window, cx);
    }

    /// Ctrl+F11 (DBeaver's Filter by value): the selected column's 值清单 popup.
    pub(super) fn open_value_filter_for_selection(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(index) = self.menu_column() {
            self.toggle_value_filter(index, cx);
        }
    }

    /// The column the keyboard commands act on (see [`keyboard_menu_column`]), clamped to the
    /// grid's columns. `None` for a grid with no filterable column (a query result, a key's
    /// detail grid, ...).
    fn menu_column(&self) -> Option<usize> {
        if self.state.sql.is_some() || self.state.key_status.is_some() {
            return None;
        }
        self.state.visible_columns.checked_sub(1).map(|last| {
            keyboard_menu_column(self.state.selection.as_ref(), self.column_menu_index).min(last)
        })
    }

    /// Order `column` `descending`, or drop it from the `ORDER BY` (`None`), the way the menu's
    /// Order by rows do (see [`sort_with`]); the first page is reloaded.
    pub(super) fn set_column_sort(
        &mut self,
        column: &str,
        descending: Option<bool>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state.sql.is_some() {
            return;
        }
        let rules = match descending {
            Some(descending) => sort_with(&self.state.sort_rules, column, descending),
            None => sort_without(&self.state.sort_rules, column),
        };
        self.apply_sort_rules(rules, cx);
    }

    /// Filter `column` with `filter` against `value` (see [`with_column_filter`]).
    pub(super) fn apply_column_filter(
        &mut self,
        column: &str,
        filter: ColumnFilter,
        value: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state.sql.is_some() || self.state.key_status.is_some() {
            return;
        }
        let current = self.state.effective_filter_nodes();
        let nodes = with_column_filter(&current, column, filter, value);
        self.apply_filter_nodes(nodes, cx);
    }

    /// 删除过滤器: drop every condition on the column; the other columns keep theirs.
    pub(super) fn clear_column_filter(&mut self, column: &str, cx: &mut Context<'_, Self>) {
        let current = self.state.effective_filter_nodes();
        let nodes = without_column_filters(&current, column);
        self.apply_filter_nodes(nodes, cx);
    }

    /// 移除所有过滤/排序: drop every filter (the structured conditions and the filter bar's
    /// expression) and the whole `ORDER BY`, then reload the first page.
    pub(super) fn clear_all_filters_and_sorts(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.sql.is_some()
            || self.state.key_status.is_some()
            || !self.has_any_filter_or_sort()
        {
            return;
        }
        if self.guard_pending(GridNav::ClearFilters, cx) {
            return;
        }
        self.clear_all_filters_and_sorts_now(cx);
    }

    pub(super) fn clear_all_filters_and_sorts_now(&mut self, cx: &mut Context<'_, Self>) {
        self.state.filters.clear();
        self.state.sort_rules.clear();
        self.state.filter_expression.clear();
        self.sync_filter_expression_input(cx);
        self.state.page_index = 0;
        self.load_page(cx);
    }

    /// The 排序/过滤设置 dialog's two fields, filled from what the grid applies now: the `WHERE`
    /// in the engine's own SQL (the same concrete text the filter bar shows) and the ordering as
    /// `title DESC, course_id`.
    pub(super) fn filter_settings_text(&self) -> (String, String) {
        (
            self.state.filter_bar_text(),
            order_by_text(&self.state.sort_rules),
        )
    }

    /// Parse the dialog's ordering field against the table's columns (see [`parse_order_by_text`]).
    pub(super) fn parse_order_by(&self, text: &str) -> Result<Vec<SortRule>, String> {
        parse_order_by_text(text, &self.state.all_columns)
    }

    /// 自定义过滤: install the dialog's fields — the `WHERE` text becomes the filter bar's
    /// expression (replacing the structured conditions, exactly as typing it there would) and the
    /// ordering replaces the `ORDER BY` — and reload the first page.
    pub(super) fn apply_filter_settings(
        &mut self,
        expression: String,
        rules: Vec<SortRule>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state.sql.is_some() || self.state.key_status.is_some() {
            return;
        }
        let expression = expression.trim().to_string();
        if expression == self.state.filter_expression && rules == self.state.sort_rules {
            return;
        }
        if self.guard_pending(
            GridNav::CustomFilter {
                expression: expression.clone(),
                rules: rules.clone(),
            },
            cx,
        ) {
            return;
        }
        self.apply_filter_settings_now(expression, rules, cx);
    }

    pub(super) fn apply_filter_settings_now(
        &mut self,
        expression: String,
        rules: Vec<SortRule>,
        cx: &mut Context<'_, Self>,
    ) {
        self.state.filter_expression = expression;
        self.state.filters.clear();
        self.sync_filter_expression_input(cx);
        self.state.sort_rules = rules;
        self.state.page_index = 0;
        self.load_page(cx);
    }
}

/// Which dialog field one of the column menu's text fields edits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterField {
    /// The 过滤值 prompt's value.
    Value,
    /// The 排序/过滤设置 dialog's `WHERE`.
    Where,
    /// The 排序/过滤设置 dialog's ordering.
    OrderBy,
}

impl AppView {
    pub(super) fn find_grid(&self, grid_id: u64, cx: &App) -> Option<Entity<GridView>> {
        self.grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
    }

    /// The settings key of a grid's saved default filter: a table grid only. A query result or a
    /// key's detail grid has no table to remember a filter for.
    fn grid_default_filter_key(&self, grid_id: u64, cx: &App) -> Option<String> {
        let grid = self.find_grid(grid_id, cx)?;
        let state = &grid.read(cx).state;
        (state.sql.is_none() && state.key_status.is_none() && !state.connection_id.is_empty())
            .then(|| field_layout_key(&state.connection_id, &state.database, &state.table))
    }

    /// Whether the table keeps a saved default filter (the 重置默认过滤器 row is only shown then).
    pub(super) fn grid_has_saved_filter(&self, grid_id: u64, cx: &App) -> bool {
        self.grid_default_filter_key(grid_id, cx)
            .is_some_and(|key| self.grid_saved_filters.contains_key(&key))
    }

    /// 保存过滤设置 (DBeaver's Save as default filter): remember the grid's filters and ordering as
    /// the table's default, reapplied whenever the table is opened.
    pub(super) fn save_grid_default_filter(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(key) = self.grid_default_filter_key(grid_id, cx) else {
            return;
        };
        let Some(grid) = self.find_grid(grid_id, cx) else {
            return;
        };
        let saved = {
            let state = &grid.read(cx).state;
            GridSavedFilter {
                filters: state.filters.clone(),
                filter_expression: state.filter_expression.clone(),
                sort_columns: state.sort_columns(),
            }
        };
        // Nothing to reapply is no default at all: saving an unfiltered grid forgets the old one.
        if saved.is_empty() {
            self.grid_saved_filters.remove(&key);
        } else {
            self.grid_saved_filters.insert(key, saved);
        }
        self.schedule_settings_save(cx);
        self.toast(ToastKind::Success, t!("grid.column_menu.default_saved"), cx);
    }

    /// 重置默认过滤器: forget the table's saved default. The grid keeps showing what it shows.
    pub(super) fn reset_grid_default_filter(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(key) = self.grid_default_filter_key(grid_id, cx) else {
            return;
        };
        if self.grid_saved_filters.remove(&key).is_some() {
            self.schedule_settings_save(cx);
            self.toast(ToastKind::Info, t!("grid.column_menu.default_reset"), cx);
        }
    }

    /// A column-menu row's handler: run `action` on `grid` once the menu's own update is over. A
    /// grid action may come back to `AppView` for the unsaved-changes confirmation, and re-entering
    /// an entity that is still being updated aborts the app.
    pub(super) fn grid_menu_action(
        grid: &Entity<GridView>,
        action: impl Fn(&mut GridView, &mut Context<'_, GridView>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let action = Rc::new(action);
        let grid = grid.clone();
        move |_event, window, cx| {
            let action = action.clone();
            let grid = grid.clone();
            window.defer(cx, move |_window, cx| {
                let _ = grid.update(cx, |grid, cx| action(grid, cx));
            });
        }
    }

    /// The column funnel menu's items, in DBeaver's order: the ordering, 按数值过滤, the
    /// cell-value / 自定义 / 剪贴板 value rows, the null checks, the column's own filter, the
    /// saved default filter, the whole-grid actions and the settings dialog.
    pub(super) fn grid_column_menu_items(
        &self,
        grid_id: u64,
        column: usize,
        cx: &mut Context<'_, Self>,
    ) -> MenuItemList {
        let Some(grid) = self.find_grid(grid_id, cx) else {
            return MenuItemList::new();
        };
        let clipboard = clipboard_filter_value(cx);
        let Some(model) = grid.read(cx).column_menu_model(column, clipboard) else {
            return MenuItemList::new();
        };
        let name = model.column.clone();

        let mut items = MenuItemList::new()
            .child(self.column_menu_sort_item(&grid, &name, false, cx))
            .child(self.column_menu_sort_item(&grid, &name, true, cx));
        if model.sort.is_some() {
            let column = name.clone();
            items = items.child(self.context_item(
                "grid-column-unsort",
                t!("grid.column_menu.unsort", column = name).to_string(),
                Self::grid_menu_action(&grid, move |grid, cx| {
                    grid.set_column_sort(&column, None, cx)
                }),
            ));
        }
        items = items.child(PopupMenuItem::separator());
        for item in self.grid_filter_menu_items(grid_id, Some(column), &grid, cx) {
            items = items.child(item);
        }
        items
    }

    /// The filter rows DBeaver's F11 filter menu shows for a column (and the grid right-click
    /// menu's 筛选 submenu): 按数值过滤, the Cell value / Custom / Clipboard comparisons, the null
    /// checks, the column's own filter reset, the saved default filter, 移除所有过滤/排序 and the
    /// 自定义过滤 dialog. `column` is `None` when the menu was opened away from any column; the
    /// whole-grid rows still show then.
    pub(super) fn grid_filter_menu_items(
        &self,
        grid_id: u64,
        column: Option<usize>,
        grid: &Entity<GridView>,
        cx: &mut Context<'_, Self>,
    ) -> MenuItemList {
        let mut items = MenuItemList::new();
        let model = column.and_then(|column| {
            let clipboard = clipboard_filter_value(cx);
            grid.read(cx).column_menu_model(column, clipboard)
        });
        if let (Some(column), Some(model)) = (column, model.as_ref()) {
            let name = model.column.clone();
            let values_grid = grid.clone();
            items = items.child(self.context_item_shortcut(
                "grid-column-values",
                t!("grid.column_menu.filter_by_value").to_string(),
                self.command_shortcut_label("grid.filter_by_value", cx.platform_info().os),
                move |_event, window: &mut Window, cx: &mut App| {
                    // Opened once the menu is gone, so the popup's backdrop is the topmost layer.
                    let grid = values_grid.clone();
                    window.defer(cx, move |_window, cx| {
                        grid.update(cx, |grid, cx| grid.toggle_value_filter(column, cx));
                    });
                },
            ));

            if let Some(value) = model.cell_value.as_deref() {
                items = items.child(PopupMenuItem::label(
                    t!("grid.column_menu.cell_value").to_string(),
                ));
                for filter in model.filters.iter().copied() {
                    let column = name.clone();
                    let value = value.to_string();
                    items = items.child(self.context_item(
                        "grid-column-cell-filter",
                        column_filter_label(&name, filter, Some(value.as_str())),
                        Self::grid_menu_action(grid, move |grid, cx| {
                            grid.apply_column_filter(&column, filter, &value, cx)
                        }),
                    ));
                }
            }
            items = items.child(PopupMenuItem::label(
                t!("grid.column_menu.custom").to_string(),
            ));
            for filter in model.filters.iter().copied() {
                let column = name.clone();
                items = items.child(self.context_item(
                    "grid-column-custom-filter",
                    column_filter_label(&name, filter, None),
                    cx.listener(move |this, _event, _window, cx| {
                        this.context_menu = None;
                        this.open_grid_filter_value_dialog(grid_id, column.clone(), filter, cx);
                    }),
                ));
            }
            if let Some(value) = model.clipboard_value.as_deref() {
                items = items.child(PopupMenuItem::label(
                    t!("grid.column_menu.clipboard_value").to_string(),
                ));
                for filter in model.filters.iter().copied() {
                    let column = name.clone();
                    let value = value.to_string();
                    items = items.child(self.context_item(
                        "grid-column-clipboard-filter",
                        column_filter_label(&name, filter, Some(value.as_str())),
                        Self::grid_menu_action(grid, move |grid, cx| {
                            grid.apply_column_filter(&column, filter, &value, cx)
                        }),
                    ));
                }
            }
            if model.nullable {
                for filter in [ColumnFilter::IsNull, ColumnFilter::IsNotNull] {
                    let column = name.clone();
                    items = items.child(self.context_item(
                        "grid-column-null-filter",
                        column_filter_label(&name, filter, None),
                        Self::grid_menu_action(grid, move |grid, cx| {
                            grid.apply_column_filter(&column, filter, "", cx)
                        }),
                    ));
                }
            }
            if model.filtered {
                let column = name.clone();
                items = items
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "grid-column-clear-filter",
                        t!("grid.column_menu.remove_column_filter", column = name).to_string(),
                        Self::grid_menu_action(grid, move |grid, cx| {
                            grid.clear_column_filter(&column, cx)
                        }),
                    ));
            }
        }

        let anything_to_remove = grid.read(cx).has_any_filter_or_sort();
        if model.is_some() {
            items = items.child(PopupMenuItem::separator());
        }
        items = items.child(self.context_item_icon(
            "grid-column-save-filter",
            t!("grid.column_menu.save_default").to_string(),
            "icons/save.svg",
            cx.listener(move |this, _event, _window, cx| {
                this.context_menu = None;
                this.save_grid_default_filter(grid_id, cx);
            }),
        ));
        if self.grid_has_saved_filter(grid_id, cx) {
            items = items.child(self.context_item_icon(
                "grid-column-reset-filter",
                t!("grid.column_menu.reset_default").to_string(),
                "icons/restore.svg",
                cx.listener(move |this, _event, _window, cx| {
                    this.context_menu = None;
                    this.reset_grid_default_filter(grid_id, cx);
                }),
            ));
        }
        let remove_label = t!("grid.column_menu.remove_all").to_string();
        items = items.child(if anything_to_remove {
            self.context_item_icon(
                "grid-column-clear-all",
                remove_label,
                "icons/cross.svg",
                Self::grid_menu_action(grid, |grid, cx| grid.clear_all_filters_and_sorts(cx)),
            )
        } else {
            self.context_item_icon_disabled(
                "grid-column-clear-all",
                remove_label,
                "icons/cross.svg",
            )
        });

        items
            .child(PopupMenuItem::separator())
            .child(self.context_item_icon(
                "grid-column-customize",
                t!("grid.column_menu.customize").to_string(),
                "icons/text.svg",
                cx.listener(move |this, _event, _window, cx| {
                    this.context_menu = None;
                    this.open_grid_filter_settings_dialog(grid_id, cx);
                }),
            ))
    }

    /// One of the menu's two Order by rows: an arrow icon on the left and, while the column is
    /// ordered that way, a check mark on the right (the kit's own check would replace the icon).
    pub(super) fn column_menu_sort_item(
        &self,
        grid: &Entity<GridView>,
        column: &str,
        descending: bool,
        cx: &App,
    ) -> PopupMenuItem {
        let label = if descending {
            t!("grid.column_menu.order_desc", column = column)
        } else {
            t!("grid.column_menu.order_asc", column = column)
        }
        .to_string();
        let active = grid.read(cx).column_sort_direction(column) == Some(descending);
        let accent = self.theme.primary;
        let column = column.to_string();
        PopupMenuItem::element(move |_, _| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(label.clone()),
                )
                .when(active, |row| {
                    row.child(Icon::new(IconName::Check).xsmall().text_color(rgb(accent)))
                })
        })
        .icon(Icon::default().path(if descending {
            "icons/arrow-down.svg"
        } else {
            "icons/arrow-up.svg"
        }))
        .on_click(Self::grid_menu_action(grid, move |grid, cx| {
            grid.set_column_sort(&column, Some(descending), cx)
        }))
    }

    /// Open the 过滤值 prompt for a 自定义 row, pre-filled with the cell's current value (DBeaver's
    /// FilterValueEditDialog starts from it too).
    pub(super) fn open_grid_filter_value_dialog(
        &mut self,
        grid_id: u64,
        column: String,
        filter: ColumnFilter,
        cx: &mut Context<'_, Self>,
    ) {
        let initial = self
            .find_grid(grid_id, cx)
            .and_then(|grid| grid.read(cx).current_cell_text_of(&column))
            .unwrap_or_default();
        let input = make_filter_dialog_input(
            self.theme,
            initial.clone(),
            false,
            FilterField::Value,
            &cx.weak_entity(),
            cx,
        );
        self.grid_filter_value_dialog = Some(GridFilterValueDialog {
            grid_id,
            column,
            filter,
            value: initial,
            input,
        });
        cx.notify();
    }

    pub(super) fn cancel_grid_filter_value(&mut self, cx: &mut Context<'_, Self>) {
        if self.grid_filter_value_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    /// 确定: filter the column with the typed value. A blank value filters nothing, so it only
    /// closes the prompt.
    pub(super) fn submit_grid_filter_value(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grid_filter_value_dialog.take() else {
            return;
        };
        self.dialog_focus_done = false;
        let value = dialog.value.trim().to_string();
        if !value.is_empty()
            && let Some(grid) = self.find_grid(dialog.grid_id, cx)
        {
            let column = dialog.column;
            let filter = dialog.filter;
            // The prompt's buttons run inside an `AppView` update; the grid's action may come back
            // for the unsaved-changes confirmation, so it runs after this update.
            cx.defer(move |cx| {
                let _ = grid.update(cx, |grid, cx| {
                    grid.apply_column_filter(&column, filter, &value, cx)
                });
            });
        }
        cx.notify();
    }

    /// Open the 排序/过滤设置 dialog (DBeaver's Customize filters) with the grid's current `WHERE`
    /// and ordering.
    pub(super) fn open_grid_filter_settings_dialog(
        &mut self,
        grid_id: u64,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(grid) = self.find_grid(grid_id, cx) else {
            return;
        };
        let (where_text, order_by) = grid.read(cx).filter_settings_text();
        let weak = cx.weak_entity();
        let where_input = make_filter_dialog_input(
            self.theme,
            where_text.clone(),
            true,
            FilterField::Where,
            &weak,
            cx,
        );
        let order_input = make_filter_dialog_input(
            self.theme,
            order_by.clone(),
            false,
            FilterField::OrderBy,
            &weak,
            cx,
        );
        self.grid_filter_settings_dialog = Some(GridFilterSettingsDialog {
            grid_id,
            where_text,
            order_by,
            where_input,
            order_input,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn cancel_grid_filter_settings(&mut self, cx: &mut Context<'_, Self>) {
        if self.grid_filter_settings_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    /// 确定: the ordering must name columns of the table; then both fields are applied.
    pub(super) fn submit_grid_filter_settings(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.grid_filter_settings_dialog.as_ref() else {
            return false;
        };
        let Some(grid) = self.find_grid(dialog.grid_id, cx) else {
            self.cancel_grid_filter_settings(cx);
            return false;
        };
        let where_text = dialog.where_text.clone();
        let order_by = dialog.order_by.clone();
        let rules = match grid.read(cx).parse_order_by(&order_by) {
            Ok(rules) => rules,
            Err(bad) => {
                if let Some(dialog) = self.grid_filter_settings_dialog.as_mut() {
                    dialog.error =
                        Some(t!("grid.column_menu.settings_bad_order", part = bad).to_string());
                }
                cx.notify();
                return false;
            }
        };
        self.grid_filter_settings_dialog = None;
        self.dialog_focus_done = false;
        cx.defer(move |cx| {
            let _ = grid.update(cx, |grid, cx| {
                grid.apply_filter_settings(where_text, rules, cx)
            });
        });
        cx.notify();
        true
    }

    /// The 过滤值 prompt's body: the comparison being completed, and the value field.
    pub(super) fn grid_filter_value_body(&self, _cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.grid_filter_value_dialog.as_ref() else {
            return div().into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(column_filter_label(&dialog.column, dialog.filter, None)),
            )
            .child(div().w_full().h(px(26.0)).child(dialog.input.clone()))
            .into_any_element()
    }

    /// The 排序/过滤设置 dialog's body: the two labeled fields, the syntax hint and the error.
    pub(super) fn grid_filter_settings_body(&self, _cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.grid_filter_settings_dialog.as_ref() else {
            return div().into_any_element();
        };
        let field_label = |text: String| {
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .child(text)
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(field_label(
                t!("grid.column_menu.settings_where").to_string(),
            ))
            .child(
                div()
                    .w_full()
                    .h(px(120.0))
                    .child(dialog.where_input.clone()),
            )
            .child(field_label(
                t!("grid.column_menu.settings_order_by").to_string(),
            ))
            .child(div().w_full().h(px(26.0)).child(dialog.order_input.clone()))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.column_menu.settings_hint").to_string()),
            );
        if let Some(error) = dialog.error.as_ref() {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }
        body.into_any_element()
    }

    /// The prompt (or dialog) a field belongs to lost focus to its 取消: close that one.
    fn cancel_filter_dialog_of(&mut self, field: FilterField, cx: &mut Context<'_, Self>) {
        if field == FilterField::Value {
            self.cancel_grid_filter_value(cx);
        } else {
            self.cancel_grid_filter_settings(cx);
        }
    }
}

/// A text field of the column menu's dialogs. `multi_line` is the settings dialog's `WHERE` editor
/// (Enter is a line break there, so only the single-line fields submit on Enter).
fn make_filter_dialog_input(
    theme: Theme,
    initial: String,
    multi_line: bool,
    field: FilterField,
    app: &WeakEntity<AppView>,
    cx: &mut Context<'_, AppView>,
) -> Entity<TextInput> {
    let change = app.clone();
    let submit = app.clone();
    let cancel = app.clone();
    cx.new(move |cx| {
        let mut input = TextInput::new(
            theme,
            initial,
            TextInputOptions {
                multiline: multi_line,
                text_size: Some(12.0),
                size: Some(gpui_kit::component::Size::XSmall),
                ..Default::default()
            },
            cx,
        )
        .on_change(Rc::new(move |text, _window, cx| {
            let _ = change.update(cx, |app, cx| {
                let updated = match field {
                    FilterField::Value => app
                        .grid_filter_value_dialog
                        .as_mut()
                        .map(|dialog| dialog.value = text.to_string()),
                    FilterField::Where => app
                        .grid_filter_settings_dialog
                        .as_mut()
                        .map(|dialog| dialog.where_text = text.to_string()),
                    FilterField::OrderBy => {
                        app.grid_filter_settings_dialog.as_mut().map(|dialog| {
                            dialog.order_by = text.to_string();
                            dialog.error = None;
                        })
                    }
                };
                updated.is_some().then(|| cx.notify());
            });
        }))
        .on_cancel(Rc::new(move |_window, cx| {
            let _ = cancel.update(cx, |app, cx| app.cancel_filter_dialog_of(field, cx));
        }));
        if !multi_line {
            input = input.on_submit(Rc::new(move |_window, cx| {
                let _ = submit.update(cx, |app, cx| match field {
                    FilterField::Value => app.submit_grid_filter_value(cx),
                    FilterField::OrderBy => {
                        app.submit_grid_filter_settings(cx);
                    }
                    FilterField::Where => {}
                });
            }));
        }
        input
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(column: &str, descending: bool) -> SortRule {
        let mut rule = SortRule::new(column);
        rule.descending = descending;
        rule
    }

    fn condition(column: &str, operator: FilterOperator, value: &str) -> FilterNode {
        let mut item = FilterCondition::new(column);
        item.operator = operator;
        item.value = value.to_string();
        FilterNode::Condition(item)
    }

    fn columns(names: &[&str]) -> Vec<ColumnInfo> {
        names
            .iter()
            .map(|name| ColumnInfo {
                name: name.to_string(),
                data_type: "text".to_string(),
                nullable: true,
                primary_key: false,
                auto_increment: false,
                generated: false,
                comment: String::new(),
                complex: None,
            })
            .collect()
    }

    #[test]
    fn value_comparisons_follow_the_column_type() {
        use ColumnFilter::*;
        assert_eq!(column_value_filters("boolean"), &[Equal, NotEqual]);
        assert_eq!(
            column_value_filters("integer"),
            &[Equal, NotEqual, Greater, Less]
        );
        assert_eq!(
            column_value_filters("timestamp with time zone"),
            &[Equal, NotEqual, Greater, Less]
        );
        assert_eq!(
            column_value_filters("character varying(50)"),
            &[Equal, NotEqual, Greater, Less, Like]
        );
    }

    #[test]
    fn labels_quote_the_cell_value_and_leave_the_custom_row_bare() {
        assert_eq!(
            column_filter_label("course_id", ColumnFilter::Equal, Some("113")),
            "course_id = '113'"
        );
        assert_eq!(
            column_filter_label("course_id", ColumnFilter::NotEqual, None),
            "course_id <> .."
        );
        // `Contains` matches a substring, so the label shows the pattern the driver renders.
        assert_eq!(
            column_filter_label("title", ColumnFilter::Like, Some("db")),
            "title LIKE '%db%'"
        );
        assert_eq!(
            column_filter_label("course_id", ColumnFilter::IsNull, None),
            "course_id IS NULL"
        );
    }

    #[test]
    fn a_long_cell_value_is_shortened_on_one_line() {
        let long = "第一行\n第二行\t\twith   spaces";
        assert_eq!(short_filter_value(long), "第一行 第二行 with spaces");
        let crowded = "x".repeat(40);
        let shortened = short_filter_value(&crowded);
        assert_eq!(shortened.chars().count(), LABEL_VALUE_CHARS + 1);
        assert!(shortened.ends_with('…'));
    }

    #[test]
    fn ordering_flips_in_place_or_appends() {
        let rules = vec![rule("title", false), rule("id", true)];
        // A column already ordered keeps its position among the keys.
        assert_eq!(
            sort_with(&rules, "id", false),
            vec![rule("title", false), rule("id", false)]
        );
        // Any other becomes the last key.
        assert_eq!(
            sort_with(&rules, "score", true),
            vec![rule("title", false), rule("id", true), rule("score", true)]
        );
        assert_eq!(sort_without(&rules, "title"), vec![rule("id", true)]);
        assert_eq!(sort_without(&rules, "nope"), rules);
        assert_eq!(order_by_text(&rules), "title, id DESC");
    }

    #[test]
    fn a_new_comparison_replaces_the_column_s_old_one() {
        let nodes = vec![
            condition("a", FilterOperator::Equal, "1"),
            condition("b", FilterOperator::InList, "x, y"),
            condition("a", FilterOperator::GreaterThan, "5"),
        ];
        let replaced = with_column_filter(&nodes, "a", ColumnFilter::Less, "9");
        assert_eq!(replaced.len(), 2);
        assert_eq!(replaced[0], condition("b", FilterOperator::InList, "x, y"));
        assert_eq!(replaced[1], condition("a", FilterOperator::LessThan, "9"));
        assert!(!column_has_filter(&replaced, "c"));
        assert!(column_has_filter(&replaced, "b"));
        // The null checks carry no value, and removing the column leaves the others.
        let nulled = with_column_filter(&nodes, "c", ColumnFilter::IsNull, "");
        assert_eq!(nulled.len(), 4);
        assert!(column_has_filter(&nulled, "c"));
        let cleared = without_column_filters(&nulled, "a");
        assert_eq!(cleared.len(), 2);
        assert_eq!(cleared[0], condition("b", FilterOperator::InList, "x, y"));
    }

    #[test]
    fn the_order_by_field_parses_and_names_a_bad_entry() {
        let table = columns(&["id", "Title", "course_id"]);
        assert_eq!(
            parse_order_by_text("title desc, ID", &table),
            Ok(vec![rule("Title", true), rule("id", false)])
        );
        assert_eq!(
            parse_order_by_text(" `course_id` ASC ", &table),
            Ok(vec![rule("course_id", false)])
        );
        assert_eq!(parse_order_by_text("", &table), Ok(Vec::new()));
        assert_eq!(
            parse_order_by_text("title, nope", &table),
            Err("nope".to_string())
        );
        // A second direction word or the same column twice does not read as an ordering.
        assert_eq!(
            parse_order_by_text("id ASC DESC", &table),
            Err("id ASC DESC".to_string())
        );
        assert_eq!(parse_order_by_text("id, ID", &table), Err("ID".to_string()));
    }

    #[test]
    fn the_order_by_field_round_trips_quoted_column_names() {
        let table = columns(&["Unit Price", "a,b", "id"]);
        let rules = vec![rule("Unit Price", false), rule("a,b", true)];
        let text = order_by_text(&rules);
        assert_eq!(text, "\"Unit Price\", \"a,b\" DESC");
        assert_eq!(parse_order_by_text(&text, &table), Ok(rules));
        assert_eq!(
            parse_order_by_text("\"Unit Price\" DESC", &table),
            Ok(vec![rule("Unit Price", true)])
        );
    }

    #[test]
    fn f11_keeps_the_menu_column_across_a_reload_until_a_cell_is_selected() {
        // No selection, or the first cell a freshly loaded page selects by default.
        assert_eq!(keyboard_menu_column(None, Some(2)), 2);
        assert_eq!(
            keyboard_menu_column(Some(&CellSelection::new(0, 0)), Some(2)),
            2
        );
        assert_eq!(
            keyboard_menu_column(Some(&CellSelection::new(0, 0)), None),
            0
        );
        // A selected cell wins, in the first column too.
        assert_eq!(
            keyboard_menu_column(Some(&CellSelection::new(3, 0)), Some(2)),
            0
        );
        assert_eq!(
            keyboard_menu_column(Some(&CellSelection::new(0, 4)), Some(2)),
            4
        );
        // A range (a clicked column header) is an explicit selection as well.
        assert_eq!(
            keyboard_menu_column(Some(&CellSelection::single((7, 1), (0, 1))), Some(2)),
            1
        );
    }
}

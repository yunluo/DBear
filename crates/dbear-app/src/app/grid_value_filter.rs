//! The grid's 值清单 filter popup (DBeaver's Filter by value): opened from its column menu row or
//! Ctrl+F11, it lists the distinct values the grid currently holds for the column — plus whatever
//! values an existing `IN` filter on the same column already keeps, so the user can un-check them —
//! with a search box over the list. 确定 translates the checked values into a server-side
//! `column IN (...)` condition (the engine quotes them, exactly like the filter builder's IN row);
//! 清除过滤 drops that column's list conditions. The popup is transient chrome like the 字段筛选
//! panel: the grid keeps no popup state across a close.

use super::*;

/// One row of the 值清单 popup: a real cell value or SQL `NULL`. Keeping `NULL` apart from the
/// text value `"NULL"` stops a literal string from being rewritten into an `IS NULL` test.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum ValueFilterItem {
    Null,
    Value(String),
}

impl ValueFilterItem {
    pub(super) fn display(&self) -> &str {
        match self {
            ValueFilterItem::Null => "NULL",
            ValueFilterItem::Value(value) => value.as_str(),
        }
    }

    pub(super) fn from_cell(cell: &CellValue) -> Self {
        match cell {
            CellValue::Null => ValueFilterItem::Null,
            _ => ValueFilterItem::Value(cell.as_display()),
        }
    }

    /// A stable element-id fragment that cannot collide between `NULL` and the text `"NULL"`.
    fn id_key(&self) -> String {
        match self {
            ValueFilterItem::Null => "null".to_string(),
            ValueFilterItem::Value(value) => format!("v:{value}"),
        }
    }
}

/// The popup's search field. Built with the grid, like the 字段筛选 search box.
pub(super) fn make_value_filter_search_input(
    theme: Theme,
    weak: WeakEntity<GridView>,
    cx: &mut Context<'_, GridView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        placeholder: t!("grid.value_filter_search").to_string().into(),
        icon: Some("icons/search.svg"),
        clearable: true,
        text_size: Some(12.0),
        size: Some(gpui_kit::component::Size::XSmall),
        ..Default::default()
    };
    let change = weak.clone();
    let cancel = weak;
    cx.new(move |cx| {
        TextInput::new(theme, "", options, cx)
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change.update(cx, |grid, cx| {
                    grid.value_filter_search = text.to_string();
                    cx.notify();
                });
            }))
            .on_cancel(Rc::new(move |window, cx| {
                // Escape closes the popup and hands the keyboard back to the grid.
                let _ = cancel.update(cx, |grid, cx| {
                    grid.close_value_filter(cx);
                    window.focus(&grid.focus, cx);
                });
            }))
    })
}

impl GridView {
    /// Whether the column carries an `IN` list or an `IS NULL` condition, which seeds the popup's
    /// checked state. `NOT IN` entries are exclusions, not selections, so they are left out:
    /// checking them and applying would turn the condition into the opposite `IN` list.
    pub(super) fn column_in_list_values(&self, column: &str) -> Option<Vec<ValueFilterItem>> {
        fn walk(
            nodes: &[FilterNode],
            column: &str,
            out: &mut Vec<ValueFilterItem>,
            has_null: &mut bool,
        ) {
            for node in nodes {
                match node {
                    FilterNode::Condition(condition)
                        if condition.enabled
                            && condition.column == column
                            && matches!(
                                condition.operator,
                                FilterOperator::InList | FilterOperator::IsNull
                            ) =>
                    {
                        match condition.operator {
                            FilterOperator::IsNull => *has_null = true,
                            _ => out.extend(
                                condition
                                    .list_values()
                                    .into_iter()
                                    .map(ValueFilterItem::Value),
                            ),
                        }
                    }
                    FilterNode::Group(group) => walk(&group.children, column, out, has_null),
                    _ => {}
                }
            }
        }
        let mut values = Vec::new();
        let mut has_null = false;
        walk(&self.state.filters, column, &mut values, &mut has_null);
        if has_null {
            values.push(ValueFilterItem::Null);
        }
        if values.is_empty() {
            None
        } else {
            Some(values)
        }
    }

    /// Open the popup on a column (or close it when the same column's popup is open already). The
    /// list is rebuilt from the grid's current rows plus the column's existing filter values, and
    /// the checked draft starts from that filter (so it can be edited, not just re-applied).
    pub(super) fn toggle_value_filter(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if self.value_filter_open && self.value_filter_column_index == Some(index) {
            self.close_value_filter(cx);
            return;
        }
        let visible = self.state.visible_columns.min(self.state.columns.len());
        // Distinct values in first-seen order, with a set for O(1) membership so scanning a large
        // page does not degrade into an O(rows × distinct) comparison loop.
        let mut seen_set: std::collections::HashSet<ValueFilterItem> =
            std::collections::HashSet::new();
        let (name, existing_values, mut seen) = if let Some(vindex) = index.checked_sub(visible) {
            // A virtual (expression) column: filter client-side over its evaluated values.
            let Some(vcolumn) = self.virtual_structure.columns.get(vindex) else {
                return;
            };
            let name = vcolumn.name.clone();
            let mut seen: Vec<ValueFilterItem> = Vec::new();
            for row in 0..self.display_row_count() {
                if matches!(self.row_at(row), Some(GridRow::ComplexChild { .. })) {
                    continue;
                }
                let value = self.evaluate_virtual_cell_at_row(row, vindex);
                let item = ValueFilterItem::from_cell(&value);
                if seen_set.insert(item.clone()) {
                    seen.push(item);
                }
            }
            let existing_values: Vec<ValueFilterItem> = self
                .virtual_filter
                .as_ref()
                .filter(|filter| filter.column == name)
                .map(|filter| filter.values.iter().cloned().collect())
                .unwrap_or_default();
            (name, existing_values, seen)
        } else {
            let Some(column) = self.state.columns.get(index) else {
                return;
            };
            let name = column.name.clone();
            let source = self.state.source_col(index);
            // Distinct display values of the column across the rows the grid holds, in first-seen
            // order. SQL NULL is its own entry, distinct from a text value that reads `NULL`.
            let mut seen: Vec<ValueFilterItem> = Vec::new();
            for row in self.state.rows.iter() {
                if let Some(cell) = row.get(source) {
                    let item = ValueFilterItem::from_cell(cell);
                    if seen_set.insert(item.clone()) {
                        seen.push(item);
                    }
                }
            }
            let existing_values = self.column_in_list_values(&name).unwrap_or_default();
            (name, existing_values, seen)
        };
        // Values an existing filter keeps but the current page no longer shows: listing them is
        // how the user can un-check them.
        for value in &existing_values {
            if seen_set.insert(value.clone()) {
                seen.push(value.clone());
            }
        }
        self.value_list_all = seen;
        self.value_filter_checked = existing_values.into_iter().collect();
        self.value_filter_column = name;
        self.value_filter_column_index = Some(index);
        self.value_filter_search.clear();
        let input = self.value_filter_search_input.clone();
        input.update(cx, |input, cx| input.set_text(String::new(), cx));
        self.value_filter_open = true;
        self.value_filter_focus_pending = true;
        cx.notify();
    }

    /// Dismiss the popup (取消 / Escape / a click outside), discarding the checked draft.
    pub(super) fn close_value_filter(&mut self, cx: &mut Context<'_, Self>) {
        self.value_filter_open = false;
        self.value_filter_focus_pending = false;
        self.value_filter_column_index = None;
        self.value_filter_checked.clear();
        // The distinct list is rebuilt when the popup opens again; hold onto it only while the
        // popup is open so a high-cardinality column's values do not stay resident per grid.
        self.value_list_all.clear();
        cx.notify();
    }

    /// The values the list shows with the search text applied.
    pub(super) fn value_filter_visible(&self) -> Vec<&ValueFilterItem> {
        let needle = self.value_filter_search.trim().to_lowercase();
        self.value_list_all
            .iter()
            .filter(|item| needle.is_empty() || item.display().to_lowercase().contains(&needle))
            .collect()
    }

    /// Toggle one value's checkbox (its row was clicked).
    pub(super) fn value_filter_toggle(
        &mut self,
        value: ValueFilterItem,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.value_filter_checked.remove(&value) {
            self.value_filter_checked.insert(value);
        }
        cx.notify();
    }

    /// Check every value the popup shows.
    pub(super) fn value_filter_select_visible(&mut self, cx: &mut Context<'_, Self>) {
        let visible = self
            .value_filter_visible()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        for value in visible {
            self.value_filter_checked.insert(value);
        }
        cx.notify();
    }

    /// Uncheck every value the popup shows.
    pub(super) fn value_filter_deselect_visible(&mut self, cx: &mut Context<'_, Self>) {
        let visible = self
            .value_filter_visible()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        for value in visible {
            self.value_filter_checked.remove(&value);
        }
        cx.notify();
    }

    /// 确定: install the checked draft as the column's `IN` condition (real columns, server-side)
    /// or its client-side virtual-column filter, then close.
    pub(super) fn value_filter_apply(&mut self, cx: &mut Context<'_, Self>) {
        let values = self
            .value_filter_checked
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        let column = self.value_filter_column.clone();
        let virtual_column = self
            .value_filter_column_index
            .is_some_and(|index| index >= self.state.visible_columns.min(self.state.columns.len()));
        if virtual_column {
            self.apply_virtual_filter(&column, values.into_iter().collect(), cx);
        } else {
            self.apply_column_list_values(&column, values, cx);
        }
        self.close_value_filter(cx);
    }

    /// 清除过滤: drop every filter on the column and reload/refresh.
    pub(super) fn value_filter_clear(&mut self, cx: &mut Context<'_, Self>) {
        let column = self.value_filter_column.clone();
        let virtual_column = self
            .value_filter_column_index
            .is_some_and(|index| index >= self.state.visible_columns.min(self.state.columns.len()));
        if virtual_column {
            self.apply_virtual_filter(&column, std::collections::BTreeSet::new(), cx);
        } else {
            self.apply_column_list_values(&column, Vec::new(), cx);
        }
        self.close_value_filter(cx);
    }

    /// Rewrite the column's `IN` list (the popup's 确定 / 清除过滤) and reload the page. Checked
    /// `NULL` rows become `IS NULL` (or `IS NULL OR col IN (...)`), matching DBeaver's
    /// `StandardSQLDialectQueryGenerator`; a literal `NULL` must never be sent as a bound date or
    /// number, which Oracle rejects with ORA-01843 (not a valid month). The condition joins its
    /// siblings with `AND`, like the filter builder's rows do.
    fn apply_column_list_values(
        &mut self,
        column: &str,
        values: Vec<ValueFilterItem>,
        cx: &mut Context<'_, Self>,
    ) {
        let current = self.state.effective_filter_nodes();
        let mut nodes = remove_column_list_conditions(&current, column);
        if let Some(condition) = column_list_condition(column, values) {
            nodes.push(condition);
        }
        if nodes == current {
            return;
        }
        self.apply_filter_nodes(nodes, cx);
    }

    /// The value-list popup itself: an anchored, non-modal panel under the header row.
    pub(super) fn render_value_filter_backdrop(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        deferred(
            div()
                .id("value-filter-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, cx| {
                        this.close_value_filter(cx);
                    }),
                ),
        )
        .with_priority(VALUE_FILTER_BACKDROP_PRIORITY)
        .into_any_element()
    }

    pub(super) fn render_value_filter_popup(&mut self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let pane = *self.grid_pane_bounds.borrow();
        let width = VALUE_FILTER_POPUP_WIDTH;
        // Directly under the header cell of the column whose funnel opened the popup, clamped to
        // the pane's right edge. The header cells record their bounds every frame, so this follows
        // horizontal panning, frozen columns and the filter panel above the grid; the pane corner
        // is only a fallback for a cell that was not recorded.
        let anchor = self
            .value_filter_column_index
            .and_then(|index| self.value_filter_anchors.borrow().get(&index).copied());
        let (left, top) = match anchor {
            Some(rect) => {
                let max_left = (f32::from(pane.size.width) - width - 8.0).max(0.0);
                let left = (f32::from(rect.left()) - f32::from(pane.left())).clamp(0.0, max_left);
                let top = f32::from(rect.bottom()) - f32::from(pane.top()) + 2.0;
                (left, top)
            }
            None => {
                // Under the header row (whose height varies with the 数据 options), which itself
                // sits under the toolbar.
                (8.0, GRID_TOOLBAR_HEIGHT + self.header_height(cx) + 2.0)
            }
        };
        let list_max_height = (f32::from(pane.size.height) - top - VALUE_FILTER_CHROME_HEIGHT)
            .clamp(120.0, VALUE_FILTER_LIST_MAX_HEIGHT);

        let column = self.value_filter_column.clone();
        let weak = self.self_weak.clone();
        let checked_draft = self.value_filter_checked.clone();
        let mut rows = 0usize;
        let mut list = div()
            .id("value-filter-list")
            .flex()
            .flex_col()
            .flex_none()
            .max_h(px(list_max_height))
            .overflow_y_scroll();
        for value in self.value_filter_visible() {
            rows += 1;
            let checked = checked_draft.contains(value);
            let row_value = value.display().to_string();
            let toggle_value = value.clone();
            let toggle_weak = weak.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!(
                        "value-filter-row-{}",
                        value.id_key()
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .h(px(VALUE_FILTER_ROW_HEIGHT))
                    .px_2()
                    .flex_none()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(move |_event, _window, cx| {
                        let _ = toggle_weak.update(cx, |grid, cx| {
                            grid.value_filter_toggle(toggle_value.clone(), cx);
                        });
                    })
                    .child(checkbox_box(checked, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(rgb(theme.text))
                            .child(row_value),
                    ),
            );
        }
        if rows == 0 {
            list = list.child(
                div()
                    .h(px(VALUE_FILTER_ROW_HEIGHT))
                    .px_2()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.value_filter_empty").to_string()),
            );
        }

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_2()
            .h(px(22.0))
            .flex_none()
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w(px(0.0))
                    .child(
                        svg()
                            .path("icons/filter.svg")
                            .w(px(11.0))
                            .h(px(11.0))
                            .flex_none()
                            .text_color(rgb(theme.primary)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text))
                            .child(column.clone()),
                    ),
            )
            .child(
                div()
                    .id("value-filter-close")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.close_value_filter(cx);
                    }))
                    .child(
                        svg()
                            .path("icons/close.svg")
                            .w(px(10.0))
                            .h(px(10.0))
                            .text_color(rgb(theme.text_muted)),
                    ),
            );

        let footer = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_0p5()
            .flex_none()
            .border_t_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(self.value_filter_action(
                        "value-filter-check-all",
                        t!("grid.value_filter_check_all").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.value_filter_select_visible(cx);
                        }),
                    ))
                    .child(self.value_filter_action(
                        "value-filter-uncheck-all",
                        t!("grid.value_filter_uncheck_all").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.value_filter_deselect_visible(cx);
                        }),
                    ))
                    .child(self.value_filter_action(
                        "value-filter-clear",
                        t!("grid.value_filter_clear").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.value_filter_clear(cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .child(ui::popup_button(
                        "value-filter-cancel",
                        t!("form.cancel").to_string(),
                        false,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.close_value_filter(cx)),
                    ))
                    .child(ui::popup_button(
                        "value-filter-ok",
                        t!("form.ok").to_string(),
                        true,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.value_filter_apply(cx)),
                    )),
            );

        let panel = ui::popup_panel(theme)
            .id("value-filter-popup")
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .flex_none()
                    .child(self.value_filter_search_input.clone()),
            )
            .child(list)
            .child(footer);

        deferred(panel)
            .with_priority(VALUE_FILTER_POPUP_PRIORITY)
            .into_any_element()
    }

    /// One footer action of the 值清单 popup.
    fn value_filter_action(
        &self,
        id: &'static str,
        label: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .h(px(20.0))
            .px_1()
            .rounded_sm()
            .flex_none()
            .text_size(px(11.0))
            .text_color(rgb(theme.text))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(on_click)
            .child(label)
    }
}

/// The column's filter tree without its value-list conditions (`IN`/`NOT IN` and the `IS NULL`
/// produced by checking the `NULL` row); groups that end up empty disappear, so a tree that held
/// nothing else collapses to `[]`.
pub(super) fn remove_column_list_conditions(nodes: &[FilterNode], column: &str) -> Vec<FilterNode> {
    remove_column_conditions(nodes, column, &|condition| {
        matches!(
            condition.operator,
            FilterOperator::InList | FilterOperator::NotInList | FilterOperator::IsNull
        )
    })
}

/// Build the filter node for a checked value set: NULL becomes `IS NULL`, the other entries an
/// `IN` list (stored as structured values, so commas, empty strings and the text `NULL` survive).
/// `None` when nothing is checked (the caller then only drops the column's old list conditions).
fn column_list_condition(column: &str, values: Vec<ValueFilterItem>) -> Option<FilterNode> {
    let (has_null, non_null) = partition_null_marker(values);
    if has_null && non_null.is_empty() {
        let mut condition = FilterCondition::new(column.to_string());
        condition.operator = FilterOperator::IsNull;
        condition.enabled = true;
        Some(FilterNode::Condition(condition))
    } else if has_null {
        let mut is_null = FilterCondition::new(column.to_string());
        is_null.operator = FilterOperator::IsNull;
        is_null.enabled = true;
        let mut in_list = FilterCondition::new(column.to_string());
        in_list.operator = FilterOperator::InList;
        in_list.value = non_null.join(", ");
        in_list.values = non_null;
        in_list.conjunction = FilterConjunction::Or;
        in_list.enabled = true;
        let mut group = FilterGroup::new(FilterConjunction::And);
        group.children = vec![
            FilterNode::Condition(is_null),
            FilterNode::Condition(in_list),
        ];
        Some(FilterNode::Group(group))
    } else if !non_null.is_empty() {
        let mut condition = FilterCondition::new(column.to_string());
        condition.operator = FilterOperator::InList;
        condition.value = non_null.join(", ");
        condition.values = non_null;
        condition.enabled = true;
        Some(FilterNode::Condition(condition))
    } else {
        None
    }
}

/// Split the popup's `NULL` entry out of a checked value set, keeping a text value that reads
/// `NULL` as a list entry.
fn partition_null_marker(values: Vec<ValueFilterItem>) -> (bool, Vec<String>) {
    let mut has_null = false;
    let mut values = values
        .into_iter()
        .filter_map(|item| match item {
            ValueFilterItem::Null => {
                has_null = true;
                None
            }
            ValueFilterItem::Value(value) => Some(value),
        })
        .collect::<Vec<_>>();
    values.sort();
    values.dedup();
    (has_null, values)
}

/// The filter tree without the conditions on `column` that `matching` selects; groups left empty
/// disappear. The column menu removes every condition of its column this way, the 值清单 popup
/// only the list ones.
pub(super) fn remove_column_conditions(
    nodes: &[FilterNode],
    column: &str,
    matching: &impl Fn(&FilterCondition) -> bool,
) -> Vec<FilterNode> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            FilterNode::Condition(condition)
                if condition.column == column && matching(condition) => {}
            FilterNode::Condition(_) | FilterNode::Expression(_) => out.push(node.clone()),
            FilterNode::Group(group) => {
                let children = remove_column_conditions(&group.children, column, matching);
                if children.is_empty() {
                    // A group whose removed conditions were its only content drops out entirely.
                } else {
                    let mut kept = group.clone();
                    kept.children = children;
                    out.push(FilterNode::Group(kept));
                }
            }
        }
    }
    out
}

/// Unit tests for the tree rewrite the popup applies.
#[cfg(test)]
mod tests {
    use super::*;

    fn condition(column: &str, operator: FilterOperator, value: &str) -> FilterNode {
        let mut item = FilterCondition::new(column);
        item.operator = operator;
        item.value = value.to_string();
        FilterNode::Condition(item)
    }

    #[test]
    fn removes_only_target_list_conditions() {
        let nodes = vec![
            condition("a", FilterOperator::Equal, "1"),
            condition("a", FilterOperator::InList, "1, 2"),
            condition("b", FilterOperator::InList, "x"),
            condition("a", FilterOperator::NotInList, "9"),
        ];
        let kept = remove_column_list_conditions(&nodes, "a");
        assert_eq!(kept.len(), 2);
        match &kept[0] {
            FilterNode::Condition(c) => assert_eq!(c.operator, FilterOperator::Equal),
            other => panic!("{other:?}"),
        }
        match &kept[1] {
            FilterNode::Condition(c) => assert_eq!(c.column, "b"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn drops_groups_left_empty() {
        let mut group = FilterGroup::new(FilterConjunction::And);
        group.children = vec![condition("a", FilterOperator::InList, "1, 2")];
        let group = FilterNode::Group(group);
        let kept = remove_column_list_conditions(&[group], "a");
        assert!(kept.is_empty());
    }

    #[test]
    fn keeps_other_columns_inside_groups() {
        let mut group = FilterGroup::new(FilterConjunction::And);
        group.children = vec![
            condition("a", FilterOperator::InList, "1"),
            condition("b", FilterOperator::Equal, "2"),
        ];
        let group = FilterNode::Group(group);
        // Removing a's list condition keeps b's condition (and the group) in place.
        let kept = remove_column_list_conditions(&[group], "a");
        match &kept[0] {
            FilterNode::Group(group) => assert_eq!(group.children.len(), 1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn checked_null_values_become_is_null_not_a_bound_literal() {
        let (has_null, values) = partition_null_marker(vec![
            ValueFilterItem::Value("2025-01-02".to_string()),
            ValueFilterItem::Null,
            ValueFilterItem::Value("2025-01-02".to_string()),
        ]);
        assert!(has_null);
        assert_eq!(values, vec!["2025-01-02".to_string()]);
        let (has_null, values) = partition_null_marker(vec![ValueFilterItem::Null]);
        assert!(has_null);
        assert!(values.is_empty());
        let (has_null, values) =
            partition_null_marker(vec![ValueFilterItem::Value("2025-01-02".to_string())]);
        assert!(!has_null);
        assert_eq!(values, vec!["2025-01-02".to_string()]);
    }

    #[test]
    fn checked_values_keep_commas_empty_strings_and_literal_null() {
        let items = vec![
            ValueFilterItem::Null,
            ValueFilterItem::Value(String::new()),
            ValueFilterItem::Value("a,b".to_string()),
            ValueFilterItem::Value("NULL".to_string()),
        ];
        let (has_null, values) = partition_null_marker(items.clone());
        assert!(has_null);
        assert_eq!(
            values,
            vec![String::new(), "NULL".to_string(), "a,b".to_string()]
        );

        let node = column_list_condition("name", items).expect("condition");
        let FilterNode::Group(group) = node else {
            panic!("checked NULL plus values must become an IS NULL OR IN group");
        };
        assert_eq!(group.children.len(), 2);
        let FilterNode::Condition(in_list) = &group.children[1] else {
            panic!("second child is the IN list");
        };
        assert_eq!(in_list.operator, FilterOperator::InList);
        assert_eq!(in_list.list_values(), values);
        assert_eq!(in_list.values, values);
        assert!(in_list.has_values());

        let literal_only =
            column_list_condition("name", vec![ValueFilterItem::Value("NULL".to_string())])
                .expect("literal NULL condition");
        let FilterNode::Condition(condition) = literal_only else {
            panic!("a literal NULL text is a plain IN condition");
        };
        assert_eq!(condition.operator, FilterOperator::InList);
        assert_eq!(condition.values, vec!["NULL".to_string()]);
        assert_eq!(condition.value, "NULL");
    }

    #[test]
    fn the_null_value_row_is_cleared_with_the_list_conditions() {
        let nodes = vec![
            condition("a", FilterOperator::IsNull, ""),
            condition("b", FilterOperator::IsNull, ""),
        ];
        let kept = remove_column_list_conditions(&nodes, "a");
        assert_eq!(kept.len(), 1);
        match &kept[0] {
            FilterNode::Condition(c) => assert_eq!(c.column, "b"),
            other => panic!("{other:?}"),
        }
    }
}

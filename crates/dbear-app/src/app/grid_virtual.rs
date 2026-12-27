//! Client-side virtual structures (虚拟结构): virtual columns, virtual unique keys and virtual
//! foreign keys, stored per table in settings and never in the database (DBeaver's Virtual
//! Structure Editor).
//!
//! Virtual unique keys make tables without a database primary key editable safely: the first
//! usable key becomes the grid's row identity for `UPDATE`/`DELETE` and generated SQL instead of
//! the "every column" fallback. Virtual foreign keys feed reference navigation (`grid_references`)
//! when the database has no physical foreign-key constraint. Virtual columns (表达式列,
//! `grid_expr`) render a computed column at the grid's right edge.

use super::dialogs::{DIALOG_ENTRANCE, take_dialog_focus};
use super::*;
use dbear_config::{GridVirtualStructure, VirtualColumn, VirtualForeignKey, VirtualUniqueKey};
use dbear_core::ForeignKeyDef;
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;

/// The settings key of a table's virtual structure; `None` for grids without a real table
/// (ad-hoc query results and key pages have nowhere to remember a per-table structure).
pub(super) fn virtual_structure_key(
    connection_id: &str,
    database: &str,
    table: &str,
) -> Option<String> {
    if connection_id.is_empty() || table.is_empty() {
        return None;
    }
    Some(format!("{connection_id}\u{1f}{database}\u{1f}{table}"))
}

pub(super) fn virtual_structure_key_for_state(state: &GridState) -> Option<String> {
    virtual_structure_key(&state.connection_id, &state.database, &state.table)
}

/// Convert a stored virtual foreign key into the engine-agnostic [`ForeignKeyDef`] shape the
/// reference-navigation code already understands. Returns `None` when the definition is incomplete.
pub(super) fn virtual_foreign_key_def(fk: &VirtualForeignKey) -> Option<ForeignKeyDef> {
    let target = fk.referenced_table.trim();
    if target.is_empty() || fk.columns.is_empty() || fk.columns.len() != fk.referenced_columns.len()
    {
        return None;
    }
    let (schema, table) = super::grid_references::split_table_name(target);
    let name = if fk.name.trim().is_empty() {
        format!("{} → {}", fk.columns.join(", "), target)
    } else {
        fk.name.trim().to_string()
    };
    Some(ForeignKeyDef {
        name,
        columns: fk.columns.clone(),
        referenced_schema: schema.unwrap_or("").to_string(),
        referenced_table: table.to_string(),
        referenced_columns: fk.referenced_columns.clone(),
        on_delete: String::new(),
        on_update: String::new(),
    })
}

/// Resolve a virtual key's column names against the table's actual columns (case-insensitive),
/// preserving the key's order. Returns an empty vector when any key column is missing.
pub(super) fn resolve_key_columns(column_names: &[String], key: &VirtualUniqueKey) -> Vec<String> {
    if key.columns.is_empty() {
        return Vec::new();
    }
    let mut resolved = Vec::with_capacity(key.columns.len());
    for name in &key.columns {
        let Some(actual) = column_names
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(name))
        else {
            return Vec::new();
        };
        if resolved.contains(actual) {
            return Vec::new();
        }
        resolved.push(actual.clone());
    }
    resolved
}

/// Split a comma-separated column list, trimming blanks.
fn split_column_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Validate and normalize the dialog's virtual unique keys before saving.
fn validate_unique_keys(
    keys: &[VirtualUniqueKey],
    known_columns: &[String],
) -> Result<Vec<VirtualUniqueKey>, String> {
    let mut normalized = Vec::with_capacity(keys.len());
    for key in keys {
        let name = key.name.trim();
        if name.is_empty() {
            return Err(t!("grid.virtual.error_empty_name").to_string());
        }
        if normalized
            .iter()
            .any(|other: &VirtualUniqueKey| other.name.eq_ignore_ascii_case(name))
        {
            return Err(t!("grid.virtual.error_duplicate_name", name = name).to_string());
        }
        if key.columns.is_empty() {
            return Err(t!("grid.virtual.error_no_columns", name = name).to_string());
        }
        let mut columns = Vec::with_capacity(key.columns.len());
        for column in &key.columns {
            let Some(actual) = known_columns
                .iter()
                .find(|candidate| candidate.eq_ignore_ascii_case(column))
            else {
                return Err(t!(
                    "grid.virtual.error_unknown_column",
                    column = column.as_str()
                )
                .to_string());
            };
            if columns.contains(actual) {
                return Err(t!(
                    "grid.virtual.error_duplicate_column",
                    column = actual.as_str()
                )
                .to_string());
            }
            columns.push(actual.clone());
        }
        // Keep the user's key order as checked in the dialog (the dialog maintains it in table
        // column order).
        normalized.push(VirtualUniqueKey {
            name: name.to_string(),
            columns,
        });
    }
    Ok(normalized)
}

/// Validate and normalize the dialog's virtual foreign keys before saving.
fn validate_virtual_foreign_keys(
    fks: &[VirtualForeignKey],
    source_columns: &[String],
) -> Result<Vec<VirtualForeignKey>, String> {
    let mut normalized = Vec::with_capacity(fks.len());
    for fk in fks {
        let name = fk.name.trim();
        if name.is_empty() {
            return Err(t!("grid.virtual.error_empty_name").to_string());
        }
        if normalized
            .iter()
            .any(|other: &VirtualForeignKey| other.name.eq_ignore_ascii_case(name))
        {
            return Err(t!("grid.virtual.error_duplicate_name", name = name).to_string());
        }
        let target = fk.referenced_table.trim();
        if target.is_empty() {
            return Err(t!("grid.virtual.error_missing_target").to_string());
        }
        let source = split_column_list(&fk.columns.join(","));
        let referenced = split_column_list(&fk.referenced_columns.join(","));
        if source.is_empty() || source.len() != referenced.len() {
            return Err(t!("grid.virtual.error_columns_mismatch").to_string());
        }
        let mut normalized_source = Vec::with_capacity(source.len());
        for column in &source {
            let Some(actual) = source_columns
                .iter()
                .find(|candidate| candidate.eq_ignore_ascii_case(column))
            else {
                return Err(t!(
                    "grid.virtual.error_unknown_column",
                    column = column.as_str()
                )
                .to_string());
            };
            if normalized_source.contains(actual) {
                return Err(t!(
                    "grid.virtual.error_duplicate_column",
                    column = actual.as_str()
                )
                .to_string());
            }
            normalized_source.push(actual.clone());
        }
        normalized.push(VirtualForeignKey {
            name: name.to_string(),
            columns: normalized_source,
            referenced_table: target.to_string(),
            referenced_columns: referenced,
        });
    }
    Ok(normalized)
}

fn make_virtual_input(
    theme: Theme,
    initial: String,
    placeholder: String,
    weak: WeakEntity<AppView>,
    callback: impl Fn(&mut AppView, &str, &mut Context<'_, AppView>) + 'static,
    cx: &mut Context<'_, AppView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        placeholder: placeholder.into(),
        clearable: true,
        ..Default::default()
    };
    cx.new(move |cx| {
        TextInput::new(theme, initial, options, cx).on_change(Rc::new(move |text, _window, cx| {
            let _ = weak.update(cx, |app, cx| callback(app, text, cx));
        }))
    })
}

/// The 虚拟唯一键 dialog: a working copy of one table's virtual unique keys.
pub(super) struct VirtualKeysDialog {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) columns: Vec<String>,
    pub(super) keys: Vec<VirtualUniqueKey>,
    pub(super) selected: Option<usize>,
    pub(super) name_input: Option<Entity<TextInput>>,
    pub(super) error: Option<String>,
}

impl VirtualKeysDialog {
    fn selected_key(&self) -> Option<&VirtualUniqueKey> {
        self.selected.and_then(|index| self.keys.get(index))
    }

    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        if let Some(input) = self.name_input.clone() {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
    }
}

/// Which virtual foreign-key field a text input edits.
#[derive(Clone, Copy)]
pub(super) enum VirtualFkField {
    Name,
    Target,
    Columns,
    Referenced,
}

/// The 虚拟外键 dialog: a working copy of one table's virtual foreign keys.
pub(super) struct VirtualForeignKeyDialog {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) source_columns: Vec<String>,
    pub(super) fks: Vec<VirtualForeignKey>,
    pub(super) selected: Option<usize>,
    pub(super) name_input: Option<Entity<TextInput>>,
    pub(super) target_input: Option<Entity<TextInput>>,
    pub(super) columns_input: Option<Entity<TextInput>>,
    pub(super) referenced_input: Option<Entity<TextInput>>,
    pub(super) error: Option<String>,
}

impl VirtualForeignKeyDialog {
    fn selected_fk(&self) -> Option<&VirtualForeignKey> {
        self.selected.and_then(|index| self.fks.get(index))
    }

    fn selected_fk_mut(&mut self) -> Option<&mut VirtualForeignKey> {
        self.selected.and_then(|index| self.fks.get_mut(index))
    }

    fn field_text(&self, field: VirtualFkField) -> String {
        let Some(fk) = self.selected_fk() else {
            return String::new();
        };
        match field {
            VirtualFkField::Name => fk.name.clone(),
            VirtualFkField::Target => fk.referenced_table.clone(),
            VirtualFkField::Columns => fk.columns.join(", "),
            VirtualFkField::Referenced => fk.referenced_columns.join(", "),
        }
    }

    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        for input in [
            self.name_input.clone(),
            self.target_input.clone(),
            self.columns_input.clone(),
            self.referenced_input.clone(),
        ]
        .into_iter()
        .flatten()
        {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
    }
}

/// The 虚拟列 dialog: a working copy of one table's virtual (expression) columns.
pub(super) struct VirtualColumnsDialog {
    pub(super) key: String,
    pub(super) title: String,
    /// The table's real column names (the expression's inputs).
    pub(super) table_columns: Vec<String>,
    pub(super) vcols: Vec<VirtualColumn>,
    pub(super) selected: Option<usize>,
    pub(super) name_input: Option<Entity<TextInput>>,
    pub(super) expression_input: Option<Entity<TextInput>>,
    pub(super) error: Option<String>,
}

impl VirtualColumnsDialog {
    fn selected_column(&self) -> Option<&VirtualColumn> {
        self.selected.and_then(|index| self.vcols.get(index))
    }

    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        for input in [self.name_input.clone(), self.expression_input.clone()]
            .into_iter()
            .flatten()
        {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
    }
}

/// Validate the 虚拟列 working copy: every column needs a unique non-empty name and a non-empty
/// expression that parses (unknown column names inside the expression are allowed — they read as
/// NULL, so an expression still works on tables where the column occasionally disappears).
fn validate_virtual_columns(vcols: &[VirtualColumn]) -> Result<Vec<VirtualColumn>, String> {
    for column in vcols {
        let name = column.name.trim();
        if name.is_empty() {
            return Err(t!("grid.virtual.error_empty_name").to_string());
        }
        if vcols.iter().any(|other| {
            other.name.trim().eq_ignore_ascii_case(name) && !std::ptr::eq(other, column)
        }) {
            return Err(t!("grid.virtual.error_duplicate_name", name = name.trim()).to_string());
        }
        if column.expression.trim().is_empty() {
            return Err(t!("grid.virtual.error_empty_expression", name = name.trim()).to_string());
        }
        if let Err(error) = super::grid_expr::VirtualExpr::parse(&column.expression) {
            return Err(format!(
                "{} {}: {}",
                t!("grid.virtual.expression_error"),
                name.trim(),
                error
            ));
        }
    }
    Ok(vcols
        .iter()
        .map(|column| VirtualColumn {
            name: column.name.trim().to_string(),
            expression: column.expression.trim().to_string(),
        })
        .collect())
}

impl GridView {
    /// The display columns that identify a row for edits/generated SQL: the database primary key,
    /// else the first usable virtual unique key, else every column (the existing fallback).
    pub(super) fn effective_key_columns(&self) -> Vec<usize> {
        let primary: Vec<usize> = self
            .state
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.primary_key)
            .map(|(index, _)| index)
            .collect();
        if !primary.is_empty() {
            return primary;
        }
        let names: Vec<String> = self
            .state
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect();
        for key in &self.virtual_structure.unique_keys {
            let resolved = resolve_key_columns(&names, key);
            if resolved.is_empty() {
                continue;
            }
            let columns: Vec<usize> = resolved
                .iter()
                .filter_map(|name| {
                    self.state
                        .columns
                        .iter()
                        .position(|column| column.name.eq_ignore_ascii_case(name))
                })
                .collect();
            if columns.len() == resolved.len() && !columns.is_empty() {
                return columns;
            }
        }
        (0..self.state.columns.len()).collect()
    }

    /// Whether the grid has a declared row identity (a real primary key or a usable virtual unique
    /// key), as opposed to falling back to matching every column.
    pub(super) fn has_effective_key(&self) -> bool {
        if self.state.columns.iter().any(|column| column.primary_key) {
            return true;
        }
        let names: Vec<String> = self
            .state
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect();
        self.virtual_structure
            .unique_keys
            .iter()
            .any(|key| !resolve_key_columns(&names, key).is_empty())
    }

    /// Names of the declared row-identity columns (primary key or first usable virtual key), empty
    /// when the grid only has the every-column fallback. Used as the implicit referenced-key
    /// fallback for reference navigation.
    pub(super) fn effective_key_names(&self) -> Vec<String> {
        if !self.has_effective_key() {
            return Vec::new();
        }
        self.effective_key_columns()
            .iter()
            .filter_map(|&column| {
                self.state
                    .columns
                    .get(column)
                    .map(|column| column.name.clone())
            })
            .collect()
    }
}

/// A virtual-column value filter: rows whose evaluated column value is in `values` stay visible.
/// Client-side, like DBeaver's handling of custom attributes (they have no server column to put
/// in a `WHERE` clause).
#[derive(Clone, PartialEq, Eq)]
pub(super) struct VirtualColumnFilter {
    pub(super) column: String,
    pub(super) values: std::collections::BTreeSet<super::grid_value_filter::ValueFilterItem>,
}

impl GridView {
    /// Every display column, real ones first and the table's virtual (expression) columns after
    /// them (hidden real fields are not counted, matching the render loop).
    pub(super) fn display_column_count(&self) -> usize {
        self.state.visible_columns.min(self.state.columns.len())
            + self.virtual_structure.columns.len()
    }

    /// The virtual column at display index `col`, when `col` lies past the real columns.
    pub(super) fn virtual_column_at(
        &self,
        col: usize,
    ) -> Option<(usize, &dbear_config::VirtualColumn)> {
        let visible = self.state.visible_columns.min(self.state.columns.len());
        col.checked_sub(visible).and_then(|index| {
            self.virtual_structure
                .columns
                .get(index)
                .map(|column| (index, column))
        })
    }

    /// The header name of display column `col`, real or virtual (empty for an unknown index).
    pub(super) fn display_column_name(&self, col: usize) -> String {
        let visible = self.state.visible_columns.min(self.state.columns.len());
        if let Some(column) = self.state.columns.get(col).filter(|_| col < visible) {
            return column.name.clone();
        }
        self.virtual_column_at(col)
            .map(|(_, column)| column.name.clone())
            .unwrap_or_default()
    }

    /// The engine type of display column `col` (virtual columns have no engine type).
    pub(super) fn display_column_type(&self, col: usize) -> &str {
        let visible = self.state.visible_columns.min(self.state.columns.len());
        self.state
            .columns
            .get(col)
            .filter(|_| col < visible)
            .map(|column| column.data_type.as_str())
            .unwrap_or("")
    }

    /// The display index of `name` (case-insensitive), using the cached column-name index when
    /// current and falling back to a scan otherwise.
    fn virtual_column_position(&self, name: &str) -> Option<usize> {
        if let Some(cached) = self.column_derivatives.as_ref() {
            return cached.column_index(name);
        }
        self.state
            .columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(name))
    }

    /// Run `f` with the parsed expression of virtual column `index`, borrowing the grid's cached
    /// parse when it is current and parsing on the fly only as a fallback.
    fn with_virtual_expr<R>(
        &self,
        index: usize,
        f: impl FnOnce(&super::grid_expr::VirtualExpr) -> R,
    ) -> Option<R> {
        let column = self.virtual_structure.columns.get(index)?;
        if let Some(cached) = self.column_derivatives.as_ref()
            && cached.matches_structure(&self.virtual_structure)
        {
            // The cache was built for this exact virtual structure, so a missing expression
            // means the expression failed to parse; re-parsing would fail the same way.
            let expr = cached.virtual_expr(index)?;
            return Some(f(expr));
        }
        let expr = super::grid_expr::VirtualExpr::parse(&column.expression).ok()?;
        Some(f(&expr))
    }

    /// Evaluate `expr` against a grid row's live values (staged edits and pending inserts win, so
    /// copy, Calc, sorting and filtering follow what the cell paints).
    fn evaluate_virtual_on_grid_row(
        &self,
        expr: &super::grid_expr::VirtualExpr,
        origin: GridRow,
    ) -> CellValue {
        let lookup = |name: &str| -> Option<CellValue> {
            let position = self.virtual_column_position(name)?;
            match origin {
                GridRow::Data(data) => {
                    if let Some(edited) = self.state.edits.get(&(data, position)) {
                        return Some(match edited {
                            Some(value) => CellValue::Text(value.clone()),
                            None => CellValue::Null,
                        });
                    }
                    Some(
                        self.state
                            .rows
                            .get(data)
                            .and_then(|cells| cells.get(self.state.source_col(position)))
                            .cloned()
                            .unwrap_or(CellValue::Null),
                    )
                }
                GridRow::Insert(index) => Some(
                    match self
                        .inserts
                        .get(index)
                        .and_then(|insert| insert.values.get(&position))
                    {
                        Some(Some(value)) => CellValue::Text(value.clone()),
                        Some(None) | None => CellValue::Null,
                    },
                ),
                GridRow::ComplexChild { .. } => Some(CellValue::Null),
            }
        };
        expr.eval(&lookup)
    }

    /// Evaluate virtual column `vindex` against one display row's origin.
    fn evaluate_virtual_row(&self, vindex: usize, origin: GridRow) -> Option<CellValue> {
        self.with_virtual_expr(vindex, |expr| {
            self.evaluate_virtual_on_grid_row(expr, origin)
        })
    }

    /// Evaluate virtual column `vindex` on display row `row` (data row, pending insert or complex
    /// child).
    pub(super) fn evaluate_virtual_cell_at_row(&self, row: usize, vindex: usize) -> CellValue {
        let Some(origin) = self.row_at(row) else {
            return CellValue::Null;
        };
        self.evaluate_virtual_row(vindex, origin)
            .unwrap_or(CellValue::Null)
    }

    /// Evaluate virtual column `vindex` on one page data row (ignoring display filters).
    pub(super) fn evaluate_virtual_on_data_row(&self, data: usize, vindex: usize) -> CellValue {
        self.evaluate_virtual_row(vindex, GridRow::Data(data))
            .unwrap_or(CellValue::Null)
    }

    /// The page data rows whose value in `filter`'s virtual column is one of its checked values.
    pub(super) fn virtual_filter_matching_rows(&self, filter: &VirtualColumnFilter) -> Vec<usize> {
        let Some(vindex) = self
            .virtual_structure
            .columns
            .iter()
            .position(|column| column.name == filter.column)
        else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        let _ =
            self.with_virtual_expr(vindex, |expr| {
                for data in 0..self.state.rows.len() {
                    let value = self.evaluate_virtual_on_grid_row(expr, GridRow::Data(data));
                    if filter.values.contains(
                        &super::grid_value_filter::ValueFilterItem::from_cell(&value),
                    ) {
                        rows.push(data);
                    }
                }
            });
        rows
    }

    /// Recompute [`Self::filtered_data_rows`] from the Find All quick filter and the virtual-column
    /// filter. The combined order is the ascending data-row order of whichever filters are active.
    pub(super) fn refresh_filtered_data_rows(&mut self) {
        if self.virtual_filter.as_ref().is_some_and(|filter| {
            !self
                .virtual_structure
                .columns
                .iter()
                .any(|column| column.name == filter.column)
        }) {
            self.virtual_filter = None;
        }
        let virtual_rows = self
            .virtual_filter
            .clone()
            .map(|filter| self.virtual_filter_matching_rows(&filter));
        let combined: Option<Vec<usize>> = match (&self.find_quick_filter, virtual_rows) {
            (None, None) => None,
            (Some(quick), None) => Some(quick.data_rows.clone()),
            (None, Some(rows)) => Some(rows),
            (Some(quick), Some(rows)) => {
                let passing: std::collections::BTreeSet<usize> = rows.into_iter().collect();
                Some(
                    quick
                        .data_rows
                        .iter()
                        .copied()
                        .filter(|row| passing.contains(row))
                        .collect(),
                )
            }
        };
        self.filtered_data_rows = combined.map(std::sync::Arc::new);
    }

    /// The data-row mapping the grid displays, or `None` for the unfiltered whole page.
    pub(super) fn filtered_data_rows_slice(&self) -> Option<&[usize]> {
        self.filtered_data_rows.as_deref().map(Vec::as_slice)
    }

    /// Install (or clear, with an empty `values`) the virtual column's value filter.
    pub(super) fn apply_virtual_filter(
        &mut self,
        column: &str,
        values: std::collections::BTreeSet<super::grid_value_filter::ValueFilterItem>,
        cx: &mut Context<'_, Self>,
    ) {
        self.virtual_filter = if values.is_empty() {
            None
        } else {
            Some(VirtualColumnFilter {
                column: column.to_string(),
                values,
            })
        };
        // The filter changes which rows are displayed, so row-indexed expansion state and the
        // selection no longer describe the visible rows.
        self.complex_expanded.clear();
        self.complex_cache.borrow_mut().clear();
        self.state.selection = None;
        self.cell_press = None;
        self.refresh_filtered_data_rows();
        cx.notify();
    }

    /// A virtual-column header sort click: mirrors DBeaver's `toggleSortOrder` (append ASC, flip
    /// to DESC, drop on the third click; Ctrl/Alt force the direction).
    pub(super) fn toggle_virtual_sort(
        &mut self,
        column: String,
        force_descending: Option<bool>,
        cx: &mut Context<'_, Self>,
    ) {
        let mut rules = self.virtual_sort_rules.clone();
        match rules.iter().position(|(name, _)| name == &column) {
            None => rules.push((column, force_descending.unwrap_or(false))),
            Some(index) => match force_descending {
                Some(descending) => rules[index].1 = descending,
                None => {
                    if !rules[index].1 {
                        rules[index].1 = true;
                    } else {
                        rules.remove(index);
                    }
                }
            },
        }
        if rules == self.virtual_sort_rules {
            return;
        }
        if self.guard_pending(GridNav::VirtualSort(rules.clone()), cx) {
            return;
        }
        self.apply_virtual_sort_rules_now(rules, cx);
    }

    /// Install new client-side virtual sort rules and reload the page so the fetch applies them
    /// (pending edits are confirmed away first, like DBeaver's local reorder).
    pub(super) fn apply_virtual_sort_rules_now(
        &mut self,
        rules: Vec<(String, bool)>,
        cx: &mut Context<'_, Self>,
    ) {
        self.virtual_sort_rules = rules;
        self.state.page_index = 0;
        self.load_page(cx);
    }

    /// Ensure the trailing virtual column widths cover the current virtual columns.
    pub(super) fn ensure_virtual_widths(&mut self) {
        let count = self.virtual_structure.columns.len();
        if self.virtual_column_widths.len() != count {
            self.virtual_column_widths.resize(count, GRID_COLUMN_WIDTH);
        }
    }

    /// Sort one fetched page's rows (and their driver row keys) by the virtual sort rules, before
    /// the page is installed. Ties keep the server's order (stable sort).
    pub(super) fn sort_page_by_virtual_columns(
        &self,
        rows: &mut Vec<Vec<CellValue>>,
        row_keys: &mut Vec<Vec<(std::sync::Arc<str>, Option<String>)>>,
        columns: &[ColumnInfo],
    ) {
        let Some(order) = self.virtual_sort_order(rows, columns) else {
            return;
        };
        let old_rows = std::mem::take(rows);
        let mut slots: Vec<Option<Vec<CellValue>>> = old_rows.into_iter().map(Some).collect();
        for index in &order {
            if let Some(row) = slots[*index].take() {
                rows.push(row);
            }
        }
        if row_keys.len() == order.len() {
            let old_keys = std::mem::take(row_keys);
            let mut key_slots: Vec<Option<Vec<(std::sync::Arc<str>, Option<String>)>>> =
                old_keys.into_iter().map(Some).collect();
            for index in order {
                if let Some(key) = key_slots[index].take() {
                    row_keys.push(key);
                }
            }
        }
    }

    /// The stable row order the virtual sort rules produce over `rows`, or `None` when no rule
    /// names a known virtual column (or `rows` is empty). Returned indices are old rows in the
    /// order they should appear. Used both before installing a fetched page and when appending a
    /// segment to re-sort the combined loaded rows.
    pub(super) fn virtual_sort_order(
        &self,
        rows: &[Vec<CellValue>],
        columns: &[ColumnInfo],
    ) -> Option<Vec<usize>> {
        if self.virtual_sort_rules.is_empty() || rows.is_empty() {
            return None;
        }
        let mut rules: Vec<(Option<super::grid_expr::VirtualExpr>, bool)> = Vec::new();
        for (name, descending) in &self.virtual_sort_rules {
            let Some(index) = self
                .virtual_structure
                .columns
                .iter()
                .position(|column| &column.name == name)
            else {
                continue;
            };
            let expr = super::grid_expr::VirtualExpr::parse(
                &self.virtual_structure.columns[index].expression,
            )
            .ok();
            rules.push((expr, *descending));
        }
        if rules.is_empty() {
            return None;
        }
        let names = std::sync::Arc::new(
            columns
                .iter()
                .map(|column| column.name.clone())
                .collect::<Vec<_>>(),
        );
        let name_index = super::grid_view::ColumnNameIndex::new(names);
        let keys: Vec<Vec<VirtualSortKey>> = rows
            .iter()
            .map(|row| {
                rules
                    .iter()
                    .map(|(expr, _)| match expr {
                        Some(expr) => VirtualSortKey::new(&expr.eval(&|name| {
                            Some(
                                name_index
                                    .get(name)
                                    .and_then(|position| row.get(position))
                                    .cloned()
                                    .unwrap_or(CellValue::Null),
                            )
                        })),
                        None => VirtualSortKey::null(),
                    })
                    .collect()
            })
            .collect();
        let descending: Vec<bool> = rules.iter().map(|(_, descending)| *descending).collect();
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by(|&left, &right| {
            for (index, descending) in descending.iter().enumerate() {
                let mut ordering = keys[left][index].compare(&keys[right][index]);
                if *descending {
                    ordering = ordering.reverse();
                }
                if ordering != std::cmp::Ordering::Equal {
                    return ordering;
                }
            }
            std::cmp::Ordering::Equal
        });
        Some(order)
    }
}

/// The precomputed comparison inputs of one virtual sort key value: doing the `as_display`,
/// numeric parse and lowercase once per row instead of on every comparison keeps the sort free
/// of allocations in its O(n log n) comparator.
#[derive(Clone)]
struct VirtualSortKey {
    is_null: bool,
    number: Option<f64>,
    lower: String,
}

impl VirtualSortKey {
    fn null() -> Self {
        Self {
            is_null: true,
            number: None,
            lower: String::new(),
        }
    }

    fn new(value: &CellValue) -> Self {
        if matches!(value, CellValue::Null) {
            return Self::null();
        }
        let text = value.as_display();
        let number = text.trim().parse::<f64>().ok();
        let lower = text.to_lowercase();
        Self {
            is_null: false,
            number,
            lower,
        }
    }

    fn compare(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if self.is_null && other.is_null {
            return Ordering::Equal;
        }
        if self.is_null {
            return Ordering::Greater;
        }
        if other.is_null {
            return Ordering::Less;
        }
        if let (Some(left), Some(right)) = (self.number, other.number) {
            return left.partial_cmp(&right).unwrap_or(Ordering::Equal);
        }
        self.lower.cmp(&other.lower)
    }
}

/// DBeaver's `DBUtils.compareDataValues`: NULL sorts after non-NULL values ascending, numbers
/// compare numerically, everything else case-insensitively as text.
#[cfg(test)]
fn compare_virtual_sort_values(left: &CellValue, right: &CellValue) -> std::cmp::Ordering {
    VirtualSortKey::new(left).compare(&VirtualSortKey::new(right))
}

impl AppView {
    /// The virtual structure remembered for a grid's table (empty when none is configured).
    pub(super) fn virtual_structure_for_state(&self, state: &GridState) -> GridVirtualStructure {
        // Most sessions have no virtual structures at all: skip the per-frame composite key
        // allocation and map lookup in that common case.
        if self.grid_virtual_structures.is_empty() {
            return GridVirtualStructure::default();
        }
        virtual_structure_key_for_state(state)
            .and_then(|key| self.grid_virtual_structures.get(&key).cloned())
            .unwrap_or_default()
    }

    fn store_virtual_structure(
        &mut self,
        key: String,
        structure: GridVirtualStructure,
        cx: &mut Context<'_, Self>,
    ) {
        let changed = if structure.is_empty() {
            self.grid_virtual_structures.remove(&key).is_some()
        } else if self.grid_virtual_structures.get(&key) != Some(&structure) {
            self.grid_virtual_structures.insert(key.clone(), structure);
            true
        } else {
            false
        };
        if !changed {
            return;
        }
        self.schedule_settings_save(cx);
        let grids: Vec<Entity<GridView>> = self
            .grids
            .iter()
            .filter(|grid| {
                virtual_structure_key_for_state(&grid.read(cx).state).as_deref()
                    == Some(key.as_str())
            })
            .cloned()
            .collect();
        for grid in grids {
            grid.update(cx, |_grid, cx| cx.notify());
        }
        cx.notify();
    }

    /// Open the 虚拟唯一键 dialog for a table grid.
    pub(super) fn start_virtual_keys_dialog(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
        else {
            return;
        };
        let (key, title, columns, keys) = {
            let grid = grid.read(cx);
            let Some(key) = virtual_structure_key_for_state(&grid.state) else {
                return;
            };
            let columns: Vec<String> = grid
                .state
                .all_columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            if columns.is_empty() {
                return;
            }
            let structure = self
                .grid_virtual_structures
                .get(&key)
                .cloned()
                .unwrap_or_default();
            (
                key,
                grid.state.table.clone(),
                columns,
                structure.unique_keys,
            )
        };
        let theme = self.theme;
        let weak = cx.weak_entity();
        let initial = keys.first().map(|key| key.name.clone()).unwrap_or_default();
        let name_input = make_virtual_input(
            theme,
            initial,
            t!("grid.virtual.name").to_string(),
            weak,
            |app, text, cx| app.virtual_key_name_changed(text, cx),
            cx,
        );
        self.virtual_key_dialog = Some(VirtualKeysDialog {
            key,
            title,
            columns,
            selected: (!keys.is_empty()).then_some(0),
            keys,
            name_input: Some(name_input),
            error: None,
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn virtual_key_name_changed(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.virtual_key_dialog.as_mut()
            && let Some(key) = dialog.selected.and_then(|index| dialog.keys.get_mut(index))
        {
            key.name = text.to_string();
            dialog.error = None;
        }
        cx.notify();
    }

    fn virtual_key_select(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let changed = if let Some(dialog) = self.virtual_key_dialog.as_mut() {
            if index >= dialog.keys.len() {
                return;
            }
            dialog.selected = Some(index);
            dialog.error = None;
            true
        } else {
            false
        };
        if changed {
            self.sync_virtual_key_inputs(cx);
            cx.notify();
        }
    }

    fn sync_virtual_key_inputs(&mut self, cx: &mut Context<'_, Self>) {
        let selected = self.virtual_key_dialog.as_ref().map(|dialog| {
            (
                dialog
                    .selected_key()
                    .map(|key| key.name.clone())
                    .unwrap_or_default(),
                dialog.name_input.clone(),
            )
        });
        if let Some((name, Some(input))) = selected {
            input.update(cx, |input, cx| input.set_text(name, cx));
        }
    }

    fn virtual_key_add(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.virtual_key_dialog.as_mut() else {
            return;
        };
        let mut number = dialog.keys.len() + 1;
        loop {
            let name = t!("grid.virtual.key_default", n = number).to_string();
            if !dialog
                .keys
                .iter()
                .any(|key| key.name.eq_ignore_ascii_case(&name))
            {
                dialog.keys.push(VirtualUniqueKey {
                    name,
                    columns: Vec::new(),
                });
                break;
            }
            number += 1;
        }
        dialog.selected = Some(dialog.keys.len() - 1);
        dialog.error = None;
        self.sync_virtual_key_inputs(cx);
        cx.notify();
    }

    fn virtual_key_remove(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.virtual_key_dialog.as_mut() else {
            return;
        };
        let Some(index) = dialog.selected else {
            return;
        };
        if index >= dialog.keys.len() {
            return;
        }
        dialog.keys.remove(index);
        dialog.selected = if dialog.keys.is_empty() {
            None
        } else {
            Some(index.min(dialog.keys.len() - 1))
        };
        dialog.error = None;
        self.sync_virtual_key_inputs(cx);
        cx.notify();
    }

    fn virtual_key_toggle_column(&mut self, column: String, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.virtual_key_dialog.as_mut()
            && let Some(key) = dialog.selected.and_then(|index| dialog.keys.get_mut(index))
        {
            if let Some(position) = key
                .columns
                .iter()
                .position(|existing| existing.eq_ignore_ascii_case(&column))
            {
                key.columns.remove(position);
            } else {
                // Keep columns in table order so the generated key is stable regardless of the
                // order the user ticked the boxes.
                let order = dialog
                    .columns
                    .iter()
                    .position(|candidate| candidate.eq_ignore_ascii_case(&column))
                    .unwrap_or(usize::MAX);
                let insert_at = key
                    .columns
                    .iter()
                    .position(|existing| {
                        dialog
                            .columns
                            .iter()
                            .position(|candidate| candidate.eq_ignore_ascii_case(existing))
                            .unwrap_or(usize::MAX)
                            > order
                    })
                    .unwrap_or(key.columns.len());
                let actual = dialog
                    .columns
                    .iter()
                    .find(|candidate| candidate.eq_ignore_ascii_case(&column))
                    .cloned()
                    .unwrap_or(column);
                key.columns.insert(insert_at, actual);
            }
            dialog.error = None;
        }
        cx.notify();
    }

    pub(super) fn virtual_keys_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.virtual_key_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    fn virtual_keys_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.virtual_key_dialog.as_ref() else {
            return false;
        };
        let keys = match validate_unique_keys(&dialog.keys, &dialog.columns) {
            Ok(keys) => keys,
            Err(message) => {
                if let Some(dialog) = self.virtual_key_dialog.as_mut() {
                    dialog.error = Some(message);
                }
                cx.notify();
                return false;
            }
        };
        let key = dialog.key.clone();
        let mut structure = self
            .grid_virtual_structures
            .get(&key)
            .cloned()
            .unwrap_or_default();
        structure.unique_keys = keys;
        self.virtual_key_dialog = None;
        self.dialog_focus_done = false;
        self.store_virtual_structure(key, structure, cx);
        true
    }

    pub(super) fn open_virtual_keys_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let name = app
                    .virtual_key_dialog
                    .as_ref()
                    .map(|dialog| dialog.title.clone())
                    .unwrap_or_default();
                (
                    t!("grid.virtual.keys_title", table = name).to_string(),
                    app.virtual_keys_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(760.0))
                .centered()
                .content(move |content, window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.virtual_keys_dialog_body(cx).into_any_element()
                    });
                    if content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done))
                        && let Some(input) = content_app
                            .read(cx)
                            .virtual_key_dialog
                            .as_ref()
                            .and_then(|dialog| dialog.name_input.clone())
                    {
                        input.update(cx, |input, cx| input.focus_state(window, cx));
                    }
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("grid.virtual.apply").to_string())
                        .cancel_text(t!("form.cancel").to_string())
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| {
                                app.virtual_keys_submit(cx);
                            });
                            false
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.virtual_keys_cancel(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.virtual_keys_cancel(cx));
                })
        });
    }

    fn virtual_keys_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
                "virtual-keys-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.virtual_keys_cancel(cx)),
            ))
            .child(ui::button(
                "virtual-keys-apply",
                t!("grid.virtual.apply").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.virtual_keys_submit(cx);
                }),
            ))
    }

    fn virtual_keys_dialog_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let Some(dialog) = self.virtual_key_dialog.as_ref() else {
            return div().into_any_element();
        };
        let mut keys_list = div()
            .id("virtual-key-list")
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .w_full()
            .h(px(360.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .overflow_y_scroll();
        if dialog.keys.is_empty() {
            keys_list = keys_list.child(
                div()
                    .p_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.virtual.empty_keys").to_string()),
            );
        } else {
            for (index, key) in dialog.keys.iter().enumerate() {
                let selected = dialog.selected == Some(index);
                keys_list = keys_list.child(
                    div()
                        .id(SharedString::from(format!("virtual-key-row-{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .when(selected, |row| {
                            row.bg(rgb(theme.tree_selected_bg))
                                .text_color(rgb(theme.tree_selected_text))
                        })
                        .when(!selected, |row| {
                            row.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        })
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.virtual_key_select(index, cx);
                        }))
                        .child(tree_icon("icons/dbeaver/key.svg", theme.primary))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(12.0))
                                .child(key.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.text_muted))
                                .child(format!("{}", key.columns.len())),
                        ),
                );
            }
        }
        let selected_key = dialog.selected_key();
        let name_input = dialog
            .name_input
            .clone()
            .map(|input| div().h(px(24.0)).w_full().child(input).into_any_element())
            .unwrap_or_else(|| div().into_any_element());
        let mut right = div().flex().flex_col().gap_2().flex_1().min_w(px(0.0));
        if let Some(key) = selected_key {
            let mut columns_list = div()
                .id("virtual-key-columns")
                .flex()
                .flex_col()
                .gap_1()
                .p_1()
                .w_full()
                .h(px(300.0))
                .rounded_md()
                .border_1()
                .border_color(rgb(theme.border))
                .bg(rgb(theme.input_bg))
                .overflow_y_scroll();
            for (index, column) in dialog.columns.iter().enumerate() {
                let checked = key
                    .columns
                    .iter()
                    .any(|selected| selected.eq_ignore_ascii_case(column));
                let column_name = column.clone();
                columns_list = columns_list.child(
                    div()
                        .id(SharedString::from(format!("virtual-key-col-{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.virtual_key_toggle_column(column_name.clone(), cx);
                        }))
                        .child(checkbox_box(checked, theme))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(12.0))
                                .child(column.clone()),
                        ),
                );
            }
            right = right
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.text_muted))
                                .child(t!("grid.virtual.name").to_string()),
                        )
                        .child(name_input),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.text_muted))
                                .child(t!("grid.virtual.columns").to_string()),
                        )
                        .child(columns_list),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.virtual.key_hint").to_string()),
                );
        } else {
            right = right.child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.editor_bg))
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.virtual.select_hint").to_string()),
            );
        }
        if let Some(error) = dialog.error.as_ref() {
            right = right.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }
        let left = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(200.0))
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text_muted))
                            .child(t!("grid.virtual.keys_list").to_string()),
                    )
                    .child(div().flex_1())
                    .child(ui::plain_button(
                        "virtual-key-add",
                        "+".to_string(),
                        true,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.virtual_key_add(cx)),
                    ))
                    .child(ui::plain_button(
                        "virtual-key-remove",
                        "−".to_string(),
                        dialog.selected.is_some(),
                        theme,
                        cx.listener(|this, _event, _window, cx| this.virtual_key_remove(cx)),
                    )),
            )
            .child(keys_list);
        div()
            .flex()
            .flex_row()
            .gap_3()
            .w_full()
            .child(left)
            .child(right)
            .into_any_element()
    }

    /// Open the 虚拟外键 dialog for a table grid.
    pub(super) fn start_virtual_fk_dialog(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
        else {
            return;
        };
        let (key, title, source_columns, fks) = {
            let grid = grid.read(cx);
            let Some(key) = virtual_structure_key_for_state(&grid.state) else {
                return;
            };
            let source_columns: Vec<String> = grid
                .state
                .all_columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            if source_columns.is_empty() {
                return;
            }
            let structure = self
                .grid_virtual_structures
                .get(&key)
                .cloned()
                .unwrap_or_default();
            (
                key,
                grid.state.table.clone(),
                source_columns,
                structure.foreign_keys,
            )
        };
        let theme = self.theme;
        let weak = cx.weak_entity();
        let initial = |field: VirtualFkField| match fks.first() {
            Some(fk) => match field {
                VirtualFkField::Name => fk.name.clone(),
                VirtualFkField::Target => fk.referenced_table.clone(),
                VirtualFkField::Columns => fk.columns.join(", "),
                VirtualFkField::Referenced => fk.referenced_columns.join(", "),
            },
            None => String::new(),
        };
        let make = |field: VirtualFkField, placeholder: String, cx: &mut Context<'_, Self>| {
            make_virtual_input(
                theme,
                initial(field),
                placeholder,
                weak.clone(),
                move |app, text, cx| app.virtual_fk_field_changed(field, text, cx),
                cx,
            )
        };
        let name_input = make(
            VirtualFkField::Name,
            t!("grid.virtual.name").to_string(),
            cx,
        );
        let target_input = make(VirtualFkField::Target, "schema.table".to_string(), cx);
        let columns_input = make(VirtualFkField::Columns, "a, b".to_string(), cx);
        let referenced_input = make(VirtualFkField::Referenced, "id, code".to_string(), cx);
        self.virtual_fk_dialog = Some(VirtualForeignKeyDialog {
            key,
            title,
            source_columns,
            selected: (!fks.is_empty()).then_some(0),
            fks,
            name_input: Some(name_input),
            target_input: Some(target_input),
            columns_input: Some(columns_input),
            referenced_input: Some(referenced_input),
            error: None,
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn virtual_fk_field_changed(
        &mut self,
        field: VirtualFkField,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.virtual_fk_dialog.as_mut()
            && let Some(fk) = dialog.selected_fk_mut()
        {
            match field {
                VirtualFkField::Name => fk.name = text.to_string(),
                VirtualFkField::Target => fk.referenced_table = text.to_string(),
                VirtualFkField::Columns => fk.columns = split_column_list(text),
                VirtualFkField::Referenced => fk.referenced_columns = split_column_list(text),
            }
            dialog.error = None;
        }
        cx.notify();
    }

    fn sync_virtual_fk_inputs(&mut self, cx: &mut Context<'_, Self>) {
        let snapshot = self.virtual_fk_dialog.as_ref().map(|dialog| {
            [
                (VirtualFkField::Name, dialog.name_input.clone()),
                (VirtualFkField::Target, dialog.target_input.clone()),
                (VirtualFkField::Columns, dialog.columns_input.clone()),
                (VirtualFkField::Referenced, dialog.referenced_input.clone()),
            ]
            .into_iter()
            .map(|(field, input)| (field, dialog.field_text(field), input))
            .collect::<Vec<_>>()
        });
        if let Some(fields) = snapshot {
            for (_, text, input) in fields {
                if let Some(input) = input {
                    input.update(cx, |input, cx| input.set_text(text, cx));
                }
            }
        }
    }

    fn virtual_fk_select(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.virtual_fk_dialog.as_mut() {
            if index >= dialog.fks.len() {
                return;
            }
            dialog.selected = Some(index);
            dialog.error = None;
        }
        self.sync_virtual_fk_inputs(cx);
        cx.notify();
    }

    fn virtual_fk_add(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.virtual_fk_dialog.as_mut() else {
            return;
        };
        let mut number = dialog.fks.len() + 1;
        loop {
            let name = t!("grid.virtual.fk_default", n = number).to_string();
            if !dialog
                .fks
                .iter()
                .any(|fk| fk.name.eq_ignore_ascii_case(&name))
            {
                dialog.fks.push(VirtualForeignKey {
                    name,
                    ..Default::default()
                });
                break;
            }
            number += 1;
        }
        dialog.selected = Some(dialog.fks.len() - 1);
        dialog.error = None;
        self.sync_virtual_fk_inputs(cx);
        cx.notify();
    }

    fn virtual_fk_remove(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.virtual_fk_dialog.as_mut() else {
            return;
        };
        let Some(index) = dialog.selected else {
            return;
        };
        if index >= dialog.fks.len() {
            return;
        }
        dialog.fks.remove(index);
        dialog.selected = if dialog.fks.is_empty() {
            None
        } else {
            Some(index.min(dialog.fks.len() - 1))
        };
        dialog.error = None;
        self.sync_virtual_fk_inputs(cx);
        cx.notify();
    }

    pub(super) fn virtual_fk_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.virtual_fk_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    fn virtual_fk_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.virtual_fk_dialog.as_ref() else {
            return false;
        };
        let fks = match validate_virtual_foreign_keys(&dialog.fks, &dialog.source_columns) {
            Ok(fks) => fks,
            Err(message) => {
                if let Some(dialog) = self.virtual_fk_dialog.as_mut() {
                    dialog.error = Some(message);
                }
                cx.notify();
                return false;
            }
        };
        let key = dialog.key.clone();
        let mut structure = self
            .grid_virtual_structures
            .get(&key)
            .cloned()
            .unwrap_or_default();
        structure.foreign_keys = fks;
        self.virtual_fk_dialog = None;
        self.dialog_focus_done = false;
        self.store_virtual_structure(key, structure, cx);
        true
    }

    pub(super) fn open_virtual_fk_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let name = app
                    .virtual_fk_dialog
                    .as_ref()
                    .map(|dialog| dialog.title.clone())
                    .unwrap_or_default();
                (
                    t!("grid.virtual.fks_title", table = name).to_string(),
                    app.virtual_fk_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(760.0))
                .centered()
                .content(move |content, window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.virtual_fk_dialog_body(cx).into_any_element()
                    });
                    if content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done))
                        && let Some(input) = content_app
                            .read(cx)
                            .virtual_fk_dialog
                            .as_ref()
                            .and_then(|dialog| dialog.name_input.clone())
                    {
                        input.update(cx, |input, cx| input.focus_state(window, cx));
                    }
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("grid.virtual.apply").to_string())
                        .cancel_text(t!("form.cancel").to_string())
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| {
                                app.virtual_fk_submit(cx);
                            });
                            false
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.virtual_fk_cancel(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.virtual_fk_cancel(cx));
                })
        });
    }

    fn virtual_fk_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
                "virtual-fk-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.virtual_fk_cancel(cx)),
            ))
            .child(ui::button(
                "virtual-fk-apply",
                t!("grid.virtual.apply").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.virtual_fk_submit(cx);
                }),
            ))
    }

    fn virtual_fk_dialog_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let Some(dialog) = self.virtual_fk_dialog.as_ref() else {
            return div().into_any_element();
        };
        let mut fks_list = div()
            .id("virtual-fk-list")
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .w_full()
            .h(px(340.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .overflow_y_scroll();
        if dialog.fks.is_empty() {
            fks_list = fks_list.child(
                div()
                    .p_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.virtual.empty_fks").to_string()),
            );
        } else {
            for (index, fk) in dialog.fks.iter().enumerate() {
                let selected = dialog.selected == Some(index);
                fks_list = fks_list.child(
                    div()
                        .id(SharedString::from(format!("virtual-fk-row-{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .when(selected, |row| {
                            row.bg(rgb(theme.tree_selected_bg))
                                .text_color(rgb(theme.tree_selected_text))
                        })
                        .when(!selected, |row| {
                            row.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        })
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.virtual_fk_select(index, cx);
                        }))
                        .child(tree_icon("icons/dbeaver/foreign_key.svg", theme.primary))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(12.0))
                                .child(fk.name.clone()),
                        ),
                );
            }
        }
        let mut right = div().flex().flex_col().gap_2().flex_1().min_w(px(0.0));
        if dialog.selected_fk().is_some() {
            let field_row = |label: String, input: Option<Entity<TextInput>>| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text_muted))
                            .child(label),
                    )
                    .child(
                        div().h(px(24.0)).w_full().child(
                            input
                                .map(IntoElement::into_any_element)
                                .unwrap_or_else(|| div().into_any_element()),
                        ),
                    )
            };
            right = right
                .child(field_row(
                    t!("grid.virtual.name").to_string(),
                    dialog.name_input.clone(),
                ))
                .child(field_row(
                    t!("grid.virtual.target_table").to_string(),
                    dialog.target_input.clone(),
                ))
                .child(field_row(
                    t!("grid.virtual.source_columns").to_string(),
                    dialog.columns_input.clone(),
                ))
                .child(field_row(
                    t!("grid.virtual.referenced_columns").to_string(),
                    dialog.referenced_input.clone(),
                ))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.virtual.fk_hint").to_string()),
                );
        } else {
            right = right.child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.editor_bg))
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.virtual.select_hint").to_string()),
            );
        }
        if let Some(error) = dialog.error.as_ref() {
            right = right.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }
        let left = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(200.0))
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text_muted))
                            .child(t!("grid.virtual.fks_list").to_string()),
                    )
                    .child(div().flex_1())
                    .child(ui::plain_button(
                        "virtual-fk-add",
                        "+".to_string(),
                        true,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.virtual_fk_add(cx)),
                    ))
                    .child(ui::plain_button(
                        "virtual-fk-remove",
                        "−".to_string(),
                        dialog.selected.is_some(),
                        theme,
                        cx.listener(|this, _event, _window, cx| this.virtual_fk_remove(cx)),
                    )),
            )
            .child(fks_list);
        div()
            .flex()
            .flex_row()
            .gap_3()
            .w_full()
            .child(left)
            .child(right)
            .into_any_element()
    }

    /// The grid context menu's 虚拟结构 submenu: edit the table's virtual unique keys or virtual
    /// foreign keys.
    pub(super) fn grid_virtual_submenu_item(
        &self,
        grid: Entity<GridView>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let grid_id = grid.read(cx).state.id;
        let mut items = Vec::new();
        items.push(
            PopupMenuItem::new(t!("grid.virtual.keys").to_string()).on_click(cx.listener(
                move |this, _event, _window, cx| {
                    this.context_menu = None;
                    this.start_virtual_keys_dialog(grid_id, cx);
                    cx.notify();
                },
            )),
        );
        items.push(
            PopupMenuItem::new(t!("grid.virtual.foreign_keys").to_string()).on_click(cx.listener(
                move |this, _event, _window, cx| {
                    this.context_menu = None;
                    this.start_virtual_fk_dialog(grid_id, cx);
                    cx.notify();
                },
            )),
        );
        items.push(
            PopupMenuItem::new(t!("grid.virtual.columns_menu").to_string()).on_click(cx.listener(
                move |this, _event, _window, cx| {
                    this.context_menu = None;
                    this.start_virtual_columns_dialog(grid_id, cx);
                    cx.notify();
                },
            )),
        );
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(180.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("grid.virtual.menu").to_string(), menu)
    }

    /// Open the 虚拟列 dialog for a table grid (DBeaver's virtual columns: name + client-side
    /// expression, evaluated only in the grid).
    pub(super) fn start_virtual_columns_dialog(
        &mut self,
        grid_id: u64,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
        else {
            return;
        };
        let (key, title, table_columns, vcols) = {
            let grid = grid.read(cx);
            let Some(key) = virtual_structure_key_for_state(&grid.state) else {
                return;
            };
            let table_columns: Vec<String> = grid
                .state
                .all_columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            if table_columns.is_empty() {
                return;
            }
            let structure = self
                .grid_virtual_structures
                .get(&key)
                .cloned()
                .unwrap_or_default();
            (
                key,
                grid.state.table.clone(),
                table_columns,
                structure.columns,
            )
        };
        let theme = self.theme;
        let weak = cx.weak_entity();
        let selected = (!vcols.is_empty()).then_some(0);
        let name_input = make_virtual_input(
            theme,
            vcols
                .first()
                .map(|column| column.name.clone())
                .unwrap_or_default(),
            t!("grid.virtual.name").to_string(),
            weak.clone(),
            |app, text, cx| app.virtual_column_name_changed(text, cx),
            cx,
        );
        let expression_input = make_virtual_input(
            theme,
            vcols
                .first()
                .map(|column| column.expression.clone())
                .unwrap_or_default(),
            t!("grid.virtual.expression").to_string(),
            weak,
            |app, text, cx| app.virtual_column_expression_changed(text, cx),
            cx,
        );
        self.virtual_column_dialog = Some(VirtualColumnsDialog {
            key,
            title,
            table_columns,
            selected,
            vcols,
            name_input: Some(name_input),
            expression_input: Some(expression_input),
            error: None,
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn virtual_column_name_changed(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.virtual_column_dialog.as_mut()
            && let Some(column) = dialog
                .selected
                .and_then(|index| dialog.vcols.get_mut(index))
        {
            column.name = text.to_string();
            dialog.error = None;
        }
        cx.notify();
    }

    fn virtual_column_expression_changed(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.virtual_column_dialog.as_mut()
            && let Some(column) = dialog
                .selected
                .and_then(|index| dialog.vcols.get_mut(index))
        {
            column.expression = text.to_string();
            dialog.error = None;
        }
        cx.notify();
    }

    fn virtual_column_select(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let changed = if let Some(dialog) = self.virtual_column_dialog.as_mut() {
            if index >= dialog.vcols.len() {
                return;
            }
            dialog.selected = Some(index);
            dialog.error = None;
            true
        } else {
            false
        };
        if changed {
            self.sync_virtual_column_inputs(cx);
            cx.notify();
        }
    }

    fn sync_virtual_column_inputs(&mut self, cx: &mut Context<'_, Self>) {
        let selected = self.virtual_column_dialog.as_ref().map(|dialog| {
            (
                dialog
                    .selected_column()
                    .map(|column| column.name.clone())
                    .unwrap_or_default(),
                dialog
                    .selected_column()
                    .map(|column| column.expression.clone())
                    .unwrap_or_default(),
                dialog.name_input.clone(),
                dialog.expression_input.clone(),
            )
        });
        if let Some((name, expression, name_input, expression_input)) = selected {
            if let Some(input) = name_input {
                input.update(cx, |input, cx| input.set_text(name, cx));
            }
            if let Some(input) = expression_input {
                input.update(cx, |input, cx| input.set_text(expression, cx));
            }
        }
    }

    fn virtual_column_add(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.virtual_column_dialog.as_mut() else {
            return;
        };
        let mut number = dialog.vcols.len() + 1;
        loop {
            let name = t!("grid.virtual.column_default", n = number).to_string();
            if !dialog
                .vcols
                .iter()
                .any(|column| column.name.eq_ignore_ascii_case(&name))
            {
                dialog.vcols.push(VirtualColumn {
                    name,
                    expression: String::new(),
                });
                break;
            }
            number += 1;
        }
        dialog.selected = Some(dialog.vcols.len() - 1);
        dialog.error = None;
        self.sync_virtual_column_inputs(cx);
        cx.notify();
    }

    fn virtual_column_remove(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.virtual_column_dialog.as_mut() else {
            return;
        };
        let Some(index) = dialog.selected else {
            return;
        };
        if index >= dialog.vcols.len() {
            return;
        }
        dialog.vcols.remove(index);
        dialog.selected = if dialog.vcols.is_empty() {
            None
        } else {
            Some(index.min(dialog.vcols.len() - 1))
        };
        dialog.error = None;
        self.sync_virtual_column_inputs(cx);
        cx.notify();
    }

    pub(super) fn virtual_columns_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.virtual_column_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    fn virtual_columns_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.virtual_column_dialog.as_ref() else {
            return false;
        };
        let vcols = match validate_virtual_columns(&dialog.vcols) {
            Ok(vcols) => vcols,
            Err(message) => {
                if let Some(dialog) = self.virtual_column_dialog.as_mut() {
                    dialog.error = Some(message);
                }
                cx.notify();
                return false;
            }
        };
        let key = dialog.key.clone();
        let mut structure = self
            .grid_virtual_structures
            .get(&key)
            .cloned()
            .unwrap_or_default();
        structure.columns = vcols;
        self.virtual_column_dialog = None;
        self.dialog_focus_done = false;
        self.store_virtual_structure(key, structure, cx);
        true
    }

    pub(super) fn open_virtual_columns_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let name = app
                    .virtual_column_dialog
                    .as_ref()
                    .map(|dialog| dialog.title.clone())
                    .unwrap_or_default();
                (
                    t!("grid.virtual.columns_title", table = name).to_string(),
                    app.virtual_columns_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(760.0))
                .centered()
                .content(move |content, window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.virtual_columns_dialog_body(cx).into_any_element()
                    });
                    if content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done))
                        && let Some(input) = content_app
                            .read(cx)
                            .virtual_column_dialog
                            .as_ref()
                            .and_then(|dialog| dialog.name_input.clone())
                    {
                        input.update(cx, |input, cx| input.focus_state(window, cx));
                    }
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("grid.virtual.apply").to_string())
                        .cancel_text(t!("form.cancel").to_string())
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| {
                                app.virtual_columns_submit(cx);
                            });
                            false
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.virtual_columns_cancel(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.virtual_columns_cancel(cx));
                })
        });
    }

    fn virtual_columns_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
                "virtual-columns-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.virtual_columns_cancel(cx)),
            ))
            .child(ui::button(
                "virtual-columns-apply",
                t!("grid.virtual.apply").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.virtual_columns_submit(cx);
                }),
            ))
    }

    fn virtual_columns_dialog_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let Some(dialog) = self.virtual_column_dialog.as_ref() else {
            return div().into_any_element();
        };
        let mut columns_list = div()
            .id("virtual-column-list")
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .w_full()
            .h(px(360.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .overflow_y_scroll();
        if dialog.vcols.is_empty() {
            columns_list = columns_list.child(
                div()
                    .p_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.virtual.empty_columns").to_string()),
            );
        } else {
            for (index, column) in dialog.vcols.iter().enumerate() {
                let selected = dialog.selected == Some(index);
                columns_list = columns_list.child(
                    div()
                        .id(SharedString::from(format!("virtual-column-row-{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .when(selected, |row| {
                            row.bg(rgb(theme.tree_selected_bg))
                                .text_color(rgb(theme.tree_selected_text))
                        })
                        .when(!selected, |row| {
                            row.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        })
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.virtual_column_select(index, cx);
                        }))
                        .child(tree_icon("icons/function.svg", theme.primary))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(12.0))
                                .child(column.name.clone()),
                        )
                        .child(
                            div()
                                .w(px(150.0))
                                .flex_none()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(column.expression.clone()),
                        ),
                );
            }
        }
        let selected = dialog.selected_column();
        let name_input = dialog
            .name_input
            .clone()
            .map(|input| div().h(px(24.0)).w_full().child(input).into_any_element())
            .unwrap_or_else(|| div().into_any_element());
        let expression_input = dialog
            .expression_input
            .clone()
            .map(|input| div().h(px(24.0)).w_full().child(input).into_any_element())
            .unwrap_or_else(|| div().into_any_element());
        let mut right = div().flex().flex_col().gap_2().flex_1().min_w(px(0.0));
        if selected.is_some() {
            right = right
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.text_muted))
                                .child(t!("grid.virtual.name").to_string()),
                        )
                        .child(name_input),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.text_muted))
                                .child(t!("grid.virtual.expression").to_string()),
                        )
                        .child(expression_input),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.virtual.column_hint").to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .truncate()
                        .child(format!(
                            "{}: {}",
                            t!("grid.virtual.available_columns"),
                            dialog.table_columns.join(", ")
                        )),
                );
            if let Some(column) = selected {
                let parsed = super::grid_expr::VirtualExpr::parse(&column.expression);
                right = right.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if column.expression.trim().is_empty() {
                            rgb(theme.text_muted)
                        } else if parsed.is_ok() {
                            rgb(theme.success)
                        } else {
                            rgb(theme.danger)
                        })
                        .child(match parsed {
                            Err(_) if column.expression.trim().is_empty() => String::new(),
                            Ok(expr) => {
                                let names = expr.referenced_columns();
                                if names.is_empty() {
                                    t!("grid.virtual.expression_ok").to_string()
                                } else {
                                    format!(
                                        "{}: {}",
                                        t!("grid.virtual.expression_ok"),
                                        names.join(", ")
                                    )
                                }
                            }
                            Err(error) => {
                                format!("{}: {error}", t!("grid.virtual.expression_error"))
                            }
                        }),
                );
            }
        } else {
            right = right.child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.editor_bg))
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.virtual.select_hint").to_string()),
            );
        }
        if let Some(error) = dialog.error.as_ref() {
            right = right.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }
        let left = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(240.0))
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text_muted))
                            .child(t!("grid.virtual.columns_list").to_string()),
                    )
                    .child(div().flex_1())
                    .child(ui::plain_button(
                        "virtual-column-add",
                        "+".to_string(),
                        true,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.virtual_column_add(cx)),
                    ))
                    .child(ui::plain_button(
                        "virtual-column-remove",
                        "−".to_string(),
                        dialog.selected.is_some(),
                        theme,
                        cx.listener(|this, _event, _window, cx| this.virtual_column_remove(cx)),
                    )),
            )
            .child(columns_list);
        div()
            .flex()
            .flex_row()
            .gap_3()
            .w_full()
            .child(left)
            .child(right)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    fn vcolumn(name: &str, expression: &str) -> VirtualColumn {
        VirtualColumn {
            name: name.to_string(),
            expression: expression.to_string(),
        }
    }

    #[test]
    fn virtual_column_validation_rejects_bad_definitions() {
        // Names are trimmed, deduplicated case-insensitively and must be non-empty; expressions
        // must be non-empty and parse.
        assert!(validate_virtual_columns(&[]).is_ok());
        let trimmed = validate_virtual_columns(&[vcolumn(" total ", " price * 2 ")]).expect("ok");
        assert_eq!(trimmed[0].name, "total");
        assert_eq!(trimmed[0].expression, "price * 2");

        assert!(validate_virtual_columns(&[vcolumn("  ", "1")]).is_err());
        assert!(validate_virtual_columns(&[vcolumn("a", "")]).is_err());
        assert!(validate_virtual_columns(&[vcolumn("a", "1 +")]).is_err());
        assert!(
            validate_virtual_columns(&[vcolumn("a", "1"), vcolumn("A", "2")]).is_err(),
            "duplicate names are rejected case-insensitively"
        );
        assert!(
            validate_virtual_columns(&[vcolumn("a", "1"), vcolumn("b", "2")]).is_ok(),
            "distinct names pass"
        );
    }

    #[test]
    fn virtual_sort_values_follow_dbeaver_comparison() {
        use std::cmp::Ordering;
        // NULL sorts after non-NULL values ascending (DBeaver DBUtils.compareDataValues).
        assert_eq!(
            compare_virtual_sort_values(&CellValue::Null, &CellValue::Text("a".into())),
            Ordering::Greater
        );
        assert_eq!(
            compare_virtual_sort_values(&CellValue::Float(2.0), &CellValue::Text("10".into())),
            Ordering::Less
        );
        assert_eq!(
            compare_virtual_sort_values(
                &CellValue::Text("Apple".into()),
                &CellValue::Text("banana".into())
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_virtual_sort_values(&CellValue::Null, &CellValue::Null),
            Ordering::Equal
        );
    }

    #[test]
    fn virtual_structure_key_needs_a_real_table() {
        assert_eq!(
            virtual_structure_key("conn", "db", "public.users"),
            Some("conn\u{1f}db\u{1f}public.users".to_string())
        );
        assert_eq!(virtual_structure_key("", "db", "users"), None);
        assert_eq!(virtual_structure_key("conn", "db", ""), None);
    }

    #[test]
    fn virtual_foreign_keys_convert_to_reference_definitions() {
        let vfk = VirtualForeignKey {
            name: "FK_users".to_string(),
            columns: vec!["user_id".to_string()],
            referenced_table: "public.users".to_string(),
            referenced_columns: vec!["id".to_string()],
        };
        let def = virtual_foreign_key_def(&vfk).expect("definition");
        assert_eq!(def.name, "FK_users");
        assert_eq!(def.columns, vec!["user_id"]);
        assert_eq!(def.referenced_schema, "public");
        assert_eq!(def.referenced_table, "users");
        assert_eq!(def.referenced_columns, vec!["id"]);
        let bare = VirtualForeignKey {
            referenced_table: "users".to_string(),
            ..vfk.clone()
        };
        let def = virtual_foreign_key_def(&bare).expect("bare");
        assert_eq!(def.referenced_schema, "");
        assert_eq!(def.referenced_table, "users");
        let broken = VirtualForeignKey {
            referenced_columns: vec![],
            ..vfk
        };
        assert!(virtual_foreign_key_def(&broken).is_none());
    }

    #[test]
    fn virtual_keys_resolve_columns_case_insensitively() {
        let table = names(&["id", "code", "region"]);
        let key = VirtualUniqueKey {
            name: "KEY_1".to_string(),
            columns: names(&["CODE", "region"]),
        };
        assert_eq!(
            resolve_key_columns(&table, &key),
            names(&["code", "region"])
        );
        let missing = VirtualUniqueKey {
            name: "KEY_2".to_string(),
            columns: names(&["code", "nope"]),
        };
        assert!(resolve_key_columns(&table, &missing).is_empty());
        let duplicate = VirtualUniqueKey {
            name: "KEY_3".to_string(),
            columns: names(&["code", "CODE"]),
        };
        assert!(resolve_key_columns(&table, &duplicate).is_empty());
    }

    #[test]
    fn validation_normalizes_and_rejects_bad_virtual_keys_and_fks() {
        let table = names(&["id", "code", "user_id"]);
        let keys = validate_unique_keys(
            &[VirtualUniqueKey {
                name: " KEY_1 ".to_string(),
                columns: names(&["CODE"]),
            }],
            &table,
        )
        .expect("valid key");
        assert_eq!(keys[0].name, "KEY_1");
        assert_eq!(keys[0].columns, names(&["code"]));
        assert!(
            validate_unique_keys(
                &[VirtualUniqueKey {
                    name: "".to_string(),
                    columns: names(&["code"])
                }],
                &table
            )
            .is_err()
        );
        assert!(
            validate_unique_keys(
                &[VirtualUniqueKey {
                    name: "K".to_string(),
                    columns: vec![]
                }],
                &table
            )
            .is_err()
        );
        assert!(
            validate_unique_keys(
                &[
                    VirtualUniqueKey {
                        name: "K".to_string(),
                        columns: names(&["code"])
                    },
                    VirtualUniqueKey {
                        name: "k".to_string(),
                        columns: names(&["id"])
                    }
                ],
                &table
            )
            .is_err()
        );
        let fks = validate_virtual_foreign_keys(
            &[VirtualForeignKey {
                name: "FK".to_string(),
                columns: names(&["USER_ID"]),
                referenced_table: " public.users ".to_string(),
                referenced_columns: names(&["id"]),
            }],
            &table,
        )
        .expect("valid fk");
        assert_eq!(fks[0].columns, names(&["user_id"]));
        assert_eq!(fks[0].referenced_table, "public.users");
        let mismatch = VirtualForeignKey {
            name: "FK".to_string(),
            columns: names(&["user_id", "code"]),
            referenced_table: "users".to_string(),
            referenced_columns: names(&["id"]),
        };
        assert!(validate_virtual_foreign_keys(&[mismatch], &table).is_err());
        let unknown = VirtualForeignKey {
            name: "FK".to_string(),
            columns: names(&["missing"]),
            referenced_table: "users".to_string(),
            referenced_columns: names(&["id"]),
        };
        assert!(validate_virtual_foreign_keys(&[unknown], &table).is_err());
    }
}

//! DBeaver's result-grid editing operations that work over the selection: Copy from row above /
//! below (DBeaver's `ResultSetViewer.copyRowValues`), Cut (`Edit.Cut`), Set to default
//! (`CMD_CELL_SET_DEFAULT` + the JDBC value-handler default generators), Reset cell changes
//! (`CMD_CELL_RESET`) and Reject changes (`CMD_REJECT_CHANGES`).

use super::*;

/// The value kind a column's default generator produces (DBeaver's `DBDValueDefaultGenerator`:
/// string → empty string, number → zero, boolean → false, datetime → current time).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CellDefaultKind {
    EmptyString,
    Zero,
    False,
    CurrentTime,
}

impl CellDefaultKind {
    pub(super) fn label(self) -> String {
        match self {
            CellDefaultKind::EmptyString => t!("grid.set_default_empty_string").to_string(),
            CellDefaultKind::Zero => t!("grid.set_default_zero").to_string(),
            CellDefaultKind::False => t!("grid.set_default_false").to_string(),
            CellDefaultKind::CurrentTime => t!("grid.set_default_current_time").to_string(),
        }
    }
}

/// Whether a column supports DBeaver's Set to default and which value it generates. Returns the
/// kind plus the text staged into the cell.
pub(super) fn cell_default(
    data_type: &str,
    dialect: DriverDialect,
) -> Option<(CellDefaultKind, String)> {
    if is_boolean_data_type(data_type) {
        let native_bool = data_type.to_ascii_lowercase().contains("bool")
            && !matches!(dialect, DriverDialect::Sqlite);
        let value = if native_bool { "false" } else { "0" };
        return Some((CellDefaultKind::False, value.to_string()));
    }
    if is_numeric_data_type(data_type) {
        return Some((CellDefaultKind::Zero, "0".to_string()));
    }
    if is_datetime_data_type(data_type) {
        let base = data_type
            .split(['(', ' ', '\t'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let format = if base.starts_with("time") {
            "%H:%M:%S"
        } else if is_temporal_type(data_type) && !temporal_has_time_for_dialect(data_type, dialect)
        {
            "%Y-%m-%d"
        } else {
            "%Y-%m-%d %H:%M:%S"
        };
        let now = chrono::Local::now().format(format).to_string();
        return Some((CellDefaultKind::CurrentTime, now));
    }
    // JDBCStringValueHandler covers the character family; other kinds (binary, json, uuid) have
    // no default generator in DBeaver.
    let lower = data_type.to_ascii_lowercase();
    if lower.contains("char") || lower.contains("text") || lower.contains("clob") {
        return Some((CellDefaultKind::EmptyString, String::new()));
    }
    None
}

impl GridView {
    /// The logical cells (display row, display column) currently selected in either the grid or
    /// the record view, clipped to loaded rows/columns.
    fn selected_edit_cells(&self) -> Vec<(usize, usize)> {
        let rows = self.display_row_count();
        let cols = self.state.visible_columns;
        self.effective_logical_selection()
            .map(|selection| selection.cells())
            .unwrap_or_default()
            .into_iter()
            .filter(|&(row, col)| row < rows && col < cols)
            .collect()
    }

    /// Stage one value into a logical cell, keeping the edit map free of no-op entries and
    /// recording the old value in `action` for undo. `None` is an explicit SQL NULL.
    pub(super) fn stage_cell_value(
        &mut self,
        row: usize,
        col: usize,
        value: Option<String>,
        action: &mut EditAction,
    ) {
        if self
            .state
            .columns
            .get(col)
            .is_some_and(|column| column.generated)
        {
            return;
        }
        match self.row_at(row) {
            Some(GridRow::Data(data)) => {
                let previous = self.state.edits.get(&(data, col)).cloned();
                let page_value = self
                    .state
                    .rows
                    .get(data)
                    .and_then(|values| values.get(self.state.source_col(col)))
                    .and_then(CellValue::as_edit_value);
                let current = previous.clone().unwrap_or_else(|| page_value.clone());
                if current == value {
                    return;
                }
                action.push(((data, col), previous));
                if value == page_value {
                    // Writing the page's own value back over a staged edit restores it.
                    self.state.edits.remove(&(data, col));
                } else {
                    self.state.edits.insert((data, col), value);
                }
            }
            Some(GridRow::Insert(index)) => {
                if let Some(insert) = self.inserts.get_mut(index) {
                    insert.values.insert(col, value);
                }
            }
            Some(GridRow::ComplexChild { .. }) | None => {}
        }
    }

    pub(super) fn push_edit_action(&mut self, action: EditAction) {
        if action.is_empty() {
            return;
        }
        self.state.redo.clear();
        self.state.undo.push(action);
        if self.state.undo.len() > 256 {
            self.state.undo.remove(0);
        }
    }

    /// DBeaver's Copy from row above / below (`ResultSetViewer.copyRowValues`): the selection's
    /// rows are grouped into runs of consecutive visual rows; for each run the source is the row
    /// above/below a single selected row, or the first/last row of a multi-row run. Every selected
    /// column (except generated/auto-increment ones) is copied from that source row into the other
    /// rows of the run.
    pub(super) fn copy_row_values(&mut self, from_above: bool, cx: &mut Context<'_, Self>) {
        if !self.state.editable
            || self.state.loading
            || self.busy.is_some()
            || self.state.visible_columns == 0
        {
            return;
        }
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        let Some(selection) = self.effective_logical_selection() else {
            return;
        };
        let row_count = self.display_row_count();
        let rows: Vec<usize> = selection
            .row_indices()
            .into_iter()
            .filter(|&row| row < row_count)
            .collect();
        let columns: Vec<usize> = selection
            .col_indices()
            .into_iter()
            .filter(|&col| col < self.state.visible_columns)
            .filter(|&col| {
                self.state
                    .columns
                    .get(col)
                    .is_none_or(|column| !column.generated && !column.auto_increment)
            })
            .collect();
        if rows.is_empty() || columns.is_empty() {
            return;
        }
        let mut partitions: Vec<(usize, usize)> = Vec::new();
        for row in rows {
            match partitions.last_mut() {
                Some((_, end)) if *end + 1 == row => *end = row,
                _ => partitions.push((row, row)),
            }
        }
        let mut action = Vec::new();
        for (start, end) in partitions {
            let source_row = if start == end {
                let row = start as isize + if from_above { -1 } else { 1 };
                if row < 0 || row >= row_count as isize {
                    // DBeaver breaks out of the whole loop on an out-of-range source row.
                    break;
                }
                row as usize
            } else if from_above {
                start
            } else {
                end
            };
            for target_row in start..=end {
                if target_row == source_row {
                    continue;
                }
                for &col in &columns {
                    let value = self.cell_edit_value(source_row, col);
                    self.stage_cell_value(target_row, col, value, &mut action);
                }
            }
        }
        self.push_edit_action(action);
        cx.notify();
    }

    /// Ctrl+X: DBeaver's `EDIT_CUT` copies the selection (quoted cells) and stages SQL NULL into
    /// every writable selected cell, undoably.
    pub(super) fn cut_selection(&mut self, cx: &mut Context<'_, Self>) {
        if !self.state.editable || self.state.visible_columns == 0 {
            return;
        }
        self.copy_selection(cx);
        let cells = self.selected_edit_cells();
        self.set_cells_null(cells, cx);
    }

    /// Ctrl+Backspace: DBeaver's Set to default, generated from the column's data type (string →
    /// empty string, number → zero, boolean → false, datetime → current time).
    pub(super) fn set_selection_default(&mut self, cx: &mut Context<'_, Self>) {
        if !self.state.editable {
            return;
        }
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        let cells = self.selected_edit_cells();
        if cells.is_empty() {
            return;
        }
        let dialect = self.state.dialect;
        let mut action = Vec::new();
        for (row, col) in cells {
            let Some(column) = self.state.columns.get(col) else {
                continue;
            };
            let Some((_, value)) = cell_default(&column.data_type, dialect) else {
                continue;
            };
            self.stage_cell_value(row, col, Some(value), &mut action);
        }
        self.push_edit_action(action);
        cx.notify();
    }

    /// Esc: DBeaver's Reset cell changes (`CMD_CELL_RESET`) puts every selected cell back to its
    /// original value, leaving the other pending edits alone.
    pub(super) fn reset_selection_changes(&mut self, cx: &mut Context<'_, Self>) {
        let cells = self.selected_edit_cells();
        if cells.is_empty() {
            return;
        }
        let mut action = Vec::new();
        let mut changed = false;
        for (row, col) in cells {
            match self.row_at(row) {
                Some(GridRow::Data(data)) => {
                    if let Some(previous) = self.state.edits.remove(&(data, col)) {
                        action.push(((data, col), Some(previous)));
                        changed = true;
                    }
                }
                Some(GridRow::Insert(index)) => {
                    if let Some(insert) = self.inserts.get_mut(index)
                        && insert.values.remove(&col).is_some()
                    {
                        changed = true;
                    }
                }
                Some(GridRow::ComplexChild { .. }) | None => {}
            }
        }
        if !changed {
            return;
        }
        self.push_edit_action(action);
        cx.notify();
    }

    /// Ctrl+R: DBeaver's Reject changes drops every staged edit, delete and pending insert and
    /// clears the undo history, keeping the current selection.
    pub(super) fn reject_changes(&mut self, cx: &mut Context<'_, Self>) {
        if !self.has_pending_changes() && self.state.deletes.is_empty() {
            return;
        }
        self.state.edits.clear();
        self.state.deletes.clear();
        self.inserts.clear();
        self.state.undo.clear();
        self.state.redo.clear();
        self.fill_drag = None;
        self.date_picker = None;
        self.enum_menu = None;
        self.open_row_after_save = None;
        cx.notify();
    }
}

use super::*;
use crate::session::display_table_path;
use dbear_core::{RowChange, RowChangeKind, RowChanges, render_change_sql};

impl GridView {
    pub(super) fn date_picker_today(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let now = chrono::Local::now().naive_local();
        let Some(picker) = self.date_picker.as_ref() else {
            return;
        };
        let calendar = picker.calendar.clone();
        let time_field = picker.time_field.clone();
        if let Some(today) = NaiveDate::from_ymd_opt(now.year(), now.month(), now.day()) {
            calendar.update(cx, |calendar, cx| {
                calendar.set_date(picker_date(today), window, cx)
            });
        }
        if let Some(field) = time_field
            && let Some(time) = NaiveTime::from_hms_opt(now.hour(), now.minute(), now.second())
        {
            field.update(cx, |field, cx| {
                field.set_time(picker_time(time), window, cx)
            });
        }
        cx.notify();
    }

    /// Close the picker after accepting its value. The value is written into the in-place editor
    /// and focus returns there, so the date/time cell behaves like the other cell editors: the
    /// change is committed only when the editor loses focus, Enter is pressed, or the bottom
    /// commit button is clicked — never merely by confirming the picker.
    pub(super) fn date_picker_ok(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.date_picker.is_none() {
            return;
        }
        self.sync_date_picker_to_editor(cx);
        self.date_picker = None;
        if let Some(editor) = self.cell_editor.as_ref() {
            let focus = editor.input.read(cx).focus_handle();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub(super) fn date_picker_cancel(&mut self, cx: &mut Context<'_, Self>) {
        self.date_picker = None;
        self.cancel_editor(cx);
    }

    /// Save: stage the in-place editor (if any), then write every pending insert, edit and
    /// staged delete. This is the only path that reaches the database — nothing is auto-saved.
    pub(super) fn save_grid(&mut self, cx: &mut Context<'_, Self>) {
        // A save already in flight still owns the staged edits, inserts and deletes: the page
        // has not reloaded yet, so writing them again would repeat its inserts (a double-click
        // on Save inserted the same new record twice).
        if self.saving || self.busy.is_some() {
            return;
        }
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        // A pending new row with an empty required field (`NOT NULL`, no default, nothing typed
        // in) cannot be saved: name the missing columns, put the caret on the first one and keep
        // the row pending.
        let incomplete = self.inserts.iter().enumerate().find_map(|(index, insert)| {
            let missing: Vec<usize> = self
                .state
                .columns
                .iter()
                .enumerate()
                .filter(|(col, _)| {
                    self.new_row_column(*col)
                        .is_some_and(|column| column.required)
                        && !matches!(insert.values.get(col), Some(Some(_)))
                })
                .map(|(col, _)| col)
                .collect();
            (!missing.is_empty()).then_some((index, missing))
        });
        if let Some((index, missing)) = incomplete {
            let names: Vec<String> = missing
                .iter()
                .map(|&col| self.state.columns[col].name.clone())
                .collect();
            if let Some(row) = self.insert_display_row(index)
                && let Some(&first) = missing
                    .iter()
                    .find(|&&col| col < self.state.visible_columns)
            {
                if self.record_view.is_some() {
                    self.exit_record_view(cx);
                }
                self.grid_select_cell((row, first), None, cx);
            }
            self.show_toast(
                ToastKind::Error,
                t!("grid.missing_required", fields = names.join(", ")).to_string(),
                cx,
            );
            return;
        }
        // Statement order follows DBeaver's persister: deletes, then inserts, then updates, so a
        // primary key can move between rows within one save.
        let changes = RowChanges {
            deletes: self.collect_deletes(),
            inserts: self.collect_inserts(),
            updates: self.collect_updates(),
        };
        let pending = !changes.deletes.is_empty()
            || !changes.inserts.is_empty()
            || !changes.updates.is_empty();
        // DBeaver's `confirmDataChange` connection-type setting: a production connection
        // previews the save before anything is written, and the confirmation hands the whole
        // payload back to this grid.
        if pending && self.state.production {
            let grid = cx.entity();
            let connection_name = self.state.connection_name.clone();
            let database = self.state.database.clone();
            let table = self.state.table.clone();
            let inserts = changes.inserts.len();
            let updates = changes.updates.len();
            let deletes = changes.deletes.len();
            if let Some(app) = self.app.upgrade() {
                app.update(cx, |app, cx| {
                    app.production_save = Some(ProductionSaveGuard {
                        grid,
                        connection_name,
                        database,
                        table,
                        inserts,
                        updates,
                        deletes,
                        changes,
                    });
                    cx.notify();
                });
            }
            return;
        }
        self.flush_changes(changes, true, true, cx);
    }

    /// Build the pending insert rows as engine-agnostic [`RowInsert`]s.
    fn collect_inserts(&self) -> Vec<RowInsert> {
        self.inserts
            .iter()
            .map(|row| RowInsert {
                values: row
                    .values
                    .iter()
                    .map(|(&col, value)| (self.state.columns[col].name.clone(), value.clone()))
                    .collect(),
            })
            .collect()
    }

    /// The display columns that identify a row for an `UPDATE`/`DELETE`: the primary key, the
    /// first usable virtual unique key, or every column when the table has neither.
    pub(super) fn key_columns(&self) -> Vec<usize> {
        self.effective_key_columns()
    }

    /// Build one page row's pending edits as an engine-agnostic [`RowUpdate`].
    fn update_for_row(&self, row: usize) -> Option<RowUpdate> {
        let row_values = self.state.rows.get(row)?;
        let key_columns = self.key_columns();
        let set: Vec<(String, Option<String>)> = self
            .state
            .edits
            .iter()
            .filter(|((edited_row, _), _)| *edited_row == row)
            .filter_map(|(&(_, col), value)| {
                self.state
                    .columns
                    .get(col)
                    .map(|column| (column.name.clone(), value.clone()))
            })
            .collect();
        if set.is_empty() {
            return None;
        }
        let keys: Vec<(String, Option<String>)> = match self.state.row_keys.get(row) {
            Some(keys) if !keys.is_empty() => keys
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
            _ => key_columns
                .iter()
                .filter_map(|&col| {
                    Some((
                        self.state.columns.get(col)?.name.clone(),
                        row_values
                            .get(self.state.source_col(col))
                            .and_then(|value| value.as_edit_value()),
                    ))
                })
                .collect(),
        };
        Some(RowUpdate { set, keys })
    }

    /// The `UPDATE` the pending edits will run, for the grid's status line. The active record is
    /// previewed; when it has no edits of its own, the first edited row stands in so a bulk change
    /// still shows its statement instead of the page's `SELECT`.
    pub(super) fn pending_update_sql(&self) -> Option<String> {
        if self.state.edits.is_empty() || self.state.table.is_empty() {
            return None;
        }
        let active = self
            .state
            .selection
            .as_ref()
            .and_then(|selection| self.row_at(selection.active_cursor().0));
        let row = match active {
            Some(GridRow::Data(row)) if self.state.edits.keys().any(|&(r, _)| r == row) => row,
            _ => self
                .state
                .edits
                .keys()
                .map(|(row, _)| row)
                .next()
                .copied()?,
        };
        let update = self.update_for_row(row)?;
        let table = display_table_path(self.state.dialect, &self.state.database, &self.state.table);
        let change = RowChange {
            kind: RowChangeKind::Update,
            keys: update.keys,
            values: update.set,
            changes: Vec::new(),
        };
        Some(render_change_sql(&table, &change, self.state.dialect))
    }

    /// The `DELETE` the staged row deletions will run, for the grid's status line: the first
    /// staged row stands in, so the pending statement is visible before Save.
    pub(super) fn pending_delete_sql(&self) -> Option<String> {
        if self.state.deletes.is_empty() || self.state.table.is_empty() {
            return None;
        }
        let row = *self.state.deletes.iter().next()?;
        let keys = self.row_keys(row);
        if keys.is_empty() {
            return None;
        }
        let table = display_table_path(self.state.dialect, &self.state.database, &self.state.table);
        let change = RowChange {
            kind: RowChangeKind::Delete,
            keys,
            values: Vec::new(),
            changes: Vec::new(),
        };
        Some(render_change_sql(&table, &change, self.state.dialect))
    }

    /// Build the pending existing-row edits as engine-agnostic [`RowUpdate`]s.
    fn collect_updates(&self) -> Vec<RowUpdate> {
        let rows: BTreeSet<usize> = self.state.edits.keys().map(|&(row, _)| row).collect();
        rows.into_iter()
            .filter_map(|row| self.update_for_row(row))
            .collect()
    }

    /// One page row's identifying keys for an `UPDATE`/`DELETE`: the driver-supplied row identity
    /// when the page carries one (e.g. Oracle `ROWID`), else the primary key, or every column when
    /// the table has none. Empty when the row is out of range.
    pub(super) fn row_keys(&self, row: usize) -> Vec<(String, Option<String>)> {
        if let Some(keys) = self.state.row_keys.get(row)
            && !keys.is_empty()
        {
            return keys
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect();
        }
        let Some(values) = self.state.rows.get(row) else {
            return Vec::new();
        };
        self.key_columns()
            .iter()
            .filter_map(|&col| {
                values
                    .get(self.state.source_col(col))
                    .map(|value| (self.state.columns[col].name.clone(), value.as_edit_value()))
            })
            .collect()
    }

    /// The staged deletes as the `DELETE`s' key sets, in row order.
    fn collect_deletes(&self) -> Vec<Vec<(String, Option<String>)>> {
        self.state
            .deletes
            .iter()
            .filter_map(|&row| {
                let keys = self.row_keys(row);
                (!keys.is_empty()).then_some(keys)
            })
            .collect()
    }

    /// Write the pending deletes, inserts and updates as one unit, then reload the page.
    /// `notify_saved` is set by the explicit Save path (button / Ctrl+S), the only write path, so
    /// every write that reaches the database confirms itself.
    pub(super) fn flush_changes(
        &mut self,
        changes: RowChanges,
        notify_saved: bool,
        show_busy: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.saving {
            return;
        }
        if changes.inserts.is_empty() && changes.updates.is_empty() && changes.deletes.is_empty() {
            self.busy = None;
            if notify_saved {
                self.show_toast(ToastKind::Info, t!("grid.no_changes").to_string(), cx);
            }
            return;
        }

        let connection = self.state.connection.clone();
        let connection_name = self.state.connection_name.clone();
        let database = self.state.database.clone();
        let audit_database = database.clone();
        let table = self.state.table.clone();
        let runtime = self.runtime.clone();
        let started = std::time::Instant::now();
        // The audit trail records the save as one statement-shaped entry (DBeaver logs each
        // statement; the save is one unit here). Computed up front: the payload moves into the
        // write task.
        let summary = format!(
            "-- grid save {database}.{table}: {} insert(s), {} update(s), {} delete(s)",
            changes.inserts.len(),
            changes.updates.len(),
            changes.deletes.len()
        );
        let rows = (changes.inserts.len() + changes.updates.len() + changes.deletes.len()) as u64;
        self.saving = true;
        if show_busy {
            self.busy = Some(t!("grid.saving_changes").to_string());
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move {
                    connection
                        .apply_row_changes(&database, &table, &changes)
                        .await
                })
                .await
                .map_err(Error::other)
                .and_then(|inner| inner);

            let _ = this.update(cx, |grid, cx| {
                grid.saving = false;
                grid.busy = None;
                let elapsed = started.elapsed();
                match result {
                    Ok(()) => {
                        if let Some(app) = grid.app.upgrade() {
                            app.update(cx, |app, _cx| {
                                app.audit_statement(
                                    &connection_name,
                                    Some(audit_database.as_str()),
                                    &summary,
                                    rows,
                                    elapsed,
                                    None,
                                );
                            });
                        }
                        if notify_saved {
                            grid.show_toast(ToastKind::Success, t!("grid.saved").to_string(), cx);
                        }
                        grid.reload_after_write(cx);
                    }
                    Err(error) => {
                        // The save is one transaction: on any failure the engine rolled
                        // everything back, so nothing committed and every staged edit, insert
                        // and delete stays exactly as the user left it for the next Save.
                        grid.open_row_after_save = None;
                        let message = match &error {
                            Error::Query(text) => text.clone(),
                            other => other.to_string(),
                        };
                        if let Some(app) = grid.app.upgrade() {
                            app.update(cx, |app, _cx| {
                                app.audit_statement(
                                    &connection_name,
                                    Some(audit_database.as_str()),
                                    &summary,
                                    0,
                                    elapsed,
                                    Some(&message),
                                );
                            });
                        }
                        grid.state.error = Some(message.clone());
                        grid.show_error(message, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn cancel_edits(&mut self, cx: &mut Context<'_, Self>) {
        self.state.edits.clear();
        self.state.deletes.clear();
        self.inserts.clear();
        self.state.undo.clear();
        self.state.redo.clear();
        self.state.selection = None;
        self.cell_editor = None;
        self.cell_editor_blur_subscription = None;
        self.date_picker = None;
        self.enum_menu = None;
        self.open_row_after_save = None;
        self.fill_drag = None;
        cx.notify();
    }

    pub(super) fn open_delete_confirm(&mut self, cx: &mut Context<'_, Self>) {
        if self.busy.is_some() {
            return;
        }
        self.stage_delete_rows(cx);
    }

    /// Stage the current selection for deletion: pending insert rows are discarded outright (they
    /// are not in the database yet), and each selected page row's staged-delete flag is toggled.
    /// Nothing reaches the database here — the rows are drawn with a red tint and the actual
    /// `DELETE`s run on 保存, which is the explicit confirmation. Toggling an already-staged row
    /// again un-marks it, so a mis-click is undone the same way.
    ///
    /// Kept apart from [`Self::open_delete_confirm`] so a context-menu handler, which already
    /// runs inside `AppView::update`, can stage without re-entering `AppView` — that re-entrant
    /// update aborted the app when 删除记录 was clicked.
    pub(super) fn stage_delete_rows(&mut self, cx: &mut Context<'_, Self>) {
        // Deletion needs a real target table, which only editable grids (a table page, or a query
        // grid with an inferred single table) have.
        if !self.state.editable {
            return;
        }
        let selected_rows = self.selected_display_rows();
        if selected_rows.is_empty() {
            return;
        }
        let mut inserts = Vec::new();
        let mut toggled = false;
        for row in selected_rows {
            match self.row_at(row) {
                // Pending insert rows are not in the database yet: discard them outright.
                Some(GridRow::Insert(index)) => inserts.push(index),
                Some(GridRow::Data(row)) => {
                    if self.state.deletes.remove(&row) {
                        toggled = true;
                    } else if !self.row_keys(row).is_empty() {
                        // Only rows a DELETE can identify (a primary key, or every column when
                        // there is none) can be staged; the others are silently skipped.
                        self.state.deletes.insert(row);
                        // Their pending edits are gone with the row; drop them so Save neither
                        // UPDATEs a row it is about to DELETE nor counts it twice.
                        self.state.edits.retain(|&(edited, _), _| edited != row);
                        toggled = true;
                    }
                }
                Some(GridRow::ComplexChild { .. }) | None => {}
            }
        }
        // Highest insert index first, so the remaining indices stay valid.
        inserts.sort_unstable();
        inserts.dedup();
        for index in inserts.into_iter().rev() {
            if index < self.inserts.len() {
                self.inserts.remove(index);
                toggled = true;
            }
        }
        if toggled {
            cx.notify();
        }
    }

    /// Surface a transient notification through the app. Safe from a grid update: `AppView` is a
    /// different entity, and the notification reaches the window on the next render.
    pub(super) fn show_toast(&self, kind: ToastKind, message: String, cx: &mut Context<'_, Self>) {
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| app.toast(kind, message, cx));
        }
    }

    /// Like [`Self::show_toast`], but in the refresh slot: a new refresh replaces the previous
    /// one instead of stacking a second box.
    pub(super) fn show_refresh_toast(
        &self,
        kind: ToastKind,
        message: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| app.refresh_toast(kind, message, cx));
        }
    }

    /// Surface a query error in the app-level error dialog.
    pub(super) fn show_error(&self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.error_dialog = Some(message);
                cx.notify();
            });
        }
    }
}

//! The 属性 columns page's edit mode (表属性 → 列): a DBeaver-style editable column grid over the
//! same [`dbear_core::TableSchema`] the table designer uses, so name/type/length/default/comment
//! edits, added and dropped columns and the 非空/主键/自增 toggles produce the engine's own
//! dialect `ALTER` (through `Connection::table_schema_script` + `save_table_schema`) on save.

use super::*;
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::{DialogButtonProps, DialogEntrance};

/// Which text cell of a columns-page row is open for editing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PropsColumnField {
    Name,
    DataType,
    Length,
    Decimals,
    Default,
    Comment,
}

/// A flag checkbox on a columns-page row.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PropsColumnFlag {
    Nullable,
    PrimaryKey,
    AutoIncrement,
}

/// The columns-page edit grid's layout: `(label, width)` pairs (`0.0` = stretch).
fn props_edit_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.columns.name").to_string(), 200.0),
        (t!("grid.columns.type").to_string(), 150.0),
        (t!("grid.props.col_length").to_string(), 60.0),
        (t!("grid.props.col_decimals").to_string(), 50.0),
        (t!("grid.props.col_default").to_string(), 220.0),
        (t!("grid.columns.comment").to_string(), 0.0),
        (t!("grid.props.col_not_null").to_string(), 48.0),
        ("PK".to_string(), 48.0),
        (t!("grid.props.col_identity").to_string(), 48.0),
    ]
}

/// Read one text cell of a column definition.
fn props_field_value(column: &dbear_core::ColumnDef, field: PropsColumnField) -> String {
    match field {
        PropsColumnField::Name => column.name.clone(),
        PropsColumnField::DataType => column.data_type.clone(),
        PropsColumnField::Length => column.length.clone(),
        PropsColumnField::Decimals => column.decimals.clone(),
        PropsColumnField::Default => column.default.clone(),
        PropsColumnField::Comment => column.comment.clone(),
    }
}

/// Write one text cell of a column definition.
fn set_props_field_value(column: &mut dbear_core::ColumnDef, field: PropsColumnField, text: &str) {
    match field {
        PropsColumnField::Name => column.name = text.to_string(),
        PropsColumnField::DataType => column.data_type = text.to_string(),
        PropsColumnField::Length => column.length = text.to_string(),
        PropsColumnField::Decimals => column.decimals = text.to_string(),
        PropsColumnField::Default => column.default = text.to_string(),
        PropsColumnField::Comment => column.comment = text.to_string(),
    }
}

/// The first validation problem in the working copy, if any: an empty name or a duplicate one.
fn props_invalid_column(columns: &[dbear_core::ColumnDef]) -> Option<(usize, String)> {
    for (row, column) in columns.iter().enumerate() {
        if column.name.trim().is_empty() {
            return Some((row, t!("grid.props.name_required").to_string()));
        }
    }
    for row in 0..columns.len() {
        for other in row + 1..columns.len() {
            if columns[row].name == columns[other].name {
                return Some((other, t!("grid.props.name_duplicate").to_string()));
            }
        }
    }
    None
}

impl AppView {
    // ----- edit session lifecycle ---------------------------------------------------------

    /// 编辑: fetch the table's `TableSchema` (the designer's own data source) as the diff base
    /// and switch the columns page to the editable grid.
    pub(super) fn begin_props_columns_edit(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        if self.props_column_edits.contains_key(&grid_id) {
            return;
        }
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let (connection, database, table) = {
            let state = &grid.read(cx).state;
            // A query-result grid or a Redis key page has no editable table columns.
            if state.table.is_empty()
                || matches!(state.connection.driver_id().as_str(), "redis")
            {
                return;
            }
            (
                state.connection.clone(),
                state.database.clone(),
                state.table.clone(),
            )
        };
        self.props_column_edits
            .insert(grid_id, PropsColumnsEdit::Loading);
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = {
                let connection = connection.clone();
                let database = database.clone();
                let table = table.clone();
                match runtime
                    .spawn(async move { connection.table_schema(&database, &table).await })
                    .await
                {
                    Ok(inner) => inner,
                    Err(error) => Err(Error::other(error)),
                }
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(schema) => {
                        this.props_column_edits.insert(
                            grid_id,
                            PropsColumnsEdit::Ready(PropsColumnsReady {
                                original: schema.clone(),
                                working: schema,
                                selected: 0,
                                dirty: false,
                                saving: false,
                                status: None,
                            }),
                        );
                    }
                    Err(error) => {
                        this.props_column_edits.remove(&grid_id);
                        this.toast(ToastKind::Info, error.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 取消: drop the edit session (and any open cell editor); the page returns to read-only.
    pub(super) fn cancel_props_columns_edit(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        self.props_column_edits.remove(&grid_id);
        if self
            .props_cell_edit
            .as_ref()
            .is_some_and(|edit| edit.grid_id == grid_id)
        {
            self.close_props_cell_edit();
        }
        cx.notify();
    }

    /// 刷新: re-fetch the server schema, discarding the working copy's edits.
    pub(super) fn refresh_props_columns(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        self.close_props_cell_edit();
        self.props_column_edits.remove(&grid_id);
        self.begin_props_columns_edit(grid_id, cx);
    }

    // ----- row and cell edits -------------------------------------------------------------

    /// 添加列: append a fresh unnamed column and select it.
    pub(super) fn props_columns_add_row(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let mut name = String::new();
        let mut index = ready.working.columns.len() + 1;
        loop {
            name = format!("column_{index}");
            let taken = ready
                .working
                .columns
                .iter()
                .any(|column| column.name == name);
            if !taken {
                break;
            }
            index += 1;
        }
        ready.working.columns.push(dbear_core::ColumnDef {
            name,
            nullable: true,
            ..Default::default()
        });
        ready.selected = ready.working.columns.len() - 1;
        ready.dirty = true;
        ready.status = None;
        cx.notify();
    }

    /// 删除列: drop the selected column from the working copy.
    pub(super) fn props_columns_delete_row(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        if ready.selected >= ready.working.columns.len() {
            return;
        }
        ready.working.columns.remove(ready.selected);
        ready.selected = ready
            .selected
            .min(ready.working.columns.len().saturating_sub(1));
        ready.dirty = true;
        ready.status = None;
        cx.notify();
    }

    /// Select a row (a single click on any of its cells).
    pub(super) fn props_columns_select_row(
        &mut self,
        grid_id: u64,
        row: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        if ready.selected != row {
            ready.selected = row;
            cx.notify();
        }
    }

    /// Open an in-place text editor on one cell (a double click). Every keystroke writes
    /// straight into the working copy, so 保存 always sees the current text.
    pub(super) fn begin_props_cell_edit(
        &mut self,
        grid_id: u64,
        row: usize,
        field: PropsColumnField,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_props_cell_edit();
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let Some(column) = ready.working.columns.get(row) else {
            return;
        };
        let value = props_field_value(column, field);
        ready.selected = row;
        let theme = self.theme;
        let weak = cx.weak_entity();
        let change_weak = weak.clone();
        let submit_weak = weak.clone();
        let cancel_weak = weak.clone();
        let input = cx.new(move |cx| {
            TextInput::new(
                theme,
                value,
                TextInputOptions {
                    bare: true,
                    text_size: Some(12.0),
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, _cx| {
                // No notify per keystroke: the editor draws its own text; the toolbar reads the
                // working copy on demand.
                let _ = change_weak.update(_cx, |app, _cx| app.props_cell_edit_text(text));
            }))
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit_weak.update(cx, |app, cx| app.finish_props_cell_edit(cx));
            }))
            .on_cancel(Rc::new(move |_window, cx| {
                let _ = cancel_weak.update(cx, |app, cx| app.cancel_props_cell_edit(cx));
            }))
        });
        let focus = input.read(cx).focus_handle();
        input.update(cx, |input, cx| input.set_padding_left(0.0, cx));
        self.props_cell_edit = Some(PropsCellEdit {
            grid_id,
            row,
            field,
            input: input.clone(),
        });
        self.props_cell_blur = Some(cx.on_blur(&focus, window, |this, _window, cx| {
            this.finish_props_cell_edit(cx)
        }));
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Write a keystroke from the open cell editor into the working copy.
    fn props_cell_edit_text(&mut self, text: &str) {
        let Some(edit) = &self.props_cell_edit else {
            return;
        };
        let (row, field) = (edit.row, edit.field);
        let grid_id = edit.grid_id;
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id)
            && let Some(column) = ready.working.columns.get_mut(row)
        {
            set_props_field_value(column, field, text);
            ready.dirty = true;
            ready.status = None;
        }
    }

    /// Leave editing keeping the text (Enter or a click somewhere else).
    pub(super) fn finish_props_cell_edit(&mut self, cx: &mut Context<'_, Self>) {
        if self.props_cell_edit.is_none() {
            return;
        }
        self.close_props_cell_edit();
        cx.notify();
    }

    /// Esc: put the cell's text back the way it was and leave editing.
    pub(super) fn cancel_props_cell_edit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(edit) = self.props_cell_edit.as_ref() else {
            return;
        };
        let (grid_id, row, field) = (edit.grid_id, edit.row, edit.field);
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id)
            && let (Some(column), Some(original)) = (
                ready.working.columns.get_mut(row),
                ready.original.columns.get(row),
            )
        {
            let value = props_field_value(original, field);
            set_props_field_value(column, field, &value);
        }
        self.close_props_cell_edit();
        cx.notify();
    }

    /// Drop the cell editor state (the blur subscription goes with it).
    fn close_props_cell_edit(&mut self) {
        self.props_cell_blur = None;
        self.props_cell_edit = None;
    }

    /// Toggle one flag checkbox (非空 / 主键 / 自增).
    pub(super) fn toggle_props_column_flag(
        &mut self,
        grid_id: u64,
        row: usize,
        flag: PropsColumnFlag,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let Some(column) = ready.working.columns.get_mut(row) else {
            return;
        };
        match flag {
            PropsColumnFlag::Nullable => column.nullable = !column.nullable,
            PropsColumnFlag::PrimaryKey => {
                column.primary_key = !column.primary_key;
                if column.primary_key {
                    // A primary-key column is never null.
                    column.nullable = false;
                }
            }
            PropsColumnFlag::AutoIncrement => column.auto_increment = !column.auto_increment,
        }
        ready.dirty = true;
        ready.status = None;
        cx.notify();
    }

    // ----- save / preview -----------------------------------------------------------------

    /// 保存: build the engine-dialect change script from the diff and run it on the connection,
    /// exactly like the table designer's save.
    pub(super) fn save_props_columns(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        if ready.saving {
            return;
        }
        if let Some((row, message)) = props_invalid_column(&ready.working.columns) {
            ready.selected = row;
            ready.status = Some((false, message));
            cx.notify();
            return;
        }
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let (connection, database, table) = {
            let state = &grid.read(cx).state;
            (
                state.connection.clone(),
                state.database.clone(),
                state.table.clone(),
            )
        };
        let sql = connection.table_schema_script(
            &database,
            &table,
            Some(&ready.original),
            &ready.working,
        );
        if sql.trim().is_empty() {
            ready.dirty = false;
            ready.status = Some((true, t!("design.no_changes").to_string()));
            self.close_props_cell_edit();
            cx.notify();
            return;
        }
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) {
            ready.saving = true;
            ready.status = None;
        }
        let (original, working) = {
            let PropsColumnsEdit::Ready(ready) =
                self.props_column_edits.get(&grid_id).expect("just checked")
            else {
                unreachable!()
            };
            (ready.original.clone(), ready.working.clone())
        };
        self.close_props_cell_edit();
        cx.notify();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = {
                let connection = connection.clone();
                let database = database.clone();
                let table = table.clone();
                match runtime
                    .spawn(async move {
                        connection
                            .save_table_schema(&database, &table, Some(&original), &working)
                            .await
                    })
                    .await
                {
                    Ok(inner) => inner,
                    Err(error) => Err(Error::other(error)),
                }
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(PropsColumnsEdit::Ready(ready)) =
                    this.props_column_edits.get_mut(&grid_id)
                {
                    ready.saving = false;
                }
                match result {
                    Ok(()) => {
                        this.props_column_edits.remove(&grid_id);
                        this.props_cell_edit = None;
                        this.props_cell_blur = None;
                        // The server owns new text: reload the property document, the grid's
                        // own columns and the tree.
                        this.grid_table_properties.remove(&grid_id);
                        this.ensure_grid_table_properties(grid_id, cx);
                        this.refresh_table_grids(&connection, &database, &table, cx);
                        this.redraw_tree(cx);
                        this.toast(ToastKind::Success, t!("design.saved").to_string(), cx);
                    }
                    Err(error) => {
                        if let Some(PropsColumnsEdit::Ready(ready)) =
                            this.props_column_edits.get_mut(&grid_id)
                        {
                            ready.status = Some((
                                false,
                                format!("{}: {}", t!("grid.props.save_failed"), error),
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 生成SQL: preview the change script the save would run.
    pub(super) fn preview_props_columns_sql(
        &mut self,
        grid_id: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        if ready.saving {
            return;
        }
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let (connection, database, table) = {
            let state = &grid.read(cx).state;
            (
                state.connection.clone(),
                state.database.clone(),
                state.table.clone(),
            )
        };
        let sql = connection.table_schema_script(
            &database,
            &table,
            Some(&ready.original),
            &ready.working,
        );
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let theme = app.read(cx).theme;
            let copy_app = app.downgrade();
            let on_close = app.downgrade();
            let footer_close = app.downgrade();
            // The dialog closure is `Fn` (it re-renders), so each consumer gets its own copy —
            // `move`-ing `sql` itself out of it is refused.
            let sql_body = sql.clone();
            let sql_copy = sql.clone();
            dialog
                .entrance(DialogEntrance::Fade)
                .title(t!("grid.props.preview_title").to_string())
                .width(px(680.0))
                .centered()
                .content(move |content, _window, _cx| {
                    content.child(
                        div()
                            .id("props-preview-body")
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_h(px(420.0))
                            .overflow_y_scroll()
                            .px(px(10.0))
                            .py(px(8.0))
                            .text_size(px(12.0))
                            .text_color(rgb(theme.text))
                            .child(sql_body.clone()),
                    )
                })
                .footer(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .w_full()
                        .child(ui::button(
                            "props-preview-copy",
                            t!("grid.props.preview_copy").to_string(),
                            ButtonKind::Normal,
                            theme,
                            move |_event, _window, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    sql_copy.clone(),
                                ));
                                let _ = copy_app.update(cx, |app, cx| {
                                    app.toast(
                                        ToastKind::Success,
                                        t!("grid.props.preview_copied").to_string(),
                                        cx,
                                    );
                                });
                            },
                        ))
                        .child(ui::button(
                            "props-preview-close",
                            t!("form.close").to_string(),
                            ButtonKind::Normal,
                            theme,
                            move |_event, _window, cx| {
                                let _ = footer_close.update(cx, |_app, _cx| {});
                            },
                        )),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("form.close").to_string())
                        .on_ok(move |_, _, cx| {
                            let _ = on_close.update(cx, |_app, _cx| {});
                            true
                        }),
                )
        });
    }

    // ----- rendering ----------------------------------------------------------------------

    /// The columns page in edit mode: the editable grid plus the DBeaver-style action bar.
    pub(super) fn render_props_columns_edit(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return div().into_any_element();
        };
        let mut grid = div()
            .id("props-columns-edit")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        grid = grid.child(Self::props_header_row(theme, &props_edit_columns()));
        for (row, column) in ready.working.columns.iter().enumerate() {
            let selected = row == ready.selected;
            let mut line = div()
                .flex()
                .flex_row()
                .flex_none()
                .h(px(22.0))
                .items_center()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .when(selected, |style| style.bg(rgb(theme.tree_active_bg)));
            // 序号
            line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            for field in [
                PropsColumnField::Name,
                PropsColumnField::DataType,
                PropsColumnField::Length,
                PropsColumnField::Decimals,
                PropsColumnField::Default,
                PropsColumnField::Comment,
            ] {
                let width = props_edit_column_width(field);
                let editing_cell = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id && edit.row == row && edit.field == field
                    })
                    .map(|edit| edit.input.clone());
                let cell_weak = weak.clone();
                let cell_id = SharedString::from(format!(
                    "props-cell-{grid_id}-{row}-{}",
                    props_field_id(field)
                ));
                let cell = div()
                    .id(cell_id)
                    .flex_none()
                    .when(width > 0.0, |style| style.w(px(width)))
                    .when(width == 0.0, |style| style.flex_1().min_w(px(0.0)))
                    .h_full()
                    .flex()
                    .items_center()
                    .px_2()
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(move |event, window, cx| {
                        let _ = cell_weak.update(cx, |app, cx| {
                            if event.click_count() == 2 {
                                app.begin_props_cell_edit(grid_id, row, field, window, cx);
                            } else {
                                app.props_columns_select_row(grid_id, row, cx);
                            }
                        });
                    });
                let cell = match editing_cell {
                    Some(input) => cell.child(input),
                    None => {
                        let text = props_field_value(column, field);
                        cell.child(
                            div()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .when(text.is_empty(), |style| {
                                    style.text_color(rgb(theme.text_muted))
                                })
                                .child(text),
                        )
                    }
                };
                line = line.child(cell);
            }
            for flag in [
                PropsColumnFlag::Nullable,
                PropsColumnFlag::PrimaryKey,
                PropsColumnFlag::AutoIncrement,
            ] {
                let checked = match flag {
                    PropsColumnFlag::Nullable => column.nullable,
                    PropsColumnFlag::PrimaryKey => column.primary_key,
                    PropsColumnFlag::AutoIncrement => column.auto_increment,
                };
                let flag_weak = weak.clone();
                let flag_id = SharedString::from(format!(
                    "props-flag-{grid_id}-{row}-{}",
                    props_flag_id(flag)
                ));
                line = line.child(
                    div()
                        .id(flag_id)
                        .flex_none()
                        .w(px(48.0))
                        .h_full()
                        .flex()
                        .items_center()
                        .px_2()
                        .cursor_pointer()
                        .on_click(move |_event, _window, cx| {
                            let _ = flag_weak.update(cx, |app, cx| {
                                app.toggle_props_column_flag(grid_id, row, flag, cx)
                            });
                        })
                        .child(Self::props_checkbox(theme, checked)),
                );
            }
            grid = grid.child(line);
        }
        // The action bar under the grid (DBeaver's editor toolbar): row actions, the save pair,
        // the SQL preview, and the status label on the right.
        let add_weak = weak.clone();
        let delete_weak = weak.clone();
        let save_weak = weak.clone();
        let cancel_weak = weak.clone();
        let preview_weak = weak.clone();
        let save_kind = if ready.saving {
            ButtonKind::Normal
        } else {
            ButtonKind::Default
        };
        let status = if ready.saving {
            (t!("grid.props.saving").to_string(), theme.text_muted)
        } else if let Some((ok, message)) = &ready.status {
            let color = if *ok { theme.success } else { theme.danger };
            (message.clone(), color)
        } else if ready.dirty {
            (t!("grid.props.unsaved").to_string(), theme.warning)
        } else {
            (String::new(), theme.text_muted)
        };
        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(32.0))
            .w_full()
            .flex_none()
            .border_t_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.editor_bg))
            .child(ui::button(
                "props-col-add",
                t!("grid.props.add_column").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, _window, cx| {
                    let _ = add_weak.update(cx, |app, cx| app.props_columns_add_row(grid_id, cx));
                },
            ))
            .child(ui::button(
                "props-col-delete",
                t!("grid.props.delete_column").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, _window, cx| {
                    let _ =
                        delete_weak.update(cx, |app, cx| app.props_columns_delete_row(grid_id, cx));
                },
            ))
            .child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(rgb(theme.border)),
            )
            .child(ui::button(
                "props-col-save",
                t!("grid.props.save").to_string(),
                save_kind,
                theme,
                move |_event, _window, cx| {
                    let _ = save_weak.update(cx, |app, cx| app.save_props_columns(grid_id, cx));
                },
            ))
            .child(ui::button(
                "props-col-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, _window, cx| {
                    let _ = cancel_weak
                        .update(cx, |app, cx| app.cancel_props_columns_edit(grid_id, cx));
                },
            ))
            .child(ui::button(
                "props-col-preview",
                t!("grid.props.preview_sql").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, window, cx| {
                    let _ = preview_weak.update(cx, |app, cx| {
                        app.preview_props_columns_sql(grid_id, window, cx)
                    });
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .text_color(rgb(status.1))
                    .child(status.0),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .w_full()
            .child(grid)
            .child(bar)
            .into_any_element()
    }
}

/// Stable short ids for the clickable cells (unique per grid/row/column).
fn props_field_id(field: PropsColumnField) -> &'static str {
    match field {
        PropsColumnField::Name => "name",
        PropsColumnField::DataType => "type",
        PropsColumnField::Length => "length",
        PropsColumnField::Decimals => "decimals",
        PropsColumnField::Default => "default",
        PropsColumnField::Comment => "comment",
    }
}

fn props_flag_id(flag: PropsColumnFlag) -> &'static str {
    match flag {
        PropsColumnFlag::Nullable => "nullable",
        PropsColumnFlag::PrimaryKey => "pk",
        PropsColumnFlag::AutoIncrement => "auto",
    }
}

/// The fixed width of one text column in the edit grid (`0.0` = stretch, the comment).
fn props_edit_column_width(field: PropsColumnField) -> f32 {
    match field {
        PropsColumnField::Name => 200.0,
        PropsColumnField::DataType => 150.0,
        PropsColumnField::Length => 60.0,
        PropsColumnField::Decimals => 50.0,
        PropsColumnField::Default => 220.0,
        PropsColumnField::Comment => 0.0,
    }
}

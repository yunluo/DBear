//! The 属性 columns page's edit mode (表属性 → 列): a DBeaver-style editable column grid over the
//! same [`dbear_core::TableSchema`] the table designer uses, so name/type/length/default/comment
//! edits, added and dropped columns and the 非空/主键/自增 toggles produce the engine's own
//! dialect `ALTER` (through `Connection::table_schema_script` + `save_table_schema`) on save.

use super::*;
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::{DialogButtonProps, DialogEntrance};

/// Which text cell of a columns-page row is open for editing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropsColumnField {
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

/// Which text cell of an indexes-page row is open for editing (唯一 is a checkbox).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropsIndexField {
    Name,
    Columns,
    IndexType,
    Comment,
}

/// Which text cell of a foreign-keys-page row is open for editing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropsFkField {
    Name,
    Columns,
    ReferencedSchema,
    ReferencedTable,
    ReferencedColumns,
    OnDelete,
    OnUpdate,
}

/// Which text cell of a triggers-page row is open for editing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropsTriggerField {
    Name,
    Timing,
    Event,
    Statement,
}

/// Any editable cell across the 属性 edit pages (列 / 索引 / 外键 / 约束 / 触发器 / 分区): the
/// edit session's working schema holds every list, so one cell editor serves them all.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropsCellField {
    Column(PropsColumnField),
    Index(PropsIndexField),
    ForeignKey(PropsFkField),
    Trigger(PropsTriggerField),
    UniqueKeyName,
    UniqueKeyColumns,
    CheckName,
    CheckExpression,
    /// The whole `PARTITION BY …` clause (MySQL/MariaDB only) — a single value, not a row list.
    PartitionClause,
}

/// DBeaver's reorder action on the 列 page (MySQL/MariaDB, where `ALTER TABLE ... MODIFY ...
/// AFTER` can move a column; PostgreSQL has no reorderer so the buttons are absent).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PropsMoveTarget {
    Top,
    Up,
    Down,
    Bottom,
}

/// Which list of the edit session a toolbar button or a row click acts on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropsEditSection {
    Columns,
    Indexes,
    ForeignKeys,
    UniqueKeys,
    Checks,
    Triggers,
    /// The 分区 page's clause cell — never a row-action target, only selection.
    Partitions,
}

/// Configure-columns ids of the columns edit grid's fields/flags (shared with the 列配置 dialog).
fn props_column_field_id(field: PropsColumnField) -> &'static str {
    match field {
        PropsColumnField::Name => "name",
        PropsColumnField::DataType => "type",
        PropsColumnField::Length => "length",
        PropsColumnField::Decimals => "decimals",
        PropsColumnField::Default => "default",
        PropsColumnField::Comment => "comment",
    }
}

fn props_column_flag_id(flag: PropsColumnFlag) -> &'static str {
    match flag {
        PropsColumnFlag::Nullable => "not_null",
        PropsColumnFlag::PrimaryKey => "pk",
        PropsColumnFlag::AutoIncrement => "identity",
    }
}

fn props_index_field_id(field: PropsIndexField) -> &'static str {
    match field {
        PropsIndexField::Name => "name",
        PropsIndexField::Columns => "columns",
        PropsIndexField::IndexType => "type",
        PropsIndexField::Comment => "comment",
    }
}

fn props_fk_field_id(field: PropsFkField) -> &'static str {
    match field {
        PropsFkField::Name => "name",
        PropsFkField::Columns => "columns",
        PropsFkField::ReferencedSchema => "ref_schema",
        PropsFkField::ReferencedTable => "ref_table",
        PropsFkField::ReferencedColumns => "ref_columns",
        PropsFkField::OnDelete => "on_delete",
        PropsFkField::OnUpdate => "on_update",
    }
}

fn props_trigger_field_id(field: PropsTriggerField) -> &'static str {
    match field {
        PropsTriggerField::Name => "name",
        PropsTriggerField::Timing => "timing",
        PropsTriggerField::Event => "event",
        PropsTriggerField::Statement => "statement",
    }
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

/// Copy `text` into a cell's field, keeping the field's existing buffer: the in-place editor
/// reports every keystroke, so assigning a fresh `String` reallocated on each key.
fn assign_text(target: &mut String, text: &str) {
    if target != text {
        target.clear();
        target.push_str(text);
    }
}

/// Write one text cell of a column definition.
fn set_props_field_value(column: &mut dbear_core::ColumnDef, field: PropsColumnField, text: &str) {
    match field {
        PropsColumnField::Name => assign_text(&mut column.name, text),
        PropsColumnField::DataType => assign_text(&mut column.data_type, text),
        PropsColumnField::Length => assign_text(&mut column.length, text),
        PropsColumnField::Decimals => assign_text(&mut column.decimals, text),
        PropsColumnField::Default => assign_text(&mut column.default, text),
        PropsColumnField::Comment => assign_text(&mut column.comment, text),
    }
}

/// Read one text cell of an index definition (the 列 cell joins the member columns).
fn index_field_value(index: &dbear_core::IndexDef, field: PropsIndexField) -> String {
    match field {
        PropsIndexField::Name => index.name.clone(),
        PropsIndexField::Columns => {
            let mut joined = String::new();
            for (position, column) in index.columns.iter().enumerate() {
                if position > 0 {
                    joined.push_str(", ");
                }
                joined.push_str(&column.name);
            }
            joined
        }
        PropsIndexField::IndexType => index.index_type.clone(),
        PropsIndexField::Comment => index.comment.clone(),
    }
}

/// Write one text cell of an index definition; the 列 cell splits on commas.
fn set_index_field_value(index: &mut dbear_core::IndexDef, field: PropsIndexField, text: &str) {
    match field {
        PropsIndexField::Name => assign_text(&mut index.name, text),
        PropsIndexField::Columns => {
            index.columns = text
                .split(',')
                .map(|part| part.trim())
                .filter(|part| !part.is_empty())
                .map(dbear_core::IndexColumnDef::new)
                .collect();
        }
        PropsIndexField::IndexType => assign_text(&mut index.index_type, text),
        PropsIndexField::Comment => assign_text(&mut index.comment, text),
    }
}

/// Read one text cell of a foreign key (the two 列 cells join their members).
fn foreign_key_field_value(foreign_key: &dbear_core::ForeignKeyDef, field: PropsFkField) -> String {
    match field {
        PropsFkField::Name => foreign_key.name.clone(),
        PropsFkField::Columns => foreign_key.columns.join(", "),
        PropsFkField::ReferencedSchema => foreign_key.referenced_schema.clone(),
        PropsFkField::ReferencedTable => foreign_key.referenced_table.clone(),
        PropsFkField::ReferencedColumns => foreign_key.referenced_columns.join(", "),
        PropsFkField::OnDelete => foreign_key.on_delete.clone(),
        PropsFkField::OnUpdate => foreign_key.on_update.clone(),
    }
}

/// Write one text cell of a foreign key; changing the referenced schema or table drops the
/// referenced columns (they belong to the other table — the designer does the same).
fn set_foreign_key_field_value(
    foreign_key: &mut dbear_core::ForeignKeyDef,
    field: PropsFkField,
    text: &str,
) {
    match field {
        PropsFkField::Name => assign_text(&mut foreign_key.name, text),
        PropsFkField::Columns => {
            foreign_key.columns = split_column_list(text);
        }
        PropsFkField::ReferencedSchema => {
            if foreign_key.referenced_schema != text {
                foreign_key.referenced_columns.clear();
                assign_text(&mut foreign_key.referenced_schema, text);
            }
        }
        PropsFkField::ReferencedTable => {
            if foreign_key.referenced_table != text {
                foreign_key.referenced_columns.clear();
                assign_text(&mut foreign_key.referenced_table, text);
            }
        }
        PropsFkField::ReferencedColumns => foreign_key.referenced_columns = split_column_list(text),
        PropsFkField::OnDelete => assign_text(&mut foreign_key.on_delete, text),
        PropsFkField::OnUpdate => assign_text(&mut foreign_key.on_update, text),
    }
}

/// Read one text cell of a trigger definition. MySQL splits the statement into timing/event/
/// body; the other engines keep the complete `CREATE TRIGGER` statement in the statement cell.
fn trigger_field_value(trigger: &dbear_core::TriggerDef, field: PropsTriggerField) -> String {
    match field {
        PropsTriggerField::Name => trigger.name.clone(),
        PropsTriggerField::Timing => trigger.timing.clone(),
        PropsTriggerField::Event => trigger.event.clone(),
        PropsTriggerField::Statement => trigger.statement.clone(),
    }
}

/// Write one text cell of a trigger definition.
fn set_trigger_field_value(
    trigger: &mut dbear_core::TriggerDef,
    field: PropsTriggerField,
    text: &str,
) {
    match field {
        PropsTriggerField::Name => assign_text(&mut trigger.name, text),
        PropsTriggerField::Timing => assign_text(&mut trigger.timing, text),
        PropsTriggerField::Event => assign_text(&mut trigger.event, text),
        PropsTriggerField::Statement => assign_text(&mut trigger.statement, text),
    }
}

/// A comma-separated cell value: the trimmed, non-empty names in order.
fn split_column_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Read one text cell of the edit session's schema (`row` indexes the cell's own list).
fn props_cell_field_value(
    schema: &dbear_core::TableSchema,
    row: usize,
    field: PropsCellField,
) -> Option<String> {
    match field {
        PropsCellField::Column(field) => schema
            .columns
            .get(row)
            .map(|column| props_field_value(column, field)),
        PropsCellField::Index(field) => schema
            .indexes
            .get(row)
            .map(|index| index_field_value(index, field)),
        PropsCellField::ForeignKey(field) => schema
            .foreign_keys
            .get(row)
            .map(|foreign_key| foreign_key_field_value(foreign_key, field)),
        PropsCellField::UniqueKeyName => schema.unique_keys.get(row).map(|key| key.name.clone()),
        PropsCellField::UniqueKeyColumns => schema
            .unique_keys
            .get(row)
            .map(|key| key.columns.join(", ")),
        PropsCellField::CheckName => schema.checks.get(row).map(|check| check.name.clone()),
        PropsCellField::CheckExpression => {
            schema.checks.get(row).map(|check| check.expression.clone())
        }
        PropsCellField::Trigger(field) => schema
            .triggers
            .get(row)
            .map(|trigger| trigger_field_value(trigger, field)),
        PropsCellField::PartitionClause => Some(schema.partitioning.clone()),
    }
}

/// Write one text cell of the edit session's schema.
fn set_props_cell_field_value(
    schema: &mut dbear_core::TableSchema,
    row: usize,
    field: PropsCellField,
    text: &str,
) {
    match field {
        PropsCellField::Column(field) => {
            if let Some(column) = schema.columns.get_mut(row) {
                set_props_field_value(column, field, text);
            }
        }
        PropsCellField::Index(field) => {
            if let Some(index) = schema.indexes.get_mut(row) {
                set_index_field_value(index, field, text);
            }
        }
        PropsCellField::ForeignKey(field) => {
            if let Some(foreign_key) = schema.foreign_keys.get_mut(row) {
                set_foreign_key_field_value(foreign_key, field, text);
            }
        }
        PropsCellField::UniqueKeyName => {
            if let Some(key) = schema.unique_keys.get_mut(row) {
                assign_text(&mut key.name, text);
            }
        }
        PropsCellField::UniqueKeyColumns => {
            if let Some(key) = schema.unique_keys.get_mut(row) {
                key.columns = split_column_list(text);
            }
        }
        PropsCellField::CheckName => {
            if let Some(check) = schema.checks.get_mut(row) {
                assign_text(&mut check.name, text);
            }
        }
        PropsCellField::CheckExpression => {
            if let Some(check) = schema.checks.get_mut(row) {
                assign_text(&mut check.expression, text);
            }
        }
        PropsCellField::Trigger(field) => {
            if let Some(trigger) = schema.triggers.get_mut(row) {
                set_trigger_field_value(trigger, field, text);
            }
        }
        PropsCellField::PartitionClause => assign_text(&mut schema.partitioning, text),
    }
}

/// Which list of the edit session a cell belongs to, for row selection.
fn props_cell_section(field: PropsCellField) -> PropsEditSection {
    match field {
        PropsCellField::Column(_) => PropsEditSection::Columns,
        PropsCellField::Index(_) => PropsEditSection::Indexes,
        PropsCellField::ForeignKey(_) => PropsEditSection::ForeignKeys,
        PropsCellField::Trigger(_) => PropsEditSection::Triggers,
        PropsCellField::UniqueKeyName | PropsCellField::UniqueKeyColumns => {
            PropsEditSection::UniqueKeys
        }
        PropsCellField::CheckName | PropsCellField::CheckExpression => PropsEditSection::Checks,
        PropsCellField::PartitionClause => PropsEditSection::Partitions,
    }
}

/// The first validation problem in the working copy, if any. Column problems keep their row
/// number so the grid can select it; the other lists only carry the message. `mysql_dialect`
/// selects the trigger rule: MySQL assembles the statement from the parts, so a named trigger
/// needs timing/event/statement; the other engines run the statement text itself.
fn props_invalid_schema(
    schema: &dbear_core::TableSchema,
    mysql_dialect: bool,
) -> Option<(Option<usize>, String)> {
    for (row, column) in schema.columns.iter().enumerate() {
        if column.name.trim().is_empty() {
            return Some((Some(row), t!("grid.props.name_required").to_string()));
        }
    }
    for row in 0..schema.columns.len() {
        for other in row + 1..schema.columns.len() {
            if schema.columns[row].name == schema.columns[other].name {
                return Some((Some(other), t!("grid.props.name_duplicate").to_string()));
            }
        }
    }
    for index in &schema.indexes {
        if index.name.trim().is_empty() {
            return Some((None, t!("grid.props.index_name_required").to_string()));
        }
        if index.columns.is_empty() {
            return Some((None, t!("grid.props.index_columns_required").to_string()));
        }
    }
    if props_has_duplicate_name(schema.indexes.iter().map(|index| &index.name)) {
        return Some((None, t!("grid.props.name_duplicate").to_string()));
    }
    for foreign_key in &schema.foreign_keys {
        if foreign_key.columns.is_empty() {
            return Some((None, t!("grid.props.fk_columns_required").to_string()));
        }
        if foreign_key.referenced_table.trim().is_empty() {
            return Some((None, t!("grid.props.fk_table_required").to_string()));
        }
        if foreign_key.referenced_columns.is_empty() {
            return Some((None, t!("grid.props.fk_ref_columns_required").to_string()));
        }
    }
    if props_has_duplicate_name(
        schema
            .foreign_keys
            .iter()
            .map(|foreign_key| &foreign_key.name),
    ) {
        return Some((None, t!("grid.props.name_duplicate").to_string()));
    }
    if props_has_duplicate_name(schema.unique_keys.iter().map(|key| &key.name)) {
        return Some((None, t!("grid.props.name_duplicate").to_string()));
    }
    for key in &schema.unique_keys {
        if key.columns.is_empty() {
            return Some((None, t!("grid.props.unique_columns_required").to_string()));
        }
    }
    for check in &schema.checks {
        if check.expression.trim().is_empty() {
            return Some((None, t!("grid.props.check_expression_required").to_string()));
        }
    }
    if props_has_duplicate_name(schema.checks.iter().map(|check| &check.name)) {
        return Some((None, t!("grid.props.name_duplicate").to_string()));
    }
    // Triggers: MySQL silently skips a named row with an empty part, and the other engines
    // skip an empty statement — either would drop the trigger without telling the user.
    for trigger in &schema.triggers {
        let named = !trigger.name.trim().is_empty();
        if mysql_dialect && named {
            if trigger.statement.trim().is_empty() {
                return Some((
                    None,
                    t!("grid.props.trigger_statement_required").to_string(),
                ));
            }
            if trigger.timing.trim().is_empty() {
                return Some((None, t!("grid.props.trigger_timing_required").to_string()));
            }
            if trigger.event.trim().is_empty() {
                return Some((None, t!("grid.props.trigger_event_required").to_string()));
            }
        } else if named && trigger.statement.trim().is_empty() {
            return Some((
                None,
                t!("grid.props.trigger_statement_required").to_string(),
            ));
        }
    }
    if props_has_duplicate_name(schema.triggers.iter().map(|trigger| &trigger.name)) {
        return Some((None, t!("grid.props.name_duplicate").to_string()));
    }
    None
}

/// Whether the same non-empty name shows up twice in one list (blank names are the engine's
/// to auto-name, so they never collide).
fn props_has_duplicate_name<'a>(names: impl Iterator<Item = &'a String>) -> bool {
    let mut seen = std::collections::HashSet::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if !seen.insert(name) {
            return true;
        }
    }
    false
}

impl AppView {
    // ----- edit session lifecycle ---------------------------------------------------------

    /// 编辑: fetch the table's `TableSchema` (the designer's own data source) as the diff base
    /// and switch the columns page to the editable grid. `pending` carries a right-click
    /// 创建/删除 that triggered the session (DBeaver's object actions open the command context the
    /// same way); it is replayed once the schema is in.
    pub(super) fn begin_props_columns_edit(
        &mut self,
        grid_id: u64,
        pending: Option<PropsPendingAction>,
        cx: &mut Context<'_, Self>,
    ) {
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
            if state.table.is_empty() || matches!(state.connection.driver_id().as_str(), "redis") {
                return;
            }
            (
                state.connection.clone(),
                state.database.clone(),
                state.table.clone(),
            )
        };
        let user_initiated = pending.is_some();
        if let Some(pending) = pending {
            self.props_edit_pending.insert(grid_id, pending);
        }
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
                                selected_extra: 0,
                                dirty: false,
                                saving: false,
                                status: None,
                            }),
                        );
                        this.replay_pending_props_action(grid_id, cx);
                    }
                    Err(error) => {
                        this.props_column_edits.remove(&grid_id);
                        this.props_edit_pending.remove(&grid_id);
                        // The 属性 page opens its session on its own (sub-tab switch, post-save
                        // re-base): a driver without schema support (ODBC/Access) stays
                        // read-only silently. Only a user action (创建/删除) reports the failure.
                        if user_initiated {
                            this.toast(ToastKind::Info, error.to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Replay a right-click 创建/删除 whose edit session finished loading: the add appends its
    /// fresh row, the delete selects then drops the clicked row.
    fn replay_pending_props_action(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(pending) = self.props_edit_pending.remove(&grid_id) else {
            return;
        };
        match pending {
            PropsPendingAction::AddRow(section) => self.props_edit_add_row(grid_id, section, cx),
            PropsPendingAction::DeleteRow(section, row) => {
                self.props_edit_select_row(grid_id, section, row, cx);
                self.props_edit_delete_row(grid_id, section, cx);
            }
        }
    }

    /// 撤销 (DBeaver's revert): restore the working copy from the server schema the session
    /// was opened against. With unsaved changes this asks first, exactly like DBeaver's
    /// `confirm.entity_reject` dialog. The session stays open, so the grid remains directly
    /// editable afterwards.
    pub(super) fn cancel_props_columns_edit(
        &mut self,
        grid_id: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let dirty = matches!(
            self.props_column_edits.get(&grid_id),
            Some(PropsColumnsEdit::Ready(ready)) if ready.dirty
        );
        if !dirty {
            return;
        }
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let theme = app.read(cx).theme;
            let discard_app = app.downgrade();
            dialog
                .entrance(DialogEntrance::Fade)
                .title(t!("unsaved.title").to_string())
                .width(px(420.0))
                .centered()
                .content(move |content, _window, _cx| {
                    content.child(
                        div()
                            .flex()
                            .text_size(px(12.0))
                            .text_color(rgb(theme.text))
                            .child(t!("unsaved.message").to_string()),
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
                            "props-revert-cancel",
                            t!("form.cancel").to_string(),
                            ButtonKind::Normal,
                            theme,
                            move |_event, window, cx| {
                                window.close_dialog(cx);
                            },
                        ))
                        .child(ui::button(
                            "props-revert-discard",
                            t!("unsaved.discard").to_string(),
                            ButtonKind::Default,
                            theme,
                            move |_event, window, cx| {
                                window.close_dialog(cx);
                                let _ = discard_app.update(cx, |app, cx| {
                                    app.revert_props_columns_edit(grid_id, cx)
                                });
                            },
                        )),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("form.cancel").to_string())
                        .on_ok(|_, _window, _cx| true),
                )
        });
    }

    /// The unconditional half of 撤销: restore the working copy from `original` and drop any
    /// open cell editor; the session stays open.
    fn revert_props_columns_edit(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) {
            ready.working = ready.original.clone();
            ready.dirty = false;
            ready.status = None;
        }
        self.props_edit_pending.remove(&grid_id);
        if self
            .props_cell_edit
            .as_ref()
            .is_some_and(|edit| edit.grid_id == grid_id)
        {
            self.close_props_cell_edit();
        }
        cx.notify();
    }
    // ----- row and cell edits -------------------------------------------------------------

    /// The selected row of one list (the 约束 page's 检查 grid uses the extra slot).
    fn props_edit_selected_slot(
        &mut self,
        grid_id: u64,
        section: PropsEditSection,
    ) -> Option<&mut usize> {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return None;
        };
        match section {
            PropsEditSection::Checks => Some(&mut ready.selected_extra),
            _ => Some(&mut ready.selected),
        }
    }

    /// The row count of one list of the working copy (the 分区 clause is a single value).
    fn props_edit_row_count(schema: &dbear_core::TableSchema, section: PropsEditSection) -> usize {
        match section {
            PropsEditSection::Columns => schema.columns.len(),
            PropsEditSection::Indexes => schema.indexes.len(),
            PropsEditSection::ForeignKeys => schema.foreign_keys.len(),
            PropsEditSection::UniqueKeys => schema.unique_keys.len(),
            PropsEditSection::Checks => schema.checks.len(),
            PropsEditSection::Triggers => schema.triggers.len(),
            PropsEditSection::Partitions => 1,
        }
    }

    /// 添加行: append a fresh row to one list (unnamed, except 列/索引/外键 which get a
    /// `column_N` / `idx_N` / `fk_N` placeholder the user overwrites) and select it.
    pub(super) fn props_edit_add_row(
        &mut self,
        grid_id: u64,
        section: PropsEditSection,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let fresh = |prefix: &str, existing: &[String]| -> String {
            let mut index = existing.len() + 1;
            loop {
                let name = format!("{prefix}_{index}");
                if !existing.iter().any(|taken| taken == &name) {
                    return name;
                }
                index += 1;
            }
        };
        match section {
            PropsEditSection::Columns => {
                let names: Vec<String> = ready
                    .working
                    .columns
                    .iter()
                    .map(|column| column.name.clone())
                    .collect();
                ready.working.columns.push(dbear_core::ColumnDef {
                    name: fresh("column", &names),
                    nullable: true,
                    ..Default::default()
                });
            }
            PropsEditSection::Indexes => {
                let names: Vec<String> = ready
                    .working
                    .indexes
                    .iter()
                    .map(|index| index.name.clone())
                    .collect();
                ready.working.indexes.push(dbear_core::IndexDef {
                    name: fresh("idx", &names),
                    ..Default::default()
                });
            }
            PropsEditSection::ForeignKeys => {
                let names: Vec<String> = ready
                    .working
                    .foreign_keys
                    .iter()
                    .map(|foreign_key| foreign_key.name.clone())
                    .collect();
                ready.working.foreign_keys.push(dbear_core::ForeignKeyDef {
                    name: fresh("fk", &names),
                    ..Default::default()
                });
            }
            PropsEditSection::UniqueKeys => ready
                .working
                .unique_keys
                .push(dbear_core::UniqueKeyDef::default()),
            PropsEditSection::Checks => ready.working.checks.push(dbear_core::CheckDef::default()),
            PropsEditSection::Triggers => {
                let names: Vec<String> = ready
                    .working
                    .triggers
                    .iter()
                    .map(|trigger| trigger.name.clone())
                    .collect();
                ready.working.triggers.push(dbear_core::TriggerDef {
                    name: fresh("trg", &names),
                    ..Default::default()
                });
            }
            // The 分区 clause is one value — there is no row to add.
            PropsEditSection::Partitions => {}
        }
        let last = Self::props_edit_row_count(&ready.working, section).saturating_sub(1);
        match section {
            PropsEditSection::Checks => ready.selected_extra = last,
            _ => ready.selected = last,
        }
        ready.dirty = true;
        ready.status = None;
        cx.notify();
    }

    /// 删除行: drop the selected row of one list. The primary-key index is untouchable —
    /// it belongs to the 列 page's 主键 checkboxes, exactly like the designer.
    pub(super) fn props_edit_delete_row(
        &mut self,
        grid_id: u64,
        section: PropsEditSection,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let row = match section {
            PropsEditSection::Checks => ready.selected_extra,
            _ => ready.selected,
        };
        let last = Self::props_edit_row_count(&ready.working, section);
        if row >= last {
            return;
        }
        if section == PropsEditSection::Indexes && ready.working.indexes[row].primary {
            return;
        }
        match section {
            PropsEditSection::Columns => {
                ready.working.columns.remove(row);
            }
            PropsEditSection::Indexes => {
                ready.working.indexes.remove(row);
            }
            PropsEditSection::ForeignKeys => {
                ready.working.foreign_keys.remove(row);
            }
            PropsEditSection::UniqueKeys => {
                ready.working.unique_keys.remove(row);
            }
            PropsEditSection::Checks => {
                ready.working.checks.remove(row);
            }
            PropsEditSection::Triggers => {
                ready.working.triggers.remove(row);
            }
            // The 分区 clause is one value — there is no row to delete.
            PropsEditSection::Partitions => {}
        }
        let last = Self::props_edit_row_count(&ready.working, section).saturating_sub(1);
        match section {
            PropsEditSection::Checks => ready.selected_extra = ready.selected_extra.min(last),
            _ => ready.selected = ready.selected.min(last),
        }
        ready.dirty = true;
        ready.status = None;
        cx.notify();
    }

    /// Select a row (a single click on any of its cells).
    /// Move the selected 列 row (DBeaver's `CMD_OBJECT_MOVE_TOP/UP/DOWN/BOTTOM` on the MySQL
    /// columns reorderer). The draft order is what `save_table_schema` diffs, so saving emits
    /// `MODIFY COLUMN ... AFTER` for the moved columns.
    pub(super) fn props_edit_move_column(
        &mut self,
        grid_id: u64,
        target: PropsMoveTarget,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let len = ready.working.columns.len();
        let from = ready.selected;
        if len < 2 || from >= len {
            return;
        }
        let to = match target {
            PropsMoveTarget::Top => 0,
            PropsMoveTarget::Up => from.saturating_sub(1),
            PropsMoveTarget::Down => (from + 1).min(len - 1),
            PropsMoveTarget::Bottom => len - 1,
        };
        if to == from {
            return;
        }
        let column = ready.working.columns.remove(from);
        ready.working.columns.insert(to, column);
        ready.selected = to;
        if !ready.dirty {
            ready.dirty = true;
            ready.status = None;
        }
        self.close_props_cell_edit();
        cx.notify();
    }

    pub(super) fn props_edit_select_row(
        &mut self,
        grid_id: u64,
        section: PropsEditSection,
        row: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(slot) = self.props_edit_selected_slot(grid_id, section) else {
            return;
        };
        if *slot != row {
            *slot = row;
            cx.notify();
        }
    }

    /// Open an in-place text editor on one cell (a double click). Every keystroke writes
    /// straight into the working copy, so 保存 always sees the current text.
    pub(super) fn begin_props_cell_edit(
        &mut self,
        grid_id: u64,
        row: usize,
        field: PropsCellField,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_props_cell_edit();
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let Some(value) = props_cell_field_value(&ready.working, row, field) else {
            return;
        };
        match props_cell_section(field) {
            PropsEditSection::Checks => ready.selected_extra = row,
            _ => ready.selected = row,
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let change_weak = weak.clone();
        let submit_weak = weak.clone();
        let cancel_weak = weak.clone();
        let original = value.clone();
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
                // No notify per keystroke: the editor draws its own text; the dirty flip alone
                // refreshes the tab's ` *`.
                let _ = change_weak.update(_cx, |app, _cx| app.props_cell_edit_text(text, _cx));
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
            original,
            input: input.clone(),
        });
        self.props_cell_blur = Some(cx.on_blur(&focus, window, |this, _window, cx| {
            this.finish_props_cell_edit(cx)
        }));
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Write a keystroke from the open cell editor into the working copy. Keystrokes stay
    /// notify-free (the editor draws its own text); the dirty flip alone re-renders once, so the
    /// tab's ` *` appears.
    fn props_cell_edit_text(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let Some(edit) = &self.props_cell_edit else {
            return;
        };
        let (row, field) = (edit.row, edit.field);
        let grid_id = edit.grid_id;
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) {
            set_props_cell_field_value(&mut ready.working, row, field, text);
            if !ready.dirty {
                ready.dirty = true;
                ready.status = None;
                cx.notify();
            }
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
        let (grid_id, row, field, original) =
            (edit.grid_id, edit.row, edit.field, edit.original.clone());
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) {
            set_props_cell_field_value(&mut ready.working, row, field, &original);
        }
        self.close_props_cell_edit();
        cx.notify();
    }

    /// Drop the cell editor state (the blur subscription goes with it).
    pub(super) fn close_props_cell_edit(&mut self) {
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

    /// Toggle one row's 唯一 checkbox on the indexes page (a plain index ⇄ a unique one).
    pub(super) fn toggle_props_index_unique(
        &mut self,
        grid_id: u64,
        row: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        let Some(index) = ready.working.indexes.get_mut(row) else {
            return;
        };
        index.unique = !index.unique;
        ready.dirty = true;
        ready.status = None;
        cx.notify();
    }

    // ----- save / preview -----------------------------------------------------------------

    /// 保存 (the bottom bar's button and the pane's Ctrl+S): validate the draft, build the
    /// engine-dialect change script from the diff and run it on the connection, exactly like the
    /// table designer's save.
    pub(super) fn save_props_columns(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        // The trigger validation is dialect-specific (MySQL assembles its statements from the
        // parts; the other engines keep the complete statement).
        let mysql_dialect = matches!(
            grid.read(cx).state.connection.driver_id().as_str(),
            "mysql" | "mariadb"
        );
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) else {
            return;
        };
        if ready.saving {
            return;
        }
        if let Some((row, message)) = props_invalid_schema(&ready.working, mysql_dialect) {
            if let Some(row) = row {
                ready.selected = row;
            }
            ready.status = Some((false, message));
            cx.notify();
            return;
        }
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
        let connection_name = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .map(|grid| grid.read(cx).state.connection_name.clone())
            .unwrap_or_default();
        cx.notify();
        let runtime = self.runtime.clone();
        let audit_sql = sql;
        let started = std::time::Instant::now();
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
                let elapsed = started.elapsed();
                let outcome = match &result {
                    Ok(()) => None,
                    Err(error) => Some(error.to_string()),
                };
                this.audit_write_named(
                    &connection_name,
                    Some(database.as_str()),
                    &audit_sql,
                    u64::from(result.is_ok()),
                    elapsed,
                    outcome.as_deref(),
                );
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
                        // The grid stays directly editable: re-base a fresh session on the
                        // server's schema.
                        this.begin_props_columns_edit(grid_id, None, cx);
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

    /// SQL 预览: the change script the save would run, in a read-only dialog with a copy
    /// button — the DBeaver `Persist Changes` preview, kept as an explicit action.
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
                            move |_event, window, cx| {
                                window.close_dialog(cx);
                            },
                        )),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("form.close").to_string())
                        .on_ok(|_, _window, _cx| true),
                )
        });
    }

    // ----- rendering ----------------------------------------------------------------------

    /// One editable text cell of an edit grid: the click target (a single click selects the
    /// row, a double click opens the in-place editor) with the value or the live editor inside.
    /// A right click selects the row and opens the page's 创建/删除 menu (DBeaver's object
    /// actions); the save itself is the page's Ctrl+S, independent of this cell's focus.
    #[allow(clippy::too_many_arguments)]
    fn props_edit_text_cell(
        grid_id: u64,
        page: GridPropsPage,
        row: usize,
        field: PropsCellField,
        width: f32,
        value: String,
        editing_input: Option<Entity<TextInput>>,
        weak: &WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let cell_weak = weak.clone();
        let menu_weak = weak.clone();
        let cell_id = ui::grid_element_id(b"pcel", grid_id, row as u32, props_field_code(field));
        let has_editor = editing_input.is_some();
        div()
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
                        app.props_edit_select_row(grid_id, props_cell_section(field), row, cx);
                    }
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    let _ = menu_weak.update(cx, |app, cx| {
                        app.props_edit_select_row(grid_id, props_cell_section(field), row, cx);
                        app.context_menu = Some(ContextMenu {
                            target: ContextTarget::PropsPage {
                                grid_id,
                                page,
                                row: Some((props_cell_section(field), row)),
                            },
                            position: event.position,
                        });
                        cx.notify();
                    });
                    cx.stop_propagation();
                },
            )
            .when_some(editing_input, |cell, input| cell.child(input))
            .when_some((!has_editor).then_some(value), |cell, value| {
                cell.child(
                    div()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .when(value.is_empty(), |style| {
                            style.text_color(rgb(theme.text_muted))
                        })
                        .child(value),
                )
            })
            .into_any_element()
    }

    /// One flag checkbox cell of an edit grid (the indexes page's PK / 唯一).
    #[allow(clippy::too_many_arguments)]
    fn props_edit_flag_cell(
        grid_id: u64,
        row: usize,
        checked: bool,
        active: bool,
        width: f32,
        weak: &WeakEntity<AppView>,
        theme: Theme,
        flag_code: u32,
        on_toggle: impl Fn(&mut AppView, &mut Context<'_, AppView>) + 'static,
    ) -> AnyElement {
        let flag_weak = weak.clone();
        let flag_id = ui::grid_element_id(b"pflg", grid_id, row as u32, flag_code);
        div()
            .id(flag_id)
            .flex_none()
            .w(px(width))
            .h_full()
            .flex()
            .items_center()
            .px_2()
            .when(active, |style| style.cursor_pointer())
            .on_click(move |_event, _window, cx| {
                let _ = flag_weak.update(cx, |app, cx| on_toggle(app, cx));
            })
            .child(Self::props_checkbox(theme, checked))
            .into_any_element()
    }

    /// A small section heading inside one edit page (the 约束 page's 唯一键 / 检查约束).
    fn props_section_label(theme: Theme, label: String) -> Div {
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(24.0))
            .px_2()
            .flex_none()
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(theme.text_muted))
            .child(label)
    }

    /// The columns page in edit mode: the editable grid (its 创建/删除/保存 actions live in the
    /// right-click menu and Ctrl+S, like DBeaver's object editor).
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
        let specs = props_bar::props_column_specs();
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::Columns, &specs),
        ));
        let filter = self.props_row_filter(grid_id, GridPropsPage::Columns);
        for (row, column) in ready.working.columns.iter().enumerate() {
            if filter.is_active() && !filter.matches(&column.name) {
                continue;
            }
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
            if self.props_column_visible(GridPropsPage::Columns, "num") {
                line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            }
            for field in [
                PropsColumnField::Name,
                PropsColumnField::DataType,
                PropsColumnField::Length,
                PropsColumnField::Decimals,
                PropsColumnField::Default,
                PropsColumnField::Comment,
            ] {
                if !self.props_column_visible(GridPropsPage::Columns, props_column_field_id(field))
                {
                    continue;
                }
                let editing_input = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id
                            && edit.row == row
                            && edit.field == PropsCellField::Column(field)
                    })
                    .map(|edit| edit.input.clone());
                line = line.child(Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::Columns,
                    row,
                    PropsCellField::Column(field),
                    props_edit_column_width(field),
                    props_field_value(column, field),
                    editing_input,
                    &weak,
                    theme,
                ));
            }
            for flag in [
                PropsColumnFlag::Nullable,
                PropsColumnFlag::PrimaryKey,
                PropsColumnFlag::AutoIncrement,
            ] {
                if !self.props_column_visible(GridPropsPage::Columns, props_column_flag_id(flag)) {
                    continue;
                }
                let checked = match flag {
                    PropsColumnFlag::Nullable => column.nullable,
                    PropsColumnFlag::PrimaryKey => column.primary_key,
                    PropsColumnFlag::AutoIncrement => column.auto_increment,
                };
                let flag_weak = weak.clone();
                let flag_id =
                    ui::grid_element_id(b"pflg", grid_id, row as u32, props_flag_code(flag));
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
        // The save/cancel/preview bar is drawn by the 属性 shell at the pane's bottom (DBeaver
        // keeps its editor toolbar there too), so this page is just the grid.
        grid.into_any_element()
    }

    /// The indexes page in edit mode: every index as one editable row (the 列 cell takes a
    /// comma-separated list; the primary-key index shows its PK checkbox read-only).
    pub(super) fn render_props_indexes_edit(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return div().into_any_element();
        };
        let specs = props_bar::props_index_specs();
        let mut grid = div()
            .id("props-indexes-edit")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::Indexes, &specs),
        ));
        let filter = self.props_row_filter(grid_id, GridPropsPage::Indexes);
        for (row, index) in ready.working.indexes.iter().enumerate() {
            if filter.is_active() && !filter.matches(&index.name) {
                continue;
            }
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
            if self.props_column_visible(GridPropsPage::Indexes, "num") {
                line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            }
            for field in [
                PropsIndexField::Name,
                PropsIndexField::Columns,
                PropsIndexField::IndexType,
                PropsIndexField::Comment,
            ] {
                if !self.props_column_visible(GridPropsPage::Indexes, props_index_field_id(field)) {
                    continue;
                }
                let width = props_index_field_width(field);
                let editing_input = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id
                            && edit.row == row
                            && edit.field == PropsCellField::Index(field)
                    })
                    .map(|edit| edit.input.clone());
                let cell = Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::Indexes,
                    row,
                    PropsCellField::Index(field),
                    width,
                    index_field_value(index, field),
                    editing_input,
                    &weak,
                    theme,
                );
                line = line.child(cell);
            }
            // PK is the 列 page's business: the checkbox only mirrors the state.
            if self.props_column_visible(GridPropsPage::Indexes, "pk") {
                line = line.child(Self::props_edit_flag_cell(
                    grid_id,
                    row,
                    index.primary,
                    false,
                    44.0,
                    &weak,
                    theme,
                    PROPS_FLAG_INDEX_PK,
                    |_app, _cx| {},
                ));
            }
            if self.props_column_visible(GridPropsPage::Indexes, "unique") {
                line = line.child(Self::props_edit_flag_cell(
                    grid_id,
                    row,
                    index.unique,
                    true,
                    44.0,
                    &weak,
                    theme,
                    PROPS_FLAG_INDEX_UNIQUE,
                    move |app, cx| app.toggle_props_index_unique(grid_id, row, cx),
                ));
            }
            grid = grid.child(line);
        }
        // The save/cancel/preview bar lives at the pane's bottom (see the columns page).
        grid.into_any_element()
    }

    /// The foreign-keys page in edit mode: one editable row per outgoing key (the two 列 cells
    /// take comma-separated lists; ON DELETE / ON UPDATE take the rule words directly).
    pub(super) fn render_props_foreign_keys_edit(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return div().into_any_element();
        };
        let specs = props_bar::props_foreign_key_specs();
        let mut grid = div()
            .id("props-foreign-keys-edit")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::ForeignKeys, &specs),
        ));
        let filter = self.props_row_filter(grid_id, GridPropsPage::ForeignKeys);
        for (row, foreign_key) in ready.working.foreign_keys.iter().enumerate() {
            if filter.is_active() && !filter.matches(&foreign_key.name) {
                continue;
            }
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
            if self.props_column_visible(GridPropsPage::ForeignKeys, "num") {
                line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            }
            for field in [
                PropsFkField::Name,
                PropsFkField::Columns,
                PropsFkField::ReferencedSchema,
                PropsFkField::ReferencedTable,
                PropsFkField::ReferencedColumns,
                PropsFkField::OnDelete,
                PropsFkField::OnUpdate,
            ] {
                if !self.props_column_visible(GridPropsPage::ForeignKeys, props_fk_field_id(field))
                {
                    continue;
                }
                let width = props_foreign_key_field_width(field);
                let editing_input = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id
                            && edit.row == row
                            && edit.field == PropsCellField::ForeignKey(field)
                    })
                    .map(|edit| edit.input.clone());
                let cell = Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::ForeignKeys,
                    row,
                    PropsCellField::ForeignKey(field),
                    width,
                    foreign_key_field_value(foreign_key, field),
                    editing_input,
                    &weak,
                    theme,
                );
                line = line.child(cell);
            }
            grid = grid.child(line);
        }
        // The save/cancel/preview bar lives at the pane's bottom (see the columns page).
        grid.into_any_element()
    }

    /// The 约束 page in edit mode: the unique keys and the check constraints as two editable
    /// grids; blank names are left to the engine (the designer does the same).
    pub(super) fn render_props_constraints_edit(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return div().into_any_element();
        };
        let mut grid = div()
            .id("props-constraints-edit")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        let unique_specs = props_bar::props_constraint_unique_specs();
        let check_specs = props_bar::props_constraint_check_specs();
        let filter = self.props_row_filter(grid_id, GridPropsPage::Constraints);
        // 唯一键
        grid = grid.child(Self::props_section_label(
            theme,
            t!("grid.props.unique_keys_section").to_string(),
        ));
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::Constraints, &unique_specs),
        ));
        for (row, key) in ready.working.unique_keys.iter().enumerate() {
            if filter.is_active() && !filter.matches(&key.name) {
                continue;
            }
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
            if self.props_column_visible(GridPropsPage::Constraints, "unique_num") {
                line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            }
            if self.props_column_visible(GridPropsPage::Constraints, "unique_name") {
                let name_editing = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id
                            && edit.row == row
                            && edit.field == PropsCellField::UniqueKeyName
                    })
                    .map(|edit| edit.input.clone());
                line = line.child(Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::Constraints,
                    row,
                    PropsCellField::UniqueKeyName,
                    220.0,
                    key.name.clone(),
                    name_editing,
                    &weak,
                    theme,
                ));
            }
            if self.props_column_visible(GridPropsPage::Constraints, "unique_columns") {
                let columns_editing = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id
                            && edit.row == row
                            && edit.field == PropsCellField::UniqueKeyColumns
                    })
                    .map(|edit| edit.input.clone());
                line = line.child(Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::Constraints,
                    row,
                    PropsCellField::UniqueKeyColumns,
                    0.0,
                    key.columns.join(", "),
                    columns_editing,
                    &weak,
                    theme,
                ));
            }
            grid = grid.child(line);
        }
        // 检查约束
        grid = grid.child(Self::props_section_label(
            theme,
            t!("grid.props.checks_section").to_string(),
        ));
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::Constraints, &check_specs),
        ));
        for (row, check) in ready.working.checks.iter().enumerate() {
            if filter.is_active() && !filter.matches(&check.name) {
                continue;
            }
            let selected = row == ready.selected_extra;
            let mut line = div()
                .flex()
                .flex_row()
                .flex_none()
                .h(px(22.0))
                .items_center()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .when(selected, |style| style.bg(rgb(theme.tree_active_bg)));
            if self.props_column_visible(GridPropsPage::Constraints, "check_num") {
                line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            }
            for (field, width, value) in [
                (PropsCellField::CheckName, 220.0, check.name.clone()),
                (
                    PropsCellField::CheckExpression,
                    0.0,
                    check.expression.clone(),
                ),
            ] {
                let visible_id = if field == PropsCellField::CheckName {
                    "check_name"
                } else {
                    "check_expression"
                };
                if !self.props_column_visible(GridPropsPage::Constraints, visible_id) {
                    continue;
                }
                let editing_input = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id && edit.row == row && edit.field == field
                    })
                    .map(|edit| edit.input.clone());
                line = line.child(Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::Constraints,
                    row,
                    field,
                    width,
                    value,
                    editing_input,
                    &weak,
                    theme,
                ));
            }
            grid = grid.child(line);
        }
        // The save/cancel/preview bar lives at the pane's bottom (see the columns page).
        grid.into_any_element()
    }

    /// The 触发器 page in edit mode: name/timing/event/statement as editable cells. MySQL
    /// assembles the statement from the parts; the other engines re-run the statement text
    /// itself, which carries the complete `CREATE TRIGGER` statement.
    pub(super) fn render_props_triggers_edit(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return div().into_any_element();
        };
        let specs = props_bar::props_trigger_specs();
        let mut grid = div()
            .id("props-triggers-edit")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::Triggers, &specs),
        ));
        let filter = self.props_row_filter(grid_id, GridPropsPage::Triggers);
        for (row, trigger) in ready.working.triggers.iter().enumerate() {
            if filter.is_active() && !filter.matches(&trigger.name) {
                continue;
            }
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
            if self.props_column_visible(GridPropsPage::Triggers, "num") {
                line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            }
            for field in [
                PropsTriggerField::Name,
                PropsTriggerField::Timing,
                PropsTriggerField::Event,
                PropsTriggerField::Statement,
            ] {
                if !self
                    .props_column_visible(GridPropsPage::Triggers, props_trigger_field_id(field))
                {
                    continue;
                }
                let editing_input = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id
                            && edit.row == row
                            && edit.field == PropsCellField::Trigger(field)
                    })
                    .map(|edit| edit.input.clone());
                let cell = Self::props_edit_text_cell(
                    grid_id,
                    GridPropsPage::Triggers,
                    row,
                    PropsCellField::Trigger(field),
                    props_trigger_field_width(field),
                    trigger_field_value(trigger, field),
                    editing_input,
                    &weak,
                    theme,
                );
                line = line.child(cell);
            }
            grid = grid.child(line);
        }
        // The save/cancel/preview bar lives at the pane's bottom (see the columns page).
        grid.into_any_element()
    }

    /// The 分区 page in edit mode (MySQL/MariaDB only): the whole `PARTITION BY …` clause as
    /// one editable cell — the schema keeps it as a single string so options the designer does
    /// not model survive a save untouched.
    pub(super) fn render_props_partitions_edit(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return div().into_any_element();
        };
        let mut grid = div()
            .id("props-partitions-edit")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        let specs = props_bar::props_partition_specs();
        grid = grid.child(Self::props_header_row(
            theme,
            &self.props_visible_header(GridPropsPage::Partitions, &specs),
        ));
        let mut line = div()
            .flex()
            .flex_row()
            .flex_none()
            .h(px(22.0))
            .items_center()
            .border_b_1()
            .border_color(rgb(theme.grid_line))
            .when(ready.selected == 0, |style| {
                style.bg(rgb(theme.tree_active_bg))
            });
        if self.props_column_visible(GridPropsPage::Partitions, "num") {
            line = line.child(Self::props_cell(theme, "1".to_string(), 36.0, true));
        }
        if self.props_column_visible(GridPropsPage::Partitions, "clause") {
            line = line.child(Self::props_cell(
                theme,
                t!("grid.props.partition_clause").to_string(),
                220.0,
                true,
            ));
        }
        if self.props_column_visible(GridPropsPage::Partitions, "value") {
            let editing_input = self
                .props_cell_edit
                .as_ref()
                .filter(|edit| {
                    edit.grid_id == grid_id
                        && edit.row == 0
                        && edit.field == PropsCellField::PartitionClause
                })
                .map(|edit| edit.input.clone());
            line = line.child(Self::props_edit_text_cell(
                grid_id,
                GridPropsPage::Partitions,
                0,
                PropsCellField::PartitionClause,
                0.0,
                ready.working.partitioning.clone(),
                editing_input,
                &weak,
                theme,
            ));
        }
        grid = grid.child(line);
        // The save/cancel/preview bar lives at the pane's bottom (see the columns page).
        grid.into_any_element()
    }

    /// The 属性 pane's bottom bar (DBeaver's list toolbar): 刷新 | 保存 / SQL 预览 / 撤销, then
    /// the page's row actions, the status line, and the item count on the right. Always drawn,
    /// so 保存/撤销 stay reachable whatever holds the focus; a greyed 保存 mirrors DBeaver's
    /// disabled save with no pending changes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn props_page_bottom_bar(
        &self,
        grid_id: u64,
        page: GridPropsPage,
        properties: &dbear_core::TableProperties,
        weak: WeakEntity<AppView>,
        theme: Theme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let edit = match self.props_column_edits.get(&grid_id) {
            Some(PropsColumnsEdit::Ready(ready)) => Some(ready),
            _ => None,
        };
        let (dirty, saving, status) = edit
            .map(|ready| (ready.dirty, ready.saving, ready.status.clone()))
            .unwrap_or((false, false, None));
        // The 分区 page only enters edit mode where the driver can save the clause.
        let partitions_editable =
            page != GridPropsPage::Partitions || self.grid_supports_partition_edit(grid_id, cx);
        let actions: &[(PropsEditSection, &'static str, bool)] = if partitions_editable {
            match page {
                GridPropsPage::Columns => PROPS_COLUMNS_ACTIONS,
                GridPropsPage::Constraints => PROPS_CONSTRAINTS_ACTIONS,
                GridPropsPage::ForeignKeys => PROPS_FOREIGN_KEYS_ACTIONS,
                GridPropsPage::Indexes => PROPS_INDEXES_ACTIONS,
                GridPropsPage::Triggers => PROPS_TRIGGERS_ACTIONS,
                _ => &[],
            }
        } else {
            &[]
        };
        let delete_ready = |row_section: PropsEditSection| {
            edit.as_ref()
                .is_some_and(|ready| Self::props_edit_row_count(&ready.working, row_section) > 0)
        };
        let actions_ready =
            edit.is_some() && partitions_editable && props_bar::props_page_filterable(page);
        let row_filter = if actions_ready {
            self.props_row_filter(grid_id, page)
        } else {
            props_bar::PropsRowFilter::default()
        };
        let visible = |name: &str| !row_filter.is_active() || row_filter.matches(name);
        let count = match (&edit, page) {
            (Some(ready), GridPropsPage::Columns) => Some(
                ready
                    .working
                    .columns
                    .iter()
                    .filter(|column| visible(&column.name))
                    .count(),
            ),
            (Some(ready), GridPropsPage::Constraints) => Some(
                ready
                    .working
                    .unique_keys
                    .iter()
                    .filter(|key| visible(&key.name))
                    .count()
                    + ready
                        .working
                        .checks
                        .iter()
                        .filter(|check| visible(&check.name))
                        .count(),
            ),
            (Some(ready), GridPropsPage::ForeignKeys) => Some(
                ready
                    .working
                    .foreign_keys
                    .iter()
                    .filter(|foreign_key| visible(&foreign_key.name))
                    .count(),
            ),
            (Some(ready), GridPropsPage::Indexes) => Some(
                ready
                    .working
                    .indexes
                    .iter()
                    .filter(|index| visible(&index.name))
                    .count(),
            ),
            (Some(ready), GridPropsPage::Triggers) => Some(
                ready
                    .working
                    .triggers
                    .iter()
                    .filter(|trigger| visible(&trigger.name))
                    .count(),
            ),
            (
                None,
                GridPropsPage::Columns
                | GridPropsPage::Constraints
                | GridPropsPage::ForeignKeys
                | GridPropsPage::Indexes
                | GridPropsPage::Triggers,
            ) => Some(Self::props_readonly_row_count(page, properties)),
            _ => None,
        };
        let status = if saving {
            (t!("grid.props.saving").to_string(), theme.text_muted)
        } else if let Some((ok, message)) = &status {
            let color = if *ok { theme.success } else { theme.danger };
            (message.clone(), color)
        } else if dirty {
            (t!("grid.props.unsaved").to_string(), theme.warning)
        } else {
            (String::new(), theme.text_muted)
        };

        let refresh_weak = weak.clone();
        let save_weak = weak.clone();
        let preview_weak = weak.clone();
        let revert_weak = weak.clone();
        let mut bar = div()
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
            // 刷新 reloads the document; a dirty draft asks first (the 撤销 confirm).
            .child(ui::button(
                format!("props-refresh-{grid_id}"),
                t!("grid.refresh").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, window, cx| {
                    let _ = refresh_weak.update(cx, |app, cx| {
                        app.reload_grid_table_properties(grid_id, window, cx)
                    });
                },
            ))
            .child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(rgb(theme.border)),
            );
        bar = bar.child(ui::button(
            format!("props-save-{grid_id}"),
            t!("common.save").to_string(),
            if dirty && !saving {
                ButtonKind::Default
            } else {
                ButtonKind::Disabled
            },
            theme,
            move |_event, _window, cx| {
                let _ = save_weak.update(cx, |app, cx| app.save_props_columns(grid_id, cx));
            },
        ));
        bar = bar.child(ui::button(
            format!("props-preview-{grid_id}"),
            t!("grid.props.preview_sql").to_string(),
            if edit.as_ref().is_some_and(|ready| !ready.saving) {
                ButtonKind::Normal
            } else {
                ButtonKind::Disabled
            },
            theme,
            move |_event, window, cx| {
                let _ = preview_weak.update(cx, |app, cx| {
                    app.preview_props_columns_sql(grid_id, window, cx)
                });
            },
        ));
        bar = bar.child(ui::button(
            format!("props-revert-{grid_id}"),
            t!("grid.props.revert").to_string(),
            if edit.is_some() {
                ButtonKind::Normal
            } else {
                ButtonKind::Disabled
            },
            theme,
            move |_event, window, cx| {
                let _ = revert_weak.update(cx, |app, cx| {
                    app.cancel_props_columns_edit(grid_id, window, cx)
                });
            },
        ));
        bar = bar.child(
            div()
                .flex_none()
                .w(px(1.0))
                .h(px(16.0))
                .bg(rgb(theme.border)),
        );
        for &(row_section, label_key, is_add) in actions {
            let action_weak = weak.clone();
            let action_id = SharedString::from(format!(
                "props-bar-{grid_id}-{}-{}",
                props_section_id(row_section),
                if is_add { "add" } else { "del" }
            ));
            // A non-session page's 添加 opens the edit session (the action is replayed once the
            // schema is in); 删除 needs a session with at least one row in its list.
            let enabled = is_add || delete_ready(row_section);
            bar = bar.child(ui::button(
                action_id,
                t!(label_key).to_string(),
                if enabled {
                    ButtonKind::Normal
                } else {
                    ButtonKind::Disabled
                },
                theme,
                move |_event, _window, cx| {
                    let _ = action_weak.update(cx, |app, cx| {
                        if app.props_column_edits.contains_key(&grid_id) {
                            if is_add {
                                app.props_edit_add_row(grid_id, row_section, cx);
                            } else {
                                app.props_edit_delete_row(grid_id, row_section, cx);
                            }
                        } else if is_add {
                            app.begin_props_columns_edit(
                                grid_id,
                                Some(PropsPendingAction::AddRow(row_section)),
                                cx,
                            );
                        }
                    });
                },
            ));
        }
        if actions_ready
            && page == GridPropsPage::Columns
            && self.grid_supports_column_reorder(grid_id, cx)
        {
            // DBeaver's MySQL column reorderer buttons: move top/up/down/bottom the selected 列.
            let selected = edit.as_ref().map(|ready| ready.selected).unwrap_or(0);
            let len = edit
                .as_ref()
                .map(|ready| ready.working.columns.len())
                .unwrap_or(0);
            for (target, label_key) in [
                (PropsMoveTarget::Top, "grid.props.move_top"),
                (PropsMoveTarget::Up, "grid.props.move_up"),
                (PropsMoveTarget::Down, "grid.props.move_down"),
                (PropsMoveTarget::Bottom, "grid.props.move_bottom"),
            ] {
                let move_weak = weak.clone();
                let enabled = match target {
                    PropsMoveTarget::Top | PropsMoveTarget::Up => selected > 0,
                    PropsMoveTarget::Down | PropsMoveTarget::Bottom => selected + 1 < len,
                };
                bar = bar.child(ui::button(
                    format!("props-move-{grid_id}-{}", move_target_id(target)),
                    t!(label_key).to_string(),
                    if enabled {
                        ButtonKind::Normal
                    } else {
                        ButtonKind::Disabled
                    },
                    theme,
                    move |_event, _window, cx| {
                        let _ = move_weak.update(cx, |app, cx| {
                            app.props_edit_move_column(grid_id, target, cx);
                        });
                    },
                ));
            }
        }
        if actions_ready {
            // DBeaver's ItemListControl toolbar order: page actions, reorder actions, separator,
            // Filter settings (funnel) and Configure columns (gear).
            bar = bar.child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(rgb(theme.border)),
            );
            let filter_weak = weak.clone();
            bar = bar.child(ui::button(
                format!("props-filter-{grid_id}"),
                t!("grid.props.filter_settings").to_string(),
                if self.props_filter_active(grid_id, page) {
                    ButtonKind::Default
                } else {
                    ButtonKind::Normal
                },
                theme,
                move |_event, _window, cx| {
                    let _ = filter_weak.update(cx, |app, cx| {
                        app.open_props_filter_dialog(grid_id, page, cx);
                    });
                },
            ));
            let columns_weak = weak.clone();
            bar = bar.child(ui::button(
                format!("props-columns-{grid_id}"),
                t!("grid.props.configure_columns").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, _window, cx| {
                    let _ = columns_weak.update(cx, |app, cx| {
                        app.open_props_columns_dialog(grid_id, page, cx);
                    });
                },
            ));
        }
        bar = bar.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(12.0))
                .text_color(rgb(status.1))
                .child(status.0),
        );
        if let Some(count) = count {
            bar = bar.child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(if count == 0 {
                        t!("grid.props.no_items").to_string()
                    } else {
                        t!("grid.props.item_count", count = count).to_string()
                    }),
            );
        }
        if actions_ready {
            // The default toolbar's search action lives at the right end (DBeaver's
            // `ProgressPageControl.createProgressPanel` search controls).
            if self.props_search_shown(grid_id, page) {
                bar = bar.child(props_bar::props_search_field(
                    grid_id,
                    page,
                    &self.props_search_input,
                    weak.clone(),
                    theme,
                ));
            } else {
                bar = bar.child(props_bar::props_search_trigger(
                    grid_id,
                    page,
                    weak.clone(),
                    theme,
                ));
            }
        }
        bar.into_any_element()
    }

    /// The read-only page's item count (DBeaver's `12 项` label) for the pages that show one.
    fn props_readonly_row_count(
        page: GridPropsPage,
        properties: &dbear_core::TableProperties,
    ) -> usize {
        match page {
            GridPropsPage::Columns => properties.columns.len(),
            GridPropsPage::Constraints => properties.constraints.len(),
            GridPropsPage::ForeignKeys => properties.foreign_keys.len(),
            GridPropsPage::Indexes => properties.indexes.len(),
            GridPropsPage::Triggers => properties.triggers.len(),
            _ => 0,
        }
    }

    /// Reload the table's 属性 document from the server (the bar's 刷新): the draft is
    /// dropped and the edit session re-bases on a fresh schema, like DBeaver's refresh. A dirty
    /// draft asks first, exactly like 撤销.
    pub(super) fn reload_grid_table_properties(
        &mut self,
        grid_id: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let dirty = matches!(
            self.props_column_edits.get(&grid_id),
            Some(PropsColumnsEdit::Ready(ready)) if ready.dirty
        );
        if !dirty {
            self.reload_grid_table_properties_now(grid_id, cx);
            return;
        }
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let theme = app.read(cx).theme;
            let discard_app = app.downgrade();
            dialog
                .entrance(DialogEntrance::Fade)
                .title(t!("unsaved.title").to_string())
                .width(px(420.0))
                .centered()
                .content(move |content, _window, _cx| {
                    content.child(
                        div()
                            .flex()
                            .text_size(px(12.0))
                            .text_color(rgb(theme.text))
                            .child(t!("unsaved.message").to_string()),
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
                            "props-refresh-cancel",
                            t!("form.cancel").to_string(),
                            ButtonKind::Normal,
                            theme,
                            move |_event, window, cx| {
                                window.close_dialog(cx);
                            },
                        ))
                        .child(ui::button(
                            "props-refresh-discard",
                            t!("unsaved.discard").to_string(),
                            ButtonKind::Default,
                            theme,
                            move |_event, window, cx| {
                                window.close_dialog(cx);
                                let _ = discard_app.update(cx, |app, cx| {
                                    app.reload_grid_table_properties_now(grid_id, cx)
                                });
                            },
                        )),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("form.cancel").to_string())
                        .on_ok(|_, _window, _cx| true),
                )
        });
    }

    fn reload_grid_table_properties_now(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        self.props_column_edits.remove(&grid_id);
        self.props_edit_pending.remove(&grid_id);
        if self
            .props_cell_edit
            .as_ref()
            .is_some_and(|edit| edit.grid_id == grid_id)
        {
            self.close_props_cell_edit();
        }
        self.grid_table_properties.remove(&grid_id);
        self.ensure_grid_table_properties(grid_id, cx);
        self.begin_props_columns_edit(grid_id, None, cx);
    }
}

/// The 属性 pages' bottom-bar row actions, as `(section, label key, is_add)`. Static so the bar
/// does not build a fresh `Vec` of translated strings on every render; the label is looked up
/// only for the buttons actually drawn.
const PROPS_COLUMNS_ACTIONS: &[(PropsEditSection, &str, bool)] = &[
    (PropsEditSection::Columns, "grid.props.add_column", true),
    (PropsEditSection::Columns, "grid.props.delete_column", false),
];
const PROPS_CONSTRAINTS_ACTIONS: &[(PropsEditSection, &str, bool)] = &[
    (
        PropsEditSection::UniqueKeys,
        "grid.props.add_unique_key",
        true,
    ),
    (
        PropsEditSection::UniqueKeys,
        "grid.props.delete_unique_key",
        false,
    ),
    (PropsEditSection::Checks, "grid.props.add_check", true),
    (PropsEditSection::Checks, "grid.props.delete_check", false),
];
const PROPS_FOREIGN_KEYS_ACTIONS: &[(PropsEditSection, &str, bool)] = &[
    (
        PropsEditSection::ForeignKeys,
        "grid.props.add_foreign_key",
        true,
    ),
    (
        PropsEditSection::ForeignKeys,
        "grid.props.delete_foreign_key",
        false,
    ),
];
const PROPS_INDEXES_ACTIONS: &[(PropsEditSection, &str, bool)] = &[
    (PropsEditSection::Indexes, "grid.props.add_index", true),
    (PropsEditSection::Indexes, "grid.props.delete_index", false),
];
const PROPS_TRIGGERS_ACTIONS: &[(PropsEditSection, &str, bool)] = &[
    (PropsEditSection::Triggers, "grid.props.add_trigger", true),
    (
        PropsEditSection::Triggers,
        "grid.props.delete_trigger",
        false,
    ),
];

/// Stable numeric ids for the clickable cells (unique per grid/row/column), fed into the
/// allocation-free opaque element id alongside the row.
fn props_field_code(field: PropsCellField) -> u32 {
    match field {
        PropsCellField::Column(field) => match field {
            PropsColumnField::Name => 0,
            PropsColumnField::DataType => 1,
            PropsColumnField::Length => 2,
            PropsColumnField::Decimals => 3,
            PropsColumnField::Default => 4,
            PropsColumnField::Comment => 5,
        },
        PropsCellField::Index(field) => match field {
            PropsIndexField::Name => 6,
            PropsIndexField::Columns => 7,
            PropsIndexField::IndexType => 8,
            PropsIndexField::Comment => 9,
        },
        PropsCellField::ForeignKey(field) => match field {
            PropsFkField::Name => 10,
            PropsFkField::Columns => 11,
            PropsFkField::ReferencedSchema => 12,
            PropsFkField::ReferencedTable => 13,
            PropsFkField::ReferencedColumns => 14,
            PropsFkField::OnDelete => 15,
            PropsFkField::OnUpdate => 16,
        },
        PropsCellField::UniqueKeyName => 17,
        PropsCellField::UniqueKeyColumns => 18,
        PropsCellField::CheckName => 19,
        PropsCellField::CheckExpression => 20,
        PropsCellField::Trigger(field) => match field {
            PropsTriggerField::Name => 21,
            PropsTriggerField::Timing => 22,
            PropsTriggerField::Event => 23,
            PropsTriggerField::Statement => 24,
        },
        PropsCellField::PartitionClause => 25,
    }
}

fn move_target_id(target: PropsMoveTarget) -> &'static str {
    match target {
        PropsMoveTarget::Top => "top",
        PropsMoveTarget::Up => "up",
        PropsMoveTarget::Down => "down",
        PropsMoveTarget::Bottom => "bottom",
    }
}

/// Short ids for the bottom bar's row-action buttons.
fn props_section_id(section: PropsEditSection) -> &'static str {
    match section {
        PropsEditSection::Columns => "columns",
        PropsEditSection::Indexes => "indexes",
        PropsEditSection::ForeignKeys => "foreign-keys",
        PropsEditSection::UniqueKeys => "unique-keys",
        PropsEditSection::Checks => "checks",
        PropsEditSection::Triggers => "triggers",
        PropsEditSection::Partitions => "partitions",
    }
}

/// Flag-cell id codes: the 列 page's three toggles, then the 索引 page's PK mirror and 唯一 toggle
/// (the index codes stay apart from the column ones so the two pages never share a cell id).
const PROPS_FLAG_INDEX_PK: u32 = 3;
const PROPS_FLAG_INDEX_UNIQUE: u32 = 4;

fn props_flag_code(flag: PropsColumnFlag) -> u32 {
    match flag {
        PropsColumnFlag::Nullable => 0,
        PropsColumnFlag::PrimaryKey => 1,
        PropsColumnFlag::AutoIncrement => 2,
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

/// The fixed width of one text column in the indexes edit grid (`0.0` = stretch, the columns).
fn props_index_field_width(field: PropsIndexField) -> f32 {
    match field {
        PropsIndexField::Name => 170.0,
        PropsIndexField::Columns => 0.0,
        PropsIndexField::IndexType => 90.0,
        PropsIndexField::Comment => 170.0,
    }
}

/// The fixed width of one text column in the foreign-keys edit grid (`0.0` = stretch).
fn props_foreign_key_field_width(field: PropsFkField) -> f32 {
    match field {
        PropsFkField::Name => 150.0,
        PropsFkField::Columns => 130.0,
        PropsFkField::ReferencedSchema => 100.0,
        PropsFkField::ReferencedTable => 130.0,
        PropsFkField::ReferencedColumns => 130.0,
        PropsFkField::OnDelete => 85.0,
        PropsFkField::OnUpdate => 0.0,
    }
}

/// The fixed width of one text column in the triggers edit grid (`0.0` = stretch).
fn props_trigger_field_width(field: PropsTriggerField) -> f32 {
    match field {
        PropsTriggerField::Name => 170.0,
        PropsTriggerField::Timing => 80.0,
        PropsTriggerField::Event => 90.0,
        PropsTriggerField::Statement => 0.0,
    }
}

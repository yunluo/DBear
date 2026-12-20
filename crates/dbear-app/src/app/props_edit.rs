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

/// Which list of the edit session a toolbar button or a row click acts on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PropsEditSection {
    Columns,
    Indexes,
    ForeignKeys,
    UniqueKeys,
    Checks,
    Triggers,
    /// The 分区 page's clause cell — never a row-action target, only selection.
    Partitions,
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

/// Read one text cell of an index definition (the 列 cell joins the member columns).
fn index_field_value(index: &dbear_core::IndexDef, field: PropsIndexField) -> String {
    match field {
        PropsIndexField::Name => index.name.clone(),
        PropsIndexField::Columns => index
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>()
            .join(", "),
        PropsIndexField::IndexType => index.index_type.clone(),
        PropsIndexField::Comment => index.comment.clone(),
    }
}

/// Write one text cell of an index definition; the 列 cell splits on commas.
fn set_index_field_value(index: &mut dbear_core::IndexDef, field: PropsIndexField, text: &str) {
    match field {
        PropsIndexField::Name => index.name = text.to_string(),
        PropsIndexField::Columns => {
            index.columns = text
                .split(',')
                .map(|part| part.trim())
                .filter(|part| !part.is_empty())
                .map(dbear_core::IndexColumnDef::new)
                .collect();
        }
        PropsIndexField::IndexType => index.index_type = text.to_string(),
        PropsIndexField::Comment => index.comment = text.to_string(),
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
        PropsFkField::Name => foreign_key.name = text.to_string(),
        PropsFkField::Columns => {
            foreign_key.columns = split_column_list(text);
        }
        PropsFkField::ReferencedSchema => {
            if foreign_key.referenced_schema != text {
                foreign_key.referenced_columns.clear();
                foreign_key.referenced_schema = text.to_string();
            }
        }
        PropsFkField::ReferencedTable => {
            if foreign_key.referenced_table != text {
                foreign_key.referenced_columns.clear();
                foreign_key.referenced_table = text.to_string();
            }
        }
        PropsFkField::ReferencedColumns => foreign_key.referenced_columns = split_column_list(text),
        PropsFkField::OnDelete => foreign_key.on_delete = text.to_string(),
        PropsFkField::OnUpdate => foreign_key.on_update = text.to_string(),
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
        PropsTriggerField::Name => trigger.name = text.to_string(),
        PropsTriggerField::Timing => trigger.timing = text.to_string(),
        PropsTriggerField::Event => trigger.event = text.to_string(),
        PropsTriggerField::Statement => trigger.statement = text.to_string(),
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
                key.name = text.to_string();
            }
        }
        PropsCellField::UniqueKeyColumns => {
            if let Some(key) = schema.unique_keys.get_mut(row) {
                key.columns = split_column_list(text);
            }
        }
        PropsCellField::CheckName => {
            if let Some(check) = schema.checks.get_mut(row) {
                check.name = text.to_string();
            }
        }
        PropsCellField::CheckExpression => {
            if let Some(check) = schema.checks.get_mut(row) {
                check.expression = text.to_string();
            }
        }
        PropsCellField::Trigger(field) => {
            if let Some(trigger) = schema.triggers.get_mut(row) {
                set_trigger_field_value(trigger, field, text);
            }
        }
        PropsCellField::PartitionClause => schema.partitioning = text.to_string(),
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
            if state.table.is_empty() || matches!(state.connection.driver_id().as_str(), "redis") {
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
                                selected_extra: 0,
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
        if let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get_mut(&grid_id) {
            set_props_cell_field_value(&mut ready.working, row, field, text);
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
            && let Some(value) = props_cell_field_value(&ready.original, row, field)
        {
            set_props_cell_field_value(&mut ready.working, row, field, &value);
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

    /// 保存: build the engine-dialect change script from the diff and run it on the connection,
    /// exactly like the table designer's save.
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

    /// One editable text cell of an edit grid: the click target (a single click selects the
    /// row, a double click opens the in-place editor) with the value or the live editor inside.
    #[allow(clippy::too_many_arguments)]
    fn props_edit_text_cell(
        grid_id: u64,
        row: usize,
        field: PropsCellField,
        width: f32,
        value: String,
        editing_input: Option<Entity<TextInput>>,
        weak: WeakEntity<AppView>,
        theme: Theme,
    ) -> AnyElement {
        let cell_weak = weak.clone();
        let cell_id = SharedString::from(format!(
            "props-cell-{grid_id}-{row}-{}",
            props_field_id(field)
        ));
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
        weak: WeakEntity<AppView>,
        theme: Theme,
        on_toggle: impl Fn(&mut AppView, &mut Context<'_, AppView>) + 'static,
    ) -> AnyElement {
        let flag_weak = weak.clone();
        let flag_id = SharedString::from(format!(
            "props-flag-{grid_id}-{row}-{}",
            if active { "pk" } else { "unique" }
        ));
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

    /// The DBeaver-style action bar under an edit grid: the lists' row actions, the save pair,
    /// the SQL preview, and the status label on the right.
    fn render_props_edit_bar(
        ready: &PropsColumnsReady,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        theme: Theme,
        actions: &[(PropsEditSection, String, bool)],
    ) -> AnyElement {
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
            .bg(rgb(theme.editor_bg));
        for (section, label, is_add) in actions {
            let action_weak = weak.clone();
            let action_id = SharedString::from(format!(
                "props-bar-{grid_id}-{}-{}",
                props_section_id(*section),
                if *is_add { "add" } else { "del" }
            ));
            let section = *section;
            let is_add = *is_add;
            bar = bar.child(ui::button(
                action_id,
                label.clone(),
                ButtonKind::Normal,
                theme,
                move |_event, _window, cx| {
                    let _ = action_weak.update(cx, |app, cx| {
                        if is_add {
                            app.props_edit_add_row(grid_id, section, cx);
                        } else {
                            app.props_edit_delete_row(grid_id, section, cx);
                        }
                    });
                },
            ));
        }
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
        bar = bar
            .child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(rgb(theme.border)),
            )
            .child(ui::button(
                format!("props-save-{grid_id}"),
                t!("grid.props.save").to_string(),
                save_kind,
                theme,
                move |_event, _window, cx| {
                    let _ = save_weak.update(cx, |app, cx| app.save_props_columns(grid_id, cx));
                },
            ))
            .child(ui::button(
                format!("props-cancel-{grid_id}"),
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                move |_event, _window, cx| {
                    let _ = cancel_weak
                        .update(cx, |app, cx| app.cancel_props_columns_edit(grid_id, cx));
                },
            ))
            .child(ui::button(
                format!("props-preview-{grid_id}"),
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
        bar.into_any_element()
    }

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
                    row,
                    PropsCellField::Column(field),
                    props_edit_column_width(field),
                    props_field_value(column, field),
                    editing_input,
                    weak.clone(),
                    theme,
                ));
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
        let columns = props_index_columns();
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
        grid = grid.child(Self::props_header_row(theme, &columns));
        for (row, index) in ready.working.indexes.iter().enumerate() {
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
            line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            for field in [
                PropsIndexField::Name,
                PropsIndexField::Columns,
                PropsIndexField::IndexType,
                PropsIndexField::Comment,
            ] {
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
                    row,
                    PropsCellField::Index(field),
                    width,
                    index_field_value(index, field),
                    editing_input,
                    weak.clone(),
                    theme,
                );
                line = line.child(cell);
            }
            // PK is the 列 page's business: the checkbox only mirrors the state.
            line = line.child(Self::props_edit_flag_cell(
                grid_id,
                row,
                index.primary,
                false,
                44.0,
                weak.clone(),
                theme,
                |_app, _cx| {},
            ));
            line = line.child(Self::props_edit_flag_cell(
                grid_id,
                row,
                index.unique,
                true,
                44.0,
                weak.clone(),
                theme,
                move |app, cx| app.toggle_props_index_unique(grid_id, row, cx),
            ));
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
        let columns = props_foreign_key_columns();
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
        grid = grid.child(Self::props_header_row(theme, &columns));
        for (row, foreign_key) in ready.working.foreign_keys.iter().enumerate() {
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
            line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            for field in [
                PropsFkField::Name,
                PropsFkField::Columns,
                PropsFkField::ReferencedSchema,
                PropsFkField::ReferencedTable,
                PropsFkField::ReferencedColumns,
                PropsFkField::OnDelete,
                PropsFkField::OnUpdate,
            ] {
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
                    row,
                    PropsCellField::ForeignKey(field),
                    width,
                    foreign_key_field_value(foreign_key, field),
                    editing_input,
                    weak.clone(),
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
        // 唯一键
        grid = grid.child(Self::props_section_label(
            theme,
            t!("grid.props.unique_keys_section").to_string(),
        ));
        grid = grid.child(Self::props_header_row(theme, &props_unique_key_columns()));
        for (row, key) in ready.working.unique_keys.iter().enumerate() {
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
            line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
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
                row,
                PropsCellField::UniqueKeyName,
                220.0,
                key.name.clone(),
                name_editing,
                weak.clone(),
                theme,
            ));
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
                row,
                PropsCellField::UniqueKeyColumns,
                0.0,
                key.columns.join(", "),
                columns_editing,
                weak.clone(),
                theme,
            ));
            grid = grid.child(line);
        }
        // 检查约束
        grid = grid.child(Self::props_section_label(
            theme,
            t!("grid.props.checks_section").to_string(),
        ));
        grid = grid.child(Self::props_header_row(theme, &props_check_columns()));
        for (row, check) in ready.working.checks.iter().enumerate() {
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
            line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            for (field, width, value) in [
                (PropsCellField::CheckName, 220.0, check.name.clone()),
                (
                    PropsCellField::CheckExpression,
                    0.0,
                    check.expression.clone(),
                ),
            ] {
                let editing_input = self
                    .props_cell_edit
                    .as_ref()
                    .filter(|edit| {
                        edit.grid_id == grid_id && edit.row == row && edit.field == field
                    })
                    .map(|edit| edit.input.clone());
                line = line.child(Self::props_edit_text_cell(
                    grid_id,
                    row,
                    field,
                    width,
                    value,
                    editing_input,
                    weak.clone(),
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
        let columns = props_trigger_columns();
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
        grid = grid.child(Self::props_header_row(theme, &columns));
        for (row, trigger) in ready.working.triggers.iter().enumerate() {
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
            line = line.child(Self::props_cell(theme, (row + 1).to_string(), 36.0, true));
            for field in [
                PropsTriggerField::Name,
                PropsTriggerField::Timing,
                PropsTriggerField::Event,
                PropsTriggerField::Statement,
            ] {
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
                    row,
                    PropsCellField::Trigger(field),
                    props_trigger_field_width(field),
                    trigger_field_value(trigger, field),
                    editing_input,
                    weak.clone(),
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
        grid = grid.child(Self::props_header_row(theme, &props_partition_columns()));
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
        line = line.child(Self::props_cell(theme, "1".to_string(), 36.0, true));
        line = line.child(Self::props_cell(
            theme,
            t!("grid.props.partition_clause").to_string(),
            220.0,
            true,
        ));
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
            0,
            PropsCellField::PartitionClause,
            0.0,
            ready.working.partitioning.clone(),
            editing_input,
            weak.clone(),
            theme,
        ));
        grid = grid.child(line);
        // The save/cancel/preview bar lives at the pane's bottom (see the columns page).
        grid.into_any_element()
    }

    /// The bottom bar of the 属性 pane: while an edit session is open it is the shared
    /// save/cancel/preview bar (the row actions follow the page), and `None` when the page has
    /// no edit session. The shell draws it under the category list and the page grid, the way
    /// DBeaver keeps its editor toolbar at the bottom edge of the 属性 pane.
    pub(super) fn props_page_bottom_bar(
        &self,
        grid_id: u64,
        page: GridPropsPage,
        weak: WeakEntity<AppView>,
        theme: Theme,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let Some(PropsColumnsEdit::Ready(ready)) = self.props_column_edits.get(&grid_id) else {
            return None;
        };
        // The 分区 page only enters edit mode where the driver can save the clause.
        if page == GridPropsPage::Partitions && !self.grid_supports_partition_edit(grid_id, cx) {
            return None;
        }
        let actions: Vec<(PropsEditSection, String, bool)> = match page {
            GridPropsPage::Columns => vec![
                (
                    PropsEditSection::Columns,
                    t!("grid.props.add_column").to_string(),
                    true,
                ),
                (
                    PropsEditSection::Columns,
                    t!("grid.props.delete_column").to_string(),
                    false,
                ),
            ],
            GridPropsPage::Constraints => vec![
                (
                    PropsEditSection::UniqueKeys,
                    t!("grid.props.add_unique_key").to_string(),
                    true,
                ),
                (
                    PropsEditSection::UniqueKeys,
                    t!("grid.props.delete_unique_key").to_string(),
                    false,
                ),
                (
                    PropsEditSection::Checks,
                    t!("grid.props.add_check").to_string(),
                    true,
                ),
                (
                    PropsEditSection::Checks,
                    t!("grid.props.delete_check").to_string(),
                    false,
                ),
            ],
            GridPropsPage::ForeignKeys => vec![
                (
                    PropsEditSection::ForeignKeys,
                    t!("grid.props.add_foreign_key").to_string(),
                    true,
                ),
                (
                    PropsEditSection::ForeignKeys,
                    t!("grid.props.delete_foreign_key").to_string(),
                    false,
                ),
            ],
            GridPropsPage::Indexes => vec![
                (
                    PropsEditSection::Indexes,
                    t!("grid.props.add_index").to_string(),
                    true,
                ),
                (
                    PropsEditSection::Indexes,
                    t!("grid.props.delete_index").to_string(),
                    false,
                ),
            ],
            GridPropsPage::Triggers => vec![
                (
                    PropsEditSection::Triggers,
                    t!("grid.props.add_trigger").to_string(),
                    true,
                ),
                (
                    PropsEditSection::Triggers,
                    t!("grid.props.delete_trigger").to_string(),
                    false,
                ),
            ],
            _ => Vec::new(),
        };
        Some(Self::render_props_edit_bar(
            ready, grid_id, weak, theme, &actions,
        ))
    }
}

/// Stable short ids for the clickable cells (unique per grid/row/column).
fn props_field_id(field: PropsCellField) -> &'static str {
    match field {
        PropsCellField::Column(field) => match field {
            PropsColumnField::Name => "name",
            PropsColumnField::DataType => "type",
            PropsColumnField::Length => "length",
            PropsColumnField::Decimals => "decimals",
            PropsColumnField::Default => "default",
            PropsColumnField::Comment => "comment",
        },
        PropsCellField::Index(field) => match field {
            PropsIndexField::Name => "idx-name",
            PropsIndexField::Columns => "idx-columns",
            PropsIndexField::IndexType => "idx-type",
            PropsIndexField::Comment => "idx-comment",
        },
        PropsCellField::ForeignKey(field) => match field {
            PropsFkField::Name => "fk-name",
            PropsFkField::Columns => "fk-columns",
            PropsFkField::ReferencedSchema => "fk-ref-schema",
            PropsFkField::ReferencedTable => "fk-ref-table",
            PropsFkField::ReferencedColumns => "fk-ref-columns",
            PropsFkField::OnDelete => "fk-on-delete",
            PropsFkField::OnUpdate => "fk-on-update",
        },
        PropsCellField::UniqueKeyName => "uk-name",
        PropsCellField::UniqueKeyColumns => "uk-columns",
        PropsCellField::CheckName => "check-name",
        PropsCellField::CheckExpression => "check-expression",
        PropsCellField::Trigger(field) => match field {
            PropsTriggerField::Name => "trg-name",
            PropsTriggerField::Timing => "trg-timing",
            PropsTriggerField::Event => "trg-event",
            PropsTriggerField::Statement => "trg-statement",
        },
        PropsCellField::PartitionClause => "partition-clause",
    }
}

/// Short ids for the toolbar buttons' row-action dispatch.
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

/// The indexes edit grid's header layout: `(label, width)` pairs (`0.0` = stretch).
fn props_index_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.props.col_index_name").to_string(), 170.0),
        (t!("grid.props.col_columns").to_string(), 0.0),
        (t!("grid.props.col_type").to_string(), 90.0),
        ("PK".to_string(), 44.0),
        (t!("grid.props.col_unique").to_string(), 44.0),
        (t!("grid.columns.comment").to_string(), 170.0),
    ]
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

/// The foreign-keys edit grid's header layout (`0.0` = stretch).
fn props_foreign_key_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.props.col_name").to_string(), 150.0),
        (t!("grid.props.col_columns").to_string(), 130.0),
        (t!("design.fk.schema").to_string(), 100.0),
        (t!("design.fk.ref_table").to_string(), 130.0),
        (t!("design.fk.ref_columns").to_string(), 130.0),
        (t!("design.fk.delete").to_string(), 85.0),
        (t!("design.fk.update").to_string(), 0.0),
    ]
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

/// The unique-keys edit grid's header layout (`0.0` = stretch).
fn props_unique_key_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.props.col_name").to_string(), 220.0),
        (t!("grid.props.col_columns").to_string(), 0.0),
    ]
}

/// The check-constraints edit grid's header layout (`0.0` = stretch).
fn props_check_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.props.col_name").to_string(), 220.0),
        (t!("grid.props.col_expression").to_string(), 0.0),
    ]
}

/// The triggers edit grid's header layout (`0.0` = stretch).
fn props_trigger_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.props.col_name").to_string(), 170.0),
        (t!("grid.props.col_timing").to_string(), 80.0),
        (t!("grid.props.col_manipulation").to_string(), 90.0),
        (t!("grid.props.col_statement").to_string(), 0.0),
    ]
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

/// The 分区 edit grid's single row: the clause label and the `PARTITION BY …` text.
fn props_partition_columns() -> Vec<(String, f32)> {
    vec![
        ("#".to_string(), 36.0),
        (t!("grid.props.partition_clause").to_string(), 220.0),
        (t!("grid.props.col_value").to_string(), 0.0),
    ]
}

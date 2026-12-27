use super::backup::reveal_in_file_manager;
use super::*;

/// How many executed statements the in-memory Query Manager history keeps; older entries are
/// dropped so a long session's complete SQL texts cannot grow without bound.
const MAX_QUERY_HISTORY: usize = 2_000;

/// The connection material a group run needs, snapshotted when Run is pressed (the group's live
/// membership is resolved then, so later changes wait for the next run).
struct GroupQueryJob {
    target_index: usize,
    /// The profile id, so a successful connect updates the right node even if profiles were
    /// reordered while the run was in flight.
    connection_id: String,
    /// An already-open connection; otherwise the job connects with the saved password.
    existing: Option<Arc<dyn Connection>>,
    profile: Option<dbear_core::ConnectionProfile>,
    password: Option<String>,
    driver: Option<Arc<dyn dbear_core::Driver>>,
    dialect: dbear_core::DriverDialect,
}

/// One statement's outcome on one target, before it is installed into the UI.
struct GroupQueryOutcome {
    statement: String,
    elapsed: std::time::Duration,
    result: Result<Vec<dbear_core::QueryResult>, String>,
}

/// What 生成 SQL emits for a table (DBeaver's Generate SQL submenu). DDL bypasses the column
/// templates — it is the driver's `CREATE` script instead.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GenSqlKind {
    Select,
    Insert,
    Update,
    Delete,
    Ddl,
}

/// DBeaver-style statement templates over the table's columns: one column per line, `?` value
/// placeholders for the write forms, and the primary key (falling back to the first column when
/// the table declares none) in the WHERE of UPDATE/DELETE. Auto-increment and generated columns
/// stay out of INSERT/UPDATE, like DBeaver's generated statements. Table and column names are
/// quoted in the connection's dialect, so a catalog name containing spaces or statement
/// punctuation stays an identifier.
pub(super) fn generate_table_sql(
    kind: GenSqlKind,
    table: &str,
    columns: &[dbear_core::ColumnInfo],
    dialect: dbear_core::DriverDialect,
) -> String {
    let table = dialect.quote_table_name(table);
    let column_name = |column: &dbear_core::ColumnInfo| dialect.quote_identifier(&column.name);
    let writable: Vec<&dbear_core::ColumnInfo> = columns
        .iter()
        .filter(|column| !column.auto_increment && !column.generated)
        .collect();
    let key_column = columns.iter().find(|column| column.primary_key);
    let key_name = key_column
        .map(column_name)
        .or_else(|| columns.first().map(column_name))
        .unwrap_or_default();
    match kind {
        GenSqlKind::Select => {
            let mut sql = String::from("SELECT ");
            for (position, column) in columns.iter().enumerate() {
                if position > 0 {
                    sql.push_str(",\n\t");
                }
                sql.push_str(&column_name(column));
            }
            sql.push_str(&format!("\nFROM {table};"));
            sql
        }
        GenSqlKind::Insert => {
            let names = writable
                .iter()
                .map(|column| column_name(column))
                .collect::<Vec<_>>()
                .join(",\n\t");
            let marks = vec!["?"; writable.len()].join(",\n\t");
            format!("INSERT INTO {table} (\n\t{names}\n)\nVALUES (\n\t{marks}\n);")
        }
        GenSqlKind::Update => {
            let sets = writable
                .iter()
                .map(|column| format!("{} = ?", column_name(column)))
                .collect::<Vec<_>>()
                .join(",\n\t");
            format!("UPDATE {table}\nSET {sets}\nWHERE {key_name} = ?;")
        }
        GenSqlKind::Delete => {
            format!("DELETE FROM {table}\nWHERE {key_name} = ?;")
        }
        // DDL never reaches the column templates; the caller fetches the driver's script.
        GenSqlKind::Ddl => String::new(),
    }
}

impl AppView {
    pub(super) fn default_query_connection(&self, cx: &Context<'_, Self>) -> Option<usize> {
        // A database picked in the connection tree wins, even before its connection is connected.
        if let Some((connection_index, _)) = self.tree_selected_database(cx) {
            return Some(connection_index);
        }
        if let Some(pane) = self.object_pane.as_ref() {
            let pane = pane.read(cx);
            if matches!(
                self.connections
                    .get(pane.connection_index)
                    .map(|node| &node.status),
                Some(ConnectionStatus::Connected(_))
            ) {
                return Some(pane.connection_index);
            }
        }
        self.connections
            .iter()
            .position(|node| matches!(node.status, ConnectionStatus::Connected(_)))
    }

    pub(super) fn default_query_database(
        &self,
        connection_index: usize,
        cx: &Context<'_, Self>,
    ) -> Option<String> {
        // A database picked in the connection tree is the current database, so a new query defaults
        // to it rather than to whatever the object pane last opened.
        if let Some((selected_connection, database_index)) = self.tree_selected_database(cx)
            && selected_connection == connection_index
            && let Some(name) = self.database_name(connection_index, database_index)
        {
            return Some(name);
        }
        if let Some(pane) = self.object_pane.as_ref() {
            let pane = pane.read(cx);
            if pane.connection_index == connection_index
                && let Some(name) = self.database_name(pane.connection_index, pane.database_index)
            {
                return Some(name);
            }
        }
        self.connections
            .get(connection_index)
            .and_then(|node| node.profile.database.clone())
            .filter(|name| !name.is_empty())
    }

    /// The database selected in the connection tree (`db-…` or a `cat-…` category), as
    /// `(connection_index, database_index)`. `None` when any other row is selected.
    fn tree_selected_database(&self, cx: &App) -> Option<(usize, usize)> {
        let selected = self.tree_pane.read(cx).selected.clone()?;
        parse_tree_scope(&selected).map(|(connection, database, _)| (connection, database))
    }

    /// The schema selected in the connection tree (`schema-…`), as
    /// `(connection_index, database_index, schema)`. `None` when any other row is selected.
    fn tree_selected_schema(&self, cx: &App) -> Option<(usize, usize, String)> {
        let selected = self.tree_pane.read(cx).selected.clone()?;
        let rest = selected.strip_prefix("schema-")?;
        let mut parts = rest.splitn(3, '-');
        let connection_index = parts.next()?.parse().ok()?;
        let database_index = parts.next()?.parse().ok()?;
        let schema = parts.next()?;
        (!schema.is_empty()).then(|| (connection_index, database_index, schema.to_string()))
    }

    /// The schema a new query should start scoped to: the tree's selected schema node, else the
    /// object pane's schema, when both match the query's connection and database.
    pub(super) fn default_query_schema(
        &self,
        cx: &Context<'_, Self>,
        connection_index: usize,
        database: Option<&str>,
    ) -> Option<String> {
        if !self.driver_supports(connection_index, DriverCapability::Schemas) {
            return None;
        }
        if let Some((selected_connection, database_index, schema)) = self.tree_selected_schema(cx)
            && selected_connection == connection_index
            && self
                .database_name(connection_index, database_index)
                .as_deref()
                == database
        {
            return Some(schema);
        }
        if let Some(pane) = self.object_pane.as_ref() {
            let pane = pane.read(cx);
            if pane.connection_index == connection_index
                && pane.schema.is_some()
                && self
                    .database_name(pane.connection_index, pane.database_index)
                    .as_deref()
                    == database
            {
                return pane.schema.clone();
            }
        }
        None
    }

    pub(super) fn open_new_query(&mut self, cx: &mut Context<'_, Self>) {
        // A group selected on its own creates a group query: the same SQL against every
        // connection inside it, each with its own result page.
        if let Some(group_id) = self.single_selected_group(cx) {
            self.open_new_query_for_group(group_id, cx);
            return;
        }
        let connection_index = self.default_query_connection(cx);
        let database = connection_index.and_then(|index| self.default_query_database(index, cx));
        let schema = connection_index
            .and_then(|index| self.default_query_schema(cx, index, database.as_deref()));
        self.open_query_with(connection_index, database, schema, cx);
    }

    /// The group selected in the connection tree, when the selection is exactly that group row
    /// (a plain click replaces the selection, so no connection row is included).
    fn single_selected_group(&self, cx: &App) -> Option<u64> {
        let items = self.tree_selection.items();
        if items.len() == 1 {
            return items[0].strip_prefix("group-")?.parse().ok();
        }
        if !items.is_empty() {
            return None;
        }
        // Keyboard navigation updates the tree pane's row selection without touching the
        // multi-selection, so fall back to it when no row is multi-selected.
        let selected = self.tree_pane.read(cx).selected.clone()?;
        selected.strip_prefix("group-")?.parse().ok()
    }

    /// Open a query tab that targets every connection of the group `group_id`. No database is
    /// selected: each connection runs in its own default context, so database-independent
    /// statements work and a `USE`/fully-qualified SQL can address a database per server.
    pub(super) fn open_new_query_for_group(&mut self, group_id: u64, cx: &mut Context<'_, Self>) {
        let group_name = groups::find_group(&self.tree_layout, group_id)
            .map(|group| group.name.clone())
            .unwrap_or_default();
        let targets = self.resolve_group_targets(group_id);
        let id = self.next_query_id;
        self.next_query_id += 1;
        let mut tab = QueryTab::new(id);
        tab.batch = Some(BatchQuery {
            group_id,
            group_name,
            targets,
        });
        self.queries.push(tab);
        self.active_query = Some(self.queries.len() - 1);
        self.active_grid = None;
        self.active_design = None;
        self.clear_object_search_unless_kept(cx);
        self.query_focus_pending = true;
        self.main_tab = MainTab::Queries;
        cx.notify();
    }

    /// The group's connections in display order, as pending targets for a fresh run. The group is
    /// re-resolved on every run, so a member added/removed after the tab opened is picked up.
    pub(super) fn resolve_group_targets(&self, group_id: u64) -> Vec<BatchTarget> {
        let mut ids = Vec::new();
        groups::collect_subtree_connection_ids_ordered(&self.tree_layout, group_id, &mut ids);
        let mut seen = std::collections::BTreeSet::new();
        let mut targets = Vec::new();
        for connection_id in ids {
            if !seen.insert(connection_id.clone()) {
                continue;
            }
            let Some(index) = self
                .connections
                .iter()
                .position(|node| node.profile.id == connection_id)
            else {
                continue;
            };
            targets.push(BatchTarget::pending(
                Some(index),
                self.connections[index].profile.name.clone(),
            ));
        }
        targets
    }

    /// Open a query tab bound to a specific connection, defaulting to its current database.
    pub(super) fn open_new_query_for_connection(
        &mut self,
        connection_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let database = self.default_query_database(connection_index, cx);
        let schema = self.default_query_schema(cx, connection_index, database.as_deref());
        self.open_query_with(Some(connection_index), database, schema, cx);
    }

    /// Open a query tab for a specific database in the tree, selecting it up front. The query is
    /// filed at the database level (no schema), matching "New Query" on the database row.
    pub(super) fn open_new_query_for_database(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let database = self.database_name(connection_index, database_index);
        self.open_query_with(Some(connection_index), database, None, cx);
    }

    /// Open a query tab scoped to a specific schema (the connection tree's schema context menu).
    pub(super) fn open_new_query_for_schema(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        let database = self.database_name(connection_index, database_index);
        self.open_query_with(Some(connection_index), database, Some(schema), cx);
    }

    pub(super) fn open_query_with(
        &mut self,
        connection_index: Option<usize>,
        database: Option<String>,
        schema: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let id = self.next_query_id;
        self.next_query_id += 1;
        let mut tab = QueryTab::new(id);
        tab.connection_index = connection_index;
        tab.database = database;
        tab.schema = schema;
        // A fresh tab opens in the connection's transaction-mode default (the main toolbar's
        // toggle remembers it per connection).
        tab.tx_manual = connection_index
            .and_then(|index| self.tx_manual_default.get(&index).copied())
            .unwrap_or(false);
        self.queries.push(tab);
        self.active_query = Some(self.queries.len() - 1);
        self.active_grid = None;
        self.active_design = None;
        // Switching to a query tab clears every list's search unless 保留对象搜索 keeps them.
        self.clear_object_search_unless_kept(cx);
        self.query_focus_pending = true;
        self.main_tab = MainTab::Queries;
        cx.notify();
    }

    /// The 生成 SQL context-menu action: fetch the table's columns (or its `CREATE` script for
    /// DDL) in the background, then open a fresh query tab carrying the generated statement.
    pub(super) fn generate_sql_into_new_query(
        &mut self,
        connection_index: usize,
        database_index: usize,
        table: String,
        kind: GenSqlKind,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        let dialect = self.driver_dialect(connection_index);
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = if kind == GenSqlKind::Ddl {
                match runtime
                    .spawn({
                        let database = database.clone();
                        let connection = connection.clone();
                        let table = table.clone();
                        async move {
                            connection
                                .backup_object_metadata(
                                    &database,
                                    dbear_core::BackupObjectKind::Table,
                                    &table,
                                )
                                .await
                        }
                    })
                    .await
                {
                    Ok(inner) => inner
                        .map(|meta| meta.ddl)
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                }
            } else {
                let columns = match runtime
                    .spawn({
                        let database = database.clone();
                        let connection = connection.clone();
                        let table = table.clone();
                        async move { connection.columns(&database, &table).await }
                    })
                    .await
                {
                    Ok(inner) => inner.map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                columns.map(|columns| generate_table_sql(kind, &table, &columns, dialect))
            };
            let _ = this.update(cx, |this, cx| {
                // A failed generation still lands in the editor as a comment, so the failure is
                // visible where the user expects the statement instead of vanishing silently.
                let sql = match result {
                    Ok(sql) if !sql.trim().is_empty() => sql,
                    Ok(_) => "-- 该对象没有可用的 DDL".to_string(),
                    Err(error) => format!("-- 生成失败: {error}"),
                };
                this.open_query_with(Some(connection_index), Some(database.clone()), None, cx);
                if let Some(tab) = this.queries.last_mut() {
                    tab.sql = sql;
                    tab.sql_revision += 1;
                    tab.caret = tab.sql.len();
                    // Generated text has no saved baseline to diff against, so the tab starts
                    // clean; the user's own edits from here on mark it dirty.
                    tab.baseline = tab.sql.clone();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn activate_query(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.active_query = Some(index);
        if let Some(tab) = self.queries.get(index) {
            self.main_tab = if tab.view.is_some() {
                MainTab::Views
            } else if tab.routine.is_some() {
                MainTab::Functions
            } else {
                MainTab::Queries
            };
        }
        self.active_design = None;
        self.active_grid = self
            .queries
            .get(index)
            .and_then(|tab| tab.grid_id)
            .and_then(|id| {
                self.grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
            });
        self.query_focus_pending = true;
        cx.notify();
    }

    /// Close a query tab, asking first when it has unsaved edits.
    pub(super) fn close_query(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.queries.len() {
            return;
        }
        if self.queries[index].is_dirty() {
            self.unsaved_confirm = Some(PendingAction::CloseQuery { index });
            cx.notify();
            return;
        }
        self.close_query_now(index, cx);
    }

    /// Close a query tab unconditionally (guard already passed).
    pub(super) fn close_query_now(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.queries.len() {
            return;
        }
        let active_id = self.active_grid_id(cx);
        let mut removed = self.queries.remove(index);
        // 页签带着打开的事务被关掉:后台回滚并释放(未提交的修改本来就不持久)。
        if let Some(tx) = removed.tx.take() {
            self.tx_release_guard(tx.guard);
            self.toast(ToastKind::Info, t!("tx.rolled_back_close").to_string(), cx);
        }
        self.remove_query_editor(index);
        self.query_info_editors.remove(&removed.id);
        self.query_info_cache.remove(&removed.id);
        self.batch_error_editors.remove(&removed.id);
        self.query_variables_cache.remove(&removed.id);
        self.query_outline_cache.remove(&removed.id);
        for key in [
            format!("routine-q{}", removed.id),
            format!("view-q{}", removed.id),
        ] {
            self.preview_editors.remove(&key);
            self.preview_decorations.remove(&key);
        }
        let mut grid_ids: Vec<u64> = removed.all_grid_ids();
        if let Some(id) = removed.grid_id
            && !grid_ids.contains(&id)
        {
            grid_ids.push(id);
        }
        if let Some(id) = removed.view.as_ref().and_then(|view| view.explain_grid_id) {
            grid_ids.push(id);
        }
        for id in grid_ids {
            if let Some(position) = self
                .grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
            {
                self.grids.remove(position);
            }
        }
        match self.active_query {
            Some(active) if active == index => {
                self.active_query = if self.queries.is_empty() {
                    None
                } else {
                    Some(index.min(self.queries.len() - 1))
                };
            }
            Some(active) if active > index => self.active_query = Some(active - 1),
            _ => {}
        }
        self.active_grid = self
            .active_query
            .and_then(|active| self.queries.get(active))
            .and_then(|tab| tab.grid_id)
            .and_then(|id| {
                self.grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
            })
            .or_else(|| {
                active_id.and_then(|id| {
                    self.grids
                        .iter()
                        .position(|grid| grid.read(cx).state.id == id)
                })
            });
        self.settle_after_tab_closed(cx);
        cx.notify();
    }

    pub(super) fn close_tab(&mut self, target: TabTarget, cx: &mut Context<'_, Self>) {
        self.tab_menu = None;
        match target {
            TabTarget::Grid(index) => self.close_grid(index, cx),
            TabTarget::Query(index) => self.close_query(index, cx),
            TabTarget::Design(index) => self.close_design(index, cx),
        }
    }

    pub(super) fn close_other_tabs(&mut self, target: TabTarget, cx: &mut Context<'_, Self>) {
        self.tab_menu = None;
        if self.has_unsaved_changes(cx) {
            self.unsaved_confirm = Some(PendingAction::CloseOtherTabs { keep: target });
            cx.notify();
            return;
        }
        self.close_other_tabs_now(target, cx);
    }

    pub(super) fn close_other_tabs_now(&mut self, target: TabTarget, cx: &mut Context<'_, Self>) {
        match target {
            TabTarget::Grid(keep) => {
                let keep_id = self.grids.get(keep).map(|grid| grid.read(cx).state.id);
                while !self.queries.is_empty() {
                    self.close_query_now(self.queries.len() - 1, cx);
                }
                while !self.designs.is_empty() {
                    self.close_design_now(self.designs.len() - 1, cx);
                }
                let mut index = self.grids.len();
                while index > 0 {
                    index -= 1;
                    if Some(self.grids[index].read(cx).state.id) != keep_id {
                        self.close_grid_now(index, cx);
                    }
                }
                if let Some(id) = keep_id
                    && let Some(position) = self
                        .grids
                        .iter()
                        .position(|grid| grid.read(cx).state.id == id)
                {
                    self.activate_grid(Some(position), cx);
                }
            }
            TabTarget::Query(keep) => {
                let keep_id = self.queries.get(keep).map(|query| query.id);
                while !self.grids.is_empty() {
                    self.close_grid_now(self.grids.len() - 1, cx);
                }
                while !self.designs.is_empty() {
                    self.close_design_now(self.designs.len() - 1, cx);
                }
                let mut index = self.queries.len();
                while index > 0 {
                    index -= 1;
                    if Some(self.queries[index].id) != keep_id {
                        self.close_query_now(index, cx);
                    }
                }
                if let Some(id) = keep_id
                    && let Some(position) = self.queries.iter().position(|query| query.id == id)
                {
                    self.activate_query(position, cx);
                }
            }
            TabTarget::Design(keep) => {
                let keep_id = self.designs.get(keep).map(|design| design.read(cx).id);
                while !self.queries.is_empty() {
                    self.close_query_now(self.queries.len() - 1, cx);
                }
                while !self.grids.is_empty() {
                    self.close_grid_now(self.grids.len() - 1, cx);
                }
                let mut index = self.designs.len();
                while index > 0 {
                    index -= 1;
                    if Some(self.designs[index].read(cx).id) != keep_id {
                        self.close_design_now(index, cx);
                    }
                }
                if let Some(id) = keep_id
                    && let Some(position) = self
                        .designs
                        .iter()
                        .position(|design| design.read(cx).id == id)
                {
                    self.activate_design(Some(position), cx);
                }
            }
        }
    }

    pub(super) fn close_all_tabs(&mut self, cx: &mut Context<'_, Self>) {
        self.tab_menu = None;
        if self.has_unsaved_changes(cx) {
            self.unsaved_confirm = Some(PendingAction::CloseAllTabs);
            cx.notify();
            return;
        }
        self.close_all_tabs_now(cx);
    }

    pub(super) fn close_all_tabs_now(&mut self, cx: &mut Context<'_, Self>) {
        while !self.queries.is_empty() {
            self.close_query_now(self.queries.len() - 1, cx);
        }
        while !self.grids.is_empty() {
            self.close_grid_now(self.grids.len() - 1, cx);
        }
        while !self.designs.is_empty() {
            self.close_design_now(self.designs.len() - 1, cx);
        }
    }

    pub(super) fn query_connection_options(&self) -> Vec<(String, String)> {
        self.connections
            .iter()
            .enumerate()
            .map(|(index, node)| (index.to_string(), node.profile.name.clone()))
            .collect()
    }

    pub(super) fn query_database_options(&self, connection_index: usize) -> Vec<(String, String)> {
        match self
            .connections
            .get(connection_index)
            .map(|node| &node.databases)
        {
            Some(Loadable::Loaded(databases)) => databases
                .iter()
                .map(|database| (database.name.clone(), database.name.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The schemas offered by the query toolbar for `database`: the database's loaded schema list
    /// plus any schema prefixes among its loaded tables/routines. Empty for schema-less engines.
    pub(super) fn query_schema_options(
        &self,
        connection_index: usize,
        database: &str,
    ) -> Vec<String> {
        let Some(database) = self.database_node(connection_index, database) else {
            return Vec::new();
        };
        let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if let Some(Loadable::Loaded(schemas)) = &database.schemas {
            names.extend(schemas.iter().cloned());
        }
        if let Loadable::Loaded(tables) = &database.tables {
            for table in tables.iter() {
                if let Some((schema, _)) = table.name.split_once('.')
                    && !schema.is_empty()
                {
                    names.insert(schema.to_string());
                }
            }
        }
        if let Loadable::Loaded(routines) = &database.routines {
            for routine in routines.iter() {
                if let Some((schema, _)) = routine.name.split_once('.')
                    && !schema.is_empty()
                {
                    names.insert(schema.to_string());
                }
            }
        }
        names.into_iter().collect()
    }

    /// The loaded [`DatabaseNode`] named `database`, if any.
    fn database_node(&self, connection_index: usize, database: &str) -> Option<&DatabaseNode> {
        let Loadable::Loaded(databases) = &self.connections.get(connection_index)?.databases else {
            return None;
        };
        databases.iter().find(|node| node.name == database)
    }

    /// Kick off the database's schema load (once) so the query toolbar's schema combo has options
    /// even when the database was never expanded in the connection tree.
    fn ensure_query_schemas(
        &mut self,
        connection_index: usize,
        database: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(database_index) = self.database_index_by_name(connection_index, database) else {
            return;
        };
        let needs_load = self
            .connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => databases.get(database_index),
                _ => None,
            })
            .is_some_and(|node| matches!(&node.schemas, None | Some(Loadable::Idle)));
        if !needs_load {
            return;
        }
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        self.load_schemas(
            connection_index,
            database_index,
            connection,
            database.to_string(),
            cx,
        );
    }

    /// Kick off the database's table load (once) so the editor's completion has tables even when
    /// the database was never expanded in the connection tree.
    fn ensure_query_tables(
        &mut self,
        connection_index: usize,
        database: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(database_index) = self.database_index_by_name(connection_index, database) else {
            return;
        };
        let needs_load = self
            .connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => databases.get(database_index),
                _ => None,
            })
            .is_some_and(|node| matches!(&node.tables, Loadable::Idle));
        if !needs_load {
            return;
        }
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        self.load_tables(
            connection_index,
            database_index,
            connection,
            database.to_string(),
            cx,
        );
    }

    pub(super) fn ensure_query_combos(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.query_connection_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), String::new(), 240.0, cx).on_select(Rc::new(
                    move |value, _window, cx| {
                        let _ = weak.update(cx, |app, cx| app.query_connection_selected(value, cx));
                    },
                ))
            });
            combo.update(cx, |combo, cx| {
                combo.set_icon("icons/connection.svg", theme.icon_connection, cx);
            });
            self.query_connection_combo = Some(combo);
        }
        if self.query_database_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), String::new(), 240.0, cx).on_select(Rc::new(
                    move |value, _window, cx| {
                        let _ = weak.update(cx, |app, cx| app.query_database_selected(value, cx));
                    },
                ))
            });
            combo.update(cx, |combo, cx| {
                combo.set_icon("icons/database.svg", theme.icon_database, cx);
            });
            self.query_database_combo = Some(combo);
        }
        if self.query_schema_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), String::new(), 240.0, cx).on_select(Rc::new(
                    move |value, _window, cx| {
                        let _ = weak.update(cx, |app, cx| app.query_schema_selected(value, cx));
                    },
                ))
            });
            combo.update(cx, |combo, cx| {
                combo.set_icon("icons/database.svg", theme.icon_database, cx);
            });
            self.query_schema_combo = Some(combo);
        }
    }

    pub(super) fn sync_query_combos(&mut self, cx: &mut Context<'_, Self>) {
        let Some(active) = self.active_query else {
            return;
        };
        let Some(tab) = self.queries.get(active) else {
            return;
        };
        // A group query has no single connection/database/schema picker; its target chip is drawn
        // by `render_query_view` instead.
        if tab.batch.is_some() {
            return;
        }
        let connection_index = tab.connection_index;
        let database = tab.database.clone();
        let schema = tab.schema.clone();
        let has_connection = connection_index.is_some();
        let connection_selected = connection_index
            .map(|index| index.to_string())
            .unwrap_or_default();
        let database_selected = database.clone().unwrap_or_default();
        let supports_schemas = connection_index
            .is_some_and(|index| self.driver_supports(index, DriverCapability::Schemas));
        let connection_options: Vec<ComboOption> = self
            .query_connection_options()
            .into_iter()
            .map(|(value, label)| ComboOption::new(value, label))
            .collect();
        let database_options: Vec<ComboOption> = connection_index
            .map(|index| self.query_database_options(index))
            .unwrap_or_default()
            .into_iter()
            .map(|(value, label)| ComboOption::new(value, label))
            .collect();
        let mut schema_options: Vec<ComboOption> = Vec::new();
        if supports_schemas
            && let (Some(connection_index), Some(database)) =
                (connection_index, database.as_deref())
        {
            for name in self.query_schema_options(connection_index, database) {
                schema_options.push(ComboOption::plain(name));
            }
        }
        // Warm the database's catalog if it was never expanded in the tree, so both the schema
        // combo and the editor's completion have something to draw on.
        if let (Some(connection_index), Some(database)) = (connection_index, database.as_deref()) {
            self.ensure_query_tables(connection_index, database, cx);
            if supports_schemas {
                self.ensure_query_schemas(connection_index, database, cx);
            }
        }
        // Default to the database's first schema (as Navicat does) and persist it on the tab, so
        // the completion filter and run/inference use it too.
        let mut schema_selected = schema.clone();
        if supports_schemas
            && schema_selected.is_none()
            && let Some(first) = schema_options.first().map(|option| option.value.clone())
        {
            schema_selected = Some(first.clone());
            if let Some(tab) = self.queries.get_mut(active) {
                tab.schema = Some(first);
            }
        }
        let not_connected = t!("query.not_connected").to_string();
        let database_placeholder = t!("database.name").to_string();
        let schema_placeholder = t!("query.schema_name").to_string();
        let schema_selected = schema_selected.unwrap_or_default();
        if let Some(combo) = self.query_connection_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(connection_options, cx);
                combo.set_placeholder(not_connected, cx);
                combo.set_selected(connection_selected, cx);
            });
        }
        if let Some(combo) = self.query_database_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(database_options, cx);
                combo.set_placeholder(database_placeholder, cx);
                combo.set_enabled(has_connection, cx);
                combo.set_selected(database_selected, cx);
            });
        }
        if let Some(combo) = self.query_schema_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(schema_options, cx);
                combo.set_placeholder(schema_placeholder, cx);
                combo.set_enabled(has_connection, cx);
                combo.set_selected(schema_selected, cx);
            });
        }
    }

    pub(super) fn query_connection_selected(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        // 事务进行中换连接会让事务会话指向别的连接(语句跑错库):拦截。
        if self.queries.get(index).is_some_and(|tab| tab.tx.is_some()) {
            self.toast(ToastKind::Info, t!("tx.change_blocked").to_string(), cx);
            self.sync_query_combos(cx);
            return;
        }
        let connection_index = value.parse::<usize>().ok();
        let database = connection_index.and_then(|index| self.default_query_database(index, cx));
        let schema = connection_index
            .and_then(|index| self.default_query_schema(cx, index, database.as_deref()));
        if let Some(tab) = self.queries.get_mut(index) {
            tab.connection_index = connection_index;
            tab.database = database;
            tab.schema = schema;
        }
        if let Some(connection_index) = connection_index
            && !matches!(
                self.connections
                    .get(connection_index)
                    .map(|node| &node.status),
                Some(ConnectionStatus::Connected(_))
            )
        {
            self.connect_interactive(connection_index, cx);
        }
        cx.notify();
    }

    pub(super) fn query_database_selected(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        // 事务会话钉在当前库上,事务进行中换库会跑错目标:拦截。
        if self.queries.get(index).is_some_and(|tab| tab.tx.is_some()) {
            self.toast(ToastKind::Info, t!("tx.change_blocked").to_string(), cx);
            self.sync_query_combos(cx);
            return;
        }
        if let Some(tab) = self.queries.get_mut(index) {
            tab.database = Some(value.to_string());
            // The old schema may not exist in the new database.
            tab.schema = None;
        }
        cx.notify();
    }

    pub(super) fn query_schema_selected(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        // 会话的 search_path/current_schema 是事务会话状态,事务进行中不换。
        if self.queries.get(index).is_some_and(|tab| tab.tx.is_some()) {
            self.toast(ToastKind::Info, t!("tx.change_blocked").to_string(), cx);
            self.sync_query_combos(cx);
            return;
        }
        if let Some(tab) = self.queries.get_mut(index) {
            tab.schema = Some(value.to_string());
        }
        cx.notify();
    }

    /// Mirror the live editor selection into the tab, so the run button's label and selection
    /// range agree with what the editor shows (gpui does not notify the app of selection changes,
    /// so this runs on each app render and `run_query` also re-reads the editor directly).
    pub(super) fn sync_query_selection(&mut self, index: usize, cx: &App) {
        let Some(editor) = self
            .query_editors
            .get(index)
            .and_then(|editor| editor.clone())
        else {
            return;
        };
        let (start, end) = editor.read(cx).selected_range(cx);
        if let Some(tab) = self.queries.get_mut(index) {
            tab.anchor = start;
            tab.caret = end;
        }
    }

    /// Run the query tab's SQL (see [`RunScope`] for what): one statement at a time on one pinned
    /// connection, so each statement reports its own result set, error and time, and session state
    /// (`USE`, `SET`, a transaction) carries from one to the next.
    pub(super) fn run_query(&mut self, scope: RunScope, cx: &mut Context<'_, Self>) {
        self.run_query_inner(scope, QueryRunOptions::default(), cx);
    }

    /// DBeaver's 在新标签页中执行 SQL (Ctrl+\): keep the existing result tabs and append this
    /// run's result set(s) as new tabs.
    pub(super) fn run_query_new_tab(&mut self, scope: RunScope, cx: &mut Context<'_, Self>) {
        self.run_query_inner(
            scope,
            QueryRunOptions {
                new_tab: true,
                ..Default::default()
            },
            cx,
        );
    }

    /// DBeaver's 在单独的标签页中执行语句 (Ctrl+Alt+Shift+X): run the whole script and append its
    /// result sets as new result tabs.
    pub(super) fn run_script_new_tab(&mut self, cx: &mut Context<'_, Self>) {
        self.run_query_inner(
            RunScope::All,
            QueryRunOptions {
                new_tab: true,
                ..Default::default()
            },
            cx,
        );
    }

    /// DBeaver's 解释执行计划 (Ctrl+Shift+E): the statement at the caret (or the selection) is
    /// wrapped in `EXPLAIN` and run like any other query; its result set lands in a tab titled
    /// 执行计划 instead of 结果.
    pub(super) fn explain_query(&mut self, cx: &mut Context<'_, Self>) {
        self.run_query_inner(
            RunScope::SelectionOrStatement,
            QueryRunOptions {
                plan: true,
                ..Default::default()
            },
            cx,
        );
    }

    /// DBeaver's 选择行数: run the cursor statement (or selection) transformed to `SELECT COUNT(*)`.
    pub(super) fn run_query_count(&mut self, cx: &mut Context<'_, Self>) {
        self.run_query_inner(
            RunScope::SelectionOrStatement,
            QueryRunOptions {
                transform: QueryTransform::Count,
                ..Default::default()
            },
            cx,
        );
    }

    /// DBeaver's 计算 SQL 表达式的值: run the cursor statement (or selection) as
    /// `SELECT <expression>`.
    pub(super) fn run_query_expression(&mut self, cx: &mut Context<'_, Self>) {
        self.run_query_inner(
            RunScope::SelectionOrStatement,
            QueryRunOptions {
                transform: QueryTransform::Expression,
                ..Default::default()
            },
            cx,
        );
    }

    /// DBeaver's 从该位置执行 SQL 脚本 (Alt+P): run the statement at the caret and every
    /// statement after it to the end of the editor.
    pub(super) fn run_script_from_position(&mut self, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        if self
            .queries
            .get(index)
            .is_some_and(|tab| tab.batch.is_some())
        {
            self.run_group_query(index, RunScope::All, cx);
            return;
        }
        if self.queries.get(index).is_some_and(|tab| tab.running) {
            return;
        }
        let (mysql, dialect) = self
            .query_lex_scope(index)
            .unwrap_or_else(|| (self.query_uses_hash_comments(index), Default::default()));
        let (text, caret) = self.query_text_and_caret(index, cx);
        let ranges = query_panels::statement_ranges(&text, mysql, dialect);
        let Some(range) = query_panels::statement_range_at(&ranges, caret) else {
            return;
        };
        let source = text[range.start..].to_string();
        self.run_query_text(index, source, QueryRunOptions::default(), cx);
    }

    fn run_query_inner(
        &mut self,
        scope: RunScope,
        options: QueryRunOptions,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(index) = self.active_query else {
            return;
        };
        if self
            .queries
            .get(index)
            .is_some_and(|tab| tab.batch.is_some())
        {
            self.run_group_query(index, scope, cx);
            return;
        }
        let Some(tab) = self.queries.get(index) else {
            return;
        };
        // A run in progress cannot be started again; the Stop button cancels it.
        if tab.running {
            return;
        }

        // The wrapped editor owns the real selection; `QueryTab::caret/anchor` is only a mirror
        // that may lag behind (gpui does not notify the app of selection changes).
        let live_selection = self
            .query_editors
            .get(index)
            .and_then(|editor| editor.as_ref())
            .map(|editor| editor.read(cx).selected_range(cx));
        let (selection_start, selection_end) = live_selection.unwrap_or_else(|| tab.selection());
        // Slice the editor's own text: the selection offsets index into it, and `tab.sql` (a
        // mirror) can differ from it, e.g. in line endings of text loaded from a file.
        let text = self
            .query_editors
            .get(index)
            .and_then(|editor| editor.as_ref())
            .map(|editor| editor.read(cx).live_text(cx))
            .unwrap_or_else(|| tab.sql.clone());
        let dialect = tab
            .connection_index
            .map(|index| self.driver_dialect(index))
            .unwrap_or_default();
        let mysql = self.query_uses_hash_comments(index);
        let selected = text
            .get(selection_start..selection_end)
            .filter(|_| selection_start < selection_end && scope != RunScope::All);
        let source: String = match (selected, scope) {
            (Some(selected), _) => selected.to_string(),
            (None, RunScope::SelectionOrStatement) => {
                statement_at(&text, selection_end, mysql, dialect)
            }
            (None, _) => text.clone(),
        };
        let original = source.trim().to_string();
        if original.is_empty() {
            return;
        }
        self.run_query_text(index, original, options, cx);
    }

    /// The shared tail of a single-connection run: apply DBeaver's SQL transformer (if any), ask
    /// for Bind-parameters values when the SQL uses `:name` / `${name}`, then pre-flight and run.
    fn run_query_text(
        &mut self,
        index: usize,
        original: String,
        options: QueryRunOptions,
        cx: &mut Context<'_, Self>,
    ) {
        let dialect = self
            .queries
            .get(index)
            .and_then(|tab| tab.connection_index)
            .map(|index| self.driver_dialect(index))
            .unwrap_or_default();
        let original = match options.transform {
            QueryTransform::None => original,
            QueryTransform::Count => query_panels::count_query_sql(&original, dialect),
            QueryTransform::Expression => query_panels::expression_query_sql(&original, dialect),
        };
        // DBeaver's Bind parameters: a SQL script with `:name` / `${name}` tokens asks for
        // their values before anything runs; the bound text then goes down the usual path.
        // Redis commands and document JSON are not SQL and are never scanned for parameters.
        if self.query_supports_parameters(index)
            && !sql_lex::parameters(&original, self.query_uses_hash_comments(index)).is_empty()
        {
            self.ask_param_values(index, options, original, false, cx);
            return;
        }
        self.execute_query_source(index, options, original, cx);
    }

    /// Pre-flight the run against the tab connection's SQL safety policy. A match opens the
    /// prompt and defers the run; otherwise [`Self::execute_query_source_now`] runs it.
    fn execute_query_source(
        &mut self,
        index: usize,
        options: QueryRunOptions,
        original: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((tab_id, connection_index)) = self.queries.get(index).and_then(|tab| {
            tab.connection_index
                .map(|connection_index| (tab.id, connection_index))
        }) else {
            self.execute_query_source_now(index, options, original, cx);
            return;
        };
        if self.connection_arc(connection_index).is_none() {
            // Let the normal path report the not-connected error instead of prompting for SQL
            // that cannot run anyway.
            self.execute_query_source_now(index, options, original, cx);
            return;
        }
        let dialect = self.driver_dialect(connection_index);
        let mysql = self.query_uses_hash_comments(index);
        let statements = self.safety_statements(connection_index, &original, dialect, mysql);
        let policy = self.sql_safety_policy(connection_index);
        if policy.enabled {
            let findings = sql_safety::check_statements(&statements, dialect, &policy);
            if !findings.is_empty() {
                self.show_sql_safety_prompt(
                    findings,
                    PendingSafetyRun::Query {
                        tab_id,
                        options: options.clone(),
                        original: original.clone(),
                    },
                    cx,
                );
                return;
            }
        }
        if !self.check_production_execute(
            connection_index,
            &statements,
            PendingSafetyRun::Query {
                tab_id,
                options,
                original: original.clone(),
            },
            cx,
        ) {
            return;
        }
        self.execute_query_source_now(index, options, original, cx);
    }

    /// The second half of a query run: the bound script in, statements out one at a time.
    /// Split off from [`Self::run_query_inner`] so the Bind-parameters dialog can resume a
    /// run once its values are known. Also the 解释执行计划 path (`options.plan`).
    pub(super) fn execute_query_source_now(
        &mut self,
        index: usize,
        options: QueryRunOptions,
        original: String,
        cx: &mut Context<'_, Self>,
    ) {
        let plan = options.plan;
        let dialect = self
            .queries
            .get(index)
            .and_then(|tab| tab.connection_index)
            .map(|connection_index| self.driver_dialect(connection_index))
            .unwrap_or_default();
        let mysql = self.query_uses_hash_comments(index);
        // 解释执行计划: the statement is wrapped in the engine's own plan dialect, so the plan
        // comes back as a normal result set (see `plan::explain_statements`).
        let original = if plan {
            match super::plan::explain_statements(dialect, &original) {
                Some(wrapped) => wrapped,
                None => {
                    // Redis / Access / ODBC gateways have no plan support: say so instead of
                    // running an `EXPLAIN` the engine would reject.
                    self.clear_query_results(index, Some(t!("plan.unsupported").to_string()), cx);
                    cx.notify();
                    return;
                }
            }
        } else {
            original
        };
        let Some(tab) = self.queries.get(index) else {
            return;
        };
        let tab_id = tab.id;
        let database = tab.database.clone();
        let tab_schema = tab.schema.clone();
        let supports_schemas = tab
            .connection_index
            .is_some_and(|index| self.driver_supports(index, DriverCapability::Schemas));
        let connection_name = tab
            .connection_index
            .and_then(|connection_index| self.connections.get(connection_index))
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let Some(connection) = tab.connection_index.and_then(|i| self.connection_arc(i)) else {
            self.clear_query_results(index, Some(t!("query.not_connected").to_string()), cx);
            cx.notify();
            return;
        };

        // The statements as sent: only comments the engine accepts (`//`, `--x` on MySQL and an
        // unclosed `/*` are not), so what the editor shows commented out never runs. MySQL is cut
        // by DBear's own scanner (it knows `DELIMITER` and routine bodies); other engines by
        // their driver's.
        let statements: Vec<String> = if mysql {
            sql_lex::split_script(&original, true)
                .into_iter()
                .map(|range| {
                    sql_lex::prepare_for_server(&original[range], true)
                        .trim()
                        .to_string()
                })
                .filter(|statement| sql_lex::has_code(statement, true))
                .collect()
        } else {
            connection.split_statements(&sql_lex::prepare_for_server(&original, false))
        };
        if statements.is_empty() {
            return;
        }
        // The statement limit runs the first statements and skips the rest, with a notice on the
        // 信息 tab that links to the setting.
        let mut statements = statements;
        let limit = self.max_statements_per_run as usize;
        let skipped = if limit > 0 && statements.len() > limit {
            let skipped = statements.len() - limit;
            statements.truncate(limit);
            skipped
        } else {
            0
        };
        let executable = statements.join(";\n");
        let stop_on_error = self.stop_on_error;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // 手动提交(DBeaver 的 手动提交):本 run 的语句都跑在页签事务的钉住会话上,run 结束
        // 后归还,事务保持打开等用户提交/回滚。首次 run 会先开事务(见 `app/tx.rs`)。
        let manual = self
            .queries
            .get(index)
            .and_then(|tab| tab.connection_index)
            .is_some_and(|connection| {
                self.driver_supports(connection, DriverCapability::Transactions)
            })
            && self.queries.get(index).is_some_and(|tab| tab.tx_manual);
        if manual && self.tx_session_blocked(index) {
            self.toast(ToastKind::Info, t!("tx.busy").to_string(), cx);
            return;
        }
        let tx_session = if manual {
            self.tx_take_session(index)
        } else {
            None
        };

        let clear_output = self.sql_output_clear_before_execute;
        if let Some(tab) = self.queries.get_mut(index) {
            tab.running = true;
            tab.run_generation = Self::next_run_generation_token();
            tab.result_error = None;
            tab.last_sql = executable.clone();
            tab.last_elapsed = None;
            tab.run_started = Some(std::time::Instant::now());
            tab.last_run_at = Some(std::time::SystemTime::now());
            tab.run_cancel = Some(cancel.clone());
            tab.skipped_statements = skipped;
            // DBeaver's CLEAR_OUTPUT_BEFORE_EXECUTE: the 输出 panel starts every run empty.
            if clear_output {
                tab.output.records.clear();
                tab.output.unread = false;
            }
        }
        // DBeaver's processQueries reveals the results area when a run starts.
        self.reveal_query_results(index);
        let generation = self
            .queries
            .get(index)
            .map(|tab| tab.run_generation)
            .unwrap_or(0);
        cx.notify();

        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let mut outcomes: Vec<(String, std::time::Duration, Result<Vec<QueryResult>, Error>)> =
                Vec::with_capacity(statements.len());
            // Everything the servers said while running the statements, for the 输出 panel.
            let mut server_output: Vec<dbear_core::ServerMessage> = Vec::new();
            let mut session = super::runsql::ScriptSessionGuard {
                runtime: runtime.clone(),
                session: None,
            };
            let mut statements = statements.into_iter();
            // Pin one connection for the run (see `ScriptSessionGuard` for why it is released on
            // the runtime). A driver that cannot pin one runs each statement on the pool.
            // 手动提交复用/新建页签事务的会话;自动提交开一次性会话。`transactional` 表示
            // 事务会话是否已打开。
            let mut transactional = false;
            if manual {
                if let Some(existing) = tx_session {
                    session.session = Some(existing);
                    transactional = true;
                } else {
                    let session_schema = tab_schema.clone();
                    let opened = {
                        let connection = connection.clone();
                        let database = database.clone();
                        runtime
                            .spawn(async move {
                                connection
                                    .script_session_for(
                                        database.as_deref(),
                                        session_schema.as_deref(),
                                    )
                                    .await
                            })
                            .await
                    };
                    match opened {
                        Ok(Ok(opened)) => {
                            session.session = opened;
                            transactional = true;
                        }
                        // The connection itself failed (e.g. the pool timed out): report it once,
                        // on the first statement, instead of waiting it out for every one.
                        Ok(Err(error)) => {
                            if let Some(first) = statements.next() {
                                outcomes.push((first, started.elapsed(), Err(error)));
                            }
                            statements = Vec::new().into_iter();
                        }
                        Err(error) => {
                            if let Some(first) = statements.next() {
                                outcomes.push((first, started.elapsed(), Err(Error::other(error))));
                            }
                            statements = Vec::new().into_iter();
                        }
                    }
                    // Open the transaction (the dialect's `BEGIN`; Oracle needs none). A failure
                    // closes the run — nothing after it may run outside the transaction the user
                    // expects.
                    if transactional
                        && let Some(begin) = super::tx::begin_statement(dialect)
                        && let Some(active) = session.take()
                    {
                        let begun = std::time::Instant::now();
                        let outcome = runtime
                            .spawn(async move {
                                let mut active = active;
                                let result = active.execute(begin).await;
                                (result, active)
                            })
                            .await;
                        match outcome {
                            Ok((Ok(_), returned)) => session.restore(returned),
                            Ok((Err(error), returned)) => {
                                session.restore(returned);
                                outcomes.push((begin.to_string(), begun.elapsed(), Err(error)));
                                transactional = false;
                                // Nothing after a failed BEGIN may run outside the transaction
                                // the manual-commit mode promised.
                                statements = Vec::new().into_iter();
                            }
                            Err(error) => {
                                outcomes.push((
                                    begin.to_string(),
                                    begun.elapsed(),
                                    Err(Error::other(error)),
                                ));
                                transactional = false;
                                statements = Vec::new().into_iter();
                            }
                        }
                    }
                }
            } else {
                let session_schema = tab_schema.clone();
                let opened = {
                    let connection = connection.clone();
                    let database = database.clone();
                    runtime
                        .spawn(async move {
                            connection
                                .script_session_for(database.as_deref(), session_schema.as_deref())
                                .await
                        })
                        .await
                };
                match opened {
                    Ok(Ok(opened)) => session.session = opened,
                    // The connection itself failed (e.g. the pool timed out): report it once, on
                    // the first statement, instead of waiting it out for every one.
                    Ok(Err(error)) => {
                        if let Some(first) = statements.next() {
                            outcomes.push((first, started.elapsed(), Err(error)));
                        }
                        statements = Vec::new().into_iter();
                    }
                    Err(error) => {
                        if let Some(first) = statements.next() {
                            outcomes.push((first, started.elapsed(), Err(Error::other(error))));
                        }
                        statements = Vec::new().into_iter();
                    }
                }
            }
            for statement in statements {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let begun = std::time::Instant::now();
                let result = if let Some(active) = session.take() {
                    let sql = statement.clone();
                    match runtime
                        .spawn(async move {
                            let mut active = active;
                            let result = active.execute_many(&sql).await;
                            // The server's messages of the statement (DBeaver's
                            // `dumpQueryServerOutput` once the query is done), whether it
                            // succeeded or not: what a PL/SQL block printed before raising is
                            // what its author needs to see. A failed statement's error itself
                            // goes to the 执行日志, and a driver never repeats it here.
                            let output = active.read_server_output().await.unwrap_or_default();
                            (result, output, active)
                        })
                        .await
                    {
                        Ok((result, output, returned)) => {
                            session.restore(returned);
                            server_output.extend(output);
                            result
                        }
                        Err(error) => Err(Error::other(error)),
                    }
                } else {
                    let connection = connection.clone();
                    let database = database.clone();
                    let sql = statement.clone();
                    match runtime
                        .spawn(async move {
                            connection
                                .execute_query_many(database.as_deref(), &sql)
                                .await
                        })
                        .await
                    {
                        Ok(result) => result,
                        Err(error) => Err(Error::other(error)),
                    }
                };
                let failed = result.is_err();
                outcomes.push((statement, begun.elapsed(), result));
                if failed && stop_on_error {
                    break;
                }
            }
            // SHOWPLAN_ALL stays on the pinned session until it is switched off: a failed or
            // cancelled SQL Server plan run must not leave it on, or every later query on that
            // pooled connection would return a plan instead of rows.
            if plan
                && dialect == DriverDialect::SqlServer
                && let Some(mut active) = session.take()
            {
                let _ = runtime
                    .spawn(async move { active.execute("SET SHOWPLAN_ALL OFF").await })
                    .await;
            }
            // 手动提交:事务开着时会话归还给页签(等用户提交/回滚);事务没开成则拆掉页签
            // 事务并释放。自动提交:释放会话(归还池)。
            if manual {
                let taken = session.take();
                if transactional && let Some(active) = taken {
                    let executed = outcomes.len() as u32;
                    let succeeded = outcomes
                        .iter()
                        .filter(|(_, _, result)| result.is_ok())
                        .count() as u32;
                    let _ = this.update(cx, |app, cx| {
                        app.tx_reattach(tab_id, active, executed, succeeded, cx)
                    });
                } else {
                    let _ = this.update(cx, |app, cx| app.tx_detach(tab_id, taken, cx));
                }
            } else {
                drop(session);
            }
            let elapsed = started.elapsed();

            let mut entries: Vec<RunEntry> = Vec::with_capacity(outcomes.len());
            for (statement, statement_elapsed, result) in outcomes {
                let results = match result {
                    Ok(results) => results,
                    Err(error) => {
                        entries.push(RunEntry {
                            statement,
                            elapsed: statement_elapsed,
                            outcome: Err(error.to_string()),
                        });
                        continue;
                    }
                };
                // Resolve each result set's editability from its own statement, so a multi-statement
                // script still gets an editable grid per single-table `SELECT`.
                {
                    for mut result in results {
                        let mut editable = false;
                        let mut grid_database = database.clone().unwrap_or_default();
                        let mut grid_table = String::new();
                        if result.has_result_set
                            && let Some((reference_schema, table)) =
                                sql::infer_single_table_for(&result.statement, dialect)
                        {
                            // On schema engines the statement's first qualifier is a schema, so
                            // the grid's object is `schema.table` inside the query's database;
                            // elsewhere the qualifier is a database and the name stays bare.
                            let (target_database, target_table) = if supports_schemas {
                                let schema =
                                    reference_schema.clone().or_else(|| tab_schema.clone());
                                let table = match schema {
                                    Some(schema) => format!("{schema}.{table}"),
                                    None => table.clone(),
                                };
                                (database.clone().unwrap_or_default(), table)
                            } else {
                                (
                                    reference_schema
                                        .clone()
                                        .or_else(|| database.clone())
                                        .unwrap_or_default(),
                                    table.clone(),
                                )
                            };
                            let column_connection = connection.clone();
                            let column_database = target_database.clone();
                            let column_table = target_table.clone();
                            let columns = match runtime
                                .spawn(async move {
                                    column_connection
                                        .columns(&column_database, &column_table)
                                        .await
                                })
                                .await
                            {
                                Ok(inner) => inner.ok(),
                                Err(_) => None,
                            };
                            if let Some(columns) = columns {
                                for column in result.columns.iter_mut() {
                                    if let Some(found) = columns
                                        .iter()
                                        .find(|candidate| candidate.name == column.name)
                                    {
                                        column.primary_key = found.primary_key;
                                        column.auto_increment = found.auto_increment;
                                        column.generated = found.generated;
                                        column.data_type = found.data_type.clone();
                                    }
                                }
                            }
                            editable = true;
                            grid_database = target_database;
                            grid_table = target_table;
                        }
                        entries.push(RunEntry {
                            statement: statement.clone(),
                            elapsed: statement_elapsed,
                            outcome: Ok(QueryResultPlan {
                                result,
                                editable,
                                database: grid_database,
                                table: grid_table,
                            }),
                        });
                    }
                }
            }

            let _ = this.update(cx, |view, cx| {
                view.apply_query_results(
                    index,
                    generation,
                    connection_name,
                    executable,
                    elapsed,
                    options,
                    Ok(entries),
                    cx,
                );
                view.append_query_output(index, generation, &server_output, cx);
            });
        })
        .detach();
    }

    /// A run hit `:name` / `${name}` parameters (DBeaver's Bind parameters): remember what to
    /// run once their values are in, and build one prefilled input per name. The dialog itself
    /// opens from the render loop (`sync_dialog`).
    fn ask_param_values(
        &mut self,
        index: usize,
        options: QueryRunOptions,
        script: String,
        group: bool,
        cx: &mut Context<'_, Self>,
    ) {
        // A group can mix engines: each live target's dialect decides what a `#` is, so the
        // dialog lists the union of every target's scan; a single tab uses its connection's
        // dialect.
        let dialects = if group {
            self.queries
                .get(index)
                .and_then(|tab| tab.batch.as_ref())
                .and_then(|batch| self.group_query_dialects(batch.group_id))
                .unwrap_or_default()
        } else {
            let dialect = self
                .queries
                .get(index)
                .and_then(|tab| tab.connection_index)
                .map(|connection_index| self.driver_dialect(connection_index))
                .unwrap_or_default();
            vec![dialect]
        };
        let params = parameter_rows(&script, &dialects);
        let names: Vec<String> = params.iter().map(|(name, _)| name.clone()).collect();
        // The row shows the token as written (`:id` / `${id}`).
        let labels: Vec<String> = params.iter().map(|(_, label)| label.clone()).collect();
        let values = self
            .queries
            .get(index)
            .map(|tab| tab.param_values.clone())
            .unwrap_or_default();
        let Some(tab_id) = self.queries.get(index).map(|tab| tab.id) else {
            return;
        };
        let weak = cx.weak_entity();
        let theme = self.theme;
        let mut rows = Vec::with_capacity(names.len());
        for name in &names {
            let initial = values.get(name).cloned().unwrap_or_default();
            rows.push(make_param_bind_input(theme, initial, &weak, cx));
        }
        self.param_bind_rows = rows;
        self.param_bind_dialog = Some(ParamBindDialog {
            index,
            tab_id,
            options,
            group,
            sql: script,
            names,
            labels,
        });
        self.param_bind_focus_pending = true;
        cx.notify();
    }

    /// The Bind-parameters dialog's 确定: read every row's value, remember them on the tab
    /// (they prefill the next run) and run the bound script.
    pub(super) fn param_bind_submit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.param_bind_dialog.take() else {
            return;
        };
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        for (at, name) in dialog.names.iter().enumerate() {
            if let Some(input) = self.param_bind_rows.get(at) {
                values.insert(
                    name.clone(),
                    input.read(cx).current_text(cx).unwrap_or_default(),
                );
            }
        }
        self.param_bind_rows.clear();
        self.param_bind_focus_pending = false;
        // The tab may have closed (or the list shifted) while the dialog was open: check its
        // stable id so the values never resume another tab's run.
        let tab_matches = self
            .queries
            .get(dialog.index)
            .is_some_and(|tab| tab.id == dialog.tab_id);
        if !tab_matches {
            cx.notify();
            return;
        }
        if let Some(tab) = self.queries.get_mut(dialog.index) {
            for (name, value) in &values {
                tab.param_values.insert(name.clone(), value.clone());
            }
            self.query_variables_cache.remove(&tab.id);
        }
        cx.notify();
        if dialog.group {
            // A group may mix engines: each target binds the values with its own dialect
            // inside the group run, not once here with the tab's (absent) connection dialect.
            self.run_group_query_source(dialog.index, dialog.sql, Some(values), cx);
        } else {
            let mysql = self.query_uses_hash_comments(dialog.index);
            let dialect = self
                .queries
                .get(dialog.index)
                .and_then(|tab| tab.connection_index)
                .map(|connection_index| self.driver_dialect(connection_index))
                .unwrap_or_default();
            let bound = sql_lex::bind_parameters(&dialog.sql, mysql, &values, dialect);
            self.execute_query_source(dialog.index, dialog.options, bound, cx);
        }
    }

    /// Whether the query tab speaks SQL, so `:name` / `${name}` tokens are bind parameters.
    /// Redis commands and document-store JSON are not SQL: a colon inside `SET user:1:name`
    /// or `{"a":1}` must not open the Bind-parameters dialog.
    fn query_supports_parameters(&self, index: usize) -> bool {
        let Some(tab) = self.queries.get(index) else {
            return false;
        };
        if let Some(batch) = tab.batch.as_ref() {
            // Group query: only when every live target is a SQL engine.
            return self.group_query_dialects(batch.group_id).is_some();
        }
        let Some(connection_index) = tab.connection_index else {
            return false;
        };
        !self.driver_supports(connection_index, DriverCapability::KeyValue)
            && !self.driver_supports(connection_index, DriverCapability::Documents)
    }

    /// The SQL safety policy for `connection_index`: the global settings plus the connection's
    /// override. Redis/document connections never run SQL rules.
    pub(super) fn sql_safety_policy(&self, connection_index: usize) -> sql_safety::SafetyPolicy {
        if self.driver_supports(connection_index, DriverCapability::KeyValue)
            || self.driver_supports(connection_index, DriverCapability::Documents)
        {
            return sql_safety::SafetyPolicy::disabled();
        }
        let mode = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.settings.sql_safety)
            .unwrap_or_default();
        sql_safety::SafetyPolicy::from_settings(self.sql_safety_enabled, &self.sql_safety_rules)
            .for_connection(mode)
    }

    /// Show the SQL safety prompt and remember the run it guards.
    pub(super) fn show_sql_safety_prompt(
        &mut self,
        findings: Vec<sql_safety::SafetyFinding>,
        pending: PendingSafetyRun,
        cx: &mut Context<'_, Self>,
    ) {
        let blocked = findings
            .iter()
            .any(|finding| finding.level == dbear_config::SqlSafetyLevel::Block);
        self.sql_safety_prompt = Some(SqlSafetyPrompt {
            findings,
            blocked,
            pending,
        });
        cx.notify();
    }

    /// Append one executed statement to the daily audit log when the setting is on
    /// (DBeaver's Query Manager `qm.storeLogs`); a no-op otherwise. Failures inside the
    /// logger are swallowed there — auditing never breaks a query.
    pub(super) fn audit_statement(
        &self,
        connection: &str,
        database: Option<&str>,
        statement: &str,
        rows: u64,
        elapsed: std::time::Duration,
        error: Option<&str>,
    ) {
        if !self.audit_log_enabled {
            return;
        }
        audit::log_statement(
            self.config.root(),
            audit::AuditEntry {
                connection,
                database,
                statement,
                rows,
                elapsed,
                error,
            },
        );
    }

    /// Audit one object-management / DDL write (designer save, import, restore, account or
    /// privilege save, object drop/rename/truncate, ...) by the connection's display name.
    /// DBeaver logs every statement at the statement layer, so every write path is covered
    /// there; DBear drives object changes through typed driver calls instead of SQL strings,
    /// so each path logs a statement-shaped summary (`-- ...`) as one entry.
    pub(super) fn audit_write_named(
        &self,
        connection_name: &str,
        database: Option<&str>,
        statement: &str,
        rows: u64,
        elapsed: std::time::Duration,
        error: Option<&str>,
    ) {
        self.audit_statement(connection_name, database, statement, rows, elapsed, error);
    }

    /// Whether `connection_index`'s profile is a production database (its environment label is
    /// one of the standard 生产 labels — DBeaver's `prod` connection type).
    pub(super) fn connection_is_production(&self, connection_index: usize) -> bool {
        self.connections
            .get(connection_index)
            .is_some_and(|node| node.profile.settings.is_production())
    }

    /// The data-changing statements among `statements` (the `confirmExecute` scan): the run's
    /// total, the mutating count and the first snippets for the confirmation dialog.
    pub(super) fn production_mutating_statements(
        &self,
        connection_index: usize,
        statements: &[String],
    ) -> (usize, usize, Vec<String>) {
        const SNIPPETS_MAX: usize = 10;
        let dialect = self.driver_dialect(connection_index);
        let mysql = matches!(dialect, DriverDialect::Mysql);
        let mut mutating = 0usize;
        let mut snippets = Vec::new();
        for statement in statements {
            if sql_safety::is_readonly_statement(statement, dialect, mysql) {
                continue;
            }
            mutating += 1;
            if snippets.len() < SNIPPETS_MAX {
                snippets.push(sql_safety::statement_snippet(statement));
            }
        }
        (statements.len(), mutating, snippets)
    }

    /// The production connection's execute guard (DBeaver's `confirmExecute` connection-type
    /// setting): a run on a 生产 connection that carries data-changing statements opens the
    /// confirmation and defers the run behind `pending`. Returns `true` when the run may
    /// proceed now.
    pub(super) fn check_production_execute(
        &mut self,
        connection_index: usize,
        statements: &[String],
        pending: PendingSafetyRun,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !self.connection_is_production(connection_index) {
            return true;
        }
        let (total, mutating, snippets) =
            self.production_mutating_statements(connection_index, statements);
        if mutating == 0 {
            return true;
        }
        self.production_execute = Some(ProductionExecuteGuard {
            connection_name: self
                .connections
                .get(connection_index)
                .map(|node| node.profile.name.clone())
                .unwrap_or_default(),
            total,
            mutating,
            snippets,
            pending,
        });
        cx.notify();
        false
    }

    /// The statements a safety pre-check sees for `source` under the connection's splitter, capped
    /// like the actual run.
    pub(super) fn safety_statements(
        &self,
        connection_index: usize,
        source: &str,
        dialect: DriverDialect,
        mysql: bool,
    ) -> Vec<String> {
        let mut statements = if mysql {
            safety_split_fallback(source, dialect)
        } else if let Some(connection) = self.connection_arc(connection_index) {
            connection.split_statements(&sql_lex::prepare_for_server(source, false))
        } else {
            safety_split_fallback(source, dialect)
        };
        let limit = self.max_statements_per_run as usize;
        if limit > 0 && statements.len() > limit {
            statements.truncate(limit);
        }
        statements
    }

    /// A group tab's live target dialects, in display order. `None` when a target is not a SQL
    /// engine (Redis / documents) or the group has no live targets, so parameter scanning stays
    /// off. Resolved live rather than from `batch.targets`, which only refreshes after a run.
    fn group_query_dialects(&self, group_id: u64) -> Option<Vec<dbear_core::DriverDialect>> {
        let mut dialects = Vec::new();
        for target in self.resolve_group_targets(group_id) {
            let Some(connection_index) = target.connection_index else {
                continue;
            };
            if self.driver_supports(connection_index, DriverCapability::KeyValue)
                || self.driver_supports(connection_index, DriverCapability::Documents)
            {
                return None;
            }
            dialects.push(self.driver_dialect(connection_index));
        }
        (!dialects.is_empty()).then_some(dialects)
    }

    /// The Bind-parameters dialog's 取消 / Esc: forget the pending run, run nothing.
    pub(super) fn param_bind_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.param_bind_dialog.take().is_none() {
            return;
        }
        self.param_bind_rows.clear();
        self.param_bind_focus_pending = false;
        cx.notify();
    }

    /// Run a group query: the same SQL on each connection of the tab's group, one result page per
    /// connection. The group is resolved here (not when the tab was created), connections that are
    /// not open are connected with their stored password, and every connection's failure stays in
    /// its own page.
    fn run_group_query(&mut self, index: usize, scope: RunScope, cx: &mut Context<'_, Self>) {
        let Some(tab) = self.queries.get(index) else {
            return;
        };
        if tab.running {
            return;
        }
        if tab.batch.is_none() {
            return;
        }

        // The wrapped editor owns the real selection; `QueryTab::caret/anchor` is only a mirror
        // that may lag behind (the same contract as `run_query`).
        let live_selection = self
            .query_editors
            .get(index)
            .and_then(|editor| editor.as_ref())
            .map(|editor| editor.read(cx).selected_range(cx));
        let (selection_start, selection_end) = live_selection.unwrap_or_else(|| tab.selection());
        let text = self
            .query_editors
            .get(index)
            .and_then(|editor| editor.as_ref())
            .map(|editor| editor.read(cx).live_text(cx))
            .unwrap_or_else(|| tab.sql.clone());
        let selected = text
            .get(selection_start..selection_end)
            .filter(|_| selection_start < selection_end && scope != RunScope::All);
        let source: String = selected.map(str::to_string).unwrap_or(text);
        let original = source.trim().to_string();
        if original.is_empty() {
            return;
        }
        // Group runs bind parameters the same way: the dialog asks once, then each target
        // binds the values with its own dialect (see `run_group_query_source`). The scan is the
        // union across every live target's dialect, not the previous run's `batch.targets`.
        let dialects = self
            .queries
            .get(index)
            .and_then(|tab| tab.batch.as_ref())
            .and_then(|batch| self.group_query_dialects(batch.group_id));
        if let Some(dialects) = dialects
            && !parameter_rows(&original, &dialects).is_empty()
        {
            self.ask_param_values(index, QueryRunOptions::default(), original, true, cx);
            return;
        }
        self.run_group_query_source(index, original, None, cx);
    }

    /// Pre-flight a group run against every live target's effective SQL safety policy; a match
    /// opens one prompt before any target executes.
    fn run_group_query_source(
        &mut self,
        index: usize,
        script: String,
        param_values: Option<BTreeMap<String, String>>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((tab_id, group_id)) = self.queries.get(index).and_then(|tab| {
            let batch = tab.batch.as_ref().filter(|_| !tab.running)?;
            Some((tab.id, batch.group_id))
        }) else {
            return;
        };
        let mut findings: Vec<sql_safety::SafetyFinding> = Vec::new();
        for target in self.resolve_group_targets(group_id) {
            let Some(connection_index) = target.connection_index else {
                continue;
            };
            let policy = self.sql_safety_policy(connection_index);
            if !policy.enabled {
                continue;
            }
            let dialect = self.driver_dialect(connection_index);
            let bound = bind_group_query_script(&script, dialect, param_values.as_ref());
            let statements = self.safety_statements(
                connection_index,
                &bound,
                dialect,
                dialect == DriverDialect::Mysql,
            );
            for finding in sql_safety::check_statements(&statements, dialect, &policy) {
                if let Some(existing) = findings.iter_mut().find(|existing| {
                    existing.rule == finding.rule
                        && existing.statement_index == finding.statement_index
                }) {
                    if finding.level == dbear_config::SqlSafetyLevel::Block {
                        existing.level = finding.level;
                    }
                } else {
                    findings.push(finding);
                }
            }
        }
        if !findings.is_empty() {
            self.show_sql_safety_prompt(
                findings,
                PendingSafetyRun::GroupQuery {
                    tab_id,
                    script,
                    param_values,
                },
                cx,
            );
            return;
        }
        // The production guard covers the group's 生产 targets too (DBeaver's `confirmExecute`
        // applies per connection; a group runs the script on several at once).
        for target in self.resolve_group_targets(group_id) {
            let Some(connection_index) = target.connection_index else {
                continue;
            };
            if !self.connection_is_production(connection_index) {
                continue;
            }
            let dialect = self.driver_dialect(connection_index);
            let bound = bind_group_query_script(&script, dialect, param_values.as_ref());
            let statements = self.safety_statements(
                connection_index,
                &bound,
                dialect,
                dialect == DriverDialect::Mysql,
            );
            let (total, mutating, snippets) =
                self.production_mutating_statements(connection_index, &statements);
            if mutating == 0 {
                continue;
            }
            self.production_execute = Some(ProductionExecuteGuard {
                connection_name: self
                    .connections
                    .get(connection_index)
                    .map(|node| node.profile.name.clone())
                    .unwrap_or_default(),
                total,
                mutating,
                snippets,
                pending: PendingSafetyRun::GroupQuery {
                    tab_id,
                    script: script.clone(),
                    param_values: param_values.clone(),
                },
            });
            cx.notify();
            return;
        }
        self.run_group_query_source_now(index, script, param_values, cx);
    }

    /// The group run itself: `script` on every connection of the tab's tree group, one
    /// result page per connection. Split off from [`Self::run_group_query`] so the
    /// Bind-parameters dialog can resume a run once its values are known. `param_values`
    /// holds the Bind-parameters values: each target binds them with its own dialect, since
    /// a group may mix engines whose literal escaping differs.
    pub(super) fn run_group_query_source_now(
        &mut self,
        index: usize,
        script: String,
        param_values: Option<BTreeMap<String, String>>,
        cx: &mut Context<'_, Self>,
    ) {
        let original = script;
        let Some(tab) = self.queries.get(index) else {
            return;
        };
        let Some(batch) = tab.batch.as_ref() else {
            return;
        };
        let group_id = batch.group_id;

        // Live group resolution: members added or removed since the tab opened take effect now.
        let Some(group) = groups::find_group(&self.tree_layout, group_id) else {
            self.clear_batch_results(index, cx);
            if let Some(tab) = self.queries.get_mut(index) {
                tab.running = false;
                tab.result_error = Some(t!("query.batch.group_missing").to_string());
                tab.last_sql = original;
                tab.last_elapsed = Some(std::time::Duration::ZERO);
                tab.active_result = 0;
                if let Some(batch) = &mut tab.batch {
                    batch.targets.clear();
                }
            }
            cx.notify();
            return;
        };
        let group_name = group.name.clone();
        let targets = self.resolve_group_targets(group_id);
        if targets.is_empty() {
            self.clear_batch_results(index, cx);
            if let Some(tab) = self.queries.get_mut(index) {
                tab.running = false;
                tab.result_error = Some(t!("query.batch.no_targets").to_string());
                tab.last_sql = original;
                tab.last_elapsed = Some(std::time::Duration::ZERO);
                tab.active_result = 0;
                if let Some(batch) = &mut tab.batch {
                    batch.group_name = group_name;
                    batch.targets.clear();
                }
            }
            cx.notify();
            return;
        }

        // Drop the previous run's grids before installing the new target set.
        self.clear_batch_results(index, cx);
        let jobs = self.group_query_jobs(&targets);
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let max_statements = self.max_statements_per_run as usize;
        let stop_on_error = self.stop_on_error;
        let runtime = self.runtime.clone();

        if let Some(tab) = self.queries.get_mut(index) {
            tab.running = true;
            tab.run_generation = Self::next_run_generation_token();
            tab.result_error = None;
            tab.last_sql = original.clone();
            tab.last_elapsed = None;
            tab.run_started = Some(std::time::Instant::now());
            tab.last_run_at = Some(std::time::SystemTime::now());
            tab.run_cancel = Some(cancel.clone());
            tab.skipped_statements = 0;
            tab.grid_id = None;
            tab.active_result = 1;
            tab.result_tabs.scroll.set_offset(Point::default());
            if let Some(batch) = &mut tab.batch {
                batch.group_name = group_name;
                batch.targets = targets;
            }
        }
        self.reveal_query_results(index);
        let generation = self
            .queries
            .get(index)
            .map(|tab| tab.run_generation)
            .unwrap_or(0);
        if self.active_query == Some(index) {
            self.active_grid = None;
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            for job in jobs {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let GroupQueryJob {
                    target_index,
                    connection_id,
                    existing,
                    profile,
                    password,
                    driver,
                    dialect,
                } = job;

                let current = this
                    .update(cx, |view, _| {
                        view.queries.get(index).map(|tab| tab.run_generation) == Some(generation)
                    })
                    .unwrap_or(false);
                if !current {
                    break;
                }

                // Already-open connections go straight to Running; closed ones first connect.
                let connection = if let Some(connection) = existing {
                    let _ = this.update(cx, |view, cx| {
                        view.batch_set_target_state(
                            index,
                            generation,
                            target_index,
                            BatchTargetState::Running,
                            None,
                            cx,
                        );
                    });
                    connection
                } else {
                    let _ = this.update(cx, |view, cx| {
                        view.batch_set_target_state(
                            index,
                            generation,
                            target_index,
                            BatchTargetState::Connecting,
                            None,
                            cx,
                        );
                    });
                    let Some(profile) = profile else {
                        let _ = this.update(cx, |view, cx| {
                            view.batch_set_target_state(
                                index,
                                generation,
                                target_index,
                                BatchTargetState::Failed,
                                Some(t!("query.batch.connection_missing").to_string()),
                                cx,
                            );
                        });
                        continue;
                    };
                    let Some(driver) = driver else {
                        let _ = this.update(cx, |view, cx| {
                            view.batch_set_target_state(
                                index,
                                generation,
                                target_index,
                                BatchTargetState::Failed,
                                Some(t!("error.driver_missing").to_string()),
                                cx,
                            );
                        });
                        continue;
                    };
                    let config = dbear_core::ConnectionConfig {
                        driver: profile.driver.clone(),
                        host: profile.host.clone(),
                        port: profile.port,
                        username: profile.username.clone(),
                        password,
                        database: profile.database.clone(),
                        options: profile.options.clone(),
                        settings: profile.settings.clone(),
                    };
                    let connected = runtime
                        .spawn(async move { driver.connect(&config).await })
                        .await;
                    match connected {
                        Ok(Ok(connection)) => {
                            let connection: Arc<dyn Connection> = Arc::from(connection);
                            let _ = this.update(cx, |view, cx| {
                                if view.queries.get(index).map(|tab| tab.run_generation)
                                    != Some(generation)
                                {
                                    return;
                                }
                                if let Some(connection_index) = view
                                    .connections
                                    .iter()
                                    .position(|node| node.profile.id == connection_id)
                                {
                                    if let Some(node) = view.connections.get_mut(connection_index) {
                                        node.status =
                                            ConnectionStatus::Connected(connection.clone());
                                    }
                                    view.load_databases(connection_index, cx);
                                }
                                view.batch_set_target_state(
                                    index,
                                    generation,
                                    target_index,
                                    BatchTargetState::Running,
                                    None,
                                    cx,
                                );
                            });
                            connection
                        }
                        Ok(Err(Error::Authentication(error))) => {
                            let message = error.to_string();
                            let _ = this.update(cx, |view, cx| {
                                view.batch_set_target_state(
                                    index,
                                    generation,
                                    target_index,
                                    BatchTargetState::NeedsPassword,
                                    Some(message),
                                    cx,
                                );
                            });
                            continue;
                        }
                        Ok(Err(error)) => {
                            let message = super::widgets::error_text(&error);
                            let _ = this.update(cx, |view, cx| {
                                view.batch_set_target_state(
                                    index,
                                    generation,
                                    target_index,
                                    BatchTargetState::Failed,
                                    Some(message),
                                    cx,
                                );
                            });
                            continue;
                        }
                        Err(error) => {
                            let message = super::widgets::error_text(&Error::other(error));
                            let _ = this.update(cx, |view, cx| {
                                view.batch_set_target_state(
                                    index,
                                    generation,
                                    target_index,
                                    BatchTargetState::Failed,
                                    Some(message),
                                    cx,
                                );
                            });
                            continue;
                        }
                    }
                };

                // Each target binds the parameter values and splits the script with its own
                // dialect, so a group mixing engines (MySQL backslash escapes vs PostgreSQL
                // E-strings, MySQL `DELIMITER` vs the drivers' own scanners) stays correct.
                let bound = bind_group_query_script(&original, dialect, param_values.as_ref());
                let mut statements = group_query_statements(&bound, &connection, dialect);
                let skipped = if max_statements > 0 && statements.len() > max_statements {
                    let skipped = statements.len() - max_statements;
                    statements.truncate(max_statements);
                    skipped
                } else {
                    0
                };

                let target_started = std::time::Instant::now();
                let opened = {
                    let connection = connection.clone();
                    runtime
                        .spawn(async move { connection.script_session(None).await })
                        .await
                };
                let mut session = super::runsql::ScriptSessionGuard {
                    runtime: runtime.clone(),
                    session: None,
                };
                let mut open_error: Option<String> = None;
                match opened {
                    Ok(Ok(opened)) => session.session = opened,
                    Ok(Err(error)) => open_error = Some(error.to_string()),
                    Err(error) => open_error = Some(Error::other(error).to_string()),
                }

                let mut outcomes: Vec<GroupQueryOutcome> = Vec::new();
                if let Some(error) = open_error {
                    // Report a failed session once, on the first statement, as the single-query
                    // path does, instead of repeating it for every statement.
                    if let Some(statement) = statements.first().cloned() {
                        outcomes.push(GroupQueryOutcome {
                            statement,
                            elapsed: target_started.elapsed(),
                            result: Err(error),
                        });
                    }
                } else {
                    for statement in statements {
                        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        let begun = std::time::Instant::now();
                        let result = if let Some(active) = session.take() {
                            let sql = statement.clone();
                            match runtime
                                .spawn(async move {
                                    let mut active = active;
                                    let result = active.execute_many(&sql).await;
                                    (result, active)
                                })
                                .await
                            {
                                Ok((result, returned)) => {
                                    session.restore(returned);
                                    result
                                }
                                Err(error) => Err(Error::other(error)),
                            }
                        } else {
                            let connection = connection.clone();
                            let sql = statement.clone();
                            match runtime
                                .spawn(
                                    async move { connection.execute_query_many(None, &sql).await },
                                )
                                .await
                            {
                                Ok(result) => result,
                                Err(error) => Err(Error::other(error)),
                            }
                        };
                        let failed = result.is_err();
                        outcomes.push(GroupQueryOutcome {
                            statement,
                            elapsed: begun.elapsed(),
                            result: result.map_err(|error| error.to_string()),
                        });
                        if failed && stop_on_error {
                            break;
                        }
                    }
                }
                // Release the pinned connection on the Tokio runtime, not gpui's executor.
                drop(session);

                let target_elapsed = target_started.elapsed();
                let _ = this.update(cx, |view, cx| {
                    view.install_group_query_results(
                        index,
                        generation,
                        target_index,
                        connection.clone(),
                        dialect,
                        target_elapsed,
                        outcomes,
                        skipped,
                        cx,
                    );
                });
            }

            let _ = this.update(cx, |view, cx| {
                if view.queries.get(index).map(|tab| tab.run_generation) != Some(generation) {
                    return;
                }
                if let Some(tab) = view.queries.get_mut(index) {
                    tab.running = false;
                    tab.run_started = None;
                    tab.run_cancel = None;
                    tab.last_elapsed = Some(started.elapsed());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Snapshot the material each target's connection needs. Done on the UI thread so the async
    /// run never touches `AppView::connections`.
    fn group_query_jobs(&self, targets: &[BatchTarget]) -> Vec<GroupQueryJob> {
        targets
            .iter()
            .enumerate()
            .map(|(target_index, target)| {
                let mut job = GroupQueryJob {
                    target_index,
                    connection_id: String::new(),
                    existing: None,
                    profile: None,
                    password: None,
                    driver: None,
                    dialect: dbear_core::DriverDialect::default(),
                };
                let Some(connection_index) = target.connection_index else {
                    return job;
                };
                let Some(node) = self.connections.get(connection_index) else {
                    return job;
                };
                job.connection_id = node.profile.id.clone();
                job.existing = match &node.status {
                    ConnectionStatus::Connected(connection) => Some(connection.clone()),
                    _ => None,
                };
                job.profile = Some(node.profile.clone());
                job.password = node.password.clone();
                job.driver = self.registry.get(&node.profile.driver);
                job.dialect = self.driver_dialect(connection_index);
                job
            })
            .collect()
    }

    /// Record a target's connection/execution phase (and its error, when it failed).
    fn batch_set_target_state(
        &mut self,
        index: usize,
        generation: u64,
        target_index: usize,
        state: BatchTargetState,
        error: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.queries.get(index).map(|tab| tab.run_generation) != Some(generation) {
            return;
        }
        if let Some(tab) = self.queries.get_mut(index)
            && let Some(batch) = tab.batch.as_mut()
            && let Some(target) = batch.targets.get_mut(target_index)
        {
            target.state = state;
            if error.is_some() {
                target.error = error;
            }
        }
        cx.notify();
    }

    /// Drop a group tab's grids and reset every page to Pending before a new run.
    fn clear_batch_results(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let ids = self
            .queries
            .get(index)
            .map(|tab| tab.all_grid_ids())
            .unwrap_or_default();
        for id in ids {
            if let Some(position) = self
                .grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
            {
                self.grids.remove(position);
            }
        }
        if let Some(tab) = self.queries.get_mut(index) {
            tab.grid_id = None;
            tab.active_result = 0;
            tab.result_error = None;
            tab.results.clear();
            tab.result_grids.clear();
            if let Some(batch) = &mut tab.batch {
                for target in &mut batch.targets {
                    target.results.clear();
                    target.state = BatchTargetState::Pending;
                    target.error = None;
                    target.elapsed = None;
                    target.active_result = 0;
                    target.skipped = 0;
                }
            }
        }
        if self.active_query == Some(index) {
            self.active_grid = None;
        }
        cx.notify();
    }

    /// Install one target's statement outcomes: a read-only grid per result set, or an error entry
    /// for a failed statement. The connection page is selected by default when it is the tab's
    /// active page.
    #[allow(clippy::too_many_arguments)]
    fn install_group_query_results(
        &mut self,
        index: usize,
        generation: u64,
        target_index: usize,
        connection: Arc<dyn Connection>,
        dialect: dbear_core::DriverDialect,
        elapsed: std::time::Duration,
        outcomes: Vec<GroupQueryOutcome>,
        skipped: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if self.queries.get(index).map(|tab| tab.run_generation) != Some(generation) {
            return;
        }
        let Some(target_name) = self
            .queries
            .get(index)
            .and_then(|tab| tab.batch.as_ref())
            .and_then(|batch| batch.targets.get(target_index))
            .map(|target| target.name.clone())
        else {
            return;
        };

        let mut results: Vec<BatchResult> = Vec::new();
        for outcome in outcomes {
            match outcome.result {
                Ok(query_results) => {
                    for result in query_results {
                        let statement = result.statement.clone();
                        let row_count = result.rows.len();
                        let has_result_set = result.has_result_set;
                        let rows_affected = result.rows_affected;
                        let grid_id = if has_result_set {
                            Some(self.install_group_query_grid(
                                result,
                                connection.clone(),
                                target_name.clone(),
                                dialect,
                                outcome.elapsed,
                                cx,
                            ))
                        } else {
                            None
                        };
                        results.push(BatchResult {
                            statement,
                            elapsed: outcome.elapsed,
                            error: None,
                            grid_id,
                            has_result_set,
                            row_count,
                            rows_affected,
                        });
                    }
                }
                Err(error) => results.push(BatchResult {
                    statement: outcome.statement,
                    elapsed: outcome.elapsed,
                    error: Some(error),
                    grid_id: None,
                    has_result_set: false,
                    row_count: 0,
                    rows_affected: 0,
                }),
            }
        }

        // A failed statement is the most useful page to open on, the same way the single-query
        // result panel switches to 信息 when something failed.
        let active_result = results
            .iter()
            .position(|result| result.error.is_some())
            .unwrap_or(0);
        let mut active_grid = None;
        {
            let Some(tab) = self.queries.get_mut(index) else {
                return;
            };
            let Some(batch) = tab.batch.as_mut() else {
                return;
            };
            let Some(target) = batch.targets.get_mut(target_index) else {
                return;
            };
            target.state = BatchTargetState::Done;
            target.elapsed = Some(elapsed);
            target.results = results;
            target.active_result = active_result;
            target.skipped = skipped;
            if tab.active_result == target_index + 1 {
                let grid_id = target.active_grid_id();
                tab.grid_id = grid_id;
                active_grid = grid_id;
            }
        }
        if self.active_query == Some(index) && active_grid.is_some() {
            self.active_grid = active_grid.and_then(|id| {
                self.grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
            });
        }
        cx.notify();
    }

    /// Build the read-only grid for one group-query result set. The connection is the target's
    /// own, so the grid's status line and reload paths stay meaningful.
    #[allow(clippy::too_many_arguments)]
    fn install_group_query_grid(
        &mut self,
        result: dbear_core::QueryResult,
        connection: Arc<dyn Connection>,
        connection_name: String,
        dialect: dbear_core::DriverDialect,
        elapsed: std::time::Duration,
        cx: &mut Context<'_, Self>,
    ) -> u64 {
        let id = self.next_grid_id;
        self.next_grid_id += 1;
        let total = result.rows.len() as u64;
        let calc_by_values = self.calc_grid_column_width_by_values();
        let column_widths =
            compute_column_widths_with(&result.columns, &result.rows, calc_by_values);
        let column_count = result.columns.len();
        let state = GridState {
            id,
            connection,
            dialect,
            connection_name,
            // A query result is not a table, so there is no field layout to key on.
            connection_id: String::new(),
            // Group-query grids are read-only: nothing here reaches 保存.
            production: false,
            database: String::new(),
            table: String::new(),
            is_view: false,
            key_status: None,
            documents: false,
            document_json: None,
            document_key: None,
            document_loading: false,
            document_error: None,
            document_edits: BTreeMap::new(),
            page_index: 0,
            page_size: self.page_size,
            has_more: false,
            loading: false,
            error: None,
            columns: result.columns.clone(),
            all_columns: result.columns,
            field_layout: GridFieldLayout::default(),
            column_order: (0..column_count).collect(),
            visible_columns: column_count,
            frozen_columns: Vec::new(),
            rows: Arc::new(result.rows),
            rows_version: 0,
            row_keys: Vec::new(),
            column_widths,
            manual_column_widths: false,
            total_rows: Some(total),
            truncated: result.truncated,
            selection: None,
            edits: BTreeMap::new(),
            deletes: std::collections::BTreeSet::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            sql: Some(result.statement.clone()),
            show_toolbar: false,
            show_footer: true,
            editable: false,
            sort_rules: Vec::new(),
            filters: Vec::new(),
            filter_expression: String::new(),
            elapsed: Some(elapsed),
            color_rules_cache: std::cell::RefCell::new(None),
        };
        let app = cx.weak_entity();
        let runtime = self.runtime.clone();
        let theme = self.theme;
        let clipboard = self.grid_clipboard.clone();
        let entity = cx.new(|cx| GridView::new(state, app, runtime, theme, clipboard, cx));
        self.grids.push(entity);
        id
    }

    /// Drop a tab's result grids and reset its result state, recording `error` for the 信息 tab.
    fn clear_query_results(
        &mut self,
        index: usize,
        error: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let ids: Vec<u64> = self
            .queries
            .get(index)
            .map(|tab| tab.result_grids.iter().flatten().copied().collect())
            .unwrap_or_default();
        for id in ids {
            if let Some(position) = self
                .grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
            {
                self.grids.remove(position);
            }
        }
        if let Some(tab) = self.queries.get_mut(index) {
            tab.running = false;
            tab.results.clear();
            tab.result_grids.clear();
            tab.active_result = 0;
            tab.grid_id = None;
            tab.result_error = error;
        }
        self.active_grid = None;
        cx.notify();
    }

    /// Switch the bottom result panel to `tab` (`0` is 信息, `1..=n` the `n`-th result set, or the
    /// `n`-th connection page for a group query).
    pub(super) fn select_query_result(&mut self, tab: usize, cx: &mut Context<'_, Self>) {
        let Some(query) = self.active_query else {
            return;
        };
        let Some(state) = self.queries.get_mut(query) else {
            return;
        };
        let grid_id = if let Some(batch) = &state.batch {
            if tab > batch.targets.len() {
                return;
            }
            batch.grid_for_page(tab)
        } else {
            let grid_count = state
                .result_grids
                .iter()
                .filter(|grid| grid.is_some())
                .count();
            if tab > grid_count {
                return;
            }
            if tab == 0 {
                None
            } else {
                state
                    .result_grids
                    .iter()
                    .filter_map(|grid| *grid)
                    .nth(tab - 1)
            }
        };
        state.active_result = tab;
        state.grid_id = grid_id;
        // A different result set has different columns: reset the chart's X choice to automatic.
        state.chart.x_column = None;
        // Reveal the chosen tag in the (paged) strip. 信息 is pinned outside it, so only the
        // 结果 tags are items of its scroll handle.
        if tab > 0 {
            state.result_tabs.scroll.scroll_to_item(tab - 1);
        }
        self.active_grid = grid_id.and_then(|id| {
            self.grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
        });
        cx.notify();
    }

    /// Switch one connection page to another statement's result (a group query's page shows one
    /// statement at a time).
    pub(super) fn select_group_statement(
        &mut self,
        query_index: usize,
        target_index: usize,
        statement_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let mut grid_id = None;
        {
            let Some(state) = self.queries.get_mut(query_index) else {
                return;
            };
            let Some(batch) = state.batch.as_mut() else {
                return;
            };
            let Some(target) = batch.targets.get_mut(target_index) else {
                return;
            };
            if statement_index >= target.results.len() {
                return;
            }
            target.active_result = statement_index;
            if state.active_result == target_index + 1 {
                grid_id = target.active_grid_id();
                state.grid_id = grid_id;
            }
        }
        if self.active_query == Some(query_index) && grid_id.is_some() {
            self.active_grid = grid_id.and_then(|id| {
                self.grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
            });
        }
        cx.notify();
    }

    /// Resolve a query tab's stable id back to its current position (for async callbacks that
    /// must not touch whichever tab shifted into the old index).
    pub(super) fn query_index_by_id(&self, tab_id: u64) -> Option<usize> {
        self.queries.iter().position(|tab| tab.id == tab_id)
    }

    /// A process-wide monotonic run token. It is unique across tabs and index reuse, so a late
    /// result from a closed tab can never match a different tab that shifted into its position.
    pub(super) fn next_run_generation_token() -> u64 {
        static NEXT_RUN_GENERATION: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        NEXT_RUN_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Install the result sets of a query run: one grid per result set, plus the per-entry state
    /// that drives the bottom result tabs and the 统计 panel. `options.new_tab` (DBeaver's 在新
    /// 标签页中执行 SQL) keeps the previous run's result tabs and appends the new ones.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_query_results(
        &mut self,
        index: usize,
        generation: u64,
        connection_name: String,
        sql: String,
        elapsed: std::time::Duration,
        options: QueryRunOptions,
        result: Result<Vec<RunEntry>, Error>,
        cx: &mut Context<'_, Self>,
    ) {
        // A stopped (or superseded) run's late result must not overwrite the tab.
        if self.queries.get(index).map(|tab| tab.run_generation) != Some(generation) {
            return;
        }
        let is_plan = options.plan;
        let new_tab = options.new_tab;
        let audit_database = self.queries.get(index).and_then(|tab| tab.database.clone());
        let dialect = self
            .queries
            .get(index)
            .and_then(|tab| tab.connection_index)
            .map(|connection_index| self.driver_dialect(connection_index))
            .unwrap_or_default();
        let active_id = self.active_grid_id(cx);
        let (old_grid_tabs, old_tab_grid_id) = self
            .queries
            .get(index)
            .map(|tab| {
                let count = tab
                    .results
                    .iter()
                    .zip(&tab.result_grids)
                    .filter(|(_, grid)| grid.is_some())
                    .count();
                (count, tab.grid_id)
            })
            .unwrap_or((0, None));

        // Drop the previous run's grids for this tab (an append run keeps them).
        if !new_tab {
            let old_ids: Vec<u64> = self
                .queries
                .get(index)
                .map(|tab| tab.result_grids.iter().flatten().copied().collect())
                .unwrap_or_default();
            for id in old_ids {
                if let Some(position) = self
                    .grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
                {
                    self.grids.remove(position);
                }
            }
        }

        match result {
            Ok(plans) => {
                let Some(connection) = self
                    .queries
                    .get(index)
                    .and_then(|tab| tab.connection_index)
                    .and_then(|i| self.connection_arc(i))
                else {
                    return;
                };
                let mut result_grids: Vec<Option<u64>> = Vec::with_capacity(plans.len());
                let mut results: Vec<QueryResultSummary> = Vec::with_capacity(plans.len());
                for entry in plans {
                    let RunEntry {
                        statement,
                        elapsed,
                        outcome,
                    } = entry;
                    let plan = match outcome {
                        Ok(plan) => plan,
                        Err(error) => {
                            // The failed statement belongs in the history too, with its error.
                            self.query_history.push(QueryHistoryEntry {
                                at: std::time::SystemTime::now(),
                                connection: connection_name.clone(),
                                statement: statement.clone(),
                                elapsed,
                                rows: 0,
                                error: Some(error.clone()),
                            });
                            if self.query_history.len() > MAX_QUERY_HISTORY {
                                self.query_history.truncate(MAX_QUERY_HISTORY);
                            }
                            self.audit_statement(
                                &connection_name,
                                audit_database.as_deref(),
                                &statement,
                                0,
                                elapsed,
                                Some(&error),
                            );
                            results.push(QueryResultSummary {
                                statement,
                                elapsed,
                                error: Some(error),
                                has_result_set: false,
                                row_count: 0,
                                rows_affected: 0,
                                plan: is_plan,
                            });
                            result_grids.push(None);
                            continue;
                        }
                    };
                    let QueryResultPlan {
                        result,
                        editable,
                        database,
                        table,
                    } = plan;
                    // PostgreSQL/Oracle/SQL Server plans are parsed into the DBeaver tree table
                    // (节点类型 / 实体 / 成本 / 行 / 时间 / 条件); MySQL/SQLite pass through as
                    // their tabular `EXPLAIN` output.
                    let result = if is_plan {
                        super::plan::format_plan_result(dialect, result)
                    } else {
                        result
                    };
                    let summary = QueryResultSummary {
                        statement,
                        elapsed,
                        error: None,
                        has_result_set: result.has_result_set,
                        row_count: result.rows.len(),
                        rows_affected: result.rows_affected,
                        plan: is_plan,
                    };
                    // Every executed statement is recorded in the history (DBeaver's Query
                    // Manager log): the newest first, so the panel shows the latest run on top.
                    self.query_history.insert(
                        0,
                        QueryHistoryEntry {
                            at: std::time::SystemTime::now(),
                            connection: connection_name.clone(),
                            statement: summary.statement.clone(),
                            elapsed,
                            rows: summary.row_count,
                            error: None,
                        },
                    );
                    if self.query_history.len() > MAX_QUERY_HISTORY {
                        self.query_history.truncate(MAX_QUERY_HISTORY);
                    }
                    self.audit_statement(
                        &connection_name,
                        audit_database.as_deref(),
                        &summary.statement,
                        if summary.has_result_set {
                            summary.row_count as u64
                        } else {
                            summary.rows_affected
                        },
                        elapsed,
                        None,
                    );
                    if result.has_result_set {
                        let id = self.next_grid_id;
                        self.next_grid_id += 1;
                        let total = result.rows.len() as u64;
                        let calc_by_values = self.calc_grid_column_width_by_values();
                        let column_widths = compute_column_widths_with(
                            &result.columns,
                            &result.rows,
                            calc_by_values,
                        );
                        let column_count = result.columns.len();
                        let reference_connection =
                            (editable && !table.is_empty()).then(|| connection.clone());
                        let reference_database = database.clone();
                        let reference_table = table.clone();
                        let state = GridState {
                            id,
                            connection: connection.clone(),
                            dialect,
                            connection_name: connection_name.clone(),
                            // A query result is not a table, so there is no field layout to key on.
                            connection_id: String::new(),
                            production: self
                                .queries
                                .get(index)
                                .and_then(|tab| tab.connection_index)
                                .is_some_and(|i| self.connection_is_production(i)),
                            database,
                            table,
                            is_view: false,
                            key_status: None,
                            documents: false,
                            document_json: None,
                            document_key: None,
                            document_loading: false,
                            document_error: None,
                            document_edits: BTreeMap::new(),
                            page_index: 0,
                            page_size: self.page_size,
                            has_more: false,
                            loading: false,
                            error: None,
                            columns: result.columns.clone(),
                            all_columns: result.columns,
                            field_layout: GridFieldLayout::default(),
                            column_order: (0..column_count).collect(),
                            visible_columns: column_count,
                            frozen_columns: Vec::new(),
                            rows: Arc::new(result.rows),
                            rows_version: 0,
                            row_keys: Vec::new(),
                            column_widths,
                            manual_column_widths: false,
                            total_rows: Some(total),
                            truncated: result.truncated,
                            selection: None,
                            edits: BTreeMap::new(),
                            deletes: std::collections::BTreeSet::new(),
                            undo: Vec::new(),
                            redo: Vec::new(),
                            sql: Some(result.statement.clone()),
                            show_toolbar: false,
                            show_footer: true,
                            editable,
                            sort_rules: Vec::new(),
                            filters: Vec::new(),
                            filter_expression: String::new(),
                            elapsed: Some(elapsed),
                            color_rules_cache: std::cell::RefCell::new(None),
                        };
                        let app = cx.weak_entity();
                        let runtime = self.runtime.clone();
                        let theme = self.theme;
                        let clipboard = self.grid_clipboard.clone();
                        let entity =
                            cx.new(|cx| GridView::new(state, app, runtime, theme, clipboard, cx));
                        self.grids.push(entity.clone());
                        if let Some(connection) = reference_connection {
                            super::grid_references::load_foreign_keys(
                                entity,
                                connection,
                                reference_database,
                                reference_table,
                                self.runtime.clone(),
                                cx,
                            );
                        }
                        result_grids.push(Some(id));
                    } else {
                        result_grids.push(None);
                    }
                    results.push(summary);
                }
                // The 统计 tab is 0 when DBeaver would show it (no result grid, a failed
                // statement, or several statements / rows affected); otherwise the first result
                // set is selected. A new-tab run selects its first new result set and keeps the
                // previous tabs untouched.
                let has_grid = result_grids.iter().any(|grid| grid.is_some());
                let failed = results.iter().any(|summary| summary.error.is_some())
                    || self
                        .queries
                        .get(index)
                        .is_some_and(|tab| tab.skipped_statements > 0);
                let active_result = if new_tab {
                    match result_grids.iter().position(Option::is_some) {
                        Some(position) if !failed => {
                            let before = result_grids[..position]
                                .iter()
                                .filter(|grid| grid.is_some())
                                .count();
                            old_grid_tabs + before + 1
                        }
                        _ => 0,
                    }
                } else if has_grid && !failed {
                    1
                } else {
                    0
                };
                let active_grid_id = result_grids.iter().find_map(|grid| *grid).or(if new_tab {
                    old_tab_grid_id
                } else {
                    None
                });
                if let Some(tab) = self.queries.get_mut(index) {
                    tab.running = false;
                    tab.run_started = None;
                    tab.run_cancel = None;
                    tab.result_error = None;
                    if new_tab {
                        tab.results.extend(results);
                        tab.result_grids.extend(result_grids);
                    } else {
                        tab.results = results;
                        tab.result_grids = result_grids;
                    }
                    tab.active_result = active_result;
                    // Columns may have changed with the new run: reset the chart's X choice.
                    tab.chart.x_column = None;
                    // A new run starts the result tab strip from its first tag again.
                    tab.result_tabs.scroll.set_offset(Point::default());
                    tab.grid_id = active_grid_id;
                    tab.last_sql = sql;
                    tab.last_elapsed = Some(elapsed);
                }
                if self.active_query == Some(index) {
                    self.active_grid = active_grid_id.and_then(|id| {
                        self.grids
                            .iter()
                            .position(|grid| grid.read(cx).state.id == id)
                    });
                } else {
                    self.active_grid = active_id.and_then(|id| {
                        self.grids
                            .iter()
                            .position(|grid| grid.read(cx).state.id == id)
                    });
                }
            }
            Err(error) => {
                if let Some(tab) = self.queries.get_mut(index) {
                    tab.running = false;
                    tab.run_started = None;
                    tab.run_cancel = None;
                    if !new_tab {
                        tab.results.clear();
                        tab.result_grids.clear();
                        tab.grid_id = None;
                    }
                    tab.active_result = 0;
                    tab.result_error = Some(error.to_string());
                    tab.last_sql = sql;
                    tab.last_elapsed = Some(elapsed);
                }
                let keep = if new_tab { old_tab_grid_id } else { None };
                let grid_id = keep.or(active_id);
                self.active_grid = grid_id.and_then(|id| {
                    self.grids
                        .iter()
                        .position(|grid| grid.read(cx).state.id == id)
                });
            }
        }

        cx.notify();
    }

    pub(super) fn stop_query(&mut self, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        if let Some(tab) = self.queries.get_mut(index) {
            if !tab.running {
                return;
            }
            // Invalidate the in-flight run so its late result is discarded (drivers have no
            // server-side cancel); the 信息 tab reports that the run was stopped.
            tab.run_generation = Self::next_run_generation_token();
            tab.running = false;
            if let Some(cancel) = tab.run_cancel.take() {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            tab.last_elapsed = tab.run_started.take().map(|started| started.elapsed());
            tab.result_error = Some(t!("query.stopped").to_string());
            if let Some(batch) = &mut tab.batch {
                for target in &mut batch.targets {
                    if matches!(
                        target.state,
                        BatchTargetState::Pending
                            | BatchTargetState::Connecting
                            | BatchTargetState::Running
                    ) {
                        target.state = BatchTargetState::Stopped;
                    }
                }
            }
        }
        cx.notify();
    }

    /// 美化SQL: beautify the editor's SQL as one undoable edit (Ctrl+Z reverts it). Clicked again
    /// with the formatted text untouched, it restores the text as it was before formatting.
    pub(super) fn format_query(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        let Some(editor) = self.query_editors.get(index).cloned().flatten() else {
            // No editor yet (e.g. a view tab before its first render): format the text directly.
            if let Some(tab) = self.queries.get_mut(index) {
                tab.sql = sql::format(&tab.sql);
                tab.sql_revision += 1;
                tab.caret = tab.sql.len();
                tab.anchor = tab.caret;
            }
            self.sync_query_editor_text(index, cx);
            cx.notify();
            return;
        };
        let current = editor.read(cx).live_text(cx);
        let restore = self
            .queries
            .get(index)
            .and_then(|tab| tab.format_undo.clone())
            .filter(|(_, formatted)| *formatted == current)
            .map(|(original, _)| original);
        let (replacement, remember) = match restore {
            Some(original) => (original, None),
            None => {
                let formatted = sql::format(&current);
                (formatted.clone(), Some((current.clone(), formatted)))
            }
        };
        if replacement == current {
            return;
        }
        if let Some(tab) = self.queries.get_mut(index) {
            tab.format_undo = remember;
        }
        let end = replacement.len();
        editor.update(cx, |editor, cx| {
            editor.edit_lines(
                move |text, _selection| {
                    Some(line_edit::LineEdit {
                        range: 0..text.len(),
                        text: replacement,
                        selection: end..end,
                    })
                },
                window,
                cx,
            )
        });
        self.caret_visible = true;
        cx.notify();
    }

    /// Load (once) the columns of `table`, so the completion catalog can offer its columns with
    /// types and comments. Cached for the session by `(connection, database, table)`.
    pub(super) fn ensure_query_columns(
        &mut self,
        cx: &mut Context<'_, Self>,
        connection_index: usize,
        database: &str,
        table: &str,
    ) {
        let key = (connection_index, database.to_string(), table.to_string());
        if self.query_column_cache.borrow().contains_key(&key) {
            return;
        }
        let Some(node) = self.connections.get(connection_index) else {
            return;
        };
        let ConnectionStatus::Connected(connection) = &node.status else {
            return;
        };
        let connection = connection.clone();
        self.query_column_cache
            .borrow_mut()
            .insert(key.clone(), ColumnCacheEntry::Loading);
        let database = database.to_string();
        let table = table.to_string();
        let runtime = self.runtime.clone();
        let expected_connection = connection.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.columns(&database, &table).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let _ = this.update(cx, |view, cx| {
                // The connection may have disconnected or been removed while the column query
                // ran; drop the result rather than caching metadata under a reused index.
                let still_current =
                    view.connections
                        .get(connection_index)
                        .is_some_and(|node| match &node.status {
                            ConnectionStatus::Connected(current) => {
                                Arc::ptr_eq(current, &expected_connection)
                            }
                            _ => false,
                        });
                if !still_current {
                    view.query_column_cache.borrow_mut().remove(&key);
                    return;
                }
                view.query_column_cache.borrow_mut().insert(
                    key,
                    match result {
                        Ok(columns) => ColumnCacheEntry::Loaded(columns),
                        Err(_) => ColumnCacheEntry::Failed,
                    },
                );
                view.refresh_completion_catalog();
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------------
    // Saved queries: named SQL documents listed under the Queries main tab.
    // ------------------------------------------------------------------------------------------

    /// Save the active editor tab: overwrite its file in place when it is already bound to one,
    /// otherwise open the "save query" dialog pre-filled with its current name and save location.
    pub(super) fn begin_save_query(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        let Some(tab) = self.queries.get(index) else {
            return;
        };
        let name = tab.name.clone().unwrap_or_default();
        let saved_path = tab.saved_path.clone();
        let tab_connection = tab.connection_index;
        let group_id = tab.batch.as_ref().map(|batch| batch.group_id);
        let tab_database = tab.database.clone();
        let tab_schema = tab.schema.clone();

        // A tab already bound to a saved file overwrites it in place; only an unsaved tab (or one
        // whose file disappeared, e.g. it was renamed or deleted from the list) asks for a location.
        if let Some(path) = saved_path {
            if path.exists() {
                self.save_query_in_place(index, path, cx);
                return;
            }
            if let Some(tab) = self.queries.get_mut(index) {
                tab.saved_path = None;
            }
        }

        // A group query is filed under its group; it has no connection/database/schema location.
        let (connection_index, database, schema) = if group_id.is_some() {
            (None, String::new(), None)
        } else {
            let connection_index = tab_connection.or_else(|| self.default_query_connection(cx));
            let database = tab_database
                .or_else(|| connection_index.and_then(|i| self.default_query_database(i, cx)))
                .unwrap_or_default();
            // File the query under the schema its run target already selected, falling back to the
            // schema the tree/object pane currently points at for this database.
            let schema = tab_schema.or_else(|| {
                connection_index
                    .and_then(|index| self.default_query_schema(cx, index, Some(database.as_str())))
            });
            (connection_index, database, schema)
        };

        let theme = self.theme;
        let weak = cx.weak_entity();
        let change = weak.clone();
        let submit = weak.clone();
        let cancel = weak.clone();
        let initial_name = name.clone();
        let input = cx.new(move |cx| {
            TextInput::new(theme, initial_name.clone(), TextInputOptions::default(), cx)
                .on_change(Rc::new(move |text, _window, cx| {
                    let _ = change.update(cx, |app, cx| {
                        if let Some(dialog) = app.save_query_dialog.as_mut() {
                            dialog.name = text.to_string();
                            dialog.error = None;
                        }
                        cx.notify();
                    });
                }))
                .on_submit(Rc::new(move |_window, cx| {
                    let _ = submit.update(cx, |app, cx| app.submit_save_query(cx));
                }))
                .on_cancel(Rc::new(move |_window, cx| {
                    let _ = cancel.update(cx, |app, cx| app.cancel_save_query(cx));
                }))
        });
        input.update(cx, |input, cx| input.focus_state(window, cx));
        self.query_name_input = Some(input);

        if group_id.is_none() {
            self.ensure_save_dialog_combos(theme, cx);
        }

        self.save_query_dialog = Some(SaveQueryDialog {
            tab_index: index,
            name,
            connection_index,
            group_id,
            database,
            schema,
            error: None,
        });
        self.save_query_focus_pending = true;
        cx.notify();
    }

    /// Overwrite the `.sql` file an already-saved tab is bound to, without prompting. The file keeps
    /// its name and location even if the tab's run-target connection/database were changed since.
    pub(super) fn save_query_in_place(
        &mut self,
        tab_index: usize,
        path: std::path::PathBuf,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(sql) = self.queries.get(tab_index).map(|tab| tab.sql.clone()) else {
            return;
        };
        if let Some(dir) = path.parent()
            && let Err(error) = std::fs::create_dir_all(dir)
        {
            self.error_dialog = Some(error.to_string());
            cx.notify();
            return;
        }
        if let Err(error) = std::fs::write(&path, sql) {
            self.error_dialog = Some(error.to_string());
            cx.notify();
            return;
        }
        if let Some(tab) = self.queries.get_mut(tab_index) {
            tab.baseline = tab.sql.clone();
        }
        self.refresh_query_files(cx);
        if let Some(index) = self.query_files.iter().position(|file| file.path == path) {
            self.select_query_one(index);
            self.sync_query_tree_cursor(cx);
        }
        cx.notify();
    }

    /// Create the save dialog's connection and database pickers once.
    fn ensure_save_dialog_combos(&mut self, theme: Theme, cx: &mut Context<'_, Self>) {
        if self.save_connection_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(
                    theme,
                    Vec::new(),
                    String::new(),
                    SAVE_DIALOG_COMBO_WIDTH,
                    cx,
                )
                .on_select(Rc::new(move |value, _window, cx| {
                    let _ = weak.update(cx, |app, cx| app.save_connection_selected(value, cx));
                }))
                .full_width()
            });
            combo.update(cx, |combo, cx| {
                combo.set_icon("icons/connection.svg", theme.icon_connection, cx);
            });
            self.save_connection_combo = Some(combo);
        }
        if self.save_database_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(
                    theme,
                    Vec::new(),
                    String::new(),
                    SAVE_DIALOG_COMBO_WIDTH,
                    cx,
                )
                .on_select(Rc::new(move |value, _window, cx| {
                    let _ = weak.update(cx, |app, cx| app.save_database_selected(value, cx));
                }))
                .full_width()
            });
            combo.update(cx, |combo, cx| {
                combo.set_icon("icons/database.svg", theme.icon_database, cx);
            });
            self.save_database_combo = Some(combo);
        }
    }

    /// The connection picker's rows: every configured connection profile.
    fn save_connection_options(&self) -> Vec<ComboOption> {
        self.connections
            .iter()
            .enumerate()
            .map(|(index, node)| ComboOption::new(index.to_string(), node.profile.name.clone()))
            .collect()
    }

    /// The database picker's rows: the connection's live databases, falling back to the last list
    /// remembered for it so a database can be picked without opening the connection.
    fn save_database_options(&self, connection_index: usize) -> Vec<ComboOption> {
        let Some(node) = self.connections.get(connection_index) else {
            return Vec::new();
        };
        let names: Vec<String> = match &node.databases {
            Loadable::Loaded(databases) if !databases.is_empty() => databases
                .iter()
                .map(|database| database.name.clone())
                .collect(),
            _ => self
                .database_cache
                .get(&node.profile.id)
                .cloned()
                .unwrap_or_default(),
        };
        names.into_iter().map(ComboOption::plain).collect()
    }

    /// Remember a connection's database names (called when they load) so the save dialog can offer
    /// them without opening the connection.
    pub(super) fn remember_databases(&mut self, connection_index: usize) {
        let Some(node) = self.connections.get(connection_index) else {
            return;
        };
        let Loadable::Loaded(databases) = &node.databases else {
            return;
        };
        let names: Vec<String> = databases
            .iter()
            .map(|database| database.name.clone())
            .collect();
        let id = node.profile.id.clone();
        if self.database_cache.get(&id) == Some(&names) {
            return;
        }
        self.database_cache.insert(id, names);
        let _ = self.config.save_database_cache(&self.database_cache);
    }

    pub(super) fn sync_save_dialog_combos(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.save_query_dialog.as_ref() else {
            return;
        };
        // A group query's dialog shows its group instead of the connection/database pickers.
        if dialog.group_id.is_some() {
            return;
        }
        let connection_index = dialog.connection_index;
        let database = dialog.database.clone();
        let connection_options = self.save_connection_options();
        let connection_selected = connection_index
            .map(|index| index.to_string())
            .unwrap_or_default();
        let database_options = connection_index
            .map(|index| self.save_database_options(index))
            .unwrap_or_default();
        let connection_placeholder = t!("info.connection").to_string();
        let database_placeholder = t!("query.schema").to_string();
        if let Some(combo) = self.save_connection_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(connection_options, cx);
                combo.set_placeholder(connection_placeholder, cx);
                combo.set_selected(connection_selected, cx);
            });
        }
        if let Some(combo) = self.save_database_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(database_options, cx);
                combo.set_placeholder(database_placeholder, cx);
                combo.set_enabled(connection_index.is_some(), cx);
                combo.set_selected(database, cx);
            });
        }
    }

    /// The user picked a connection: keep the database when it still exists, else reset it to the
    /// connection's configured database when that is among the choices.
    pub(super) fn save_connection_selected(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Ok(connection_index) = value.parse::<usize>() else {
            return;
        };
        let options = self.save_database_options(connection_index);
        let default = self
            .connections
            .get(connection_index)
            .and_then(|node| node.profile.database.clone())
            .filter(|database| options.iter().any(|option| &option.value == database));
        if let Some(dialog) = self.save_query_dialog.as_mut() {
            let keep = options.iter().any(|option| option.value == dialog.database);
            dialog.connection_index = Some(connection_index);
            if !keep {
                dialog.database = default.unwrap_or_default();
                // The schema belonged to the previous database.
                dialog.schema = None;
            }
            dialog.error = None;
        }
        cx.notify();
    }

    pub(super) fn save_database_selected(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.save_query_dialog.as_mut() {
            if dialog.database != value {
                dialog.schema = None;
            }
            dialog.database = value.to_string();
            dialog.error = None;
        }
        cx.notify();
    }

    pub(super) fn cancel_save_query(&mut self, cx: &mut Context<'_, Self>) {
        self.save_query_dialog = None;
        self.query_name_input = None;
        cx.notify();
    }

    pub(super) fn submit_save_query(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.save_query_dialog.as_ref() else {
            return;
        };
        let name = dialog.name.trim().to_string();
        let tab_index = dialog.tab_index;
        let connection_index = dialog.connection_index;
        let database = dialog.database.clone();
        let schema = dialog.schema.clone();

        if name.is_empty() {
            self.save_query_error(t!("query.name_required").to_string(), cx);
            return;
        }
        if let Some(group_id) = dialog.group_id {
            let Some(sql) = self.queries.get(tab_index).map(|tab| tab.sql.clone()) else {
                return;
            };
            let query = SavedQuery {
                name: name.clone(),
                sql,
                connection_id: String::new(),
                group_id: Some(group_id),
                database: String::new(),
                schema: None,
            };
            let saved_path = match self.config.save_query_file(&query) {
                Ok(path) => path,
                Err(error) => {
                    self.save_query_error(error.to_string(), cx);
                    return;
                }
            };
            self.refresh_query_files(cx);
            if let Some(index) = self
                .query_files
                .iter()
                .position(|file| file.path == saved_path)
            {
                self.select_query_one(index);
                self.sync_query_tree_cursor(cx);
            }
            if let Some(tab) = self.queries.get_mut(tab_index) {
                tab.name = Some(name);
                tab.saved_path = Some(saved_path);
                tab.baseline = tab.sql.clone();
            }
            self.save_query_dialog = None;
            self.query_name_input = None;
            self.main_tab = MainTab::Queries;
            cx.notify();
            return;
        }
        let Some(connection_id) = connection_index
            .and_then(|index| self.connections.get(index))
            .map(|node| node.profile.id.clone())
        else {
            self.save_query_error(t!("query.no_location").to_string(), cx);
            return;
        };
        // A saved query always belongs to a database, so the location is not complete without one.
        if database.is_empty() {
            self.save_query_error(t!("query.no_database").to_string(), cx);
            return;
        }
        let Some(sql) = self.queries.get(tab_index).map(|tab| tab.sql.clone()) else {
            return;
        };

        let query = SavedQuery {
            name: name.clone(),
            sql,
            connection_id,
            group_id: None,
            database: database.clone(),
            schema: schema.clone(),
        };
        let saved_path = match self.config.save_query_file(&query) {
            Ok(path) => path,
            Err(error) => {
                self.save_query_error(error.to_string(), cx);
                return;
            }
        };
        self.refresh_query_files(cx);
        if let Some(index) = self
            .query_files
            .iter()
            .position(|file| file.path == saved_path)
        {
            self.select_query_one(index);
            self.sync_query_tree_cursor(cx);
        }

        if let Some(tab) = self.queries.get_mut(tab_index) {
            tab.name = Some(name);
            // Bind the tab to the file it was just written to, so the next Save overwrites this
            // exact file instead of re-asking for a name and location.
            tab.saved_path = Some(saved_path);
            // Keep the editor bound to the location it was filed under, so a later save does not
            // duplicate it under the tab's previous connection.
            tab.connection_index = connection_index;
            tab.database = (!database.is_empty()).then(|| database.clone());
            tab.schema = schema.clone();
            tab.baseline = tab.sql.clone();
        }
        if let Some(connection_index) = connection_index
            && !matches!(
                self.connections
                    .get(connection_index)
                    .map(|node| &node.status),
                Some(ConnectionStatus::Connected(_))
            )
        {
            self.connect_interactive(connection_index, cx);
        }
        self.save_query_dialog = None;
        self.query_name_input = None;
        self.main_tab = MainTab::Queries;
        cx.notify();
    }

    fn save_query_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.save_query_dialog.as_mut() {
            dialog.error = Some(message);
        }
        cx.notify();
    }

    /// The display name of the connection a saved query belongs to (falls back to the stored id
    /// when the connection no longer exists).
    pub(super) fn query_connection_name(&self, connection_id: &str) -> String {
        self.connections
            .iter()
            .find(|node| node.profile.id == connection_id)
            .map(|node| node.profile.name.clone())
            .unwrap_or_else(|| connection_id.to_string())
    }

    /// Rescan the query directory tree for `.sql` files.
    pub(super) fn refresh_query_files(&mut self, cx: &mut Context<'_, Self>) {
        self.query_files = scan_query_files(&self.config);
        self.prune_query_selection();
        self.clamp_query_selection();
        cx.notify();
    }

    /// Explicit 刷新 of the query list: rescan and confirm the click with a toast.
    pub(super) fn refresh_query_files_feedback(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_query_files(cx);
        self.refresh_toast(ToastKind::Success, t!("grid.refreshed").to_string(), cx);
    }

    /// Drop selected keys whose file no longer exists (e.g. after a rescan).
    fn prune_query_selection(&mut self) {
        let keys: std::collections::HashSet<String> =
            self.query_files.iter().map(query_file_key).collect();
        self.query_selection.retain(|key| keys.contains(key));
    }

    fn clamp_query_selection(&mut self) {
        if let Some(index) = self.saved_query_selected
            && index >= self.query_files.len()
        {
            self.saved_query_selected = None;
            self.query_selection.clear();
        }
    }

    /// The visible query entries' selection keys, in the list's current (sorted) order.
    fn query_visible_keys(&self, cx: &App) -> Vec<String> {
        self.sorted_visible_query_files(cx, &self.object_search_text(VIEW_PAGE_QUERIES))
            .into_iter()
            .filter_map(|index| self.query_files.get(index))
            .map(query_file_key)
            .collect()
    }

    /// Keep the single-selection mirror (`saved_query_selected`) in step with the multi-selection.
    pub(super) fn sync_query_selected(&mut self) {
        self.saved_query_selected = self.query_selection.single().and_then(|key| {
            self.query_files
                .iter()
                .position(|file| query_file_key(file) == key)
        });
    }

    /// Move the connection tree's cursor onto the saved query the list has selected.
    ///
    /// A query leaf paints selected when it is either the tree's own cursor or part of
    /// `query_selection`. Leaving the cursor on the row the user clicked in the tree while the
    /// list selects another file painted **two** rows as selected (the same problem backups had).
    pub(super) fn sync_query_tree_cursor(&mut self, cx: &mut Context<'_, Self>) {
        let index = self.saved_query_selected.or_else(|| {
            self.query_selection.items().iter().find_map(|key| {
                self.query_files
                    .iter()
                    .position(|file| &query_file_key(file) == key)
            })
        });
        let Some(index) = index else {
            return;
        };
        let Some(file) = self.query_files.get(index) else {
            return;
        };
        let Some(connection_index) = self
            .connections
            .iter()
            .position(|node| node.profile.id == file.connection_id)
        else {
            return;
        };
        let Some(database_index) = self.database_index_by_name(connection_index, &file.database)
        else {
            return;
        };
        let id = format!("qry-{connection_index}-{database_index}-{index}");
        let pane = self.tree_pane.clone();
        pane.update(cx, |pane, cx| {
            if pane.selected.as_deref() != Some(id.as_str()) {
                pane.selected = Some(id);
                pane.selected_table = None;
                cx.notify();
            }
        });
    }

    /// Replace the query selection with one file (used by right-click and programmatic selects).
    pub(super) fn select_query_one(&mut self, index: usize) {
        if let Some(file) = self.query_files.get(index) {
            self.query_selection.select_one(query_file_key(file));
        }
        self.saved_query_selected = Some(index);
    }

    /// Apply one query row hit (click) under the click's modifier mode.
    pub(super) fn hit_query(
        &mut self,
        key: &str,
        _click_count: usize,
        modifiers: Modifiers,
        cx: &mut Context<'_, Self>,
    ) {
        if self.query_rename.is_some() {
            return;
        }
        let visible = self.query_visible_keys(cx);
        if modifiers.shift {
            self.query_selection.extend_to(&visible, key);
        } else {
            self.query_selection
                .hit(&visible, key, selection_mode(modifiers));
        }
        self.sync_query_selected();
        self.sync_query_tree_cursor(cx);
        cx.notify();
    }

    /// The scope the Queries tab is filtered to, taken from the connection tree's selection:
    /// `(connection_id, database, schema)`, where `schema` is `Some` when a schema's Queries
    /// category is selected. Like backups, queries only resolve when the connection is open and
    /// the database is opened.
    pub(super) fn query_scope(&self, cx: &App) -> Option<(String, String, Option<String>)> {
        let selected = self.tree_pane.read(cx).selected.clone()?;
        let (connection_index, database_index, schema) = parse_tree_scope(&selected)?;
        let node = self.connections.get(connection_index)?;
        if !matches!(node.status, ConnectionStatus::Connected(_)) {
            return None;
        }
        let Loadable::Loaded(databases) = &node.databases else {
            return None;
        };
        let database = databases.get(database_index)?;
        if !database.opened {
            return None;
        }
        Some((node.profile.id.clone(), database.name.clone(), schema))
    }

    /// Whether the Queries list has a scope to draw for the tree's current selection: a database
    /// scope, a selected group, or a connection whose parent group owns saved queries. A group has
    /// no connection/database scope of its own, so the list must not be hidden by `query_scope`
    /// alone.
    pub(super) fn query_list_active(&self, cx: &App) -> bool {
        self.query_scope(cx).is_some()
            || self.single_selected_group(cx).is_some()
            || self.selected_connection_group(cx).is_some()
    }

    /// The parent group of the connection row selected in the tree, if any. Used to show a group's
    /// saved queries when one of its connections (rather than the group row) is selected.
    fn selected_connection_group(&self, cx: &App) -> Option<u64> {
        let selected = self.tree_pane.read(cx).selected.clone()?;
        let index = selected.strip_prefix("conn-")?.parse::<usize>().ok()?;
        let connection_id = self.connections.get(index)?.profile.id.clone();
        groups::group_of_connection(&self.tree_layout, &connection_id)
    }

    /// Indices into `query_files` that belong to the current scope, in list order. A schema scope
    /// also shows database-level queries (saved without a schema), which belong to every schema.
    /// A selected group shows the queries saved for that group; a member connection shows its
    /// group's queries when no database scope is active.
    pub(super) fn visible_query_files(&self, cx: &App) -> Vec<usize> {
        if let Some(group_id) = self.single_selected_group(cx) {
            return self
                .query_files
                .iter()
                .enumerate()
                .filter(|(_, file)| file.group_id == Some(group_id))
                .map(|(index, _)| index)
                .collect();
        }
        if let Some((connection_id, database, schema)) = self.query_scope(cx) {
            return self
                .query_files
                .iter()
                .enumerate()
                .filter(|(_, file)| {
                    file.connection_id == connection_id
                        && file.database == database
                        && query_in_scope(file, schema.as_deref())
                })
                .map(|(index, _)| index)
                .collect();
        }
        let Some(group_id) = self.selected_connection_group(cx) else {
            return Vec::new();
        };
        self.query_files
            .iter()
            .enumerate()
            .filter(|(_, file)| file.group_id == Some(group_id))
            .map(|(index, _)| index)
            .collect()
    }

    /// The in-scope query files filtered by `search`, ordered by the Queries 详细列表's current
    /// sort. Returns indices into `query_files`.
    pub(super) fn sorted_visible_query_files(&self, cx: &App, search: &str) -> Vec<usize> {
        let needle = search.trim().to_lowercase();
        let mut indices: Vec<usize> = self
            .visible_query_files(cx)
            .into_iter()
            .filter(|index| {
                needle.is_empty()
                    || self.query_files[*index]
                        .name
                        .to_lowercase()
                        .contains(&needle)
            })
            .collect();
        let sort = self.query_sort;
        indices.sort_by(|&a, &b| {
            let left = &self.query_files[a];
            let right = &self.query_files[b];
            let ordering = match sort.column {
                QuerySortColumn::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                QuerySortColumn::Modified => left.modified.cmp(&right.modified),
                QuerySortColumn::Size => left.size.cmp(&right.size),
            };
            let ordering = if sort.descending {
                ordering.reverse()
            } else {
                ordering
            };
            ordering.then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });
        indices
    }

    /// Sort the Queries 详细列表 by `column`, flipping the direction when it is already active.
    pub(super) fn toggle_query_sort(
        &mut self,
        column: QuerySortColumn,
        cx: &mut Context<'_, Self>,
    ) {
        if self.query_sort.column == column {
            self.query_sort.descending = !self.query_sort.descending;
        } else {
            self.query_sort.column = column;
            self.query_sort.descending = false;
        }
        cx.notify();
    }

    /// Open a saved query file in a new editor tab (or activate the tab that already shows it).
    pub(super) fn open_saved_query(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(file) = self.query_files.get(index) else {
            return;
        };
        let connection_id = file.connection_id.clone();
        let database = file.database.clone();
        let name = file.name.clone();
        let saved_path = file.path.clone();
        let schema = file.schema.clone();
        let Ok(sql) = std::fs::read_to_string(&file.path) else {
            self.error_dialog = Some(t!("query.read_failed", name = name).to_string());
            cx.notify();
            return;
        };
        if let Some(group_id) = file.group_id {
            let existing = self.queries.iter().position(|tab| {
                tab.batch
                    .as_ref()
                    .is_some_and(|batch| batch.group_id == group_id)
                    && tab.name.as_deref() == Some(name.as_str())
            });
            if let Some(existing) = existing {
                self.activate_query(existing, cx);
                return;
            }
            self.open_new_query_for_group(group_id, cx);
            if let Some(active) = self.active_query
                && let Some(tab) = self.queries.get_mut(active)
            {
                tab.sql = sql;
                tab.sql_revision += 1;
                tab.baseline = tab.sql.clone();
                tab.name = Some(name);
                tab.saved_path = Some(saved_path);
                tab.caret = tab.sql.len();
                tab.anchor = tab.caret;
            }
            if let Some(active) = self.active_query {
                self.sync_query_editor_text(active, cx);
            }
            cx.notify();
            return;
        }
        let connection_index = self
            .connections
            .iter()
            .position(|node| node.profile.id == connection_id);
        let database_option = (!database.is_empty()).then_some(database);

        let existing = self.queries.iter().position(|tab| {
            tab.name.as_deref() == Some(name.as_str())
                && tab.connection_index == connection_index
                && tab.database.as_deref() == database_option.as_deref()
                && tab.schema == schema
        });
        if let Some(existing) = existing {
            self.activate_query(existing, cx);
            return;
        }

        self.open_query_with(connection_index, database_option, schema, cx);
        if let Some(active) = self.active_query
            && let Some(tab) = self.queries.get_mut(active)
        {
            tab.sql = sql;
            tab.sql_revision += 1;
            tab.baseline = tab.sql.clone();
            tab.name = Some(name);
            tab.saved_path = Some(saved_path);
            tab.caret = tab.sql.len();
            tab.anchor = tab.caret;
        }
        if let Some(active) = self.active_query {
            self.sync_query_editor_text(active, cx);
        }
        if let Some(connection_index) = connection_index
            && !matches!(
                self.connections
                    .get(connection_index)
                    .map(|node| &node.status),
                Some(ConnectionStatus::Connected(_))
            )
        {
            self.connect_interactive(connection_index, cx);
        }
        cx.notify();
    }

    /// Select every visible saved query (Ctrl+A), keeping the single-selection mirror in step.
    pub(super) fn select_all_queries(&mut self, cx: &mut Context<'_, Self>) {
        let visible = self.query_visible_keys(cx);
        self.query_selection.select_all(&visible);
        self.sync_query_selected();
        self.sync_query_tree_cursor(cx);
        cx.notify();
    }

    /// Ask for confirmation before deleting a query file.
    pub(super) fn confirm_delete_saved_query(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.query_files.len() {
            return;
        }
        self.delete_confirm = Some(DeleteConfirm::SavedQuery { index });
        cx.notify();
    }

    /// The indices of the selected saved queries that belong to the current scope. A scope change
    /// can leave stale keys in the selection, so the toolbar and delete always re-filter.
    pub(super) fn selected_query_indices(&self, cx: &App) -> Vec<usize> {
        let in_scope: std::collections::HashSet<usize> =
            self.visible_query_files(cx).into_iter().collect();
        self.query_selection
            .items()
            .into_iter()
            .filter_map(|key| {
                self.query_files
                    .iter()
                    .position(|file| query_file_key(file) == key)
            })
            .filter(|index| in_scope.contains(index))
            .collect()
    }

    /// Ask for confirmation before deleting every selected query (the list's multi-selection).
    /// A lone selection keeps the specific "delete this query" wording.
    pub(super) fn confirm_delete_selected_queries(&mut self, cx: &mut Context<'_, Self>) {
        let indices = self.selected_query_indices(cx);
        if indices.is_empty() {
            return;
        }
        self.delete_confirm = if indices.len() == 1 {
            Some(DeleteConfirm::SavedQuery { index: indices[0] })
        } else {
            Some(DeleteConfirm::SavedQueries { indices })
        };
        cx.notify();
    }

    /// Delete several saved query files at once.
    pub(super) fn delete_saved_queries(&mut self, indices: Vec<usize>, cx: &mut Context<'_, Self>) {
        let mut indices = indices;
        indices.sort_unstable();
        indices.dedup();
        // Remove from the end so the earlier indices stay valid.
        for index in indices.into_iter().rev() {
            let Some(file) = self.query_files.get(index) else {
                continue;
            };
            let query = SavedQuery {
                name: file.name.clone(),
                sql: String::new(),
                connection_id: file.connection_id.clone(),
                group_id: file.group_id,
                database: file.database.clone(),
                schema: file.schema.clone(),
            };
            if let Err(error) = self.config.delete_query_file(&query) {
                self.error_dialog = Some(error.to_string());
            }
        }
        self.saved_query_selected = None;
        self.query_selection.clear();
        self.refresh_query_files(cx);
    }

    pub(super) fn delete_saved_query(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(file) = self.query_files.get(index) else {
            return;
        };
        let query = SavedQuery {
            name: file.name.clone(),
            sql: String::new(),
            connection_id: file.connection_id.clone(),
            group_id: file.group_id,
            database: file.database.clone(),
            schema: file.schema.clone(),
        };
        if let Err(error) = self.config.delete_query_file(&query) {
            self.error_dialog = Some(error.to_string());
        }
        self.saved_query_selected = None;
        self.query_selection.clear();
        self.refresh_query_files(cx);
    }

    /// Copy a query file into the app's query clipboard, so Ctrl+V can drop it into any database.
    pub(super) fn copy_query_file(&mut self, index: usize) {
        let Some(file) = self.query_files.get(index) else {
            return;
        };
        self.query_clipboard = Some(QueryClipboard {
            name: file.name.clone(),
            path: file.path.clone(),
        });
    }

    /// Paste the copied query file into the current scope: a group's folder when a group is
    /// selected, otherwise the open database's folder.
    pub(super) fn paste_query_file(&mut self, cx: &mut Context<'_, Self>) {
        let Some(clipboard) = self.query_clipboard.clone() else {
            return;
        };
        let (group_id, connection_id, database, schema) =
            if let Some(group_id) = self.single_selected_group(cx) {
                (Some(group_id), String::new(), String::new(), None)
            } else if let Some((connection_id, database, schema)) = self.query_scope(cx) {
                (None, connection_id, database, schema)
            } else if let Some(group_id) = self.selected_connection_group(cx) {
                (Some(group_id), String::new(), String::new(), None)
            } else {
                return;
            };
        let path_of = |name: &str| match group_id {
            Some(group_id) => self.config.group_query_file_path(group_id, name),
            None => self
                .config
                .query_file_path(&connection_id, &database, schema.as_deref(), name),
        };
        let suffix = t!("backup.copy_suffix").to_string();
        let mut name = clipboard.name.clone();
        let mut dest = path_of(&name);
        if dest.exists() {
            let copy = format!("{name} - {suffix}");
            name = copy.clone();
            dest = path_of(&name);
            let mut number = 2u64;
            while dest.exists() {
                name = format!("{copy} ({number})");
                dest = path_of(&name);
                number += 1;
            }
        }
        match std::fs::copy(&clipboard.path, &dest) {
            Ok(_) => {
                self.refresh_query_files(cx);
                if let Some(index) = self.query_files.iter().position(|file| file.path == dest) {
                    self.select_query_one(index);
                    self.sync_query_tree_cursor(cx);
                }
            }
            Err(error) => self.error_dialog = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Start the in-place "rename query" editor on the selected file's row.
    pub(super) fn begin_rename_query(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.query_rename.is_some() {
            return;
        }
        let Some(file) = self.query_files.get(index) else {
            return;
        };
        let old_name = file.name.clone();
        self.select_query_one(index);
        let theme = self.theme;
        let weak = cx.weak_entity();
        let change = weak.clone();
        let submit = weak.clone();
        let cancel = weak.clone();
        let initial = old_name.clone();
        let input = cx.new(move |cx| {
            TextInput::new(
                theme,
                initial,
                TextInputOptions {
                    bare: true,
                    text_size: Some(12.0),
                    // 20px, matching the list row so the framed editor never outgrows it.
                    size: Some(gpui_kit::component::Size::XSmall),
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change.update(cx, |app, cx| {
                    if let Some(edit) = app.query_rename.as_mut() {
                        edit.new_name = text.to_string();
                    }
                    cx.notify();
                });
            }))
            .on_submit(Rc::new(move |window, cx| {
                let _ = submit.update(cx, |app, cx| {
                    let focus = app.query_list_focus.clone();
                    app.submit_query_rename(cx);
                    window.focus(&focus, cx);
                });
            }))
            .on_cancel(Rc::new(move |window, cx| {
                let _ = cancel.update(cx, |app, cx| {
                    let focus = app.query_list_focus.clone();
                    app.query_rename = None;
                    app.query_rename_blur = None;
                    window.focus(&focus, cx);
                    cx.notify();
                });
            }))
        });
        let focus = input.read(cx).focus_handle();
        self.query_rename = Some(QueryRenameEdit {
            index,
            old_name: old_name.clone(),
            new_name: old_name,
            input,
        });
        self.query_rename_blur = Some(cx.on_blur(&focus, window, |app, _window, cx| {
            if app.query_rename.is_some() {
                app.submit_query_rename(cx);
            }
        }));
        self.query_rename_focus_pending = true;
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Commit the in-place rename; a taken name is rejected with an error dialog.
    pub(super) fn submit_query_rename(&mut self, cx: &mut Context<'_, Self>) {
        let Some(edit) = self.query_rename.take() else {
            return;
        };
        self.query_rename_blur = None;
        let new_name = edit.new_name.trim().to_string();
        if new_name.is_empty() || new_name == edit.old_name {
            cx.notify();
            return;
        }
        let Some(file) = self.query_files.get(edit.index) else {
            cx.notify();
            return;
        };
        let old_path = file.path.clone();
        let connection_id = file.connection_id.clone();
        let group_id = file.group_id;
        let database = file.database.clone();
        let schema = file.schema.clone();
        let new_path = if let Some(group_id) = group_id {
            self.config.group_query_file_path(group_id, &new_name)
        } else {
            self.config
                .query_file_path(&connection_id, &database, schema.as_deref(), &new_name)
        };
        if new_path.exists() {
            self.error_dialog = Some(t!("query.rename_exists", name = new_name).to_string());
            cx.notify();
            return;
        }
        match std::fs::rename(&old_path, &new_path) {
            Ok(()) => {
                self.refresh_query_files(cx);
                if let Some(index) = self
                    .query_files
                    .iter()
                    .position(|file| file.path == new_path)
                {
                    self.select_query_one(index);
                    self.sync_query_tree_cursor(cx);
                }
            }
            Err(error) => self.error_dialog = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Reveal a query file in the OS file manager.
    pub(super) fn reveal_query(&mut self, index: usize) {
        if let Some(file) = self.query_files.get(index) {
            reveal_in_file_manager(&file.path);
        }
    }

    /// Reveal the current scope's saved-query folder in the OS file manager.
    pub(super) fn reveal_query_folder(&mut self, cx: &mut Context<'_, Self>) {
        let dir = if let Some(group_id) = self.single_selected_group(cx) {
            self.config.group_queries_dir().join(group_id.to_string())
        } else if let Some((connection_id, database, schema)) = self.query_scope(cx) {
            self.config
                .query_file_path(&connection_id, &database, schema.as_deref(), "")
                .parent()
                .map(|parent| parent.to_path_buf())
                .unwrap_or_else(|| self.config.queries_dir())
        } else if let Some(group_id) = self.selected_connection_group(cx) {
            self.config.group_queries_dir().join(group_id.to_string())
        } else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        reveal_in_file_manager(&dir);
        cx.notify();
    }

    /// Open the object-info pane for a query file.
    pub(super) fn open_query_info(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.select_query_one(index);
        self.sync_query_tree_cursor(cx);
        self.set_info_open(true, cx);
        cx.notify();
    }

    /// Refresh the query file list from disk (also called from the row context menu).
    pub(super) fn refresh_selected_query(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_query_files_feedback(cx);
    }
}

/// Whether a saved query is part of a scope's list. A schema scope also shows database-level
/// queries (no schema), which belong to the database and therefore to every schema.
fn query_in_scope(file: &QueryFileInfo, schema: Option<&str>) -> bool {
    match schema {
        Some(scope) => file.schema.is_none() || file.schema.as_deref() == Some(scope),
        None => file.schema.is_none(),
    }
}

/// Split a group-query script with the target connection's own scanner. MySQL/MariaDB uses the
/// app's scanner (it understands `DELIMITER` and routine bodies); every other engine uses its
/// driver's splitter. This is deliberately per target: a group may mix engines.
fn group_query_statements(
    source: &str,
    connection: &Arc<dyn Connection>,
    dialect: dbear_core::DriverDialect,
) -> Vec<String> {
    if dialect == dbear_core::DriverDialect::Mysql {
        let prepared = sql_lex::prepare_for_server(source, true);
        sql_lex::split_script(&prepared, true)
            .into_iter()
            .map(|range| prepared[range].trim().to_string())
            .filter(|statement| sql_lex::has_code(statement, true))
            .collect()
    } else {
        connection.split_statements(&sql_lex::prepare_for_server(source, false))
    }
}

/// Split a script for the safety pre-check when no open connection scanner is available (a group
/// target that is not connected yet): MySQL uses the app scanner, SQL Server cuts `GO` batch lines
/// first, and the other engines use the shared splitter. Connected paths use the driver's own
/// `split_statements`.
fn safety_split_fallback(source: &str, dialect: dbear_core::DriverDialect) -> Vec<String> {
    match dialect {
        DriverDialect::Mysql => {
            let prepared = sql_lex::prepare_for_server(source, true);
            sql_lex::split_script(&prepared, true)
                .into_iter()
                .map(|range| prepared[range].trim().to_string())
                .filter(|statement| sql_lex::has_code(statement, true))
                .collect()
        }
        DriverDialect::SqlServer => {
            let prepared = sql_lex::prepare_for_server(source, false);
            let mut statements = Vec::new();
            let mut batch = String::new();
            for line in prepared.lines() {
                let trimmed = line.trim();
                let upper = trimmed.to_ascii_uppercase();
                let is_go = upper == "GO"
                    || upper
                        .strip_prefix("GO ")
                        .or_else(|| upper.strip_prefix("GO\t"))
                        .is_some_and(|rest| {
                            let rest = rest.split("--").next().unwrap_or("").trim();
                            rest.is_empty()
                                || rest.chars().all(|character| character.is_ascii_digit())
                        });
                if is_go {
                    statements.extend(dbear_core::split::split_statements(&batch));
                    batch.clear();
                } else {
                    batch.push_str(line);
                    batch.push('\n');
                }
            }
            if !batch.trim().is_empty() {
                statements.extend(dbear_core::split::split_statements(&batch));
            }
            statements
        }
        _ => dbear_core::split::split_statements(&sql_lex::prepare_for_server(source, false)),
    }
}

/// The parameter tokens of a query script under each supplied dialect, merged in script order
/// (one row per name: `name`, token as written). A group tab passes one dialect per live target
/// because `#` starts a comment only on MySQL, so the same text can hide a `:name` under one
/// target's lexer and expose one under another's; a single tab passes its connection's dialect.
fn parameter_rows(script: &str, dialects: &[dbear_core::DriverDialect]) -> Vec<(String, String)> {
    let mut found: Vec<(usize, String, std::ops::Range<usize>)> = Vec::new();
    for &dialect in dialects {
        for parameter in sql_lex::parameters(script, dialect == dbear_core::DriverDialect::Mysql) {
            found.push((parameter.range.start, parameter.name, parameter.range));
        }
    }
    found.sort_by_key(|(start, _, _)| *start);
    let mut seen: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for (_, name, range) in found {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        rows.push((name, script[range].to_string()));
    }
    rows
}

/// Bind a group query's parameter values with one target's own dialect: a group may mix
/// engines, so the same script becomes a different literal per target (MySQL backslash
/// escaping vs PostgreSQL `E'...'`). No values leaves the script as typed.
fn bind_group_query_script(
    original: &str,
    dialect: dbear_core::DriverDialect,
    values: Option<&BTreeMap<String, String>>,
) -> String {
    match values {
        Some(values) if !values.is_empty() => sql_lex::bind_parameters(
            original,
            dialect == dbear_core::DriverDialect::Mysql,
            values,
            dialect,
        ),
        _ => original.to_string(),
    }
}

/// The width of the save dialog's connection and database pickers.
const SAVE_DIALOG_COMBO_WIDTH: f32 = 380.0;

/// Scan the config dir's `queries/` tree for `.sql` files, sorted by name. A query is filed under
/// `<connection>/<database>/` or, when it was saved with a schema selected,
/// `<connection>/<database>/<schema>/`; a group query lives under `_groups/<group_id>/`.
pub(super) fn scan_query_files(config: &ConfigStore) -> Vec<QueryFileInfo> {
    let root = config.queries_dir();
    let mut files = Vec::new();
    let Ok(connections) = std::fs::read_dir(&root) else {
        return files;
    };
    for connection in connections.flatten() {
        if !is_dir(&connection) {
            continue;
        }
        let connection_id = connection.file_name().to_string_lossy().into_owned();
        // Group queries live under `_groups/<group_id>/<name>.sql`, not under a connection's
        // `<database>/[schema]/` folders.
        if connection_id == "_groups" {
            let Ok(groups) = std::fs::read_dir(connection.path()) else {
                continue;
            };
            for group in groups.flatten() {
                if !is_dir(&group) {
                    continue;
                }
                let Ok(group_id) = group.file_name().to_string_lossy().parse::<u64>() else {
                    continue;
                };
                scan_query_dir(&group.path(), "", "", None, Some(group_id), &mut files);
            }
            continue;
        }
        let Ok(databases) = std::fs::read_dir(connection.path()) else {
            continue;
        };
        for database in databases.flatten() {
            if !is_dir(&database) {
                continue;
            }
            let database_name = database.file_name().to_string_lossy().into_owned();
            // Database-level queries live directly in the database folder.
            scan_query_dir(
                &database.path(),
                &connection_id,
                &database_name,
                None,
                None,
                &mut files,
            );
            // Each subdirectory is a schema folder holding that schema's queries.
            let Ok(schema_dirs) = std::fs::read_dir(database.path()) else {
                continue;
            };
            for entry in schema_dirs.flatten() {
                if !is_dir(&entry) {
                    continue;
                }
                let schema = entry.file_name().to_string_lossy().into_owned();
                scan_query_dir(
                    &entry.path(),
                    &connection_id,
                    &database_name,
                    Some(&schema),
                    None,
                    &mut files,
                );
            }
        }
    }
    files.sort_by_key(|file| file.name.to_lowercase());
    files
}

/// Whether a directory entry is itself a directory.
fn is_dir(entry: &std::fs::DirEntry) -> bool {
    entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
}

/// Collect the `.sql` files directly inside one query folder (a database folder, a schema folder,
/// or a group's folder).
fn scan_query_dir(
    dir: &std::path::Path,
    connection_id: &str,
    database: &str,
    schema: Option<&str>,
    group_id: Option<u64>,
    files: &mut Vec<QueryFileInfo>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("sql") {
            continue;
        }
        let metadata = entry.metadata().ok();
        files.push(QueryFileInfo {
            name: path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default(),
            connection_id: connection_id.to_string(),
            group_id,
            database: database.to_string(),
            schema: schema.map(str::to_string),
            size: metadata.as_ref().map(|meta| meta.len()).unwrap_or(0),
            created: metadata.as_ref().and_then(|meta| meta.created().ok()),
            modified: metadata.and_then(|meta| meta.modified().ok()),
            path,
        });
    }
}

/// The selection key of a saved-query row: its file path, unique across scopes.
pub(super) fn query_file_key(file: &QueryFileInfo) -> String {
    format!("q:{}", file.path.display())
}

impl AppView {
    /// The open tabs in tab-bar order (queries, table / view grids, designers). Query result
    /// grids belong to their query tab and are not separate tabs.
    fn tab_order(&self, cx: &App) -> Vec<TabTarget> {
        self.ordered_tabs(cx)
    }

    /// The open tabs (queries, table / view grids, designers) in the order they were opened, as
    /// the tab bar shows them. Query result grids belong to their query tab and are not tabs.
    pub(super) fn ordered_tabs(&self, cx: &App) -> Vec<TabTarget> {
        let mut present: Vec<(TabKey, TabTarget)> = self
            .queries
            .iter()
            .enumerate()
            .map(|(index, tab)| (TabKey::Query(tab.id), TabTarget::Query(index)))
            .collect();
        present.extend(self.grids.iter().enumerate().filter_map(|(index, grid)| {
            let state = &grid.read(cx).state;
            state
                .sql
                .is_none()
                .then_some((TabKey::Grid(state.id), TabTarget::Grid(index)))
        }));
        present.extend(
            self.designs.iter().enumerate().map(|(index, design)| {
                (TabKey::Design(design.read(cx).id), TabTarget::Design(index))
            }),
        );
        let mut targets: std::collections::HashMap<TabKey, TabTarget> =
            std::collections::HashMap::with_capacity(present.len());
        for (key, target) in &present {
            targets.insert(*key, *target);
        }
        let mut sequence = self.tab_sequence.borrow_mut();
        sequence.retain(|key| targets.contains_key(key));
        let mut in_sequence: std::collections::HashSet<TabKey> = sequence.iter().copied().collect();
        for (key, _) in &present {
            if in_sequence.insert(*key) {
                sequence.push(*key);
            }
        }
        sequence
            .iter()
            .filter_map(|key| targets.get(key).copied())
            .collect()
    }

    /// The tab shown now, or `None` for the Objects pane.
    pub(super) fn current_tab(&self, cx: &App) -> Option<TabTarget> {
        if let Some(index) = self.active_query {
            return Some(TabTarget::Query(index));
        }
        if let Some(index) = self.active_design {
            return Some(TabTarget::Design(index));
        }
        self.active_grid
            .filter(|&index| {
                self.grids
                    .get(index)
                    .is_some_and(|grid| grid.read(cx).state.sql.is_none())
            })
            .map(TabTarget::Grid)
    }

    pub(super) fn show_tab(&mut self, target: Option<TabTarget>, cx: &mut Context<'_, Self>) {
        match target {
            Some(TabTarget::Query(index)) => self.activate_query(index, cx),
            Some(TabTarget::Grid(index)) => {
                self.active_query = None;
                self.active_design = None;
                self.activate_grid(Some(index), cx);
            }
            Some(TabTarget::Design(index)) => {
                self.active_query = None;
                self.active_grid = None;
                self.activate_design(Some(index), cx);
            }
            None => {
                self.active_query = None;
                self.active_grid = None;
                self.active_design = None;
                // The Objects pane lists the items of the current section (tables, views,
                // queries, backups, ...), so the section is kept.
                cx.notify();
            }
        }
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab: the next / previous tab, the Objects pane first, wrapping.
    pub(super) fn cycle_tab(&mut self, step: isize, cx: &mut Context<'_, Self>) {
        let mut order: Vec<Option<TabTarget>> = vec![None];
        order.extend(self.tab_order(cx).into_iter().map(Some));
        let current = self.current_tab(cx);
        let position = order.iter().position(|tab| *tab == current).unwrap_or(0) as isize;
        let next = (position + step).rem_euclid(order.len() as isize) as usize;
        self.show_tab(order[next], cx);
    }

    /// Ctrl+W: close the tab shown now (the Objects pane cannot be closed).
    pub(super) fn close_active_tab(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(target) = self.current_tab(cx) {
            self.close_tab(target, cx);
        }
    }

    /// After a tab closed: when nothing sensible is shown any more, show the last remaining tab, or
    /// (with no tabs left) the current database's tables instead of an empty pane.
    pub(super) fn settle_after_tab_closed(&mut self, cx: &mut Context<'_, Self>) {
        if self.current_tab(cx).is_some() {
            return;
        }
        if let Some(last) = self.tab_order(cx).last().copied() {
            self.show_tab(Some(last), cx);
        } else {
            self.show_tab(None, cx);
        }
    }
}

/// One Bind-parameters dialog value input: its text lives in the input (read back on
/// submit); Enter submits the run, Esc closes the dialog.
fn make_param_bind_input(
    theme: Theme,
    initial: String,
    app: &WeakEntity<AppView>,
    cx: &mut Context<'_, AppView>,
) -> Entity<TextInput> {
    let submit = app.clone();
    let cancel = app.clone();
    let options = TextInputOptions {
        clearable: true,
        ..Default::default()
    };
    cx.new(move |cx| {
        TextInput::new(theme, initial, options, cx)
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit.update(cx, |app, cx| app.param_bind_submit(cx));
            }))
            .on_cancel(Rc::new(move |_window, cx| {
                let _ = cancel.update(cx, |app, cx| app.param_bind_cancel(cx));
            }))
    })
}

/// The statement at `caret` (Run Selected with nothing selected): the one the caret is in, or the
/// last one before it (the caret just after its `;`).
fn statement_at(
    text: &str,
    caret: usize,
    mysql: bool,
    dialect: dbear_core::DriverDialect,
) -> String {
    if !mysql {
        return sql::current_statement(text, caret, dialect);
    }
    let ranges = sql_lex::split_script(text, true);
    ranges
        .iter()
        .rev()
        .find(|range| range.start <= caret)
        .or(ranges.first())
        .map(|range| text[range.clone()].to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_query_binding_uses_each_targets_dialect() {
        let values = BTreeMap::from([("path".to_string(), r"C:\temp\it's".to_string())]);
        // Without values the script is untouched.
        assert_eq!(
            bind_group_query_script("SELECT :path", dbear_core::DriverDialect::Mysql, None),
            "SELECT :path"
        );
        // The same values take each target's literal form.
        assert_eq!(
            bind_group_query_script(
                "SELECT :path",
                dbear_core::DriverDialect::Mysql,
                Some(&values)
            ),
            r"SELECT 'C:\\temp\\it''s'"
        );
        assert_eq!(
            bind_group_query_script(
                "SELECT :path",
                dbear_core::DriverDialect::Postgres,
                Some(&values)
            ),
            r"SELECT E'C:\\temp\\it''s'"
        );
    }

    /// A group can mix engines whose lexers disagree about `#`: the dialog has to ask for the
    /// union of every live target's scan, keeping script order and one row per name.
    #[test]
    fn group_parameter_scan_unions_every_target_dialect() {
        use dbear_core::DriverDialect::{Mysql, Postgres, SqlServer};
        // MySQL reads `#temp WHERE id = :id` as a comment and misses :id; SQL Server finds it.
        let script = "SELECT * FROM #temp WHERE id = :id";
        assert!(parameter_rows(script, &[Mysql]).is_empty());
        assert_eq!(
            parameter_rows(script, &[Mysql, SqlServer]),
            vec![("id".to_string(), ":id".to_string())]
        );
        // PostgreSQL's `#` is an operator, so a `:mask` after it is a parameter there while
        // MySQL still reads the line as a comment.
        let script = "SELECT a # :mask FROM t WHERE id = :id AND b = :id";
        assert_eq!(
            parameter_rows(script, &[Mysql, Postgres]),
            vec![
                ("mask".to_string(), ":mask".to_string()),
                ("id".to_string(), ":id".to_string()),
            ]
        );
        assert_eq!(parameter_rows(script, &[Postgres]).len(), 2);
        // `${name}` keeps its raw spelling, and repeated names share one row in script order.
        let script = "SELECT ${path}, :path, :id";
        assert_eq!(
            parameter_rows(script, &[Postgres, SqlServer]),
            vec![
                ("path".to_string(), "${path}".to_string()),
                ("id".to_string(), ":id".to_string()),
            ]
        );
    }
}

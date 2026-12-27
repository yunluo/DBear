use dbear_core::DatabaseInfo;

use super::objects::ObjectLeafKind;
use super::*;

/// The tree search's debounce delay (DBeaver's `FilteredTree` refresh job default).
const TREE_SEARCH_DELAY_MS: u64 = 200;

/// Where the active tab sits in the connection tree, resolved by
/// [`AppView::active_tab_target`] for the locate action.
struct ActiveTabTarget {
    connection_index: usize,
    /// The database's name as the tab holds it; `None` when the tab has no database.
    database: Option<String>,
    /// The schema to open on the way to the leaf (schema-qualified engines).
    schema: Option<String>,
    /// The table/view/routine leaf to select; `None` when only the database/schema is located.
    leaf: Option<(String, ObjectLeafKind)>,
}

/// Whether a schema-capable database still owes a fetch of its schema list. Restored sessions open
/// a database with only its tables loaded, so without this the tree would show just the schemas
/// that happen to own a table until a schema row is opened and triggers the load itself.
pub(super) fn database_needs_schemas(database: &DatabaseNode, supports_schemas: bool) -> bool {
    supports_schemas
        && (database.schemas.is_none()
            || matches!(database.schemas, Some(Loadable::Idle | Loadable::Failed(_))))
}

/// Escapes the Redis glob metacharacters in a key namespace prefix, so filtering by a namespace
/// such as `a*b:` matches that literal prefix instead of treating `*` as a wildcard.
fn escape_key_pattern(prefix: &str) -> String {
    let mut escaped = String::with_capacity(prefix.len());
    for character in prefix.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

impl AppView {
    /// Redraw the connection tree. The tree is its own entity, so a change of the tree's data
    /// (an expanded branch, a loaded object list, a restored session) has to ask it for a new
    /// frame — otherwise it keeps showing the state of its last frame, and its rows are hit at
    /// the positions of that frame.
    ///
    /// The redraw is deferred: most of these changes come from a click on a tree row, and the
    /// tree is still handling that click — updating it right away would re-enter it.
    pub(super) fn redraw_tree(&mut self, cx: &mut Context<'_, Self>) {
        // Invalidate the tree pane's snapshot cache (see `TreePane::snapshot`): something in the
        // tree's data changed, and the revision hash does not cover every one of those paths.
        self.tree_epoch += 1;
        let pane = self.tree_pane.clone();
        cx.defer(move |cx| {
            pane.update(cx, |_, cx| cx.notify());
        });
    }

    pub(super) fn connection_arc(&self, index: usize) -> Option<Arc<dyn Connection>> {
        match &self.connections.get(index)?.status {
            ConnectionStatus::Connected(connection) => Some(connection.clone()),
            _ => None,
        }
    }

    /// The connection-tree index of an active connection, matched by identity. Lets a grid that
    /// only holds the shared `Connection` handle find its tree row (and database index).
    pub(super) fn connection_index_of(&self, connection: &Arc<dyn Connection>) -> Option<usize> {
        self.connections.iter().position(|node| match &node.status {
            ConnectionStatus::Connected(active) => Arc::ptr_eq(active, connection),
            _ => false,
        })
    }

    /// The `(connection, database)` tree indexes of an active pair, matched by identity and name.
    /// Lets the 属性 editor (which holds only the shared handles) refresh the tree's table list
    /// after it renamed a table.
    pub(super) fn tree_location_of(
        &self,
        connection: &Arc<dyn Connection>,
        database: &str,
    ) -> Option<(usize, usize)> {
        let connection_index = self.connection_index_of(connection)?;
        let databases = match &self.connections.get(connection_index)?.databases {
            Loadable::Loaded(databases) => databases,
            _ => return None,
        };
        let database_index = databases.iter().position(|db| db.name == database)?;
        Some((connection_index, database_index))
    }

    /// Queue the connection tree's search text through the 200ms debounce (DBeaver's
    /// `FilteredTree` refresh job, `DatabaseNavigatorTree.doCreateRefreshJob`): the tree filters
    /// what is already loaded — its connections, databases, schemas and tables (a table matches
    /// its bare name, `schema.table` and `database.schema.table`) — and never issues a catalog
    /// query of its own: a database has to be opened (which loads its objects) before its tables
    /// are searchable. Each keystroke supersedes the previous pending job.
    pub(super) fn set_tree_search(&mut self, text: String, cx: &mut Context<'_, Self>) {
        // Supersede any pending debounce job before the equality early-return: a keystroke that
        // deletes a character and re-types it within the delay would otherwise leave the old
        // job armed to write the deleted text back afterwards.
        self.tree_search_job = self.tree_search_job.wrapping_add(1);
        if self.tree_search == text {
            return;
        }
        let job = self.tree_search_job;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(TREE_SEARCH_DELAY_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.tree_search_job != job {
                    return;
                }
                view.apply_tree_search(text, cx);
            });
        })
        .detach();
    }

    /// Apply the queued search text right now: rebuild the snapshot inputs and persist the text
    /// (DBeaver's `NavigatorStatePersister` keeps `filterText` across restarts).
    fn apply_tree_search(&mut self, text: String, cx: &mut Context<'_, Self>) {
        if self.tree_search == text {
            return;
        }
        self.tree_search = text;
        self.schedule_settings_save(cx);
        self.tree_pane.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Clear the tree search (Esc, or the field's clear button once it has reported `""`),
    /// showing the whole tree again. Clearing is immediate — no debounce — so Esc never leaves a
    /// filtered tree for 200ms.
    pub(super) fn clear_tree_search(&mut self, cx: &mut Context<'_, Self>) {
        self.tree_search_job = self.tree_search_job.wrapping_add(1);
        self.tree_search.clear();
        // Write the empty text back into the box: Esc, 定位 and 全部折叠 all come through here
        // while the field still shows the filter word — leaving it would make the next
        // keystroke append to the stale word over an unfiltered tree. All three paths sit
        // outside the key-handling stack (Esc defers), so the rewrite cannot fight an in-flight
        // input event; `set_text` applies on the next render without re-entering on_change.
        self.tree_search_input.update(cx, |input, cx| {
            input.set_text("", cx);
        });
        self.schedule_settings_save(cx);
        self.tree_pane.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Cycle the tree filter's scope (the filter box's leftmost button, DBeaver's
    /// `NavigatorHandlerFilterObjectType`): connections ▸ containers ▸ objects.
    pub(super) fn cycle_tree_filter_type(&mut self, cx: &mut Context<'_, Self>) {
        self.tree_filter_type = self.tree_filter_type.next();
        let placeholder = t!(self.tree_filter_type.placeholder_key()).to_string();
        self.tree_search_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
        });
        self.schedule_settings_save(cx);
        self.tree_pane.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Toggle the "仅显示已连接" filter (the filter box's second button, DBeaver's
    /// `NavigatorHandlerConnectionFilter`).
    pub(super) fn toggle_tree_filter_connected(&mut self, cx: &mut Context<'_, Self>) {
        self.tree_filter_connected = !self.tree_filter_connected;
        self.schedule_settings_save(cx);
        self.tree_pane.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Ctrl/Cmd+F while the tree holds focus moves the caret into the sidebar's search box, so
    /// filtering the tree never needs the mouse. The box sits above the tree's key context, so
    /// taking focus also leaves that context — like clicking it does.
    pub(super) fn focus_tree_search(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.tree_search_input
            .update(cx, |input, cx| input.focus_state(window, cx));
        cx.notify();
    }

    /// The connection the active tab belongs to, falling back to the tree's current selection.
    #[allow(dead_code)]
    pub(super) fn active_connection_index(&self, cx: &App) -> Option<usize> {
        if let Some(grid) = self.active_grid.and_then(|index| self.grids.get(index))
            && let Some(index) = self.connection_index_of(&grid.read(cx).state.connection)
        {
            return Some(index);
        }
        if let Some(design) = self.active_design.and_then(|index| self.designs.get(index))
            && let Some(index) = self.connection_index_of(&design.read(cx).connection)
        {
            return Some(index);
        }
        if let Some(index) = self
            .active_query
            .and_then(|index| self.queries.get(index))
            .and_then(|query| query.connection_index)
        {
            return Some(index);
        }
        self.users_connection_index(cx)
    }

    /// Resolve a grid's `(connection, database name)` back to the tree's indices, so per-table
    /// actions (import/export) can reuse the connection-tree-scoped wizards.
    pub(super) fn table_scope(
        &self,
        connection: &Arc<dyn Connection>,
        database: &str,
    ) -> Option<(usize, usize)> {
        let connection_index = self.connection_index_of(connection)?;
        let database_index = self.database_index_by_name(connection_index, database)?;
        Some((connection_index, database_index))
    }

    pub(super) fn toggle_expand(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let mut changed = false;
        if let Some(node) = self.connections.get_mut(index)
            && matches!(&node.status, ConnectionStatus::Connected(_))
        {
            node.expanded = !node.expanded;
            changed = true;
        }
        if changed {
            if self
                .connections
                .get(index)
                .is_some_and(|node| node.expanded)
            {
                self.ensure_oracle_root_database(index, cx);
            }
            self.schedule_settings_save(cx);
            self.redraw_tree(cx);
            cx.notify();
        }
    }

    /// A connection-tree table row's expand/collapse (the DBeaver-style column leaves under each
    /// table). The state lives on the `DatabaseNode`, so snapshots and refreshes keep it; the
    /// first expand issues one `columns()` catalog query and keeps the result, so re-expanding
    /// is instant.
    /// Toggle the table branch itself (the row's chevron). Opening the branch shows DBeaver's
    /// folder rows without loading anything: each folder fetches its own contents when it opens.
    pub(super) fn toggle_table_branch(
        &mut self,
        connection_index: usize,
        database_index: usize,
        table_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(Loadable::Loaded(databases)) = self
            .connections
            .get_mut(connection_index)
            .map(|node| &mut node.databases)
        else {
            return;
        };
        let Some(database) = databases.get_mut(database_index) else {
            return;
        };
        let details = database
            .table_details
            .entry(table_name)
            .or_insert(TableTreeDetails {
                expanded: false,
                columns: None,
                folders: Default::default(),
            });
        details.expanded = !details.expanded;
        self.redraw_tree(cx);
        cx.notify();
    }

    /// The 列 folder under a table row: opens the DBeaver-style folder and fetches the columns
    /// once in the background on its first open.
    pub(super) fn toggle_tree_table_columns(
        &mut self,
        connection_index: usize,
        database_index: usize,
        table_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        // The live connection handle is cloned up front so the node borrow below stays exclusive.
        let connection = self.connection_arc(connection_index);
        let Some(Loadable::Loaded(databases)) = self
            .connections
            .get_mut(connection_index)
            .map(|node| &mut node.databases)
        else {
            return;
        };
        let Some(database) = databases.get_mut(database_index) else {
            return;
        };
        let details =
            database
                .table_details
                .entry(table_name.clone())
                .or_insert(TableTreeDetails {
                    expanded: true,
                    columns: None,
                    folders: Default::default(),
                });
        let opened = if details.folders.open.contains("columns") {
            details.folders.open.remove("columns");
            false
        } else {
            details.folders.open.insert("columns".to_string());
            true
        };
        if !opened || details.columns.is_some() {
            self.redraw_tree(cx);
            cx.notify();
            return;
        }
        // A partitioned table's leaves are its partitions — already in the loaded table list, so
        // no column query runs for it.
        if matches!(&database.tables, Loadable::Loaded(tables) if
            tables.iter().any(|table| table.name == table_name && table.partitioned))
        {
            self.redraw_tree(cx);
            cx.notify();
            return;
        }
        // First open: fetch the columns once in the background and cache them on the node.
        let Some(connection) = connection else {
            details.columns = Some(Loadable::Failed("连接未打开".into()));
            self.redraw_tree(cx);
            cx.notify();
            return;
        };
        details.columns = Some(Loadable::Loading);
        let runtime = self.runtime.clone();
        let database_name = database.name.clone();
        let query_table = table_name.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.columns(&database_name, &query_table).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(Loadable::Loaded(databases)) = this
                    .connections
                    .get_mut(connection_index)
                    .map(|node| &mut node.databases)
                else {
                    return;
                };
                let Some(database) = databases.get_mut(database_index) else {
                    return;
                };
                let details =
                    database
                        .table_details
                        .entry(table_name)
                        .or_insert(TableTreeDetails {
                            expanded: true,
                            columns: None,
                            folders: Default::default(),
                        });
                details.columns = Some(match result {
                    Ok(columns) => Loadable::Loaded(columns),
                    Err(error) => Loadable::Failed(error.to_string()),
                });
                this.redraw_tree(cx);
                cx.notify();
            });
        })
        .detach();
        self.redraw_tree(cx);
        cx.notify();
    }

    /// A metadata folder under a table row (约束/外键/索引/触发器/分区). The metadata-backed
    /// folders fetch the table's full schema (`table_schema`) once, shared by all of them; the
    /// partitions folder reads the already-loaded table list.
    pub(super) fn toggle_table_folder(
        &mut self,
        connection_index: usize,
        database_index: usize,
        table_name: String,
        folder: String,
        cx: &mut Context<'_, Self>,
    ) {
        let needs_schema = matches!(
            folder.as_str(),
            "constraints" | "foreign_keys" | "indexes" | "triggers"
        );
        // The live connection handle is cloned up front so the node borrow below stays exclusive.
        let connection = if needs_schema {
            self.connection_arc(connection_index)
        } else {
            None
        };
        let Some(Loadable::Loaded(databases)) = self
            .connections
            .get_mut(connection_index)
            .map(|node| &mut node.databases)
        else {
            return;
        };
        let Some(database) = databases.get_mut(database_index) else {
            return;
        };
        let details =
            database
                .table_details
                .entry(table_name.clone())
                .or_insert(TableTreeDetails {
                    expanded: true,
                    columns: None,
                    folders: Default::default(),
                });
        let opened = if details.folders.open.contains(&folder) {
            details.folders.open.remove(&folder);
            false
        } else {
            details.folders.open.insert(folder.clone());
            true
        };
        if !opened || !needs_schema || details.folders.schema.is_some() {
            self.redraw_tree(cx);
            cx.notify();
            return;
        }
        let Some(connection) = connection else {
            details.folders.schema = Some(Loadable::Failed("连接未打开".into()));
            self.redraw_tree(cx);
            cx.notify();
            return;
        };
        details.folders.schema = Some(Loadable::Loading);
        let runtime = self.runtime.clone();
        let database_name = database.name.clone();
        let query_table = table_name.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.table_schema(&database_name, &query_table).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(Loadable::Loaded(databases)) = this
                    .connections
                    .get_mut(connection_index)
                    .map(|node| &mut node.databases)
                else {
                    return;
                };
                let Some(database) = databases.get_mut(database_index) else {
                    return;
                };
                let details =
                    database
                        .table_details
                        .entry(table_name)
                        .or_insert(TableTreeDetails {
                            expanded: true,
                            columns: None,
                            folders: Default::default(),
                        });
                details.folders.schema = Some(match result {
                    Ok(schema) => Loadable::Loaded(schema),
                    Err(error) => Loadable::Failed(error.to_string()),
                });
                this.redraw_tree(cx);
                cx.notify();
            });
        })
        .detach();
        self.redraw_tree(cx);
        cx.notify();
    }

    pub(super) fn open_new_form(
        &mut self,
        driver: DriverId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.editing = None;
        // The driver decides the pre-filled port, account and TLS mode.
        let (default_port, default_username, tls_default) = self
            .registry
            .get(&driver)
            .map(|driver| {
                let descriptor = driver.descriptor();
                (
                    descriptor.default_port,
                    driver.default_username(),
                    descriptor.connection_form.tls_default,
                )
            })
            .unwrap_or((3306, "root", dbear_core::TlsMode::Disabled));
        let mut form = ConnectionForm::for_driver(driver, default_port, default_username);
        form.settings.tls.mode = tls_default;
        self.show_form(form, window, cx);
    }

    pub(super) fn open_edit_form(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (profile, password, password_saved) = match self.connections.get(index) {
            Some(node) => (
                node.profile.clone(),
                node.password.clone(),
                node.password_saved,
            ),
            None => return,
        };

        self.editing = Some(index);
        self.pending_group = None;
        self.show_form(
            ConnectionForm::from_profile(&profile, password, password_saved),
            window,
            cx,
        );
    }

    /// Open the new-connection dialog pre-filled with an existing connection's settings. Saving
    /// it creates a separate connection (name-uniqueness is validated on save).
    pub(super) fn open_copy_form(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (profile, password, password_saved) = match self.connections.get(index) {
            Some(node) => (
                node.profile.clone(),
                node.password.clone(),
                node.password_saved,
            ),
            None => return,
        };

        self.editing = None;
        self.pending_group = None;
        self.show_form(
            ConnectionForm::from_profile(&profile, password, password_saved),
            window,
            cx,
        );
    }

    fn show_form(
        &mut self,
        mut form: ConnectionForm,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let descriptor = self
            .registry
            .get(&form.driver)
            .map(|driver| driver.descriptor());
        // The driver's spec decides the tabs, the 常规 page's shape, the standard-field renames and
        // where the engine's own option fields go.
        if let Some(descriptor) = descriptor.as_ref() {
            form.apply_spec(&descriptor.connection_form);
        }
        let weak = cx.weak_entity();
        let theme = self.theme;
        let inputs = FormInputs {
            fields: [
                make_form_input(
                    theme,
                    form.name.clone(),
                    false,
                    FormField::Name,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.host.clone(),
                    false,
                    FormField::Host,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.port.clone(),
                    false,
                    FormField::Port,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.username.clone(),
                    false,
                    FormField::Username,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.password.clone(),
                    true,
                    FormField::Password,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.database.clone(),
                    false,
                    FormField::Database,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.odbc_driver.clone(),
                    false,
                    FormField::OdbcDriver,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.odbc_dsn.clone(),
                    false,
                    FormField::OdbcDsn,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.odbc_connection_string.clone(),
                    false,
                    FormField::OdbcConnectionString,
                    form.home,
                    &weak,
                    cx,
                ),
                make_form_input(
                    theme,
                    form.odbc_engine.clone(),
                    false,
                    FormField::OdbcEngine,
                    form.home,
                    &weak,
                    cx,
                ),
            ],
        };
        let name_focus = inputs.get(FormField::Name).read(cx).focus_handle();
        let odbc_driver = if form.odbc {
            let options: Vec<ComboOption> = self
                .registry
                .get(&form.driver)
                .map(|driver| driver.connection_drivers())
                .unwrap_or_default()
                .into_iter()
                .map(ComboOption::plain)
                .collect();
            // An empty list means the system has no ODBC driver manager (or no driver) installed.
            // The free-text driver field takes over in that case — see `render_general_page`.
            if options.is_empty() {
                None
            } else {
                let selected = form.odbc_driver.clone();
                let app = weak.clone();
                Some(cx.new(|cx| {
                    ComboBox::new(theme, options, selected, 260.0, cx)
                        .full_width()
                        .on_select(Rc::new(move |value, _window, cx| {
                            let _ = app.update(cx, |app, cx| {
                                app.set_form_field(FormField::OdbcDriver, value, cx)
                            });
                        }))
                }))
            }
        } else {
            None
        };
        self.form_odbc_driver = odbc_driver;
        self.form_initial = Some(form.clone());
        self.form_inputs = Some(inputs);
        self.form = Some(form);
        self.form_generation = self.form_generation.wrapping_add(1);
        self.test_status = TestStatus::Idle;
        self.context_menu = None;
        self.rebuild_form_extra_inputs(cx);
        self.rebuild_form_engine_inputs(cx);
        self.rebuild_tunnel_inputs(cx);
        self.rebuild_form_db_picker(cx);
        self.open_connection_window(name_focus, cx);
        cx.notify();
    }

    pub(super) fn delete_connection(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.connections.len() {
            return;
        }

        self.disconnect(index, cx);
        let removed_id = self
            .connections
            .get(index)
            .map(|node| node.profile.id.clone());
        self.connections.remove(index);
        if let Some(id) = removed_id {
            groups::remove_connection_entry(&mut self.tree_layout, &id);
            self.database_remarks.remove(&id);
            self.connection_remarks.remove(&id);
            self.table_remarks.remove(&id);
            // Per-profile caches and pending session entries must not outlive the profile (or
            // point at a reused connection index).
            self.database_cache.remove(&id);
            self.remembered_db_expansion.remove(&id);
            self.connection_colors.remove(&id);
            self.pending_open_databases.remove(&id);
            self.pending_session_tables
                .retain(|table| table.connection_id != id);
            self.pending_session_databases
                .retain(|database| database.connection_id != id);
            if self
                .pending_active_table
                .as_ref()
                .is_some_and(|table| table.connection_id == id)
            {
                self.pending_active_table = None;
            }
        }
        self.forget_info_connection(index, true);
        let catalog_removed = self
            .catalog_page
            .as_ref()
            .is_some_and(|page| page.connection == index);
        if catalog_removed {
            self.catalog_page = None;
        } else if let Some(page) = self.catalog_page.as_mut()
            && page.connection > index
        {
            page.connection -= 1;
        }
        self.remove_oracle_connection(index);

        let active_query_id = self
            .active_query
            .and_then(|active| self.queries.get(active))
            .map(|tab| tab.id);
        // Close the removed connection's query tabs through the regular close path so their
        // editors, per-tab caches and result grids are released with the tabs instead of being
        // left behind (and so `query_editors` stays aligned with `queries`).
        let removed_queries: Vec<usize> = self
            .queries
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.connection_index == Some(index))
            .map(|(position, _)| position)
            .collect();
        for position in removed_queries.into_iter().rev() {
            self.close_query_now(position, cx);
        }
        for tab in self.queries.iter_mut() {
            if let Some(connection_index) = tab.connection_index
                && connection_index > index
            {
                tab.connection_index = Some(connection_index - 1);
            }
        }
        self.active_query =
            active_query_id.and_then(|id| self.queries.iter().position(|tab| tab.id == id));
        // Connection indices shifted (and the removed connection's column metadata is stale):
        // drop the cached completion columns and rebuild the shared catalog.
        self.query_column_cache.borrow_mut().clear();
        self.completion_generation = self.completion_generation.wrapping_add(1);
        self.refresh_completion_catalog();

        if let Some(editing) = self.editing {
            match editing.cmp(&index) {
                std::cmp::Ordering::Equal => {
                    self.editing = None;
                    self.form = None;
                    self.form_inputs = None;
                }
                std::cmp::Ordering::Greater => self.editing = Some(editing - 1),
                std::cmp::Ordering::Less => {}
            }
        }

        // Through `persist_profiles`, which encrypts the profile's secret fields first.
        self.persist_profiles(cx);
        self.persist_secrets(cx);
        self.schedule_settings_save(cx);

        // Connection indices shift when one is removed, so any `conn-*` selection is now stale.
        self.tree_selection.clear();
        self.redraw_tree(cx);
        cx.notify();
    }

    /// Persist the connection profiles, reporting a write failure instead of dropping it.
    pub(super) fn persist_profiles(&mut self, cx: &mut Context<'_, Self>) {
        // Tunnel/proxy passwords, the Oracle wallet password and the ODBC connection string never
        // reach `connections.json` in plain text: each is encrypted with the local key first.
        let mut profiles = Vec::with_capacity(self.connections.len());
        let mut failure = None;
        for node in &self.connections {
            let mut profile = node.profile.clone();
            for (key, value) in dbear_core::profile_secret_fields(&profile) {
                match self.config.protect_secret(&value) {
                    Ok(token) => {
                        dbear_core::set_profile_secret_field(&mut profile, &key, Some(token));
                    }
                    Err(error) => {
                        // Never fall back to writing the secret in plain text.
                        failure = Some(error);
                        break;
                    }
                }
            }
            if failure.is_some() {
                break;
            }
            profiles.push(profile);
        }
        if let Some(error) = failure {
            self.warn_persist("passwords", error, cx);
            return;
        }
        if let Err(error) = self.config.save_profiles(&profiles) {
            self.warn_persist("connections", error, cx);
        }
    }

    pub(super) fn persist_secrets(&mut self, cx: &mut Context<'_, Self>) {
        let mut secrets: BTreeMap<String, String> = self
            .connections
            .iter()
            .filter(|node| node.password_saved)
            .filter_map(|node| {
                node.password
                    .clone()
                    .map(|password| (node.profile.id.clone(), password))
            })
            .collect();
        // The secrets file also holds the AI provider key and the local MCP token; rebuilding it
        // from connection passwords alone must not wipe them.
        if !self.ai_api_key.is_empty() {
            secrets.insert(ai::API_KEY_SECRET.to_string(), self.ai_api_key.clone());
        }
        if !self.mcp_token.is_empty() {
            secrets.insert(mcp::TOKEN_SECRET.to_string(), self.mcp_token.clone());
        }
        if let Err(error) = self.config.save_secrets(&secrets) {
            self.warn_persist("passwords", error, cx);
        }
    }

    pub(super) fn connect(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        // A second click while the first attempt is still in flight must not start another one:
        // both would race to set the node's final state.
        if matches!(
            self.connections.get(index).map(|node| &node.status),
            Some(ConnectionStatus::Connecting)
        ) {
            return;
        }

        let Some(profile) = self.connections.get(index).map(|node| node.profile.clone()) else {
            return;
        };
        // A new attempt clears the previous failure's red overlay (DBeaver's state reverts from
        // INVALID to whatever the attempt makes of it).
        self.failed_connections.remove(&profile.id);
        let password = self
            .connections
            .get(index)
            .and_then(|node| node.password.clone());

        let Some(driver) = self.registry.get(&profile.driver) else {
            let message = t!("error.driver_missing").to_string();
            self.disconnect(index, cx);
            self.error_dialog = Some(message);
            cx.notify();
            return;
        };

        let attempt = if let Some(node) = self.connections.get_mut(index) {
            node.status = ConnectionStatus::Connecting;
            node.connect_attempt = node.connect_attempt.wrapping_add(1);
            node.connect_attempt
        } else {
            return;
        };
        let profile_id = profile.id.clone();

        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let config = ConnectionConfig {
                driver: profile.driver.clone(),
                host: profile.host.clone(),
                port: profile.port,
                username: profile.username.clone(),
                password,
                database: profile.database.clone(),
                options: profile.options.clone(),
                settings: profile.settings.clone(),
            };

            let result = match runtime
                .spawn(async move { driver.connect(&config).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };

            let _ = this.update(cx, |view, cx| {
                let still_current = view.connections.get(index).is_some_and(|node| {
                    node.profile.id == profile_id
                        && node.connect_attempt == attempt
                        && matches!(node.status, ConnectionStatus::Connecting)
                });
                match result {
                    Ok(connection) => {
                        if !still_current {
                            // A superseded attempt (connection closed/reconnected/removed while
                            // connecting): release its connection instead of reviving a stale node.
                            let runtime = view.runtime.clone();
                            drop(runtime.spawn(async move {
                                let _ = connection.close().await;
                            }));
                            return;
                        }
                        if let Some(node) = view.connections.get_mut(index) {
                            node.status = ConnectionStatus::Connected(Arc::from(connection));
                            node.expanded = true;
                        }
                        view.load_databases(index, cx);
                        // Reopen the last session's tables on this connection.
                        view.restore_session_tables(index, cx);
                        // Open the resources bookmark that was waiting for this connection.
                        view.flush_pending_bookmark(index, cx);
                    }
                    Err(error) => {
                        // Only the attempt's own node can be closed: when the connection was
                        // closed or reconnected meanwhile, this result belongs to an attempt that
                        // is already superseded.
                        if !still_current {
                            return;
                        }

                        // A failed attempt leaves nothing to keep open: drop back to the normal
                        // closed state, but keep the red overlay (DBeaver's INVALID state →
                        // OVER_ERROR) so the tree shows the attempt failed.
                        view.disconnect(index, cx);
                        view.failed_connections.insert(profile_id.clone());

                        let message = super::widgets::error_text(&error);
                        // A non-UTF-8 server error message (a GBK `lc_messages` on Chinese
                        // Windows servers) surfaces as a protocol error instead of an
                        // `Authentication` one, so match the phase name in the text too.
                        let authentication = matches!(&error, Error::Authentication(_))
                            || message.contains("during authentication");
                        // A password typed for a rejected attempt but never saved is forgotten:
                        // the next connect the user starts asks again instead of silently
                        // retrying with the same rejected value. A login is never retried on its
                        // own — the failure is reported once.
                        if authentication
                            && view
                                .connections
                                .get(index)
                                .is_some_and(|node| !node.password_saved)
                            && let Some(node) = view.connections.get_mut(index)
                        {
                            node.password = None;
                        }
                        view.error_dialog = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask for a connection's missing password before its first attempt. A login is attempted
    /// once: a failure is reported and this dialog never comes back on its own.
    pub(super) fn prompt_for_password(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        // One credential dialog exists at a time; another connection clicked meanwhile waits for
        // its own click instead of retargeting the open dialog.
        if self.password_prompt.is_some() {
            return;
        }
        let save_password = self
            .connections
            .get(index)
            .is_some_and(|node| node.password_saved);
        let weak = cx.weak_entity();
        let theme = self.theme;
        let input = make_password_input(theme, &weak, cx);
        self.password_prompt = Some(PasswordPrompt {
            index,
            input,
            password: String::new(),
            save_password,
        });
        self.password_focus_pending = true;
        cx.notify();
    }

    /// A user-initiated connect: a network engine without a stored password asks for one first,
    /// then the login is attempted once. File-based engines have no credentials.
    pub(super) fn connect_interactive(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let asks_for_password = self.connections.get(index).is_some_and(|node| {
            node.password.is_none()
                && matches!(node.status, ConnectionStatus::Disconnected)
                && self
                    .registry
                    .get(&node.profile.driver)
                    .is_some_and(|driver| !driver.is_file_based())
        });
        if asks_for_password {
            self.prompt_for_password(index, cx);
            return;
        }
        self.connect(index, cx);
    }

    /// Disconnect a connection, asking first when it has unsaved work (grids/designers/queries).
    pub(super) fn request_disconnect(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if self.connection_has_unsaved(index, cx) {
            self.unsaved_confirm = Some(PendingAction::Disconnect { index });
            cx.notify();
            return;
        }
        self.disconnect(index, cx);
    }

    /// Open every connection in the tree's multi-selection (a selected group contributes its
    /// connections). Connections that are already open or opening are left alone.
    pub(super) fn connect_tree_selection(&mut self, cx: &mut Context<'_, Self>) {
        for index in self.tree_selection_connection_indexes() {
            let closed = matches!(
                self.connections.get(index).map(|node| &node.status),
                Some(ConnectionStatus::Disconnected)
            );
            if closed {
                self.connect_interactive(index, cx);
            }
        }
    }

    /// Close every open connection in the tree's multi-selection, asking once when any of them has
    /// unsaved work.
    pub(super) fn request_disconnect_tree_selection(&mut self, cx: &mut Context<'_, Self>) {
        let indexes: Vec<usize> = self
            .tree_selection_connection_indexes()
            .into_iter()
            .filter(|index| {
                matches!(
                    self.connections.get(*index).map(|node| &node.status),
                    Some(ConnectionStatus::Connected(_)) | Some(ConnectionStatus::Connecting)
                )
            })
            .collect();
        if indexes.is_empty() {
            return;
        }
        if indexes
            .iter()
            .any(|index| self.connection_has_unsaved(*index, cx))
        {
            self.unsaved_confirm = Some(PendingAction::DisconnectMany { indexes });
            cx.notify();
            return;
        }
        self.disconnect_many(indexes, cx);
    }

    /// Disconnect several connections in one pass.
    pub(super) fn disconnect_many(&mut self, indexes: Vec<usize>, cx: &mut Context<'_, Self>) {
        for index in indexes {
            self.disconnect(index, cx);
        }
    }

    /// Delete the connection tree's multi-selection: the selected groups (with everything still
    /// inside them) and the selected connections.
    pub(super) fn delete_tree_selection(
        &mut self,
        connections: Vec<String>,
        groups: Vec<u64>,
        cx: &mut Context<'_, Self>,
    ) {
        let mut ids: BTreeSet<String> = connections.into_iter().collect();
        // A selected group is removed wholesale, so its connections go with it.
        for group_id in &groups {
            groups::collect_subtree_connection_ids(&self.tree_layout, *group_id, &mut ids);
        }
        // Remove the groups first (their children are spliced out), then delete the connections by
        // profile id so index shifts never matter.
        for group_id in groups {
            self.delete_group(group_id, cx);
        }
        for id in ids {
            if let Some(index) = self
                .connections
                .iter()
                .position(|node| node.profile.id == id)
            {
                self.delete_connection(index, cx);
            }
        }
        self.tree_selection.clear();
        cx.notify();
    }

    pub(super) fn disconnect(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let connection = self.connection_arc(index);
        // An explicit close clears the previous attempt's red overlay; the failed-connect path
        // re-sets it right after this call.
        if let Some(node) = self.connections.get(index) {
            self.failed_connections.remove(&node.profile.id);
        }

        if let Some(node) = self.connections.get_mut(index) {
            node.status = ConnectionStatus::Disconnected;
            node.databases = Loadable::Idle;
            node.expanded = false;
        }

        // 该连接的查询页签还开着事务:回滚并释放(事务会话钉的连接马上要关了)。
        self.tx_release_connection(index, cx);

        // The object pane is scoped to one connection's database; a pane left pointing at this now
        // closed connection is stale, so clear it instead of rendering an empty list.
        if self
            .object_pane
            .as_ref()
            .is_some_and(|pane| pane.read(cx).connection_index == index)
        {
            self.object_pane = None;
        }

        // The Users tab lists one connection's accounts; a closed connection's list is dead data,
        // so forget it and let the next render re-read it for whatever is selected now.
        if self.users_connection == Some(index) {
            self.users_connection = None;
            self.users = Loadable::Idle;
            self.selected_user = None;
            self.info_user = Loadable::Idle;
        }

        if let Some(connection) = connection {
            self.close_connection_grids(&connection, cx);
            self.close_connection_designs(&connection, cx);
            // The Users feature's windows are bound to this connection: close them with it rather
            // than leave a window whose account list and grants can no longer be read or saved.
            self.close_create_user_for_connection(index, cx);
            self.close_privilege_manager_for_connection(&connection, cx);
            let runtime = self.runtime.clone();
            cx.spawn(async move |_this, _cx| {
                let _ = runtime.spawn(async move { connection.close().await }).await;
            })
            .detach();
        }

        // Completion no longer offers the disconnected connection's loaded objects or columns.
        // Keys are connection indices, which stay stable on disconnect; delete_connection clears
        // the whole cache because it shifts the indices.
        self.query_column_cache
            .borrow_mut()
            .retain(|(connection_index, _, _), _| *connection_index != index);
        self.completion_generation = self.completion_generation.wrapping_add(1);
        self.refresh_completion_catalog();
        // Info/Oracle/catalog state tied to this connection is dead once it disconnects.
        self.forget_info_connection(index, false);
        if self
            .catalog_page
            .as_ref()
            .is_some_and(|page| page.connection == index)
        {
            self.catalog_page = None;
        }
        self.clear_oracle_connection(index);

        self.notify_object_pane(cx);
        self.redraw_tree(cx);
        cx.notify();
    }

    pub(super) fn load_databases(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(connection) = self.connection_arc(index) else {
            return;
        };

        // Take the loaded list out *before* marking the node as `Loading`. The merge below keeps the
        // open/expanded state (and the already-loaded tables) of the databases that survive the
        // refresh; overwriting the list with `Loading` first would discard it and close every
        // database the user had open.
        let previous = match self.connections.get_mut(index) {
            Some(node) => match std::mem::replace(&mut node.databases, Loadable::Loading) {
                Loadable::Loaded(databases) => databases,
                _ => Vec::new(),
            },
            None => Vec::new(),
        };

        // 刷新 must re-fetch the objects of every database whose tables/routines were already
        // loaded: the merge below keeps `existing.tables`/`existing.routines`, so without this a
        // table dropped outside the app would stay in the tree and in the object list forever (the
        // node would simply look unchanged). Databases that were never opened keep their `Idle`
        // cache and load lazily.
        let reload_objects: Vec<(String, bool, bool, bool)> = previous
            .iter()
            .filter_map(|database| {
                let tables = matches!(database.tables, Loadable::Loaded(_) | Loadable::Failed(_));
                let routines =
                    matches!(database.routines, Loadable::Loaded(_) | Loadable::Failed(_));
                let schemas = matches!(
                    database.schemas,
                    Some(Loadable::Loaded(_) | Loadable::Failed(_))
                );
                (tables || routines || schemas)
                    .then(|| (database.name.clone(), tables, routines, schemas))
            })
            .collect();

        let runtime = self.runtime.clone();
        let objects_connection = connection.clone();
        let expected_profile_id = self
            .connections
            .get(index)
            .map(|node| node.profile.id.clone())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.list_databases().await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };

            let _ = this.update(cx, move |view, cx| {
                // The connection may have been disconnected, removed or replaced at this index
                // while the listing ran; do not repopulate a dead node or a reused slot.
                let still_current = view.connections.get(index).is_some_and(|node| {
                    node.profile.id == expected_profile_id
                        && matches!(&node.status, ConnectionStatus::Connected(current)
                            if Arc::ptr_eq(current, &objects_connection))
                });
                if !still_current {
                    return;
                }
                let profile_id = view
                    .connections
                    .get(index)
                    .map(|node| node.profile.id.clone())
                    .unwrap_or_default();
                let remembered: Vec<String> = view
                    .remembered_db_expansion
                    .get(&profile_id)
                    .cloned()
                    .unwrap_or_default();
                // The object lists to re-fetch once the merged node is in place (see
                // `reload_objects`): the database's position in the new list, its name, and which
                // of its lists were loaded before.
                let mut reload: Vec<(usize, String, bool, bool, bool)> = Vec::new();
                // Whether the server actually answered. A filtered connection falls back to its
                // configured list when the listing is refused (see `resolve_visible_databases`), so
                // the fallback must not turn a failed refresh into a successful one.
                let refresh_ok = result.is_ok();
                if let Some(node) = view.connections.get_mut(index) {
                    // `previous` was taken before the node went `Loading`, so the databases that
                    // survive the refresh keep their open/expanded state and loaded tables.
                    let mut previous = previous;
                    // A connection may be limited to a subset of its databases; an empty list means
                    // every database is shown.
                    let visible = node.profile.settings.visible_databases.clone();
                    let resolved = resolve_visible_databases(result, &visible);
                    node.databases = match resolved {
                        Ok(databases) => {
                            let merged: Vec<DatabaseNode> = databases
                                .into_iter()
                                .map(|database| {
                                    if let Some(position) = previous
                                        .iter()
                                        .position(|existing| existing.name == database.name)
                                    {
                                        let existing = previous.remove(position);
                                        DatabaseNode {
                                            name: database.name,
                                            tables: existing.tables,
                                            table_statuses: existing.table_statuses,
                                            routines: existing.routines,
                                            sequences: existing.sequences,
                                            opened: existing.opened,
                                            expanded: existing.expanded,
                                            categories: existing.categories,
                                            schema_categories: existing.schema_categories,
                                            expanded_schemas: existing.expanded_schemas,
                                            opened_schemas: existing.opened_schemas,
                                            schemas: existing.schemas,
                                            object_cursor: existing.object_cursor,
                                            object_pattern: existing.object_pattern,
                                            namespaces: existing.namespaces,
                                            table_details: existing.table_details,
                                        }
                                    } else {
                                        let expanded = remembered.contains(&database.name);
                                        DatabaseNode {
                                            name: database.name,
                                            tables: Loadable::Idle,
                                            table_statuses: Loadable::Idle,
                                            routines: Loadable::Idle,
                                            sequences: Loadable::Idle,
                                            opened: false,
                                            expanded,
                                            categories: Default::default(),
                                            schema_categories: Default::default(),
                                            expanded_schemas: Default::default(),
                                            opened_schemas: Default::default(),
                                            schemas: None,
                                            object_cursor: None,
                                            object_pattern: None,
                                            namespaces: Loadable::Idle,
                                            table_details: Default::default(),
                                        }
                                    }
                                })
                                .collect();
                            // Re-fetch the objects of the databases this refresh kept from
                            // `previous`, so 刷新 actually reloads what the tree and the object
                            // list show instead of replaying the stale cache.
                            for (position, database) in merged.iter().enumerate() {
                                if let Some((_, tables, routines, schemas)) = reload_objects
                                    .iter()
                                    .find(|(name, _, _, _)| name == &database.name)
                                {
                                    reload.push((
                                        position,
                                        database.name.clone(),
                                        *tables,
                                        *routines,
                                        *schemas,
                                    ));
                                }
                            }
                            Loadable::Loaded(merged)
                        }
                        Err(error) => Loadable::Failed(error.to_string()),
                    };
                }
                view.completion_generation = view.completion_generation.wrapping_add(1);
                view.remember_databases(index);
                // Reopen the last session's databases on this connection.
                view.restore_session_databases(index, cx);
                // Oracle's DBeaver-style tree draws its schemas directly under the connection, so
                // the hidden root database is opened as soon as the connection expands.
                view.reload_oracle_catalogs(index, cx);
                view.ensure_oracle_root_database(index, cx);
                // A SQLite file dropped onto the window (or passed on launch) opens its `main`
                // database as soon as the list arrives.
                if view.pending_open_databases.remove(&profile_id) {
                    view.open_first_database(index, cx);
                }
                view.notify_object_pane(cx);
                view.redraw_tree(cx);
                cx.notify();
                for (database_index, database_name, tables, routines, schemas) in reload {
                    if tables {
                        view.load_tables(
                            index,
                            database_index,
                            objects_connection.clone(),
                            database_name.clone(),
                            cx,
                        );
                    }
                    if routines {
                        view.load_routines(
                            index,
                            database_index,
                            objects_connection.clone(),
                            database_name.clone(),
                            cx,
                        );
                    }
                    if schemas {
                        view.load_schemas(
                            index,
                            database_index,
                            objects_connection.clone(),
                            database_name,
                            cx,
                        );
                    }
                }
                view.finish_tree_refresh(index, refresh_ok, cx);
            });
        })
        .detach();
    }

    /// Open a database (double-click on its row, Enter, or the tree's 打开数据库 action): load its
    /// tables/routines/schemas and show its object browser. An already-open database stays open
    /// and keeps its expansion — this never collapses anything, which is what makes the plain
    /// click able to use it as "expand the branch" too (DBeaver's single-click behaviour).
    /// A plain click that only selects the row goes through [`Self::show_database_objects`]
    /// instead, so it never loads or re-expands anything.
    pub(super) fn open_database(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        self.clear_tree_selection(cx);
        let mut should_load = false;
        let mut should_load_routines = false;
        let mut should_load_schemas = false;
        let mut just_opened = false;
        let supports_routines = self.driver_supports(connection_index, DriverCapability::Routines);
        let supports_schemas = self.driver_supports(connection_index, DriverCapability::Schemas);
        let supports_key_value = self.driver_supports(connection_index, DriverCapability::KeyValue);
        // Do not leave a stale Functions tab selected on an engine without routines.
        if !supports_routines && self.main_tab == MainTab::Functions {
            self.main_tab = MainTab::Tables;
        }

        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            // Opening never collapses: a double-click on an expanded database keeps it expanded
            // (DBeaver) — collapsing is the chevron's job ([`Self::toggle_database_expanded`]).
            if !database.opened {
                database.opened = true;
                just_opened = true;
                if matches!(database.tables, Loadable::Idle | Loadable::Failed(_)) {
                    should_load = true;
                }
                if supports_key_value
                    && matches!(database.namespaces, Loadable::Idle | Loadable::Failed(_))
                {
                    should_load = true;
                }
                if supports_routines
                    && self.main_tab == MainTab::Functions
                    && matches!(database.routines, Loadable::Idle | Loadable::Failed(_))
                {
                    should_load_routines = true;
                }
                if database_needs_schemas(database, supports_schemas) {
                    should_load_schemas = true;
                }
            }
            database.expanded = true;
        }

        if should_load
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            self.load_tables(
                connection_index,
                database_index,
                connection,
                database_name,
                cx,
            );
        }

        if should_load_routines
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            self.load_routines(
                connection_index,
                database_index,
                connection,
                database_name,
                cx,
            );
        }

        if should_load_schemas
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            self.load_schemas(
                connection_index,
                database_index,
                connection,
                database_name,
                cx,
            );
        }

        if just_opened
            && (supports_key_value
                || self.driver_supports(connection_index, DriverCapability::Documents))
        {
            // DBeaver-style: for SQL engines opening a database only loads and expands its tree
            // branch — the content pane keeps whatever editors are open, and no object list
            // opens (the tree carries the objects). Key-value and document stores keep their
            // list-driven browsing, so they still come to the front.
            let existing = self.object_pane.as_ref().map(|pane| {
                let pane = pane.read(cx);
                (pane.connection_index, pane.database_index, pane.category)
            });
            let category = match existing {
                Some((pane_connection, pane_database, category))
                    if pane_connection == connection_index && pane_database == database_index =>
                {
                    category
                }
                _ => Category::Tables,
            };
            self.open_object_pane(connection_index, database_index, None, category, cx);
            self.clear_object_search_unless_kept(cx);
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
        }

        self.schedule_settings_save(cx);
        self.redraw_tree(cx);
        cx.notify();
    }

    /// The database row's chevron: a closed database opens (loads and expands), an open one
    /// toggles its expansion. Opening/collapsing from the row itself never collapses — only the
    /// chevron does (DBeaver's tree: click a row to expand it, click its arrow to fold it).
    /// Whether the tree's database row is currently expanded (the row click's 开合 probe).
    pub(super) fn database_is_expanded(
        &self,
        connection_index: usize,
        database_index: usize,
    ) -> bool {
        self.connections.get(connection_index).is_some_and(|node| {
            matches!(&node.databases,
                Loadable::Loaded(databases) if databases.get(database_index).is_some_and(|d| d.expanded))
        })
    }

    pub(super) fn toggle_database_expanded(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let opened = self
            .connections
            .get(connection_index)
            .is_some_and(|node| {
                matches!(&node.databases,
                    Loadable::Loaded(databases) if databases.get(database_index).is_some_and(|d| d.opened))
            });
        if !opened {
            self.open_database(connection_index, database_index, cx);
            return;
        }
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.expanded = !database.expanded;
        }
        self.schedule_settings_save(cx);
        self.redraw_tree(cx);
        cx.notify();
    }

    /// A plain click on a database row. An already-open database shows its objects in the content
    /// pane, scoped to the active main tab (表/视图/函数); a closed database is only highlighted —
    /// opening stays on the double-click ([`Self::open_database`]).
    pub(super) fn show_database_objects(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        // The object list of a database spans every schema (DBeaver lists them side by side), so a
        // schema-qualified engine shows the database's objects right away — with the schema in
        // the name, so two schemas' `users` tables stay apart. The tree still carries the same
        // objects under their schema.
        self.clear_tree_selection(cx);
        let opened = matches!(
            self.connections
                .get(connection_index)
                .and_then(|node| match &node.databases {
                    Loadable::Loaded(databases) => databases.get(database_index),
                    _ => None,
                }),
            Some(database) if database.opened
        );
        if opened {
            // The object list replaces the content pane (the tree's own rows stay), so the
            // editor tab that was open is left behind.
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            // A restored session knows the database is open but has not read its objects yet, so
            // the list would come up empty without this.
            self.ensure_database_tables(connection_index, database_index, cx);
            self.show_objects_for_scope(connection_index, database_index, None, cx);
        }
    }

    /// A plain click on a schema row: an already-open schema shows its objects for the active main
    /// tab; a closed one is only highlighted (the double-click opens it).
    pub(super) fn show_schema_objects(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        // A schema's objects are listed like the database's, scoped to this schema (the names
        // keep their bare form here, since the schema says which one it is). A schema restored
        // from a session is listed without being "open", so the open state only decides whether
        // the tree branch expands — the list always shows.
        self.clear_tree_selection(cx);
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.opened_schemas.insert(schema.clone());
        }
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        self.ensure_database_tables(connection_index, database_index, cx);
        self.show_objects_for_scope(connection_index, database_index, Some(schema), cx);
    }

    /// Show a database's (or schema's) objects in the content pane, scoped to the active main tab.
    /// Only the object-list tabs (表/视图/函数) do this — 用户/查询/备份 own the pane themselves and
    /// are re-scoped by the tree selection, so they are left alone here. An object pane already
    /// showing the same scope is reused (its scroll and selection survive) and just re-targeted to
    /// the new category; otherwise the pane is rebuilt for the scope.
    fn show_objects_for_scope(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let mut category = match self.main_tab {
            MainTab::Tables => Category::Tables,
            MainTab::Views => Category::Views,
            MainTab::Functions => Category::Functions,
            // The management pages (用户/查询/备份/同步/历史) own the pane themselves; clicking a
            // database in the tree leaves them and shows the database's objects (DBeaver does the
            // same: the navigator click brings the object editor to the front).
            _ => {
                self.main_tab = MainTab::Tables;
                Category::Tables
            }
        };
        // Never leave the pane on a category the engine does not have.
        if category == Category::Functions
            && !self.driver_supports(connection_index, DriverCapability::Routines)
        {
            category = Category::Tables;
        }
        self.show_object_category(connection_index, database_index, schema, category, cx);
        if category == Category::Functions {
            self.ensure_routines_loaded(connection_index, database_index, cx);
        }
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        cx.notify();
    }

    /// Point the content pane at `category` for a scope. A pane already showing that scope is
    /// reused — its scroll position, remembered layout and selection survive — and only the
    /// category changes; any other scope builds a new pane. Rebuilding on every category click
    /// wiped that state (and made the 平铺网格 lay itself out again from an unmeasured viewport),
    /// which is what made the list visibly jump.
    pub(super) fn show_object_category(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: Option<String>,
        category: Category,
        cx: &mut Context<'_, Self>,
    ) {
        let existing = self.object_pane.as_ref().map(|pane| {
            let pane = pane.read(cx);
            (
                pane.connection_index,
                pane.database_index,
                pane.schema.clone(),
                pane.category,
            )
        });
        match existing {
            Some((pane_connection, pane_database, pane_schema, pane_category))
                if pane_connection == connection_index
                    && pane_database == database_index
                    && pane_schema == schema =>
            {
                if pane_category != category
                    && let Some(pane) = self.object_pane.as_ref()
                {
                    pane.update(cx, |pane, cx| {
                        pane.category = category;
                        pane.selected = None;
                        pane.selected_routine = None;
                        // The new category is a different list: start it at its own beginning
                        // instead of keeping the previous list's scroll offset.
                        pane.grid.reset();
                        pane.detail_scroll.reset();
                        cx.notify();
                    });
                    self.rename_edit = None;
                    self.rename_blur = None;
                    self.saved_query_selected = None;
                    self.query_selection.clear();
                    self.objects_selection.clear();
                    self.objects_row_rects.clear();
                }
            }
            _ => {
                self.open_object_pane(connection_index, database_index, schema, category, cx);
                self.clear_object_search_unless_kept(cx);
            }
        }
    }

    /// Create (or replace) the object pane for a database and return the entity handle.
    pub(super) fn open_object_pane(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: Option<String>,
        category: Category,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.weak_entity();
        let theme = self.theme;
        // A new pane's scroller has no bounds until its first paint. Seed it with the height the
        // list it replaces was showing, so the 平铺网格 wraps its columns correctly on the first
        // frame instead of laying out one over-tall column and reflowing later.
        let grid_viewport = self
            .object_pane
            .as_ref()
            .map(|pane| pane.read(cx).grid.viewport_height())
            .unwrap_or_default();
        self.rename_edit = None;
        self.rename_blur = None;
        self.saved_query_selected = None;
        self.query_selection.clear();
        self.clear_info_selection();
        self.objects_selection.clear();
        self.objects_row_rects.clear();
        let key_value = self.driver_supports(connection_index, DriverCapability::KeyValue);
        self.object_pane = Some(cx.new(|cx| {
            ObjectPane::new(
                app,
                connection_index,
                database_index,
                schema,
                category,
                key_value,
                theme,
                grid_viewport,
                cx,
            )
        }));
        self.object_search_input.update(cx, |input, cx| {
            input.set_placeholder(
                if key_value {
                    t!("redis.key.search").to_string()
                } else {
                    t!("object.search").to_string()
                },
                cx,
            );
        });
        // Nothing has ever measured a grid in this window yet: one deferred repaint lets the
        // pane's first scroller report its height and the rows settle before the user sees a
        // wrong column split.
        if grid_viewport <= 0.0 {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
    }

    pub(super) fn toggle_category(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: Option<String>,
        category: Category,
        cx: &mut Context<'_, Self>,
    ) {
        // A category the engine does not have (SQLite functions) is never opened.
        if category == Category::Functions
            && !self.driver_supports(connection_index, DriverCapability::Routines)
        {
            return;
        }
        if category == Category::Backups && !self.driver_supports_backup(connection_index) {
            return;
        }
        // Only a sequence engine (PostgreSQL) has a 序列 category to open.
        if category == Category::Sequences
            && !self.driver_supports(connection_index, DriverCapability::Sequences)
        {
            return;
        }
        self.clear_tree_selection(cx);
        self.clear_info_selection();
        let mut should_load = false;
        let mut should_load_routines = false;
        let mut should_load_sequences = false;
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            // A schema's branch is its own: expanding the tables of one schema leaves the other
            // schema's list closed (DBeaver keeps one branch per schema).
            match schema.as_ref() {
                Some(schema) => database
                    .schema_categories
                    .entry(schema.clone())
                    .or_default()
                    .toggle(category),
                None => database.categories.toggle(category),
            }
            if matches!(
                category,
                Category::Tables | Category::Views | Category::MaterializedViews
            ) && matches!(database.tables, Loadable::Idle | Loadable::Failed(_))
            {
                should_load = true;
            }
            if category == Category::Functions
                && matches!(database.routines, Loadable::Idle | Loadable::Failed(_))
            {
                should_load_routines = true;
            }
            // 序列 fetches its own names on the first expand, like 函数 fetches its routines.
            if category == Category::Sequences
                && matches!(database.sequences, Loadable::Idle | Loadable::Failed(_))
            {
                should_load_sequences = true;
            }
        }

        if should_load
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(name) = self.database_name(connection_index, database_index)
        {
            self.load_tables(connection_index, database_index, connection, name, cx);
        }

        if should_load_routines
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(name) = self.database_name(connection_index, database_index)
        {
            self.load_routines(connection_index, database_index, connection, name, cx);
        }

        if should_load_sequences
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(name) = self.database_name(connection_index, database_index)
        {
            self.load_sequences(connection_index, database_index, connection, name, cx);
        }

        if category == Category::Backups {
            // Selecting the Backups category scopes the Backup main tab to this database and
            // expands its leaves in the tree. There is no object-pane tab for backups: the main
            // tab's own list is the content pane.
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            self.saved_query_selected = None;
            self.query_selection.clear();
            self.main_tab = MainTab::Backups;
            self.refresh_backups(cx);
            cx.notify();
            return;
        }

        // DBeaver-style: 表/视图/函数 are pure tree branches — their objects live in the tree, so
        // expanding one never touches the content pane. 查询 keeps its saved-query page.
        if category == Category::Queries {
            self.show_object_category(connection_index, database_index, schema, category, cx);
            self.clear_object_search_unless_kept(cx);
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            self.main_tab = MainTab::Queries;
        }
        self.redraw_tree(cx);
        cx.notify();
    }

    /// Expand or collapse one schema node under a database (SQL Server).
    pub(super) fn toggle_schema(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
            && !database.expanded_schemas.insert(schema.clone())
        {
            database.expanded_schemas.remove(&schema);
        }
        self.redraw_tree(cx);
        cx.notify();
    }

    /// Handle a double-click on a schema tree row: open the schema (highlight it, expand it and show
    /// its objects).
    ///
    /// A double-click never collapses an already-open schema (DBeaver: double-click opens; folding
    /// is the chevron's). "Already open" needs both the schema's own `opened_schemas` flag and the
    /// content pane showing it: expanding a schema's categories shows them without opening the
    /// schema, and using only the pane left the schema grey (unopened), invisible to the tree
    /// search (which only searches opened schemas).
    pub(super) fn select_schema(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_schema(connection_index, database_index, schema, cx);
    }

    /// Expand a schema's branch from a plain click on its row: a closed schema is opened first
    /// (loading its objects), an open-but-collapsed one re-expands, and an expanded one keeps its
    /// state — a plain click never collapses (that stays on the chevron
    /// [`Self::expand_schema`]).
    pub(super) fn ensure_schema_expanded(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        let opened = self
            .connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => databases.get(database_index),
                _ => None,
            })
            .is_some_and(|database| database.opened_schemas.contains(&schema));
        if !opened {
            self.open_schema(connection_index, database_index, schema, cx);
            return;
        }
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.expanded_schemas.insert(schema);
        }
        self.redraw_tree(cx);
        cx.notify();
    }

    /// Expand or collapse a schema from its chevron or the Right arrow. A schema that was never
    /// opened is opened first, so the tree never holds an expanded-but-unopened schema — that
    /// state was invisible to the tree search (which only searches opened schemas) and made the
    /// same chevron behave differently from a double-click.
    pub(super) fn expand_schema(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        let opened = self
            .connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => databases.get(database_index),
                _ => None,
            })
            .is_some_and(|database| database.opened_schemas.contains(&schema));
        if opened {
            self.toggle_schema(connection_index, database_index, schema, cx);
        } else {
            self.open_schema(connection_index, database_index, schema, cx);
        }
    }

    /// Open a schema (SQL Server): highlight its tree node, load the database's objects if needed
    /// and show the schema's objects in the content pane.
    pub(super) fn open_schema(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        let mut should_load = false;
        let mut should_load_routines = false;
        let mut should_load_schemas = false;
        let supports_routines = self.driver_supports(connection_index, DriverCapability::Routines);
        let supports_schemas = self.driver_supports(connection_index, DriverCapability::Schemas);

        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.opened = true;
            database.expanded = true;
            database.opened_schemas.insert(schema.clone());
            database.expanded_schemas.insert(schema.clone());
            if matches!(database.tables, Loadable::Idle | Loadable::Failed(_)) {
                should_load = true;
            }
            if supports_routines
                && matches!(database.routines, Loadable::Idle | Loadable::Failed(_))
            {
                should_load_routines = true;
            }
            if database_needs_schemas(database, supports_schemas) {
                should_load_schemas = true;
            }
        }

        if should_load
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            self.load_tables(
                connection_index,
                database_index,
                connection,
                database_name,
                cx,
            );
        }
        if should_load_routines
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            self.load_routines(
                connection_index,
                database_index,
                connection,
                database_name,
                cx,
            );
        }
        if should_load_schemas
            && let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            self.load_schemas(
                connection_index,
                database_index,
                connection,
                database_name,
                cx,
            );
        }

        let category = match self.main_tab {
            MainTab::Views => Category::Views,
            MainTab::Functions if supports_routines => Category::Functions,
            MainTab::Queries => Category::Queries,
            _ => Category::Tables,
        };
        self.show_object_category(connection_index, database_index, Some(schema), category, cx);
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        self.redraw_tree(cx);
        cx.notify();
    }

    /// Close a schema (SQL Server): un-highlight it, collapse it and clear the content pane when it
    /// was showing this schema.
    pub(super) fn close_schema(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.opened_schemas.remove(&schema);
            database.expanded_schemas.remove(&schema);
        }
        let showing_schema = self.object_pane.as_ref().is_some_and(|pane| {
            let pane = pane.read(cx);
            pane.connection_index == connection_index
                && pane.database_index == database_index
                && pane.schema.as_deref() == Some(schema.as_str())
        });
        if showing_schema {
            self.object_pane = None;
        }
        self.redraw_tree(cx);
        cx.notify();
    }

    pub(super) fn database_name(
        &self,
        connection_index: usize,
        database_index: usize,
    ) -> Option<String> {
        self.connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => {
                    databases.get(database_index).map(|db| db.name.clone())
                }
                _ => None,
            })
    }

    /// The index of a database by name, for resolving an info-pane table selection.
    pub(super) fn database_index_by_name(
        &self,
        connection_index: usize,
        name: &str,
    ) -> Option<usize> {
        self.connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => {
                    databases.iter().position(|database| database.name == name)
                }
                _ => None,
            })
    }

    /// Where the tab on screen sits in the connection tree ("定位到活动标签位置").
    fn active_tab_target(&self, cx: &App) -> Option<ActiveTabTarget> {
        if let Some(grid) = self.active_grid.and_then(|index| self.grids.get(index)) {
            let grid = grid.read(cx);
            let state = &grid.state;
            let connection_index = self.connection_index_of(&state.connection)?;
            // A SQL result and a key page have no SQL table leaf: they locate their database
            // (a key list, messages or list page does the same).
            let leaf =
                (state.sql.is_none() && state.key_status.is_none() && !state.table.is_empty())
                    .then(|| {
                        let kind = if state.is_view {
                            ObjectLeafKind::View
                        } else {
                            ObjectLeafKind::Table
                        };
                        (state.table.clone(), kind)
                    });
            return Some(ActiveTabTarget {
                connection_index,
                database: Some(state.database.clone()),
                schema: leaf
                    .as_ref()
                    .and_then(|(name, _)| sidebar::split_schema(name))
                    .map(|(schema, _)| schema),
                leaf,
            });
        }
        if let Some(design) = self.active_design.and_then(|index| self.designs.get(index)) {
            let design = design.read(cx);
            let connection_index = self.connection_index_of(&design.connection)?;
            // A brand-new table has no row in the tree yet.
            let leaf = (!design.is_new).then(|| {
                let kind = if design.is_view {
                    ObjectLeafKind::View
                } else {
                    ObjectLeafKind::Table
                };
                (design.table.clone(), kind)
            });
            return Some(ActiveTabTarget {
                connection_index,
                database: Some(design.database.clone()),
                schema: leaf
                    .as_ref()
                    .and_then(|(name, _)| sidebar::split_schema(name))
                    .map(|(schema, _)| schema),
                leaf,
            });
        }
        if let Some(tab) = self.active_query.and_then(|index| self.queries.get(index)) {
            let connection_index = tab.connection_index?;
            // A routine/view designer only locates the routine/view once it exists on the server;
            // its tab is a query tab otherwise, which locates the tab's database.
            let leaf = if let Some(routine) = &tab.routine {
                routine
                    .original_name
                    .clone()
                    .map(|name| (name, ObjectLeafKind::Routine))
            } else if let Some(view) = &tab.view {
                view.original_name
                    .clone()
                    .map(|name| (name, ObjectLeafKind::View))
            } else {
                None
            };
            return Some(ActiveTabTarget {
                connection_index,
                database: tab.database.clone(),
                schema: leaf
                    .as_ref()
                    .and_then(|(name, _)| sidebar::split_schema(name))
                    .map(|(schema, _)| schema)
                    .or_else(|| tab.schema.clone()),
                leaf,
            });
        }
        // A list page (Tables/Views/Functions/Queries/Backups) locates the scope the object list
        // is showing.
        if let Some(pane) = self.object_pane.as_ref() {
            let pane = pane.read(cx);
            return Some(ActiveTabTarget {
                connection_index: pane.connection_index,
                database: self.database_name(pane.connection_index, pane.database_index),
                schema: pane.schema.clone(),
                leaf: None,
            });
        }
        None
    }

    /// Scroll the connection tree to the active tab's node and put its cursor on it (Navicat's
    /// locate action): expand the groups/connection/database/schema/category path as needed, because
    /// a located row has to be drawn to be scrolled to.
    pub(super) fn locate_active_tab(&mut self, cx: &mut Context<'_, Self>) {
        let Some(target) = self.active_tab_target(cx) else {
            return;
        };
        // A filter overrides the tree — it hides what does not match and opens only the branches
        // on the way to a hit — so locating shows the real tree again.
        if !self.tree_search.trim().is_empty() {
            self.clear_tree_search(cx);
        }
        let connection_index = target.connection_index;
        let supports_schemas = self.driver_supports(connection_index, DriverCapability::Schemas);

        // An open group hides its connections until it is expanded.
        if let Some(id) = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.id.clone())
        {
            groups::expand_path_to_connection(&mut self.tree_layout, &id);
        }
        if let Some(node) = self.connections.get_mut(connection_index) {
            node.expanded = true;
        }

        let database_index = target
            .database
            .as_deref()
            .and_then(|name| self.database_index_by_name(connection_index, name));
        let mut load_tables = false;
        let mut load_routines = false;
        let mut load_schemas = false;
        if let Some(database_index) = database_index
            && let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.opened = true;
            database.expanded = true;
            if let Some(schema) = target.schema.as_deref() {
                database.opened_schemas.insert(schema.to_string());
                database.expanded_schemas.insert(schema.to_string());
            }
            if let Some((_, kind)) = &target.leaf {
                match kind {
                    ObjectLeafKind::Table => database.categories.tables = true,
                    ObjectLeafKind::View => database.categories.views = true,
                    ObjectLeafKind::Routine => database.categories.functions = true,
                }
            }
            // A locate never reloads objects the tree already has; it only fills in what was
            // never opened (or failed), so the leaf exists to be drawn.
            load_tables = matches!(database.tables, Loadable::Idle | Loadable::Failed(_));
            load_routines = target
                .leaf
                .as_ref()
                .is_some_and(|(_, kind)| *kind == ObjectLeafKind::Routine)
                && matches!(database.routines, Loadable::Idle | Loadable::Failed(_));
            load_schemas = database_needs_schemas(database, supports_schemas);
        }
        if let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_index) = database_index
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            if load_tables {
                self.load_tables(
                    connection_index,
                    database_index,
                    connection.clone(),
                    database_name.clone(),
                    cx,
                );
            }
            if load_routines {
                self.load_routines(
                    connection_index,
                    database_index,
                    connection.clone(),
                    database_name.clone(),
                    cx,
                );
            }
            if load_schemas {
                self.load_schemas(
                    connection_index,
                    database_index,
                    connection,
                    database_name,
                    cx,
                );
            }
        }

        // The row the cursor goes on: the object's leaf, the schema/database it belongs to, or —
        // while the database list is not loaded yet — just the connection.
        let row_id = match (&target.leaf, database_index) {
            (Some((name, kind)), Some(database_index)) => match kind {
                ObjectLeafKind::Table | ObjectLeafKind::View => {
                    format!("tbl-{connection_index}-{database_index}-{name}")
                }
                ObjectLeafKind::Routine => {
                    format!("rtn-{connection_index}-{database_index}-{name}")
                }
            },
            (None, Some(database_index)) => match target.schema.as_deref() {
                Some(schema) => format!("schema-{connection_index}-{database_index}-{schema}"),
                None => format!("db-{connection_index}-{database_index}"),
            },
            _ => format!("conn-{connection_index}"),
        };
        let selected_table = match (&target.leaf, database_index) {
            (Some((name, kind)), Some(database_index)) if *kind != ObjectLeafKind::Routine => {
                Some((
                    connection_index,
                    database_index,
                    name.clone(),
                    *kind == ObjectLeafKind::View,
                ))
            }
            _ => None,
        };
        self.clear_tree_selection(cx);
        self.schedule_settings_save(cx);
        let pane = self.tree_pane.clone();
        // Deferred like the tree's other cursor moves: `locate_active_tab` may one day be reached
        // from a tree row listener, which must not update the tree twice in one pass.
        cx.defer(move |cx| {
            pane.update(cx, |pane, cx| pane.locate(row_id, selected_table, cx));
        });
        cx.notify();
    }

    /// Collapse every group, connection, database and schema in the connection tree ("全部折叠").
    /// Opening stays on the rows themselves: a database that was opened keeps its highlight and
    /// its loaded objects, so re-expanding it needs no catalog query.
    pub(super) fn collapse_tree(&mut self, cx: &mut Context<'_, Self>) {
        // The tree ignores the saved expansion while filtering, so collapsing under an active
        // search would look like a no-op.
        if !self.tree_search.trim().is_empty() {
            self.clear_tree_search(cx);
        }
        groups::collapse_all(&mut self.tree_layout);
        for node in &mut self.connections {
            node.expanded = false;
            if let Loadable::Loaded(databases) = &mut node.databases {
                for database in databases {
                    database.expanded = false;
                    database.categories = CategoryExpansion::default();
                    database.expanded_schemas.clear();
                }
            }
        }
        self.clear_tree_selection(cx);
        self.tree_pane.update(cx, |tree, cx| {
            tree.selected_table = None;
            tree.pending_reveal = None;
            cx.notify();
        });
        self.schedule_settings_save(cx);
        cx.notify();
    }

    /// Select a key-value namespace from the tree: filter the key list and bring it to the front.
    pub(super) fn select_key_namespace(
        &mut self,
        connection_index: usize,
        database_index: usize,
        namespace: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.main_tab = MainTab::Tables;
        let selected = match &namespace {
            Some(name) => format!("keys-{connection_index}-{database_index}-{name}"),
            None => format!("db-{connection_index}-{database_index}"),
        };
        self.tree_pane.update(cx, |tree, cx| {
            tree.selected = Some(selected);
            tree.selected_table = None;
            cx.notify();
        });
        self.set_object_namespace(connection_index, database_index, namespace, cx);
        self.show_database_objects(connection_index, database_index, cx);
    }

    /// Sets (or clears) the object list's namespace filter and reloads the first page.
    pub(super) fn set_object_namespace(
        &mut self,
        connection_index: usize,
        database_index: usize,
        namespace: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let pattern = namespace
            .map(|namespace| format!("{}*", escape_key_pattern(&namespace)))
            .filter(|pattern| !pattern.is_empty());
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.object_pattern = pattern;
        }
        self.reload_tables(connection_index, database_index, cx);
    }

    /// Read a database's objects when they are not there yet: a restored session marks the
    /// database open but leaves the object list `Idle`, so a click that shows the list would
    /// otherwise stay empty until the tree branch was expanded.
    pub(super) fn ensure_database_tables(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let supports_schemas = self.driver_supports(connection_index, DriverCapability::Schemas);
        let (needs_tables, needs_schemas) = self
            .connections
            .get(connection_index)
            .and_then(|node| match &node.databases {
                Loadable::Loaded(databases) => databases.get(database_index),
                _ => None,
            })
            .map_or((false, false), |database| {
                (
                    matches!(database.tables, Loadable::Idle | Loadable::Failed(_)),
                    database_needs_schemas(database, supports_schemas),
                )
            });
        if let Some(connection) = self.connection_arc(connection_index)
            && let Some(database_name) = self.database_name(connection_index, database_index)
        {
            if needs_tables {
                self.load_tables(
                    connection_index,
                    database_index,
                    connection.clone(),
                    database_name.clone(),
                    cx,
                );
            }
            if needs_schemas {
                self.load_schemas(
                    connection_index,
                    database_index,
                    connection,
                    database_name,
                    cx,
                );
            }
        }
    }

    /// Whether an in-flight metadata load still belongs to the same live connection and database.
    /// Late results must not repopulate a node that was disconnected, removed or had its index
    /// reused by another connection.
    pub(super) fn database_connection_matches(
        &self,
        connection_index: usize,
        database_index: usize,
        connection: &Arc<dyn Connection>,
        database_name: &str,
    ) -> bool {
        self.connections.get(connection_index).is_some_and(|node| {
            matches!(&node.status, ConnectionStatus::Connected(current)
                if Arc::ptr_eq(current, connection))
                && match &node.databases {
                    Loadable::Loaded(databases) => databases
                        .get(database_index)
                        .is_some_and(|database| database.name == database_name),
                    _ => false,
                }
        })
    }

    pub(super) fn load_tables(
        &mut self,
        connection_index: usize,
        database_index: usize,
        connection: Arc<dyn Connection>,
        database_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        let key_value = self.driver_supports(connection_index, DriverCapability::KeyValue);
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.tables = Loadable::Loading;
            database.table_statuses = Loadable::Loading;
            database.object_cursor = None;
            if key_value && matches!(database.namespaces, Loadable::Idle | Loadable::Failed(_)) {
                database.namespaces = Loadable::Loading;
            }
        }

        // The namespace filter (key-value engines) narrows the listing server-side.
        let pattern =
            self.connections
                .get(connection_index)
                .and_then(|node| match &node.databases {
                    Loadable::Loaded(databases) => databases
                        .get(database_index)
                        .and_then(|database| database.object_pattern.clone()),
                    _ => None,
                });

        let runtime = self.runtime.clone();
        let identity_connection = connection.clone();
        let expected_database = database_name.clone();
        cx.spawn(async move |this, cx| {
            // The key-value namespace list (a full bounded SCAN) runs alongside the first page.
            let namespaces_handle = key_value.then(|| {
                let connection = connection.clone();
                let database = database_name.clone();
                runtime.spawn(async move { connection.list_namespaces(&database).await })
            });

            // The table list is published first: the default 平铺网格 does not show any of the
            // overview columns, and the per-table `COUNT(*)` pass behind `table_statuses` can take
            // seconds on a large database. Waiting for both made the list appear only after the
            // counts had finished.
            let list_connection = connection.clone();
            let list_database = database_name.clone();
            let list_pattern = pattern.clone();
            let tables = match runtime
                .spawn(async move {
                    list_connection
                        .list_objects_page(&list_database, None, list_pattern.as_deref())
                        .await
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let failed = tables.is_err();
            let _ = this.update(cx, |view, cx| {
                if !view.database_connection_matches(
                    connection_index,
                    database_index,
                    &identity_connection,
                    &expected_database,
                ) {
                    return;
                }
                if let Some(node) = view.connections.get_mut(connection_index)
                    && let Loadable::Loaded(databases) = &mut node.databases
                    && let Some(database) = databases.get_mut(database_index)
                    && matches!(database.tables, Loadable::Loading)
                {
                    match tables {
                        Ok((tables, cursor)) => {
                            database.tables = Loadable::Loaded(Arc::new(tables));
                            database.object_cursor = cursor;
                        }
                        Err(error) => {
                            database.tables = Loadable::Failed(error.to_string());
                            database.table_statuses = Loadable::Failed(error.to_string());
                        }
                    }
                }
                view.completion_generation = view.completion_generation.wrapping_add(1);
                view.refresh_completion_catalog();
                view.notify_object_pane(cx);
                view.finish_object_refresh(connection_index, database_index, !failed, cx);
                view.redraw_tree(cx);
                cx.notify();
                // The object list's scroll extents are only known after the
                // frame's paint, so schedule one more frame to reveal the
                // horizontal scrollbar without waiting for a hover/resize.
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(32))
                        .await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            });
            if failed {
                return;
            }

            if let Some(handle) = namespaces_handle {
                let namespaces = match handle.await {
                    Ok(Ok(namespaces)) => Loadable::Loaded(namespaces),
                    Ok(Err(error)) => Loadable::Failed(error.to_string()),
                    Err(error) => Loadable::Failed(error.to_string()),
                };
                let _ = this.update(cx, |view, cx| {
                    if !view.database_connection_matches(
                        connection_index,
                        database_index,
                        &identity_connection,
                        &expected_database,
                    ) {
                        return;
                    }
                    if let Some(node) = view.connections.get_mut(connection_index)
                        && let Loadable::Loaded(databases) = &mut node.databases
                        && let Some(database) = databases.get_mut(database_index)
                        && matches!(database.namespaces, Loadable::Loading)
                    {
                        database.namespaces = namespaces;
                    }
                    cx.notify();
                });
            }

            // The overview columns fill in when the extra query returns; the list itself is
            // already on screen and stays interactive meanwhile.
            let statuses = runtime
                .spawn(async move {
                    connection
                        .table_statuses(&database_name)
                        .await
                        .unwrap_or_default()
                })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |view, cx| {
                if !view.database_connection_matches(
                    connection_index,
                    database_index,
                    &identity_connection,
                    &expected_database,
                ) {
                    return;
                }
                if let Some(node) = view.connections.get_mut(connection_index)
                    && let Loadable::Loaded(databases) = &mut node.databases
                    && let Some(database) = databases.get_mut(database_index)
                    && matches!(database.table_statuses, Loadable::Loading)
                {
                    database.table_statuses = Loadable::Loaded(Arc::new(statuses));
                }
                view.notify_object_pane(cx);
                // The navigator snapshot keys off the tree epoch, so without a redraw the size
                // badges would only appear on the user's next tree interaction.
                view.redraw_tree(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Load a database's stored routines (functions and procedures) into its node.
    pub(super) fn load_routines(
        &mut self,
        connection_index: usize,
        database_index: usize,
        connection: Arc<dyn Connection>,
        database_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.routines = Loadable::Loading;
        }

        let runtime = self.runtime.clone();
        let identity_connection = connection.clone();
        let expected_database = database_name.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.list_routine_infos(&database_name).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };

            let _ = this.update(cx, |view, cx| {
                if !view.database_connection_matches(
                    connection_index,
                    database_index,
                    &identity_connection,
                    &expected_database,
                ) {
                    return;
                }
                let routines_ok = result.is_ok();
                if let Some(node) = view.connections.get_mut(connection_index)
                    && let Loadable::Loaded(databases) = &mut node.databases
                    && let Some(database) = databases.get_mut(database_index)
                    && matches!(database.routines, Loadable::Loading)
                {
                    database.routines = match result {
                        Ok(routines) => Loadable::Loaded(Arc::new(routines)),
                        Err(error) => Loadable::Failed(error.to_string()),
                    };
                }
                view.notify_object_pane(cx);
                view.finish_object_refresh(connection_index, database_index, routines_ok, cx);
                view.redraw_tree(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Load a database's sequences (`schema.name`) for the tree's 序列 category (PostgreSQL).
    /// Unlike the routines there is no Functions tab behind them — the tree redraw is the only
    /// consumer.
    pub(super) fn load_sequences(
        &mut self,
        connection_index: usize,
        database_index: usize,
        connection: Arc<dyn Connection>,
        database_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.get_mut(database_index)
        {
            database.sequences = Loadable::Loading;
        }

        let runtime = self.runtime.clone();
        let identity_connection = connection.clone();
        let expected_database = database_name.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.list_sequences(&database_name).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };

            let _ = this.update(cx, |view, cx| {
                if !view.database_connection_matches(
                    connection_index,
                    database_index,
                    &identity_connection,
                    &expected_database,
                ) {
                    return;
                }
                if let Some(node) = view.connections.get_mut(connection_index)
                    && let Loadable::Loaded(databases) = &mut node.databases
                    && let Some(database) = databases.get_mut(database_index)
                    && matches!(database.sequences, Loadable::Loading)
                {
                    database.sequences = match result {
                        Ok(sequences) => Loadable::Loaded(sequences),
                        Err(error) => Loadable::Failed(error.to_string()),
                    };
                }
                view.redraw_tree(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-fetch a database's routines after one was created or dropped, locating it by the live
    /// connection rather than an index the routine editor does not carry.
    pub(super) fn reload_routines(
        &mut self,
        connection: &Arc<dyn Connection>,
        database: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection_index) = self.connections.iter().position(|node| {
            matches!(
                &node.status,
                ConnectionStatus::Connected(active) if Arc::ptr_eq(active, connection)
            )
        }) else {
            return;
        };
        let database_index =
            self.connections
                .get(connection_index)
                .and_then(|node| match &node.databases {
                    Loadable::Loaded(databases) => databases
                        .iter()
                        .position(|existing| existing.name == database),
                    _ => None,
                });
        if let Some(database_index) = database_index
            && let Some(connection) = self.connection_arc(connection_index)
        {
            self.load_routines(
                connection_index,
                database_index,
                connection,
                database.to_string(),
                cx,
            );
        }
    }

    pub(super) fn select_table(
        &mut self,
        connection_index: usize,
        database: String,
        table: String,
        is_view: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.select_table_with_filters(connection_index, database, table, is_view, Vec::new(), cx);
    }

    /// Open (or reuse) a table's data grid and, when `filters` is non-empty, apply them as its
    /// WHERE conditions — how reference navigation opens the referenced/referencing table.
    pub(super) fn select_table_with_filters(
        &mut self,
        connection_index: usize,
        database: String,
        table: String,
        is_view: bool,
        filters: Vec<FilterNode>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };

        // The info pane follows the selected table.
        if let Some(database_index) = self.database_index_by_name(connection_index, &database) {
            self.set_info_table(connection_index, database_index, table.clone());
        }

        if let Some(index) = self.grids.iter().position(|grid| {
            let grid = grid.read(cx);
            // Only reuse a real table grid; a query result grid also carries the inferred
            // database/table (for editing) but shows no tab, so matching it would open the
            // table with no tab at all.
            grid.state.sql.is_none()
                && grid.state.database == database
                && grid.state.table == table
                && Arc::ptr_eq(&grid.state.connection, &connection)
        }) {
            let existing = self.grids.get(index).cloned();
            let grid_id = self.grids.get(index).map(|grid| grid.read(cx).state.id);
            let has_filters = !filters.is_empty();
            self.activate_grid(Some(index), cx);
            if has_filters && let Some(grid) = existing {
                let pending = grid.read(cx).has_pending_edits();
                if pending {
                    // We are inside an `AppView` update here, so queue the discard confirmation
                    // directly instead of letting the grid update `AppView` back (a re-entrant
                    // entity update would panic).
                    self.unsaved_confirm = Some(PendingAction::GridDiscard {
                        grid_id: grid.read(cx).state.id,
                        nav: GridNav::SetFilters(filters),
                    });
                    cx.notify();
                } else {
                    grid.update(cx, |grid, cx| grid.apply_reference_filter_now(filters, cx));
                }
            }
            // Selecting a table in the tree always lands on its Data page (also when the user
            // left that tab on 属性): the data grid is what the table tab is for.
            if let Some(grid_id) = grid_id {
                self.set_grid_sub_tab(grid_id, GridSubTab::Data, cx);
            }
            return;
        }

        let connection_name = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let connection_id = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.id.clone())
            .unwrap_or_default();
        let key_status = if self.driver_supports(connection_index, DriverCapability::KeyValue) {
            self.database_index_by_name(connection_index, &database)
                .and_then(|database_index| {
                    self.connections
                        .get(connection_index)
                        .and_then(|node| match &node.databases {
                            Loadable::Loaded(databases) => databases.get(database_index),
                            _ => None,
                        })
                })
                .and_then(|database| match &database.table_statuses {
                    Loadable::Loaded(statuses) => statuses
                        .iter()
                        .find(|(name, _)| name == &table)
                        .map(|(_, status)| status.clone()),
                    _ => None,
                })
        } else {
            None
        };
        let layout = self.field_layout(&connection_id, &database, &table);
        let key_read_only = key_status
            .as_ref()
            .and_then(|status| status.engine.as_deref())
            .is_some_and(|kind| matches!(kind, "stream" | "json"));
        let documents = self.driver_supports(connection_index, DriverCapability::Documents);
        let reference_connection =
            (key_status.is_none() && !documents && !is_view).then(|| connection.clone());
        let reference_database = database.clone();
        let reference_table = table.clone();
        let id = self.next_grid_id;
        self.next_grid_id += 1;
        // For a key grid whose overview was not loaded yet (e.g. a restored session), fetch it
        // after the grid opens so the key header (type/TTL/memory) still appears.
        let status_connection = (key_status.is_none()
            && self.driver_supports(connection_index, DriverCapability::KeyValue))
        .then(|| connection.clone());
        let status_database = database.clone();
        let status_table = table.clone();

        // 保存过滤设置: a table opens with its saved default filter and ordering, the way DBeaver
        // reapplies a saved data filter. A caller that brings its own filters (reference
        // navigation) replaces them instead of being narrowed by the default.
        let (saved_filters, saved_expression, saved_sort): (
            Vec<FilterNode>,
            String,
            Vec<dbear_core::SortColumn>,
        ) = filters
            .is_empty()
            .then(|| {
                self.grid_saved_filters
                    .get(&field_layout_key(&connection_id, &database, &table))
                    .cloned()
            })
            .flatten()
            .map_or_else(Default::default, |saved| {
                (saved.filters, saved.filter_expression, saved.sort_columns)
            });
        let has_saved_filter =
            !saved_filters.is_empty() || !saved_expression.is_empty() || !saved_sort.is_empty();

        let state = GridState {
            id,
            connection,
            dialect: self.driver_dialect(connection_index),
            connection_name,
            connection_id,
            production: self.connection_is_production(connection_index),
            database,
            table,
            is_view,
            key_status,
            documents,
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
            columns: Vec::new(),
            all_columns: Vec::new(),
            field_layout: GridFieldLayout {
                order: layout.order,
                hidden: layout.hidden.into_iter().collect(),
            },
            column_order: Vec::new(),
            visible_columns: 0,
            frozen_columns: Vec::new(),
            rows: Arc::new(Vec::new()),
            rows_version: 0,
            row_keys: Vec::new(),
            column_widths: Vec::new(),
            manual_column_widths: false,
            total_rows: None,
            truncated: false,
            selection: None,
            edits: BTreeMap::new(),
            deletes: std::collections::BTreeSet::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            sql: None,
            show_toolbar: true,
            show_footer: true,
            editable: !key_read_only,
            sort_rules: saved_sort
                .into_iter()
                .map(|sort| SortRule {
                    column: sort.column,
                    descending: sort.descending,
                    enabled: true,
                })
                .collect(),
            filters: if has_saved_filter {
                saved_filters
            } else {
                filters
            },
            filter_expression: saved_expression,
            elapsed: None,
            color_rules_cache: std::cell::RefCell::new(None),
        };
        let app = cx.weak_entity();
        let runtime = self.runtime.clone();
        let theme = self.theme;
        let clipboard = self.grid_clipboard.clone();
        let entity = cx.new(|cx| GridView::new(state, app, runtime, theme, clipboard, cx));
        // A saved default expression is already applied; show it in the filter bar's field too.
        entity.update(cx, |grid, cx| grid.sync_filter_expression_input(cx));
        self.grids.push(entity.clone());
        // Switch to the new grid through the same path a tab click takes: it clears the other
        // active tab targets (a designer or query left active would keep the content pane while
        // the new tab is also painted active), syncs the toolbar section and moves the tree
        // cursor. The tree updates inside it are deferred, so this is safe from a tree row's own
        // listener.
        self.activate_grid(Some(self.grids.len() - 1), cx);
        // A freshly opened table starts on its Data page; 属性 is one click away in the grid
        // toolbar, not the landing page of a data tab.
        self.set_grid_sub_tab(id, GridSubTab::Data, cx);
        entity.update(cx, |grid, cx| grid.load_page(cx));

        if let Some(connection) = reference_connection {
            super::grid_references::load_foreign_keys(
                entity.clone(),
                connection,
                reference_database,
                reference_table,
                self.runtime.clone(),
                cx,
            );
        }

        if let Some(connection) = status_connection {
            let grid = entity.clone();
            let runtime = self.runtime.clone();
            cx.spawn(async move |_this, cx| {
                // Give the key's first page priority over the header's overview query.
                while grid.update(cx, |grid, _| grid.state.loading) {
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                let status = runtime
                    .spawn(async move {
                        connection
                            .table_status(&status_database, &status_table)
                            .await
                    })
                    .await;
                if let Ok(Ok(status)) = status {
                    grid.update(cx, |grid, cx| {
                        if grid.state.key_status.is_none() {
                            grid.state.editable = !status
                                .engine
                                .as_deref()
                                .is_some_and(|kind| matches!(kind, "stream" | "json"));
                            grid.state.key_status = Some(status);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }

        cx.notify();
    }

    pub(super) fn activate_grid(&mut self, index: Option<usize>, cx: &mut Context<'_, Self>) {
        self.active_grid = index;
        self.active_query = None;
        self.active_design = None;
        // The grid takes the keyboard focus, so arrows / Tab work right after a tab switch.
        self.grid_focus_pending = index.is_some();
        // The toolbar section follows the tab: Tables for a table, Views for a view.
        let object_tab = index
            .and_then(|index| self.grids.get(index))
            .and_then(|grid| {
                let grid = grid.read(cx);
                if grid.state.sql.is_some() {
                    return None;
                }
                Some((
                    grid.state.is_view,
                    grid.state.connection.clone(),
                    grid.state.database.clone(),
                    grid.state.table.clone(),
                    grid.state.key_status.is_some(),
                ))
            });
        if let Some((is_view, connection, database, table, is_key)) = object_tab {
            self.main_tab = if is_view {
                MainTab::Views
            } else {
                MainTab::Tables
            };
            // Bring the connection tree's cursor to the tab's object: with tables open from
            // several databases, the selection must follow the tab on screen rather than stay
            // where the last tree click left it. Nothing is expanded — a list/tab selection never
            // opens the tree (the query and backup lists follow the same rule).
            if let Some(connection_index) = self.connection_index_of(&connection)
                && let Some(database_index) =
                    self.database_index_by_name(connection_index, &database)
            {
                self.tree_selection.clear();
                // A table/view tab highlights its own leaf; a key grid (Redis) has no leaf in
                // the tree, so it falls back to the database row. A tab opened from the
                // connection tree runs inside that pane's own update, so the tree cursor
                // update is deferred by `reveal_object_in_tree`.
                let kind = if is_view {
                    objects::ObjectLeafKind::View
                } else {
                    objects::ObjectLeafKind::Table
                };
                let revealed = !is_key
                    && self.reveal_object_in_tree(
                        connection_index,
                        database_index,
                        &table,
                        kind,
                        cx,
                    );
                if !revealed {
                    let pane = self.tree_pane.clone();
                    cx.defer(move |cx| {
                        pane.update(cx, |pane, cx| {
                            pane.select_database(connection_index, database_index, cx);
                        });
                    });
                }
            }
        }
        cx.notify();
    }

    /// Run a confirmed destructive table operation and refresh the object list afterwards.
    pub(super) fn run_table_operation(
        &mut self,
        connection_index: usize,
        database_index: usize,
        name: String,
        operation: TableOperation,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };

        let label = match operation {
            TableOperation::Empty => t!("object.emptying_tables", count = 1),
            TableOperation::Truncate => t!("object.truncating_tables", count = 1),
        }
        .to_string();
        self.begin_busy(label, cx);

        let runtime = self.runtime.clone();
        let close_connection = connection.clone();
        let close_database = database.clone();
        let close_name = name.clone();
        let connection_name = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let audit_database = database.clone();
        let audit_sql = format!(
            "{} {database}.{name}",
            match operation {
                TableOperation::Empty => "EMPTY TABLE",
                TableOperation::Truncate => "TRUNCATE TABLE",
            }
        );
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move {
                    match operation {
                        TableOperation::Empty => connection.empty_table(&database, &name).await,
                        TableOperation::Truncate => {
                            connection.truncate_table(&database, &name).await
                        }
                    }
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let elapsed = started.elapsed();
            let outcome = match &result {
                Ok(()) => None,
                Err(error) => Some(error.to_string()),
            };
            let _ = this.update(cx, |view, cx| {
                view.end_busy(cx);
                view.audit_write_named(
                    &connection_name,
                    Some(audit_database.as_str()),
                    &audit_sql,
                    0,
                    elapsed,
                    outcome.as_deref(),
                );
                match result {
                    Ok(()) => {
                        // The table is still there but empty: re-fetch the open grids.
                        view.refresh_table_grids(
                            &close_connection,
                            &close_database,
                            &close_name,
                            cx,
                        );
                        view.reload_tables(connection_index, database_index, cx);
                    }
                    Err(error) => view.error_dialog = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Empty or truncate every selected table in one pass. Like the multi-drop path, the first
    /// failure is surfaced but the remaining tables are still attempted.
    pub(super) fn run_table_operations(
        &mut self,
        connection_index: usize,
        database_index: usize,
        names: Vec<String>,
        operation: TableOperation,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };

        let label = match operation {
            TableOperation::Empty => t!("object.emptying_tables", count = names.len()),
            TableOperation::Truncate => t!("object.truncating_tables", count = names.len()),
        }
        .to_string();
        self.begin_busy(label, cx);

        let runtime = self.runtime.clone();
        let close_connection = connection.clone();
        let close_database = database.clone();
        let operation_names = names.clone();
        let connection_name = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let audit_database = database.clone();
        let audit_sql = format!(
            "{} {}",
            match operation {
                TableOperation::Empty => "EMPTY TABLE",
                TableOperation::Truncate => "TRUNCATE TABLE",
            },
            names
                .iter()
                .map(|name| format!("{database}.{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move {
                    let mut failures = Vec::new();
                    for name in &operation_names {
                        let result = match operation {
                            TableOperation::Empty => connection.empty_table(&database, name).await,
                            TableOperation::Truncate => {
                                connection.truncate_table(&database, name).await
                            }
                        };
                        if let Err(error) = result {
                            failures.push(format!("{name}: {error}"));
                        }
                    }
                    Ok::<Vec<String>, Error>(failures)
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let elapsed = started.elapsed();
            let outcome = match &result {
                Ok(failures) if failures.is_empty() => None,
                Ok(failures) => Some(failures.join("; ")),
                Err(error) => Some(error.to_string()),
            };
            let _ = this.update(cx, |view, cx| {
                view.end_busy(cx);
                view.audit_write_named(
                    &connection_name,
                    Some(audit_database.as_str()),
                    &audit_sql,
                    0,
                    elapsed,
                    outcome.as_deref(),
                );
                match result {
                    Ok(failures) => {
                        for name in &names {
                            view.refresh_table_grids(&close_connection, &close_database, name, cx);
                        }
                        if !failures.is_empty() {
                            view.error_dialog = Some(failures.join("\n"));
                        }
                        view.reload_tables(connection_index, database_index, cx);
                    }
                    Err(error) => view.error_dialog = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Drop several selected tables in one pass, then refresh the object list. The first failure is
    /// surfaced but the remaining tables are still attempted, so a multi-drop is not all-or-nothing.
    pub(super) fn run_drop_tables(
        &mut self,
        connection_index: usize,
        database_index: usize,
        names: Vec<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };

        self.begin_busy(
            t!("object.dropping_tables", count = names.len()).to_string(),
            cx,
        );

        let runtime = self.runtime.clone();
        let close_connection = connection.clone();
        let close_database = database.clone();
        let drop_names = names.clone();
        let connection_id = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.id.clone())
            .unwrap_or_default();
        let connection_name = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let audit_database = database.clone();
        let audit_sql = format!(
            "DROP TABLE {}",
            names
                .iter()
                .map(|name| format!("{database}.{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move {
                    let mut dropped = Vec::new();
                    let mut failures = Vec::new();
                    for name in &drop_names {
                        match connection.drop_table(&database, name).await {
                            Ok(()) => dropped.push(name.clone()),
                            Err(error) => failures.push(format!("{name}: {error}")),
                        }
                    }
                    Ok::<(Vec<String>, Vec<String>), Error>((dropped, failures))
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let elapsed = started.elapsed();
            let outcome = match &result {
                Ok((_, failures)) if failures.is_empty() => None,
                Ok((_, failures)) => Some(failures.join("; ")),
                Err(error) => Some(error.to_string()),
            };
            let _ = this.update(cx, |view, cx| {
                view.end_busy(cx);
                view.audit_write_named(
                    &connection_name,
                    Some(audit_database.as_str()),
                    &audit_sql,
                    0,
                    elapsed,
                    outcome.as_deref(),
                );
                match result {
                    Ok((dropped, failures)) => {
                        for name in &dropped {
                            view.close_table_views(&close_connection, &close_database, name, cx);
                            view.forget_table_remark(&connection_id, &close_database, name, cx);
                        }
                        if !failures.is_empty() {
                            view.error_dialog = Some(failures.join("\n"));
                        }
                        view.reconcile_after_objects_dropped(
                            connection_index,
                            database_index,
                            &dropped,
                            cx,
                        );
                        view.reload_tables(connection_index, database_index, cx);
                    }
                    Err(error) => view.error_dialog = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Move the tree's selection off a row whose object was just dropped, up to its parent row.
    /// Does nothing unless the tree is currently selecting exactly that row.
    pub(super) fn tree_selection_fell_back_from(
        &mut self,
        row_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tree_pane.read(cx).selected.as_deref() != Some(row_id) {
            return;
        }
        let parent = self
            .tree_pane
            .update(cx, |tree, cx| tree.select_parent_of(row_id, cx));
        match parent {
            Some((parent_id, selectable)) => {
                if selectable {
                    self.tree_selection.select_one(parent_id);
                } else {
                    self.tree_selection.clear();
                }
            }
            None => {
                // The row (or a drawn parent) is gone: do not leave an id that a later object
                // with the same name could silently match.
                self.tree_selection.clear();
                self.tree_pane.update(cx, |tree, cx| {
                    tree.selected = None;
                    tree.selected_table = None;
                    cx.notify();
                });
            }
        }
    }

    /// Reconcile the selections after `names` objects (tables, views or keys) were dropped: a tree
    /// row that stood for one of them falls back to its parent, and the object list and info pane
    /// forget the removed names. Objects that failed to drop are not in `names`, so their rows keep
    /// their selection.
    pub(super) fn reconcile_after_objects_dropped(
        &mut self,
        connection_index: usize,
        database_index: usize,
        names: &[String],
        cx: &mut Context<'_, Self>,
    ) {
        for name in names {
            self.tree_selection_fell_back_from(
                &format!("tbl-{connection_index}-{database_index}-{name}"),
                cx,
            );
        }
        let info_shows_dropped = self.info_table_selected.as_ref().is_some_and(
            |(info_connection, info_database, name)| {
                *info_connection == connection_index
                    && *info_database == database_index
                    && names.contains(name)
            },
        );
        if info_shows_dropped {
            self.clear_info_selection();
        }
        let Some(pane) = self.object_pane.as_ref().cloned() else {
            return;
        };
        let (same_database, category) = {
            let pane = pane.read(cx);
            (
                pane.connection_index == connection_index && pane.database_index == database_index,
                pane.category,
            )
        };
        if !same_database || !matches!(category, Category::Tables | Category::Views) {
            return;
        }
        self.objects_selection
            .retain(|item| !names.iter().any(|name| name.as_str() == item));
        let selected = self.objects_selection.single().map(str::to_string);
        pane.update(cx, |pane, cx| {
            pane.selected = selected.clone();
            pane.selected_routine = None;
            cx.notify();
        });
        if let Some(name) = selected {
            self.set_info_table(connection_index, database_index, name);
        }
    }

    /// Reconcile the selections after a routine was dropped: its tree row falls back to its
    /// parent and the Functions list forgets the removed name.
    pub(super) fn reconcile_after_routine_dropped(
        &mut self,
        connection_index: usize,
        database_index: usize,
        name: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.tree_selection_fell_back_from(
            &format!("rtn-{connection_index}-{database_index}-{name}"),
            cx,
        );
        let Some(pane) = self.object_pane.as_ref().cloned() else {
            return;
        };
        let (same_database, functions) = {
            let pane = pane.read(cx);
            (
                pane.connection_index == connection_index && pane.database_index == database_index,
                pane.category == Category::Functions,
            )
        };
        if !same_database || !functions {
            return;
        }
        self.objects_selection.retain(|item| item != name);
        let selected = self.objects_selection.single().map(str::to_string);
        let selected_kind = selected.as_deref().and_then(|selected| {
            self.connections
                .get(connection_index)
                .and_then(|node| match &node.databases {
                    Loadable::Loaded(databases) => databases.get(database_index),
                    _ => None,
                })
                .and_then(|database| match &database.routines {
                    Loadable::Loaded(routines) => routines
                        .iter()
                        .find(|routine| routine.name == selected)
                        .map(|routine| routine.kind),
                    _ => None,
                })
        });
        pane.update(cx, |pane, cx| {
            pane.selected = selected.clone();
            pane.selected_routine = selected_kind;
            cx.notify();
        });
        if let (Some(name), Some(kind)) = (selected, selected_kind) {
            self.set_info_routine(connection_index, database_index, name, kind);
        }
    }

    /// Rename a table (or view) and refresh the object list.
    pub(super) fn rename_table(
        &mut self,
        connection_index: usize,
        database_index: usize,
        old_name: String,
        new_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };

        let runtime = self.runtime.clone();
        let close_connection = connection.clone();
        let close_database = database.clone();
        let close_old_name = old_name.clone();
        let close_new_name = new_name.clone();
        let connection_id = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.id.clone())
            .unwrap_or_default();
        let connection_name = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let audit_database = database.clone();
        let audit_sql = format!("ALTER TABLE {database}.{old_name} RENAME TO {new_name}");
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move {
                    connection
                        .rename_table(&database, &old_name, &new_name)
                        .await
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let elapsed = started.elapsed();
            let outcome = match &result {
                Ok(()) => None,
                Err(error) => Some(error.to_string()),
            };
            let _ = this.update(cx, |view, cx| {
                view.audit_write_named(
                    &connection_name,
                    Some(audit_database.as_str()),
                    &audit_sql,
                    0,
                    elapsed,
                    outcome.as_deref(),
                );
                match result {
                    Ok(()) => {
                        // The old table no longer exists under its former name.
                        view.close_table_views(
                            &close_connection,
                            &close_database,
                            &close_old_name,
                            cx,
                        );
                        // Keep a local remark with the table it was written for.
                        view.rename_table_remark(
                            &connection_id,
                            &close_database,
                            &close_old_name,
                            &close_new_name,
                            cx,
                        );
                        view.reload_tables(connection_index, database_index, cx);
                    }
                    Err(error) => view.error_dialog = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-fetch a database's table list, e.g. after a table was dropped or renamed.
    pub(super) fn reload_tables(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            return;
        };
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };
        self.load_tables(connection_index, database_index, connection, database, cx);
    }

    /// Reload the objects behind the object list's current category (the toolbar refresh action).
    pub(super) fn refresh_object_category(
        &mut self,
        category: Category,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        self.refresh_object_feedback = Some((connection_index, database_index));
        self.refresh_toast(ToastKind::Info, t!("grid.refreshing").to_string(), cx);
        if category == Category::Functions {
            if let (Some(connection), Some(database)) = (
                self.connection_arc(connection_index),
                self.database_name(connection_index, database_index),
            ) {
                self.reload_routines(&connection, &database, cx);
            }
        } else {
            self.reload_tables(connection_index, database_index, cx);
        }
    }

    /// Report an explicit object-list refresh as finished, if it targeted this database.
    pub(super) fn finish_object_refresh(
        &mut self,
        connection_index: usize,
        database_index: usize,
        ok: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.refresh_object_feedback == Some((connection_index, database_index)) {
            self.refresh_object_feedback = None;
            let (kind, message) = if ok {
                (ToastKind::Success, t!("grid.refreshed").to_string())
            } else {
                (ToastKind::Error, t!("grid.refresh_failed").to_string())
            };
            self.refresh_toast(kind, message, cx);
        }
    }

    /// Close every grid and designer tab for one table (used when the table is dropped/renamed).
    pub(super) fn close_table_views(
        &mut self,
        connection: &Arc<dyn Connection>,
        database: &str,
        table: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let active_grid_id = self.active_grid_id(cx);
        self.grids.retain(|grid| {
            let grid = grid.read(cx);
            !(grid.state.sql.is_none()
                && grid.state.database == database
                && grid.state.table == table
                && Arc::ptr_eq(&grid.state.connection, connection))
        });
        self.prune_grid_state(cx);
        self.active_grid = active_grid_id.and_then(|id| {
            self.grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
        });

        let active_design_id = self
            .active_design
            .and_then(|index| self.designs.get(index))
            .map(|design| design.read(cx).id);
        self.designs.retain(|design| {
            let design = design.read(cx);
            !(design.database == database
                && design.table == table
                && Arc::ptr_eq(&design.connection, connection))
        });
        self.active_design = active_design_id.and_then(|id| {
            self.designs
                .iter()
                .position(|design| design.read(cx).id == id)
        });
    }
}

/// Apply a connection's `visible_databases` filter to the server's `list_databases()` result.
///
/// An empty `visible` list means every server database is shown. When `visible` is non-empty,
/// matching server databases keep their server order and any remaining entries in `visible` (such
/// as manually added databases the server does not report) are appended.
///
/// A *refused* listing falls back to the configured entries, so a restricted account whose
/// `SHOW DATABASES` is hidden or denied still shows the databases the user named. A connection that
/// never reached the server — or was rejected outright — stays failed instead: showing the
/// configured names there would invent database rows the server never confirmed, and the tree would
/// look healthy while every row errors on open. The caller keeps reporting the failed refresh either
/// way (`refresh_ok`).
fn resolve_visible_databases(
    result: dbear_core::Result<Vec<DatabaseInfo>>,
    visible: &[String],
) -> dbear_core::Result<Vec<DatabaseInfo>> {
    if visible.is_empty() {
        return result;
    }
    let databases = match result {
        Ok(databases) => databases,
        // `Query`/`Other` are the server answering and refusing (or a driver wrapping that refusal);
        // the configured list is then the best — and only — thing to show.
        Err(Error::Query(_) | Error::Other(_)) => {
            let mut seen = BTreeSet::new();
            return Ok(visible
                .iter()
                .filter(|name| seen.insert((*name).clone()))
                .map(|name| DatabaseInfo { name: name.clone() })
                .collect());
        }
        Err(error) => return Err(error),
    };
    let wanted: BTreeSet<&str> = visible.iter().map(String::as_str).collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::with_capacity(visible.len());
    for database in databases {
        if wanted.contains(database.name.as_str()) && seen.insert(database.name.clone()) {
            out.push(database);
        }
    }
    for name in visible {
        if seen.insert(name.clone()) {
            out.push(DatabaseInfo { name: name.clone() });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_list(names: &[&str]) -> Vec<DatabaseInfo> {
        names
            .iter()
            .map(|name| DatabaseInfo {
                name: (*name).to_string(),
            })
            .collect()
    }

    #[test]
    fn empty_visible_databases_keeps_server_result_unchanged() {
        let ok = resolve_visible_databases(Ok(db_list(&["a", "b"])), &[]).unwrap();
        assert_eq!(
            ok.into_iter().map(|d| d.name).collect::<Vec<_>>(),
            vec!["a", "b"]
        );

        let err = resolve_visible_databases(Err(Error::Query("denied".into())), &[]);
        assert!(err.is_err());
    }

    #[test]
    fn visible_databases_filters_server_list_and_keeps_manual_entries() {
        let visible = vec!["b".to_string(), "manual_only".to_string(), "b".to_string()];
        let resolved = resolve_visible_databases(Ok(db_list(&["a", "b", "c"])), &visible).unwrap();
        assert_eq!(
            resolved.into_iter().map(|d| d.name).collect::<Vec<_>>(),
            vec!["b", "manual_only"]
        );
    }

    #[test]
    fn visible_databases_falls_back_when_server_listing_fails() {
        let visible = vec!["app".to_string(), "analytics".to_string()];
        let resolved =
            resolve_visible_databases(Err(Error::Query("SHOW DATABASES denied".into())), &visible)
                .unwrap();
        assert_eq!(
            resolved.into_iter().map(|d| d.name).collect::<Vec<_>>(),
            vec!["app", "analytics"]
        );
    }

    fn database_node(schemas: Option<Loadable<Vec<String>>>) -> DatabaseNode {
        DatabaseNode {
            name: "db".to_string(),
            tables: Loadable::Idle,
            table_statuses: Loadable::Idle,
            routines: Loadable::Idle,
            sequences: Loadable::Idle,
            opened: true,
            expanded: true,
            categories: Default::default(),
            schema_categories: Default::default(),
            expanded_schemas: Default::default(),
            opened_schemas: Default::default(),
            schemas,
            object_cursor: None,
            object_pattern: None,
            namespaces: Loadable::Idle,
            table_details: Default::default(),
        }
    }

    #[test]
    fn key_namespace_patterns_escape_glob_metacharacters() {
        assert_eq!(escape_key_pattern("user:"), "user:");
        assert_eq!(escape_key_pattern("a*b?[c]:\\"), "a\\*b\\?\\[c\\]:\\\\");
    }

    /// Opening or expanding a schema-capable database (including one restored from the session)
    /// has to fetch its schema list once; a schema-less engine never does.
    #[test]
    fn schema_capable_databases_load_their_schema_list_once() {
        assert!(database_needs_schemas(&database_node(None), true));
        assert!(database_needs_schemas(
            &database_node(Some(Loadable::Idle)),
            true
        ));
        assert!(database_needs_schemas(
            &database_node(Some(Loadable::Failed("boom".into()))),
            true
        ));
        assert!(!database_needs_schemas(
            &database_node(Some(Loadable::Loading)),
            true
        ));
        assert!(!database_needs_schemas(
            &database_node(Some(Loadable::Loaded(vec!["public".to_string()]))),
            true
        ));
        assert!(!database_needs_schemas(&database_node(None), false));
    }

    /// A refused listing still shows the configured names; a connection that never reached the
    /// server must stay failed rather than invent database rows.
    #[test]
    fn visible_databases_only_fall_back_for_a_refused_listing() {
        let visible = vec!["app".to_string(), "app".to_string()];
        let wrapped =
            resolve_visible_databases(Err(Error::other(std::io::Error::other("x"))), &visible)
                .unwrap();
        assert_eq!(
            wrapped.into_iter().map(|d| d.name).collect::<Vec<_>>(),
            vec!["app"]
        );

        for error in [
            Error::Connection("unreachable".into()),
            Error::Authentication("denied".into()),
            Error::Config("bad profile".into()),
            Error::DriverNotFound("nope".into()),
        ] {
            assert!(
                resolve_visible_databases(Err(error), &visible).is_err(),
                "an unreachable or rejected connection must not fabricate database rows"
            );
        }
    }
}

//! Oracle's DBeaver-style sidebar tree state: the connection-level Global metadata / Storage /
//! Security folders and each schema's object folders load their read-only catalog rows lazily the
//! first time the folder opens. The folder ids encode enough to redraw and re-fetch them:
//! `ofolder-s-{conn}-{db}-{slug}-{schema}` (schema-scoped) or `ofolder-c-{conn}-{slug}`
//! (connection-scoped).

use super::catalog::CatalogView;
use super::tree::database_needs_schemas;
use super::*;

/// The slug used in an Oracle folder tree id (no hyphens, so ids parse unambiguously).
pub(super) fn oracle_folder_slug(kind: OracleCatalog) -> &'static str {
    match kind {
        OracleCatalog::MaterializedViews => "materialized_views",
        OracleCatalog::Indexes => "indexes",
        OracleCatalog::Sequences => "sequences",
        OracleCatalog::Queues => "queues",
        OracleCatalog::Types => "types",
        OracleCatalog::Packages => "packages",
        OracleCatalog::Procedures => "procedures",
        OracleCatalog::Functions => "functions",
        OracleCatalog::Synonyms => "synonyms",
        OracleCatalog::SchemaTriggers => "schema_triggers",
        OracleCatalog::TableTriggers => "table_triggers",
        OracleCatalog::DatabaseLinks => "database_links",
        OracleCatalog::JavaClasses => "java_classes",
        OracleCatalog::Jobs => "jobs",
        OracleCatalog::SchedulerJobs => "scheduler_jobs",
        OracleCatalog::SchedulerPrograms => "scheduler_programs",
        OracleCatalog::RecycleBin => "recycle_bin",
        OracleCatalog::GlobalTypes => "global_types",
        OracleCatalog::PublicSynonyms => "public_synonyms",
        OracleCatalog::PublicDatabaseLinks => "public_database_links",
        OracleCatalog::UserRecycleBin => "user_recycle_bin",
        OracleCatalog::Tablespaces => "tablespaces",
        OracleCatalog::Users => "users",
        OracleCatalog::Roles => "roles",
        OracleCatalog::Profiles => "profiles",
    }
}

pub(super) fn oracle_folder_from_slug(slug: &str) -> Option<OracleCatalog> {
    let kind = match slug {
        "materialized_views" => OracleCatalog::MaterializedViews,
        "indexes" => OracleCatalog::Indexes,
        "sequences" => OracleCatalog::Sequences,
        "queues" => OracleCatalog::Queues,
        "types" => OracleCatalog::Types,
        "packages" => OracleCatalog::Packages,
        "procedures" => OracleCatalog::Procedures,
        "functions" => OracleCatalog::Functions,
        "synonyms" => OracleCatalog::Synonyms,
        "schema_triggers" => OracleCatalog::SchemaTriggers,
        "table_triggers" => OracleCatalog::TableTriggers,
        "database_links" => OracleCatalog::DatabaseLinks,
        "java_classes" => OracleCatalog::JavaClasses,
        "jobs" => OracleCatalog::Jobs,
        "scheduler_jobs" => OracleCatalog::SchedulerJobs,
        "scheduler_programs" => OracleCatalog::SchedulerPrograms,
        "recycle_bin" => OracleCatalog::RecycleBin,
        "global_types" => OracleCatalog::GlobalTypes,
        "public_synonyms" => OracleCatalog::PublicSynonyms,
        "public_database_links" => OracleCatalog::PublicDatabaseLinks,
        "user_recycle_bin" => OracleCatalog::UserRecycleBin,
        "tablespaces" => OracleCatalog::Tablespaces,
        "users" => OracleCatalog::Users,
        "roles" => OracleCatalog::Roles,
        "profiles" => OracleCatalog::Profiles,
        _ => return None,
    };
    Some(kind)
}

pub(super) fn oracle_schema_folder_id(
    connection_index: usize,
    database_index: usize,
    schema: &str,
    kind: OracleCatalog,
) -> String {
    format!(
        "ofolder-s-{connection_index}-{database_index}-{}-{schema}",
        oracle_folder_slug(kind)
    )
}

pub(super) fn oracle_connection_folder_id(connection_index: usize, kind: OracleCatalog) -> String {
    format!("ofolder-c-{connection_index}-{}", oracle_folder_slug(kind))
}

/// Which connection an `ofolder-…` id belongs to (for snapshot filtering).
pub(super) fn oracle_folder_connection(id: &str) -> Option<usize> {
    let rest = id
        .strip_prefix("ofolder-s-")
        .or_else(|| id.strip_prefix("ofolder-c-"))?;
    rest.split('-').next()?.parse().ok()
}

/// Parse an `ofolder-…` id into `(connection, database, schema, kind)`.
pub(super) fn parse_oracle_folder_id(
    id: &str,
) -> Option<(usize, Option<usize>, Option<String>, OracleCatalog)> {
    if let Some(rest) = id.strip_prefix("ofolder-s-") {
        let mut parts = rest.splitn(4, '-');
        let connection_index = parts.next()?.parse().ok()?;
        let database_index = parts.next()?.parse().ok()?;
        let kind = oracle_folder_from_slug(parts.next()?)?;
        let schema = parts.next()?.to_string();
        Some((connection_index, Some(database_index), Some(schema), kind))
    } else {
        let rest = id.strip_prefix("ofolder-c-")?;
        let mut parts = rest.splitn(2, '-');
        let connection_index = parts.next()?.parse().ok()?;
        let kind = oracle_folder_from_slug(parts.next()?)?;
        Some((connection_index, None, None, kind))
    }
}

/// Rewrite an `ofolder-…` id after a connection was removed from the list: its own entries are
/// dropped and later connections shift their index down by one.
fn renumber_oracle_folder_id(id: &str, removed_index: usize) -> Option<String> {
    let (connection, database, schema, kind) = parse_oracle_folder_id(id)?;
    if connection == removed_index {
        return None;
    }
    let connection = if connection > removed_index {
        connection - 1
    } else {
        connection
    };
    Some(match (database, schema) {
        (Some(database), Some(schema)) => {
            oracle_schema_folder_id(connection, database, &schema, kind)
        }
        _ => oracle_connection_folder_id(connection, kind),
    })
}

impl AppView {
    /// Drop one connection's cached Oracle catalog rows and folder expansion state.
    pub(super) fn clear_oracle_connection(&mut self, connection_index: usize) {
        self.oracle_tree_catalogs
            .retain(|id, _| oracle_folder_connection(id) != Some(connection_index));
        self.oracle_tree_open
            .retain(|id| oracle_folder_connection(id) != Some(connection_index));
    }

    /// Drop the Oracle folder caches of one closed database (folder ids carry its index).
    pub(super) fn clear_oracle_database(&mut self, connection_index: usize, database_index: usize) {
        let matches = |id: &str| {
            parse_oracle_folder_id(id).is_some_and(|(connection, database, _, _)| {
                connection == connection_index && database == Some(database_index)
            })
        };
        self.oracle_tree_catalogs.retain(|id, _| !matches(id));
        self.oracle_tree_open.retain(|id| !matches(id));
    }

    /// Remove a deleted connection's Oracle folders and renumber the entries of later connections.
    pub(super) fn remove_oracle_connection(&mut self, removed_index: usize) {
        let catalogs = std::mem::take(&mut self.oracle_tree_catalogs);
        for (id, data) in catalogs {
            if let Some(id) = renumber_oracle_folder_id(&id, removed_index) {
                self.oracle_tree_catalogs.insert(id, data);
            }
        }
        let open = std::mem::take(&mut self.oracle_tree_open);
        for id in open {
            if let Some(id) = renumber_oracle_folder_id(&id, removed_index) {
                self.oracle_tree_open.insert(id);
            }
        }
    }

    /// Open/close one Oracle catalog folder. Folders start collapsed so opening a schema does not
    /// fire twenty catalog queries at once; the first open loads its rows.
    pub(super) fn toggle_oracle_folder(
        &mut self,
        id: &str,
        connection_index: usize,
        database_index: Option<usize>,
        schema: Option<String>,
        kind: OracleCatalog,
        cx: &mut Context<'_, Self>,
    ) {
        if self.oracle_tree_open.remove(id) {
            cx.notify();
            return;
        }
        self.oracle_tree_open.insert(id.to_string());
        if !matches!(
            self.oracle_tree_catalogs.get(id),
            Some(Loadable::Loading | Loadable::Loaded(_))
        ) {
            self.oracle_tree_catalogs
                .insert(id.to_string(), Loadable::Loading);
            self.spawn_oracle_catalog_load(
                id.to_string(),
                connection_index,
                database_index,
                schema,
                kind,
                cx,
            );
        }
        cx.notify();
    }

    fn spawn_oracle_catalog_load(
        &mut self,
        id: String,
        connection_index: usize,
        database_index: Option<usize>,
        schema: Option<String>,
        kind: OracleCatalog,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection) = self.connection_arc(connection_index) else {
            self.oracle_tree_catalogs
                .insert(id, Loadable::Failed(t!("info.not_connected").to_string()));
            return;
        };
        let database = database_index
            .and_then(|index| self.database_name(connection_index, index))
            .unwrap_or_default();
        let expected_connection = connection.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move {
                    match schema.as_deref() {
                        Some(schema) => {
                            connection
                                .list_schema_catalog(&database, schema, CatalogKind::Oracle(kind))
                                .await
                        }
                        None => {
                            connection
                                .list_catalog(None, CatalogKind::Oracle(kind))
                                .await
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                // The connection may have been disconnected/removed while the catalog query ran;
                // do not repopulate a closed folder or a reused connection slot.
                let still_current =
                    app.connections
                        .get(connection_index)
                        .is_some_and(|node| match &node.status {
                            ConnectionStatus::Connected(current) => {
                                Arc::ptr_eq(current, &expected_connection)
                            }
                            _ => false,
                        });
                if !still_current {
                    return;
                }
                let data = match result {
                    Ok(Ok(list)) => Loadable::Loaded(
                        list.rows
                            .into_iter()
                            .filter_map(|row| row.into_iter().next())
                            .filter(|name| !name.trim().is_empty())
                            .collect::<Vec<_>>(),
                    ),
                    Ok(Err(error)) => Loadable::Failed(error.to_string()),
                    Err(error) => Loadable::Failed(Error::other(error).to_string()),
                };
                app.oracle_tree_catalogs.insert(id.clone(), data);
                app.redraw_tree(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Drop cached Oracle catalog rows and re-fetch every folder left open on the connection.
    pub(super) fn reload_oracle_catalogs(
        &mut self,
        connection_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let schema_prefix = format!("ofolder-s-{connection_index}-");
        let connection_prefix = format!("ofolder-c-{connection_index}-");
        let ids: Vec<String> = self
            .oracle_tree_catalogs
            .keys()
            .filter(|id| id.starts_with(&schema_prefix) || id.starts_with(&connection_prefix))
            .cloned()
            .collect();
        for id in &ids {
            self.oracle_tree_catalogs.remove(id);
        }
        let open_ids: Vec<String> = self
            .oracle_tree_open
            .iter()
            .filter(|id| id.starts_with(&schema_prefix) || id.starts_with(&connection_prefix))
            .cloned()
            .collect();
        for id in open_ids {
            let Some((connection, database_index, schema, kind)) = parse_oracle_folder_id(&id)
            else {
                continue;
            };
            self.oracle_tree_catalogs
                .insert(id.clone(), Loadable::Loading);
            self.spawn_oracle_catalog_load(id, connection, database_index, schema, kind, cx);
        }
    }

    /// Open the read-only catalog page behind an Oracle folder (schema-scoped or connection-level).
    pub(super) fn open_oracle_catalog_page(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: Option<String>,
        kind: OracleCatalog,
        cx: &mut Context<'_, Self>,
    ) {
        let database = self.database_name(connection_index, database_index);
        let view = CatalogView::List(CatalogKind::Oracle(kind));
        self.open_catalog_view(connection_index, database, schema, view, cx);
    }

    /// Open a loaded item of an Oracle folder: routines/triggers open the routine editor when the
    /// row names one; every other object opens its folder's read-only catalog page.
    pub(super) fn activate_oracle_item(
        &mut self,
        connection_index: usize,
        database_index: usize,
        schema: Option<&str>,
        kind: OracleCatalog,
        name: String,
        cx: &mut Context<'_, Self>,
    ) {
        let routine_kind = match kind {
            OracleCatalog::Procedures
            | OracleCatalog::SchemaTriggers
            | OracleCatalog::TableTriggers => Some(RoutineKind::Procedure),
            OracleCatalog::Functions | OracleCatalog::Packages => Some(RoutineKind::Function),
            _ => None,
        };
        if let (Some(routine_kind), Some(schema)) = (routine_kind, schema) {
            let database = self
                .database_name(connection_index, database_index)
                .unwrap_or_default();
            self.open_routine_by_name(
                connection_index,
                database,
                format!("{schema}.{name}"),
                routine_kind,
                cx,
            );
            return;
        }
        self.open_oracle_catalog_page(
            connection_index,
            database_index,
            schema.map(str::to_string),
            kind,
            cx,
        );
    }

    /// Open the context database on a connection that has no visible database row (Oracle's
    /// DBeaver-style tree hangs its schemas directly under the connection). Loads tables and
    /// schemas once and keeps the internal database node open/expanded for table actions.
    pub(super) fn ensure_oracle_root_database(
        &mut self,
        connection_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let expands_tree = self
            .connections
            .get(connection_index)
            .and_then(|node| self.registry.get(&node.profile.driver))
            .is_some_and(|driver| driver.descriptor().id.as_str() == "oracle");
        if !expands_tree {
            return;
        }
        let (connection_expanded, mut need_tables, mut need_schemas, changed) = {
            let Some(node) = self.connections.get(connection_index) else {
                return;
            };
            if !node.expanded {
                return;
            }
            let Loadable::Loaded(databases) = &node.databases else {
                return;
            };
            let Some(database) = databases.first() else {
                return;
            };
            let need_tables = matches!(database.tables, Loadable::Idle | Loadable::Failed(_));
            let need_schemas = database_needs_schemas(database, true);
            (
                node.expanded,
                need_tables,
                need_schemas,
                need_tables || need_schemas || !database.opened || !database.expanded,
            )
        };
        if !connection_expanded || !changed {
            return;
        }
        if let Some(node) = self.connections.get_mut(connection_index)
            && let Loadable::Loaded(databases) = &mut node.databases
            && let Some(database) = databases.first_mut()
        {
            database.opened = true;
            database.expanded = true;
        }
        need_tables = need_tables && self.connection_arc(connection_index).is_some();
        need_schemas = need_schemas && self.connection_arc(connection_index).is_some();
        let Some(database_name) = self.database_name(connection_index, 0) else {
            return;
        };
        if need_tables && let Some(connection) = self.connection_arc(connection_index) {
            self.load_tables(connection_index, 0, connection, database_name.clone(), cx);
        }
        if need_schemas && let Some(connection) = self.connection_arc(connection_index) {
            self.load_schemas(connection_index, 0, connection, database_name, cx);
        }
        self.redraw_tree(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_ids_round_trip_with_dashes_in_schema_names() {
        let id = oracle_schema_folder_id(2, 0, "MY-SCHEMA", OracleCatalog::Sequences);
        assert_eq!(
            parse_oracle_folder_id(&id),
            Some((
                2,
                Some(0),
                Some("MY-SCHEMA".to_string()),
                OracleCatalog::Sequences
            ))
        );
        assert_eq!(oracle_folder_connection(&id), Some(2));
        let id = oracle_connection_folder_id(3, OracleCatalog::Tablespaces);
        assert_eq!(
            parse_oracle_folder_id(&id),
            Some((3, None, None, OracleCatalog::Tablespaces))
        );
        assert_eq!(oracle_folder_connection(&id), Some(3));
    }
}

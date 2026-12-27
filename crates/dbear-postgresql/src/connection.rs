use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dbear_core::{
    BackupObjectKind, CatalogKind, CatalogList, CellValue, ColumnInfo, ComplexType, Connection,
    DatabaseInfo, DatabaseOptions, DriverId, Error, FilterNode, LockInfo, MetadataHit,
    MetadataHitKind, MetadataSearch, ObjectDump, ObjectKind, ObjectPrivilegeRow,
    OptimizationForeignKeyStats, OptimizationIndexColumn, OptimizationIndexStats,
    OptimizationSnapshot, OptimizationTableStats, OutputSeverity, PageRequest, PrivilegeCatalog,
    QueryResult, Result, RoutineDetails, RoutineEdit, RoutineInfo, RoutineKind, RowChangeKind,
    RowChanges, RowInsert, RowUpdate, ScriptSession, ServerMessage, SessionInfo, TableInfo,
    TablePage, TableSchema, TableStatus, UserAccount, UserDetails, UserEdit, UserEditSection,
    ViewDetails, ViewEdit, like_pattern, row_conflict_error,
};
use futures_util::TryStreamExt;
use sqlx::postgres::{PgNotice, PgPool, PgPoolOptions, PgSeverity};
use sqlx::{AssertSqlSafe, Column, Either, Executor, Row, SqlSafeStr, Statement, TypeInfo};
use sqlx::{Postgres, pool::PoolConnection};

use crate::helpers::{
    build_fetch_page_sql, decode_text_cell_with_type, filter_clause, format_type_decoder, qualify,
    quote_identifier, seek_clause, split_qualified, split_statements,
};

/// The largest number of lazily-created (non-default) per-database pools kept alive at once.
const MAX_SHARDED_POOLS: usize = 16;

/// The catalog columns that appeared in a given PostgreSQL release. The driver supports servers
/// back to 9.3, where `attidentity`, `prokind`, `pg_sequence` and `rolbypassrls` do not exist yet,
/// so every catalog query is chosen from these flags (and `regrole` / `WITH ORDINALITY` are
/// avoided entirely).
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogFeatures {
    /// `pg_attribute.attidentity` / `information_schema.columns.is_identity` (PostgreSQL 10).
    pub identity: bool,
    /// `pg_attribute.attgenerated` (PostgreSQL 12).
    pub generated_columns: bool,
    /// `pg_sequence` (PostgreSQL 10).
    pub sequences: bool,
    /// `pg_proc.prokind` (PostgreSQL 11).
    pub procedure_kind: bool,
    /// `pg_roles.rolbypassrls` (PostgreSQL 9.5).
    pub bypass_rls: bool,
    /// `pg_collation.collprovider` (PostgreSQL 10).
    pub collation_provider: bool,
    /// `pg_index.indnkeyatts` separating key columns from INCLUDE columns (PostgreSQL 11).
    pub index_include_columns: bool,
}

impl CatalogFeatures {
    pub(crate) fn from_version_num(version_num: i32) -> Self {
        Self {
            identity: version_num >= 100_000,
            generated_columns: version_num >= 120_000,
            sequences: version_num >= 100_000,
            procedure_kind: version_num >= 110_000,
            bypass_rls: version_num >= 90_500,
            collation_provider: version_num >= 100_000,
            index_include_columns: version_num >= 110_000,
        }
    }
}

/// A PostgreSQL connection. PostgreSQL is connection-scoped to one database, so this type keeps a
/// lazily-populated pool per database and routes every operation to the right one.
pub struct PostgresConnection {
    /// Pool template: host/port/user/password/TLS/timeouts/session settings.
    options: sqlx::postgres::PgConnectOptions,
    /// The profile's default database (falling back to `postgres`).
    default_database: String,
    /// Per-database pools, created on demand.
    pools: Arc<tokio::sync::Mutex<HashMap<String, PgPool>>>,
    /// The pool options used to create sharded pools.
    pool_options: PgPoolOptions,
    /// Cache of `current_schema()` per database, used to resolve unqualified names.
    schemas: Arc<tokio::sync::Mutex<HashMap<String, String>>>,
    /// The server's catalog shape, derived once from its `server_version_num`.
    features: CatalogFeatures,
    /// The tunnel forwarding this connection, kept alive for as long as the connection is.
    _tunnel: Option<dbear_tunnel::Tunnel>,
}

impl PostgresConnection {
    pub fn new(
        options: sqlx::postgres::PgConnectOptions,
        default_database: String,
        default_pool: PgPool,
        pool_options: PgPoolOptions,
        server_version_num: i32,
        tunnel: Option<dbear_tunnel::Tunnel>,
    ) -> Self {
        let mut pools = HashMap::new();
        pools.insert(default_database.clone(), default_pool);
        Self {
            options,
            default_database,
            pools: Arc::new(tokio::sync::Mutex::new(pools)),
            pool_options,
            schemas: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            features: CatalogFeatures::from_version_num(server_version_num),
            _tunnel: tunnel,
        }
    }

    /// The catalog shape every module uses to pick a query the server understands.
    pub(crate) fn catalog_features(&self) -> CatalogFeatures {
        self.features
    }

    /// Run one save's deletes, inserts and updates in a single transaction on one pooled
    /// connection, in DBeaver's persister order (deletes, inserts, updates) so a primary key can
    /// move between rows. Every `UPDATE`/`DELETE` must match the row its original key values
    /// identify: one that matches none means another client changed it, which fails the whole
    /// batch and rolls back everything applied so far (optimistic locking; the dropped
    /// transaction rolls back on the way out).
    async fn run_row_changes(
        &self,
        database: &str,
        table: &str,
        changes: &RowChanges,
    ) -> Result<()> {
        if changes.deletes.is_empty() && changes.inserts.is_empty() && changes.updates.is_empty() {
            return Ok(());
        }
        let columns = self.columns(database, table).await?;
        let (schema, bare) = self.resolve_object(database, table).await?;
        let qualified = qualify(&schema, &bare);
        let pool = self.pool(Some(database)).await?;
        let mut transaction = pool.begin().await.map_err(map_query_error)?;

        for row_keys in &changes.deletes {
            if row_keys.is_empty() {
                return Err(Error::Query("delete requires key columns".to_string()));
            }
            let mut binds: Vec<Option<String>> = Vec::new();
            let where_clause = key_clause(row_keys, &columns, &mut binds);
            let sql = format!("DELETE FROM {qualified} WHERE {where_clause}");
            let mut query = sqlx::query(AssertSqlSafe(sql));
            for bind in &binds {
                query = query.bind(bind.clone());
            }
            let deleted = query
                .execute(&mut *transaction)
                .await
                .map_err(map_query_error)?;
            if deleted.rows_affected() == 0 {
                return Err(row_conflict_error(RowChangeKind::Delete));
            }
        }

        let always_identity = self
            .always_identity_columns(database, &schema, &bare)
            .await?;
        for row in &changes.inserts {
            if row.values.is_empty() {
                let sql = format!("INSERT INTO {qualified} DEFAULT VALUES");
                sqlx::query(AssertSqlSafe(sql))
                    .execute(&mut *transaction)
                    .await
                    .map_err(map_query_error)?;
                continue;
            }
            let names = row
                .values
                .iter()
                .map(|(column, _)| quote_identifier(column))
                .collect::<Vec<_>>()
                .join(", ");
            // `GENERATED ALWAYS AS IDENTITY` rejects an explicit value unless the insert says
            // `OVERRIDING SYSTEM VALUE`. The sync keeps the source ids (foreign keys depend on
            // them), exactly like Navicat's identity-preserving transfer.
            let overriding = row.values.iter().any(|(column, _)| {
                always_identity
                    .iter()
                    .any(|identity| identity.eq_ignore_ascii_case(column))
            });
            let mut binds: Vec<Option<String>> = Vec::new();
            let placeholders = row
                .values
                .iter()
                .map(|(column, value)| {
                    binds.push(value.clone());
                    cast(&binds.len(), column, &columns)
                })
                .collect::<Vec<_>>()
                .join(", ");
            let sql = if overriding {
                format!(
                    "INSERT INTO {qualified} ({names}) OVERRIDING SYSTEM VALUE VALUES ({placeholders})"
                )
            } else {
                format!("INSERT INTO {qualified} ({names}) VALUES ({placeholders})")
            };
            let mut query = sqlx::query(AssertSqlSafe(sql));
            for bind in &binds {
                query = query.bind(bind.clone());
            }
            query
                .execute(&mut *transaction)
                .await
                .map_err(map_query_error)?;
        }

        for update in &changes.updates {
            if update.set.is_empty() {
                continue;
            }
            let mut binds: Vec<Option<String>> = Vec::new();
            let assignments = update
                .set
                .iter()
                .map(|(column, value)| {
                    let name = quote_identifier(column);
                    match value {
                        Some(value) => {
                            binds.push(Some(value.clone()));
                            format!("{name} = {}", cast(&binds.len(), column, &columns))
                        }
                        None => format!("{name} = NULL"),
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let where_clause = key_clause(&update.keys, &columns, &mut binds);
            let sql = format!("UPDATE {qualified} SET {assignments} WHERE {where_clause}");
            let mut query = sqlx::query(AssertSqlSafe(sql));
            for bind in &binds {
                query = query.bind(bind.clone());
            }
            let updated = query
                .execute(&mut *transaction)
                .await
                .map_err(map_query_error)?;
            if updated.rows_affected() == 0 {
                return Err(row_conflict_error(RowChangeKind::Update));
            }
        }

        transaction.commit().await.map_err(map_query_error)?;
        Ok(())
    }

    /// The pool for `database` (or the default database when `None`/empty), created on demand.
    async fn pool(&self, database: Option<&str>) -> Result<PgPool> {
        let target = database
            .map(str::trim)
            .filter(|database| !database.is_empty())
            .unwrap_or(&self.default_database)
            .to_string();

        {
            let pools = self.pools.lock().await;
            if let Some(pool) = pools.get(&target) {
                return Ok(pool.clone());
            }
        }

        let options = self.options.clone().database(&target);
        let builder = if target == self.default_database {
            self.pool_options.clone()
        } else {
            // Sharded pools stay small and short-lived so expanding many databases in the tree
            // does not exhaust the server's `max_connections`.
            self.pool_options
                .clone()
                .max_connections(2)
                .idle_timeout(Duration::from_secs(60))
        };
        let pool = builder
            .connect_with(options)
            .await
            .map_err(map_query_error)?;

        let mut pools = self.pools.lock().await;
        if pools.len() >= MAX_SHARDED_POOLS
            && !pools.contains_key(&target)
            && let Some(key) = pools
                .keys()
                .find(|key| key.as_str() != self.default_database)
                .cloned()
        {
            pools.remove(&key);
        }
        pools.insert(target, pool.clone());
        Ok(pool)
    }

    /// The pool for a database, exposed to the sibling modules that issue catalog queries.
    pub(crate) async fn pool_for(&self, database: &str) -> Result<PgPool> {
        self.pool(Some(database)).await
    }

    /// The profile's default database name (roles are server-wide, so most account queries use it).
    pub(crate) fn default_database_name(&self) -> &str {
        &self.default_database
    }

    /// The schema that owns unqualified names in `database` (its `current_schema()`), cached.
    pub(crate) async fn default_schema(&self, database: &str) -> Result<String> {
        {
            let schemas = self.schemas.lock().await;
            if let Some(schema) = schemas.get(database) {
                return Ok(schema.clone());
            }
        }
        let pool = self.pool(Some(database)).await?;
        let row = sqlx::query("SELECT current_schema()")
            .fetch_one(&pool)
            .await
            .map_err(map_query_error)?;
        let schema: Option<String> = row.try_get(0).unwrap_or(None);
        let schema = schema
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "public".to_string());
        self.schemas
            .lock()
            .await
            .insert(database.to_string(), schema.clone());
        Ok(schema)
    }

    /// Resolve a possibly schema-qualified object name into `(schema, bare_name)`.
    pub(crate) async fn resolve_object(
        &self,
        database: &str,
        name: &str,
    ) -> Result<(String, String)> {
        if let Some((schema, bare)) = split_qualified(name) {
            return Ok((schema.to_string(), bare.to_string()));
        }
        Ok((self.default_schema(database).await?, name.to_string()))
    }

    /// Run one statement on a pinned connection and return its first result set (or its row count).
    pub(crate) async fn run_text(&self, database: Option<&str>, sql: &str) -> Result<QueryResult> {
        let mut results = self.execute_query_many(database, sql).await?;
        if let Some(index) = results.iter().position(|result| result.has_result_set) {
            return Ok(results.swap_remove(index));
        }
        let rows_affected = results.iter().map(|result| result.rows_affected).sum();
        let statement = results
            .last()
            .map(|result| result.statement.clone())
            .unwrap_or_else(|| sql.trim().to_string());
        Ok(QueryResult {
            statement,
            columns: Vec::new(),
            rows: Vec::new(),
            rows_affected,
            has_result_set: false,
            last_insert_id: None,
            truncated: false,
        })
    }

    /// The scalar count of a query with bound values.
    async fn scalar_i64(&self, database: &str, sql: &str, binds: &[String]) -> Result<i64> {
        let pool = self.pool(Some(database)).await?;
        let mut query = sqlx::query(AssertSqlSafe(sql.to_string()));
        for bind in binds {
            query = query.bind(bind);
        }
        let row = query.fetch_one(&pool).await.map_err(map_query_error)?;
        row.try_get::<i64, _>(0).map_err(map_query_error)
    }

    /// Send `pg_cancel_backend`/`pg_terminate_backend` to one backend. The server answers
    /// `false` when the pid is gone (the session ended on its own), which is a success here —
    /// the goal state is already reached.
    async fn signal_backend(&self, pid: u64, sql: &str) -> Result<()> {
        let pool = self.pool(None).await?;
        let row = sqlx::query(AssertSqlSafe(sql.to_string()))
            .bind(pid as i32)
            .fetch_one(&pool)
            .await
            .map_err(map_query_error)?;
        row.try_get::<bool, _>(0).map_err(map_query_error)?;
        Ok(())
    }
}

/// A pinned PostgreSQL session for running a script statement by statement (see
/// [`dbear_core::ScriptSession`]). Keeping one connection checked out preserves `SET`, `BEGIN`
/// and temporary objects across the run.
struct PostgresScriptSession {
    connection: PoolConnection<Postgres>,
}

#[async_trait]
impl ScriptSession for PostgresScriptSession {
    async fn execute(&mut self, sql: &str) -> Result<QueryResult> {
        // One statement per call, run on the pinned connection. Result rows are drained but not
        // kept — the Run SQL File feature reports counts, not a grid.
        let mut rows_affected = 0u64;
        let mut stream =
            sqlx::raw_sql(AssertSqlSafe(sql.to_string())).fetch_many(&mut *self.connection);
        while let Some(item) = stream.try_next().await.map_err(map_query_error)? {
            if let Either::Left(done) = item {
                rows_affected += done.rows_affected();
            }
        }
        drop(stream);
        Ok(QueryResult {
            statement: sql.trim().to_string(),
            columns: Vec::new(),
            rows: Vec::new(),
            rows_affected,
            has_result_set: false,
            last_insert_id: None,
            truncated: false,
        })
    }

    /// The query editor runs every statement through this session, so its result sets must survive
    /// here; `execute` above is the Run SQL File path, which only needs counts.
    async fn execute_many(&mut self, sql: &str) -> Result<Vec<QueryResult>> {
        collect_results(&mut self.connection, sql).await
    }

    /// The notices the server sent while running the statements (`PostgreServerOutputReader`):
    /// each one's severity and primary message, in arrival order.
    async fn read_server_output(&mut self) -> Result<Vec<ServerMessage>> {
        Ok(self
            .connection
            .take_notices()
            .iter()
            .map(server_message)
            .collect())
    }
}

/// Maps a notice to the output viewer's record the way `PostgreServerOutputReader#dumpWarning`
/// does: the severity of its `V` field and `getMessage()`, i.e. the primary message only.
fn server_message(notice: &PgNotice) -> ServerMessage {
    ServerMessage::new(
        match notice.severity {
            PgSeverity::Panic | PgSeverity::Fatal | PgSeverity::Error => OutputSeverity::Error,
            PgSeverity::Warning => OutputSeverity::Warning,
            PgSeverity::Notice => OutputSeverity::Notice,
            PgSeverity::Debug => OutputSeverity::Debug,
            PgSeverity::Info => OutputSeverity::Info,
            PgSeverity::Log => OutputSeverity::Log,
        },
        notice.message.clone(),
    )
}

#[async_trait]
impl Connection for PostgresConnection {
    fn driver_id(&self) -> DriverId {
        DriverId::new("postgresql")
    }

    /// PostgreSQL's scanner, aware of dollar-quoted bodies (`$tag$ … $tag$`) so a function body is
    /// kept whole.
    fn split_statements(&self, sql: &str) -> Vec<String> {
        split_statements(sql)
    }

    /// Pin one pooled connection (of the target database) for the whole script, so `SET`, `BEGIN`
    /// and temporary objects survive across statements.
    async fn script_session(
        &self,
        database: Option<&str>,
    ) -> Result<Option<Box<dyn ScriptSession>>> {
        let pool = self.pool(database).await?;
        let mut connection = pool.acquire().await.map_err(map_query_error)?;
        // Notices stay on the physical connection until taken; drop whatever an earlier user of it
        // left behind so it is not shown as this script's output.
        connection.take_notices();
        Ok(Some(Box::new(PostgresScriptSession { connection })))
    }

    /// PostgreSQL reports its notices with all six severities (`PostgreOutputSeverity`).
    fn output_severities(&self) -> &'static [OutputSeverity] {
        &OutputSeverity::ALL
    }

    /// PostgreSQL resolves unqualified names through `search_path`, which is session state. Point
    /// the pinned session at the query's selected schema so `SELECT * FROM orders` finds the table
    /// the schema dropdown shows, just as Navicat does.
    async fn script_session_for(
        &self,
        database: Option<&str>,
        schema: Option<&str>,
    ) -> Result<Option<Box<dyn ScriptSession>>> {
        let Some(mut session) = self.script_session(database).await? else {
            return Ok(None);
        };
        if let Some(schema) = schema.map(str::trim).filter(|schema| !schema.is_empty()) {
            let sql = format!("SET search_path TO {}", quote_identifier(schema));
            session.execute(&sql).await?;
        }
        Ok(Some(session))
    }

    async fn list_databases(&self) -> Result<Vec<DatabaseInfo>> {
        let pool = self.pool(None).await?;
        let rows = sqlx::query(
            "SELECT datname FROM pg_database \
             WHERE datistemplate = false AND datallowconn \
             ORDER BY datname",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        let mut databases = Vec::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get(0).map_err(map_query_error)?;
            databases.push(DatabaseInfo { name });
        }
        Ok(databases)
    }

    async fn list_schemas(&self, database: &str) -> Result<Vec<String>> {
        let pool = self.pool(Some(database)).await?;
        let rows = sqlx::query(
            "SELECT nspname FROM pg_namespace \
             WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' \
             ORDER BY nspname",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        rows.iter()
            .map(|row| row.try_get(0).map_err(map_query_error))
            .collect()
    }

    /// The user schemas' sequences as `schema.name` (`pg_sequences`), the tree's 序列 leaves.
    async fn list_sequences(&self, database: &str) -> Result<Vec<String>> {
        let pool = self.pool(Some(database)).await?;
        let rows = sqlx::query(
            "SELECT schemaname || '.' || sequencename FROM pg_sequences \
             WHERE schemaname NOT LIKE 'pg\\_%' AND schemaname <> 'information_schema' \
             ORDER BY schemaname, sequencename",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        rows.iter()
            .map(|row| row.try_get(0).map_err(map_query_error))
            .collect()
    }

    async fn create_schema(&self, database: &str, schema: &str) -> Result<()> {
        let sql = format!("CREATE SCHEMA {}", quote_identifier(schema));
        self.run_text(Some(database), &sql).await.map(|_| ())
    }

    async fn drop_schema(&self, database: &str, schema: &str) -> Result<()> {
        let sql = format!("DROP SCHEMA {}", quote_identifier(schema));
        self.run_text(Some(database), &sql).await.map(|_| ())
    }

    async fn list_tables(&self, database: &str) -> Result<Vec<TableInfo>> {
        // Query the catalog rather than `information_schema.tables`, which only lists objects the
        // current user has privileges on. Names are returned `schema.name`. A partition
        // (`relkind = 'p'`) is flagged `partitioned`, and a child of one carries its parent's
        // qualified name so the navigator can nest partitions under their parent instead of
        // listing them beside it. Plain inheritance children (a non-partitioned parent) stay
        // ordinary tables.
        let pool = self.pool(Some(database)).await?;
        let rows = sqlx::query(
            "SELECT n.nspname, c.relname, c.relkind::text, \
                    COALESCE(v.is_updatable, 'NO'), \
                    COALESCE(p.prelk, ''), COALESCE(p.pname, ''), COALESCE(p.pschem, '') \
             FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN information_schema.views v \
               ON v.table_schema = n.nspname AND v.table_name = c.relname \
             LEFT JOIN LATERAL ( \
               SELECT pc.relkind::text AS prelk, pc.relname AS pname, pn.nspname AS pschem \
               FROM pg_inherits i \
               JOIN pg_class pc ON pc.oid = i.inhparent \
               JOIN pg_namespace pn ON pn.oid = pc.relnamespace \
               WHERE i.inhrelid = c.oid \
               ORDER BY i.inhseqno LIMIT 1 \
             ) p ON true \
             WHERE n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' \
               AND c.relkind IN ('r','p','v','m','f') \
             ORDER BY n.nspname, c.relname",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;

        let mut tables = Vec::with_capacity(rows.len());
        for row in rows {
            let schema: String = row.try_get(0).map_err(map_query_error)?;
            let name: String = row.try_get(1).map_err(map_query_error)?;
            let relkind: String = row.try_get(2).map_err(map_query_error)?;
            let updatable: String = row.try_get(3).unwrap_or_default();
            let parent_relkind: String = row.try_get(4).unwrap_or_default();
            let parent_name: String = row.try_get(5).unwrap_or_default();
            let parent_schema: String = row.try_get(6).unwrap_or_default();
            let kind = match relkind.as_str() {
                "v" | "m" | "f" => ObjectKind::View,
                _ => ObjectKind::Table,
            };
            // DBeaver keeps materialized views in their own folder; a foreign table (`f`) stays
            // among the plain views.
            let materialized = relkind == "m";
            // Only a partitioned parent (`relkind = 'p'`) makes this row a partition;
            // traditional-inheritance children remain standalone tables.
            let partition_of = if parent_relkind == "p" {
                Some(format!("{parent_schema}.{parent_name}"))
            } else {
                None
            };
            tables.push(TableInfo {
                name: format!("{schema}.{name}"),
                kind,
                updatable: kind == ObjectKind::View && updatable.eq_ignore_ascii_case("YES"),
                materialized,
                partitioned: relkind == "p",
                partition_of,
            });
        }
        Ok(tables)
    }

    async fn search_metadata(
        &self,
        database: Option<&str>,
        pattern: &str,
        kinds: MetadataSearch,
        limit: usize,
    ) -> Result<Vec<MetadataHit>> {
        // One database, or every database the server exposes. Databases that refuse a
        // connection are skipped: the sweep is best-effort, one unreadable database should
        // not hide the hits in the rest.
        let databases: Vec<String> = match database.map(str::trim).filter(|d| !d.is_empty()) {
            Some(name) => vec![name.to_string()],
            None => match self.list_databases().await {
                Ok(list) => list.into_iter().map(|db| db.name).collect(),
                Err(_) => Vec::new(),
            },
        };
        let like = format!("%{}%", like_pattern(pattern));
        let mut hits = Vec::new();
        for database in &databases {
            let Ok(pool) = self.pool(Some(database)).await else {
                continue;
            };
            if (kinds.tables || kinds.views) && hits.len() < limit {
                let relkinds = match (kinds.tables, kinds.views) {
                    (true, true) => "('r','p','v','m','f')",
                    (true, false) => "('r','p')",
                    (false, true) => "('v','m','f')",
                    (false, false) => unreachable!(),
                };
                let sql = format!(
                    "SELECT n.nspname, c.relname, c.relkind::text, \
                            obj_description(c.oid, 'pg_class') \
                     FROM pg_class c \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' \
                       AND c.relkind IN {relkinds} \
                       AND c.relname ILIKE $1 \
                     ORDER BY n.nspname, c.relname LIMIT $2"
                );
                let rows = sqlx::query(AssertSqlSafe(sql))
                    .bind(&like)
                    .bind((limit - hits.len()) as i64)
                    .fetch_all(&pool)
                    .await
                    .map_err(map_query_error)?;
                for row in rows {
                    let schema: String = row.try_get(0).map_err(map_query_error)?;
                    let object: String = row.try_get(1).map_err(map_query_error)?;
                    let relkind: String = row.try_get(2).map_err(map_query_error)?;
                    let comment: Option<String> = row.try_get(3).unwrap_or(None);
                    let kind = match relkind.as_str() {
                        "v" | "m" | "f" => MetadataHitKind::View,
                        _ => MetadataHitKind::Table,
                    };
                    hits.push(MetadataHit {
                        kind,
                        database: database.clone(),
                        schema: Some(schema),
                        container: None,
                        name: object,
                        comment,
                    });
                }
            }
            if kinds.columns && hits.len() < limit {
                let sql = "SELECT n.nspname, c.relname, a.attname, \
                                  col_description(c.oid, a.attnum) \
                           FROM pg_attribute a \
                           JOIN pg_class c ON c.oid = a.attrelid \
                           JOIN pg_namespace n ON n.oid = c.relnamespace \
                           WHERE n.nspname NOT LIKE 'pg\\_%' \
                             AND n.nspname <> 'information_schema' \
                             AND c.relkind IN ('r','p','v','m','f') \
                             AND a.attnum > 0 AND NOT a.attisdropped \
                             AND a.attname ILIKE $1 \
                           ORDER BY n.nspname, c.relname, a.attnum LIMIT $2";
                let rows = sqlx::query(sql)
                    .bind(&like)
                    .bind((limit - hits.len()) as i64)
                    .fetch_all(&pool)
                    .await
                    .map_err(map_query_error)?;
                for row in rows {
                    let schema: String = row.try_get(0).map_err(map_query_error)?;
                    let table: String = row.try_get(1).map_err(map_query_error)?;
                    let column: String = row.try_get(2).map_err(map_query_error)?;
                    let comment: Option<String> = row.try_get(3).unwrap_or(None);
                    hits.push(MetadataHit {
                        kind: MetadataHitKind::Column,
                        database: database.clone(),
                        schema: Some(schema),
                        container: Some(table),
                        name: column,
                        comment,
                    });
                }
            }
            if kinds.routines && hits.len() < limit {
                let sql = "SELECT n.nspname, p.proname \
                           FROM pg_proc p \
                           JOIN pg_namespace n ON n.oid = p.pronamespace \
                           WHERE n.nspname NOT LIKE 'pg\\_%' \
                             AND n.nspname <> 'information_schema' \
                             AND p.proname ILIKE $1 \
                           ORDER BY n.nspname, p.proname LIMIT $2";
                let rows = sqlx::query(sql)
                    .bind(&like)
                    .bind((limit - hits.len()) as i64)
                    .fetch_all(&pool)
                    .await
                    .map_err(map_query_error)?;
                for row in rows {
                    let schema: String = row.try_get(0).map_err(map_query_error)?;
                    let name: String = row.try_get(1).map_err(map_query_error)?;
                    hits.push(MetadataHit {
                        kind: MetadataHitKind::Routine,
                        database: database.clone(),
                        schema: Some(schema),
                        container: None,
                        name,
                        comment: None,
                    });
                }
            }
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    async fn columns(&self, database: &str, table: &str) -> Result<Vec<ColumnInfo>> {
        let (schema, table) = self.resolve_object(database, table).await?;
        let pool = self.pool(Some(database)).await?;
        let features = self.catalog_features();
        // `attidentity` arrived in PostgreSQL 10 and `attgenerated` in 12; older servers report
        // the flags as constants instead (a serial default still marks auto-increment).
        let identity = if features.identity {
            "a.attidentity <> ''"
        } else {
            "false"
        };
        let generated = if features.generated_columns {
            "a.attgenerated <> ''"
        } else {
            "false"
        };
        let sql = format!(
            "SELECT a.attname, \
                    format_type(a.atttypid, a.atttypmod) AS data_type, \
                    NOT a.attnotnull AS nullable, \
                    col_description(a.attrelid, a.attnum) AS comment, \
                    EXISTS (SELECT 1 FROM pg_index i \
                            WHERE i.indrelid = a.attrelid AND i.indisprimary \
                              AND a.attnum = ANY(i.indkey)) AS primary_key, \
                    ({identity} \
                     OR COALESCE(pg_get_expr(d.adbin, d.adrelid) LIKE 'nextval(%', false)) \
                        AS auto_increment, \
                    {generated} AS generated, \
                    a.atttypid::int8 AS type_oid, \
                    COALESCE(t.typtype::text, '') AS type_type, \
                    COALESCE(t.typcategory::text, '') AS type_category \
             FROM pg_attribute a \
             JOIN pg_class c ON c.oid = a.attrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
             LEFT JOIN pg_type t ON t.oid = a.atttypid \
             WHERE n.nspname = $1 AND c.relname = $2 \
               AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY a.attnum"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(&schema)
            .bind(&table)
            .fetch_all(&pool)
            .await
            .map_err(map_query_error)?;

        let mut columns = Vec::with_capacity(rows.len());
        let mut complex_candidates: Vec<(usize, i64)> = Vec::new();
        for row in &rows {
            let index = columns.len();
            let type_type: String = row.try_get(8).unwrap_or_default();
            let type_category: String = row.try_get(9).unwrap_or_default();
            let type_oid: i64 = row.try_get(7).unwrap_or(0);
            if type_oid != 0 && (type_category == "A" || type_type == "c" || type_type == "d") {
                complex_candidates.push((index, type_oid));
            }
            columns.push(ColumnInfo {
                name: row.try_get(0).map_err(map_query_error)?,
                data_type: row.try_get(1).map_err(map_query_error)?,
                nullable: row.try_get(2).unwrap_or(true),
                primary_key: row.try_get(4).unwrap_or(false),
                auto_increment: row.try_get(5).unwrap_or(false),
                generated: row.try_get(6).unwrap_or(false),
                comment: row.try_get(3).unwrap_or(None).unwrap_or_default(),
                complex: None,
            });
        }
        if !complex_candidates.is_empty() {
            let mut connection = pool.acquire().await.map_err(map_query_error)?;
            let oids: Vec<i64> = complex_candidates.iter().map(|&(_, oid)| oid).collect();
            let resolved = crate::complex::resolve_types(&mut connection, &oids).await;
            crate::complex::apply_resolved(&mut columns, &complex_candidates, &resolved);
        }
        Ok(columns)
    }

    async fn fetch_page(
        &self,
        database: &str,
        table: &str,
        page: PageRequest,
    ) -> Result<TablePage> {
        let columns = self.columns(database, table).await?;
        let (schema, bare) = self.resolve_object(database, table).await?;
        let qualified = qualify(&schema, &bare);
        let (filter_where, mut binds) = filter_clause(&page.filter, &columns);
        let filter_binds = binds.clone();
        let seek = seek_clause(&page.seek, &columns, &mut binds);
        let where_clause = match (filter_where.is_empty(), seek.is_empty()) {
            (false, false) => format!("{filter_where} AND {seek}"),
            (false, true) => filter_where.clone(),
            (true, false) => format!(" WHERE {seek}"),
            (true, true) => String::new(),
        };

        let total_rows = if page.skip_total {
            None
        } else {
            self.scalar_i64(
                database,
                &format!("SELECT count(*) FROM {qualified}{filter_where}"),
                &filter_binds,
            )
            .await
            .ok()
            .map(|value| value.max(0) as u64)
        };

        let sql = build_fetch_page_sql(&qualified, &columns, &page, &where_clause);
        let pool = self.pool(Some(database)).await?;
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for bind in &binds {
            query = query.bind(bind);
        }
        let decoders: Vec<_> = columns
            .iter()
            .map(|column| format_type_decoder(&column.data_type))
            .collect();
        // Decode each driver row as it arrives instead of first materialising the whole page's
        // `PgRow`s and then building a second page of cells.
        let mut stream = query.fetch(&pool);
        let mut decoded = Vec::new();
        while let Some(row) = stream.try_next().await.map_err(map_query_error)? {
            let mut values = Vec::with_capacity(columns.len());
            for (index, decoder) in decoders.iter().enumerate() {
                let value = row
                    .try_get::<Option<String>, _>(index)
                    .unwrap_or(None)
                    .map(|text| decoder.decode(text))
                    .unwrap_or(CellValue::Null);
                values.push(value);
            }
            decoded.push(values);
        }

        Ok(TablePage {
            columns,
            rows: decoded,
            page: page.page,
            page_size: page.page_size,
            total_rows,
            row_keys: Vec::new(),
        })
    }

    async fn count_rows(
        &self,
        database: &str,
        table: &str,
        filter: &[FilterNode],
    ) -> Result<Option<u64>> {
        let columns = self.columns(database, table).await?;
        let (schema, bare) = self.resolve_object(database, table).await?;
        let qualified = qualify(&schema, &bare);
        let (where_clause, binds) = filter_clause(filter, &columns);
        let total = self
            .scalar_i64(
                database,
                &format!("SELECT count(*) FROM {qualified}{where_clause}"),
                &binds,
            )
            .await?;
        Ok(Some(total.max(0) as u64))
    }

    async fn update_rows(&self, database: &str, table: &str, updates: &[RowUpdate]) -> Result<()> {
        self.run_row_changes(
            database,
            table,
            &RowChanges {
                updates: updates.to_vec(),
                ..RowChanges::default()
            },
        )
        .await
    }

    async fn insert_rows(&self, database: &str, table: &str, rows: &[RowInsert]) -> Result<()> {
        self.run_row_changes(
            database,
            table,
            &RowChanges {
                inserts: rows.to_vec(),
                ..RowChanges::default()
            },
        )
        .await
    }

    async fn delete_rows(
        &self,
        database: &str,
        table: &str,
        keys: &[Vec<(String, Option<String>)>],
    ) -> Result<()> {
        self.run_row_changes(
            database,
            table,
            &RowChanges {
                deletes: keys.to_vec(),
                ..RowChanges::default()
            },
        )
        .await
    }

    async fn apply_row_changes(
        &self,
        database: &str,
        table: &str,
        changes: &RowChanges,
    ) -> Result<()> {
        self.run_row_changes(database, table, changes).await
    }

    async fn execute_query(&self, database: Option<&str>, sql: &str) -> Result<QueryResult> {
        self.run_text(database, sql).await
    }

    async fn execute_query_many(
        &self,
        database: Option<&str>,
        sql: &str,
    ) -> Result<Vec<QueryResult>> {
        let pool = self.pool(database).await?;
        let mut connection = pool.acquire().await.map_err(map_query_error)?;
        collect_results(&mut connection, sql).await
    }

    async fn create_database(&self, name: &str, options: &DatabaseOptions) -> Result<()> {
        let sql = self.create_database_sql(name, options);
        let database = self.maintenance_database(name);
        self.run_text(Some(&database), &sql).await.map(|_| ())
    }

    fn create_database_sql(&self, name: &str, options: &DatabaseOptions) -> String {
        let mut sql = format!("CREATE DATABASE {}", quote_identifier(name));
        sql.push_str(" WITH TEMPLATE template0");
        if let Some(charset) = non_empty(&options.charset) {
            sql.push_str(&format!(
                " ENCODING {}",
                crate::helpers::quote_literal(charset)
            ));
        }
        if let Some(collation) = non_empty(&options.collation) {
            let literal = crate::helpers::quote_literal(collation);
            sql.push_str(&format!(" LC_COLLATE {literal} LC_CTYPE {literal}"));
        }
        if let Some(owner) = non_empty(&options.owner) {
            sql.push_str(&format!(" OWNER {}", quote_identifier(owner)));
        }
        sql
    }

    async fn drop_database(&self, name: &str) -> Result<()> {
        let sql = format!("DROP DATABASE {}", quote_identifier(name));
        let database = self.maintenance_database(name);
        self.run_text(Some(&database), &sql).await.map(|_| ())
    }

    async fn drop_table(&self, database: &str, table: &str) -> Result<()> {
        let (schema, bare) = self.resolve_object(database, table).await?;
        let sql = format!("DROP TABLE {}", qualify(&schema, &bare));
        self.run_text(Some(database), &sql).await.map(|_| ())
    }

    async fn empty_table(&self, database: &str, table: &str) -> Result<()> {
        let (schema, bare) = self.resolve_object(database, table).await?;
        let sql = format!("DELETE FROM {}", qualify(&schema, &bare));
        self.run_text(Some(database), &sql).await.map(|_| ())
    }

    async fn truncate_table(&self, database: &str, table: &str) -> Result<()> {
        let (schema, bare) = self.resolve_object(database, table).await?;
        let sql = format!("TRUNCATE TABLE {}", qualify(&schema, &bare));
        self.run_text(Some(database), &sql).await.map(|_| ())
    }

    async fn rename_table(&self, database: &str, table: &str, new_name: &str) -> Result<()> {
        let (schema, bare) = self.resolve_object(database, table).await?;
        // The new name may carry a schema prefix; only the bare name is used by `RENAME TO`.
        let new_bare = split_qualified(new_name)
            .map(|(_, bare)| bare)
            .unwrap_or(new_name);
        let sql = format!(
            "ALTER TABLE {} RENAME TO {}",
            qualify(&schema, &bare),
            quote_identifier(new_bare)
        );
        self.run_text(Some(database), &sql).await.map(|_| ())
    }

    async fn database_options(&self, name: &str) -> Result<DatabaseOptions> {
        let pool = self.pool(None).await?;
        let row = sqlx::query(
            "SELECT pg_encoding_to_char(encoding), datcollate, datctype, \
                    pg_get_userbyid(datdba) \
             FROM pg_database WHERE datname = $1",
        )
        .bind(name)
        .fetch_one(&pool)
        .await
        .map_err(map_query_error)?;
        Ok(DatabaseOptions {
            charset: row.try_get(0).unwrap_or_default(),
            collation: row.try_get(1).unwrap_or_default(),
            owner: row.try_get(3).unwrap_or_default(),
            ..Default::default()
        })
    }

    async fn database_owners(&self) -> Result<Vec<String>> {
        let pool = self.pool(None).await?;
        let rows = sqlx::query("SELECT rolname FROM pg_roles ORDER BY rolname")
            .fetch_all(&pool)
            .await
            .map_err(map_query_error)?;
        rows.iter()
            .map(|row| row.try_get(0).map_err(map_query_error))
            .collect()
    }

    async fn server_version(&self) -> Result<String> {
        let pool = self.pool(None).await?;
        let row = sqlx::query("SHOW server_version")
            .fetch_one(&pool)
            .await
            .map_err(map_query_error)?;
        row.try_get(0).map_err(map_query_error)
    }

    async fn session_count(&self) -> Result<u64> {
        let pool = self.pool(None).await?;
        let row = sqlx::query(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname IS NOT NULL AND pid <> pg_backend_pid()",
        )
        .fetch_one(&pool)
        .await
        .map_err(map_query_error)?;
        Ok(row.try_get::<i64, _>(0).unwrap_or(0).max(0) as u64)
    }

    async fn list_catalog(&self, database: Option<&str>, kind: CatalogKind) -> Result<CatalogList> {
        // Every listing casts its cells to text (booleans pre-rendered as `✓`/`—`), so one
        // generic reader covers them all; the page layer owns the localized headers.
        let collations_sql = if self.catalog_features().collation_provider {
            "SELECT collname, collprovider::text FROM pg_collation ORDER BY 1"
        } else {
            // PostgreSQL 9.x has no `collprovider`; ICU entries are marked by `collencoding = -1`
            // (the same fallback `collations()` uses).
            "SELECT collname, CASE collencoding WHEN -1 THEN 'i' ELSE 'c' END \
             FROM pg_collation ORDER BY 1"
        };
        let (sql, columns) = match kind {
            CatalogKind::EventTriggers => (
                "SELECT evtname, evtevent, \
                        CASE evtenabled WHEN 'O' THEN '✓' ELSE '—' END \
                 FROM pg_event_trigger ORDER BY 1",
                3,
            ),
            CatalogKind::Extensions => (
                "SELECT e.extname, e.extversion, n.nspname, COALESCE(d.description, '') \
                 FROM pg_extension e \
                 JOIN pg_namespace n ON n.oid = e.extnamespace \
                 LEFT JOIN pg_description d \
                        ON d.objoid = e.oid AND d.classoid = 'pg_extension'::regclass \
                 ORDER BY 1",
                4,
            ),
            CatalogKind::Tablespaces => (
                "SELECT spcname, pg_get_userbyid(spcowner), \
                        pg_size_pretty(pg_tablespace_size(oid)) \
                 FROM pg_tablespace ORDER BY 1",
                3,
            ),
            CatalogKind::AccessMethods => ("SELECT amname, amtype::text FROM pg_am ORDER BY 1", 2),
            // `pg_encoding` is not a queryable table on modern servers; the conversion catalog
            // enumerates every encoding the server knows (41 entries on 16).
            CatalogKind::Encodings => (
                "SELECT DISTINCT pg_encoding_to_char(conforencoding) \
                 FROM pg_conversion ORDER BY 1",
                1,
            ),
            CatalogKind::Collations => (collations_sql, 2),
            CatalogKind::Languages => (
                "SELECT lanname, CASE lanpltrusted WHEN true THEN '✓' ELSE '—' END \
                 FROM pg_language WHERE lanispl OR lanname IN ('sql', 'internal', 'c') \
                 ORDER BY 1",
                2,
            ),
            CatalogKind::AvailableExtensions => (
                "SELECT name, default_version, COALESCE(installed_version, '') \
                 FROM pg_available_extensions ORDER BY 1",
                3,
            ),
            CatalogKind::Oracle(_) => {
                return Err(Error::Query(
                    "This engine does not support Oracle catalog listings.".into(),
                ));
            }
            CatalogKind::DatabaseInfo => {
                // Key/value facts about the selected database; the keys are stable English
                // strings the page layer translates (see `catalog_info_key_label`).
                let pool = self.pool(database).await?;
                let row = sqlx::query(
                    "SELECT version(), current_setting('server_encoding'), d.datcollate, \
                            pg_size_pretty(pg_database_size(d.oid)), \
                            pg_get_userbyid(d.datdba), d.datallowconn::text, \
                            d.datconnlimit::text \
                     FROM pg_database d WHERE d.datname = current_database()",
                )
                .fetch_one(&pool)
                .await
                .map_err(map_query_error)?;
                let value = |index: usize| -> String {
                    row.try_get::<Option<String>, _>(index)
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                };
                return Ok(CatalogList {
                    rows: vec![
                        vec!["Version".into(), value(0)],
                        vec!["ServerEncoding".into(), value(1)],
                        vec!["Collation".into(), value(2)],
                        vec!["Size".into(), value(3)],
                        vec!["Owner".into(), value(4)],
                        vec!["AllowConnection".into(), value(5)],
                        vec!["ConnectionLimit".into(), value(6)],
                    ],
                });
            }
        };
        let pool = self.pool(database).await?;
        let rows = sqlx::query(sql)
            .fetch_all(&pool)
            .await
            .map_err(map_query_error)?;
        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut values = Vec::with_capacity(columns);
            for index in 0..columns {
                values.push(
                    row.try_get::<Option<String>, _>(index)
                        .map_err(map_query_error)?
                        .unwrap_or_default(),
                );
            }
            list.push(values);
        }
        Ok(CatalogList { rows: list })
    }

    async fn list_sessions(&self) -> Result<Vec<SessionInfo>> {
        let pool = self.pool(None).await?;
        let rows = sqlx::query(
            "SELECT pid, COALESCE(usename, ''), COALESCE(application_name, ''), \
                    COALESCE(client_addr::text, ''), COALESCE(state, ''), \
                    COALESCE(wait_event_type, ''), \
                    COALESCE(to_char(backend_start, 'YYYY-MM-DD HH24:MI:SS'), ''), \
                    COALESCE(query, '') \
             FROM pg_stat_activity WHERE pid <> pg_backend_pid() \
             ORDER BY backend_start",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            let text = |index: usize| -> String {
                row.try_get::<Option<String>, _>(index)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            sessions.push(SessionInfo {
                pid: row.try_get::<i32, _>(0).unwrap_or(0).max(0) as u64,
                user: text(1),
                application: text(2),
                client: text(3),
                state: text(4),
                wait_event: text(5),
                started: text(6),
                query: text(7),
            });
        }
        Ok(sessions)
    }

    async fn cancel_session(&self, pid: u64) -> Result<()> {
        self.signal_backend(pid, "SELECT pg_cancel_backend($1)")
            .await
    }

    async fn terminate_session(&self, pid: u64) -> Result<()> {
        self.signal_backend(pid, "SELECT pg_terminate_backend($1)")
            .await
    }

    async fn list_locks(&self) -> Result<Vec<LockInfo>> {
        let pool = self.pool(None).await?;
        // The relation target resolves through pg_class instead of `::regclass`, whose cast
        // errors when the locked relation is not visible in the current database (e.g. a lock
        // left behind by a prepared transaction).
        let rows = sqlx::query(
            "SELECT l.pid, l.locktype, \
                    COALESCE((SELECT n.nspname || '.' || c.relname FROM pg_class c \
                              JOIN pg_namespace n ON n.oid = c.relnamespace \
                              WHERE c.oid = l.relation), ''), \
                    l.mode, l.granted, COALESCE(a.usename, ''), COALESCE(a.query, '') \
             FROM pg_locks l \
             LEFT JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE a.datname = current_database() OR a.pid IS NULL \
             ORDER BY l.granted ASC, l.pid",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        let mut locks = Vec::with_capacity(rows.len());
        for row in rows {
            let text = |index: usize| -> String {
                row.try_get::<Option<String>, _>(index)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            locks.push(LockInfo {
                pid: row.try_get::<i32, _>(0).unwrap_or(0).max(0) as u64,
                lock_type: text(1),
                target: text(2),
                mode: text(3),
                granted: row.try_get::<bool, _>(4).unwrap_or(false),
                user: text(5),
                query: text(6),
            });
        }
        Ok(locks)
    }

    async fn table_status(&self, database: &str, table: &str) -> Result<TableStatus> {
        let (schema, bare) = self.resolve_object(database, table).await?;
        let pool = self.pool(Some(database)).await?;
        let row = sqlx::query(
            "SELECT GREATEST(c.reltuples, 0)::bigint, \
                    pg_total_relation_size(c.oid), \
                    pg_relation_size(c.oid), \
                    pg_indexes_size(c.oid), \
                    obj_description(c.oid, 'pg_class') \
             FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2",
        )
        .bind(&schema)
        .bind(&bare)
        .fetch_optional(&pool)
        .await
        .map_err(map_query_error)?;
        let Some(row) = row else {
            return Ok(TableStatus::default());
        };
        Ok(TableStatus {
            engine: Some("PostgreSQL".to_string()),
            rows: row
                .try_get::<i64, _>(0)
                .ok()
                .map(|value| value.max(0) as u64),
            data_length: row
                .try_get::<i64, _>(1)
                .ok()
                .map(|value| value.max(0) as u64),
            index_length: row
                .try_get::<i64, _>(3)
                .ok()
                .map(|value| value.max(0) as u64),
            comment: row.try_get(4).unwrap_or(None),
            ..Default::default()
        })
    }

    async fn table_statuses(&self, database: &str) -> Result<Vec<(String, TableStatus)>> {
        let pool = self.pool(Some(database)).await?;
        let rows = sqlx::query(
            "SELECT n.nspname, c.relname, GREATEST(c.reltuples, 0)::bigint, \
                    pg_total_relation_size(c.oid), pg_relation_size(c.oid), \
                    pg_indexes_size(c.oid), obj_description(c.oid, 'pg_class') \
             FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ('r','p') \
               AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' \
             ORDER BY n.nspname, c.relname",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        Ok(rows
            .iter()
            .map(|row| {
                let schema: String = row.try_get(0).unwrap_or_default();
                let name: String = row.try_get(1).unwrap_or_default();
                (
                    format!("{schema}.{name}"),
                    TableStatus {
                        engine: Some("PostgreSQL".to_string()),
                        rows: row
                            .try_get::<i64, _>(2)
                            .ok()
                            .map(|value| value.max(0) as u64),
                        data_length: row
                            .try_get::<i64, _>(3)
                            .ok()
                            .map(|value| value.max(0) as u64),
                        // `pg_total_relation_size` already includes the indexes and TOAST, so
                        // this is the total the navigator shows (the catalog `data_length`
                        // above intentionally keeps the same total semantics).
                        total_size: row
                            .try_get::<i64, _>(3)
                            .ok()
                            .map(|value| value.max(0) as u64),
                        index_length: row
                            .try_get::<i64, _>(5)
                            .ok()
                            .map(|value| value.max(0) as u64),
                        comment: row.try_get(6).unwrap_or(None),
                        ..Default::default()
                    },
                )
            })
            .collect())
    }

    async fn optimization_snapshot(&self, database: &str) -> Result<OptimizationSnapshot> {
        let pool = self.pool(Some(database)).await?;
        let count = |row: &sqlx::postgres::PgRow, index: usize| -> u64 {
            row.try_get::<i64, _>(index)
                .ok()
                .map(|value| value.max(0) as u64)
                .unwrap_or(0)
        };
        let text = |row: &sqlx::postgres::PgRow, index: usize| -> String {
            row.try_get::<Option<String>, _>(index)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let timestamp = |row: &sqlx::postgres::PgRow, index: usize| -> Option<String> {
            row.try_get::<Option<String>, _>(index)
                .ok()
                .flatten()
                .filter(|value| !value.is_empty())
        };

        let table_rows = sqlx::query(
            "SELECT n.nspname, c.relname, GREATEST(c.reltuples, 0)::bigint, \
                    COALESCE(s.n_live_tup, 0)::bigint, COALESCE(s.n_dead_tup, 0)::bigint, \
                    COALESCE(s.n_mod_since_analyze, 0)::bigint, \
                    COALESCE(s.seq_scan, 0)::bigint, COALESCE(s.idx_scan, 0)::bigint, \
                    pg_total_relation_size(c.oid)::bigint, pg_table_size(c.oid)::bigint, \
                    pg_indexes_size(c.oid)::bigint, \
                    to_char(s.last_vacuum, 'YYYY-MM-DD HH24:MI:SS'), \
                    to_char(s.last_autovacuum, 'YYYY-MM-DD HH24:MI:SS'), \
                    to_char(s.last_analyze, 'YYYY-MM-DD HH24:MI:SS'), \
                    to_char(s.last_autoanalyze, 'YYYY-MM-DD HH24:MI:SS') \
             FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_stat_user_tables s ON s.relid = c.oid \
             WHERE c.relkind IN ('r','p') \
               AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' \
             ORDER BY n.nspname, c.relname",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        let tables = table_rows
            .iter()
            .map(|row| OptimizationTableStats {
                schema: text(row, 0),
                table: text(row, 1),
                row_estimate: count(row, 2),
                live_tuples: count(row, 3),
                dead_tuples: count(row, 4),
                mod_since_analyze: count(row, 5),
                seq_scan: count(row, 6),
                idx_scan: count(row, 7),
                total_bytes: count(row, 8),
                table_bytes: count(row, 9),
                index_bytes: count(row, 10),
                last_vacuum: timestamp(row, 11),
                last_autovacuum: timestamp(row, 12),
                last_analyze: timestamp(row, 13),
                last_autoanalyze: timestamp(row, 14),
            })
            .collect();

        // PostgreSQL 11 split INCLUDE columns from key columns (`indnkeyatts`); older servers
        // treat every index attribute as a key column. One row per index attribute is assembled
        // into the ordered key/include lists.
        let key_count = if self.features.index_include_columns {
            "ix.indnkeyatts"
        } else {
            "ix.indnatts"
        };
        let index_sql = format!(
            "SELECT n.nspname, t.relname, i.relname, \
                    pg_relation_size(i.oid)::bigint, COALESCE(si.idx_scan, 0)::bigint, \
                    ix.indisunique, ix.indisprimary, ix.indisvalid, ix.indisready, \
                    COALESCE(am.amname, ''), \
                    COALESCE(pg_get_expr(ix.indpred, ix.indrelid), ''), \
                    COALESCE(con.conname, ''), \
                    k.ord, COALESCE(a.attname, ''), \
                    (ix.indkey[k.ord - 1] = 0), \
                    (k.ord <= {key_count}), \
                    (ix.indoption[k.ord - 1] & 1) = 1, \
                    COALESCE(opc.opcname, '') \
             FROM pg_index ix \
             JOIN pg_class t ON t.oid = ix.indrelid \
             JOIN pg_class i ON i.oid = ix.indexrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             LEFT JOIN pg_am am ON am.oid = i.relam \
             LEFT JOIN pg_stat_user_indexes si ON si.indexrelid = i.oid \
             LEFT JOIN pg_constraint con ON con.conindid = i.oid AND con.contype IN ('p','u','x') \
             CROSS JOIN generate_series(1, ix.indnatts) AS k(ord) \
             LEFT JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = ix.indkey[k.ord - 1] \
             LEFT JOIN pg_opclass opc ON opc.oid = ix.indclass[k.ord - 1] \
             WHERE t.relkind IN ('r','p') \
               AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' \
             ORDER BY n.nspname, t.relname, i.relname, k.ord"
        );
        let index_rows = sqlx::query(AssertSqlSafe(index_sql))
            .fetch_all(&pool)
            .await
            .map_err(map_query_error)?;
        let mut indexes: Vec<OptimizationIndexStats> = Vec::new();
        for row in &index_rows {
            let schema = text(row, 0);
            let table = text(row, 1);
            let index = text(row, 2);
            let starts_new = indexes.last().is_none_or(|last| {
                last.schema != schema || last.table != table || last.index != index
            });
            if starts_new {
                indexes.push(OptimizationIndexStats {
                    schema: schema.clone(),
                    table: table.clone(),
                    index: index.clone(),
                    index_bytes: count(row, 3),
                    idx_scan: count(row, 4),
                    is_unique: row.try_get::<bool, _>(5).unwrap_or(false),
                    is_primary: row.try_get::<bool, _>(6).unwrap_or(false),
                    is_valid: row.try_get::<bool, _>(7).unwrap_or(false),
                    is_ready: row.try_get::<bool, _>(8).unwrap_or(false),
                    has_expression: false,
                    access_method: text(row, 9),
                    key_columns: Vec::new(),
                    include_columns: Vec::new(),
                    predicate: text(row, 10),
                    constraint_name: text(row, 11),
                });
            }
            let current = indexes.last_mut().expect("index row starts an entry");
            let is_expression = row.try_get::<bool, _>(14).unwrap_or(false);
            let is_key = row.try_get::<bool, _>(15).unwrap_or(true);
            let name = text(row, 13);
            if is_expression {
                current.has_expression = true;
            }
            if is_key {
                current.key_columns.push(OptimizationIndexColumn {
                    name,
                    descending: row.try_get::<bool, _>(16).unwrap_or(false),
                    operator_class: text(row, 17),
                });
            } else {
                current.include_columns.push(name);
            }
        }

        let foreign_key_rows = sqlx::query(
            "SELECT n.nspname, c.relname, con.conname, \
                    (SELECT array_agg(a.attname ORDER BY k.ord) \
                     FROM generate_series(1, array_length(con.conkey, 1)) AS k(ord) \
                     JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = con.conkey[k.ord]) \
             FROM pg_constraint con \
             JOIN pg_class c ON c.oid = con.conrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE con.contype = 'f' AND c.relkind IN ('r','p') \
               AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' \
             ORDER BY n.nspname, c.relname, con.conname",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        let foreign_keys = foreign_key_rows
            .iter()
            .map(|row| OptimizationForeignKeyStats {
                schema: text(row, 0),
                table: text(row, 1),
                constraint_name: text(row, 2),
                columns: row.try_get::<Vec<String>, _>(3).unwrap_or_default(),
            })
            .collect();

        let stats_reset = sqlx::query(
            "SELECT to_char(stats_reset, 'YYYY-MM-DD HH24:MI:SS') \
             FROM pg_stat_database WHERE datname = current_database()",
        )
        .fetch_optional(&pool)
        .await
        .map_err(map_query_error)?
        .and_then(|row| timestamp(&row, 0));

        Ok(OptimizationSnapshot {
            tables,
            indexes,
            foreign_keys,
            stats_reset,
        })
    }

    async fn object_ddl(
        &self,
        database: &str,
        name: &str,
        is_view: bool,
    ) -> Result<Option<String>> {
        if is_view {
            let definition = crate::view::view_definition(self, database, name).await?;
            return Ok(definition.map(|definition| {
                let (schema, bare) = split_qualified(name)
                    .map(|(schema, bare)| (schema.to_string(), bare.to_string()))
                    .unwrap_or_else(|| ("public".to_string(), name.to_string()));
                format!("CREATE VIEW {} AS\n{definition}", qualify(&schema, &bare))
            }));
        }
        match self.table_schema(database, name).await {
            Ok(schema) => Ok(Some(self.table_schema_sql(database, name, None, &schema))),
            Err(_) => Ok(None),
        }
    }

    async fn character_sets(&self) -> Result<Vec<String>> {
        let pool = self.pool(None).await?;
        let rows = sqlx::query(
            "SELECT pg_encoding_to_char(i) FROM generate_series(0, 50) AS i \
             WHERE pg_encoding_to_char(i) <> '' ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        rows.iter()
            .map(|row| row.try_get(0).map_err(map_query_error))
            .collect()
    }

    async fn collations(&self) -> Result<Vec<String>> {
        // `LC_COLLATE` wants a libc locale string (`collcollate`), not `collname`. ICU entries are
        // excluded because their locale names are not valid `LC_COLLATE` values. PostgreSQL 10
        // added `collprovider`; older servers mark ICU entries with `collencoding = -1`.
        let pool = self.pool(None).await?;
        let provider = if self.catalog_features().collation_provider {
            "AND collprovider = 'c'"
        } else {
            "AND collencoding <> -1"
        };
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT DISTINCT collcollate FROM pg_collation \
             WHERE collcollate <> '' {provider} ORDER BY 1"
        )))
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        rows.iter()
            .map(|row| row.try_get(0).map_err(map_query_error))
            .collect()
    }

    async fn alter_database_options(
        &self,
        name: &str,
        original: &DatabaseOptions,
        modified: &DatabaseOptions,
    ) -> Result<()> {
        if modified.charset != original.charset && !modified.charset.trim().is_empty() {
            return Err(Error::Query(
                "PostgreSQL does not allow changing a database's encoding after creation"
                    .to_string(),
            ));
        }
        if modified.collation != original.collation && !modified.collation.trim().is_empty() {
            return Err(Error::Query(
                "PostgreSQL does not allow changing a database's collation after creation"
                    .to_string(),
            ));
        }
        if modified.owner != original.owner
            && let Some(owner) = non_empty(&modified.owner)
        {
            let sql = format!(
                "ALTER DATABASE {} OWNER TO {}",
                quote_identifier(name),
                quote_identifier(owner)
            );
            self.run_text(None, &sql).await?;
        }
        Ok(())
    }

    fn alter_database_sql(
        &self,
        name: &str,
        original: &DatabaseOptions,
        modified: &DatabaseOptions,
    ) -> String {
        if modified.owner != original.owner
            && let Some(owner) = non_empty(&modified.owner)
        {
            return format!(
                "ALTER DATABASE {} OWNER TO {}",
                quote_identifier(name),
                quote_identifier(owner)
            );
        }
        String::new()
    }

    fn column_types(&self) -> Vec<&'static str> {
        POSTGRES_COLUMN_TYPES.to_vec()
    }

    fn storage_engines(&self) -> Vec<&'static str> {
        Vec::new()
    }

    async fn list_routines(&self, database: &str) -> Result<Vec<String>> {
        crate::routine::list_routines(self, database).await
    }

    async fn list_events(&self, _database: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn backup_object_metadata(
        &self,
        database: &str,
        kind: BackupObjectKind,
        name: &str,
    ) -> Result<ObjectDump> {
        crate::backup::backup_object_metadata(self, database, kind, name).await
    }

    async fn stream_table_rows(
        &self,
        database: &str,
        table: &str,
        on_row: &mut (dyn for<'a> FnMut(&'a str) -> Result<()> + Send),
    ) -> Result<u64> {
        crate::backup::stream_table_rows(self, database, table, on_row).await
    }

    async fn restore_object(&self, database: &str, object: &ObjectDump) -> Result<()> {
        crate::backup::restore_object(self, database, object).await
    }

    async fn table_schema(&self, database: &str, table: &str) -> Result<TableSchema> {
        crate::schema::table_schema(self, database, table).await
    }

    async fn table_properties(
        &self,
        database: &str,
        table: &str,
    ) -> Result<dbear_core::TableProperties> {
        crate::properties::table_properties(self, database, table).await
    }

    async fn save_table_properties(
        &self,
        database: &str,
        schema: &str,
        table: &str,
        changes: &dbear_core::TablePropertyChanges,
    ) -> Result<()> {
        crate::properties::save_table_properties(self, database, schema, table, changes).await
    }

    async fn apply_table_privileges(
        &self,
        database: &str,
        schema: &str,
        table: &str,
        grantee: &str,
        actions: &[(dbear_core::PrivilegeAction, &str)],
    ) -> Result<()> {
        crate::properties::apply_table_privileges(self, database, schema, table, grantee, actions)
            .await
    }

    fn table_schema_sql(
        &self,
        database: &str,
        table: &str,
        original: Option<&TableSchema>,
        modified: &TableSchema,
    ) -> String {
        let (schema, bare) = split_qualified(table)
            .map(|(schema, bare)| (schema.to_string(), bare.to_string()))
            .unwrap_or_else(|| ("public".to_string(), table.to_string()));
        let _ = database;
        crate::schema::table_schema_sql(
            &schema,
            &bare,
            original,
            modified,
            self.catalog_features().identity,
        )
    }

    fn table_schema_trigger_sql(
        &self,
        _database: &str,
        table: &str,
        original: Option<&TableSchema>,
        modified: &TableSchema,
    ) -> Vec<String> {
        let (schema, bare) = split_qualified(table)
            .map(|(schema, bare)| (schema.to_string(), bare.to_string()))
            .unwrap_or_else(|| ("public".to_string(), table.to_string()));
        crate::schema::trigger_sql(&schema, &bare, original, modified)
    }

    async fn close(&self) -> Result<()> {
        let pools: Vec<PgPool> = self.pools.lock().await.values().cloned().collect();
        for pool in pools {
            pool.close().await;
        }
        Ok(())
    }

    // ----- Account management (implemented in `user.rs`) ----------------------------------------

    async fn list_users(&self) -> Result<Vec<UserAccount>> {
        crate::user::list_users(self).await
    }

    async fn user_details(&self, user: &str, _host: &str) -> Result<UserDetails> {
        crate::user::user_details(self, user).await
    }

    fn user_edit_sql(&self, edit: &UserEdit) -> String {
        crate::user::edit_sql(edit)
    }

    fn user_edit_groups(&self, edit: &UserEdit) -> Vec<(UserEditSection, Vec<String>)> {
        crate::user::edit_groups(edit)
    }

    async fn save_user(&self, edit: &UserEdit) -> Result<()> {
        crate::user::save_user(self, edit).await
    }

    async fn drop_user(&self, user: &str, _host: &str) -> Result<()> {
        crate::user::drop_user(self, user).await
    }

    async fn rename_user(
        &self,
        user: &str,
        _host: &str,
        new_user: &str,
        _new_host: &str,
    ) -> Result<()> {
        crate::user::rename_user(self, user, new_user).await
    }

    fn privilege_catalog(&self) -> PrivilegeCatalog {
        crate::user::privilege_catalog()
    }

    fn authentication_plugins(&self) -> Vec<&'static str> {
        vec!["scram-sha-256", "md5", "password"]
    }

    fn ssl_types(&self) -> Vec<&'static str> {
        Vec::new()
    }

    async fn default_privilege_schemas(&self) -> Result<Vec<String>> {
        crate::user::default_privilege_schemas(self).await
    }

    async fn object_privilege_matrix(
        &self,
        database: &str,
        name: &str,
    ) -> Result<Vec<ObjectPrivilegeRow>> {
        crate::user::object_privilege_matrix(self, database, name).await
    }

    async fn set_object_privileges(
        &self,
        database: &str,
        name: &str,
        rows: &[ObjectPrivilegeRow],
    ) -> Result<()> {
        crate::user::set_object_privileges(self, database, name, rows).await
    }

    fn object_privileges_sql(
        &self,
        database: &str,
        name: &str,
        original: &[ObjectPrivilegeRow],
        rows: &[ObjectPrivilegeRow],
    ) -> String {
        crate::user::object_privileges_sql(database, name, original, rows)
    }

    async fn list_routine_infos(&self, database: &str) -> Result<Vec<RoutineInfo>> {
        crate::routine::list_routine_infos(self, database).await
    }

    async fn routine_details(
        &self,
        database: &str,
        kind: RoutineKind,
        name: &str,
    ) -> Result<RoutineDetails> {
        crate::routine::routine_details(self, database, kind, name).await
    }

    fn routine_sql(
        &self,
        _database: &str,
        original: Option<(&str, RoutineKind)>,
        edit: &RoutineEdit,
    ) -> String {
        crate::routine::routine_sql(original, edit)
    }

    async fn save_routine(
        &self,
        database: &str,
        original: Option<(&str, RoutineKind)>,
        edit: &RoutineEdit,
    ) -> Result<()> {
        crate::routine::save_routine(self, database, original, edit).await
    }

    async fn drop_routine(&self, database: &str, kind: RoutineKind, name: &str) -> Result<()> {
        crate::routine::drop_routine(self, database, kind, name).await
    }

    async fn view_details(&self, database: &str, name: &str) -> Result<ViewDetails> {
        crate::view::view_details(self, database, name).await
    }

    fn view_sql(&self, _database: &str, original: Option<&str>, edit: &ViewEdit) -> String {
        crate::view::view_sql(original, edit)
    }

    async fn save_view(
        &self,
        database: &str,
        original: Option<&str>,
        edit: &ViewEdit,
    ) -> Result<()> {
        crate::view::save_view(self, database, original, edit).await
    }

    async fn drop_view(&self, database: &str, name: &str) -> Result<()> {
        crate::view::drop_view(self, database, name).await
    }
}

impl PostgresConnection {
    /// The table's identity columns that only accept `DEFAULT` unless an insert declares
    /// `OVERRIDING SYSTEM VALUE` (`GENERATED ALWAYS AS IDENTITY`).
    async fn always_identity_columns(
        &self,
        database: &str,
        schema: &str,
        table: &str,
    ) -> Result<Vec<String>> {
        // `information_schema.columns.is_identity` arrived with identity columns in PostgreSQL 10.
        if !self.catalog_features().identity {
            return Ok(Vec::new());
        }
        let pool = self.pool(Some(database)).await?;
        let rows = sqlx::query(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_schema = $1 AND table_name = $2 \
               AND is_identity = 'YES' AND identity_generation = 'ALWAYS'",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&pool)
        .await
        .map_err(map_query_error)?;
        Ok(rows
            .iter()
            .filter_map(|row| row.try_get::<String, _>(0).ok())
            .collect())
    }

    /// The database used to run `CREATE`/`DROP DATABASE` for `target`: `postgres` when possible,
    /// then the default database, then `template1`. The target itself is never used.
    fn maintenance_database(&self, target: &str) -> String {
        if target != "postgres" {
            return "postgres".to_string();
        }
        if self.default_database != target {
            return self.default_database.clone();
        }
        "template1".to_string()
    }
}

/// The `CAST($n AS <type>)` expression for a column, or a bare placeholder when its type is
/// unknown.
fn cast(index: &usize, column: &str, columns: &[ColumnInfo]) -> String {
    let placeholder = format!("${index}");
    match columns
        .iter()
        .find(|candidate| candidate.name == column)
        .map(|candidate| candidate.data_type.trim())
        .filter(|data_type| !data_type.is_empty())
    {
        Some(data_type) => format!("CAST({placeholder} AS {data_type})"),
        None => placeholder,
    }
}

/// A `WHERE` fragment for key columns, appending bound values (a `None` key becomes `IS NULL`).
fn key_clause(
    keys: &[(String, Option<String>)],
    columns: &[ColumnInfo],
    binds: &mut Vec<Option<String>>,
) -> String {
    keys.iter()
        .map(|(column, value)| {
            let name = quote_identifier(column);
            match value {
                Some(value) => {
                    binds.push(Some(value.clone()));
                    format!("{name} = {}", cast(&binds.len(), column, columns))
                }
                None => format!("{name} IS NULL"),
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn column_info(column: &sqlx::postgres::PgColumn) -> ColumnInfo {
    ColumnInfo {
        name: column.name().to_string(),
        data_type: column.type_info().name().to_string(),
        nullable: true,
        primary_key: false,
        // Result-set metadata only; an editable query grid re-attaches the catalog's flags.
        auto_increment: false,
        generated: false,
        comment: String::new(),
        complex: None,
    }
}

/// Run a script on one pinned connection, returning one [`QueryResult`] per statement. The server
/// splits the script itself (including dollar-quoted function bodies) through the simple query
/// protocol; `sqlx` reports each statement's rows and completion in order.
async fn collect_results(
    connection: &mut sqlx::PgConnection,
    sql: &str,
) -> Result<Vec<QueryResult>> {
    let limit = dbear_core::query_row_limit();
    let mut stream = sqlx::raw_sql(AssertSqlSafe(sql.to_string())).fetch_many(&mut *connection);
    let mut results: Vec<QueryResult> = Vec::new();
    let mut result_complex_candidates: Vec<Vec<(usize, i64)>> = Vec::new();
    let mut current_complex_candidates: Vec<(usize, i64)> = Vec::new();
    let mut columns: Vec<ColumnInfo> = Vec::new();
    let mut types: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<CellValue>> = Vec::new();
    // The rest of an over-limit result set is still read (the connection must not be left
    // mid-response for its next user) but its rows are dropped as they arrive, so memory stays
    // bounded no matter how big the answer is.
    let mut truncated = false;
    while let Some(item) = stream.try_next().await.map_err(map_query_error)? {
        match item {
            Either::Left(done) => {
                let has_result_set = !columns.is_empty() || !rows.is_empty();
                result_complex_candidates.push(std::mem::take(&mut current_complex_candidates));
                results.push(QueryResult {
                    statement: String::new(),
                    columns: std::mem::take(&mut columns),
                    rows: std::mem::take(&mut rows),
                    rows_affected: done.rows_affected(),
                    has_result_set,
                    last_insert_id: None,
                    truncated,
                });
                truncated = false;
                types.clear();
            }
            Either::Right(row) => {
                if columns.is_empty() && rows.is_empty() {
                    columns = row.columns().iter().map(column_info).collect();
                    types = row
                        .columns()
                        .iter()
                        .map(|column| column.type_info().name().to_ascii_uppercase())
                        .collect();
                    for (index, column) in row.columns().iter().enumerate() {
                        let type_info = column.type_info();
                        let name = type_info.name();
                        if name == "?" {
                            // Unknown custom type: resolve its shape from pg_type after the
                            // stream releases the connection.
                            if let Some(oid) = type_info.oid() {
                                current_complex_candidates.push((index, i64::from(oid.0)));
                            }
                        } else if name.ends_with("[]")
                            && let Some(target) = columns.get_mut(index)
                        {
                            target.complex = Some(ComplexType::Array { element: None });
                        }
                    }
                }
                if limit > 0 && rows.len() >= limit as usize {
                    truncated = true;
                    continue;
                }
                let values = (0..columns.len())
                    .map(|index| {
                        decode_text_cell_with_type(
                            &row,
                            index,
                            types.get(index).map(String::as_str).unwrap_or(""),
                        )
                    })
                    .collect();
                rows.push(values);
            }
        }
    }
    drop(stream);

    // Resolve custom-type complex metadata (`?` type names) from pg_type on the now-free
    // connection; array/composite expansions need only the metadata, the cell text stays as-is.
    let mut pending_oids: Vec<i64> = result_complex_candidates
        .iter()
        .flatten()
        .map(|&(_, oid)| oid)
        .collect();
    pending_oids.sort_unstable();
    pending_oids.dedup();
    if !pending_oids.is_empty() {
        let resolved = crate::complex::resolve_types(connection, &pending_oids).await;
        for (result, candidates) in results.iter_mut().zip(result_complex_candidates.iter()) {
            for &(index, oid) in candidates {
                let Some(entry) = resolved.get(&oid) else {
                    continue;
                };
                let Some(column) = result.columns.get_mut(index) else {
                    continue;
                };
                column.complex = entry.complex.clone();
                if column.data_type == "?" && !entry.display.is_empty() {
                    column.data_type = entry.display.clone();
                }
            }
        }
    }

    let statements = split_statements(sql);
    if results.len() == statements.len() {
        for (result, statement) in results.iter_mut().zip(statements.iter()) {
            result.statement = statement.clone();
            // A zero-row result set exposes no columns through `fetch_many`; prepare the single
            // statement to recover its metadata (not `describe`, which is `offline`-gated).
            if !result.has_result_set
                && crate::helpers::returns_result_set(statement)
                && let Ok(described) = prepare_columns(connection, statement).await
            {
                result.columns = described;
                result.has_result_set = true;
            }
        }
    } else {
        for result in results.iter_mut() {
            result.statement = sql.to_string();
        }
    }

    Ok(results)
}

/// Prepare one statement to recover its column metadata when a result set had zero rows.
async fn prepare_columns(
    connection: &mut sqlx::PgConnection,
    sql: &str,
) -> Result<Vec<ColumnInfo>> {
    let statement = connection
        .prepare(AssertSqlSafe(sql.to_string()).into_sql_str())
        .await
        .map_err(map_query_error)?;
    Ok(statement.columns().iter().map(column_info).collect())
}

/// Map a sqlx error to a Navicat-style message: `<SQLSTATE> - <message>` for server errors.
pub(crate) fn map_query_error(error: sqlx::Error) -> Error {
    if let sqlx::Error::Database(database_error) = &error
        && let Some(pg_error) = database_error.try_downcast_ref::<sqlx::postgres::PgDatabaseError>()
    {
        return Error::Query(format!("{} - {}", pg_error.code(), pg_error.message()));
    }
    Error::Query(error.to_string())
}

/// The PostgreSQL types offered by the table designer's type list.
const POSTGRES_COLUMN_TYPES: [&str; 34] = [
    "smallint",
    "integer",
    "bigint",
    "smallserial",
    "serial",
    "bigserial",
    "numeric",
    "real",
    "double precision",
    "boolean",
    "text",
    "varchar",
    "char",
    "bytea",
    "date",
    "time",
    "timetz",
    "timestamp",
    "timestamptz",
    "interval",
    "uuid",
    "json",
    "jsonb",
    "xml",
    "money",
    "inet",
    "cidr",
    "macaddr",
    "macaddr8",
    "bit",
    "varbit",
    "tsvector",
    "tsquery",
    "point",
];

#[cfg(test)]
mod tests {
    use super::{CatalogFeatures, OutputSeverity, PgSeverity, server_message};

    #[test]
    fn a_notice_keeps_its_severity_and_primary_message() {
        let notice = |severity| sqlx::postgres::PgNotice {
            severity,
            code: "00000".to_string(),
            message: "relation \"t\" does not exist, skipping".to_string(),
        };
        assert_eq!(
            server_message(&notice(PgSeverity::Notice)).severity,
            Some(OutputSeverity::Notice)
        );
        assert_eq!(
            server_message(&notice(PgSeverity::Warning)).severity,
            Some(OutputSeverity::Warning)
        );
        assert_eq!(
            server_message(&notice(PgSeverity::Log)).severity,
            Some(OutputSeverity::Log)
        );
        assert_eq!(
            server_message(&notice(PgSeverity::Panic)).severity,
            Some(OutputSeverity::Error)
        );
        assert_eq!(
            server_message(&notice(PgSeverity::Notice)).text,
            "relation \"t\" does not exist, skipping"
        );
    }

    #[test]
    fn catalog_features_follow_the_server_version() {
        let pg93 = CatalogFeatures::from_version_num(90_325);
        assert!(!pg93.identity);
        assert!(!pg93.generated_columns);
        assert!(!pg93.sequences);
        assert!(!pg93.procedure_kind);
        assert!(!pg93.bypass_rls);
        assert!(!pg93.collation_provider);
        assert!(!pg93.index_include_columns);

        // 9.5 added `rolbypassrls`.
        let pg94 = CatalogFeatures::from_version_num(90_426);
        assert!(!pg94.bypass_rls);
        let pg95 = CatalogFeatures::from_version_num(90_500);
        assert!(pg95.bypass_rls);

        // 10 added identity columns, `pg_sequence` and `collprovider`.
        let pg10 = CatalogFeatures::from_version_num(100_000);
        assert!(pg10.identity);
        assert!(pg10.sequences);
        assert!(pg10.collation_provider);
        assert!(!pg10.generated_columns);
        assert!(!pg10.procedure_kind);
        assert!(!pg10.index_include_columns);

        // 11 added `prokind` and `indnkeyatts`, 12 `attgenerated`.
        let pg11 = CatalogFeatures::from_version_num(110_000);
        assert!(pg11.procedure_kind);
        assert!(pg11.index_include_columns);
        assert!(!pg11.generated_columns);
        let pg12 = CatalogFeatures::from_version_num(120_000);
        assert!(pg12.generated_columns);
    }
}

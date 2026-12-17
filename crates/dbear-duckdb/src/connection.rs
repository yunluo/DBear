use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{NaiveDate, NaiveTime, Timelike};
use dbear_core::{
    BackupObjectKind, CellValue, CheckDef, ColumnDef, ColumnInfo, Connection, DatabaseInfo,
    DatabaseOptions, DriverId, Error, FilterCondition, FilterConjunction, FilterNode,
    FilterOperator, ForeignKeyDef, IndexColumnDef, IndexDef, MetadataHit, MetadataHitKind,
    MetadataSearch, ObjectDump, ObjectKind, PageRequest, QueryResult, Result, RowInsert, RowUpdate,
    ScriptSession, TableInfo, TablePage, TableSchema, TableStatus, UniqueKeyDef, ViewDetails,
    ViewEdit, ViewInfo, like_pattern,
};
use duckdb::arrow::datatypes::DataType as ArrowDataType;
use duckdb::types::{TimeUnit, Value, ValueRef};
use duckdb::{Connection as DuckConnection, params_from_iter};

const RESTORE_INSERT_BATCH_ROWS: usize = 200;
const RESTORE_INSERT_BATCH_BYTES: usize = 1 << 20;

/// A DuckDB connection. DuckDB is an embedded single-file database with schemas; the underlying
/// engine is synchronous and the handle is not `Sync`, so every operation holds a `Mutex` for its
/// whole duration (the same pattern the ODBC driver uses).
pub struct DuckDbConnection {
    connection: Mutex<DuckConnection>,
    /// The main database name reported by `current_database()` (the file stem, or `memory`).
    database: String,
}

impl DuckDbConnection {
    pub fn new(connection: DuckConnection) -> Self {
        let database = connection
            .query_row("SELECT current_database()", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap_or_else(|_| "main".to_string());
        Self {
            connection: Mutex::new(connection),
            database,
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, DuckConnection>> {
        self.connection
            .lock()
            .map_err(|_| Error::Connection("the DuckDB connection is poisoned".to_string()))
    }

    fn scalar_u64(&self, sql: &str, binds: &[String]) -> Result<u64> {
        let guard = self.lock()?;
        let value = guard
            .query_row(
                sql,
                params_from_iter(binds.iter().map(String::as_str)),
                |row| Ok(row.get_ref(0).map(value_ref_text).ok().flatten()),
            )
            .map_err(map_query_error)?;
        Ok(value
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(0))
    }

    fn query_text_rows(&self, sql: &str, binds: &[String]) -> Result<Vec<Vec<Option<String>>>> {
        let guard = self.lock()?;
        query_text_rows_on(&guard, sql, binds)
    }

    fn run_sql(&self, sql: &str) -> Result<()> {
        let guard = self.lock()?;
        guard.execute_batch(sql).map_err(map_query_error)
    }

    /// All columns of one table with the metadata both the grid and the designer need.
    fn column_rows(&self, table: &str) -> Result<Vec<ColumnRow>> {
        let (schema, bare) = split_qualified(table);
        let guard = self.lock()?;
        let rows = query_text_rows_on(
            &guard,
            "SELECT column_name, data_type, is_nullable, column_default, comment \
             FROM duckdb_columns() \
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ? \
             ORDER BY column_index",
            &[schema.to_string(), bare.to_string()],
        )?;
        let mut primary_keys: Vec<String> = Vec::new();
        let pk_rows = query_text_rows_on(
            &guard,
            "SELECT constraint_column_names FROM duckdb_constraints() \
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ? \
               AND constraint_type = 'PRIMARY KEY'",
            &[schema.to_string(), bare.to_string()],
        )?;
        for row in pk_rows {
            if let Some(text) = row.first().and_then(|value| value.clone()) {
                primary_keys.extend(parse_list_text(&text));
            }
        }
        let mut columns = Vec::with_capacity(rows.len());
        for row in rows {
            let name = row.first().and_then(|v| v.clone()).unwrap_or_default();
            let data_type = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
            let nullable = row
                .get(2)
                .and_then(|v| v.as_deref())
                .is_none_or(|v| v.eq_ignore_ascii_case("true"));
            let default = row.get(3).and_then(|v| v.clone()).filter(|v| !v.is_empty());
            let comment = row.get(4).and_then(|v| v.clone()).unwrap_or_default();
            let primary_key = primary_keys.iter().any(|key| key == &name);
            columns.push(ColumnRow {
                name,
                data_type,
                nullable: nullable && !primary_key,
                default,
                comment,
                primary_key,
            });
        }
        Ok(columns)
    }

    fn object_ddl_sync(&self, name: &str, is_view: bool) -> Result<Option<String>> {
        let (schema, bare) = split_qualified(name);
        let guard = self.lock()?;
        let (table, column) = if is_view {
            ("duckdb_views()", "view_name")
        } else {
            ("duckdb_tables()", "table_name")
        };
        let sql = format!(
            "SELECT sql FROM {table} WHERE database_name = current_database() \
             AND schema_name = ? AND {column} = ?"
        );
        let rows = query_text_rows_on(&guard, &sql, &[schema.to_string(), bare.to_string()])?;
        Ok(rows
            .first()
            .and_then(|row| row.first())
            .and_then(|value| value.clone())
            .filter(|ddl| !ddl.trim().is_empty()))
    }
}

struct ColumnRow {
    name: String,
    data_type: String,
    nullable: bool,
    default: Option<String>,
    comment: String,
    primary_key: bool,
}

struct DuckDbScriptSession {
    connection: DuckConnection,
}

#[async_trait]
impl ScriptSession for DuckDbScriptSession {
    async fn execute(&mut self, sql: &str) -> Result<QueryResult> {
        execute_one(&self.connection, sql)
    }
}

#[async_trait]
impl Connection for DuckDbConnection {
    fn driver_id(&self) -> DriverId {
        DriverId::new("duckdb")
    }

    fn split_statements(&self, sql: &str) -> Vec<String> {
        split_statements(sql)
    }

    /// Open a second connection to the same database instance so session state and a
    /// `BEGIN`/`COMMIT` wrapper survive across statements.
    async fn script_session(
        &self,
        _database: Option<&str>,
    ) -> Result<Option<Box<dyn ScriptSession>>> {
        let guard = self.lock()?;
        let connection = guard.try_clone().map_err(map_query_error)?;
        Ok(Some(Box::new(DuckDbScriptSession { connection })))
    }

    async fn list_databases(&self) -> Result<Vec<DatabaseInfo>> {
        Ok(vec![DatabaseInfo {
            name: self.database.clone(),
        }])
    }

    async fn list_schemas(&self, _database: &str) -> Result<Vec<String>> {
        let rows = self.query_text_rows(
            "SELECT schema_name FROM duckdb_schemas() \
             WHERE database_name = current_database() \
               AND schema_name NOT IN ('information_schema', 'pg_catalog') \
             ORDER BY schema_name",
            &[],
        )?;
        Ok(rows
            .into_iter()
            .filter_map(|row| row.into_iter().next().flatten())
            .collect())
    }

    async fn create_schema(&self, _database: &str, schema: &str) -> Result<()> {
        self.run_sql(&format!("CREATE SCHEMA {}", quote_identifier(schema)))
    }

    async fn drop_schema(&self, _database: &str, schema: &str) -> Result<()> {
        self.run_sql(&format!("DROP SCHEMA {}", quote_identifier(schema)))
    }

    async fn list_tables(&self, _database: &str) -> Result<Vec<TableInfo>> {
        let rows = self.query_text_rows(
            "SELECT schema_name, table_name, 'table' FROM duckdb_tables() \
             WHERE database_name = current_database() AND NOT internal AND NOT temporary \
               AND schema_name NOT IN ('information_schema', 'pg_catalog') \
             UNION ALL \
             SELECT schema_name, view_name, 'view' FROM duckdb_views() \
             WHERE database_name = current_database() AND NOT internal AND NOT temporary \
               AND schema_name NOT IN ('information_schema', 'pg_catalog') \
             ORDER BY 1, 2",
            &[],
        )?;
        let mut tables = Vec::with_capacity(rows.len());
        for row in rows {
            let schema = row.first().and_then(|v| v.clone()).unwrap_or_default();
            let name = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
            let kind = row.get(2).and_then(|v| v.as_deref()).unwrap_or("table");
            tables.push(TableInfo {
                name: format!("{schema}.{name}"),
                kind: if kind == "view" {
                    ObjectKind::View
                } else {
                    ObjectKind::Table
                },
                updatable: false,
                ..Default::default()
            });
        }
        Ok(tables)
    }

    async fn search_metadata(
        &self,
        _database: Option<&str>,
        pattern: &str,
        kinds: MetadataSearch,
        limit: usize,
    ) -> Result<Vec<MetadataHit>> {
        let like = format!("%{}%", like_pattern(pattern));
        let mut hits = Vec::new();
        if kinds.tables || kinds.views {
            let rows = self.query_text_rows(
                "SELECT schema_name, table_name, 'table' FROM duckdb_tables() \
                 WHERE database_name = current_database() AND NOT internal AND NOT temporary \
                   AND schema_name NOT IN ('information_schema', 'pg_catalog') \
                   AND table_name ILIKE ? ESCAPE '\\' \
                 UNION ALL \
                 SELECT schema_name, view_name, 'view' FROM duckdb_views() \
                 WHERE database_name = current_database() AND NOT internal AND NOT temporary \
                   AND schema_name NOT IN ('information_schema', 'pg_catalog') \
                   AND view_name ILIKE ? ESCAPE '\\' \
                 ORDER BY 1, 2 LIMIT ?",
                &[like.clone(), like.clone(), limit.to_string()],
            )?;
            for row in rows {
                let schema = row.first().and_then(|v| v.clone()).unwrap_or_default();
                let name = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
                let kind = row.get(2).and_then(|v| v.as_deref()).unwrap_or("table");
                let view = kind == "view";
                if (view && !kinds.views) || (!view && !kinds.tables) {
                    continue;
                }
                hits.push(MetadataHit {
                    kind: if view {
                        MetadataHitKind::View
                    } else {
                        MetadataHitKind::Table
                    },
                    database: self.database.clone(),
                    schema: Some(schema),
                    container: None,
                    name,
                    comment: None,
                });
            }
        }
        if kinds.columns && hits.len() < limit {
            let remaining = (limit - hits.len()).to_string();
            let rows = self.query_text_rows(
                "SELECT schema_name, table_name, column_name, comment FROM duckdb_columns() \
                 WHERE database_name = current_database() AND NOT internal \
                   AND schema_name NOT IN ('information_schema', 'pg_catalog') \
                   AND column_name ILIKE ? ESCAPE '\\' \
                 ORDER BY schema_name, table_name, column_index LIMIT ?",
                &[like, remaining],
            )?;
            for row in rows {
                let schema = row.first().and_then(|v| v.clone()).unwrap_or_default();
                let table = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
                let name = row.get(2).and_then(|v| v.clone()).unwrap_or_default();
                let comment = row.get(3).and_then(|v| v.clone()).filter(|v| !v.is_empty());
                hits.push(MetadataHit {
                    kind: MetadataHitKind::Column,
                    database: self.database.clone(),
                    schema: Some(schema),
                    container: Some(table),
                    name,
                    comment,
                });
                if hits.len() >= limit {
                    break;
                }
            }
        }
        Ok(hits)
    }

    async fn columns(&self, _database: &str, table: &str) -> Result<Vec<ColumnInfo>> {
        let columns = self.column_rows(table)?;
        Ok(columns
            .into_iter()
            .map(|column| {
                let auto_increment = column
                    .default
                    .as_deref()
                    .is_some_and(|value| value.to_ascii_lowercase().contains("nextval("));
                ColumnInfo {
                    name: column.name,
                    data_type: column.data_type,
                    nullable: column.nullable,
                    primary_key: column.primary_key,
                    auto_increment,
                    generated: false,
                    comment: column.comment,
                }
            })
            .collect())
    }

    async fn fetch_page(
        &self,
        database: &str,
        table: &str,
        page: PageRequest,
    ) -> Result<TablePage> {
        let columns = self.columns(database, table).await?;
        let qualified = quote_qualified(table);
        let (where_clause, binds) = filter_clause(&page.filter);
        let order = order_clause(&page);
        let total_rows = if page.skip_total {
            None
        } else {
            self.scalar_u64(
                &format!("SELECT COUNT(*) FROM {qualified}{where_clause}"),
                &binds,
            )
            .ok()
        };
        let sql = format!(
            "SELECT * FROM {qualified}{where_clause}{order} LIMIT {} OFFSET {}",
            page.page_size,
            page.offset()
        );
        let guard = self.lock()?;
        let mut stmt = guard.prepare(&sql).map_err(map_query_error)?;
        let mut rows = stmt
            .query(params_from_iter(binds.iter().map(String::as_str)))
            .map_err(map_query_error)?;
        let width = columns.len();
        let mut decoded = Vec::new();
        while let Some(row) = rows.next().map_err(map_query_error)? {
            let mut values = Vec::with_capacity(width);
            for index in 0..width {
                let value = row.get_ref(index).map_err(map_query_error)?;
                values.push(decode_cell_ref(value));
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
        _database: &str,
        table: &str,
        filter: &[FilterNode],
    ) -> Result<Option<u64>> {
        let qualified = quote_qualified(table);
        let (where_clause, binds) = filter_clause(filter);
        let total = self.scalar_u64(
            &format!("SELECT COUNT(*) FROM {qualified}{where_clause}"),
            &binds,
        )?;
        Ok(Some(total))
    }

    async fn update_rows(&self, _database: &str, table: &str, updates: &[RowUpdate]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let qualified = quote_qualified(table);
        let guard = self.lock()?;
        in_transaction(&guard, || {
            for update in updates {
                if update.keys.is_empty() {
                    return Err(Error::Query(
                        "refusing to update rows without key columns".to_string(),
                    ));
                }
                let sets = update
                    .set
                    .iter()
                    .map(|(column, _)| format!("{} = ?", quote_identifier(column)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let (key_sql, key_binds) = key_clause(&update.keys);
                let sql = format!("UPDATE {qualified} SET {sets} WHERE {key_sql}");
                let mut binds: Vec<Option<&str>> = update
                    .set
                    .iter()
                    .map(|(_, value)| value.as_deref())
                    .collect();
                binds.extend(key_binds.iter().map(|value| Some(value.as_str())));
                let mut stmt = guard.prepare(&sql).map_err(map_query_error)?;
                stmt.execute(params_from_iter(binds))
                    .map_err(map_query_error)?;
            }
            Ok(())
        })
    }

    async fn insert_rows(&self, _database: &str, table: &str, rows: &[RowInsert]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let qualified = quote_qualified(table);
        let guard = self.lock()?;
        in_transaction(&guard, || {
            for insert in rows {
                if insert.values.is_empty() {
                    guard
                        .execute_batch(&format!("INSERT INTO {qualified} DEFAULT VALUES"))
                        .map_err(map_query_error)?;
                    continue;
                }
                let columns = insert
                    .values
                    .iter()
                    .map(|(column, _)| quote_identifier(column))
                    .collect::<Vec<_>>()
                    .join(", ");
                let placeholders = vec!["?"; insert.values.len()].join(", ");
                let sql = format!("INSERT INTO {qualified} ({columns}) VALUES ({placeholders})");
                let binds: Vec<Option<&str>> = insert
                    .values
                    .iter()
                    .map(|(_, value)| value.as_deref())
                    .collect();
                let mut stmt = guard.prepare(&sql).map_err(map_query_error)?;
                stmt.execute(params_from_iter(binds))
                    .map_err(map_query_error)?;
            }
            Ok(())
        })
    }

    async fn delete_rows(
        &self,
        _database: &str,
        table: &str,
        keys: &[Vec<(String, Option<String>)>],
    ) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let qualified = quote_qualified(table);
        let guard = self.lock()?;
        in_transaction(&guard, || {
            for key in keys {
                if key.is_empty() {
                    continue;
                }
                let (key_sql, key_binds) = key_clause(key);
                let sql = format!("DELETE FROM {qualified} WHERE {key_sql}");
                let mut stmt = guard.prepare(&sql).map_err(map_query_error)?;
                stmt.execute(params_from_iter(
                    key_binds.iter().map(|value| Some(value.as_str())),
                ))
                .map_err(map_query_error)?;
            }
            Ok(())
        })
    }

    async fn execute_query(&self, _database: Option<&str>, sql: &str) -> Result<QueryResult> {
        let guard = self.lock()?;
        let statements = split_statements(sql);
        if statements.is_empty() {
            return Ok(empty_result(sql.trim().to_string()));
        }
        let mut result_set: Option<QueryResult> = None;
        let mut rows_affected = 0u64;
        let mut last_statement = sql.trim().to_string();
        for statement in &statements {
            last_statement = statement.clone();
            let result = execute_one(&guard, statement)?;
            if result.has_result_set && result_set.is_none() {
                result_set = Some(result);
            } else {
                rows_affected += result.rows_affected;
            }
        }
        Ok(result_set.unwrap_or(QueryResult {
            statement: last_statement,
            columns: Vec::new(),
            rows: Vec::new(),
            rows_affected,
            has_result_set: false,
            last_insert_id: None,
            truncated: false,
        }))
    }

    async fn execute_query_many(
        &self,
        _database: Option<&str>,
        sql: &str,
    ) -> Result<Vec<QueryResult>> {
        let guard = self.lock()?;
        let statements = split_statements(sql);
        if statements.is_empty() {
            return Ok(vec![empty_result(sql.trim().to_string())]);
        }
        let mut results = Vec::with_capacity(statements.len());
        for statement in &statements {
            results.push(execute_one(&guard, statement)?);
        }
        Ok(results)
    }

    async fn create_database(&self, _name: &str, _options: &DatabaseOptions) -> Result<()> {
        Err(Error::Query(
            "DuckDB does not support creating databases; each database is a file".to_string(),
        ))
    }

    fn create_database_sql(&self, _name: &str, _options: &DatabaseOptions) -> String {
        String::new()
    }

    async fn drop_database(&self, _name: &str) -> Result<()> {
        Err(Error::Query(
            "DuckDB does not support dropping databases".to_string(),
        ))
    }

    async fn drop_table(&self, _database: &str, table: &str) -> Result<()> {
        self.run_sql(&format!("DROP TABLE {}", quote_qualified(table)))
    }

    async fn empty_table(&self, _database: &str, table: &str) -> Result<()> {
        self.run_sql(&format!("DELETE FROM {}", quote_qualified(table)))
    }

    async fn truncate_table(&self, _database: &str, table: &str) -> Result<()> {
        // DuckDB has no TRUNCATE; DELETE empties the table.
        self.run_sql(&format!("DELETE FROM {}", quote_qualified(table)))
    }

    async fn rename_table(&self, _database: &str, table: &str, new_name: &str) -> Result<()> {
        // `new_name` is the bare new table name; keep the table in its schema. DuckDB refuses to
        // rename a table while explicit indexes depend on it, so drop them and recreate them on
        // the renamed table, all inside one transaction.
        let (schema, bare) = split_qualified(table);
        let guard = self.lock()?;
        let index_rows = query_text_rows_on(
            &guard,
            "SELECT index_name, is_unique, sql FROM duckdb_indexes() \
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ? \
             ORDER BY index_name",
            &[schema.to_string(), bare.to_string()],
        )?;
        let mut indexes: Vec<(String, bool, Vec<IndexColumnDef>)> = Vec::new();
        for row in index_rows {
            let Some(name) = row.first().and_then(|value| value.clone()) else {
                continue;
            };
            let unique = row
                .get(1)
                .and_then(|value| value.as_deref())
                .is_some_and(|value| value.eq_ignore_ascii_case("true"));
            let sql = row.get(2).and_then(|value| value.as_deref()).unwrap_or("");
            let columns = parse_index_columns(sql);
            if !columns.is_empty() {
                indexes.push((name, unique, columns));
            }
        }
        in_transaction(&guard, || {
            for (name, _, _) in &indexes {
                guard
                    .execute_batch(&format!(
                        "DROP INDEX {}",
                        quote_qualified(&format!("{schema}.{name}"))
                    ))
                    .map_err(map_query_error)?;
            }
            guard
                .execute_batch(&format!(
                    "ALTER TABLE {} RENAME TO {}",
                    quote_qualified(table),
                    quote_identifier(new_name)
                ))
                .map_err(map_query_error)?;
            let renamed = format!("{schema}.{new_name}");
            for (name, unique, columns) in &indexes {
                let columns = columns
                    .iter()
                    .map(|column| {
                        format!(
                            "{} {}",
                            quote_identifier(&column.name),
                            if column.descending { "DESC" } else { "ASC" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                guard
                    .execute_batch(&format!(
                        "CREATE {}INDEX {} ON {} ({columns})",
                        if *unique { "UNIQUE " } else { "" },
                        quote_identifier(name),
                        quote_qualified(&renamed)
                    ))
                    .map_err(map_query_error)?;
            }
            Ok(())
        })
    }

    async fn database_options(&self, _name: &str) -> Result<DatabaseOptions> {
        Ok(DatabaseOptions {
            charset: "UTF-8".to_string(),
            collation: String::new(),
            ..Default::default()
        })
    }

    async fn server_version(&self) -> Result<String> {
        let guard = self.lock()?;
        let version: String = guard
            .query_row("SELECT version()", [], |row| row.get(0))
            .map_err(map_query_error)?;
        let version = version.trim();
        if version.to_ascii_lowercase().contains("duckdb") {
            Ok(version.to_string())
        } else {
            Ok(format!("DuckDB {version}"))
        }
    }

    async fn session_count(&self) -> Result<u64> {
        Ok(1)
    }

    async fn table_status(&self, _database: &str, table: &str) -> Result<TableStatus> {
        let (schema, bare) = split_qualified(table);
        let rows = self.query_text_rows(
            "SELECT estimated_size, column_count, index_count, comment FROM duckdb_tables() \
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ?",
            &[schema.to_string(), bare.to_string()],
        )?;
        let Some(row) = rows.first() else {
            return Ok(TableStatus::default());
        };
        let estimated = row
            .first()
            .and_then(|v| v.as_deref())
            .and_then(|v| v.parse::<u64>().ok());
        let column_count = row
            .get(1)
            .and_then(|v| v.as_deref())
            .and_then(|v| v.parse::<u64>().ok());
        let comment = row.get(3).and_then(|v| v.clone()).filter(|v| !v.is_empty());
        Ok(TableStatus {
            engine: Some("DuckDB".to_string()),
            rows: estimated.filter(|rows| *rows > 0),
            auto_increment: None,
            row_format: None,
            created: None,
            updated: None,
            checked: None,
            index_length: None,
            data_length: None,
            max_data_length: None,
            data_free: None,
            collation: None,
            create_options: column_count.map(|count| format!("{count} 列")),
            comment,
            ttl: None,
            preview: None,
        })
    }

    async fn table_statuses(&self, _database: &str) -> Result<Vec<(String, TableStatus)>> {
        let rows = self.query_text_rows(
            "SELECT schema_name, table_name, estimated_size, column_count, comment \
             FROM duckdb_tables() \
             WHERE database_name = current_database() AND NOT internal AND NOT temporary \
               AND schema_name NOT IN ('information_schema', 'pg_catalog') \
             ORDER BY schema_name, table_name",
            &[],
        )?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let schema = row.first().and_then(|v| v.clone()).unwrap_or_default();
                let name = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
                let estimated = row
                    .get(2)
                    .and_then(|v| v.as_deref())
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|rows| *rows > 0);
                let comment = row.get(4).and_then(|v| v.clone()).filter(|v| !v.is_empty());
                (
                    format!("{schema}.{name}"),
                    TableStatus {
                        engine: Some("DuckDB".to_string()),
                        rows: estimated,
                        comment,
                        ..Default::default()
                    },
                )
            })
            .collect())
    }

    async fn object_ddl(
        &self,
        _database: &str,
        name: &str,
        is_view: bool,
    ) -> Result<Option<String>> {
        self.object_ddl_sync(name, is_view)
    }

    async fn alter_database_options(
        &self,
        _name: &str,
        _original: &DatabaseOptions,
        _modified: &DatabaseOptions,
    ) -> Result<()> {
        Ok(())
    }

    fn alter_database_sql(
        &self,
        _name: &str,
        _original: &DatabaseOptions,
        _modified: &DatabaseOptions,
    ) -> String {
        String::new()
    }

    fn column_types(&self) -> Vec<&'static str> {
        vec![
            "BOOLEAN",
            "TINYINT",
            "SMALLINT",
            "INTEGER",
            "BIGINT",
            "HUGEINT",
            "UTINYINT",
            "USMALLINT",
            "UINTEGER",
            "UBIGINT",
            "FLOAT",
            "DOUBLE",
            "DECIMAL",
            "VARCHAR",
            "BLOB",
            "DATE",
            "TIME",
            "TIMESTAMP",
            "TIMESTAMPTZ",
            "UUID",
            "JSON",
            "INTERVAL",
        ]
    }

    fn storage_engines(&self) -> Vec<&'static str> {
        Vec::new()
    }

    async fn character_sets(&self) -> Result<Vec<String>> {
        Ok(vec!["UTF-8".to_string()])
    }

    async fn collations(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn list_routines(&self, _database: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn list_events(&self, _database: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn backup_object_metadata(
        &self,
        _database: &str,
        kind: BackupObjectKind,
        name: &str,
    ) -> Result<ObjectDump> {
        match kind {
            BackupObjectKind::Table => {
                let ddl = self.object_ddl_sync(name, false)?.unwrap_or_default();
                let fields = self
                    .columns("main", name)
                    .await?
                    .into_iter()
                    .map(|column| column.name)
                    .collect();
                let (schema, _bare) = split_qualified(name);
                let references = self
                    .query_text_rows(
                        "SELECT DISTINCT referenced_table FROM duckdb_constraints() \
                         WHERE database_name = current_database() AND schema_name = ? \
                           AND table_name = ? AND constraint_type = 'FOREIGN KEY' \
                           AND referenced_table IS NOT NULL",
                        &[schema.to_string(), split_qualified(name).1.to_string()],
                    )?
                    .into_iter()
                    .filter_map(|row| row.into_iter().next().flatten())
                    .collect();
                Ok(ObjectDump {
                    name: name.to_string(),
                    kind,
                    ddl,
                    drop_ddl: format!("DROP TABLE IF EXISTS {}", quote_qualified(name)),
                    references,
                    fields,
                    trigger_ddl: Vec::new(),
                    rows: Vec::new(),
                })
            }
            BackupObjectKind::View => Ok(ObjectDump {
                name: name.to_string(),
                kind,
                ddl: self.object_ddl_sync(name, true)?.unwrap_or_default(),
                drop_ddl: format!("DROP VIEW IF EXISTS {}", quote_qualified(name)),
                references: Vec::new(),
                fields: Vec::new(),
                trigger_ddl: Vec::new(),
                rows: Vec::new(),
            }),
            BackupObjectKind::Function | BackupObjectKind::Event => Ok(ObjectDump {
                name: name.to_string(),
                kind,
                ddl: String::new(),
                drop_ddl: String::new(),
                references: Vec::new(),
                fields: Vec::new(),
                trigger_ddl: Vec::new(),
                rows: Vec::new(),
            }),
        }
    }

    async fn stream_table_rows(
        &self,
        _database: &str,
        table: &str,
        on_row: &mut (dyn for<'a> FnMut(&'a str) -> Result<()> + Send),
    ) -> Result<u64> {
        let sql = format!("SELECT * FROM {}", quote_qualified(table));
        let guard = self.lock()?;
        let mut stmt = guard.prepare(&sql).map_err(map_query_error)?;
        let mut rows = stmt.query([]).map_err(map_query_error)?;
        let width = rows.as_ref().map(|s| s.column_count()).unwrap_or(0);
        let mut count = 0u64;
        while let Some(row) = rows.next().map_err(map_query_error)? {
            let mut tuple = String::from("(");
            for index in 0..width {
                if index > 0 {
                    tuple.push_str(", ");
                }
                let value = row.get_ref(index).map_err(map_query_error)?;
                tuple.push_str(&render_literal(&decode_cell_ref(value)));
            }
            tuple.push(')');
            on_row(&tuple)?;
            count += 1;
        }
        Ok(count)
    }

    async fn restore_object(&self, _database: &str, object: &ObjectDump) -> Result<()> {
        let guard = self.lock()?;
        restore_object_on(&guard, object)
    }

    async fn table_schema(&self, _database: &str, table: &str) -> Result<TableSchema> {
        let columns = self.column_rows(table)?;
        let mut schema = TableSchema {
            columns: columns
                .into_iter()
                .map(|column| {
                    let (data_type, length, decimals) = parse_declared_type(&column.data_type);
                    let auto_increment = column
                        .default
                        .as_deref()
                        .is_some_and(|value| value.to_ascii_lowercase().contains("nextval("));
                    ColumnDef {
                        name: column.name,
                        data_type,
                        length,
                        decimals,
                        nullable: column.nullable,
                        default: column.default.unwrap_or_default(),
                        primary_key: column.primary_key,
                        auto_increment,
                        identity: String::new(),
                        identity_start: String::new(),
                        identity_increment: String::new(),
                        unsigned: false,
                        zerofill: false,
                        sparse: false,
                        comment: column.comment,
                        charset: String::new(),
                        collation: String::new(),
                        extra: String::new(),
                        generated: String::new(),
                        stored: false,
                    }
                })
                .collect(),
            ..Default::default()
        };
        let (schema_name, bare) = split_qualified(table);
        let constraints = self.query_text_rows(
            "SELECT constraint_type, constraint_text, expression, constraint_column_names, \
                    referenced_table, referenced_column_names \
             FROM duckdb_constraints() \
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ? \
             ORDER BY constraint_index",
            &[schema_name.to_string(), bare.to_string()],
        )?;
        for row in constraints {
            let kind = row.first().and_then(|v| v.as_deref()).unwrap_or("");
            let text = row.get(1).and_then(|v| v.as_deref()).unwrap_or("");
            let expression = row.get(2).and_then(|v| v.as_deref()).unwrap_or("");
            let columns = row
                .get(3)
                .and_then(|v| v.as_deref())
                .map(parse_list_text)
                .unwrap_or_default();
            let referenced_table = row.get(4).and_then(|v| v.as_deref());
            let referenced_columns = row
                .get(5)
                .and_then(|v| v.as_deref())
                .map(parse_list_text)
                .unwrap_or_default();
            match kind {
                "UNIQUE" if !columns.is_empty() => {
                    schema.unique_keys.push(UniqueKeyDef {
                        name: String::new(),
                        columns,
                    });
                }
                "CHECK" if !expression.is_empty() => {
                    schema.checks.push(CheckDef {
                        name: String::new(),
                        expression: expression.to_string(),
                    });
                }
                "FOREIGN KEY" if !columns.is_empty() => {
                    if let Some(referenced) = referenced_table {
                        schema.foreign_keys.push(ForeignKeyDef {
                            name: String::new(),
                            columns,
                            referenced_schema: schema_name.to_string(),
                            referenced_table: referenced.to_string(),
                            referenced_columns,
                            on_delete: String::new(),
                            on_update: String::new(),
                        });
                    }
                }
                _ => {
                    let _ = text;
                }
            }
        }
        let indexes = self.query_text_rows(
            "SELECT index_name, is_unique, is_primary, sql FROM duckdb_indexes() \
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ? \
             ORDER BY index_name",
            &[schema_name.to_string(), bare.to_string()],
        )?;
        for row in indexes {
            let name = row.first().and_then(|v| v.clone()).unwrap_or_default();
            let unique = row
                .get(1)
                .and_then(|v| v.as_deref())
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
            let primary = row
                .get(2)
                .and_then(|v| v.as_deref())
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
            let sql = row.get(3).and_then(|v| v.as_deref()).unwrap_or("");
            schema.indexes.push(IndexDef {
                name,
                columns: parse_index_columns(sql),
                unique,
                primary,
                index_type: String::new(),
                comment: String::new(),
            });
        }
        Ok(schema)
    }

    fn table_schema_sql(
        &self,
        _database: &str,
        table: &str,
        original: Option<&TableSchema>,
        modified: &TableSchema,
    ) -> String {
        match original {
            None => {
                let mut statements = vec![create_table_statement(table, modified)];
                statements.extend(create_index_statements(table, &modified.indexes));
                statements.join(";\n")
            }
            Some(original) => alter_table_statements(table, original, modified).join(";\n"),
        }
    }

    async fn save_table_schema(
        &self,
        database: &str,
        table: &str,
        original: Option<&TableSchema>,
        modified: &TableSchema,
    ) -> Result<()> {
        // An alter script on a table with explicit indexes drops and recreates them around the
        // column changes; run the whole script in one transaction so a failed statement restores
        // the indexes.
        let sql = self.table_schema_sql(database, table, original, modified);
        if sql.trim().is_empty() {
            return Ok(());
        }
        let guard = self.lock()?;
        in_transaction(&guard, || {
            for statement in split_statements(&sql) {
                execute_one(&guard, &statement)?;
            }
            Ok(())
        })
    }

    async fn view_details(&self, _database: &str, name: &str) -> Result<ViewDetails> {
        let definition = self
            .object_ddl_sync(name, true)?
            .ok_or_else(|| Error::Query(format!("view {name} not found")))?;
        Ok(ViewDetails {
            info: ViewInfo {
                name: name.to_string(),
                ..Default::default()
            },
            definition,
            character_set_client: String::new(),
            collation_connection: String::new(),
        })
    }

    fn view_sql(&self, _database: &str, original: Option<&str>, edit: &ViewEdit) -> String {
        let mut statements = Vec::new();
        if let Some(original) = original {
            statements.push(format!("DROP VIEW IF EXISTS {}", quote_qualified(original)));
        }
        let definition = edit.definition.trim().trim_end_matches(';');
        if !definition.is_empty() {
            statements.push(definition.to_string());
        }
        statements.join(";\n")
    }

    async fn save_view(
        &self,
        database: &str,
        original: Option<&str>,
        edit: &ViewEdit,
    ) -> Result<()> {
        let sql = self.view_sql(database, original, edit);
        if sql.trim().is_empty() {
            return Ok(());
        }
        self.execute_query(Some(database), &sql).await.map(|_| ())
    }

    async fn drop_view(&self, _database: &str, name: &str) -> Result<()> {
        self.run_sql(&format!("DROP VIEW {}", quote_qualified(name)))
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// DuckDB helpers
// ---------------------------------------------------------------------------------------------

fn map_query_error(error: duckdb::Error) -> Error {
    Error::Query(error.to_string())
}

fn empty_result(statement: String) -> QueryResult {
    QueryResult {
        statement,
        columns: Vec::new(),
        rows: Vec::new(),
        rows_affected: 0,
        has_result_set: false,
        last_insert_id: None,
        truncated: false,
    }
}

fn query_text_rows_on(
    connection: &DuckConnection,
    sql: &str,
    binds: &[String],
) -> Result<Vec<Vec<Option<String>>>> {
    let mut stmt = connection.prepare(sql).map_err(map_query_error)?;
    let mut rows = stmt
        .query(params_from_iter(binds.iter().map(String::as_str)))
        .map_err(map_query_error)?;
    let width = rows.as_ref().map(|s| s.column_count()).unwrap_or(0);
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(map_query_error)? {
        let mut values = Vec::with_capacity(width);
        for index in 0..width {
            let value = row.get_ref(index).map_err(map_query_error)?;
            values.push(value_ref_text(value));
        }
        out.push(values);
    }
    Ok(out)
}

fn in_transaction<T>(connection: &DuckConnection, run: impl FnOnce() -> Result<T>) -> Result<T> {
    connection
        .execute_batch("BEGIN TRANSACTION")
        .map_err(map_query_error)?;
    match run() {
        Ok(value) => {
            connection
                .execute_batch("COMMIT")
                .map_err(map_query_error)?;
            Ok(value)
        }
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// Run one statement (already split from a script) and decode its single result.
fn execute_one(connection: &DuckConnection, sql: &str) -> Result<QueryResult> {
    let statement = sql.trim().to_string();
    if returns_result_set(sql) {
        let mut stmt = connection.prepare(sql).map_err(map_query_error)?;
        let mut rows = stmt.query([]).map_err(map_query_error)?;
        let width = rows.as_ref().map(|s| s.column_count()).unwrap_or(0);
        let names: Vec<String> = rows
            .as_ref()
            .map(|stmt| stmt.column_names())
            .unwrap_or_default();
        let types: Vec<String> = rows
            .as_ref()
            .map(|stmt| {
                stmt.schema()
                    .fields()
                    .iter()
                    .map(|field| arrow_type_name(field.data_type()))
                    .collect()
            })
            .unwrap_or_default();
        let columns: Vec<ColumnInfo> = (0..width)
            .map(|index| ColumnInfo {
                name: names.get(index).cloned().unwrap_or_default(),
                data_type: types.get(index).cloned().unwrap_or_default(),
                nullable: true,
                primary_key: false,
                auto_increment: false,
                generated: false,
                comment: String::new(),
            })
            .collect();
        let limit = dbear_core::query_row_limit();
        let mut out_rows = Vec::new();
        let mut truncated = false;
        while let Some(row) = rows.next().map_err(map_query_error)? {
            if limit > 0 && out_rows.len() >= limit as usize {
                truncated = true;
                continue;
            }
            let mut values = Vec::with_capacity(width);
            for index in 0..width {
                let value = row.get_ref(index).map_err(map_query_error)?;
                values.push(decode_cell_ref(value));
            }
            out_rows.push(values);
        }
        Ok(QueryResult {
            statement,
            columns,
            rows: out_rows,
            rows_affected: 0,
            has_result_set: true,
            last_insert_id: None,
            truncated,
        })
    } else {
        let mut stmt = connection.prepare(sql).map_err(map_query_error)?;
        let affected = match stmt.execute([]) {
            Ok(count) => count,
            Err(duckdb::Error::ExecuteReturnedResults) => {
                // A statement classified as DML/DDL turned out to produce rows (for example an
                // engine pragma with a result); consume them instead of failing.
                let mut rows = stmt.query([]).map_err(map_query_error)?;
                let mut consumed = 0usize;
                while rows.next().map_err(map_query_error)?.is_some() {
                    consumed += 1;
                }
                consumed
            }
            Err(error) => return Err(map_query_error(error)),
        };
        Ok(QueryResult {
            statement,
            columns: Vec::new(),
            rows: Vec::new(),
            rows_affected: affected as u64,
            has_result_set: false,
            last_insert_id: None,
            truncated: false,
        })
    }
}

fn arrow_type_name(data_type: &ArrowDataType) -> String {
    match data_type {
        ArrowDataType::Null => "NULL",
        ArrowDataType::Boolean => "BOOLEAN",
        ArrowDataType::Int8 => "TINYINT",
        ArrowDataType::Int16 => "SMALLINT",
        ArrowDataType::Int32 => "INTEGER",
        ArrowDataType::Int64 => "BIGINT",
        ArrowDataType::UInt8 => "UTINYINT",
        ArrowDataType::UInt16 => "USMALLINT",
        ArrowDataType::UInt32 => "UINTEGER",
        ArrowDataType::UInt64 => "UBIGINT",
        ArrowDataType::Float16 => "FLOAT",
        ArrowDataType::Float32 => "FLOAT",
        ArrowDataType::Float64 => "DOUBLE",
        ArrowDataType::Utf8 | ArrowDataType::LargeUtf8 | ArrowDataType::Utf8View => "VARCHAR",
        ArrowDataType::Binary
        | ArrowDataType::LargeBinary
        | ArrowDataType::BinaryView
        | ArrowDataType::FixedSizeBinary(_) => "BLOB",
        ArrowDataType::Date32 | ArrowDataType::Date64 => "DATE",
        ArrowDataType::Time32(_) | ArrowDataType::Time64(_) => "TIME",
        ArrowDataType::Timestamp(_, timezone) if timezone.is_some() => "TIMESTAMP WITH TIME ZONE",
        ArrowDataType::Timestamp(_, _) => "TIMESTAMP",
        ArrowDataType::Duration(_) => "INTERVAL",
        ArrowDataType::Interval(_) => "INTERVAL",
        ArrowDataType::Decimal128(_, scale) | ArrowDataType::Decimal256(_, scale) => {
            return format!("DECIMAL(38,{scale})");
        }
        ArrowDataType::List(_)
        | ArrowDataType::LargeList(_)
        | ArrowDataType::FixedSizeList(_, _) => "LIST",
        ArrowDataType::Struct(_) => "STRUCT",
        ArrowDataType::Map(_, _) => "MAP",
        ArrowDataType::Dictionary(_, value) => return arrow_type_name(value),
        other => return format!("{other:?}"),
    }
    .to_string()
}

fn value_ref_text(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Boolean(value) => Some(value.to_string()),
        ValueRef::TinyInt(value) => Some(value.to_string()),
        ValueRef::SmallInt(value) => Some(value.to_string()),
        ValueRef::Int(value) => Some(value.to_string()),
        ValueRef::BigInt(value) => Some(value.to_string()),
        ValueRef::HugeInt(value) => Some(value.to_string()),
        ValueRef::UHugeInt(value) => Some(value.to_string()),
        ValueRef::UTinyInt(value) => Some(value.to_string()),
        ValueRef::USmallInt(value) => Some(value.to_string()),
        ValueRef::UInt(value) => Some(value.to_string()),
        ValueRef::UBigInt(value) => Some(value.to_string()),
        ValueRef::Float(value) => Some(value.to_string()),
        ValueRef::Double(value) => Some(value.to_string()),
        ValueRef::Decimal(value) => Some(value.to_string()),
        ValueRef::Text(value) => Some(String::from_utf8_lossy(value).into_owned()),
        other => Some(value_to_text(&other.to_owned())),
    }
}

fn decode_cell_ref(value: ValueRef<'_>) -> CellValue {
    match value {
        ValueRef::Null => CellValue::Null,
        ValueRef::Boolean(value) => CellValue::Bool(value),
        ValueRef::TinyInt(value) => CellValue::Int(i64::from(value)),
        ValueRef::SmallInt(value) => CellValue::Int(i64::from(value)),
        ValueRef::Int(value) => CellValue::Int(i64::from(value)),
        ValueRef::BigInt(value) => CellValue::Int(value),
        ValueRef::HugeInt(value) => CellValue::Text(value.to_string()),
        ValueRef::UHugeInt(value) => CellValue::Text(value.to_string()),
        ValueRef::UTinyInt(value) => CellValue::Uint(u64::from(value)),
        ValueRef::USmallInt(value) => CellValue::Uint(u64::from(value)),
        ValueRef::UInt(value) => CellValue::Uint(u64::from(value)),
        ValueRef::UBigInt(value) => CellValue::Uint(value),
        ValueRef::Float(value) => CellValue::Float(f64::from(value)),
        ValueRef::Double(value) => CellValue::Float(value),
        ValueRef::Decimal(value) => CellValue::Text(value.to_string()),
        ValueRef::Timestamp(unit, value) => CellValue::Text(format_timestamp(unit, value)),
        ValueRef::Date32(days) => CellValue::Text(format_date(days)),
        ValueRef::Time64(unit, value) => CellValue::Text(format_time(unit, value)),
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => CellValue::Text(format!("{months} months {days} days {nanos} nanos")),
        ValueRef::Text(value) => CellValue::Text(String::from_utf8_lossy(value).into_owned()),
        ValueRef::Blob(value) => CellValue::Bytes(value.to_vec()),
        ValueRef::Geometry(value) => CellValue::Bytes(value.to_vec()),
        other => CellValue::Text(value_to_text(&other.to_owned())),
    }
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Boolean(value) => value.to_string(),
        Value::TinyInt(value) => value.to_string(),
        Value::SmallInt(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::BigInt(value) => value.to_string(),
        Value::HugeInt(value) => value.to_string(),
        Value::UHugeInt(value) => value.to_string(),
        Value::UTinyInt(value) => value.to_string(),
        Value::USmallInt(value) => value.to_string(),
        Value::UInt(value) => value.to_string(),
        Value::UBigInt(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
        Value::Double(value) => value.to_string(),
        Value::Decimal(value) => value.to_string(),
        Value::Timestamp(unit, value) => format_timestamp(*unit, *value),
        Value::Date32(days) => format_date(*days),
        Value::Time64(unit, value) => format_time(*unit, *value),
        Value::Interval {
            months,
            days,
            nanos,
        } => format!("{months} months {days} days {nanos} nanos"),
        Value::Text(value) => value.clone(),
        Value::Blob(value) => format!("<BLOB {} bytes>", value.len()),
        Value::Geometry(value) => format!("<GEOMETRY {} bytes>", value.len()),
        Value::List(items) | Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(value_to_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Enum(value) => value.clone(),
        Value::Struct(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, value)| format!("{key}: {}", value_to_text(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Map(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, value)| format!("{}: {}", value_to_text(key), value_to_text(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Union(value) => value_to_text(value),
        other => format!("{other:?}"),
    }
}

fn format_timestamp(unit: TimeUnit, value: i64) -> String {
    let micros = unit.to_micros(value);
    let Some(datetime) = chrono::DateTime::from_timestamp_micros(micros) else {
        return value.to_string();
    };
    let naive = datetime.naive_utc();
    let base = naive.format("%Y-%m-%d %H:%M:%S").to_string();
    let fraction = naive.nanosecond() / 1_000;
    if fraction == 0 {
        base
    } else {
        let text = format!("{fraction:06}");
        format!("{base}.{}", text.trim_end_matches('0'))
    }
}

fn format_date(days: i32) -> String {
    NaiveDate::from_ymd_opt(1970, 1, 1)
        .and_then(|epoch| epoch.checked_add_signed(chrono::Duration::days(i64::from(days))))
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| days.to_string())
}

fn format_time(unit: TimeUnit, value: i64) -> String {
    let micros = unit.to_micros(value);
    let seconds = micros.div_euclid(1_000_000);
    let fraction = micros.rem_euclid(1_000_000) as u32;
    let Some(time) =
        NaiveTime::from_num_seconds_from_midnight_opt(seconds as u32, fraction * 1_000)
    else {
        return value.to_string();
    };
    let base = time.format("%H:%M:%S").to_string();
    if fraction == 0 {
        base
    } else {
        let text = format!("{fraction:06}");
        format!("{base}.{}", text.trim_end_matches('0'))
    }
}

/// Turn a DuckDB list's text representation (`[a, b]` or `['a', 'b']`) into its elements.
fn parse_list_text(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    if inner.is_empty() {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = inner.chars().peekable();
    while let Some(character) = chars.next() {
        if let Some(active) = quote {
            if character == active {
                if chars.peek() == Some(&active) {
                    current.push(character);
                    chars.next();
                } else {
                    quote = None;
                }
            } else {
                current.push(character);
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '[' | '{' | '(' => {
                depth += 1;
                current.push(character);
            }
            ']' | '}' | ')' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => {
                let item = current.trim().to_string();
                if !item.is_empty() {
                    items.push(item);
                }
                current.clear();
            }
            _ => current.push(character),
        }
    }
    let item = current.trim().to_string();
    if !item.is_empty() {
        items.push(item);
    }
    items
}

fn key_clause(keys: &[(String, Option<String>)]) -> (String, Vec<String>) {
    let mut clauses = Vec::with_capacity(keys.len());
    let mut binds = Vec::new();
    for (column, value) in keys {
        let column = quote_identifier(column);
        match value {
            Some(value) => {
                clauses.push(format!("{column} = ?"));
                binds.push(value.clone());
            }
            None => clauses.push(format!("{column} IS NULL")),
        }
    }
    (clauses.join(" AND "), binds)
}

fn quote_identifier(identifier: &str) -> String {
    let mut out = String::with_capacity(identifier.len() + 2);
    out.push('"');
    for character in identifier.chars() {
        if character == '"' {
            out.push('"');
        }
        out.push(character);
    }
    out.push('"');
    out
}

fn quote_qualified(name: &str) -> String {
    name.split('.')
        .map(quote_identifier)
        .collect::<Vec<_>>()
        .join(".")
}

fn split_qualified(name: &str) -> (&str, &str) {
    match name.split_once('.') {
        Some((schema, table)) => (schema, table),
        None => ("main", name),
    }
}

fn quote_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for character in value.chars() {
        if character == '\'' {
            out.push('\'');
        }
        out.push(character);
    }
    out.push('\'');
    out
}

fn like_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn render_literal(value: &CellValue) -> String {
    match value {
        CellValue::Null => "NULL".to_string(),
        CellValue::Bool(value) => value.to_string(),
        CellValue::Int(value) => value.to_string(),
        CellValue::Uint(value) => value.to_string(),
        CellValue::Float(value) => {
            if value.is_finite() {
                value.to_string()
            } else {
                "NULL".to_string()
            }
        }
        CellValue::Text(text) => quote_literal(text),
        CellValue::Bytes(bytes) => {
            let mut hex = String::with_capacity(bytes.len() * 2 + 12);
            hex.push_str("from_hex('");
            for byte in bytes {
                hex.push_str(&format!("{byte:02X}"));
            }
            hex.push_str("')");
            hex
        }
    }
}

fn order_clause(page: &PageRequest) -> String {
    if page.order_by.is_empty() {
        return String::new();
    }
    let terms = page
        .order_by
        .iter()
        .map(|sort| {
            format!(
                "{} {}",
                quote_identifier(&sort.column),
                if sort.descending { "DESC" } else { "ASC" }
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(" ORDER BY {terms}")
}

fn filter_clause(filter: &[FilterNode]) -> (String, Vec<String>) {
    let mut binds: Vec<String> = Vec::new();
    match filter_fragment(filter, &mut binds) {
        Some(expression) => (format!(" WHERE {expression}"), binds),
        None => (String::new(), Vec::new()),
    }
}

fn filter_fragment(filter: &[FilterNode], binds: &mut Vec<String>) -> Option<String> {
    let mut clauses: Vec<String> = Vec::new();
    for node in filter {
        let piece = match node {
            FilterNode::Condition(condition) => condition_piece(condition, binds),
            FilterNode::Group(group) => {
                if !group.enabled {
                    None
                } else {
                    filter_fragment(&group.children, binds).map(|inner| format!("({inner})"))
                }
            }
            FilterNode::Expression(expression) => expression.sql_fragment(),
        };
        let Some(piece) = piece else {
            continue;
        };
        if clauses.is_empty() {
            clauses.push(piece);
        } else {
            let conjunction = match node.conjunction() {
                FilterConjunction::And => "AND",
                FilterConjunction::Or => "OR",
            };
            clauses.push(format!("{conjunction} {piece}"));
        }
    }
    (!clauses.is_empty()).then(|| clauses.join(" "))
}

fn condition_piece(condition: &FilterCondition, binds: &mut Vec<String>) -> Option<String> {
    if !condition.enabled || condition.column.is_empty() {
        return None;
    }
    let operator = condition.operator;
    if operator.needs_value() && condition.value.is_empty() {
        return None;
    }
    if operator.needs_second_value() && condition.value2.is_empty() {
        return None;
    }
    let column = quote_identifier(&condition.column);
    let piece = match operator {
        FilterOperator::Equal => {
            binds.push(condition.value.clone());
            format!("{column} = ?")
        }
        FilterOperator::NotEqual => {
            binds.push(condition.value.clone());
            format!("{column} <> ?")
        }
        FilterOperator::LessThan => {
            binds.push(condition.value.clone());
            format!("{column} < ?")
        }
        FilterOperator::LessOrEqual => {
            binds.push(condition.value.clone());
            format!("{column} <= ?")
        }
        FilterOperator::GreaterThan => {
            binds.push(condition.value.clone());
            format!("{column} > ?")
        }
        FilterOperator::GreaterOrEqual => {
            binds.push(condition.value.clone());
            format!("{column} >= ?")
        }
        FilterOperator::Contains => {
            binds.push(format!("%{}%", like_escape(&condition.value)));
            format!("{column} LIKE ? ESCAPE '\\'")
        }
        FilterOperator::NotContains => {
            binds.push(format!("%{}%", like_escape(&condition.value)));
            format!("{column} NOT LIKE ? ESCAPE '\\'")
        }
        FilterOperator::StartsWith => {
            binds.push(format!("{}%", like_escape(&condition.value)));
            format!("{column} LIKE ? ESCAPE '\\'")
        }
        FilterOperator::NotStartsWith => {
            binds.push(format!("{}%", like_escape(&condition.value)));
            format!("{column} NOT LIKE ? ESCAPE '\\'")
        }
        FilterOperator::EndsWith => {
            binds.push(format!("%{}", like_escape(&condition.value)));
            format!("{column} LIKE ? ESCAPE '\\'")
        }
        FilterOperator::NotEndsWith => {
            binds.push(format!("%{}", like_escape(&condition.value)));
            format!("{column} NOT LIKE ? ESCAPE '\\'")
        }
        FilterOperator::IsNull => format!("{column} IS NULL"),
        FilterOperator::IsNotNull => format!("{column} IS NOT NULL"),
        FilterOperator::IsEmpty => format!("({column} IS NULL OR {column} = '')"),
        FilterOperator::IsNotEmpty => format!("({column} IS NOT NULL AND {column} <> '')"),
        FilterOperator::Between => {
            binds.push(condition.value.clone());
            binds.push(condition.value2.clone());
            format!("{column} BETWEEN ? AND ?")
        }
        FilterOperator::NotBetween => {
            binds.push(condition.value.clone());
            binds.push(condition.value2.clone());
            format!("{column} NOT BETWEEN ? AND ?")
        }
        FilterOperator::InList => {
            let values = condition.list_values();
            if values.is_empty() {
                return None;
            }
            let placeholders = vec!["?"; values.len()].join(", ");
            binds.extend(values);
            format!("{column} IN ({placeholders})")
        }
        FilterOperator::NotInList => {
            let values = condition.list_values();
            if values.is_empty() {
                return None;
            }
            let placeholders = vec!["?"; values.len()].join(", ");
            binds.extend(values);
            format!("{column} NOT IN ({placeholders})")
        }
    };
    Some(piece)
}

fn parse_declared_type(declared: &str) -> (String, String, String) {
    let declared = declared.trim();
    if declared.is_empty() {
        return (String::new(), String::new(), String::new());
    }
    match declared.split_once('(') {
        Some((base, rest)) if rest.ends_with(')') => {
            let inner = &rest[..rest.len() - 1];
            if !inner
                .chars()
                .all(|character| character.is_ascii_digit() || character == ',' || character == ' ')
            {
                // Complex types (`STRUCT(...)`, `MAP(...)`, `DECIMAL(...)` aliases) keep their
                // full declaration as the base type.
                return (declared.to_string(), String::new(), String::new());
            }
            let mut parts = inner.splitn(2, ',');
            let length = parts.next().unwrap_or("").trim().to_string();
            let decimals = parts.next().unwrap_or("").trim().to_string();
            (base.trim().to_string(), length, decimals)
        }
        _ => (declared.to_string(), String::new(), String::new()),
    }
}

fn parse_index_columns(sql: &str) -> Vec<IndexColumnDef> {
    let Some(open) = sql.find('(') else {
        return Vec::new();
    };
    let Some(close) = sql.rfind(')') else {
        return Vec::new();
    };
    if close <= open {
        return Vec::new();
    }
    let inner = &sql[open + 1..close];
    split_top_level_commas(inner)
        .into_iter()
        .filter_map(|item| {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            let upper = item.to_ascii_uppercase();
            let descending = upper.ends_with(" DESC");
            let name = if descending {
                item[..item.len() - 5].trim()
            } else if upper.ends_with(" ASC") {
                item[..item.len() - 4].trim()
            } else {
                item
            };
            let name = name.trim_matches('"').replace("\"\"", "\"");
            Some(IndexColumnDef {
                name,
                descending,
                prefix_length: String::new(),
            })
        })
        .collect()
}

fn split_top_level_commas(text: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        if let Some(active) = quote {
            if character == active {
                if chars.peek().is_some_and(|(_, next)| *next == active) {
                    chars.next();
                } else {
                    quote = None;
                }
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    items.push(&text[start..]);
    items
}

fn column_type_sql(column: &ColumnDef) -> String {
    let base = column.data_type.trim();
    let base = if base.is_empty() { "VARCHAR" } else { base };
    if base.contains('(') {
        return base.to_string();
    }
    let length = column.length.trim();
    let decimals = column.decimals.trim();
    if length.is_empty() {
        base.to_string()
    } else if decimals.is_empty() {
        format!("{base}({length})")
    } else {
        format!("{base}({length},{decimals})")
    }
}

fn column_definition(column: &ColumnDef, inline_primary_key: bool) -> String {
    let mut text = format!(
        "{} {}",
        quote_identifier(&column.name),
        column_type_sql(column)
    );
    if !column.nullable {
        text.push_str(" NOT NULL");
    }
    let default = column.default.trim();
    if !default.is_empty() {
        text.push_str(&format!(" DEFAULT {default}"));
    }
    if column.primary_key && inline_primary_key {
        text.push_str(" PRIMARY KEY");
    }
    text
}

fn foreign_key_reference(table_schema: &str, foreign_key: &ForeignKeyDef) -> String {
    let referenced_schema = foreign_key.referenced_schema.trim();
    let referenced_table = foreign_key.referenced_table.trim();
    let target = if referenced_schema.is_empty() || referenced_schema == table_schema {
        quote_identifier(referenced_table)
    } else {
        format!(
            "{}.{}",
            quote_identifier(referenced_schema),
            quote_identifier(referenced_table)
        )
    };
    let columns = foreign_key
        .columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    let referenced_columns = foreign_key
        .referenced_columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    if referenced_columns.is_empty() {
        format!("FOREIGN KEY ({columns}) REFERENCES {target}")
    } else {
        format!("FOREIGN KEY ({columns}) REFERENCES {target} ({referenced_columns})")
    }
}

fn create_table_statement(table: &str, schema: &TableSchema) -> String {
    let qualified = quote_qualified(table);
    let (table_schema, _) = split_qualified(table);
    let pk_columns: Vec<&ColumnDef> = schema
        .columns
        .iter()
        .filter(|column| column.primary_key)
        .collect();
    let inline_pk = pk_columns.len() <= 1;
    let mut definitions: Vec<String> = schema
        .columns
        .iter()
        .map(|column| column_definition(column, inline_pk))
        .collect();
    if pk_columns.len() > 1 {
        let columns = pk_columns
            .iter()
            .map(|column| quote_identifier(&column.name))
            .collect::<Vec<_>>()
            .join(", ");
        definitions.push(format!("PRIMARY KEY ({columns})"));
    }
    for unique in &schema.unique_keys {
        if unique.columns.is_empty() {
            continue;
        }
        let columns = unique
            .columns
            .iter()
            .map(|column| quote_identifier(column))
            .collect::<Vec<_>>()
            .join(", ");
        let name = unique.name.trim();
        if name.is_empty() {
            definitions.push(format!("UNIQUE ({columns})"));
        } else {
            definitions.push(format!(
                "CONSTRAINT {} UNIQUE ({columns})",
                quote_identifier(name)
            ));
        }
    }
    for check in &schema.checks {
        let expression = check.expression.trim();
        if expression.is_empty() {
            continue;
        }
        let name = check.name.trim();
        if name.is_empty() {
            definitions.push(format!("CHECK ({expression})"));
        } else {
            definitions.push(format!(
                "CONSTRAINT {} CHECK ({expression})",
                quote_identifier(name)
            ));
        }
    }
    for foreign_key in &schema.foreign_keys {
        if foreign_key.columns.is_empty() || foreign_key.referenced_table.is_empty() {
            continue;
        }
        let definition = foreign_key_reference(table_schema, foreign_key);
        let name = foreign_key.name.trim();
        if name.is_empty() {
            definitions.push(definition);
        } else {
            definitions.push(format!(
                "CONSTRAINT {} {definition}",
                quote_identifier(name)
            ));
        }
    }
    if definitions.is_empty() {
        definitions.push("dummy BOOLEAN".to_string());
    }
    format!("CREATE TABLE {qualified} ({})", definitions.join(", "))
}

fn qualified_index_name(table: &str, index_name: &str) -> String {
    let (schema, _) = split_qualified(table);
    format!(
        "{}.{}",
        quote_identifier(schema),
        quote_identifier(index_name)
    )
}

fn create_index_statements(table: &str, indexes: &[IndexDef]) -> Vec<String> {
    let qualified = quote_qualified(table);
    let mut statements = Vec::new();
    for index in indexes {
        if index.primary || index.name.trim().is_empty() || index.columns.is_empty() {
            continue;
        }
        let columns = index
            .columns
            .iter()
            .map(|column| {
                format!(
                    "{} {}",
                    quote_identifier(&column.name),
                    if column.descending { "DESC" } else { "ASC" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        statements.push(format!(
            "CREATE {}INDEX {} ON {qualified} ({columns})",
            if index.unique { "UNIQUE " } else { "" },
            quote_identifier(index.name.trim())
        ));
    }
    statements
}

fn alter_table_statements(
    table: &str,
    original: &TableSchema,
    modified: &TableSchema,
) -> Vec<String> {
    let qualified = quote_qualified(table);
    let mut statements = Vec::new();
    let original_columns: HashMap<&str, &ColumnDef> = original
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column))
        .collect();
    let modified_columns: HashMap<&str, &ColumnDef> = modified
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column))
        .collect();

    let mut column_runs = Vec::new();
    let mut column_mutations = false;
    for column in &modified.columns {
        if !original_columns.contains_key(column.name.as_str()) {
            column_runs.push(format!(
                "ALTER TABLE {qualified} ADD COLUMN {}",
                column_definition(column, false)
            ));
        }
    }
    for column in &original.columns {
        if !modified_columns.contains_key(column.name.as_str()) {
            column_runs.push(format!(
                "ALTER TABLE {qualified} DROP COLUMN {}",
                quote_identifier(&column.name)
            ));
            column_mutations = true;
        }
    }
    for column in &modified.columns {
        let Some(previous) = original_columns.get(column.name.as_str()) else {
            continue;
        };
        let column_name = quote_identifier(&column.name);
        let previous_type = column_type_sql(previous);
        let modified_type = column_type_sql(column);
        if previous_type != modified_type {
            column_runs.push(format!(
                "ALTER TABLE {qualified} ALTER COLUMN {column_name} TYPE {modified_type}"
            ));
            column_mutations = true;
        }
        if previous.nullable != column.nullable {
            column_runs.push(format!(
                "ALTER TABLE {qualified} ALTER COLUMN {column_name} {}",
                if column.nullable {
                    "DROP NOT NULL"
                } else {
                    "SET NOT NULL"
                }
            ));
            column_mutations = true;
        }
        if previous.default.trim() != column.default.trim() {
            let default = column.default.trim();
            if default.is_empty() {
                column_runs.push(format!(
                    "ALTER TABLE {qualified} ALTER COLUMN {column_name} DROP DEFAULT"
                ));
            } else {
                column_runs.push(format!(
                    "ALTER TABLE {qualified} ALTER COLUMN {column_name} SET DEFAULT {default}"
                ));
            }
        }
        if previous.primary_key != column.primary_key {
            column_runs.push(format!(
                "-- DuckDB cannot alter the primary key in place ({column_name}); rebuild the table"
            ));
        }
    }

    // DuckDB refuses most column alterations (drop/type/nullability) while explicit indexes
    // depend on the table, so those indexes are dropped up front and recreated at the end.
    let rebuild_indexes = column_mutations
        && original
            .indexes
            .iter()
            .any(|index| !index.primary && !index.name.trim().is_empty());
    if rebuild_indexes {
        for index in &original.indexes {
            if index.primary || index.name.trim().is_empty() {
                continue;
            }
            statements.push(format!(
                "DROP INDEX {}",
                qualified_index_name(table, index.name.trim())
            ));
        }
    }
    statements.extend(column_runs);

    let original_indexes: HashMap<&str, &IndexDef> = original
        .indexes
        .iter()
        .map(|index| (index.name.as_str(), index))
        .collect();
    let modified_indexes: HashMap<&str, &IndexDef> = modified
        .indexes
        .iter()
        .map(|index| (index.name.as_str(), index))
        .collect();
    for index in &modified.indexes {
        if index.primary || index.name.trim().is_empty() {
            continue;
        }
        if rebuild_indexes {
            statements.extend(create_index_statements(table, std::slice::from_ref(index)));
            continue;
        }
        match original_indexes.get(index.name.as_str()) {
            None => statements.extend(create_index_statements(table, std::slice::from_ref(index))),
            Some(previous) if *previous == index => {}
            Some(_) => {
                statements.push(format!(
                    "DROP INDEX {}",
                    qualified_index_name(table, index.name.trim())
                ));
                statements.extend(create_index_statements(table, std::slice::from_ref(index)));
            }
        }
    }
    if !rebuild_indexes {
        for index in &original.indexes {
            if index.primary
                || index.name.trim().is_empty()
                || modified_indexes.contains_key(index.name.as_str())
            {
                continue;
            }
            statements.push(format!(
                "DROP INDEX {}",
                qualified_index_name(table, index.name.trim())
            ));
        }
    }

    if original.unique_keys != modified.unique_keys {
        for unique in &modified.unique_keys {
            if unique.columns.is_empty() || original.unique_keys.contains(unique) {
                continue;
            }
            let columns = unique
                .columns
                .iter()
                .map(|column| quote_identifier(column))
                .collect::<Vec<_>>()
                .join(", ");
            let name = unique.name.trim();
            if name.is_empty() {
                statements.push(format!(
                    "-- DuckDB cannot add an unnamed UNIQUE constraint in place; rebuild the table"
                ));
            } else {
                statements.push(format!(
                    "ALTER TABLE {qualified} ADD CONSTRAINT {} UNIQUE ({columns})",
                    quote_identifier(name)
                ));
            }
        }
        for unique in &original.unique_keys {
            if !modified.unique_keys.contains(unique) {
                let name = unique.name.trim();
                statements.push(format!(
                    "-- DuckDB cannot drop UNIQUE constraint {} in place; rebuild the table",
                    if name.is_empty() { "(unnamed)" } else { name }
                ));
            }
        }
    }
    if original.checks != modified.checks {
        statements.push(
            "-- DuckDB cannot alter CHECK constraints in place; rebuild the table".to_string(),
        );
    }
    if original.foreign_keys != modified.foreign_keys {
        statements.push(
            "-- DuckDB cannot alter FOREIGN KEY constraints in place; rebuild the table"
                .to_string(),
        );
    }
    statements
}

fn restore_object_on(connection: &DuckConnection, object: &ObjectDump) -> Result<()> {
    let table = quote_qualified(&object.name);
    if object.kind == BackupObjectKind::View {
        connection
            .execute_batch(&format!("DROP VIEW IF EXISTS {table}"))
            .map_err(map_query_error)?;
        let ddl = object.ddl.trim().trim_end_matches(';');
        if !ddl.is_empty() {
            connection.execute_batch(ddl).map_err(map_query_error)?;
        }
        return Ok(());
    }
    if object.kind != BackupObjectKind::Table {
        return Ok(());
    }
    connection
        .execute_batch(&format!("DROP TABLE IF EXISTS {table}"))
        .map_err(map_query_error)?;
    let ddl = object.ddl.trim().trim_end_matches(';');
    if !ddl.is_empty() {
        connection.execute_batch(ddl).map_err(map_query_error)?;
    }
    if !object.fields.is_empty() && !object.rows.is_empty() {
        let columns = object
            .fields
            .iter()
            .map(|field| quote_identifier(field))
            .collect::<Vec<_>>()
            .join(", ");
        let mut batch: Vec<&str> = Vec::new();
        let mut bytes = 0usize;
        for row in &object.rows {
            if !batch.is_empty()
                && (batch.len() >= RESTORE_INSERT_BATCH_ROWS
                    || bytes + row.len() + 2 > RESTORE_INSERT_BATCH_BYTES)
            {
                insert_batch(connection, &table, &columns, &batch)?;
                batch.clear();
                bytes = 0;
            }
            bytes += row.len() + 2;
            batch.push(row.as_str());
        }
        if !batch.is_empty() {
            insert_batch(connection, &table, &columns, &batch)?;
        }
    }
    Ok(())
}

fn insert_batch(
    connection: &DuckConnection,
    table: &str,
    columns: &str,
    rows: &[&str],
) -> Result<()> {
    let sql = format!("INSERT INTO {table} ({columns}) VALUES {}", rows.join(", "));
    connection.execute_batch(&sql).map_err(map_query_error)
}

/// Whether a statement produces a result set (so it must run through `query`, not `execute`).
/// DuckDB returns a `Count` result for DDL/DML when queried, so the leading keyword decides.
fn returns_result_set(sql: &str) -> bool {
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if let Some(stripped) = rest.strip_prefix("--") {
            rest = stripped
                .split_once('\n')
                .map(|(_, after)| after)
                .unwrap_or("");
        } else if let Some(stripped) = rest.strip_prefix("/*") {
            rest = stripped
                .split_once("*/")
                .map(|(_, after)| after)
                .unwrap_or("");
        } else {
            break;
        }
    }
    let keyword: String = rest
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect();
    let keyword = keyword.to_ascii_uppercase();
    if matches!(
        keyword.as_str(),
        "SELECT"
            | "WITH"
            | "VALUES"
            | "EXPLAIN"
            | "PRAGMA"
            | "TABLE"
            | "SHOW"
            | "DESCRIBE"
            | "DESC"
            | "SUMMARIZE"
            | "FROM"
            | "PIVOT"
            | "UNPIVOT"
            | "CALL"
    ) {
        return true;
    }
    matches!(keyword.as_str(), "INSERT" | "UPDATE" | "DELETE")
        && sql.to_ascii_uppercase().contains("RETURNING")
}

/// Split a SQL script into statements on top-level semicolons, respecting string literals,
/// quoted identifiers and comments. Comment-only and empty fragments are dropped.
fn split_statements(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => {
                let fragment = sql[start..i].trim();
                if has_sql_content(fragment) {
                    statements.push(fragment.to_string());
                }
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    let fragment = sql[start..].trim();
    if has_sql_content(fragment) {
        statements.push(fragment.to_string());
    }
    statements
}

/// Whether a SQL fragment contains anything besides whitespace and comments.
fn has_sql_content(fragment: &str) -> bool {
    let bytes = fragment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            byte if byte.is_ascii_whitespace() => i += 1,
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            _ => return true,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_identifiers_and_literals() {
        assert_eq!(quote_identifier("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(
            quote_qualified("main.weird.table"),
            "\"main\".\"weird\".\"table\""
        );
        assert_eq!(quote_literal("it's"), "'it''s'");
        assert_eq!(
            parse_declared_type("DECIMAL(10,2)"),
            ("DECIMAL".into(), "10".into(), "2".into())
        );
        assert_eq!(
            parse_declared_type("VARCHAR"),
            ("VARCHAR".into(), "".into(), "".into())
        );
        assert_eq!(
            parse_declared_type("STRUCT(a INTEGER, b VARCHAR)"),
            ("STRUCT(a INTEGER, b VARCHAR)".into(), "".into(), "".into())
        );
    }

    #[test]
    fn parses_duckdb_lists_and_index_sql() {
        assert_eq!(parse_list_text("['a', 'b']"), vec!["a", "b"]);
        assert_eq!(parse_list_text("[id]"), vec!["id"]);
        assert_eq!(parse_list_text("[]"), Vec::<String>::new());
        let columns = parse_index_columns("CREATE INDEX idx ON main.t (\"name\" DESC, code ASC)");
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].name, "name");
        assert!(columns[0].descending);
        assert_eq!(columns[1].name, "code");
        assert!(!columns[1].descending);
    }

    #[test]
    fn splits_statements_and_detects_result_sets() {
        assert_eq!(
            split_statements("SELECT 1; INSERT INTO t VALUES ('a;b'); -- trailing\n"),
            vec!["SELECT 1", "INSERT INTO t VALUES ('a;b')"]
        );
        assert_eq!(
            split_statements("/* only comment */ ; -- x\n"),
            Vec::<String>::new()
        );
        assert!(returns_result_set("SELECT 1"));
        assert!(returns_result_set("-- c\nEXPLAIN SELECT 1"));
        assert!(returns_result_set("INSERT INTO t VALUES (1) RETURNING id"));
        assert!(!returns_result_set("CREATE TABLE t (x INT)"));
        assert!(!returns_result_set("INSERT INTO t VALUES (1)"));
        assert!(!returns_result_set("SET threads = 4"));
    }

    #[test]
    fn builds_filters_with_bound_values() {
        let mut condition = FilterCondition::new("name");
        condition.operator = FilterOperator::Contains;
        condition.value = "50%_".into();
        let (clause, binds) = filter_clause(&[FilterNode::Condition(condition)]);
        assert_eq!(clause, " WHERE \"name\" LIKE ? ESCAPE '\\'");
        assert_eq!(binds, vec!["%50\\%\\_%"]);
    }

    #[test]
    fn renders_literals_and_key_clauses() {
        assert_eq!(render_literal(&CellValue::Bool(true)), "true");
        assert_eq!(render_literal(&CellValue::Text("a'b".into())), "'a''b'");
        assert_eq!(
            render_literal(&CellValue::Bytes(vec![0x0a, 0xff])),
            "from_hex('0AFF')"
        );
        let (clause, binds) = key_clause(&[("id".into(), Some("7".into())), ("tag".into(), None)]);
        assert_eq!(clause, "\"id\" = ? AND \"tag\" IS NULL");
        assert_eq!(binds, vec!["7"]);
    }

    #[test]
    fn builds_create_table_and_alter_sql() {
        let schema = TableSchema {
            columns: vec![
                ColumnDef {
                    name: "id".into(),
                    data_type: "INTEGER".into(),
                    nullable: false,
                    primary_key: true,
                    ..Default::default()
                },
                ColumnDef {
                    name: "name".into(),
                    data_type: "VARCHAR".into(),
                    nullable: true,
                    ..Default::default()
                },
            ],
            indexes: vec![IndexDef {
                name: "idx_name".into(),
                columns: vec![IndexColumnDef::new("name")],
                unique: false,
                primary: false,
                index_type: String::new(),
                comment: String::new(),
            }],
            ..Default::default()
        };
        let ddl = create_table_statement("main.users", &schema);
        assert_eq!(
            ddl,
            "CREATE TABLE \"main\".\"users\" (\"id\" INTEGER NOT NULL PRIMARY KEY, \"name\" VARCHAR)"
        );
        let mut modified = schema.clone();
        modified.columns.push(ColumnDef {
            name: "email".into(),
            data_type: "VARCHAR".into(),
            length: "100".into(),
            nullable: true,
            ..Default::default()
        });
        let alter = alter_table_statements("main.users", &schema, &modified);
        assert_eq!(
            alter,
            vec!["ALTER TABLE \"main\".\"users\" ADD COLUMN \"email\" VARCHAR(100)"]
        );
    }
}

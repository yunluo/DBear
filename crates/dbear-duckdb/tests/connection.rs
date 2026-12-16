use std::collections::BTreeMap;
use std::sync::Arc;

use dbear_core::{
    BackupObjectKind, CellValue, Connection, ConnectionConfig, ConnectionOptions, Driver, DriverId,
    FilterCondition, FilterNode, FilterOperator, MetadataSearch, ObjectKind, PageRequest,
    RowInsert, RowUpdate, SortColumn, TableSchema, ViewEdit,
};
use dbear_duckdb::DuckDbDriver;

fn temp_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("dbear-duckdb-{tag}-{nanos}.duckdb"))
}

struct TempDb {
    path: std::path::PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        let path = temp_path(tag);
        let _ = std::fs::remove_file(&path);
        Self { path }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut wal = self.path.as_os_str().to_owned();
        wal.push(".wal");
        let _ = std::fs::remove_file(std::path::PathBuf::from(wal));
    }
}

fn config(path: &std::path::Path) -> ConnectionConfig {
    ConnectionConfig {
        driver: DriverId::new("duckdb"),
        host: String::new(),
        port: 0,
        username: String::new(),
        password: None,
        database: Some(path.to_string_lossy().into_owned()),
        options: BTreeMap::new(),
        settings: ConnectionOptions::default(),
    }
}

async fn connect(path: &std::path::Path) -> Arc<dyn Connection> {
    Arc::from(DuckDbDriver::new().connect(&config(path)).await.unwrap())
}

fn text_rows(result: &dbear_core::QueryResult) -> Vec<Vec<String>> {
    result
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| match cell {
                    CellValue::Null => "NULL".to_string(),
                    CellValue::Bool(value) => value.to_string(),
                    CellValue::Int(value) => value.to_string(),
                    CellValue::Uint(value) => value.to_string(),
                    CellValue::Float(value) => value.to_string(),
                    CellValue::Text(value) => value.clone(),
                    CellValue::Bytes(bytes) => format!("hex:{}", bytes.len()),
                })
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn connecting_creates_a_missing_file_and_lists_schemas() {
    let temp = TempDb::new("auto-create");
    assert!(!temp.path.exists());
    let connection = connect(&temp.path).await;
    assert!(
        temp.path.exists(),
        "connecting must create the database file"
    );

    let databases = connection.list_databases().await.unwrap();
    assert_eq!(databases.len(), 1);
    assert_eq!(
        databases[0].name,
        temp.path.file_stem().unwrap().to_string_lossy()
    );

    let schemas = connection.list_schemas(&databases[0].name).await.unwrap();
    assert!(
        schemas.contains(&"main".to_string()),
        "schemas: {schemas:?}"
    );
    assert!(!schemas.contains(&"information_schema".to_string()));
    assert!(!schemas.contains(&"pg_catalog".to_string()));

    connection.create_schema("main", "sales").await.unwrap();
    let schemas = connection.list_schemas("main").await.unwrap();
    assert!(
        schemas.contains(&"sales".to_string()),
        "schemas: {schemas:?}"
    );
    connection.drop_schema("main", "sales").await.unwrap();
    let schemas = connection.list_schemas("main").await.unwrap();
    assert!(!schemas.contains(&"sales".to_string()));

    let version = connection.server_version().await.unwrap();
    assert!(
        version.to_lowercase().contains("duckdb"),
        "version: {version}"
    );
}

#[tokio::test]
async fn executes_scripts_and_returns_rows() {
    let temp = TempDb::new("execute");
    let connection = connect(&temp.path).await;
    let result = connection
        .execute_query(
            Some("execute"),
            "CREATE TABLE main.users (id INTEGER PRIMARY KEY, name VARCHAR NOT NULL, score DECIMAL(10,2), active BOOLEAN);
             INSERT INTO main.users VALUES (1, 'Alice', 95.5, true), (2, 'Bob', 80.0, false);
             CREATE VIEW main.active_users AS SELECT id, name FROM main.users WHERE active;",
        )
        .await
        .unwrap();
    assert!(!result.has_result_set);
    assert_eq!(result.rows_affected, 2);

    let result = connection
        .execute_query(
            Some("execute"),
            "SELECT id, name, score, active FROM main.users ORDER BY id",
        )
        .await
        .unwrap();
    assert!(result.has_result_set);
    assert_eq!(
        result
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["id", "name", "score", "active"]
    );
    assert_eq!(
        text_rows(&result),
        vec![
            vec!["1", "Alice", "95.50", "true"],
            vec!["2", "Bob", "80.00", "false"],
        ]
    );

    // A RETURNING statement is classified as a query.
    let returning = connection
        .execute_query(
            Some("execute"),
            "INSERT INTO main.users (id, name) VALUES (3, 'Eve') RETURNING id, name",
        )
        .await
        .unwrap();
    assert!(returning.has_result_set);
    assert_eq!(text_rows(&returning), vec![vec!["3", "Eve"]]);

    // A multi-statement script yields one result per statement and keeps the first result set.
    let many = connection
        .execute_query_many(
            Some("execute"),
            "SELECT 1 AS a; UPDATE main.users SET active = true WHERE id = 2; SELECT COUNT(*) AS total FROM main.users",
        )
        .await
        .unwrap();
    assert_eq!(many.len(), 3);
    assert_eq!(text_rows(&many[0]), vec![vec!["1"]]);
    assert_eq!(many[1].rows_affected, 1);
    assert_eq!(text_rows(&many[2]), vec![vec!["3"]]);
}

#[tokio::test]
async fn lists_objects_and_searches_metadata() {
    let temp = TempDb::new("objects");
    let connection = connect(&temp.path).await;
    connection
        .execute_query(
            Some("objects"),
            "CREATE TABLE main.users (id INTEGER PRIMARY KEY, name VARCHAR, email VARCHAR);
             INSERT INTO main.users VALUES (1, 'Alice', 'alice@example.com');
             CREATE VIEW main.user_names AS SELECT name FROM main.users;
             CREATE SCHEMA sales;
             CREATE TABLE sales.orders (id INTEGER PRIMARY KEY, total DECIMAL(9,2));",
        )
        .await
        .unwrap();

    let tables = connection.list_tables("objects").await.unwrap();
    let find = |name: &str| tables.iter().find(|table| table.name == name);
    assert_eq!(
        find("main.users").map(|table| table.kind),
        Some(ObjectKind::Table)
    );
    assert_eq!(
        find("main.user_names").map(|table| table.kind),
        Some(ObjectKind::View)
    );
    assert_eq!(
        find("sales.orders").map(|table| table.kind),
        Some(ObjectKind::Table)
    );
    assert!(
        tables
            .iter()
            .all(|table| !table.name.starts_with("information_schema")
                && !table.name.starts_with("pg_catalog")),
        "tables: {tables:?}"
    );

    let columns = connection.columns("objects", "main.users").await.unwrap();
    assert_eq!(
        columns
            .iter()
            .map(|column| (
                column.name.as_str(),
                column.data_type.as_str(),
                column.primary_key,
                column.nullable
            ))
            .collect::<Vec<_>>(),
        vec![
            ("id", "INTEGER", true, false),
            ("name", "VARCHAR", false, true),
            ("email", "VARCHAR", false, true),
        ]
    );

    let hits = connection
        .search_metadata(
            Some("objects"),
            "user",
            MetadataSearch {
                tables: true,
                views: true,
                columns: true,
                routines: false,
            },
            20,
        )
        .await
        .unwrap();
    assert!(
        hits.iter()
            .any(|hit| hit.name == "users" && hit.schema.as_deref() == Some("main"))
    );
    assert!(hits.iter().any(|hit| hit.name == "user_names"));
    let column_hits = connection
        .search_metadata(
            Some("objects"),
            "mail",
            MetadataSearch {
                tables: false,
                views: false,
                columns: true,
                routines: false,
            },
            20,
        )
        .await
        .unwrap();
    assert!(
        column_hits
            .iter()
            .any(|hit| hit.name == "email" && hit.container.as_deref() == Some("users")),
        "column hits: {column_hits:?}"
    );

    let all = connection
        .search_metadata(
            Some("objects"),
            "a",
            MetadataSearch {
                tables: true,
                views: true,
                columns: false,
                routines: false,
            },
            50,
        )
        .await
        .unwrap();
    assert!(
        all.iter()
            .all(|hit| hit.schema.as_deref() != Some("information_schema"))
    );
}

#[tokio::test]
async fn pages_filters_and_edits_rows() {
    let temp = TempDb::new("grid");
    let connection = connect(&temp.path).await;
    connection
        .execute_query(
            Some("grid"),
            "CREATE TABLE main.items (id INTEGER PRIMARY KEY, name VARCHAR, qty INTEGER, note VARCHAR);
             INSERT INTO main.items VALUES
               (1, 'alpha', 10, NULL),
               (2, 'beta', 20, 'x'),
               (3, 'gamma', 30, 'y'),
               (4, '50% off', 40, NULL);
             CREATE TABLE main.defaults (id INTEGER DEFAULT 7, label VARCHAR);",
        )
        .await
        .unwrap();

    let page = connection
        .fetch_page(
            "grid",
            "main.items",
            PageRequest::new(0, 2).with_order_by(vec![SortColumn {
                column: "id".into(),
                descending: false,
            }]),
        )
        .await
        .unwrap();
    assert_eq!(page.total_rows, Some(4));
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[0][0], CellValue::Int(1));

    let page = connection
        .fetch_page(
            "grid",
            "main.items",
            PageRequest::new(1, 2).with_order_by(vec![SortColumn {
                column: "id".into(),
                descending: false,
            }]),
        )
        .await
        .unwrap();
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[0][0], CellValue::Int(3));

    // LIKE-based filters escape `%` and `_` in the user's value.
    let mut contains = FilterCondition::new("name");
    contains.operator = FilterOperator::Contains;
    contains.value = "50%".into();
    let filtered = connection
        .fetch_page(
            "grid",
            "main.items",
            PageRequest::new(0, 10).with_filter(vec![FilterNode::Condition(contains.clone())]),
        )
        .await
        .unwrap();
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0][0], CellValue::Int(4));
    assert_eq!(
        connection
            .count_rows("grid", "main.items", &[FilterNode::Condition(contains)])
            .await
            .unwrap(),
        Some(1)
    );

    let mut greater = FilterCondition::new("qty");
    greater.operator = FilterOperator::GreaterThan;
    greater.value = "15".into();
    assert_eq!(
        connection
            .count_rows("grid", "main.items", &[FilterNode::Condition(greater)])
            .await
            .unwrap(),
        Some(3)
    );

    connection
        .update_rows(
            "grid",
            "main.items",
            &[RowUpdate {
                set: vec![("name".into(), Some("ALPHA".into())), ("note".into(), None)],
                keys: vec![("id".into(), Some("1".into()))],
            }],
        )
        .await
        .unwrap();
    connection
        .insert_rows(
            "grid",
            "main.items",
            &[
                RowInsert {
                    values: vec![
                        ("id".into(), Some("5".into())),
                        ("name".into(), Some("delta".into())),
                        ("qty".into(), Some("50".into())),
                        ("note".into(), None),
                    ],
                },
                RowInsert {
                    values: vec![
                        ("id".into(), Some("6".into())),
                        ("name".into(), Some("epsilon".into())),
                        ("qty".into(), Some("60".into())),
                        ("note".into(), Some("ok".into())),
                    ],
                },
            ],
        )
        .await
        .unwrap();
    connection
        .delete_rows(
            "grid",
            "main.items",
            &[vec![("id".into(), Some("2".into()))]],
        )
        .await
        .unwrap();

    let result = connection
        .execute_query(
            Some("grid"),
            "SELECT id, name, note FROM main.items ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(
        text_rows(&result),
        vec![
            vec!["1", "ALPHA", "NULL"],
            vec!["3", "gamma", "y"],
            vec!["4", "50% off", "NULL"],
            vec!["5", "delta", "NULL"],
            vec!["6", "epsilon", "ok"],
        ]
    );

    // An insert with no values uses DEFAULT VALUES.
    connection
        .insert_rows("grid", "main.defaults", &[RowInsert { values: Vec::new() }])
        .await
        .unwrap();
    let result = connection
        .execute_query(Some("grid"), "SELECT id, label FROM main.defaults")
        .await
        .unwrap();
    assert_eq!(text_rows(&result), vec![vec!["7", "NULL"]]);

    // Updating with no key columns is refused.
    let error = connection
        .update_rows(
            "grid",
            "main.items",
            &[RowUpdate {
                set: vec![("name".into(), Some("x".into()))],
                keys: Vec::new(),
            }],
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("key columns"));
}

#[tokio::test]
async fn transactions_commit_and_roll_back() {
    let temp = TempDb::new("tx");
    let connection = connect(&temp.path).await;
    connection
        .execute_query(
            Some("tx"),
            "CREATE TABLE main.t (id INTEGER PRIMARY KEY, name VARCHAR)",
        )
        .await
        .unwrap();

    connection
        .execute_query(
            Some("tx"),
            "BEGIN TRANSACTION; INSERT INTO main.t VALUES (1, 'a'); ROLLBACK;",
        )
        .await
        .unwrap();
    assert_eq!(
        connection.count_rows("tx", "main.t", &[]).await.unwrap(),
        Some(0)
    );

    connection
        .execute_query(Some("tx"), "BEGIN TRANSACTION")
        .await
        .unwrap();
    connection
        .execute_query(Some("tx"), "INSERT INTO main.t VALUES (2, 'b')")
        .await
        .unwrap();
    connection
        .execute_query(Some("tx"), "COMMIT")
        .await
        .unwrap();
    assert_eq!(
        connection.count_rows("tx", "main.t", &[]).await.unwrap(),
        Some(1)
    );

    // A script session keeps transaction state across statements.
    let mut session = connection.script_session(None).await.unwrap().unwrap();
    session.execute("BEGIN TRANSACTION").await.unwrap();
    session
        .execute("INSERT INTO main.t VALUES (3, 'c')")
        .await
        .unwrap();
    session.execute("ROLLBACK").await.unwrap();
    assert_eq!(
        connection.count_rows("tx", "main.t", &[]).await.unwrap(),
        Some(1)
    );
}

#[tokio::test]
async fn reads_and_alters_table_schema() {
    let temp = TempDb::new("schema");
    let connection = connect(&temp.path).await;
    connection
        .execute_query(
            Some("schema"),
            "CREATE TABLE main.users (id INTEGER PRIMARY KEY, name VARCHAR NOT NULL);
             CREATE TABLE main.orders (
               oid INTEGER PRIMARY KEY,
               user_id INTEGER REFERENCES main.users(id),
               amount DECIMAL(9,2) CHECK (amount >= 0),
               code VARCHAR UNIQUE
             );
             CREATE INDEX idx_orders_user ON main.orders (user_id);
             CREATE TABLE main.pairs (a INTEGER, b INTEGER, PRIMARY KEY (a, b));",
        )
        .await
        .unwrap();

    let schema = connection
        .table_schema("schema", "main.orders")
        .await
        .unwrap();
    let names: Vec<&str> = schema.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["oid", "user_id", "amount", "code"]);
    assert!(schema.columns[0].primary_key);
    assert!(!schema.columns[0].nullable);
    assert_eq!(schema.columns[2].data_type, "DECIMAL");
    assert_eq!(schema.columns[2].length, "9");
    assert_eq!(schema.columns[2].decimals, "2");
    assert!(
        schema.foreign_keys.iter().any(|fk| {
            fk.columns == vec!["user_id"]
                && fk.referenced_table == "users"
                && fk.referenced_columns == vec!["id"]
        }),
        "foreign keys: {:?}",
        schema.foreign_keys
    );
    assert!(
        schema
            .checks
            .iter()
            .any(|check| check.expression.contains("amount")),
        "checks: {:?}",
        schema.checks
    );
    assert!(
        schema
            .unique_keys
            .iter()
            .any(|unique| unique.columns == vec!["code"]),
        "unique keys: {:?}",
        schema.unique_keys
    );
    assert!(
        schema
            .indexes
            .iter()
            .any(|index| index.name == "idx_orders_user"
                && index
                    .columns
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    == vec!["user_id"]),
        "indexes: {:?}",
        schema.indexes
    );

    let pairs = connection
        .table_schema("schema", "main.pairs")
        .await
        .unwrap();
    assert!(
        pairs.columns.iter().all(|column| column.primary_key),
        "columns: {:?}",
        pairs.columns
    );

    // DDL generated for a new table creates the table and its index.
    let new_schema = TableSchema {
        columns: vec![
            dbear_core::ColumnDef {
                name: "id".into(),
                data_type: "INTEGER".into(),
                nullable: false,
                primary_key: true,
                ..Default::default()
            },
            dbear_core::ColumnDef {
                name: "label".into(),
                data_type: "VARCHAR".into(),
                length: "40".into(),
                nullable: false,
                default: "'none'".into(),
                ..Default::default()
            },
        ],
        indexes: vec![dbear_core::IndexDef {
            name: "idx_items_id".into(),
            columns: vec![dbear_core::IndexColumnDef::new("id")],
            ..Default::default()
        }],
        ..Default::default()
    };
    let create_sql = connection.table_schema_sql("schema", "main.items", None, &new_schema);
    connection
        .execute_query(Some("schema"), &create_sql)
        .await
        .unwrap();
    let created = connection
        .table_schema("schema", "main.items")
        .await
        .unwrap();
    assert_eq!(created.columns.len(), 2);
    assert_eq!(created.indexes.len(), 1);
    assert_eq!(created.indexes[0].name, "idx_items_id");

    // Adding a column and widening a type.
    let mut altered = created.clone();
    altered.columns.push(dbear_core::ColumnDef {
        name: "note".into(),
        data_type: "VARCHAR".into(),
        nullable: true,
        ..Default::default()
    });
    altered.columns[1].data_type = "VARCHAR".into();
    altered.columns[1].length = "100".into();
    let alter_sql = connection.table_schema_sql("schema", "main.items", Some(&created), &altered);
    assert!(alter_sql.contains("ADD COLUMN"), "sql: {alter_sql}");
    assert!(alter_sql.contains("DROP INDEX"), "sql: {alter_sql}");
    connection
        .save_table_schema("schema", "main.items", Some(&created), &altered)
        .await
        .unwrap();
    let after = connection
        .table_schema("schema", "main.items")
        .await
        .unwrap();
    assert!(after.columns.iter().any(|column| column.name == "note"));
    assert_eq!(after.columns[1].data_type, "VARCHAR");
    assert_eq!(after.indexes.len(), 1, "indexes: {:?}", after.indexes);
    assert_eq!(after.indexes[0].name, "idx_items_id");

    // Table/view DDL is exposed for the properties tab.
    let ddl = connection
        .object_ddl("schema", "main.users", false)
        .await
        .unwrap();
    assert!(ddl.unwrap_or_default().contains("CREATE TABLE"));
    let view = connection
        .object_ddl("schema", "main.orders", false)
        .await
        .unwrap();
    assert!(view.is_some());
    let missing = connection
        .object_ddl("schema", "main.nope", false)
        .await
        .unwrap();
    assert!(missing.is_none());

    // Renaming a table keeps its explicit indexes (DuckDB needs them dropped and recreated).
    connection
        .rename_table("schema", "main.items", "items2")
        .await
        .unwrap();
    let tables = connection.list_tables("schema").await.unwrap();
    assert!(tables.iter().any(|table| table.name == "main.items2"));
    let renamed = connection
        .table_schema("schema", "main.items2")
        .await
        .unwrap();
    assert_eq!(renamed.indexes.len(), 1);
    assert_eq!(renamed.indexes[0].name, "idx_items_id");
    connection
        .rename_table("schema", "main.items2", "items")
        .await
        .unwrap();
    let tables = connection.list_tables("schema").await.unwrap();
    assert!(tables.iter().any(|table| table.name == "main.items"));

    connection
        .empty_table("schema", "main.items")
        .await
        .unwrap();
    connection
        .truncate_table("schema", "main.items")
        .await
        .unwrap();
    connection.drop_table("schema", "main.items").await.unwrap();
    let tables = connection.list_tables("schema").await.unwrap();
    assert!(!tables.iter().any(|table| table.name == "main.items"));
}

#[tokio::test]
async fn backs_up_streams_and_restores_tables_and_views() {
    let temp = TempDb::new("backup");
    let connection = connect(&temp.path).await;
    connection
        .execute_query(
            Some("backup"),
            "CREATE TABLE main.users (id INTEGER PRIMARY KEY, name VARCHAR, score DECIMAL(10,2));
             INSERT INTO main.users VALUES (1, 'Alice', 95.5), (2, 'O''Brien', NULL);
             CREATE TABLE main.blobs (id INTEGER PRIMARY KEY, data BLOB);
             INSERT INTO main.blobs VALUES (1, from_hex('0AFF'));
             CREATE VIEW main.names AS SELECT name FROM main.users;",
        )
        .await
        .unwrap();

    let mut dump = connection
        .backup_object_metadata("backup", BackupObjectKind::Table, "main.users")
        .await
        .unwrap();
    assert!(dump.ddl.contains("CREATE TABLE"), "ddl: {}", dump.ddl);
    assert_eq!(dump.fields, vec!["id", "name", "score"]);
    let mut rows = Vec::new();
    connection
        .stream_table_rows("backup", "main.users", &mut |row| {
            rows.push(row.to_string());
            Ok(())
        })
        .await
        .unwrap();
    // DECIMAL cells are decoded as text, so they are quoted as string literals and DuckDB casts
    // them back into the column type on restore.
    assert_eq!(
        rows,
        vec![
            "(1, 'Alice', '95.50')".to_string(),
            "(2, 'O''Brien', NULL)".to_string(),
        ]
    );
    dump.rows = rows;
    connection
        .execute_query(Some("backup"), "DELETE FROM main.users")
        .await
        .unwrap();
    connection.restore_object("backup", &dump).await.unwrap();
    let restored = connection
        .execute_query(
            Some("backup"),
            "SELECT id, name, score FROM main.users ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(
        text_rows(&restored),
        vec![vec!["1", "Alice", "95.50"], vec!["2", "O'Brien", "NULL"],]
    );

    // BLOB values round-trip through `from_hex(...)` literals.
    let mut blob_dump = connection
        .backup_object_metadata("backup", BackupObjectKind::Table, "main.blobs")
        .await
        .unwrap();
    let mut blob_rows = Vec::new();
    connection
        .stream_table_rows("backup", "main.blobs", &mut |row| {
            blob_rows.push(row.to_string());
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(blob_rows, vec!["(1, from_hex('0AFF'))".to_string()]);
    blob_dump.rows = blob_rows;
    connection
        .execute_query(Some("backup"), "DELETE FROM main.blobs")
        .await
        .unwrap();
    connection
        .restore_object("backup", &blob_dump)
        .await
        .unwrap();
    let page = connection
        .fetch_page("backup", "main.blobs", PageRequest::new(0, 10))
        .await
        .unwrap();
    assert_eq!(page.rows[0][1], CellValue::Bytes(vec![0x0a, 0xff]));

    let view_dump = connection
        .backup_object_metadata("backup", BackupObjectKind::View, "main.names")
        .await
        .unwrap();
    assert!(view_dump.ddl.to_uppercase().contains("CREATE VIEW"));
    connection.drop_view("backup", "main.names").await.unwrap();
    connection
        .restore_object("backup", &view_dump)
        .await
        .unwrap();
    let tables = connection.list_tables("backup").await.unwrap();
    assert!(
        tables
            .iter()
            .any(|table| table.name == "main.names" && table.kind == ObjectKind::View)
    );
}

#[tokio::test]
async fn manages_views() {
    let temp = TempDb::new("views");
    let connection = connect(&temp.path).await;
    connection
        .execute_query(
            Some("views"),
            "CREATE TABLE main.t (id INTEGER PRIMARY KEY, name VARCHAR);
             INSERT INTO main.t VALUES (1, 'a');
             CREATE VIEW main.v AS SELECT id FROM main.t WHERE id > 0;",
        )
        .await
        .unwrap();

    let details = connection.view_details("views", "main.v").await.unwrap();
    assert!(details.definition.to_uppercase().contains("CREATE VIEW"));

    let edit = ViewEdit {
        name: "v2".into(),
        definition: "CREATE VIEW main.v2 AS SELECT name FROM main.t".into(),
    };
    assert!(
        connection
            .view_sql("views", None, &edit)
            .contains("CREATE VIEW main.v2")
    );
    assert!(
        connection
            .view_sql("views", Some("main.v2"), &edit)
            .starts_with("DROP VIEW IF EXISTS")
    );
    connection.save_view("views", None, &edit).await.unwrap();
    let tables = connection.list_tables("views").await.unwrap();
    assert!(tables.iter().any(|table| table.name == "main.v2"));
    connection.drop_view("views", "main.v2").await.unwrap();
    let tables = connection.list_tables("views").await.unwrap();
    assert!(!tables.iter().any(|table| table.name == "main.v2"));
}

#[tokio::test]
async fn read_only_connection_refuses_writes() {
    let temp = TempDb::new("readonly");
    {
        let connection = connect(&temp.path).await;
        connection
            .execute_query(Some("readonly"), "CREATE TABLE main.t (id INTEGER)")
            .await
            .unwrap();
        connection
            .execute_query(Some("readonly"), "INSERT INTO main.t VALUES (1)")
            .await
            .unwrap();
    }
    let mut read_only = config(&temp.path);
    read_only.settings.read_only = true;
    let connection: Arc<dyn Connection> =
        Arc::from(DuckDbDriver::new().connect(&read_only).await.unwrap());
    assert_eq!(
        connection
            .count_rows("readonly", "main.t", &[])
            .await
            .unwrap(),
        Some(1)
    );
    let error = connection
        .execute_query(Some("readonly"), "INSERT INTO main.t VALUES (2)")
        .await
        .unwrap_err();
    assert!(!error.to_string().is_empty());
}

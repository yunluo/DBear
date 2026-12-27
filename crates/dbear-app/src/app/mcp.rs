//! Local MCP server for coding agents.
//!
//! The server only exposes **read-only schema metadata** and one non-executing action,
//! `propose_sql`, which opens a new query tab in DBear with SQL text for the user to review and
//! run manually. There is deliberately no tool or code path that executes SQL, writes rows or
//! deletes anything.
//!
//! Transport: loopback Streamable HTTP (`POST /mcp`, JSON-RPC 2.0, bearer token) plus the
//! `DBear.exe mcp` stdio bridge for clients that only speak stdio.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use dbear_core::{ColumnInfo, Connection, ObjectKind, TableInfo};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use crate::runtime::Runtime;

/// Secret-store key holding the local MCP bearer token.
pub(crate) const TOKEN_SECRET: &str = "mcp.token";

const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_SQL_BYTES: usize = 100_000;
const MAX_LISTED_TABLES: usize = 1000;
const MAX_LISTED_DATABASES: usize = 1000;
const MAX_DDL_CHARS: usize = 24_000;
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";

/// One connection snapshot visible to the MCP server. Passwords and connection strings never
/// enter this structure.
#[derive(Clone)]
pub(crate) struct McpConnection {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) driver: String,
    pub(crate) connected: bool,
    pub(crate) read_only: bool,
    /// Default database for non-file engines; `None` for SQLite (its file path lives in
    /// `ConnectionProfile::database` and must not be exposed as a database name).
    pub(crate) default_database: Option<String>,
    pub(crate) connection: Option<Arc<dyn Connection>>,
}

/// A request from `propose_sql` to the UI thread: open a new query tab with this SQL text.
pub(crate) struct McpOpenQueryRequest {
    pub(crate) connection_id: Option<String>,
    pub(crate) database: Option<String>,
    pub(crate) sql: String,
    pub(crate) reply: oneshot::Sender<Result<McpOpenedQuery, String>>,
}

#[derive(Clone, Debug)]
pub(crate) struct McpOpenedQuery {
    pub(crate) tab_id: u64,
    pub(crate) connection: Option<String>,
    pub(crate) database: Option<String>,
}

/// State shared between `AppView` and the MCP server task.
pub(crate) struct McpState {
    token: RwLock<String>,
    connections: RwLock<Vec<McpConnection>>,
    /// Bounded: a client holding the token must not be able to queue unbounded `propose_sql`
    /// requests and flood the UI task with query tabs.
    ui_tx: mpsc::Sender<McpOpenQueryRequest>,
}

impl McpState {
    pub(crate) fn new(token: String, ui_tx: mpsc::Sender<McpOpenQueryRequest>) -> Self {
        Self {
            token: RwLock::new(token),
            connections: RwLock::new(Vec::new()),
            ui_tx,
        }
    }

    pub(crate) fn set_token(&self, token: String) {
        if let Ok(mut guard) = self.token.write() {
            *guard = token;
        }
    }

    fn token(&self) -> String {
        self.token
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Whether the stored token equals `token` (borrowed compare — `ensure_mcp_runtime` calls
    /// this every frame and must not clone the secret or take the write lock needlessly).
    pub(crate) fn has_token(&self, token: &str) -> bool {
        self.token
            .read()
            .map(|guard| guard.as_str() == token)
            .unwrap_or(false)
    }

    pub(crate) fn set_connections(&self, connections: Vec<McpConnection>) {
        if let Ok(mut guard) = self.connections.write() {
            *guard = connections;
        }
    }

    fn connections(&self) -> Vec<McpConnection> {
        self.connections
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn ui_tx(&self) -> mpsc::Sender<McpOpenQueryRequest> {
        self.ui_tx.clone()
    }
}

/// The running local MCP HTTP endpoint. Dropping it stops accepting new connections.
pub(crate) struct McpServerHandle {
    pub(crate) port: u16,
    shutdown: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.task.abort();
    }
}

impl McpServerHandle {
    /// Bind `127.0.0.1:port` (port 0 picks an ephemeral port, used by tests) and serve MCP
    /// requests on the shared runtime. Only loopback is bound; no LAN exposure.
    pub(crate) fn start(
        runtime: &Runtime,
        port: u16,
        state: Arc<McpState>,
    ) -> Result<Self, String> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .map_err(|error| format!("cannot listen on 127.0.0.1:{port}: {error}"))?;
        let actual_port = listener
            .local_addr()
            .map(|addr| addr.port())
            .unwrap_or(port);
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("cannot configure the MCP listener: {error}"))?;
        let (shutdown, mut shutdown_rx) = oneshot::channel::<()>();
        let task = runtime.spawn(async move {
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(listener) => listener,
                Err(_) => return,
            };
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        let state = state.clone();
                        tokio::spawn(async move {
                            let _ = serve_connection(stream, state).await;
                        });
                    }
                }
            }
        });
        Ok(Self {
            port: actual_port,
            shutdown: Some(shutdown),
            task,
        })
    }
}

#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() },
    })
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Names of every tool exposed by the MCP server. Kept as a list so tests can assert that no
/// execution/write/delete tool exists.
pub(crate) const TOOL_NAMES: [&str; 5] = [
    "list_connections",
    "list_databases",
    "list_tables",
    "describe_table",
    "propose_sql",
];

const TOOL_READ_ONLY_NOTE: &str = "Read-only schema metadata only. This server never executes SQL and never writes or deletes data.";

fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_connections",
            "description": format!("List database connections configured in DBear, with driver, read-only flag and whether they are open. {TOOL_READ_ONLY_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "list_databases",
            "description": format!("List the databases visible to a connected DBear connection. {TOOL_READ_ONLY_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection_id": { "type": "string", "description": "Connection id from list_connections." },
                },
                "required": ["connection_id"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "list_tables",
            "description": format!("List tables and views in a database, with schema-qualified names where the engine uses schemas. {TOOL_READ_ONLY_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection_id": { "type": "string", "description": "Connection id from list_connections." },
                    "database": { "type": "string", "description": "Database name; omit for the connection's default database." },
                },
                "required": ["connection_id"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "describe_table",
            "description": format!("Describe a table or view: columns, indexes, unique keys, checks, foreign keys and DDL when available. {TOOL_READ_ONLY_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection_id": { "type": "string", "description": "Connection id from list_connections." },
                    "database": { "type": "string", "description": "Database name; omit for the connection's default database." },
                    "table": { "type": "string", "description": "Table or view name as returned by list_tables (schema-qualified when applicable)." },
                    "include_ddl": { "type": "boolean", "description": "Include the object's DDL when the driver can provide it. Defaults to true." },
                },
                "required": ["connection_id", "table"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "propose_sql",
            "description": "Open a new query tab in DBear containing the given SQL text for the user to review and run manually. This NEVER executes SQL and NEVER writes, updates or deletes data. The user must run the statement themselves.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sql": { "type": "string", "description": "SQL text to put into a new editor tab. It is not executed." },
                    "connection_id": { "type": "string", "description": "Optional connection id to bind the new tab to." },
                    "database": { "type": "string", "description": "Optional database name for the new tab." },
                },
                "required": ["sql"],
                "additionalProperties": false,
            },
        }),
    ]
}

fn tool_ok(value: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
        "isError": false,
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true,
    })
}

fn string_arg(args: &Value, name: &str) -> Option<String> {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn resolve_connection(state: &McpState, args: &Value) -> Result<McpConnection, String> {
    let id = string_arg(args, "connection_id")
        .ok_or_else(|| "missing required argument: connection_id".to_string())?;
    let connections = state.connections();
    let connection = connections
        .into_iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| {
            format!("unknown connection_id '{id}'; call list_connections for available connections")
        })?;
    if !connection.connected || connection.connection.is_none() {
        return Err(format!(
            "connection '{}' is not open in DBear; open it in DBear first (read-only metadata requires a live connection)",
            connection.name
        ));
    }
    Ok(connection)
}

async fn resolve_database(
    connection: &McpConnection,
    handle: &Arc<dyn Connection>,
    args: &Value,
) -> Result<String, String> {
    if let Some(database) = string_arg(args, "database") {
        return Ok(database);
    }
    if let Some(database) = connection
        .default_database
        .as_ref()
        .map(|database| database.trim())
        .filter(|database| !database.is_empty())
    {
        return Ok(database.to_string());
    }
    let databases = handle
        .list_databases()
        .await
        .map_err(|error| format!("cannot list databases: {error}"))?;
    databases
        .into_iter()
        .find(|database| !database.name.trim().is_empty())
        .map(|database| database.name)
        .ok_or_else(|| "no database is available on this connection".to_string())
}

async fn tool_list_connections(state: &McpState) -> Value {
    let connections: Vec<Value> = state
        .connections()
        .into_iter()
        .map(|connection| {
            json!({
                "id": connection.id,
                "name": connection.name,
                "driver": connection.driver,
                "connected": connection.connected,
                "read_only": connection.read_only,
                "default_database": connection.default_database,
            })
        })
        .collect();
    tool_ok(json!({ "connections": connections }))
}

async fn tool_list_databases(state: &McpState, args: &Value) -> Value {
    let connection = match resolve_connection(state, args) {
        Ok(connection) => connection,
        Err(error) => return tool_err(error),
    };
    let Some(handle) = connection.connection.clone() else {
        return tool_err("connection is not open");
    };
    match handle.list_databases().await {
        Ok(databases) => {
            let total = databases.len();
            let names: Vec<String> = databases
                .into_iter()
                .take(MAX_LISTED_DATABASES)
                .map(|database| database.name)
                .collect();
            tool_ok(json!({
                "connection_id": connection.id,
                "databases": names,
                "truncated": total > MAX_LISTED_DATABASES,
            }))
        }
        Err(error) => tool_err(format!("cannot list databases: {error}")),
    }
}

fn object_kind_label(table: &TableInfo) -> &'static str {
    match table.kind {
        ObjectKind::Table => "table",
        ObjectKind::View if table.materialized => "materialized_view",
        ObjectKind::View => "view",
    }
}

async fn tool_list_tables(state: &McpState, args: &Value) -> Value {
    let connection = match resolve_connection(state, args) {
        Ok(connection) => connection,
        Err(error) => return tool_err(error),
    };
    let Some(handle) = connection.connection.clone() else {
        return tool_err("connection is not open");
    };
    let database = match resolve_database(&connection, &handle, args).await {
        Ok(database) => database,
        Err(error) => return tool_err(error),
    };
    match handle.list_tables(&database).await {
        Ok(tables) => {
            let total = tables.len();
            let objects: Vec<Value> = tables
                .iter()
                .take(MAX_LISTED_TABLES)
                .map(|table| {
                    json!({
                        "name": table.name,
                        "kind": object_kind_label(table),
                        "partitioned": table.partitioned,
                    })
                })
                .collect();
            tool_ok(json!({
                "connection_id": connection.id,
                "database": database,
                "objects": objects,
                "truncated": total > MAX_LISTED_TABLES,
            }))
        }
        Err(error) => tool_err(format!("cannot list tables: {error}")),
    }
}

fn column_type_text(column: &dbear_core::ColumnDef) -> String {
    let mut data_type = column.data_type.clone();
    if !column.length.is_empty() && column.length != "0" {
        if !column.decimals.is_empty() && column.decimals != "0" {
            data_type.push_str(&format!("({},{})", column.length, column.decimals));
        } else {
            data_type.push_str(&format!("({})", column.length));
        }
    }
    data_type
}

async fn tool_describe_table(state: &McpState, args: &Value) -> Value {
    let connection = match resolve_connection(state, args) {
        Ok(connection) => connection,
        Err(error) => return tool_err(error),
    };
    let Some(handle) = connection.connection.clone() else {
        return tool_err("connection is not open");
    };
    let Some(table) = string_arg(args, "table") else {
        return tool_err("missing required argument: table");
    };
    let database = match resolve_database(&connection, &handle, args).await {
        Ok(database) => database,
        Err(error) => return tool_err(error),
    };
    let include_ddl = args
        .get("include_ddl")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let schema = handle.table_schema(&database, &table).await;
    let (columns, indexes, unique_keys, checks, foreign_keys) = match schema {
        Ok(schema) => {
            let columns: Vec<Value> = schema
                .columns
                .iter()
                .map(|column| {
                    json!({
                        "name": column.name,
                        "type": column_type_text(column),
                        "nullable": column.nullable,
                        "primary_key": column.primary_key,
                        "auto_increment": column.auto_increment,
                        "default": if column.default.is_empty() { Value::Null } else { json!(column.default) },
                        "comment": if column.comment.is_empty() { Value::Null } else { json!(column.comment) },
                        "generated": if column.generated.is_empty() { Value::Null } else { json!(column.generated) },
                    })
                })
                .collect();
            let indexes: Vec<Value> = schema
                .indexes
                .iter()
                .map(|index| {
                    json!({
                        "name": index.name,
                        "columns": index.columns.iter().map(|column| column.display()).collect::<Vec<_>>(),
                        "unique": index.unique,
                        "primary": index.primary,
                        "type": index.index_type,
                    })
                })
                .collect();
            let unique_keys: Vec<Value> = schema
                .unique_keys
                .iter()
                .map(|key| json!({ "name": key.name, "columns": key.columns }))
                .collect();
            let checks: Vec<Value> = schema
                .checks
                .iter()
                .map(|check| json!({ "name": check.name, "expression": check.expression }))
                .collect();
            let foreign_keys: Vec<Value> = schema
                .foreign_keys
                .iter()
                .map(|foreign_key| {
                    json!({
                        "name": foreign_key.name,
                        "columns": foreign_key.columns,
                        "referenced_schema": if foreign_key.referenced_schema.is_empty() { Value::Null } else { json!(foreign_key.referenced_schema) },
                        "referenced_table": foreign_key.referenced_table,
                        "referenced_columns": foreign_key.referenced_columns,
                        "on_delete": if foreign_key.on_delete.is_empty() { Value::Null } else { json!(foreign_key.on_delete) },
                        "on_update": if foreign_key.on_update.is_empty() { Value::Null } else { json!(foreign_key.on_update) },
                    })
                })
                .collect();
            (columns, indexes, unique_keys, checks, foreign_keys)
        }
        Err(schema_error) => {
            let columns: Vec<ColumnInfo> = match handle.columns(&database, &table).await {
                Ok(columns) => columns,
                Err(column_error) => {
                    return tool_err(format!(
                        "cannot describe table '{table}': {column_error} (schema: {schema_error})"
                    ));
                }
            };
            let columns: Vec<Value> = columns
                .iter()
                .map(|column| {
                    json!({
                        "name": column.name,
                        "type": column.data_type,
                        "nullable": column.nullable,
                        "primary_key": column.primary_key,
                        "auto_increment": column.auto_increment,
                        "comment": if column.comment.is_empty() { Value::Null } else { json!(column.comment) },
                    })
                })
                .collect();
            (columns, Vec::new(), Vec::new(), Vec::new(), Vec::new())
        }
    };

    let mut ddl: Option<String> = None;
    if include_ddl {
        if let Ok(Some(text)) = handle.object_ddl(&database, &table, false).await {
            ddl = Some(text);
        } else if let Ok(Some(text)) = handle.object_ddl(&database, &table, true).await {
            ddl = Some(text);
        }
        if let Some(text) = ddl.as_mut() {
            *text = ai_clamp_ddl(text);
        }
    }

    tool_ok(json!({
        "connection_id": connection.id,
        "database": database,
        "table": table,
        "columns": columns,
        "indexes": indexes,
        "unique_keys": unique_keys,
        "checks": checks,
        "foreign_keys": foreign_keys,
        "ddl": ddl,
    }))
}

fn ai_clamp_ddl(text: &str) -> String {
    if text.chars().count() <= MAX_DDL_CHARS {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(MAX_DDL_CHARS).collect();
        out.push_str("\n... (truncated)");
        out
    }
}

async fn tool_propose_sql(state: &McpState, args: &Value) -> Value {
    let Some(sql) = args.get("sql").and_then(Value::as_str) else {
        return tool_err("missing required argument: sql");
    };
    let sql = sql.trim();
    if sql.is_empty() {
        return tool_err("sql must not be empty");
    }
    if sql.len() > MAX_SQL_BYTES {
        return tool_err(format!(
            "sql is too long ({} bytes; limit is {MAX_SQL_BYTES} bytes)",
            sql.len()
        ));
    }
    if sql.contains('\0') {
        return tool_err("sql contains a NUL character");
    }
    let connection_id = string_arg(args, "connection_id");
    let database = string_arg(args, "database");
    let (reply, response) = oneshot::channel();
    let request = McpOpenQueryRequest {
        connection_id,
        database,
        sql: sql.to_string(),
        reply,
    };
    if state.ui_tx().try_send(request).is_err() {
        return tool_err("DBear's UI is not available to open a query tab (queue full)");
    }
    match tokio::time::timeout(Duration::from_secs(10), response).await {
        Ok(Ok(Ok(opened))) => tool_ok(json!({
            "opened": true,
            "executed": false,
            "tab_id": opened.tab_id,
            "connection": opened.connection,
            "database": opened.database,
            "note": "SQL was placed in a new query tab for manual review. It was NOT executed.",
        })),
        Ok(Ok(Err(error))) => tool_err(error),
        Ok(Err(_)) => tool_err("DBear did not confirm opening the query tab"),
        Err(_) => tool_err("timed out waiting for DBear to open the query tab"),
    }
}

async fn call_tool(name: &str, args: &Value, state: &McpState) -> Value {
    match name {
        "list_connections" => tool_list_connections(state).await,
        "list_databases" => tool_list_databases(state, args).await,
        "list_tables" => tool_list_tables(state, args).await,
        "describe_table" => tool_describe_table(state, args).await,
        "propose_sql" => tool_propose_sql(state, args).await,
        _ => tool_err(format!("unknown tool: {name}")),
    }
}

async fn handle_request(method: &str, params: &Value, state: &McpState) -> Result<Value, RpcError> {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                LATEST_PROTOCOL_VERSION
            };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "dbear", "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!(
                    "Local DBear MCP server. Tools only read schema metadata and can place suggested SQL into a new query tab. No tool executes SQL or writes, updates or deletes data; the user must review and run SQL manually. {TOOL_READ_ONLY_NOTE}"
                ),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError {
                    code: -32602,
                    message: "tools/call requires a tool name".to_string(),
                })?;
            if !TOOL_NAMES.contains(&name) {
                return Err(RpcError {
                    code: -32602,
                    message: format!("unknown tool: {name}"),
                });
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.is_object() {
                return Err(RpcError {
                    code: -32602,
                    message: "tools/call arguments must be an object".to_string(),
                });
            }
            Ok(call_tool(name, &arguments, state).await)
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        "notifications/initialized" | "notifications/cancelled" => Ok(json!({})),
        other => Err(RpcError {
            code: -32601,
            message: format!("method not found: {other}"),
        }),
    }
}

/// Handle one JSON-RPC message (request or notification). Returns `None` for notifications.
async fn handle_rpc_message(
    message: &Value,
    state: &Arc<McpState>,
) -> Result<Option<Value>, Value> {
    if !message.is_object() {
        return Ok(Some(rpc_error(
            Value::Null,
            -32600,
            "invalid JSON-RPC request",
        )));
    }
    let method = match message.get("method").and_then(Value::as_str) {
        Some(method) => method,
        None => {
            return Ok(Some(rpc_error(
                message.get("id").cloned().unwrap_or(Value::Null),
                -32600,
                "JSON-RPC request is missing method",
            )));
        }
    };
    let id = message.get("id").cloned();
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    if id.is_none() {
        // Notification: run only side-effect-free notification handlers; never execute tools.
        return Ok(None);
    }
    let id = id.unwrap_or(Value::Null);
    match handle_request(method, &params, state).await {
        Ok(result) => Ok(Some(rpc_ok(id, result))),
        Err(error) => Ok(Some(rpc_error(id, error.code, error.message))),
    }
}

async fn handle_rpc_payload(payload: Value, state: &Arc<McpState>) -> Option<Value> {
    match payload {
        Value::Array(messages) => {
            let mut responses = Vec::new();
            for message in messages {
                match handle_rpc_message(&message, state).await {
                    Ok(Some(response)) => responses.push(response),
                    Ok(None) => {}
                    Err(response) => responses.push(response),
                }
            }
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        other => match handle_rpc_message(&other, state).await {
            Ok(response) => response,
            Err(response) => Some(response),
        },
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

fn authorized(headers: &HashMap<String, String>, state: &McpState) -> bool {
    let expected = state.token();
    if expected.is_empty() {
        return false;
    }
    let Some(value) = headers.get("authorization") else {
        return false;
    };
    let Some(token) = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
    else {
        return false;
    };
    constant_time_eq(token.trim().as_bytes(), expected.as_bytes())
}

struct IncomingRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum ReadRequestError {
    Closed,
    BadRequest(String),
    TooLarge,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<IncomingRequest, ReadRequestError> {
    let mut buffer = Vec::new();
    let header_end;
    loop {
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(ReadRequestError::TooLarge);
        }
        let mut chunk = [0u8; 4096];
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|_| ReadRequestError::Closed)?;
        if read == 0 {
            return Err(ReadRequestError::Closed);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = find_bytes(&buffer, b"\r\n\r\n")
            && index + 4 <= buffer.len()
        {
            header_end = index + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| ReadRequestError::BadRequest("missing method".to_string()))?
        .to_string();
    let path = parts
        .next()
        .ok_or_else(|| ReadRequestError::BadRequest("missing path".to_string()))?
        .to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let remaining = buffer.split_off(header_end);
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let body = if chunked {
        read_chunked_body(stream, remaining).await?
    } else {
        let length = headers
            .get("content-length")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if length > MAX_REQUEST_BYTES {
            return Err(ReadRequestError::TooLarge);
        }
        let mut body = remaining;
        if body.len() < length {
            let mut extra = vec![0u8; length - body.len()];
            stream
                .read_exact(&mut extra)
                .await
                .map_err(|_| ReadRequestError::Closed)?;
            body.extend_from_slice(&extra);
        }
        body.truncate(length);
        body
    };
    Ok(IncomingRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn read_chunked_body(
    stream: &mut TcpStream,
    mut buffer: Vec<u8>,
) -> Result<Vec<u8>, ReadRequestError> {
    let mut out = Vec::new();
    loop {
        // Read a chunk-size line.
        let line_end = loop {
            if let Some(index) = find_bytes(&buffer, b"\r\n") {
                break index;
            }
            let mut chunk = [0u8; 4096];
            let read = stream
                .read(&mut chunk)
                .await
                .map_err(|_| ReadRequestError::Closed)?;
            if read == 0 {
                return Err(ReadRequestError::Closed);
            }
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.len() > MAX_HEADER_BYTES {
                return Err(ReadRequestError::BadRequest(
                    "chunk header too large".to_string(),
                ));
            }
        };
        let line = String::from_utf8_lossy(&buffer[..line_end]).into_owned();
        buffer.drain(..line_end + 2);
        let size_text = line.trim().split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| ReadRequestError::BadRequest("invalid chunk size".to_string()))?;
        if size == 0 {
            // Discard optional trailers until the final blank line.
            loop {
                match find_bytes(&buffer, b"\r\n") {
                    Some(0) => break,
                    Some(index) => {
                        buffer.drain(..index + 2);
                    }
                    None => {
                        let mut chunk = [0u8; 4096];
                        let read = stream
                            .read(&mut chunk)
                            .await
                            .map_err(|_| ReadRequestError::Closed)?;
                        if read == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                    }
                }
            }
            break;
        }
        if out.len() + size > MAX_REQUEST_BYTES {
            return Err(ReadRequestError::TooLarge);
        }
        while buffer.len() < size + 2 {
            let mut chunk = [0u8; 4096];
            let read = stream
                .read(&mut chunk)
                .await
                .map_err(|_| ReadRequestError::Closed)?;
            if read == 0 {
                return Err(ReadRequestError::Closed);
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        // The chunk data must be followed by its CRLF; a malformed stream must not have the
        // next size line swallowed as data.
        if &buffer[size..size + 2] != b"\r\n" {
            return Err(ReadRequestError::BadRequest(
                "chunk data is not followed by CRLF".to_string(),
            ));
        }
        out.extend_from_slice(&buffer[..size]);
        buffer.drain(..size + 2);
    }
    Ok(out)
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> Result<(), ()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.map_err(|_| ())?;
    if !body.is_empty() {
        stream.write_all(body).await.map_err(|_| ())?;
    }
    stream.flush().await.map_err(|_| ())?;
    Ok(())
}

async fn serve_connection(mut stream: TcpStream, state: Arc<McpState>) -> Result<(), ()> {
    let _ = stream.set_nodelay(true);
    let request =
        match tokio::time::timeout(Duration::from_secs(20), read_http_request(&mut stream)).await {
            Ok(Ok(request)) => request,
            Ok(Err(error)) => {
                let _ = match error {
                    ReadRequestError::TooLarge => {
                        send_simple_error(
                            &mut stream,
                            413,
                            "Payload Too Large",
                            "request is too large",
                        )
                        .await
                    }
                    ReadRequestError::BadRequest(message) => {
                        send_simple_error(&mut stream, 400, "Bad Request", &message).await
                    }
                    ReadRequestError::Closed => Ok(()),
                };
                return Ok(());
            }
            Err(_) => {
                let _ = send_simple_error(&mut stream, 408, "Request Timeout", "request timed out")
                    .await;
                return Ok(());
            }
        };
    let path = request.path.split('?').next().unwrap_or("");
    if path != "/mcp" {
        let _ = send_simple_error(&mut stream, 404, "Not Found", "use POST /mcp");
        return Ok(());
    }
    if !authorized(&request.headers, &state) {
        let _ = write_http_response(
            &mut stream,
            401,
            "Unauthorized",
            b"{\"error\":\"unauthorized\"}",
            &[("WWW-Authenticate", "Bearer realm=\"dbear\"")],
        )
        .await;
        return Ok(());
    }
    if request.method == "GET" {
        let _ = write_http_response(
            &mut stream,
            405,
            "Method Not Allowed",
            b"{\"error\":\"Streamable HTTP POST only\"}",
            &[("Allow", "POST")],
        )
        .await;
        return Ok(());
    }
    if request.method != "POST" {
        let _ = write_http_response(
            &mut stream,
            405,
            "Method Not Allowed",
            b"{\"error\":\"POST JSON-RPC to /mcp\"}",
            &[("Allow", "POST")],
        )
        .await;
        return Ok(());
    }
    let payload: Value = match serde_json::from_slice(&request.body) {
        Ok(payload) => payload,
        Err(_) => {
            let body = rpc_error(Value::Null, -32700, "parse error");
            let _ =
                write_http_response(&mut stream, 200, "OK", body.to_string().as_bytes(), &[]).await;
            return Ok(());
        }
    };
    if let Some(response) = handle_rpc_payload(payload, &state).await {
        let body = response.to_string();
        let _ = write_http_response(&mut stream, 200, "OK", body.as_bytes(), &[]).await;
    } else {
        let _ = write_http_response(&mut stream, 202, "Accepted", b"", &[]).await;
    }
    Ok(())
}

async fn send_simple_error(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    message: &str,
) -> Result<(), ()> {
    let body = json!({ "error": message }).to_string();
    write_http_response(stream, status, reason, body.as_bytes(), &[]).await
}

/// Blocking helper used by the stdio bridge and tests: POST `body` to the loopback MCP endpoint.
pub(crate) fn http_post_json(port: u16, token: &str, body: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream as StdTcpStream};

    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream =
        StdTcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|error| {
            format!("cannot connect to DBear MCP server on 127.0.0.1:{port}: {error}")
        })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("cannot write MCP request: {error}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| format!("cannot read MCP response: {error}"))?;
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "invalid HTTP response from DBear".to_string())?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status == 401 || status == 403 {
        return Err(
            "DBear MCP server rejected the token; copy the current config from DBear options"
                .to_string(),
        );
    }
    if !(200..300).contains(&status) {
        return Err(format!("DBear MCP server returned HTTP {status}: {body}"));
    }
    Ok(body.trim().to_string())
}

fn error_response_for_line(line: &str, message: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    match &value {
        Value::Array(_) => {
            let mut responses = Vec::new();
            for item in value.as_array().into_iter().flatten() {
                if let Some(id) = item.get("id").cloned() {
                    responses.push(rpc_error(id, -32000, message));
                }
            }
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses).to_string())
            }
        }
        _ => value
            .get("id")
            .cloned()
            .map(|id| rpc_error(id, -32000, message).to_string()),
    }
}

/// `DBear.exe mcp`: a stdio MCP bridge forwarding newline-delimited JSON-RPC messages to the
/// running DBear window's loopback MCP endpoint.
pub(crate) fn run_stdio_bridge(config: &dbear_config::ConfigStore) -> i32 {
    use std::io::{BufRead, Write};

    let settings = config.load_settings().unwrap_or_default();
    let secrets = config.load_secrets().unwrap_or_default();
    let token = secrets.get(TOKEN_SECRET).cloned().unwrap_or_default();
    let port = settings.mcp_port;
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let output = if trimmed.len() > MAX_REQUEST_BYTES {
            error_response_for_line(trimmed, "request is too large").or_else(|| {
                Some(rpc_error(Value::Null, -32700, "request is too large").to_string())
            })
        } else if !settings.mcp_enabled {
            error_response_for_line(
                trimmed,
                "Local MCP server is disabled. Enable it in DBear: Options → AI Assistant → MCP server.",
            )
        } else if token.is_empty() {
            error_response_for_line(
                trimmed,
                "Local MCP token is missing. Enable and apply the MCP server in DBear options first.",
            )
        } else {
            match http_post_json(port, &token, trimmed) {
                Ok(body) if !body.is_empty() => Some(body),
                Ok(_) => None,
                Err(error) => error_response_for_line(trimmed, &error),
            }
        };
        if let Some(output) = output {
            if writeln!(stdout, "{output}").is_err() || stdout.flush().is_err() {
                break;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbear_core::{ConnectionConfig, ConnectionOptions, Driver, DriverId};
    use serde_json::json;

    #[test]
    fn tool_catalog_is_read_only_and_has_no_execution_tool() {
        let definitions = tool_definitions();
        assert_eq!(definitions.len(), TOOL_NAMES.len());
        for tool in &definitions {
            let name = tool["name"].as_str().expect("tool name");
            assert!(TOOL_NAMES.contains(&name), "unexpected tool {name}");
            let lower = name.to_ascii_lowercase();
            for forbidden in [
                "exec", "execute", "write", "insert", "update", "delete", "drop", "alter", "query",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "tool name {name} must not look like an execution tool"
                );
            }
            let description = tool["description"].as_str().expect("description");
            assert!(
                description
                    .to_ascii_lowercase()
                    .contains("never executes sql"),
                "tool {name} description must state the no-execution guarantee"
            );
        }
        let propose = definitions
            .iter()
            .find(|tool| tool["name"] == "propose_sql")
            .expect("propose_sql");
        assert!(
            propose["description"]
                .as_str()
                .expect("description")
                .contains("NEVER executes SQL")
        );
    }

    #[tokio::test]
    async fn initialize_and_tools_list_follow_mcp_json_rpc() {
        let (tx, _rx) = mpsc::channel(16);
        let state = Arc::new(McpState::new("token".to_string(), tx));
        let init = handle_rpc_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }
            }),
            &state,
        )
        .await
        .expect("response")
        .expect("result");
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "dbear");
        assert!(
            init["result"]["instructions"]
                .as_str()
                .expect("instructions")
                .contains("No tool executes SQL")
        );

        let listed = handle_rpc_message(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            &state,
        )
        .await
        .expect("response")
        .expect("result");
        let tools = listed["result"]["tools"].as_array().expect("tools");
        assert_eq!(tools.len(), TOOL_NAMES.len());

        let unknown = handle_rpc_message(
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "execute_sql", "arguments": { "sql": "DROP TABLE x" } } }),
            &state,
        )
        .await
        .expect("response")
        .expect("result");
        assert_eq!(unknown["error"]["code"], -32602);

        // Notifications get no response.
        let notification = handle_rpc_message(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            &state,
        )
        .await
        .expect("notification");
        assert!(notification.is_none());
    }

    #[tokio::test]
    async fn propose_sql_only_queues_to_the_ui_and_never_executes() {
        let (tx, mut rx) = mpsc::channel(16);
        let state = Arc::new(McpState::new("token".to_string(), tx.clone()));
        let responder = tokio::spawn(async move {
            let request = rx.recv().await.expect("request");
            assert_eq!(request.sql, "SELECT 1;");
            assert_eq!(request.connection_id.as_deref(), Some("conn-1"));
            let _ = request.reply.send(Ok(McpOpenedQuery {
                tab_id: 7,
                connection: Some("local".to_string()),
                database: Some("app".to_string()),
            }));
        });
        let response = handle_rpc_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "propose_sql", "arguments": { "sql": "SELECT 1;", "connection_id": "conn-1" } }
            }),
            &state,
        )
        .await
        .expect("response")
        .expect("result");
        responder.await.expect("responder");
        assert_eq!(response["result"]["isError"], false);
        let payload: Value = serde_json::from_str(
            response["result"]["content"][0]["text"]
                .as_str()
                .expect("text"),
        )
        .expect("json");
        assert_eq!(payload["opened"], true);
        assert_eq!(payload["executed"], false);
        assert_eq!(payload["tab_id"], 7);

        // Empty SQL is rejected as a tool error, not queued.
        let empty = call_tool("propose_sql", &json!({ "sql": "   " }), &state).await;
        assert_eq!(empty["isError"], true);
    }

    #[test]
    fn http_server_serves_mcp_and_requires_the_token() {
        let runtime = Runtime::new();
        let (tx, mut rx) = mpsc::channel(16);
        let state = Arc::new(McpState::new("secret-token".to_string(), tx));
        let handle = McpServerHandle::start(&runtime, 0, state).expect("server");
        let port = handle.port;

        let initialize = http_post_json(
            port,
            "secret-token",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        )
        .expect("initialize");
        let value: Value = serde_json::from_str(&initialize).expect("json");
        assert_eq!(value["result"]["serverInfo"]["name"], "dbear");

        let list = http_post_json(
            port,
            "secret-token",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .expect("tools/list");
        let value: Value = serde_json::from_str(&list).expect("json");
        assert_eq!(
            value["result"]["tools"].as_array().expect("tools").len(),
            TOOL_NAMES.len()
        );

        // Wrong token is rejected with HTTP 401.
        let unauthorized = http_post_json(
            port,
            "wrong-token",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
        );
        assert!(unauthorized.is_err());

        // Notifications return 202 with an empty body.
        let notification = http_post_json(
            port,
            "secret-token",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
        .expect("notification");
        assert!(notification.is_empty());

        // propose_sql goes through the UI channel and reports not-executed.
        let responder = std::thread::spawn(move || {
            let request = rx.blocking_recv().expect("request");
            assert_eq!(request.sql, "SELECT 42;");
            let _ = request.reply.send(Ok(McpOpenedQuery {
                tab_id: 1,
                connection: None,
                database: None,
            }));
        });
        let response = http_post_json(
            port,
            "secret-token",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"propose_sql","arguments":{"sql":"SELECT 42;"}}}"#,
        )
        .expect("tools/call");
        responder.join().expect("responder");
        let value: Value = serde_json::from_str(&response).expect("json");
        let payload: Value = serde_json::from_str(
            value["result"]["content"][0]["text"]
                .as_str()
                .expect("text"),
        )
        .expect("payload");
        assert_eq!(payload["executed"], false);
        assert_eq!(payload["opened"], true);

        drop(handle);
    }

    #[tokio::test]
    async fn metadata_tools_read_schema_without_modifying_the_database() {
        let path = std::env::temp_dir().join(format!(
            "dbear-mcp-test-{}-{}.sqlite",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::File::create(&path).expect("temp sqlite file");
        let driver = dbear_sqlite::SqliteDriver::new();
        let config = ConnectionConfig {
            driver: DriverId::new("sqlite"),
            host: String::new(),
            port: 0,
            username: String::new(),
            password: None,
            database: Some(path.to_string_lossy().into_owned()),
            options: std::collections::BTreeMap::new(),
            settings: ConnectionOptions::default(),
        };
        let connection: Arc<dyn Connection> =
            Arc::from(driver.connect(&config).await.expect("connect"));
        connection
            .execute_query(
                None,
                "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT)",
            )
            .await
            .expect("create test table");

        let (tx, _rx) = mpsc::channel(16);
        let state = Arc::new(McpState::new("token".to_string(), tx));
        state.set_connections(vec![McpConnection {
            id: "sqlite-1".to_string(),
            name: "test".to_string(),
            driver: "sqlite".to_string(),
            connected: true,
            read_only: false,
            default_database: None,
            connection: Some(connection.clone()),
        }]);

        let listed = call_tool(
            "list_tables",
            &json!({ "connection_id": "sqlite-1" }),
            &state,
        )
        .await;
        assert_eq!(listed["isError"], false);
        let payload: Value =
            serde_json::from_str(listed["content"][0]["text"].as_str().expect("text"))
                .expect("json");
        assert_eq!(payload["database"], "main");
        let names: Vec<&str> = payload["objects"]
            .as_array()
            .expect("objects")
            .iter()
            .filter_map(|object| object["name"].as_str())
            .collect();
        assert!(names.contains(&"users"));

        let described = call_tool(
            "describe_table",
            &json!({ "connection_id": "sqlite-1", "table": "users" }),
            &state,
        )
        .await;
        assert_eq!(described["isError"], false);
        let payload: Value =
            serde_json::from_str(described["content"][0]["text"].as_str().expect("text"))
                .expect("json");
        let columns = payload["columns"].as_array().expect("columns");
        assert!(
            columns
                .iter()
                .any(|column| column["name"] == "id" && column["primary_key"] == true)
        );
        assert!(
            columns
                .iter()
                .any(|column| column["name"] == "name" && column["nullable"] == false)
        );

        let missing = call_tool(
            "describe_table",
            &json!({ "connection_id": "missing", "table": "users" }),
            &state,
        )
        .await;
        assert_eq!(missing["isError"], true);

        state.set_connections(Vec::new());
        drop(state);
        drop(connection);
        let _ = std::fs::remove_file(path);
    }
}

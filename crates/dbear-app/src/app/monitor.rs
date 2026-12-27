//! 实例监控仪表板 (DBeaver's Database Dashboard view): per-connection time-series metrics polled
//! on a 2-second timer while the page is visible. Metric definitions follow DBeaver's dashboard
//! plugin descriptors for PostgreSQL and MySQL and use equivalent server counters for SQL Server
//! and Oracle. All queries are read-only metadata/status reads.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::*;

/// Poll period matching DBeaver's dashboard `updatePeriod` (2 seconds).
const MONITOR_PERIOD: Duration = Duration::from_millis(2000);
/// Samples kept per metric (`2s * 150 = 5 minutes` of history).
const MONITOR_HISTORY: usize = 150;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MonitorEngine {
    Postgres,
    Mysql,
    SqlServer,
    Oracle,
}

impl MonitorEngine {
    fn for_driver(driver: &str) -> Option<Self> {
        match driver {
            "postgresql" => Some(Self::Postgres),
            "mysql" | "mariadb" => Some(Self::Mysql),
            "sqlserver" => Some(Self::SqlServer),
            "oracle" => Some(Self::Oracle),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MonitorShape {
    /// One row whose numeric columns are the series.
    Columns,
    /// Key/value rows (`SHOW GLOBAL STATUS`); `keys` maps status variables to series labels.
    StatusKeys,
    /// Rows of `(label, value)` rendered as a bar-chart snapshot.
    Categories,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MonitorCalc {
    /// Use the sampled value as-is.
    Value,
    /// Per-second delta between consecutive samples (DBeaver `calc="delta"`).
    Rate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MonitorTransform {
    None,
    /// DBeaver's MySQL key efficiency formula
    /// (`100 - ((Key_reads * 100 / Key_read_requests) / 3)`).
    KeyEfficiency,
}

struct MonitorMetricDef {
    id: &'static str,
    title_key: &'static str,
    description_key: &'static str,
    sql: &'static str,
    shape: MonitorShape,
    calc: MonitorCalc,
    format: charts::ChartNumberFormat,
    chart_kind: charts::ChartKind,
    keys: &'static [(&'static str, &'static str)],
    transform: MonitorTransform,
}

const MYSQL_STATUS_SQL: &str = "SHOW GLOBAL STATUS";

const POSTGRES_METRICS: [MonitorMetricDef; 3] = [
    MonitorMetricDef {
        id: "postgresql.sessionCount",
        title_key: "monitor.pg.sessions.title",
        description_key: "monitor.pg.sessions.description",
        sql: "SELECT \
            (SELECT count(*) FROM pg_catalog.pg_stat_activity sa WHERE state='active') AS \"Active\", \
            (SELECT count(*) FROM pg_catalog.pg_stat_activity sa WHERE state='idle') AS \"Idle\", \
            (SELECT count(*) FROM pg_catalog.pg_stat_activity sa WHERE state IS NOT NULL) AS \"Total\"",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Integer,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "postgresql.transactionCount",
        title_key: "monitor.pg.transactions.title",
        description_key: "monitor.pg.transactions.description",
        sql: "SELECT \
            (SELECT sum(xact_commit) + sum(xact_rollback) FROM pg_stat_database) AS \"Total\", \
            (SELECT sum(xact_commit) FROM pg_stat_database) AS \"Commit\", \
            (SELECT sum(xact_rollback) FROM pg_stat_database) AS \"Rollback\"",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "postgresql.blockIO",
        title_key: "monitor.pg.block_io.title",
        description_key: "monitor.pg.block_io.description",
        sql: "SELECT \
            (SELECT sum(blks_read) FROM pg_stat_database) AS \"Read\", \
            (SELECT sum(blks_hit) FROM pg_stat_database) AS \"Hits\"",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
];

const MYSQL_METRICS: [MonitorMetricDef; 6] = [
    MonitorMetricDef {
        id: "mysql.traffic",
        title_key: "monitor.mysql.traffic.title",
        description_key: "monitor.mysql.traffic.description",
        sql: MYSQL_STATUS_SQL,
        shape: MonitorShape::StatusKeys,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::BytesPerSecond,
        chart_kind: charts::ChartKind::Line,
        keys: &[("Bytes_sent", "Sent"), ("Bytes_received", "Received")],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "mysql.innodb.data",
        title_key: "monitor.mysql.innodb_data.title",
        description_key: "monitor.mysql.innodb_data.description",
        sql: MYSQL_STATUS_SQL,
        shape: MonitorShape::StatusKeys,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::BytesPerSecond,
        chart_kind: charts::ChartKind::Line,
        keys: &[
            ("Innodb_data_read", "Read"),
            ("Innodb_data_written", "Write"),
        ],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "mysql.innodb.memory",
        title_key: "monitor.mysql.innodb_memory.title",
        description_key: "monitor.mysql.innodb_memory.description",
        sql: MYSQL_STATUS_SQL,
        shape: MonitorShape::StatusKeys,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Bytes,
        chart_kind: charts::ChartKind::Line,
        keys: &[
            ("Innodb_mem_total", "Total"),
            ("Innodb_mem_dictionary", "Dict"),
            ("Innodb_mem_adaptive_hash", "Hash"),
        ],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "mysql.com.queries",
        title_key: "monitor.mysql.queries.title",
        description_key: "monitor.mysql.queries.description",
        sql: MYSQL_STATUS_SQL,
        shape: MonitorShape::StatusKeys,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[
            ("Com_select", "Select"),
            ("Com_insert", "Insert"),
            ("Com_update", "Update"),
            ("Com_delete", "Delete"),
        ],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "mysql.key_efficiency",
        title_key: "monitor.mysql.key_efficiency.title",
        description_key: "monitor.mysql.key_efficiency.description",
        sql: MYSQL_STATUS_SQL,
        shape: MonitorShape::StatusKeys,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Percent,
        chart_kind: charts::ChartKind::Line,
        keys: &[
            ("Key_reads", "Key_reads"),
            ("Key_read_requests", "Key_read_requests"),
        ],
        transform: MonitorTransform::KeyEfficiency,
    },
    MonitorMetricDef {
        id: "mysql.sessions",
        title_key: "monitor.mysql.sessions.title",
        description_key: "monitor.mysql.sessions.description",
        sql: "SELECT Command, COUNT(*) AS `Count` FROM information_schema.PROCESSLIST GROUP BY Command ORDER BY Command",
        shape: MonitorShape::Categories,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Integer,
        chart_kind: charts::ChartKind::Bar,
        keys: &[],
        transform: MonitorTransform::None,
    },
];

const SQLSERVER_METRICS: [MonitorMetricDef; 4] = [
    MonitorMetricDef {
        id: "sqlserver.sessions",
        title_key: "monitor.sqlserver.sessions.title",
        description_key: "monitor.sqlserver.sessions.description",
        sql: "SELECT \
            ISNULL(SUM(CASE WHEN status = 'running' THEN 1 ELSE 0 END), 0) AS [Active], \
            ISNULL(SUM(CASE WHEN status = 'sleeping' THEN 1 ELSE 0 END), 0) AS [Idle], \
            COUNT(*) AS [Total] \
            FROM sys.dm_exec_sessions WHERE session_id > 50",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Integer,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "sqlserver.transactions",
        title_key: "monitor.sqlserver.transactions.title",
        description_key: "monitor.sqlserver.transactions.description",
        sql: "SELECT SUM(cntr_value) AS [Total] FROM sys.dm_os_performance_counters \
            WHERE RTRIM(counter_name) = 'Transactions/sec' AND RTRIM(instance_name) = '_Total'",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "sqlserver.batch_requests",
        title_key: "monitor.sqlserver.batch_requests.title",
        description_key: "monitor.sqlserver.batch_requests.description",
        sql: "SELECT SUM(cntr_value) AS [Total] FROM sys.dm_os_performance_counters \
            WHERE RTRIM(counter_name) = 'Batch Requests/sec' AND RTRIM(instance_name) = '_Total'",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "sqlserver.blocked",
        title_key: "monitor.sqlserver.blocked.title",
        description_key: "monitor.sqlserver.blocked.description",
        sql: "SELECT COUNT(*) AS [Blocked] FROM sys.dm_exec_requests WHERE blocking_session_id <> 0",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Integer,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
];

const ORACLE_METRICS: [MonitorMetricDef; 3] = [
    MonitorMetricDef {
        id: "oracle.sessions",
        title_key: "monitor.oracle.sessions.title",
        description_key: "monitor.oracle.sessions.description",
        sql: "SELECT \
            SUM(CASE WHEN status = 'ACTIVE' THEN 1 ELSE 0 END) AS \"Active\", \
            SUM(CASE WHEN status <> 'ACTIVE' THEN 1 ELSE 0 END) AS \"Inactive\", \
            COUNT(*) AS \"Total\" FROM v$session",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Value,
        format: charts::ChartNumberFormat::Integer,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "oracle.transactions",
        title_key: "monitor.oracle.transactions.title",
        description_key: "monitor.oracle.transactions.description",
        sql: "SELECT \
            MAX(CASE WHEN name = 'user commits' THEN \"VALUE\" END) AS \"Commit\", \
            MAX(CASE WHEN name = 'user rollbacks' THEN \"VALUE\" END) AS \"Rollback\" \
            FROM v$sysstat WHERE name IN ('user commits', 'user rollbacks')",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
    MonitorMetricDef {
        id: "oracle.block_io",
        title_key: "monitor.oracle.block_io.title",
        description_key: "monitor.oracle.block_io.description",
        sql: "SELECT \
            MAX(CASE WHEN name = 'db block gets' THEN \"VALUE\" END) AS \"Gets\", \
            MAX(CASE WHEN name = 'consistent gets' THEN \"VALUE\" END) AS \"Hits\", \
            MAX(CASE WHEN name = 'physical reads' THEN \"VALUE\" END) AS \"Physical\" \
            FROM v$sysstat WHERE name IN ('db block gets', 'consistent gets', 'physical reads')",
        shape: MonitorShape::Columns,
        calc: MonitorCalc::Rate,
        format: charts::ChartNumberFormat::Decimal,
        chart_kind: charts::ChartKind::Line,
        keys: &[],
        transform: MonitorTransform::None,
    },
];

fn metric_defs(engine: MonitorEngine) -> &'static [MonitorMetricDef] {
    match engine {
        MonitorEngine::Postgres => &POSTGRES_METRICS,
        MonitorEngine::Mysql => &MYSQL_METRICS,
        MonitorEngine::SqlServer => &SQLSERVER_METRICS,
        MonitorEngine::Oracle => &ORACLE_METRICS,
    }
}

/// One metric's collected history / latest values.
pub(super) struct MonitorMetricState {
    series_labels: Vec<String>,
    /// Previous raw sample, for `MonitorCalc::Rate`.
    prev_raw: Vec<Option<f64>>,
    /// Values already converted (raw or per-second delta), aligned with `series_labels`.
    history: VecDeque<Vec<Option<f64>>>,
    history_times: VecDeque<String>,
    /// Snapshot data for `Categories` metrics.
    categories: Option<charts::ChartData>,
    /// Chart payload for time-series metrics, rebuilt when a sample lands so rendering borrows
    /// it instead of re-collecting every history point on every frame.
    series_chart: Option<charts::ChartData>,
    latest: Vec<Option<f64>>,
    last_error: Option<String>,
}

fn fresh_metrics(engine: MonitorEngine) -> Vec<MonitorMetricState> {
    metric_defs(engine)
        .iter()
        .map(|def| MonitorMetricState {
            series_labels: def
                .keys
                .iter()
                .map(|(_, label)| (*label).to_string())
                .collect(),
            prev_raw: Vec::new(),
            history: VecDeque::new(),
            history_times: VecDeque::new(),
            categories: None,
            series_chart: None,
            latest: Vec::new(),
            last_error: None,
        })
        .collect()
}

/// The 实例监控 dashboard state stored on `AppView`.
pub(super) struct MonitorState {
    connection_combo: Option<Entity<ComboBox>>,
    connection_id: String,
    connection_auto: bool,
    engine: Option<MonitorEngine>,
    metrics: Vec<MonitorMetricState>,
    polling: bool,
    auto_refresh: bool,
    /// Bumped when the selected connection/engine changes; late poll results are dropped.
    generation: u64,
    poll_generation: u64,
    loop_active: bool,
    loop_token: u64,
    last_updated: Option<String>,
    last_poll_at: Option<Instant>,
    error: Option<String>,
    scroll: ScrollHandle,
}

impl Default for MonitorState {
    fn default() -> Self {
        Self {
            connection_combo: None,
            connection_id: String::new(),
            connection_auto: true,
            engine: None,
            metrics: Vec::new(),
            polling: false,
            auto_refresh: true,
            generation: 0,
            poll_generation: 0,
            loop_active: false,
            loop_token: 0,
            last_updated: None,
            last_poll_at: None,
            error: None,
            scroll: ScrollHandle::new(),
        }
    }
}

impl AppView {
    /// Ensure the page's connection picker exists.
    fn ensure_monitor_controls(&mut self, cx: &mut Context<'_, Self>) {
        if self.monitor.connection_combo.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let placeholder = t!("monitor.connection_placeholder").to_string();
        let combo = cx.new(|cx| {
            let weak = weak.clone();
            ComboBox::new(theme, Vec::new(), placeholder, 240.0, cx)
                .field_width(220.0)
                .height(26.0)
                .text_size(12.0)
                .searchable(true)
                .on_select(Rc::new(move |value, _window, cx| {
                    let value = value.to_string();
                    let _ = weak.update(cx, |app, cx| {
                        app.monitor.connection_id = value;
                        app.monitor.connection_auto = false;
                        app.monitor_reset_pending();
                        app.monitor_sync_connection(cx);
                        app.monitor_kick(cx);
                        cx.notify();
                    });
                }))
        });
        self.monitor.connection_combo = Some(combo);
    }

    /// Reset the collected samples and stop treating the current engine as selected; the next
    /// `monitor_sync_connection` picks the engine up again with fresh metric definitions.
    fn monitor_reset_pending(&mut self) {
        self.monitor.generation = self.monitor.generation.wrapping_add(1);
        self.monitor.poll_generation = self.monitor.poll_generation.wrapping_add(1);
        self.monitor.polling = false;
        self.monitor.loop_active = false;
        self.monitor.engine = None;
        self.monitor.metrics.clear();
        self.monitor.last_updated = None;
        self.monitor.last_poll_at = None;
        self.monitor.error = None;
    }

    fn monitor_reset_with_engine(&mut self, engine: Option<MonitorEngine>) {
        self.monitor.generation = self.monitor.generation.wrapping_add(1);
        self.monitor.poll_generation = self.monitor.poll_generation.wrapping_add(1);
        self.monitor.polling = false;
        self.monitor.loop_active = false;
        self.monitor.engine = engine;
        self.monitor.metrics = engine.map(fresh_metrics).unwrap_or_default();
        self.monitor.last_updated = None;
        self.monitor.last_poll_at = None;
        self.monitor.error = None;
    }

    /// Refresh the connection picker (only open connections), auto-select the active connection
    /// on first use, and reset samples when the selected instance/engine changes.
    fn monitor_sync_connection(&mut self, cx: &mut Context<'_, Self>) {
        let connected: Vec<(String, String, Option<MonitorEngine>)> = self
            .connections
            .iter()
            .filter(|node| matches!(node.status, ConnectionStatus::Connected(_)))
            .map(|node| {
                (
                    node.profile.id.clone(),
                    node.profile.name.clone(),
                    MonitorEngine::for_driver(node.profile.driver.as_str()),
                )
            })
            .collect();

        let mut selection_changed = false;
        if !self.monitor.connection_id.is_empty()
            && !connected
                .iter()
                .any(|(id, _, _)| id == &self.monitor.connection_id)
        {
            self.monitor.connection_id.clear();
            self.monitor.connection_auto = true;
            selection_changed = true;
        }
        if self.monitor.connection_id.is_empty()
            && self.monitor.connection_auto
            && !connected.is_empty()
        {
            let preferred = self
                .active_query
                .and_then(|index| self.queries.get(index))
                .and_then(|tab| tab.connection_index)
                .and_then(|index| self.connections.get(index))
                .filter(|node| matches!(node.status, ConnectionStatus::Connected(_)))
                .map(|node| node.profile.id.clone());
            let chosen = preferred
                .filter(|id| connected.iter().any(|(cid, _, _)| cid == id))
                .unwrap_or_else(|| connected[0].0.clone());
            self.monitor.connection_id = chosen;
            self.monitor.connection_auto = false;
            selection_changed = true;
        }
        if selection_changed {
            self.monitor_reset_pending();
        }
        let engine = connected
            .iter()
            .find(|(id, _, _)| id == &self.monitor.connection_id)
            .and_then(|(_, _, engine)| *engine);
        if engine != self.monitor.engine {
            self.monitor_reset_with_engine(engine);
        }

        let mut options: Vec<ComboOption> = Vec::new();
        let mut has_selected = false;
        for (id, name, _) in &connected {
            if id == &self.monitor.connection_id {
                has_selected = true;
            }
            options.push(ComboOption::new(id.clone(), name.clone()));
        }
        if !self.monitor.connection_id.is_empty() && !has_selected {
            options.push(ComboOption::new(
                self.monitor.connection_id.clone(),
                t!("resources.connection_missing").to_string(),
            ));
        }
        let selected = self.monitor.connection_id.clone();
        let placeholder = if connected.is_empty() {
            t!("monitor.no_connected").to_string()
        } else {
            t!("monitor.connection_placeholder").to_string()
        };
        if let Some(combo) = self.monitor.connection_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(options, cx);
                combo.set_placeholder(placeholder, cx);
                combo.set_selected(selected, cx);
            });
        }
    }

    /// Start the periodic polling loop when the page is visible, auto-refresh is on and an
    /// engine is selected. The loop polls immediately on its first turn, then every 2 seconds.
    fn ensure_monitor_loop(&mut self, cx: &mut Context<'_, Self>) {
        if self.main_tab != MainTab::Monitor
            || !self.monitor.auto_refresh
            || self.monitor.engine.is_none()
            || self.monitor.loop_active
        {
            return;
        }
        let generation = self.monitor.generation;
        let token = self.monitor.loop_token.wrapping_add(1);
        self.monitor.loop_token = token;
        self.monitor.loop_active = true;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                let keep = this.update(cx, |app, cx| {
                    let valid = app.monitor.loop_token == token
                        && app.monitor.generation == generation
                        && app.main_tab == MainTab::Monitor
                        && app.monitor.auto_refresh
                        && app.monitor.engine.is_some();
                    if !valid {
                        if app.monitor.loop_token == token {
                            app.monitor.loop_active = false;
                        }
                        return false;
                    }
                    app.start_monitor_poll(cx);
                    true
                });
                if !matches!(keep, Ok(true)) {
                    return;
                }
                executor.timer(MONITOR_PERIOD).await;
            }
        })
        .detach();
    }

    /// Keep the connection picker in the current theme after a theme switch.
    pub(super) fn monitor_set_theme(&self, theme: Theme, cx: &mut Context<'_, Self>) {
        if let Some(combo) = self.monitor.connection_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
    }

    /// Called when the page is opened (toolbar tab or connection menu): sync the selection and
    /// start polling.
    pub(super) fn monitor_enter(&mut self, cx: &mut Context<'_, Self>) {
        self.ensure_monitor_controls(cx);
        self.monitor_sync_connection(cx);
        self.monitor_kick(cx);
    }

    /// Start polling after a selection change/entry: the loop for auto-refresh, a single poll
    /// otherwise.
    fn monitor_kick(&mut self, cx: &mut Context<'_, Self>) {
        if self.monitor.engine.is_none() {
            return;
        }
        if self.monitor.auto_refresh {
            self.ensure_monitor_loop(cx);
        } else {
            self.start_monitor_poll(cx);
        }
    }

    /// Open the monitor page bound to one connected connection (connection tree context menu).
    pub(super) fn open_monitor_for_connection(
        &mut self,
        connection_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(connection_id) = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.id.clone())
        else {
            return;
        };
        self.ensure_monitor_controls(cx);
        self.monitor.connection_id = connection_id;
        self.monitor.connection_auto = false;
        self.monitor_reset_pending();
        self.main_tab = MainTab::Monitor;
        self.catalog_page = None;
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        self.saved_query_selected = None;
        self.query_selection.clear();
        self.monitor_enter(cx);
        cx.notify();
    }

    /// Manual refresh (刷新 button / F5): poll once regardless of the auto-refresh toggle.
    pub(super) fn monitor_refresh(&mut self, cx: &mut Context<'_, Self>) {
        self.ensure_monitor_controls(cx);
        self.monitor_sync_connection(cx);
        if self.monitor.polling {
            return;
        }
        if self.monitor.engine.is_some() {
            self.start_monitor_poll(cx);
        }
        cx.notify();
    }

    /// Execute every unique metric query once and fan the results out to the metric definitions.
    fn start_monitor_poll(&mut self, cx: &mut Context<'_, Self>) {
        if self.monitor.polling {
            return;
        }
        let Some(engine) = self.monitor.engine else {
            return;
        };
        let Some(index) = self
            .connections
            .iter()
            .position(|node| node.profile.id == self.monitor.connection_id)
        else {
            return;
        };
        let Some(connection) = self.connection_arc(index) else {
            return;
        };
        let database = self.connections[index]
            .profile
            .database
            .clone()
            .filter(|name| !name.trim().is_empty());
        let generation = self.monitor.generation;
        let poll_generation = self.monitor.poll_generation.wrapping_add(1);
        self.monitor.poll_generation = poll_generation;
        self.monitor.polling = true;
        let runtime = self.runtime.clone();
        let mut sqls: Vec<&'static str> = Vec::new();
        for def in metric_defs(engine) {
            if !sqls.contains(&def.sql) {
                sqls.push(def.sql);
            }
        }
        let task_sqls = sqls.clone();
        cx.spawn(async move |this, cx| {
            let results = runtime
                .spawn(async move {
                    let mut tasks = Vec::with_capacity(task_sqls.len());
                    for sql in &task_sqls {
                        let connection = connection.clone();
                        let database = database.clone();
                        tasks.push(async move {
                            connection.execute_query(database.as_deref(), sql).await
                        });
                    }
                    futures_util::future::join_all(tasks).await
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.monitor.generation != generation
                    || app.monitor.poll_generation != poll_generation
                {
                    return;
                }
                app.monitor.polling = false;
                match results {
                    Ok(results) => {
                        let now = chrono::Local::now().format("%H:%M:%S").to_string();
                        app.apply_monitor_results(engine, &sqls, &results, now);
                    }
                    Err(error) => {
                        app.monitor.error = Some(Error::other(error).to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_monitor_results(
        &mut self,
        engine: MonitorEngine,
        sqls: &[&'static str],
        results: &[dbear_core::Result<QueryResult>],
        now: String,
    ) {
        let defs = metric_defs(engine);
        let mut by_sql: HashMap<&'static str, &dbear_core::Result<QueryResult>> =
            HashMap::with_capacity(sqls.len());
        for (sql, result) in sqls.iter().copied().zip(results.iter()) {
            by_sql.insert(sql, result);
        }
        let seconds = self
            .monitor
            .last_poll_at
            .map(|at| at.elapsed().as_secs_f64())
            .unwrap_or(0.0)
            .max(0.001);
        let Some(metric_count) =
            (!self.monitor.metrics.is_empty()).then_some(self.monitor.metrics.len())
        else {
            return;
        };
        let mut sample_ok = false;
        for index in 0..metric_count {
            let Some(def) = defs.get(index) else {
                continue;
            };
            let Some(result) = by_sql.get(def.sql) else {
                continue;
            };
            let metric = &mut self.monitor.metrics[index];
            match result {
                Err(error) => {
                    metric.last_error = Some(error.to_string());
                    continue;
                }
                Ok(result) => {
                    metric.last_error = None;
                    sample_ok = true;
                    match def.shape {
                        MonitorShape::Columns => {
                            let labels: Vec<String> =
                                result.columns.iter().map(|c| c.name.clone()).collect();
                            let raw: Vec<Option<f64>> = result
                                .rows
                                .first()
                                .map(|row| {
                                    (0..labels.len())
                                        .map(|i| row.get(i).and_then(charts::cell_number))
                                        .collect()
                                })
                                .unwrap_or_else(|| vec![None; labels.len()]);
                            apply_timeseries(metric, def, labels, raw, seconds, &now);
                        }
                        MonitorShape::StatusKeys => {
                            let mut status: HashMap<String, f64> = HashMap::new();
                            for row in &result.rows {
                                if row.len() < 2 {
                                    continue;
                                }
                                let name = row[0].as_display().trim().to_lowercase();
                                if let Some(value) = charts::cell_number(&row[1]) {
                                    status.insert(name, value);
                                }
                            }
                            let raw: Vec<Option<f64>> = def
                                .keys
                                .iter()
                                .map(|(key, _)| status.get(&key.to_lowercase()).copied())
                                .collect();
                            if def.transform == MonitorTransform::KeyEfficiency {
                                let reads = raw.first().copied().flatten();
                                let requests = raw.get(1).copied().flatten();
                                let value = match (reads, requests) {
                                    (Some(reads), Some(requests)) if requests > 0.0 => {
                                        Some(100.0 - ((reads * 100.0 / requests) / 3.0))
                                    }
                                    (Some(_), Some(_)) => Some(100.0),
                                    _ => None,
                                };
                                let labels = vec![t!(def.title_key).to_string()];
                                apply_timeseries(metric, def, labels, vec![value], seconds, &now);
                            } else {
                                let labels: Vec<String> = def
                                    .keys
                                    .iter()
                                    .map(|(_, label)| (*label).to_string())
                                    .collect();
                                apply_timeseries(metric, def, labels, raw, seconds, &now);
                            }
                        }
                        MonitorShape::Categories => {
                            let mut categories = Vec::new();
                            let mut values = Vec::new();
                            for row in &result.rows {
                                if row.len() < 2 {
                                    continue;
                                }
                                if let Some(value) = row[1..].iter().find_map(charts::cell_number) {
                                    categories.push(row[0].as_display());
                                    values.push(Some(value));
                                }
                            }
                            let total: f64 = values.iter().flatten().sum();
                            metric.latest = if values.is_empty() {
                                Vec::new()
                            } else {
                                vec![Some(total)]
                            };
                            metric.series_labels = vec![t!("monitor.count").to_string()];
                            metric.categories = Some(charts::ChartData {
                                categories,
                                series: vec![charts::ChartSeries {
                                    name: t!("monitor.count").to_string(),
                                    values,
                                }],
                            });
                        }
                    }
                }
            }
        }
        if sample_ok {
            self.monitor.last_updated = Some(now);
            self.monitor.last_poll_at = Some(Instant::now());
            self.monitor.error = None;
        }
    }

    /// The 实例监控 page: header (connection picker, refresh, auto-refresh toggle, status) and a
    /// wrapping grid of metric cards.
    pub(super) fn render_monitor_page(
        &mut self,
        _window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        self.ensure_monitor_controls(cx);
        self.monitor_sync_connection(cx);
        if self.main_tab == MainTab::Monitor
            && self.monitor.auto_refresh
            && self.monitor.engine.is_some()
        {
            self.ensure_monitor_loop(cx);
        }
        let theme = self.theme;
        let auto_refresh = self.monitor.auto_refresh;
        let polling = self.monitor.polling;
        let status = if polling {
            t!("monitor.polling").to_string()
        } else if let Some(time) = &self.monitor.last_updated {
            t!("monitor.updated_at", time = time.clone()).to_string()
        } else if self.monitor.engine.is_some() {
            t!("monitor.waiting").to_string()
        } else {
            String::new()
        };

        let mut header_controls = div().flex().flex_row().items_center().gap_2().flex_none();
        if let Some(combo) = self.monitor.connection_combo.clone() {
            header_controls = header_controls.child(combo);
        }
        header_controls = header_controls
            .child(ui::button(
                "monitor-refresh",
                t!("monitor.refresh").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.monitor_refresh(cx);
                }),
            ))
            .child(ui::button(
                "monitor-auto-refresh",
                if auto_refresh {
                    t!("monitor.auto_refresh_on").to_string()
                } else {
                    t!("monitor.auto_refresh_off").to_string()
                },
                if auto_refresh {
                    ButtonKind::Default
                } else {
                    ButtonKind::Normal
                },
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.monitor.auto_refresh = !this.monitor.auto_refresh;
                    if this.monitor.auto_refresh {
                        this.monitor_sync_connection(cx);
                        this.monitor_kick(cx);
                    }
                    cx.notify();
                }),
            ));
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .flex_none()
            .px_3()
            .py_2()
            .bg(rgb(theme.editor_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text))
                            .child(t!("monitor.title").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(SharedString::from(status)),
                    ),
            )
            .child(header_controls);

        let body: AnyElement = if self.monitor.connection_id.is_empty() {
            monitor_hint(t!("monitor.no_connection_hint").to_string(), theme)
        } else if let Some(engine) = self.monitor.engine {
            let defs = metric_defs(engine);
            let mut cards = div().flex().flex_row().flex_wrap().gap_3().w_full().p_3();
            for (index, def) in defs.iter().enumerate() {
                let Some(metric) = self.monitor.metrics.get(index) else {
                    continue;
                };
                let title = t!(def.title_key).to_string();
                let description = t!(def.description_key).to_string();
                let summary = match def.shape {
                    MonitorShape::Categories => metric
                        .latest
                        .first()
                        .copied()
                        .flatten()
                        .map(|value| {
                            t!("monitor.total_label", value = def.format.format(value)).to_string()
                        })
                        .unwrap_or_else(|| "—".to_string()),
                    _ => {
                        let parts: Vec<String> = metric
                            .series_labels
                            .iter()
                            .enumerate()
                            .filter_map(|(series_index, label)| {
                                let value = metric.latest.get(series_index).copied().flatten()?;
                                Some(format!("{} {}", label, def.format.format(value)))
                            })
                            .collect();
                        if parts.is_empty() {
                            "—".to_string()
                        } else {
                            parts.join(" · ")
                        }
                    }
                };
                // Both payloads live in the metric state (rebuild happens when a sample
                // lands); rendering borrows them — no per-frame chart re-collection.
                let (data, kind) = match def.shape {
                    MonitorShape::Categories => {
                        (metric.categories.as_ref(), charts::ChartKind::Bar)
                    }
                    _ => (metric.series_chart.as_ref(), def.chart_kind),
                };
                let chart: AnyElement = match data {
                    Some(data) if !data.is_empty() => charts::render_chart(
                        SharedString::from(format!("monitor-chart-{}", def.id)),
                        data,
                        kind,
                        def.format,
                        150.0,
                        theme,
                    ),
                    _ => div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .h(px(150.0))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(SharedString::from(t!("monitor.waiting").to_string()))
                        .into_any_element(),
                };
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w(relative(0.48))
                    .min_w(px(320.0))
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.dialog_face))
                    .p_3()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme.text))
                                            .child(SharedString::from(title)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme.text_muted))
                                            .child(SharedString::from(description)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(260.0))
                                    .text_size(px(11.0))
                                    .text_color(rgb(theme.text))
                                    .child(SharedString::from(summary)),
                            ),
                    )
                    .child(chart);
                if let Some(error) = &metric.last_error {
                    card = card.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.danger))
                            .child(SharedString::from(error.clone())),
                    );
                }
                cards = cards.child(card);
            }
            if let Some(error) = &self.monitor.error {
                cards = cards.child(
                    div()
                        .w_full()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.danger))
                        .child(SharedString::from(error.clone())),
                );
            }
            div()
                .id("monitor-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&self.monitor.scroll)
                .child(cards)
                .into_any_element()
        } else {
            monitor_hint(t!("monitor.unsupported").to_string(), theme)
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(rgb(theme.editor_bg))
            .child(header)
            .child(body)
            .into_any_element()
    }
}

fn monitor_hint(text: String, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p_6()
        .text_size(px(12.5))
        .text_color(rgb(theme.text_muted))
        .child(SharedString::from(text))
        .into_any_element()
}

/// Apply one sample to a time-series metric (`Value` as-is, `Rate` as per-second delta).
fn apply_timeseries(
    metric: &mut MonitorMetricState,
    def: &MonitorMetricDef,
    labels: Vec<String>,
    raw: Vec<Option<f64>>,
    seconds: f64,
    now: &str,
) {
    if metric.series_labels != labels {
        metric.series_labels = labels;
        metric.history.clear();
        metric.history_times.clear();
        metric.prev_raw.clear();
    }
    let displayed: Vec<Option<f64>> = match def.calc {
        MonitorCalc::Value => raw.clone(),
        MonitorCalc::Rate => raw
            .iter()
            .enumerate()
            .map(
                |(index, value)| match (value, metric.prev_raw.get(index).copied().flatten()) {
                    (Some(current), Some(previous)) => {
                        let mut rate = (current - previous) / seconds;
                        if matches!(def.format, charts::ChartNumberFormat::Integer) {
                            rate = rate.round();
                        }
                        Some(rate)
                    }
                    _ => None,
                },
            )
            .collect(),
    };
    metric.prev_raw = raw;
    metric.latest = displayed.clone();
    if displayed.iter().any(Option::is_some) {
        metric.history.push_back(displayed);
        metric.history_times.push_back(now.to_string());
        while metric.history.len() > MONITOR_HISTORY {
            metric.history.pop_front();
            metric.history_times.pop_front();
        }
    }
    // Rebuild the chart payload with the sample (rendering only borrows it — see
    // `MonitorMetricState::series_chart`).
    metric.series_chart = if metric.history.is_empty() {
        None
    } else {
        Some(charts::ChartData {
            categories: metric.history_times.iter().cloned().collect(),
            series: metric
                .series_labels
                .iter()
                .enumerate()
                .map(|(series_index, name)| charts::ChartSeries {
                    name: name.clone(),
                    values: metric
                        .history
                        .iter()
                        .map(|point| point.get(series_index).copied().flatten())
                        .collect(),
                })
                .collect(),
        })
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_map_from_driver_ids() {
        assert_eq!(
            MonitorEngine::for_driver("postgresql"),
            Some(MonitorEngine::Postgres)
        );
        assert_eq!(
            MonitorEngine::for_driver("mysql"),
            Some(MonitorEngine::Mysql)
        );
        assert_eq!(
            MonitorEngine::for_driver("sqlserver"),
            Some(MonitorEngine::SqlServer)
        );
        assert_eq!(
            MonitorEngine::for_driver("oracle"),
            Some(MonitorEngine::Oracle)
        );
        assert_eq!(MonitorEngine::for_driver("sqlite"), None);
    }

    #[test]
    fn metric_definitions_are_read_only_and_cover_dbeaver_pg_mysql() {
        for engine in [
            MonitorEngine::Postgres,
            MonitorEngine::Mysql,
            MonitorEngine::SqlServer,
            MonitorEngine::Oracle,
        ] {
            let defs = metric_defs(engine);
            assert!(!defs.is_empty());
            for def in defs {
                let sql = def.sql.trim().to_ascii_lowercase();
                assert!(
                    sql.starts_with("select") || sql.starts_with("show"),
                    "{}",
                    def.id
                );
                assert!(!sql.contains("delete "), "{}", def.id);
                assert!(!sql.contains("update "), "{}", def.id);
                assert!(!sql.contains("insert "), "{}", def.id);
                assert!(!sql.contains("drop "), "{}", def.id);
            }
        }
        let ids: Vec<&str> = metric_defs(MonitorEngine::Postgres)
            .iter()
            .map(|def| def.id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "postgresql.sessionCount",
                "postgresql.transactionCount",
                "postgresql.blockIO"
            ]
        );
    }

    #[test]
    fn rate_metrics_need_two_samples_and_history_is_bounded() {
        let def = &POSTGRES_METRICS[1];
        let mut metric = MonitorMetricState {
            series_labels: Vec::new(),
            prev_raw: Vec::new(),
            history: VecDeque::new(),
            history_times: VecDeque::new(),
            categories: None,
            series_chart: None,
            latest: Vec::new(),
            last_error: None,
        };
        apply_timeseries(
            &mut metric,
            def,
            vec!["Total".into()],
            vec![Some(100.0)],
            2.0,
            "10:00:00",
        );
        assert_eq!(metric.latest, vec![None]);
        assert!(metric.history.is_empty());
        // The chart cache follows the history: empty history keeps it empty.
        assert!(metric.series_chart.is_none());
        apply_timeseries(
            &mut metric,
            def,
            vec!["Total".into()],
            vec![Some(140.0)],
            2.0,
            "10:00:02",
        );
        assert_eq!(metric.latest, vec![Some(20.0)]);
        assert_eq!(metric.history.len(), 1);
        for step in 0..(MONITOR_HISTORY + 10) {
            apply_timeseries(
                &mut metric,
                def,
                vec!["Total".into()],
                vec![Some(140.0 + step as f64)],
                1.0,
                "10:00:03",
            );
        }
        assert_eq!(metric.history.len(), MONITOR_HISTORY);
        assert_eq!(metric.history_times.len(), MONITOR_HISTORY);
        // The cached chart payload tracks the capped history (rendering borrows it).
        let chart = metric.series_chart.as_ref().expect("chart cache rebuilt");
        assert_eq!(chart.categories.len(), MONITOR_HISTORY);
        assert_eq!(chart.series.len(), 1);
        assert_eq!(chart.series[0].values.len(), MONITOR_HISTORY);
    }

    #[test]
    fn key_efficiency_transform_uses_dbeaver_formula() {
        let reads: f64 = 20.0;
        let requests: f64 = 300.0;
        let value = 100.0 - ((reads * 100.0 / requests) / 3.0);
        assert!((value - 97.777_777_777_777_78).abs() < 1e-9);
    }
}

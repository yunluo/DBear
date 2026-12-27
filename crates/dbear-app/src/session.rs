use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use dbear_core::{
    CellValue, ColumnInfo, Connection, ConnectionProfile, DriverDialect, FilterCondition,
    FilterConjunction, FilterExpression, FilterNode, FilterOperator, OutputSeverity, QueryResult,
    RoutineDetails, RoutineInfo, RoutineKind, SortColumn, TableInfo, TableStatus, ViewDetails,
};
use gpui::ScrollHandle;

#[derive(Clone, Default)]
pub enum Loadable<T> {
    #[default]
    Idle,
    Loading,
    Loaded(T),
    Failed(String),
}

/// A connection's live state. There is no "failed" state: a failed attempt closes the node again
/// (its error is reported by the connect flow), so the tree shows closed, connecting or connected.
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected(Arc<dyn Connection>),
}

pub struct ConnectionNode {
    pub profile: ConnectionProfile,
    pub password: Option<String>,
    pub password_saved: bool,
    pub status: ConnectionStatus,
    /// Bumped by every connect attempt, so a late result from a superseded attempt (closed or
    /// reconnected meanwhile, possibly after the connection list shifted) is ignored.
    pub connect_attempt: u64,
    pub databases: Loadable<Vec<DatabaseNode>>,
    pub expanded: bool,
}

pub struct DatabaseNode {
    pub name: String,
    /// Shared so per-frame readers (the object list, snapshots) clone an `Arc` instead of deep
    /// copying thousands of table descriptors.
    pub tables: Loadable<Arc<Vec<TableInfo>>>,
    /// The database's `SHOW TABLE STATUS`-style table overviews, for the Tables 详细列表.
    pub table_statuses: Loadable<Arc<Vec<(String, TableStatus)>>>,
    /// The database's stored routines (functions and procedures), loaded lazily when the Functions
    /// tab or the connection tree's Functions category needs them.
    pub routines: Loadable<Arc<Vec<RoutineInfo>>>,
    /// The database's sequences (`schema.name`), loaded lazily when the connection tree's 序列
    /// category first expands (PostgreSQL only).
    pub sequences: Loadable<Vec<String>>,
    pub opened: bool,
    pub expanded: bool,
    pub categories: CategoryExpansion,
    /// Per-schema category expansion (schema-qualified engines like PostgreSQL and SQL Server):
    /// every schema keeps its own 表/视图/函数 branches, so expanding the tables of one schema
    /// does not expand the other schema's list as well.
    pub schema_categories: BTreeMap<String, CategoryExpansion>,
    /// The schemas the connection tree has expanded (SQL Server). Empty for schema-less
    /// engines, where the tree renders the database's categories directly.
    pub expanded_schemas: BTreeSet<String>,
    /// The schemas the user has opened (SQL Server): their tree icon is highlighted and their
    /// objects are shown in the content pane. Empty for schema-less engines.
    pub opened_schemas: BTreeSet<String>,
    /// The database's schemas, loaded when it is opened so a freshly created (still empty) schema
    /// is visible in the tree. `None` for schema-less engines.
    pub schemas: Option<Loadable<Vec<String>>>,
    /// The next object page's cursor for a key-value engine, when one is left over.
    pub object_cursor: Option<String>,
    /// The namespace filter (`user:*`) applied to the object list, if any.
    pub object_pattern: Option<String>,
    /// The key-value namespaces (key prefixes) of this database, with their key counts.
    pub namespaces: Loadable<Vec<dbear_core::ObjectNamespace>>,
    /// Per-table tree state (DBeaver-style column leaves under each table row), keyed by the
    /// engine's (schema-qualified) table name. Loaded lazily on the tree row's first expand.
    pub table_details: BTreeMap<String, TableTreeDetails>,
}

/// A table node's expansion state in the connection tree: whether its branch is open and, once
/// first expanded, the loaded column list plus the DBeaver-style folder state.
pub struct TableTreeDetails {
    pub expanded: bool,
    pub columns: Option<Loadable<Vec<ColumnInfo>>>,
    /// DBeaver-style folders under the table row (列/约束/外键/索引/触发器/分区): which are
    /// open, plus the table's full metadata, loaded on the first metadata folder expand.
    pub folders: TableFolderState,
}

/// Per-table folder state behind the DBeaver-style navigator branches.
#[derive(Default)]
pub struct TableFolderState {
    /// Open folder ids (`columns`, `constraints`, `foreign_keys`, `indexes`, `triggers`,
    /// `partitions`).
    pub open: BTreeSet<String>,
    /// The table's full metadata (`table_schema`), loaded once any metadata folder is first
    /// opened; the columns folder caches into [`TableTreeDetails::columns`] instead.
    pub schema: Option<Loadable<dbear_core::TableSchema>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Tables,
    Views,
    MaterializedViews,
    Sequences,
    Functions,
    Queries,
    Backups,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Tables,
        Category::Views,
        Category::MaterializedViews,
        Category::Sequences,
        Category::Functions,
        Category::Queries,
        Category::Backups,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Tables => "common.tables",
            Category::Views => "common.views",
            Category::MaterializedViews => "common.materialized_views",
            Category::Sequences => "common.sequences",
            Category::Functions => "common.functions",
            Category::Queries => "common.queries",
            Category::Backups => "common.backups",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Category::Tables => "t",
            Category::Views => "v",
            Category::MaterializedViews => "mv",
            Category::Sequences => "sq",
            Category::Functions => "f",
            Category::Queries => "q",
            Category::Backups => "b",
        }
    }

    pub fn icon_path(self) -> &'static str {
        match self {
            Category::Tables => "icons/tables.svg",
            Category::Views | Category::MaterializedViews => "icons/views.svg",
            Category::Sequences => "icons/queries.svg",
            Category::Functions => "icons/functions.svg",
            Category::Queries => "icons/queries.svg",
            Category::Backups => "icons/backups.svg",
        }
    }

    /// The DBeaver folder mark for the categories that map onto the DBeaver navigator's
    /// object folders; `None` keeps the app's monochrome glyph (app-level branches like
    /// Queries/Backups that DBeaver files under projects instead).
    pub fn dbeaver_icon_path(self) -> Option<&'static str> {
        match self {
            Category::Tables => Some("icons/dbeaver/folder_table.svg"),
            Category::Views | Category::MaterializedViews => Some("icons/dbeaver/folder_view.svg"),
            Category::Sequences => Some("icons/dbeaver/sequence.svg"),
            Category::Functions => Some("icons/dbeaver/folder.svg"),
            Category::Queries | Category::Backups => None,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct CategoryExpansion {
    pub tables: bool,
    pub views: bool,
    pub materialized_views: bool,
    pub sequences: bool,
    pub functions: bool,
    pub queries: bool,
    pub backups: bool,
}

impl CategoryExpansion {
    pub fn get(&self, category: Category) -> bool {
        match category {
            Category::Tables => self.tables,
            Category::Views => self.views,
            Category::MaterializedViews => self.materialized_views,
            Category::Sequences => self.sequences,
            Category::Functions => self.functions,
            Category::Queries => self.queries,
            Category::Backups => self.backups,
        }
    }

    pub fn toggle(&mut self, category: Category) {
        let slot = match category {
            Category::Tables => &mut self.tables,
            Category::Views => &mut self.views,
            Category::MaterializedViews => &mut self.materialized_views,
            Category::Sequences => &mut self.sequences,
            Category::Functions => &mut self.functions,
            Category::Queries => &mut self.queries,
            Category::Backups => &mut self.backups,
        };
        *slot = !*slot;
    }
}

/// One rectangular block of cells (a drag/shift selection).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellRange {
    pub anchor: (usize, usize),
    pub cursor: (usize, usize),
}

impl CellRange {
    pub fn new(row: usize, col: usize) -> Self {
        Self {
            anchor: (row, col),
            cursor: (row, col),
        }
    }

    pub fn rows(&self) -> (usize, usize) {
        (
            self.anchor.0.min(self.cursor.0),
            self.anchor.0.max(self.cursor.0),
        )
    }

    pub fn cols(&self) -> (usize, usize) {
        (
            self.anchor.1.min(self.cursor.1),
            self.anchor.1.max(self.cursor.1),
        )
    }

    pub fn contains(&self, row: usize, col: usize) -> bool {
        let (start_row, end_row) = self.rows();
        let (start_col, end_col) = self.cols();
        row >= start_row && row <= end_row && col >= start_col && col <= end_col
    }
}

/// An Excel-like selection: one or more rectangular ranges. `active` indexes the range that a
/// shift-click or drag extends, and whose `cursor` is the "current" cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellSelection {
    pub ranges: Vec<CellRange>,
    pub active: usize,
}

impl CellSelection {
    pub fn new(row: usize, col: usize) -> Self {
        Self {
            ranges: vec![CellRange::new(row, col)],
            active: 0,
        }
    }

    pub fn single(anchor: (usize, usize), cursor: (usize, usize)) -> Self {
        Self {
            ranges: vec![CellRange { anchor, cursor }],
            active: 0,
        }
    }

    /// The range that shift/drag extends.
    pub fn active(&self) -> &CellRange {
        &self.ranges[self.active.min(self.ranges.len().saturating_sub(1))]
    }

    pub fn active_cursor(&self) -> (usize, usize) {
        self.active().cursor
    }

    /// Whether the selection covers exactly one cell. The wheel walks the cursor while it does,
    /// and scrolls the viewport (keeping the selection intact) once more than one cell is selected.
    pub fn is_single_cell(&self) -> bool {
        self.ranges.len() == 1 && {
            let range = &self.ranges[0];
            range.anchor == range.cursor
        }
    }

    pub fn contains(&self, row: usize, col: usize) -> bool {
        self.ranges.iter().any(|range| range.contains(row, col))
    }

    /// Overall bounding rows across every range (used for status/headers).
    pub fn rows(&self) -> (usize, usize) {
        self.ranges
            .iter()
            .fold((usize::MAX, 0), |(min, max), range| {
                let (start, end) = range.rows();
                (min.min(start), max.max(end))
            })
    }

    /// Overall bounding columns across every range.
    pub fn cols(&self) -> (usize, usize) {
        self.ranges
            .iter()
            .fold((usize::MAX, 0), |(min, max), range| {
                let (start, end) = range.cols();
                (min.min(start), max.max(end))
            })
    }

    /// Remove `span` from every range, splitting a range the span cuts through into the pieces
    /// around it. Returns whether any cell was actually removed. Ctrl+click uses this so a click
    /// inside 全选's single big range deselects just the clicked cell (like Excel) instead of
    /// dropping the whole selection.
    pub fn subtract(&mut self, span: CellRange) -> bool {
        let (span_start_row, span_end_row) = span.rows();
        let (span_start_col, span_end_col) = span.cols();
        let mut pieces = Vec::new();
        let mut changed = false;
        for range in &self.ranges {
            let (start_row, end_row) = range.rows();
            let (start_col, end_col) = range.cols();
            let hit_start_row = start_row.max(span_start_row);
            let hit_end_row = end_row.min(span_end_row);
            let hit_start_col = start_col.max(span_start_col);
            let hit_end_col = end_col.min(span_end_col);
            if hit_start_row > hit_end_row || hit_start_col > hit_end_col {
                pieces.push(*range);
                continue;
            }
            changed = true;
            if start_row < hit_start_row {
                pieces.push(CellRange {
                    anchor: (start_row, start_col),
                    cursor: (hit_start_row - 1, end_col),
                });
            }
            if hit_end_row < end_row {
                pieces.push(CellRange {
                    anchor: (hit_end_row + 1, start_col),
                    cursor: (end_row, end_col),
                });
            }
            if start_col < hit_start_col {
                pieces.push(CellRange {
                    anchor: (hit_start_row, start_col),
                    cursor: (hit_end_row, hit_start_col - 1),
                });
            }
            if hit_end_col < end_col {
                pieces.push(CellRange {
                    anchor: (hit_start_row, hit_end_col + 1),
                    cursor: (hit_end_row, end_col),
                });
            }
        }
        if changed {
            self.ranges = pieces;
            if self.ranges.is_empty() {
                self.active = 0;
            } else {
                self.active = self.active.min(self.ranges.len() - 1);
            }
        }
        changed
    }

    /// Every selected cell, de-duplicated across ranges. A set keeps this linear even when
    /// 全选 covers tens of thousands of cells.
    pub fn cells(&self) -> Vec<(usize, usize)> {
        let mut seen = HashSet::new();
        let mut cells = Vec::new();
        for range in &self.ranges {
            let (start_row, end_row) = range.rows();
            let (start_col, end_col) = range.cols();
            for row in start_row..=end_row {
                for col in start_col..=end_col {
                    if seen.insert((row, col)) {
                        cells.push((row, col));
                    }
                }
            }
        }
        cells
    }

    /// The distinct row indices touched by any range, sorted ascending.
    pub fn row_indices(&self) -> Vec<usize> {
        let mut rows = std::collections::BTreeSet::new();
        for range in &self.ranges {
            let (start, end) = range.rows();
            for row in start..=end {
                rows.insert(row);
            }
        }
        rows.into_iter().collect()
    }

    /// The distinct column indices touched by any range, sorted ascending.
    pub fn col_indices(&self) -> Vec<usize> {
        let mut cols = std::collections::BTreeSet::new();
        for range in &self.ranges {
            let (start, end) = range.cols();
            for col in start..=end {
                cols.insert(col);
            }
        }
        cols.into_iter().collect()
    }

    /// The number of distinct row indices covered by any range, without materializing them.
    pub fn distinct_row_count(&self) -> usize {
        distinct_interval_count(self.ranges.iter().map(|range| range.rows()))
    }

    /// The number of distinct column indices covered by any range, without materializing them.
    pub fn distinct_col_count(&self) -> usize {
        distinct_interval_count(self.ranges.iter().map(|range| range.cols()))
    }
}

/// Count the integer indices covered by closed `(start, end)` intervals, merging overlaps so
/// callers never build a per-index set for a whole-grid selection.
fn distinct_interval_count<I>(intervals: I) -> usize
where
    I: Iterator<Item = (usize, usize)>,
{
    let mut sorted: Vec<(usize, usize)> = intervals.collect();
    sorted.sort_unstable();
    let mut count = 0usize;
    let mut current: Option<(usize, usize)> = None;
    for (start, end) in sorted {
        match current {
            Some((run_start, run_end)) if start <= run_end.saturating_add(1) => {
                current = Some((run_start, run_end.max(end)));
            }
            Some((run_start, run_end)) => {
                count += run_end - run_start + 1;
                current = Some((start, end));
            }
            None => current = Some((start, end)),
        }
    }
    if let Some((start, end)) = current {
        count += end - start + 1;
    }
    count
}

/// Which sub-tab of a routine editor is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RoutineTab {
    /// The editable `CREATE ...` statement.
    Definition,
    /// Read-only metadata.
    Info,
    /// The SQL the Save button runs.
    Sql,
}

impl RoutineTab {
    /// Every sub-tab, in the order the editor presents them.
    pub const ALL: [RoutineTab; 3] = [RoutineTab::Definition, RoutineTab::Info, RoutineTab::Sql];

    /// The i18n key for the sub-tab's label.
    pub fn label_key(self) -> &'static str {
        match self {
            RoutineTab::Definition => "routine.tab.definition",
            RoutineTab::Info => "routine.tab.info",
            RoutineTab::Sql => "routine.tab.sql",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            RoutineTab::Definition => "routine-tab-definition",
            RoutineTab::Info => "routine-tab-info",
            RoutineTab::Sql => "routine-tab-sql",
        }
    }
}

/// The routine-editor state carried by a [`QueryTab`] whose `routine` is set. A routine editor
/// reuses the SQL editor (and its tab) but adds the routine's identity, metadata and the
/// 定义/信息/SQL 预览 sub-tabs.
pub struct RoutineTabState {
    pub kind: RoutineKind,
    /// The routine's current name (the name Save will create).
    pub name: String,
    /// The routine's name in the database, `None` until a new routine is saved.
    pub original_name: Option<String>,
    pub original_kind: Option<RoutineKind>,
    /// The routine's full loaded state (metadata + session settings), for the 信息 tab.
    pub details: Option<RoutineDetails>,
    pub tab: RoutineTab,
    /// Whether the definition editor wraps long lines.
    pub word_wrap: bool,
    /// Whether the find bar is showing.
    pub find_open: bool,
    pub find_query: String,
    /// A save is in flight.
    pub saving: bool,
}

impl RoutineTabState {
    pub fn new(kind: RoutineKind, name: String) -> Self {
        Self {
            kind,
            name,
            original_name: None,
            original_kind: None,
            details: None,
            tab: RoutineTab::Definition,
            word_wrap: true,
            find_open: false,
            find_query: String::new(),
            saving: false,
        }
    }
}

/// Which sub-tab of a view designer is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewTab {
    /// The editable `CREATE ... VIEW` statement.
    Definition,
    /// Read-only creation settings and metadata.
    Advanced,
    /// The SQL the Save button runs.
    Sql,
}

impl ViewTab {
    /// Every sub-tab, in the order the designer presents them.
    pub const ALL: [ViewTab; 3] = [ViewTab::Definition, ViewTab::Advanced, ViewTab::Sql];

    /// The i18n key for the sub-tab's label.
    pub fn label_key(self) -> &'static str {
        match self {
            ViewTab::Definition => "view.tab.definition",
            ViewTab::Advanced => "view.tab.advanced",
            ViewTab::Sql => "view.tab.sql",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            ViewTab::Definition => "view-tab-definition",
            ViewTab::Advanced => "view-tab-advanced",
            ViewTab::Sql => "view-tab-sql",
        }
    }
}

/// Which sub-tab of the view designer's bottom explain panel is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewExplainTab {
    /// The executed `EXPLAIN` statement and its status.
    Info,
    /// The `EXPLAIN` result table.
    Result,
}

impl ViewExplainTab {
    /// The i18n key for the sub-tab's label.
    pub fn label_key(self) -> &'static str {
        match self {
            ViewExplainTab::Info => "view.explain.tab.info",
            ViewExplainTab::Result => "view.explain.tab.result",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            ViewExplainTab::Info => "view-explain-tab-info",
            ViewExplainTab::Result => "view-explain-tab-result",
        }
    }
}

/// The view-designer state carried by a [`QueryTab`] whose `view` is set. A view designer reuses
/// the SQL editor (and its tab) but adds the view's identity, metadata and the
/// 定义/高级/SQL 预览 sub-tabs.
#[derive(Clone)]
pub struct ViewTabState {
    /// The view's current name (the name Save will create).
    pub name: String,
    /// The view's name in the database, `None` until a new view is saved.
    pub original_name: Option<String>,
    /// The view's full loaded state (metadata + definition), for the 高级 tab.
    pub details: Option<ViewDetails>,
    pub tab: ViewTab,
    /// A save is in flight.
    pub saving: bool,

    /// Whether the bottom 信息/解释 panel is showing.
    pub explain_open: bool,
    /// Which bottom panel sub-tab is active.
    pub explain_tab: ViewExplainTab,
    /// The `EXPLAIN` statement that was run (shown on the 信息 tab).
    pub explain_sql: String,
    /// An explain run is in flight.
    pub explain_running: bool,
    pub explain_elapsed: Option<std::time::Duration>,
    pub explain_error: Option<String>,
    /// The id of the grid in `AppView::grids` showing the explain plan, if any.
    pub explain_grid_id: Option<u64>,
}

impl ViewTabState {
    pub fn new(name: String) -> Self {
        Self {
            name,
            original_name: None,
            details: None,
            tab: ViewTab::Definition,
            saving: false,
            explain_open: false,
            explain_tab: ViewExplainTab::Info,
            explain_sql: String::new(),
            explain_running: false,
            explain_elapsed: None,
            explain_error: None,
            explain_grid_id: None,
        }
    }
}

/// The query result panel's tab strip (统计 when applicable plus one 结果 tag per result set): its
/// horizontal scroll, and whether the last layout found more tabs than fit. When they do not fit,
/// the strip shows ◀ / ▶ paging buttons (see `AppView::render_query_result_tabs`), like the main
/// tab bar.
#[derive(Default)]
pub struct QueryResultTabs {
    pub scroll: ScrollHandle,
    /// Written by the strip's measurement canvas after each layout and read on the next render.
    pub overflow: Rc<Cell<bool>>,
}

/// The 图表 view of a query tab's active result grid. It overlays the grid while `open` is set;
/// `chart_type` stores `bar` / `line` / `pie`; `x_column` is a source-column index into the grid's
/// `all_columns` (`None` = automatic: first column, or row ordinals for all-numeric results).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryChartState {
    pub open: bool,
    pub chart_type: String,
    pub x_column: Option<usize>,
}

impl Default for QueryChartState {
    fn default() -> Self {
        Self {
            open: false,
            chart_type: "bar".to_string(),
            x_column: None,
        }
    }
}

/// One line of the 输出 panel: a `DBCOutputWriter#println` call
/// (`SQLEditorOutputViewer.OutputRecord`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRecord {
    /// `None` when the engine reports its output without a severity (Oracle `DBMS_OUTPUT`,
    /// SQL Server messages).
    pub severity: Option<OutputSeverity>,
    pub line: String,
}

/// The 输出 panel of a query tab (`SQLEditorOutputViewer`): the server output of the statements
/// run so far, the text filter and which severities are hidden.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputPanelState {
    /// Every message received, in arrival order, the oldest dropped past [`OUTPUT_MAX_RECORDS`]
    /// (DBeaver's console trims its output past a water mark).
    pub records: Vec<OutputRecord>,
    /// The filter text: only lines containing it are listed (`filterText`).
    pub filter: String,
    /// The severities the user unchecked in the filter (`severities` holds the checked ones in
    /// DBeaver); a line with one of them is not listed. A line without a severity is always listed.
    pub hidden_severities: BTreeSet<OutputSeverity>,
    /// Whether the severity checkboxes are showing (DBeaver's filter drop-down menu).
    pub severity_filter_open: bool,
    /// Messages arrived while the panel was not showing (`isHasNewOutput`); the toolbar's 输出
    /// button stays alerted until the panel is opened.
    pub unread: bool,
}

/// The most lines one 输出 panel keeps.
pub const OUTPUT_MAX_RECORDS: usize = 10_000;

/// DBeaver SQL editor side panels (`SQLEditor.showOutputPanel` / `showExecutionLogPanel` /
/// `showVariablesPanel` / outline view). They open as tabs beside the editor, toggled from the
/// bottom of the editor's vertical toolbar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SqlExtraPanel {
    /// 输出: database server output log (`SQLEditorOutputViewer`).
    Output,
    /// 执行日志: SQL execution log (`SQLLogPanel` / `QueryLogViewer`).
    ExecutionLog,
    /// 变量: active SQL variables (`SQLVariablesPanel`).
    Variables,
    /// 大纲: script outline (`SQLEditorOutlinePage`).
    Outline,
}

impl SqlExtraPanel {
    /// Every panel in DBeaver's toolbar order (Output, Execution Log, Variables, Outline).
    pub const ALL: [SqlExtraPanel; 4] = [
        SqlExtraPanel::Output,
        SqlExtraPanel::ExecutionLog,
        SqlExtraPanel::Variables,
        SqlExtraPanel::Outline,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            SqlExtraPanel::Output => "query.panel.output",
            SqlExtraPanel::ExecutionLog => "query.panel.execution_log",
            SqlExtraPanel::Variables => "query.panel.variables",
            SqlExtraPanel::Outline => "query.panel.outline",
        }
    }

    pub fn tooltip_key(self) -> &'static str {
        match self {
            SqlExtraPanel::Output => "query.panel.output_tip",
            SqlExtraPanel::ExecutionLog => "query.panel.execution_log_tip",
            SqlExtraPanel::Variables => "query.panel.variables_tip",
            SqlExtraPanel::Outline => "query.panel.outline_tip",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SqlExtraPanel::Output => "icons/page_output.svg",
            SqlExtraPanel::ExecutionLog => "icons/page_error.svg",
            SqlExtraPanel::Variables => "icons/variable.svg",
            SqlExtraPanel::Outline => "icons/toggle_outline.svg",
        }
    }

    /// The toolbar command that toggles this panel (DBeaver `show.output` / `show.log` /
    /// `show.variables` / `show.outline`).
    pub fn command_id(self) -> &'static str {
        match self {
            SqlExtraPanel::Output => "query.show_output",
            SqlExtraPanel::ExecutionLog => "query.show_execution_log",
            SqlExtraPanel::Variables => "query.show_variables",
            SqlExtraPanel::Outline => "query.show_outline",
        }
    }
}

/// One connection of a group query run. Every target owns a result page in the bottom panel, so a
/// failed connection (or a missing password) has somewhere to report itself instead of aborting
/// the whole run.
pub struct BatchTarget {
    /// The current index into `AppView::connections`, resolved when the run started.
    pub connection_index: Option<usize>,
    pub name: String,
    pub state: BatchTargetState,
    pub elapsed: Option<std::time::Duration>,
    /// A connection-level failure (driver missing, connection failed, password required).
    pub error: Option<String>,
    /// One entry per executed statement's result set, or its failure.
    pub results: Vec<BatchResult>,
    /// Which entry of `results` this connection's page shows.
    pub active_result: usize,
    /// Statements skipped because of the single-run statement limit.
    pub skipped: usize,
}

/// One executed statement in the history (DBeaver's Query Manager log): when it ran, on which
/// connection, what it was, how long it took and what it returned.
#[derive(Clone, Debug)]
pub struct QueryHistoryEntry {
    /// When the statement finished.
    pub at: std::time::SystemTime,
    /// The connection the statement ran on, empty when it had none.
    pub connection: String,
    /// The statement as sent.
    pub statement: String,
    /// How long it took.
    pub elapsed: std::time::Duration,
    /// The rows it returned, zero for a statement without a result set.
    pub rows: usize,
    /// Its error message, when it failed.
    pub error: Option<String>,
}

/// The state of one connection in a group query run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BatchTargetState {
    Pending,
    Connecting,
    Running,
    Done,
    Failed,
    NeedsPassword,
    Stopped,
}

/// One statement outcome inside a [`BatchTarget`]'s result page.
pub struct BatchResult {
    pub statement: String,
    pub elapsed: std::time::Duration,
    pub error: Option<String>,
    pub grid_id: Option<u64>,
    pub has_result_set: bool,
    pub row_count: usize,
    pub rows_affected: u64,
}

impl BatchTarget {
    pub fn pending(connection_index: Option<usize>, name: String) -> Self {
        Self {
            connection_index,
            name,
            state: BatchTargetState::Pending,
            elapsed: None,
            error: None,
            results: Vec::new(),
            active_result: 0,
            skipped: 0,
        }
    }

    /// The grid of the statement selected in this connection's page.
    pub fn active_grid_id(&self) -> Option<u64> {
        self.results
            .get(self.active_result)
            .and_then(|result| result.grid_id)
    }

    /// Whether this connection's page should show an error: the connection failed, or one of its
    /// statements did ("查询失败的在标签页内展示").
    pub fn has_error(&self) -> bool {
        matches!(
            self.state,
            BatchTargetState::Failed | BatchTargetState::NeedsPassword
        ) || self.results.iter().any(|result| result.error.is_some())
    }
}

/// A query tab that runs the same SQL on every connection of a connection-tree group, one result
/// page per connection. The group is re-resolved on every run, so members added or removed after
/// the tab was opened take effect immediately.
pub struct BatchQuery {
    pub group_id: u64,
    pub group_name: String,
    pub targets: Vec<BatchTarget>,
}

impl BatchQuery {
    /// Every grid created by the last run, for cleanup.
    pub fn grid_ids(&self) -> Vec<u64> {
        self.targets
            .iter()
            .flat_map(|target| target.results.iter().filter_map(|result| result.grid_id))
            .collect()
    }

    pub fn has_result_grid(&self) -> bool {
        self.targets
            .iter()
            .any(|target| target.results.iter().any(|result| result.grid_id.is_some()))
    }

    /// The grid for a result-panel page (`1` is the first connection; `0` is 信息).
    pub fn grid_for_page(&self, page: usize) -> Option<u64> {
        if page == 0 {
            return None;
        }
        self.targets.get(page - 1)?.active_grid_id()
    }
}

/// The manual-commit transaction of a query tab: one pinned session (`ScriptSessionGuard`)
/// whose connection stays checked out — with its transaction open — until the user commits,
/// rolls back or closes the tab. During a run the guard's session is taken out temporarily and
/// handed back when the run finishes (see `AppView::tx_reattach`).
pub struct TxSession {
    pub guard: Option<crate::app::runsql::ScriptSessionGuard>,
    /// A commit/rollback is executing on the session; the toolbar's 提交/回滚 buttons stay
    /// disabled until it settles.
    pub busy: bool,
    /// Statements executed since the transaction opened (DBeaver's transaction monitor
    /// `executeCount`), and how many of them succeeded (its `updateCount`).
    pub execute_count: u32,
    pub update_count: u32,
    /// When the transaction began, for the monitor's uptime tooltip line.
    pub started: Option<std::time::Instant>,
}

/// An open SQL editor tab. `sql` is the editable document; `caret` and `anchor` are byte
/// offsets into it, so they can be matched against `TextLayout` indices directly.
pub struct QueryTab {
    pub id: u64,
    /// The saved query name, once this tab was saved to (or opened from) the saved-query list.
    pub name: Option<String>,
    /// The `.sql` file this tab is bound to, once it was saved (or opened from the list). While this
    /// is set, Save overwrites the file in place instead of asking for a name and location again.
    pub saved_path: Option<std::path::PathBuf>,
    pub connection_index: Option<usize>,
    pub database: Option<String>,
    /// The schema the editor is scoped to (SQL Server). `None` leaves unqualified objects to the
    /// engine's default schema; it filters completion and resolves unqualified table references.
    pub schema: Option<String>,
    pub sql: String,
    /// Bumped whenever `sql` is assigned. `session_signature` fingerprints the tab by this
    /// counter instead of hashing the whole document every frame (每帧全文 SQL 哈希的事件驱动替代).
    pub sql_revision: u64,
    /// The text as last saved/loaded. `sql != baseline` means there are unsaved edits, which
    /// drives the tab's dirty marker and the close confirmation.
    pub baseline: String,
    pub caret: usize,
    pub anchor: usize,
    pub selecting: bool,
    pub running: bool,
    /// Bumped on every run and on stop. A late result whose generation no longer matches the
    /// tab's is discarded, so "Stop" is not silently overwritten by the query finishing.
    pub run_generation: u64,
    /// One entry per statement the last run executed, in order. A lightweight summary (not the
    /// rows), so the 信息 tab can report each statement without duplicating the grid's data.
    pub results: Vec<QueryResultSummary>,
    /// The grid id in `AppView::grids` for each `results` entry (`None` for a statement that
    /// produced no result set).
    pub result_grids: Vec<Option<u64>>,
    /// The bottom result panel's active tab: `0` is 信息, `1..=n` is the `n`-th result set.
    pub active_result: usize,
    /// Whether the result panel fills the editor/result area (the editor is hidden until
    /// restored). Keeps the grid at full height while inspecting a wide result set.
    pub result_maximized: bool,
    /// DBeaver's toggle result panel: when true the results area is hidden and the editor owns
    /// the whole page (`SQLEditor.toggleResultPanel`).
    pub result_hidden: bool,
    /// The result tab strip's scroll state (it pages with ◀ / ▶ when the tabs do not fit).
    pub result_tabs: QueryResultTabs,
    /// The active result grid's 图表 view (toggled from the result tab strip).
    pub chart: QueryChartState,
    /// The 输出 side panel's server output log.
    pub output: OutputPanelState,
    /// DBeaver SQL editor side panels currently open beside the editor, in tab order.
    pub extra_panels: Vec<SqlExtraPanel>,
    /// Which of [`QueryTab::extra_panels`] is selected (`None` while no panel is open).
    pub active_extra_panel: Option<SqlExtraPanel>,
    /// When the last query run started, for the Execution Log's Time column.
    pub last_run_at: Option<std::time::SystemTime>,
    /// The last run's error, if it failed.
    pub result_error: Option<String>,
    /// The script that was run, shown on the 信息 tab.
    pub last_sql: String,
    /// How long the last run took, shown on the 信息 tab and the toolbar.
    pub last_elapsed: Option<std::time::Duration>,
    /// When the running query started, for the toolbar's live timer.
    pub run_started: Option<std::time::Instant>,
    /// The text before and after the last 美化SQL, so formatting again with the formatted text
    /// untouched restores the original.
    pub format_undo: Option<(String, String)>,
    /// Statements the last run skipped because of the statement limit (the 信息 tab says so).
    pub skipped_statements: usize,
    /// Set by Stop: the running script runs no further statement.
    pub run_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The id of the grid in `AppView::grids` that shows this tab's active result set, if any.
    pub grid_id: Option<u64>,
    /// `Some` when this tab edits a stored routine instead of a free-form query.
    pub routine: Option<RoutineTabState>,
    /// `Some` when this tab designs a database view instead of a free-form query.
    pub view: Option<ViewTabState>,
    /// `Some` when this tab runs on every connection of a connection-tree group (one result page
    /// per connection) instead of on a single connection.
    pub batch: Option<BatchQuery>,
    /// Manual-commit mode (DBeaver's 手动提交): runs execute inside one transaction that the
    /// user commits or rolls back from the toolbar. Only reachable on engines advertising
    /// `DriverCapability::Transactions`.
    pub tx_manual: bool,
    /// Values last bound to this script's `:name` / `${name}` parameters (DBeaver remembers
    /// them per script): they prefill the next Bind-parameters dialog.
    pub param_values: BTreeMap<String, String>,
    /// The open manual-commit transaction (`None` while none is running or the tab is in
    /// auto-commit mode).
    pub tx: Option<TxSession>,
}

impl QueryTab {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            name: None,
            saved_path: None,
            connection_index: None,
            database: None,
            schema: None,
            sql: String::new(),
            sql_revision: 0,
            baseline: String::new(),
            caret: 0,
            anchor: 0,
            selecting: false,
            running: false,
            run_generation: 0,
            results: Vec::new(),
            result_grids: Vec::new(),
            active_result: 0,
            result_maximized: false,
            result_hidden: false,
            result_tabs: QueryResultTabs::default(),
            chart: QueryChartState::default(),
            output: OutputPanelState::default(),
            extra_panels: Vec::new(),
            active_extra_panel: None,
            last_run_at: None,
            result_error: None,
            last_sql: String::new(),
            last_elapsed: None,
            run_started: None,
            run_cancel: None,
            skipped_statements: 0,
            format_undo: None,
            grid_id: None,
            routine: None,
            view: None,
            batch: None,
            tx_manual: false,
            tx: None,
            param_values: BTreeMap::new(),
        }
    }

    /// The byte range of the current selection, normalised to `start..end`.
    pub fn selection(&self) -> (usize, usize) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }

    /// Whether this tab has edits that have not been saved (or that were never persisted).
    pub fn is_dirty(&self) -> bool {
        self.sql != self.baseline
    }

    /// Every grid this tab created: a single-connection query's result sets, or every connection
    /// page of a group query.
    pub fn all_grid_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.result_grids.iter().flatten().copied().collect();
        if let Some(batch) = &self.batch {
            for id in batch.grid_ids() {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if let Some(id) = self.grid_id
            && !ids.contains(&id)
        {
            ids.push(id);
        }
        ids
    }

    /// Whether the bottom result panel has any grid to export.
    pub fn has_result_grid(&self) -> bool {
        self.result_grids.iter().any(|grid| grid.is_some())
            || self
                .batch
                .as_ref()
                .is_some_and(|batch| batch.has_result_grid())
    }
}

/// A result set from a query run, with the editability and target table resolved from the
/// statement it came from. Built on the async side (where the catalog lookup happens) and handed to
/// `AppView::apply_query_results` to create one grid per entry.
pub struct QueryResultPlan {
    pub result: QueryResult,
    pub editable: bool,
    /// The database the grid's edits should target (the statement's schema, else the query's).
    pub database: String,
    /// The single table inferred from the statement, empty when it is not editable.
    pub table: String,
}

/// A cheap snapshot of one executed statement, enough for the 信息 tab. Kept separate from
/// [`QueryResult`] so the rows are not held twice (the grid owns them).
#[derive(Clone)]
pub struct QueryResultSummary {
    /// The statement this entry reports on, as sent.
    pub statement: String,
    /// How long that statement took.
    pub elapsed: std::time::Duration,
    /// The statement's error, when it failed (then there is no result set).
    pub error: Option<String>,
    pub has_result_set: bool,
    pub row_count: usize,
    pub rows_affected: u64,
    /// The entry came from an `EXPLAIN` run, so its result tab is titled 执行计划 instead of 结果.
    pub plan: bool,
}

/// One entry of a query run, built on the async side: a statement's result set (or its
/// outcome), or its error. A statement that returned several result sets yields several entries.
pub struct RunEntry {
    pub statement: String,
    pub elapsed: std::time::Duration,
    pub outcome: Result<QueryResultPlan, String>,
}

/// What a run executes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunScope {
    /// The whole editor.
    All,
    /// The selection when there is one, else the whole editor (Navicat's Run, Ctrl+R).
    SelectionOrAll,
    /// The selection when there is one, else the statement at the caret (Run Selected).
    SelectionOrStatement,
}

/// The SQL statement transformers DBeaver runs through `processSQL` for the 执行 menu commands
/// (`SQLQueryTransformerCount` / `SQLQueryTransformerExpression`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum QueryTransform {
    /// No transformation: the SQL runs as written.
    #[default]
    None,
    /// 选择行数: `SELECT COUNT(*)` over the statement.
    Count,
    /// 计算 SQL 表达式的值: `SELECT <expression>` (plus `FROM DUAL` on Oracle).
    Expression,
}

/// How a query-editor run differs from the plain 执行 SQL 语句 action (DBeaver's `processSQL`
/// flags and transformer).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct QueryRunOptions {
    /// 在新标签页中执行 SQL: keep the current result tabs and append the new result set(s).
    pub new_tab: bool,
    /// 解释执行计划: wrap the statement in the engine's `EXPLAIN`.
    pub plan: bool,
    /// The 执行 menu's SQL transformer.
    pub transform: QueryTransform,
}

/// One undo step: the touched cells and their previous pending edit value
/// (`None` means there was no pending edit for that cell).
pub type EditAction = Vec<((usize, usize), Option<Option<String>>)>;

/// One key of a grid's `ORDER BY`: which column, which direction, and whether it is currently
/// part of the ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortRule {
    pub column: String,
    pub descending: bool,
    pub enabled: bool,
}

impl SortRule {
    pub fn new(column: impl Into<String>) -> Self {
        Self {
            column: column.into(),
            descending: false,
            enabled: true,
        }
    }
}

/// A table grid's field layout: the order every field is displayed in, and which of them are
/// hidden. Applied by projecting `GridState::columns`/`column_widths` out of the table's natural
/// column order; `GridState::rows` stay in natural order, so changing the layout re-projects
/// metadata only (no refetch and no row copy).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct GridFieldLayout {
    /// Every field name in display order (fields the layout does not know are appended).
    pub order: Vec<String>,
    /// The hidden field names.
    pub hidden: BTreeSet<String>,
}

impl GridFieldLayout {
    /// The layout's display order resolved against the engine's natural `columns`: the layout's own
    /// order first (restricted to fields the table actually has), then every remaining field in
    /// table order.
    pub fn resolved_order(&self, columns: &[ColumnInfo]) -> Vec<String> {
        let mut order: Vec<String> = Vec::with_capacity(columns.len());
        for name in &self.order {
            if !order.contains(name) && columns.iter().any(|column| &column.name == name) {
                order.push(name.clone());
            }
        }
        for column in columns {
            if !order.contains(&column.name) {
                order.push(column.name.clone());
            }
        }
        order
    }

    /// Whether the layout leaves the table exactly as the engine returns it: no field hidden and no
    /// field out of place. Drives the toolbar icon's "configured" state.
    pub fn is_default(&self, columns: &[ColumnInfo]) -> bool {
        if !self.hidden.is_empty() {
            return false;
        }
        if self.order.is_empty() {
            return true;
        }
        self.order.len() == columns.len()
            && self
                .order
                .iter()
                .zip(columns)
                .all(|(name, column)| *name == column.name)
    }

    /// The display order with the frozen fields pinned to the front, in the order they were
    /// frozen, then every other field in the layout's own order. The frozen names are kept out of
    /// [`Self::order`] by the caller, so unfreezing restores each field's original position
    /// without another snapshot.
    pub fn effective_order(&self, columns: &[ColumnInfo], frozen: &[String]) -> Vec<String> {
        let order = self.resolved_order(columns);
        let mut effective: Vec<String> = Vec::with_capacity(order.len());
        for name in frozen {
            if self.hidden.contains(name) {
                continue;
            }
            if columns.iter().any(|column| &column.name == name) && !effective.contains(name) {
                effective.push(name.clone());
            }
        }
        for name in order {
            if !effective.contains(&name) {
                effective.push(name);
            }
        }
        effective
    }

    /// Like [`Self::permutation`], but with `frozen`'s visible fields pinned to the front of the
    /// display order. `frozen` is in the order the user froze them, so the first frozen field is
    /// the first column, the second the second, and so on.
    pub fn permutation_with_frozen(
        &self,
        columns: &[ColumnInfo],
        frozen: &[String],
    ) -> (Vec<usize>, usize) {
        let order = self.effective_order(columns, frozen);
        self.permutation_for_order(columns, &order)
    }

    fn permutation_for_order(
        &self,
        columns: &[ColumnInfo],
        order: &[String],
    ) -> (Vec<usize>, usize) {
        let mut visible: Vec<usize> = Vec::with_capacity(columns.len());
        let mut hidden: Vec<usize> = Vec::new();
        for name in order {
            let Some(index) = columns.iter().position(|column| &column.name == name) else {
                continue;
            };
            if self.hidden.contains(name) {
                hidden.push(index);
            } else {
                visible.push(index);
            }
        }
        if visible.is_empty() {
            return ((0..columns.len()).collect(), columns.len());
        }
        let visible_count = visible.len();
        visible.extend(hidden);
        (visible, visible_count)
    }

    /// Build the persisted layout from a display order that starts with the frozen fields. The
    /// frozen names are taken out of `display` and put back at the positions they hold in this
    /// layout, so the field order a 取消冻结 restores is the one that existed before freezing.
    pub fn with_display_order(
        &self,
        display: &[String],
        hidden: BTreeSet<String>,
        frozen: &[String],
        columns: &[ColumnInfo],
    ) -> Self {
        let previous = self.resolved_order(columns);
        let mut order: Vec<String> = display
            .iter()
            .filter(|name| !frozen.iter().any(|field| field == *name))
            .cloned()
            .collect();
        for name in frozen {
            let position = previous
                .iter()
                .position(|field| field == name)
                .unwrap_or(order.len())
                .min(order.len());
            order.insert(position, name.clone());
        }
        Self { order, hidden }
    }

    /// Show or hide one field.
    pub fn set_hidden(&mut self, name: &str, hidden: bool) {
        if hidden {
            self.hidden.insert(name.to_string());
        } else {
            self.hidden.remove(name);
        }
    }

    /// Move the field at `from` to `to` in the resolved display order.
    pub fn move_field(&mut self, order: &[String], from: usize, to: usize) {
        if from == to || from >= order.len() || to >= order.len() {
            return;
        }
        let mut next = order.to_vec();
        let name = next.remove(from);
        next.insert(to.min(next.len()), name);
        self.order = next;
    }

    /// Flip every field's visibility (反选). The inversion never hides the last visible field: when
    /// every field was shown the first one stays, so a grid can never end up with no columns.
    pub fn invert_visibility(&mut self) {
        if self.order.len() <= 1 {
            return;
        }
        let mut inverted: BTreeSet<String> = self
            .order
            .iter()
            .filter(|name| !self.hidden.contains(*name))
            .cloned()
            .collect();
        if inverted.len() >= self.order.len() {
            inverted.remove(&self.order[0]);
        }
        self.hidden = inverted;
    }

    /// Flip the visibility of `names` only: 反选 while the popup's search shows a filtered list, so
    /// only the visible rows are inverted. The rest of the layout is untouched, and the whole grid
    /// still keeps one visible field — a flip that would hide every field leaves the first matching
    /// one shown (the same rule as [`Self::invert_visibility`]).
    pub fn invert_visibility_in(&mut self, names: &BTreeSet<String>) {
        if names.is_empty() || self.order.len() <= 1 {
            return;
        }
        let mut next = self.hidden.clone();
        for name in names {
            if !next.remove(name) {
                next.insert(name.clone());
            }
        }
        // If the flip hid every field, the first matching one stays shown — the same safety rule
        // as the unfiltered inversion.
        if self.order.iter().all(|name| next.contains(name))
            && let Some(first) = self.order.iter().find(|name| names.contains(*name))
        {
            next.remove(first);
        }
        self.hidden = next;
    }
}

/// Apply `order` (the display position each element's *source* index belongs at) to `values` in
/// place, walking the permutation's cycles so no element is copied. A non-permutation is ignored,
/// which also keeps the cycle walk from looping forever.
pub fn permute_in_place<T>(values: &mut [T], order: &[usize]) {
    if values.len() != order.len() {
        return;
    }
    // The cycle walk needs where each element goes, i.e. the inverse of `order`.
    let mut dest = vec![usize::MAX; order.len()];
    for (slot, source) in order.iter().enumerate() {
        if *source >= order.len() || dest[*source] != usize::MAX {
            return;
        }
        dest[*source] = slot;
    }
    for index in 0..dest.len() {
        while dest[index] != index {
            let other = dest[index];
            values.swap(index, other);
            dest.swap(index, other);
        }
    }
}

/// The permutation to apply to the currently displayed columns (whose display order is
/// `current_order`, each entry indexing the table's natural columns) to put them into
/// `next_order`. Composing through the current positions is what lets `reproject_fields` re-order
/// `columns`/`column_widths` in place without knowing which field each entry is.
fn field_permutation(current_order: &[usize], next_order: &[usize], count: usize) -> Vec<usize> {
    let mut position = vec![0usize; count];
    for (slot, source) in current_order.iter().enumerate() {
        if *source < count {
            position[*source] = slot;
        }
    }
    next_order
        .iter()
        .map(|source| position.get(*source).copied().unwrap_or(*source))
        .collect()
}

/// The engine-agnostic state of one grid tab: the loaded page, the pending edits, and the
/// presentation state (selection, filters, sort, field layout).
pub struct GridState {
    pub id: u64,
    pub connection: Arc<dyn Connection>,
    /// The engine's SQL dialect, for the status line's shown statement (identifier quoting and
    /// paging syntax), so it reads the engine's own SQL instead of MySQL's.
    pub dialect: DriverDialect,
    pub connection_name: String,
    /// The connection profile's id, which keys the persisted field layout. Empty for a grid whose
    /// columns are not a table's (a query result), so no field layout is applied to it.
    pub connection_id: String,
    /// Whether the grid's connection is a production database (its environment label is one of
    /// the standard 生产 labels): its 保存 opens the confirmation dialog (DBeaver's
    /// `confirmDataChange` connection-type setting).
    pub production: bool,
    pub database: String,
    pub table: String,
    pub is_view: bool,
    /// The key-value object's overview (type / TTL / memory), when this grid shows a key. `None`
    /// for SQL tables and query results.
    pub key_status: Option<dbear_core::TableStatus>,
    /// Whether this grid's connection is a document store (MongoDB). The row form then offers the
    /// JSON view, which shows the selected row as one document instead of per-field editors.
    pub documents: bool,
    /// The selected row's full document, as pretty JSON (document stores only). Loaded on demand
    /// by the row form because the grid's columns are only a sample of the document's fields.
    pub document_json: Option<String>,
    /// The row key `document_json` was loaded for, so a selection change reloads it.
    pub document_key: Option<String>,
    /// Whether a document fetch is in flight.
    pub document_loading: bool,
    /// The last document fetch/save error, shown above the JSON editor.
    pub document_error: Option<String>,
    /// Unsaved JSON edits per page row (document stores). Like `edits`, they stay staged while the
    /// user moves around the page and are dropped by a reload.
    pub document_edits: BTreeMap<usize, String>,
    /// The last loaded segment index (0 for the first segment) and the segment fetch size
    /// (DBeaver's result-set fetch size / `RESULT_SET_MAX_ROWS`; the footer's 结果集提取大小 input).
    /// SQL tables load cumulative segments; key pages still page with `page_index`.
    pub page_index: u64,
    pub page_size: u64,
    /// Whether another segment may follow the loaded rows (DBeaver `dataReceiver.hasMoreData`).
    /// The grid auto-fetches it when scrolled to the last row, and 获取所有数据 drains it.
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// The displayed columns: the table's columns re-ordered by [`Self::field_layout`], with the
    /// hidden ones kept at the tail so unhiding them needs no refetch.
    pub columns: Vec<ColumnInfo>,
    /// The table's columns exactly as the engine returns them (natural order). The 字段筛选 popup
    /// lists these, and a layout change is resolved against them.
    pub all_columns: Vec<ColumnInfo>,
    /// The applied field layout (display order plus the hidden set).
    pub field_layout: GridFieldLayout,
    /// Display position -> index into [`Self::all_columns`], for the whole column list (hidden
    /// fields included).
    pub column_order: Vec<usize>,
    /// How many leading entries of [`Self::columns`] are visible; the rest are hidden fields.
    pub visible_columns: usize,
    /// The fields the user froze from the header's context menu, in the order they were frozen.
    /// They are pinned to the front of the display order (first frozen field = first column) and
    /// stay put while the other columns pan horizontally. Kept by name so a field-layout change
    /// (hide/reorder) never points them at the wrong column; [`Self::field_layout`] itself keeps
    /// the unfrozen order, so clearing this list restores every field to its original place.
    pub frozen_columns: Vec<String>,
    pub rows: Arc<Vec<Vec<CellValue>>>,
    /// Bumped whenever [`Self::rows`] changes (install, append, in-place edit or reorder). Caches
    /// keyed on the row buffer compare this counter instead of holding a clone of the `Arc`,
    /// which would force the next mutation through `Arc::make_mut` to deep-copy every loaded row.
    pub rows_version: u64,
    /// Driver-supplied row identities parallel to `rows` (e.g. Oracle `ROWID` for a table without
    /// a primary key). Empty when the driver supplies none.
    pub row_keys: Vec<Vec<(Arc<str>, Option<String>)>>,
    pub column_widths: Vec<f32>,
    /// Set once the user drags a column edge. Keeps the widths for the rest of this grid's life
    /// so paging/refreshing does not snap them back to the auto-fitted values.
    pub manual_column_widths: bool,
    pub total_rows: Option<u64>,
    /// Whether the query result behind this grid stopped at the row limit (查询行数上限) with
    /// more rows behind it. The status line then says so instead of presenting the cap as the
    /// full total. Always false for table grids, which page instead.
    pub truncated: bool,
    pub selection: Option<CellSelection>,
    pub edits: BTreeMap<(usize, usize), Option<String>>,
    /// The page rows staged for deletion (data-row indices): drawn with a red tint until Save
    /// actually deletes them. Dropped by a reload, like `edits`.
    pub deletes: std::collections::BTreeSet<usize>,
    /// Undo history: each entry restores the prior edit value (or lack thereof) for its cells.
    pub undo: Vec<EditAction>,
    /// Redo history: inverse actions pushed by undo, cleared on any new edit.
    pub redo: Vec<EditAction>,
    /// `Some` when this grid presents an ad-hoc query result instead of a table page.
    pub sql: Option<String>,
    /// Whether the grid toolbar (transaction/filter/sort/...) is shown.
    pub show_toolbar: bool,
    /// Whether the grid's bottom action bar and status line are shown. Off for grids embedded in
    /// another view (e.g. the view designer's explain panel), where they would be redundant.
    pub show_footer: bool,
    /// Whether cells may be edited. Query grids only allow this with an inferred table.
    pub editable: bool,
    /// The `ORDER BY` applied to the table when pages are fetched.
    pub sort_rules: Vec<SortRule>,
    /// The `WHERE` tree applied to the table when pages are fetched.
    pub filters: Vec<FilterNode>,
    /// A raw SQL `WHERE` expression typed into the top filter bar (DBeaver's "Enter a SQL
    /// expression to filter results"). Applied together with [`Self::filters`].
    pub filter_expression: String,
    /// Wall-clock execution time of the statement that produced the rows currently on screen
    /// (a query result, or the table page's `fetch_page`), shown beside the pager.
    pub elapsed: Option<std::time::Duration>,
    /// The grid's last compiled color-rule set together with the rule list and column names it
    /// was compiled against, so renders reuse it instead of re-running `Regex::new` every frame.
    /// Managed by `GridView::prepared_color_rules` (a `RefCell` because the render read of the
    /// columns must not block the cache write); `None` until the first rule-carrying render.
    pub color_rules_cache: std::cell::RefCell<Option<crate::app::grid_colors::ColorRulesCache>>,
}

/// Automatic column widths, optionally ignoring the column name so the width follows the values
/// alone (DBeaver's `RESULT_SET_CALC_COLUMN_WIDTH_BY_VALUES` / `OPTION_EXCLUDE_COLUMN_NAME_FOR_
/// WIDTH_CALC`). When the name is excluded `GridColumn.computeHeaderWidth` measures just `"X"`,
/// so the header may truncate and the values still fit.
pub fn compute_column_widths_with(
    columns: &[ColumnInfo],
    rows: &[Vec<CellValue>],
    calc_by_values: bool,
) -> Vec<f32> {
    let mut widths: Vec<usize> = if calc_by_values {
        vec![1; columns.len()]
    } else {
        columns
            .iter()
            .map(|column| display_width(&column.name))
            .collect()
    };

    for row in rows.iter().take(200) {
        for (index, cell) in row.iter().enumerate() {
            let Some(slot) = widths.get_mut(index) else {
                break;
            };
            *slot = (*slot).max(display_prefix_width(cell));
        }
    }

    widths
        .into_iter()
        .zip(columns.iter())
        .map(|(width, column)| {
            let chrome = header_chrome_width(column);
            let fitted = (width as f32 * 7.5 + chrome + 4.0)
                .clamp(56.0, 320.0)
                .min(480.0);
            if calc_by_values {
                fitted
            } else {
                let name_width = display_width(&column.name) as f32 * 7.5 + chrome + 4.0;
                fitted.max(name_width).min(480.0)
            }
        })
        .collect()
}

/// Horizontal room one column header reserves besides the field name: cell padding, the inline
/// type icon (when the column carries a type), the sort badge and the value-filter funnel. Both
/// the width fitting above and the header's own truncation check use this so a field name is
/// displayed in full instead of being ellipsized by the header's icons.
pub(crate) fn header_chrome_width(column: &ColumnInfo) -> f32 {
    let type_icon = if column.data_type.is_empty() {
        0.0
    } else {
        TYPE_ICON_ALLOWANCE
    };
    CELL_PADDING_ALLOWANCE + type_icon + SORT_BADGE_ALLOWANCE + FILTER_FUNNEL_ALLOWANCE
}

/// Cell left/right padding (6px each side).
const CELL_PADDING_ALLOWANCE: f32 = 12.0;
/// The header's inline column-type icon (13px + 4px gap).
const TYPE_ICON_ALLOWANCE: f32 = 17.0;
/// Horizontal room the header reserves for its sort badge (13px icon + 4px gap).
const SORT_BADGE_ALLOWANCE: f32 = 17.0;
/// Horizontal room the header reserves for its value-filter funnel (13px icon + 2px gap).
const FILTER_FUNNEL_ALLOWANCE: f32 = 15.0;

/// The natural-order widths for a freshly fetched page: content-fitted, unless the user has dragged
/// column edges — then each column keeps the width it had, matched by name so paging/sorting does
/// not snap the widths back. The same carry-over applies when the page keeps the same column set:
/// sorting changes the rows, not the schema, so a column must not shrink because the new first page
/// happens to hold shorter values (its later values then clipped).
#[cfg_attr(not(test), allow(dead_code))]
pub fn page_column_widths(
    columns: &[ColumnInfo],
    rows: &[Vec<CellValue>],
    previous: &[ColumnInfo],
    previous_widths: &[f32],
    manual: bool,
) -> Vec<f32> {
    page_column_widths_with(columns, rows, previous, previous_widths, manual, false)
}

pub fn page_column_widths_with(
    columns: &[ColumnInfo],
    rows: &[Vec<CellValue>],
    previous: &[ColumnInfo],
    previous_widths: &[f32],
    manual: bool,
    calc_by_values: bool,
) -> Vec<f32> {
    let mut widths = compute_column_widths_with(columns, rows, calc_by_values);
    let same_columns = previous.len() == columns.len()
        && columns.iter().all(|column| {
            previous
                .iter()
                .any(|candidate| candidate.name == column.name)
        });
    if manual || same_columns {
        for (index, column) in columns.iter().enumerate() {
            let carried = previous
                .iter()
                .position(|candidate| candidate.name == column.name)
                .and_then(|slot| previous_widths.get(slot).copied());
            if let Some(width) = carried {
                widths[index] = width;
            }
        }
    }
    widths
}

/// Width of a cell's first line, capped at the 48 characters the column-fit heuristic measures,
/// without materializing the full display string (large CLOB/BLOB cells used to be cloned whole
/// just to measure their first 48 characters). Matches `display_width` of the truncated display.
fn display_prefix_width(cell: &CellValue) -> usize {
    fn prefix_width(text: &str) -> usize {
        text.lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(48)
            .map(|character| if (character as u32) >= 0x1100 { 2 } else { 1 })
            .sum()
    }
    match cell {
        CellValue::Text(text) => prefix_width(text),
        // `as_display` renders bytes as lowercase hex (two ASCII characters per byte, no
        // newlines), so the prefix width is simply the character count capped at 48.
        CellValue::Bytes(bytes) => (bytes.len() * 2).min(48),
        other => prefix_width(&other.as_display()),
    }
}

/// Approximate display width of `text` in half-width cells (CJK characters count as two). Shared
/// by the initial width fitting and the grid's double-click column auto-fit.
pub(crate) fn display_width(text: &str) -> usize {
    text.chars()
        .map(|character| if (character as u32) >= 0x1100 { 2 } else { 1 })
        .sum()
}

fn quote_literal(value: &str, dialect: DriverDialect) -> String {
    match dialect {
        // MySQL strings honour backslash escapes unless NO_BACKSLASH_ESCAPES is set.
        DriverDialect::Mysql => {
            format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
        }
        _ => format!("'{}'", value.replace('\'', "''")),
    }
}

/// The unquoted relation a table page addresses, in `dialect`'s own naming.
///
/// A schema-qualified engine's table name already carries its schema (`public.users`); MySQL,
/// SQL Server and the generic dialect prefix the database, while PostgreSQL/Oracle keep it out
/// (their connection is already scoped to the database) and SQLite's "database" is a file path
/// that is never part of a statement.
pub(crate) fn display_table_path(dialect: DriverDialect, database: &str, table: &str) -> String {
    match dialect {
        DriverDialect::Mysql | DriverDialect::SqlServer | DriverDialect::Generic => {
            if database.is_empty() {
                table.to_string()
            } else {
                format!("{database}.{table}")
            }
        }
        DriverDialect::Sqlite | DriverDialect::Postgres | DriverDialect::Oracle => {
            table.to_string()
        }
    }
}

/// The relation a table page's statement shows, quoted `dialect`'s way.
fn display_table_reference(dialect: DriverDialect, database: &str, table: &str) -> String {
    match dialect {
        // MySQL addresses a table as `database`.`table`; its table part is one identifier and is
        // never split on a dot.
        DriverDialect::Mysql => {
            if database.is_empty() {
                dialect.quote_identifier(table)
            } else {
                format!(
                    "{}.{}",
                    dialect.quote_identifier(database),
                    dialect.quote_identifier(table)
                )
            }
        }
        DriverDialect::Sqlite => dialect.quote_identifier(table),
        DriverDialect::SqlServer => {
            if database.is_empty() {
                dialect.quote_table_name(table)
            } else {
                format!(
                    "{}.{}",
                    dialect.quote_identifier(database),
                    dialect.quote_table_name(table)
                )
            }
        }
        // These engines already carry the schema in `table` (`public.users`), and the database is
        // the connection's context, so it is never a prefix.
        DriverDialect::Postgres | DriverDialect::Oracle => dialect.quote_table_name(table),
        DriverDialect::Generic => {
            if database.is_empty() {
                dialect.quote_identifier(table)
            } else {
                format!(
                    "{}.{}",
                    dialect.quote_identifier(database),
                    dialect.quote_identifier(table)
                )
            }
        }
    }
}

/// The un-paged `SELECT *` a table grid reads, with the current filter inlined in `dialect`'s
/// own SQL. The grouping panel wraps or rewrites this statement to run its `GROUP BY` query over
/// the same rows the grid shows.
pub(crate) fn table_base_sql(
    dialect: DriverDialect,
    database: &str,
    table: &str,
    filters: &[FilterNode],
    columns: &[ColumnInfo],
) -> String {
    let relation = display_table_reference(dialect, database, table);
    let mut sql = format!("SELECT * FROM {relation}");
    sql.push_str(&filter_display_clause(filters, dialect, columns));
    sql
}

/// The `SELECT` a table page runs, written in `dialect`'s own SQL so the grid's status line is
/// truthful for every engine: identifiers quoted the engine's way, and paging in the engine's
/// syntax (MySQL's `LIMIT o,n`, PostgreSQL/SQLite's `LIMIT n OFFSET o`, SQL Server/Oracle's
/// `OFFSET … FETCH NEXT`).
///
/// A schema-qualified engine's table name already carries its schema (`public.users`), and the
/// database is the connection's context rather than a name prefix (PostgreSQL/Oracle reject a
/// three-part name). MySQL qualifies with the database and SQLite with nothing, since its
/// "database" is the file path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn page_display_sql(
    dialect: DriverDialect,
    database: &str,
    table: &str,
    filters: &[FilterNode],
    sorts: &[SortColumn],
    columns: &[ColumnInfo],
    offset: u64,
    page_size: u64,
) -> String {
    let mut sql = table_base_sql(dialect, database, table, filters, columns);

    let mut order = sorts
        .iter()
        .map(|sort| {
            format!(
                "{} {}",
                dialect.quote_identifier(&sort.column),
                if sort.descending { "DESC" } else { "ASC" }
            )
        })
        .collect::<Vec<_>>();
    // With no sort of the user's, an engine with a primary key pages by it: the key order is
    // index-backed, so it keeps paging stable without sorting a large table. Without a key the
    // query keeps the engine's natural order; the only exception is SQL Server, whose
    // `OFFSET … FETCH NEXT` requires an `ORDER BY` and takes a constant order for that.
    if order.is_empty()
        && matches!(
            dialect,
            DriverDialect::Mysql
                | DriverDialect::Postgres
                | DriverDialect::Oracle
                | DriverDialect::SqlServer
        )
    {
        order = columns
            .iter()
            .filter(|column| column.primary_key)
            .map(|column| dialect.quote_identifier(&column.name))
            .collect();
        if order.is_empty() && dialect.paging_needs_order() {
            order.push("(SELECT NULL)".to_string());
        }
    }
    if !order.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(&order.join(", "));
    }

    sql.push(' ');
    sql.push_str(&dialect.paging_clause(offset, page_size));
    sql
}

/// A human-readable ` WHERE ...` for the status bar. Values are inlined here, unlike the
/// parameterized query the driver builds.
fn filter_display_clause(
    filter: &[FilterNode],
    dialect: DriverDialect,
    columns: &[ColumnInfo],
) -> String {
    match filter_display_fragment(filter, dialect, columns) {
        Some(expr) => format!(" WHERE {expr}"),
        None => String::new(),
    }
}

/// One rendered piece of a `WHERE` body and whether it needs parentheses when it sits beside
/// another piece (a raw SQL expression or a multi-condition group).
struct DisplayClause {
    conjunction: FilterConjunction,
    sql: String,
    complex: bool,
}

/// The filter as one SQL `WHERE` body in `dialect`'s own spelling, values inlined; `None` when
/// nothing effective remains. The filter bar, Show SQL and the 排序/过滤设置 dialog all show it.
/// Parentheses are kept to what the tree actually needs: a group with one effective child and a
/// sole raw expression do not gain another layer, so the concrete SQL stays readable.
pub(crate) fn filter_display_fragment(
    filter: &[FilterNode],
    dialect: DriverDialect,
    columns: &[ColumnInfo],
) -> Option<String> {
    let mut clauses = Vec::new();
    collect_display_clauses(filter, dialect, columns, &mut clauses);
    (!clauses.is_empty()).then(|| join_display_clauses(clauses))
}

fn collect_display_clauses(
    filter: &[FilterNode],
    dialect: DriverDialect,
    columns: &[ColumnInfo],
    out: &mut Vec<DisplayClause>,
) {
    for node in filter {
        match node {
            FilterNode::Condition(condition) => {
                if let Some(sql) = condition_display(condition, dialect, columns) {
                    out.push(DisplayClause {
                        conjunction: condition.conjunction,
                        sql,
                        complex: false,
                    });
                }
            }
            FilterNode::Group(group) => {
                if !group.enabled {
                    continue;
                }
                let mut children = Vec::new();
                collect_display_clauses(&group.children, dialect, columns, &mut children);
                match children.len() {
                    // A group with a single effective child is just that child, joined by the
                    // group's own conjunction: no extra parentheses around it.
                    0 => {}
                    1 => {
                        let mut only = children.remove(0);
                        only.conjunction = group.conjunction;
                        out.push(only);
                    }
                    _ => out.push(DisplayClause {
                        conjunction: group.conjunction,
                        sql: join_display_clauses(children),
                        complex: true,
                    }),
                }
            }
            FilterNode::Expression(expression) => {
                if !expression.enabled {
                    continue;
                }
                let sql = expression.expression.trim();
                if sql.is_empty() {
                    continue;
                }
                out.push(DisplayClause {
                    conjunction: expression.conjunction,
                    sql: sql.to_string(),
                    complex: !is_parenthesized(sql) && expression_has_top_level_logic(sql),
                });
            }
        }
    }
}

fn join_display_clauses(clauses: Vec<DisplayClause>) -> String {
    let several = clauses.len() > 1;
    let mut out = String::new();
    for clause in clauses {
        let piece = if clause.complex && several && !is_parenthesized(&clause.sql) {
            format!("({})", clause.sql)
        } else {
            clause.sql
        };
        if !out.is_empty() {
            out.push(' ');
            out.push_str(match clause.conjunction {
                FilterConjunction::And => "AND",
                FilterConjunction::Or => "OR",
            });
            out.push(' ');
        }
        out.push_str(&piece);
    }
    out
}

/// Whether `text` is already enclosed in one balanced pair of parentheses, so wrapping it again
/// would only add noise. Parentheses inside quotes are ignored.
fn is_parenthesized(text: &str) -> bool {
    let text = text.trim();
    if !text.starts_with('(') || !text.ends_with(')') {
        return false;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if let Some(open) = quote {
            if ch == open {
                if chars.peek().is_some_and(|(_, next)| *next == open) {
                    chars.next();
                } else {
                    quote = None;
                }
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && index + ch.len_utf8() != text.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    quote.is_none() && depth == 0
}

fn condition_display(
    condition: &FilterCondition,
    dialect: DriverDialect,
    columns: &[ColumnInfo],
) -> Option<String> {
    if !condition.enabled || condition.column.is_empty() {
        return None;
    }
    let operator = condition.operator;
    if !condition.has_values() {
        return None;
    }
    let column = dialect.quote_identifier(&condition.column);
    let column_type = columns
        .iter()
        .find(|info| info.name.eq_ignore_ascii_case(&condition.column))
        .map(|info| info.data_type.as_str());
    let numeric = column_type.is_some_and(is_numeric_type);
    // A numeric column keeps a numeric literal bare (`price > 58.5`), while text stays quoted as
    // a string. Oracle's DATE/TIMESTAMP columns render as an explicit `TO_DATE`/`TO_TIMESTAMP`
    // literal with the same shape the driver binds, so the mirrored filter SQL (the filter bar,
    // Show SQL, 自定义过滤 and exporting filtered rows) never relies on the session's
    // `NLS_DATE_FORMAT` and fails with ORA-01843 when re-applied.
    let literal = |value: &str| {
        if numeric && value.trim().parse::<f64>().is_ok() {
            value.trim().to_string()
        } else if dialect == DriverDialect::Oracle
            && let Some(data_type) = column_type
            && let Some(literal) = dbear_core::oracle_temporal_literal(value, data_type)
        {
            literal
        } else {
            quote_literal(value, dialect)
        }
    };
    let value = literal(&condition.value);
    let piece = match operator {
        FilterOperator::Equal => format!("{column} = {value}"),
        FilterOperator::NotEqual => format!("{column} <> {value}"),
        FilterOperator::LessThan => format!("{column} < {value}"),
        FilterOperator::LessOrEqual => format!("{column} <= {value}"),
        FilterOperator::GreaterThan => format!("{column} > {value}"),
        FilterOperator::GreaterOrEqual => format!("{column} >= {value}"),
        FilterOperator::Contains => {
            format!(
                "{column} LIKE {}",
                quote_literal(&format!("%{}%", condition.value), dialect)
            )
        }
        FilterOperator::NotContains => format!(
            "{column} NOT LIKE {}",
            quote_literal(&format!("%{}%", condition.value), dialect)
        ),
        FilterOperator::StartsWith => {
            format!(
                "{column} LIKE {}",
                quote_literal(&format!("{}%", condition.value), dialect)
            )
        }
        FilterOperator::NotStartsWith => format!(
            "{column} NOT LIKE {}",
            quote_literal(&format!("{}%", condition.value), dialect)
        ),
        FilterOperator::EndsWith => {
            format!(
                "{column} LIKE {}",
                quote_literal(&format!("%{}", condition.value), dialect)
            )
        }
        FilterOperator::NotEndsWith => format!(
            "{column} NOT LIKE {}",
            quote_literal(&format!("%{}", condition.value), dialect)
        ),
        FilterOperator::IsNull => format!("{column} IS NULL"),
        FilterOperator::IsNotNull => format!("{column} IS NOT NULL"),
        FilterOperator::IsEmpty => format!("({column} IS NULL OR {column} = '')"),
        FilterOperator::IsNotEmpty => format!("({column} IS NOT NULL AND {column} <> '')"),
        FilterOperator::Between => format!(
            "{column} BETWEEN {value} AND {}",
            literal(&condition.value2)
        ),
        FilterOperator::NotBetween => format!(
            "{column} NOT BETWEEN {value} AND {}",
            literal(&condition.value2)
        ),
        FilterOperator::InList => {
            let values = condition.list_values();
            if values.is_empty() {
                return None;
            }
            let list = values
                .iter()
                .map(|item| literal(item))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{column} IN ({list})")
        }
        FilterOperator::NotInList => {
            let values = condition.list_values();
            if values.is_empty() {
                return None;
            }
            let list = values
                .iter()
                .map(|item| literal(item))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{column} NOT IN ({list})")
        }
    };
    Some(piece)
}

/// Whether a raw SQL expression contains a top-level `AND` / `OR`: such an expression needs
/// parentheses when it sits beside another condition, while a plain comparison does not.
fn expression_has_top_level_logic(text: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut word = String::new();
    let mut words: Vec<String> = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(open) = quote {
            if ch == open {
                if chars.peek() == Some(&open) {
                    chars.next();
                } else {
                    quote = None;
                }
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                if depth == 0 {
                    words.push(std::mem::take(&mut word));
                }
                quote = Some(ch);
            }
            '(' => {
                if depth == 0 {
                    words.push(std::mem::take(&mut word));
                }
                depth += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ if ch.is_alphanumeric() || ch == '_' => word.push(ch),
            _ => {
                if depth == 0 {
                    words.push(std::mem::take(&mut word));
                }
            }
        }
    }
    if depth == 0 {
        words.push(word);
    }
    words
        .iter()
        .any(|word| word.eq_ignore_ascii_case("AND") || word.eq_ignore_ascii_case("OR"))
}

/// Whether a column's declared type is numeric, so its display SQL can keep a value unquoted.
fn is_numeric_type(data_type: &str) -> bool {
    let base = data_type
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return false;
    }
    matches!(
        base.as_str(),
        "int"
            | "integer"
            | "smallint"
            | "bigint"
            | "tinyint"
            | "mediumint"
            | "int2"
            | "int4"
            | "int8"
            | "serial"
            | "bigserial"
            | "smallserial"
            | "number"
            | "numeric"
            | "decimal"
            | "dec"
            | "fixed"
            | "real"
            | "double"
            | "double precision"
            | "float"
            | "float4"
            | "float8"
            | "money"
            | "smallmoney"
            | "year"
            | "binary_float"
            | "binary_double"
    ) || base.ends_with("int")
        || base.starts_with("int ")
        || base.starts_with("float")
        || base.starts_with("double")
}

impl GridState {
    pub fn has_next(&self) -> bool {
        match self.total_rows {
            Some(total) => (self.page_index + 1) * self.page_size < total,
            None => !self.rows.is_empty(),
        }
    }

    pub fn last_page(&self) -> Option<u64> {
        self.total_rows.map(|total| {
            if total == 0 {
                0
            } else {
                (total - 1) / self.page_size
            }
        })
    }

    pub fn sql(&self) -> String {
        if let Some(sql) = &self.sql {
            return sql.clone();
        }
        let offset = self.page_index.saturating_mul(self.page_size);
        page_display_sql(
            self.dialect,
            &self.database,
            &self.table,
            &self.filter_conditions(),
            &self.sort_columns(),
            &self.all_columns,
            offset,
            self.page_size,
        )
    }

    /// The filter tree as an engine-agnostic `WHERE`. Disabled/incomplete nodes are pruned here;
    /// the driver also skips them and drops any group left empty. A non-empty top-bar SQL
    /// expression leads the conditions as a single [`FilterNode::Expression`] node.
    pub fn filter_conditions(&self) -> Vec<FilterNode> {
        self.effective_filter_nodes()
    }

    /// The filter bar's expression followed by the structured conditions: the one filter model
    /// structured actions edit (so a typed expression survives a column filter applied on top).
    pub fn effective_filter_nodes(&self) -> Vec<FilterNode> {
        let mut nodes: Vec<FilterNode> = Vec::new();
        let expression = self.filter_expression.trim();
        if !expression.is_empty() {
            nodes.push(FilterNode::Expression(FilterExpression::new(expression)));
        }
        nodes.extend(self.filters.iter().cloned());
        nodes
    }

    /// The concrete SQL the filter bar shows: the typed expression as written, otherwise the
    /// structured filters rendered with their values inlined in the connection's dialect. The
    /// Show SQL statement's `WHERE` body is this same text, so the two always agree.
    pub fn filter_bar_text(&self) -> String {
        let expression = self.filter_expression.trim();
        if !expression.is_empty() {
            return expression.to_string();
        }
        filter_display_fragment(&self.filters, self.dialect, &self.all_columns).unwrap_or_default()
    }

    /// The enabled sort rules, in panel order, as an engine-agnostic `ORDER BY`.
    pub fn sort_columns(&self) -> Vec<SortColumn> {
        self.sort_rules
            .iter()
            .filter(|rule| rule.enabled && !rule.column.is_empty())
            .map(|rule| SortColumn {
                column: rule.column.clone(),
                descending: rule.descending,
            })
            .collect()
    }

    /// The natural (engine) column index a display column reads its cell values from.
    pub fn source_col(&self, col: usize) -> usize {
        self.column_order.get(col).copied().unwrap_or(col)
    }

    /// How many leading display columns are frozen. The frozen fields are projected to the front
    /// by [`Self::reproject_fields`], so this is also the split between the fixed and pannable
    /// column groups.
    pub fn frozen_count(&self) -> usize {
        self.frozen_columns
            .iter()
            .filter(|name| {
                self.columns
                    .iter()
                    .take(self.visible_columns)
                    .any(|column| &column.name == *name)
            })
            .count()
    }

    /// Whether `name` is one of the fields frozen in this grid.
    pub fn is_frozen_column(&self, name: &str) -> bool {
        self.frozen_columns.iter().any(|frozen| frozen == name)
    }

    /// The display order the 字段筛选 popup shows: frozen fields first, then the layout order.
    pub fn effective_field_order(&self) -> Vec<String> {
        self.field_layout
            .effective_order(&self.all_columns, &self.frozen_columns)
    }

    /// Whether the 字段筛选 popup holds a layout that differs from the table's natural columns.
    pub fn field_layout_configured(&self) -> bool {
        !self.field_layout.is_default(&self.all_columns)
    }

    /// Install a freshly fetched page in the table's natural order and project the field layout on
    /// top of it. `widths` are the natural-order widths; they are re-ordered alongside the columns.
    /// `row_keys` are driver-supplied row identities parallel to `rows` (may be empty).
    pub fn install_page(
        &mut self,
        columns: Vec<ColumnInfo>,
        rows: Vec<Vec<CellValue>>,
        widths: Vec<f32>,
        row_keys: Vec<Vec<(Arc<str>, Option<String>)>>,
    ) {
        self.all_columns = columns;
        self.column_order = (0..self.all_columns.len()).collect();
        self.columns = self.all_columns.clone();
        self.column_widths = widths;
        self.visible_columns = self.columns.len();
        self.rows = Arc::new(rows);
        self.rows_version = self.rows_version.wrapping_add(1);
        self.row_keys = row_keys;
        self.reproject_fields();
    }

    /// Append a fetched segment's rows (DBeaver's `appendData` / next-segment read) without
    /// disturbing the already loaded rows, their staged edits or the field layout. `row_keys` stay
    /// parallel only when both sides are aligned; a provider that stopped returning identities
    /// drops them rather than leaving them pointing at the wrong rows.
    pub fn append_rows(
        &mut self,
        rows: Vec<Vec<CellValue>>,
        row_keys: Vec<Vec<(Arc<str>, Option<String>)>>,
    ) {
        let old_len = self.rows.len();
        let new_len = rows.len();
        let keys_aligned = !self.row_keys.is_empty()
            && self.row_keys.len() == old_len
            && row_keys.len() == new_len;
        let have_keys = !self.row_keys.is_empty() || !row_keys.is_empty();
        Arc::make_mut(&mut self.rows).extend(rows);
        self.rows_version = self.rows_version.wrapping_add(1);
        if have_keys {
            if keys_aligned {
                self.row_keys.extend(row_keys);
            } else {
                self.row_keys.clear();
            }
        }
    }

    /// Re-order `columns`/`column_widths` into the field layout's display order (visible fields
    /// first). `rows` are untouched: they keep the engine's order and are read through
    /// [`Self::source_col`].
    pub fn reproject_fields(&mut self) {
        if self.all_columns.is_empty() {
            return;
        }
        let (permutation, visible) = self
            .field_layout
            .permutation_with_frozen(&self.all_columns, &self.frozen_columns);
        if permutation.len() != self.columns.len() || self.column_order.len() != permutation.len() {
            // A stale permutation (e.g. the first page after the layout changed shape): start from
            // the natural order instead of composing with a mapping that no longer applies. The
            // widths are dropped too — they belong to the order being discarded — so the render
            // falls back to the default width per column.
            self.column_order = (0..self.all_columns.len()).collect();
            self.columns = self.all_columns.clone();
            self.column_widths.clear();
        }
        let composed = field_permutation(&self.column_order, &permutation, self.all_columns.len());
        permute_in_place(&mut self.columns, &composed);
        permute_in_place(&mut self.column_widths, &composed);
        self.column_order = permutation;
        self.visible_columns = visible;
        self.field_layout.order = self.field_layout.resolved_order(&self.all_columns);
        // A frozen field that the new layout hides (or the table no longer has) must not come back
        // frozen when it is shown again.
        self.frozen_columns.retain(|name| {
            self.all_columns.iter().any(|column| &column.name == name)
                && !self.field_layout.hidden.contains(name)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbear_core::FilterGroup;

    fn columns(names: &[&str]) -> Vec<ColumnInfo> {
        names
            .iter()
            .map(|name| ColumnInfo {
                name: name.to_string(),
                data_type: "int".to_string(),
                nullable: true,
                primary_key: false,
                auto_increment: false,
                generated: false,
                comment: String::new(),
                complex: None,
            })
            .collect()
    }

    fn hidden(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_table_path_qualifies_the_database_only_where_the_engine_can_address_it() {
        assert_eq!(
            display_table_path(DriverDialect::Mysql, "sales", "orders"),
            "sales.orders"
        );
        assert_eq!(
            display_table_path(DriverDialect::SqlServer, "sales", "dbo.orders"),
            "sales.dbo.orders"
        );
        // PostgreSQL/Oracle already scope the connection to the database, and SQLite's database
        // is a file path, so neither may appear in the statement.
        assert_eq!(
            display_table_path(DriverDialect::Postgres, "sales", "public.orders"),
            "public.orders"
        );
        assert_eq!(
            display_table_path(DriverDialect::Oracle, "sales", "APP.ORDERS"),
            "APP.ORDERS"
        );
        assert_eq!(
            display_table_path(DriverDialect::Sqlite, "C:/data/app.db", "orders"),
            "orders"
        );
        // An empty database never leaves a stray leading dot.
        assert_eq!(
            display_table_path(DriverDialect::Mysql, "", "orders"),
            "orders"
        );
    }

    #[test]
    fn batch_pages_map_to_their_connection_grids() {
        let mut tab = QueryTab::new(1);
        let mut target = BatchTarget::pending(Some(0), "server-a".into());
        target.results.push(BatchResult {
            statement: "select 1".into(),
            elapsed: std::time::Duration::ZERO,
            error: None,
            grid_id: Some(7),
            has_result_set: true,
            row_count: 1,
            rows_affected: 0,
        });
        tab.batch = Some(BatchQuery {
            group_id: 1,
            group_name: "group".into(),
            targets: vec![target],
        });

        assert_eq!(tab.batch.as_ref().unwrap().grid_for_page(0), None);
        assert_eq!(tab.batch.as_ref().unwrap().grid_for_page(1), Some(7));
        assert_eq!(tab.batch.as_ref().unwrap().grid_for_page(2), None);
        assert_eq!(tab.all_grid_ids(), vec![7]);
        assert!(tab.has_result_grid());
    }

    #[test]
    fn calc_column_width_by_values_ignores_the_header_name() {
        let mut columns = columns(&["A_VERY_LONG_COLUMN_NAME_XYZ"]);
        columns[0].data_type = "text".to_string();
        let rows = vec![vec![CellValue::Text("x".to_string())]];
        let with_name = compute_column_widths_with(&columns, &rows, false);
        let by_values = compute_column_widths_with(&columns, &rows, true);
        assert_eq!(with_name.len(), 1);
        assert_eq!(by_values.len(), 1);
        assert!(by_values[0] < with_name[0]);
        assert!(by_values[0] >= 56.0);
    }

    #[test]
    fn display_prefix_width_matches_truncated_display() {
        let values = [
            CellValue::Null,
            CellValue::Bool(true),
            CellValue::Bool(false),
            CellValue::Int(-42),
            CellValue::Float(1e308),
            CellValue::Text("first line\nsecond line".to_string()),
            CellValue::Text("中文ab".repeat(100)),
            CellValue::Bytes(vec![0xab, 0xcd, 0xef]),
        ];
        for value in &values {
            let text = value.as_display();
            let first_line: String = text.lines().next().unwrap_or("").chars().take(48).collect();
            assert_eq!(
                display_prefix_width(value),
                display_width(&first_line),
                "value {value:?}"
            );
        }
    }

    #[test]
    fn sorting_keeps_the_widths_of_the_same_column_set() {
        let previous = columns(&["BatchID", "LineID"]);
        let previous_widths = vec![130.0, 80.0];
        let rows = vec![vec![
            CellValue::Text("x".to_string()),
            CellValue::Text("0E".to_string()),
        ]];
        let widths = page_column_widths(&previous, &rows, &previous, &previous_widths, false);
        assert_eq!(widths, previous_widths);
    }

    #[test]
    fn permuting_places_each_element_at_its_sources_position() {
        let mut values = vec!['a', 'b', 'c', 'd'];
        permute_in_place(&mut values, &[3, 1, 0, 2]);
        assert_eq!(values, vec!['d', 'b', 'a', 'c']);
    }

    #[test]
    fn permuting_ignores_a_non_permutation() {
        let mut values = vec!['a', 'b', 'c'];
        permute_in_place(&mut values, &[1, 1, 0]);
        assert_eq!(values, vec!['a', 'b', 'c']);
    }

    #[test]
    fn a_layout_orders_the_visible_fields_first() {
        let layout = GridFieldLayout {
            order: vec!["c".to_string(), "a".to_string(), "b".to_string()],
            hidden: hidden(&["a"]),
        };
        let (permutation, visible) =
            layout.permutation_with_frozen(&columns(&["a", "b", "c"]), &[]);
        // `c` and `b` are visible and lead; the hidden `a` is kept after them.
        assert_eq!(permutation, vec![2, 1, 0]);
        assert_eq!(visible, 2);
    }

    #[test]
    fn a_layout_that_hides_every_field_falls_back_to_the_table_order() {
        let layout = GridFieldLayout {
            order: vec!["a".to_string(), "b".to_string()],
            hidden: hidden(&["a", "b"]),
        };
        let (permutation, visible) = layout.permutation_with_frozen(&columns(&["a", "b"]), &[]);
        assert_eq!(permutation, vec![0, 1]);
        assert_eq!(visible, 2);
    }

    #[test]
    fn frozen_fields_lead_the_display_order_in_the_order_they_were_frozen() {
        let layout = GridFieldLayout::default();
        let table = columns(&["a", "b", "c", "d"]);
        let frozen = vec!["c".to_string(), "a".to_string()];
        assert_eq!(
            layout.effective_order(&table, &frozen),
            vec!["c", "a", "b", "d"]
        );
        let (permutation, visible) = layout.permutation_with_frozen(&table, &frozen);
        assert_eq!(permutation, vec![2, 0, 1, 3]);
        assert_eq!(visible, 4);
    }

    #[test]
    fn dropping_the_frozen_set_restores_the_layout_order() {
        let layout = GridFieldLayout::default();
        let table = columns(&["a", "b", "c", "d"]);
        let frozen = vec!["d".to_string(), "b".to_string()];
        assert_eq!(
            layout.effective_order(&table, &frozen),
            vec!["d", "b", "a", "c"]
        );
        assert_eq!(
            layout.effective_order(&table, &[]),
            vec!["a", "b", "c", "d"]
        );
    }

    #[test]
    fn applying_a_frozen_display_order_keeps_the_unfrozen_positions() {
        let table = columns(&["a", "b", "c", "d"]);
        let layout = GridFieldLayout::default();
        let display = vec![
            "c".to_string(),
            "a".to_string(),
            "d".to_string(),
            "b".to_string(),
        ];
        let rebuilt =
            layout.with_display_order(&display, BTreeSet::new(), &["c".to_string()], &table);
        // `c` returns to its old index; the other fields keep the order the user dropped them in.
        assert_eq!(rebuilt.order, vec!["a", "d", "c", "b"]);
        assert_eq!(
            rebuilt.effective_order(&table, &["c".to_string()]),
            vec!["c", "a", "d", "b"]
        );
        assert_eq!(
            rebuilt.effective_order(&table, &[]),
            vec!["a", "d", "c", "b"]
        );
    }

    #[test]
    fn a_hidden_frozen_field_is_not_pinned() {
        let layout = GridFieldLayout {
            order: vec!["a".to_string(), "b".to_string(), "c".to_string()],
            hidden: hidden(&["b"]),
        };
        let table = columns(&["a", "b", "c"]);
        let frozen = vec!["b".to_string(), "c".to_string()];
        // The hidden field stays at the tail; the visible frozen field still leads.
        assert_eq!(
            layout.permutation_with_frozen(&table, &frozen),
            (vec![2, 0, 1], 2)
        );
    }

    #[test]
    fn resolved_order_appends_fields_the_layout_does_not_know() {
        let layout = GridFieldLayout {
            order: vec!["b".to_string(), "gone".to_string()],
            hidden: BTreeSet::new(),
        };
        assert_eq!(
            layout.resolved_order(&columns(&["a", "b", "c"])),
            vec!["b", "a", "c"]
        );
    }

    #[test]
    fn only_the_tables_own_order_is_the_default() {
        let table = columns(&["a", "b"]);
        assert!(GridFieldLayout::default().is_default(&table));
        assert!(
            GridFieldLayout {
                order: vec!["a".to_string(), "b".to_string()],
                hidden: BTreeSet::new(),
            }
            .is_default(&table)
        );
        assert!(
            !GridFieldLayout {
                order: vec!["b".to_string(), "a".to_string()],
                hidden: BTreeSet::new(),
            }
            .is_default(&table)
        );
        assert!(
            !GridFieldLayout {
                order: vec!["a".to_string(), "b".to_string()],
                hidden: hidden(&["a"]),
            }
            .is_default(&table)
        );
    }

    #[test]
    fn reprojecting_composes_with_the_order_already_on_screen() {
        // The columns are currently displayed as `b, a, c`; the layout wants `c, b, a`.
        let composed = field_permutation(&[1, 0, 2], &[2, 1, 0], 3);
        let mut values = vec!["b", "a", "c"];
        permute_in_place(&mut values, &composed);
        assert_eq!(values, vec!["c", "b", "a"]);
    }

    #[test]
    fn moving_a_field_reorders_the_working_list() {
        let mut layout = GridFieldLayout::default();
        let order = ["a".to_string(), "b".to_string(), "c".to_string()];
        layout.move_field(&order, 0, 2);
        assert_eq!(layout.order, vec!["b", "c", "a"]);
        let moved = layout.order.clone();
        layout.move_field(&moved, 2, 0);
        assert_eq!(layout.order, vec!["a", "b", "c"]);
    }

    #[test]
    fn inverting_a_field_layout_never_hides_every_field() {
        let table = columns(&["a", "b", "c"]);
        let mut layout = GridFieldLayout::default();
        layout.order = layout.resolved_order(&table);
        // Everything was shown, so the inversion hides all but the first field.
        layout.invert_visibility();
        assert_eq!(layout.hidden, hidden(&["b", "c"]));
        // Inverting back shows exactly the field the first inversion kept.
        layout.invert_visibility();
        assert_eq!(layout.hidden, hidden(&["a"]));
        // A single-field table has nothing to invert.
        let single = columns(&["a"]);
        let mut only = GridFieldLayout::default();
        only.order = only.resolved_order(&single);
        only.invert_visibility();
        assert!(only.hidden.is_empty());
    }

    #[test]
    fn inverting_a_filtered_field_list_only_flips_the_matches() {
        let table = columns(&["a", "b", "c", "d"]);
        let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let mut layout = GridFieldLayout::default();
        layout.order = layout.resolved_order(&table);
        // b and c are the search result: they flip, a and d keep their visibility.
        layout.invert_visibility_in(&set(&["b", "c"]));
        assert_eq!(layout.hidden, hidden(&["b", "c"]));
        // A hidden match comes back while a shown one goes away.
        let mut partial = GridFieldLayout {
            hidden: hidden(&["b"]),
            ..Default::default()
        };
        partial.order = partial.resolved_order(&table);
        partial.invert_visibility_in(&set(&["b", "c"]));
        assert_eq!(partial.hidden, hidden(&["c"]));
        // When the only visible field is in the search result, it stays: the grid never ends up
        // with no columns.
        let mut last = GridFieldLayout {
            hidden: hidden(&["a", "c", "d"]),
            ..Default::default()
        };
        last.order = last.resolved_order(&table);
        last.invert_visibility_in(&set(&["b"]));
        assert_eq!(last.hidden, hidden(&["a", "c", "d"]));
    }

    #[test]
    fn the_display_statement_includes_the_raw_filter_expression() {
        let clause = filter_display_clause(
            &[FilterNode::Expression(FilterExpression::new("id > 10"))],
            DriverDialect::Postgres,
            &[],
        );
        assert_eq!(clause, " WHERE id > 10");
        let clause = filter_display_clause(
            &[FilterNode::Expression(FilterExpression::new("  "))],
            DriverDialect::Postgres,
            &[],
        );
        assert_eq!(clause, "");
    }

    #[test]
    fn the_display_sql_keeps_only_the_parentheses_the_filter_needs() {
        let column = |name: &str, data_type: &str| ColumnInfo {
            name: name.to_string(),
            data_type: data_type.to_string(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            generated: false,
            comment: String::new(),
            complex: None,
        };
        let table = vec![
            column("price", "DECIMAL(10,2)"),
            column("published", "BOOLEAN"),
            column("title", "VARCHAR(100)"),
        ];
        let condition = |column: &str, operator: FilterOperator, value: &str| {
            let mut item = FilterCondition::new(column);
            item.operator = operator;
            item.value = value.to_string();
            FilterNode::Condition(item)
        };
        // Numeric values stay bare; text stays quoted.
        let clause = filter_display_clause(
            &[
                condition("price", FilterOperator::GreaterThan, "58.5"),
                condition("title", FilterOperator::Equal, "Ann's"),
            ],
            DriverDialect::Postgres,
            &table,
        );
        assert_eq!(clause, " WHERE \"price\" > 58.5 AND \"title\" = 'Ann''s'");
        // Oracle DATE/TIMESTAMP conditions render as the NLS-independent conversion literal the
        // driver binds, so re-applying the mirrored SQL never fails with ORA-01843.
        let oracle_table = vec![
            column("hired", "DATE"),
            column("stamp", "TIMESTAMP(6)"),
            column("tz", "TIMESTAMP WITH TIME ZONE"),
        ];
        let clause = filter_display_clause(
            &[
                condition("hired", FilterOperator::GreaterThan, "2025/1/2"),
                condition("stamp", FilterOperator::Equal, "2025-01-02 03:04:05.123"),
                condition("tz", FilterOperator::Equal, "2025-01-02T03:04:05Z"),
                condition("hired", FilterOperator::Equal, "not a date"),
            ],
            DriverDialect::Oracle,
            &oracle_table,
        );
        assert_eq!(
            clause,
            " WHERE \"hired\" > TO_DATE('2025-01-02 00:00:00', 'YYYY-MM-DD HH24:MI:SS') \
             AND \"stamp\" = TO_TIMESTAMP('2025-01-02 03:04:05.123000000', \
             'YYYY-MM-DD HH24:MI:SS.FF9') \
             AND \"tz\" = TO_TIMESTAMP_TZ('2025-01-02 03:04:05.000000000 +00:00', \
             'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM') \
             AND \"hired\" = 'not a date'"
        );
        // A typed expression joins without redundant parentheses; a top-level OR/AND in it does
        // need one pair once another condition sits beside it.
        let expression = |sql: &str| FilterNode::Expression(FilterExpression::new(sql));
        let simple = vec![
            expression("price > 40"),
            condition("published", FilterOperator::Equal, "1"),
        ];
        assert_eq!(
            filter_display_fragment(&simple, DriverDialect::Postgres, &table).as_deref(),
            Some("price > 40 AND \"published\" = '1'")
        );
        let mixed = vec![
            expression("price > 40 OR price < 5"),
            condition("published", FilterOperator::Equal, "1"),
        ];
        assert_eq!(
            filter_display_fragment(&mixed, DriverDialect::Postgres, &table).as_deref(),
            Some("(price > 40 OR price < 5) AND \"published\" = '1'")
        );
        // One-child groups vanish, while a multi-row group keeps its single pair.
        let single = FilterNode::Group(FilterGroup {
            conjunction: FilterConjunction::And,
            enabled: true,
            children: vec![condition("price", FilterOperator::Equal, "1")],
        });
        assert_eq!(
            filter_display_fragment(&[single], DriverDialect::Postgres, &table).as_deref(),
            Some("\"price\" = 1")
        );
        let group = |value: &str| {
            FilterNode::Group(FilterGroup {
                conjunction: FilterConjunction::Or,
                enabled: true,
                children: vec![
                    condition("price", FilterOperator::Equal, value),
                    condition("published", FilterOperator::Equal, "1"),
                ],
            })
        };
        assert_eq!(
            filter_display_fragment(&[group("1"), group("2")], DriverDialect::Postgres, &table)
                .as_deref(),
            Some(
                "(\"price\" = 1 AND \"published\" = '1') OR (\"price\" = 2 AND \"published\" = '1')"
            )
        );
    }

    /// Each engine's paging statement is shown with its own quoting and paging syntax, so a
    /// PostgreSQL page no longer reads as MySQL's `LIMIT 0,1000`.
    #[test]
    fn the_status_statement_speaks_the_connections_dialect() {
        let mysql = page_display_sql(
            DriverDialect::Mysql,
            "test",
            "gen_table",
            &[],
            &[],
            &[],
            0,
            1000,
        );
        assert_eq!(mysql, "SELECT * FROM `test`.`gen_table` LIMIT 0,1000");
        // MySQL now pages by the primary key, so the statement on the status line says so too;
        // SQLite keeps its natural order.
        let mut keyed = columns(&["id", "name"]);
        keyed[0].primary_key = true;
        let keyed_mysql = page_display_sql(
            DriverDialect::Mysql,
            "test",
            "gen_table",
            &[],
            &[],
            &keyed,
            0,
            1000,
        );
        assert_eq!(
            keyed_mysql,
            "SELECT * FROM `test`.`gen_table` ORDER BY `id` LIMIT 0,1000"
        );
        let keyed_sqlite = page_display_sql(
            DriverDialect::Sqlite,
            "",
            "gen_table",
            &[],
            &[],
            &keyed,
            0,
            1000,
        );
        assert!(!keyed_sqlite.contains("ORDER BY"));

        let postgres = page_display_sql(
            DriverDialect::Postgres,
            "test",
            "public.gen_table",
            &[],
            &[],
            &[],
            0,
            1000,
        );
        assert_eq!(
            postgres,
            "SELECT * FROM \"public\".\"gen_table\" LIMIT 1000 OFFSET 0"
        );

        let sqlite = page_display_sql(
            DriverDialect::Sqlite,
            "C:\\data\\app.db",
            "users",
            &[],
            &[],
            &[],
            20,
            10,
        );
        assert_eq!(sqlite, "SELECT * FROM `users` LIMIT 10 OFFSET 20");

        let oracle = page_display_sql(
            DriverDialect::Oracle,
            "FREEPDB1",
            "SCOTT.EMP",
            &[],
            &[],
            &[],
            0,
            100,
        );
        assert_eq!(
            oracle,
            "SELECT * FROM \"SCOTT\".\"EMP\" OFFSET 0 ROWS FETCH NEXT 100 ROWS ONLY"
        );
        let mut oracle_keyed = columns(&["id", "name"]);
        oracle_keyed[0].primary_key = true;
        assert_eq!(
            page_display_sql(
                DriverDialect::Oracle,
                "FREEPDB1",
                "SCOTT.EMP",
                &[],
                &[],
                &oracle_keyed,
                0,
                100,
            ),
            "SELECT * FROM \"SCOTT\".\"EMP\" ORDER BY \"id\" OFFSET 0 ROWS FETCH NEXT 100 ROWS ONLY"
        );
    }

    /// SQL Server's `OFFSET … FETCH NEXT` needs an `ORDER BY`; the display orders by the primary
    /// key when the table has one (as the driver does) and falls back to a constant order.
    #[test]
    fn a_sql_server_page_orders_before_fetching() {
        let mut keyed = columns(&["id", "name"]);
        keyed[0].primary_key = true;
        assert_eq!(
            page_display_sql(
                DriverDialect::SqlServer,
                "app",
                "dbo.users",
                &[],
                &[],
                &keyed,
                40,
                20,
            ),
            "SELECT * FROM [app].[dbo].[users] ORDER BY [id] OFFSET 40 ROWS FETCH NEXT 20 ROWS ONLY"
        );
        assert_eq!(
            page_display_sql(
                DriverDialect::SqlServer,
                "app",
                "dbo.logs",
                &[],
                &[],
                &columns(&["message"]),
                0,
                20,
            ),
            "SELECT * FROM [app].[dbo].[logs] ORDER BY (SELECT NULL) \
             OFFSET 0 ROWS FETCH NEXT 20 ROWS ONLY"
        );
    }

    /// The shown `WHERE` quotes its columns the engine's way and keeps the applied sort order.
    #[test]
    fn the_status_statement_quotes_filters_and_sorts_per_dialect() {
        let filter = vec![FilterNode::Condition(FilterCondition {
            column: "name".to_string(),
            operator: FilterOperator::Equal,
            value: "ann".to_string(),
            ..FilterCondition::default()
        })];
        let sorts = vec![SortColumn {
            column: "id".to_string(),
            descending: true,
        }];
        assert_eq!(
            page_display_sql(
                DriverDialect::SqlServer,
                "app",
                "dbo.users",
                &filter,
                &sorts,
                &columns(&["id", "name"]),
                0,
                20,
            ),
            "SELECT * FROM [app].[dbo].[users] WHERE [name] = 'ann' ORDER BY [id] DESC \
             OFFSET 0 ROWS FETCH NEXT 20 ROWS ONLY"
        );
    }

    #[test]
    fn distinct_selection_counts_match_index_lists_for_overlapping_ranges() {
        let mut selection = CellSelection::single((0, 0), (3, 2));
        selection.ranges.push(CellRange {
            anchor: (6, 4),
            cursor: (2, 1),
        });
        assert_eq!(
            selection.distinct_row_count(),
            selection.row_indices().len()
        );
        assert_eq!(
            selection.distinct_col_count(),
            selection.col_indices().len()
        );
        assert_eq!(selection.distinct_row_count(), 7);
        assert_eq!(selection.distinct_col_count(), 5);
        assert_eq!(distinct_interval_count(std::iter::empty()), 0);
    }

    #[test]
    fn subtracting_a_cell_splits_a_select_all_range_in_four() {
        let mut selection = CellSelection::single((0, 0), (9, 2));
        assert!(selection.subtract(CellRange {
            anchor: (5, 1),
            cursor: (5, 1),
        }));
        assert_eq!(selection.ranges.len(), 4);
        assert!(!selection.contains(5, 1));
        assert_eq!(selection.cells().len(), 30 - 1);
        assert_eq!(
            selection.ranges,
            vec![
                CellRange {
                    anchor: (0, 0),
                    cursor: (4, 2),
                },
                CellRange {
                    anchor: (6, 0),
                    cursor: (9, 2),
                },
                CellRange {
                    anchor: (5, 0),
                    cursor: (5, 0),
                },
                CellRange {
                    anchor: (5, 2),
                    cursor: (5, 2),
                },
            ]
        );
    }

    #[test]
    fn only_a_one_cell_selection_counts_as_single_cell() {
        assert!(CellSelection::new(3, 4).is_single_cell());
        assert!(CellSelection::single((3, 4), (3, 4)).is_single_cell());
        assert!(!CellSelection::single((3, 4), (3, 5)).is_single_cell());
        assert!(!CellSelection::single((3, 4), (4, 4)).is_single_cell());

        // Several single-cell ranges (Ctrl+click) are not a cursor: the wheel scrolls instead.
        let mut selection = CellSelection::new(0, 0);
        selection.ranges.push(CellRange::new(5, 5));
        assert!(!selection.is_single_cell());
    }

    #[test]
    fn subtracting_a_cell_drops_a_single_cell_range() {
        let mut selection = CellSelection::single((2, 2), (2, 2));
        assert!(selection.subtract(CellRange {
            anchor: (2, 2),
            cursor: (2, 2),
        }));
        assert!(selection.ranges.is_empty());
        assert!(!selection.contains(2, 2));
    }

    #[test]
    fn subtracting_a_row_span_removes_the_row_from_select_all() {
        let mut selection = CellSelection::single((0, 0), (3, 2));
        assert!(selection.subtract(CellRange {
            anchor: (1, 0),
            cursor: (1, 2),
        }));
        assert!(!selection.contains(1, 0));
        assert!(!selection.contains(1, 2));
        assert_eq!(selection.cells().len(), 12 - 3);
    }

    #[test]
    fn subtracting_something_unselected_changes_nothing() {
        let mut selection = CellSelection::single((0, 0), (1, 1));
        assert!(!selection.subtract(CellRange {
            anchor: (5, 5),
            cursor: (5, 5),
        }));
        assert_eq!(
            selection.ranges,
            vec![CellRange {
                anchor: (0, 0),
                cursor: (1, 1),
            }]
        );
    }
}

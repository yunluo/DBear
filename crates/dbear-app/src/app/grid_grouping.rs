//! DBeaver's Grouping panel (GROUP BY) for result grids.
//!
//! Mirrors DBeaver 26.0.2's `GroupingPanel` / `GroupingResultsContainer` /
//! `GroupingColumnsContainer` / `SQLGroupingQueryGenerator` / `GroupingConfigDialog`:
//! the bottom panel holds a list of grouping attributes (columns or SQL expressions) and
//! aggregate functions (`COUNT(*)` by default), generates a `GROUP BY` query over the grid's
//! current base query (the table page's filtered `SELECT *` or a query result's statement) and
//! shows its rows in a read-only table. Its toolbar carries the default sorting picker
//! (applies when the only function is `COUNT(*)`), the "Show duplicates only (COUNT > 1)"
//! switch (`HAVING COUNT(*) > 1`), Edit / Remove / Clear columns, and the "Percent from total
//! rows" toggle (turns the extra `COUNT(*)` column into percentages of the ungrouped row
//! count).

use super::dialogs::{DIALOG_ENTRANCE, take_dialog_focus};
use super::*;
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::{Icon, IconName};
use sqlparser::ast::{Expr, SelectItem, SetExpr, Statement};
use sqlparser::parser::Parser;

/// Height of the panel band, matching the Calc panel's compact band.
const GROUPING_PANEL_HEIGHT: f32 = 230.0;
/// DBeaver's default grouping function (`SQLGroupingQueryGenerator.DEFAULT_FUNCTION`).
pub(super) const GROUPING_COUNT_FUNCTION: &str = "COUNT(*)";
/// The aggregate functions the configuration dialog offers in its add picker.
const GROUPING_DEFAULT_FUNCTIONS: [&str; 5] = ["COUNT", "SUM", "AVG", "MAX", "MIN"];
/// Width of the row-number gutter in the grouping result table.
const GROUPING_GUTTER_WIDTH: f32 = 42.0;
/// The combo value that inserts a free-form row instead of a preset expression.
const GROUPING_CUSTOM_VALUE: &str = "__custom__";
/// DBeaver's `SQLConstants.SQL2003_RESERVED_KEYWORDS` (the reserved-word set its dialects
/// load), used to decide when a grouping identifier needs quoting and when a function alias
/// needs a suffix. SQL keywords like `COUNT` are functions rather than reserved words and
/// deliberately stay out of this list.
const RESERVED_WORDS: &[&str] = &[
    "ALL",
    "ALLOCATE",
    "ALTER",
    "AND",
    "ANY",
    "ARE",
    "ARRAY",
    "AS",
    "ASENSITIVE",
    "ASYMMETRIC",
    "AT",
    "ATOMIC",
    "AUTHORIZATION",
    "BEGIN",
    "BETWEEN",
    "BINARY",
    "BOTH",
    "BY",
    "CALL",
    "CALLED",
    "CARDINALITY",
    "CASCADE",
    "CASCADED",
    "CASE",
    "CAST",
    "CHARACTER",
    "CHECK",
    "CLOSE",
    "COALESCE",
    "COLLATE",
    "COLLECT",
    "COLUMN",
    "COMMIT",
    "CONDITION",
    "CONNECT",
    "CONSTRAINT",
    "CONVERT",
    "CORR",
    "CORRESPONDING",
    "COVAR_POP",
    "COVAR_SAMP",
    "CREATE",
    "CROSS",
    "CUBE",
    "CUME_DIST",
    "CURRENT",
    "CURSOR",
    "CYCLE",
    "DAY",
    "DEALLOCATE",
    "DEC",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DENSE_RANK",
    "DEREF",
    "DESCRIBE",
    "DETERMINISTIC",
    "DISCONNECT",
    "DISTINCT",
    "DROP",
    "DYNAMIC",
    "EACH",
    "ELEMENT",
    "ELSE",
    "END",
    "END-EXEC",
    "ESCAPE",
    "EVERY",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "EXP",
    "EXTERNAL",
    "EXTRACT",
    "FALSE",
    "FETCH",
    "FILTER",
    "FOR",
    "FOREIGN",
    "FREE",
    "FROM",
    "FULL",
    "FUNCTION",
    "FUSION",
    "GET",
    "GLOBAL",
    "GRANT",
    "GROUP",
    "GROUPING",
    "HAVING",
    "HOLD",
    "HOUR",
    "IDENTITY",
    "IF",
    "IN",
    "INDEX",
    "INDICATOR",
    "INNER",
    "INOUT",
    "INSENSITIVE",
    "INSERT",
    "INTERSECT",
    "INTERSECTION",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "LANGUAGE",
    "LARGE",
    "LATERAL",
    "LEADING",
    "LEFT",
    "LIKE",
    "LN",
    "LOCAL",
    "MATCH",
    "MEMBER",
    "MERGE",
    "METHOD",
    "MINUTE",
    "MOD",
    "MODIFIES",
    "MONTH",
    "MULTISET",
    "NATIONAL",
    "NATURAL",
    "NEW",
    "NO",
    "NONE",
    "NORMALIZE",
    "NOT",
    "NULL",
    "NULLIF",
    "NUMERIC",
    "OF",
    "OLD",
    "ON",
    "ONLY",
    "OPEN",
    "OR",
    "ORDER",
    "OUT",
    "OUTER",
    "OVER",
    "OVERLAPS",
    "OVERLAY",
    "PARAMETER",
    "PARTITION",
    "POSITION",
    "PRECISION",
    "PREPARE",
    "PRIMARY",
    "PROCEDURE",
    "RANGE",
    "RANK",
    "READS",
    "REAL",
    "RECURSIVE",
    "REF",
    "REFERENCES",
    "REFERENCING",
    "RELEASE",
    "RENAME",
    "RESULT",
    "RETURN",
    "RETURNS",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROLLUP",
    "ROW",
    "ROW_NUMBER",
    "ROWS",
    "SAVEPOINT",
    "SCOPE",
    "SCROLL",
    "SEARCH",
    "SECOND",
    "SELECT",
    "SEL",
    "SENSITIVE",
    "SESSION_USER",
    "SET",
    "SIMILAR",
    "SMALLINT",
    "SOME",
    "SPECIFIC",
    "SPECIFICTYPE",
    "SQL",
    "SQLEXCEPTION",
    "SQLSTATE",
    "SQLWARNING",
    "START",
    "STATIC",
    "SUBMULTISET",
    "SYMMETRIC",
    "SYSTEM",
    "SYSTEM_USER",
    "TABLE",
    "TABLESAMPLE",
    "THEN",
    "TIMEZONE_HOUR",
    "TIMEZONE_MINUTE",
    "TO",
    "TRAILING",
    "TRANSLATE",
    "TRANSLATION",
    "TREAT",
    "TRIGGER",
    "TRUE",
    "UNION",
    "UNIQUE",
    "UNKNOWN",
    "UNNEST",
    "UPDATE",
    "USER",
    "USING",
    "VALUES",
    "VARYING",
    "WHEN",
    "WHENEVER",
    "WHERE",
    "WIDTH_BUCKET",
    "WINDOW",
    "WITH",
    "WITHIN",
    "WITHOUT",
    "YEAR",
    "NULLS",
    "FIRST",
    "LAST",
    "FOLLOWING",
    "PRECEDING",
    "UNBOUNDED",
    "LENGTH",
    "KEY",
    "LEVEL",
    "VIEW",
    "SEQUENCE",
    "SCHEMA",
    "ROLE",
    "RESTRICT",
    "ASC",
    "DESC",
    "LIMIT",
    "ABSOLUTE",
    "ACTION",
    "ADD",
    "AFTER",
    "ALWAYS",
    "ASSERTION",
    "ASSIGNMENT",
    "ATTRIBUTE",
    "ATTRIBUTES",
    "BEFORE",
    "CATALOG",
    "CHAIN",
    "CHARACTERISTICS",
    "CHARACTERS",
    "COLLATION",
    "COMMITTED",
    "CONNECTION",
    "CONSTRAINTS",
    "CONSTRUCTOR",
    "CONTAINS",
    "CONTINUE",
    "CURSOR_NAME",
    "DATA",
    "DEFAULTS",
    "DEFERRABLE",
    "DEFERRED",
    "DEFINED",
    "DEFINER",
    "DEGREE",
    "DEPTH",
    "DERIVED",
    "DESCRIPTOR",
    "DIAGNOSTICS",
    "DISPATCH",
    "DOMAIN",
    "EQUALS",
    "EXCEPTION",
    "EXCLUDE",
    "EXCLUDING",
    "FINAL",
    "FOUND",
    "GENERAL",
    "GENERATED",
    "GO",
    "GOTO",
    "GRANTED",
    "HIERARCHY",
    "IMMEDIATE",
    "IMPLEMENTATION",
    "INCLUDING",
    "INCREMENT",
    "INITIALLY",
    "INPUT",
    "INSTANCE",
    "INSTANTIABLE",
    "INVOKER",
    "ISOLATION",
    "KEY_TYPE",
    "LOCATOR",
    "MAP",
    "MATCHED",
    "MAXVALUE",
    "MINVALUE",
    "MORE",
    "MUMPS",
    "NESTING",
    "NEXT",
    "NORMALIZED",
    "OBJECT",
    "OCTETS",
    "OPTION",
    "OPTIONS",
    "ORDERING",
    "ORDINALITY",
    "OTHERS",
    "OUTPUT",
    "OVERRIDING",
    "PAD",
    "PARTIAL",
    "PATH",
    "PLACING",
    "PRESERVE",
    "PRIOR",
    "PRIVILEGES",
    "READ",
    "RELATIVE",
    "REPEATABLE",
    "RESTART",
    "ROUTINE",
    "SCALE",
    "SECTION",
    "SECURITY",
    "SELF",
    "SERIALIZABLE",
    "SESSION",
    "SETS",
    "SIZE",
    "SOURCE",
    "SPACE",
    "STATEMENT",
    "STRUCTURE",
    "STYLE",
    "TEMPORARY",
    "TIES",
    "TRANSACTION",
    "TRANSFORM",
    "TRANSFORMS",
    "TYPE",
    "UNCOMMITTED",
    "UNDER",
    "UNNAMED",
    "USAGE",
    "WORK",
    "WRITE",
    "ZONE",
    "QUALIFY",
];

/// DBeaver's default grouping sort order (`resultset.grouping.defaultSorting`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum GroupingSort {
    #[default]
    Unsorted,
    Ascending,
    Descending,
}

impl GroupingSort {
    fn sql_direction(self) -> Option<&'static str> {
        match self {
            GroupingSort::Unsorted => None,
            GroupingSort::Ascending => Some("ASC"),
            GroupingSort::Descending => Some("DESC"),
        }
    }

    fn value(self) -> &'static str {
        match self {
            GroupingSort::Unsorted => "none",
            GroupingSort::Ascending => "asc",
            GroupingSort::Descending => "desc",
        }
    }

    fn from_value(value: &str) -> Self {
        match value {
            "asc" => GroupingSort::Ascending,
            "desc" => GroupingSort::Descending,
            _ => GroupingSort::Unsorted,
        }
    }

    fn label_key(self) -> &'static str {
        match self {
            GroupingSort::Unsorted => "grid.grouping.sort_unsorted",
            GroupingSort::Ascending => "grid.grouping.sort_ascending",
            GroupingSort::Descending => "grid.grouping.sort_descending",
        }
    }
}

/// The grouping panel state of one grid.
pub(super) struct GroupingPanel {
    pub open: bool,
    /// Grouping keys: column names or SQL expressions, in display order.
    pub attributes: Vec<String>,
    /// User-visible aggregate expressions (`COUNT(*)` by default).
    pub functions: Vec<String>,
    pub show_duplicates_only: bool,
    pub default_sorting: GroupingSort,
    /// DBeaver's "Percent from total rows" extension action: appends a `COUNT(*)` column whose
    /// values are rendered as percentages of the base query's total row count.
    pub percent_of_total: bool,
    /// Selected column in the grouping result (for 移除分组列).
    pub selected_column: Option<usize>,
    pub result: Option<GroupingResult>,
    pub loading: bool,
    pub error: Option<String>,
    /// Bumped for every grouping query; a result landing after a newer query is dropped.
    pub epoch: u64,
    /// The base query text the last build ran against, so a base reload only rebuilds when the
    /// table filter or the grid's SQL actually changed.
    pub base_key: Option<String>,
    pub sort_combo: Option<Entity<ComboBox>>,
    /// The grouping result's secondary filter expression (DBeaver's grouping viewer filter
    /// bar): the staging text in the input and the applied `WHERE` expression over the grouped
    /// rows (`SELECT * FROM (<grouping query>) gbq_ WHERE ...`).
    pub filter_text: String,
    pub filter_expression: String,
    pub filter_input: Option<Entity<TextInput>>,
    /// Secondary sorting on a grouping result column: `(result column name, descending)`,
    /// applied as the grouping query's `ORDER BY` (DBeaver's grouping viewer column sorting).
    pub secondary_sort: Option<(String, bool)>,
    /// The panel's window-space rectangle `(left, top, right, bottom)` recorded during prepaint,
    /// so dragging a grid column header over the panel can add it as a grouping column.
    pub panel_bounds: Rc<RefCell<Option<(f32, f32, f32, f32)>>>,
}

impl Default for GroupingPanel {
    fn default() -> Self {
        Self {
            open: false,
            attributes: Vec::new(),
            functions: vec![GROUPING_COUNT_FUNCTION.to_string()],
            show_duplicates_only: false,
            default_sorting: GroupingSort::Unsorted,
            percent_of_total: false,
            selected_column: None,
            result: None,
            loading: false,
            error: None,
            epoch: 0,
            base_key: None,
            sort_combo: None,
            filter_text: String::new(),
            filter_expression: String::new(),
            filter_input: None,
            secondary_sort: None,
            panel_bounds: Rc::new(RefCell::new(None)),
        }
    }
}

impl GroupingPanel {
    /// Clear the grouping viewer's secondary filter and sort (DBeaver's `resetDataFilters`).
    pub(super) fn reset_view_filters(&mut self) {
        self.secondary_sort = None;
        self.filter_expression.clear();
        self.filter_text.clear();
    }
}

/// The rows and columns a grouping query returned, plus its precomputed widths.
pub(super) struct GroupingResult {
    pub columns: Vec<ColumnInfo>,
    pub rows: Arc<Vec<Vec<CellValue>>>,
    pub widths: Vec<f32>,
    /// The synthetic percent-of-total `COUNT(*)` column, when the toggle is on.
    pub percent_col: Option<usize>,
    pub percent_total: Option<f64>,
}

/// A generated grouping statement and the function aliases it selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GroupingQuery {
    pub sql: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub aliases: Vec<String>,
}

/// Strip trailing statement delimiters and whitespace, like DBeaver's query text cleanup.
pub(super) fn trim_statement(sql: &str) -> &str {
    let mut text = sql.trim();
    while let Some(stripped) = text.strip_suffix(';') {
        text = stripped.trim_end();
    }
    text
}

/// The functions actually selected: the user's list plus the synthetic percent column when the
/// "Percent from total rows" action is on (DBeaver's `manageSpecialColumns`).
pub(super) fn effective_grouping_functions(
    functions: &[String],
    percent_of_total: bool,
) -> Vec<String> {
    let mut all = functions.to_vec();
    if percent_of_total {
        all.push(GROUPING_COUNT_FUNCTION.to_string());
    }
    all
}

/// Whether the functions are exactly the single default `COUNT(*)` (DBeaver's
/// `isDefaultGrouping`), the only case the default sorting preference applies to.
pub(super) fn is_default_grouping(functions: &[String]) -> bool {
    functions.len() == 1
        && functions[0]
            .trim()
            .eq_ignore_ascii_case(GROUPING_COUNT_FUNCTION)
}

/// Whether `word` is in DBeaver's reserved-word set (used for quoting and alias suffixes).
fn is_reserved_word(word: &str) -> bool {
    RESERVED_WORDS
        .iter()
        .any(|keyword| keyword.eq_ignore_ascii_case(word))
}

/// Quote a grouping attribute the way DBeaver's `DBUtils.getQuotedIdentifier` does: already
/// quoted names stay untouched, names that need quoting (bad characters, keywords, or a case
/// that differs from how the engine stores unquoted identifiers) are wrapped in the dialect's
/// quotes, and plain lowercase identifiers stay bare.
fn quote_grouping_identifier(dialect: DriverDialect, name: &str) -> String {
    let (open, close) = dialect.identifier_quote();
    if name.len() >= 2 && name.starts_with(open) && name.ends_with(close) {
        return name.to_string();
    }
    let mut needs_quotes = name.is_empty();
    if !needs_quotes {
        let mut chars = name.chars();
        let first = chars.next().unwrap_or('_');
        if first.is_ascii_digit() {
            needs_quotes = true;
        }
    }
    if !needs_quotes {
        needs_quotes = name
            .chars()
            .any(|ch| !(ch.is_alphanumeric() || ch == '_' || ch == '$'));
    }
    if !needs_quotes {
        needs_quotes = is_reserved_word(name);
    }
    if !needs_quotes {
        match dialect {
            // PostgreSQL folds unquoted identifiers to lower case; Oracle to upper case.
            DriverDialect::Postgres => needs_quotes = name != name.to_lowercase(),
            DriverDialect::Oracle => needs_quotes = name != name.to_uppercase(),
            _ => {}
        }
    }
    if needs_quotes {
        dialect.quote_identifier(name)
    } else {
        name.to_string()
    }
}

/// `Some(true)` when `raw` parses as a plain column reference, `Some(false)` when it parses as
/// another expression (e.g. `LOWER(name)`, `a + b`), and `None` when it does not parse at all.
fn parse_grouping_expression(dialect: DriverDialect, raw: &str) -> Option<bool> {
    let dialect_object = sql::sqlparser_dialect(dialect);
    let statements = Parser::parse_sql(dialect_object.as_ref(), &format!("SELECT {raw}")).ok()?;
    if statements.len() != 1 {
        return None;
    }
    let Statement::Query(query) = &statements[0] else {
        return None;
    };
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    if select.projection.len() != 1 {
        return None;
    }
    let expr = match &select.projection[0] {
        SelectItem::UnnamedExpr(expr) => expr,
        _ => return None,
    };
    Some(matches!(
        expr,
        Expr::Identifier(_) | Expr::CompoundIdentifier(_)
    ))
}

/// Render one grouping attribute for the generated query (DBeaver's
/// `SQLGroupingAttribute.CustomAttribute.prepareSqlString`): expressions stay raw, while a
/// column reference (or an unparsable string, which is treated as an identifier) is quoted when
/// needed.
pub(super) fn prepare_grouping_attribute(dialect: DriverDialect, raw: &str) -> String {
    let trimmed = raw.trim();
    match parse_grouping_expression(dialect, trimmed) {
        Some(false) => trimmed.to_string(),
        _ => quote_grouping_identifier(dialect, trimmed),
    }
}

/// DBeaver's `makeGroupFunctionAlias`: keep letters/digits/underscores, turn `(`/`)` into `_`,
/// trim trailing underscores, lowercase; duplicate prefixes and reserved words get a `_N`
/// suffix, and an empty result falls back to `i_<index>`.
fn make_group_function_aliases(functions: &[String]) -> Vec<String> {
    let mut aliases: Vec<String> = Vec::with_capacity(functions.len());
    for (index, function) in functions.iter().enumerate() {
        let mut alias = String::new();
        for ch in function.trim().chars() {
            if ch.is_alphanumeric() || ch == '_' {
                alias.push(ch);
            } else if ch == '(' || ch == ')' {
                alias.push('_');
            }
        }
        while alias.ends_with('_') {
            alias.pop();
        }
        if alias.is_empty() {
            aliases.push(format!("i_{index}"));
            continue;
        }
        let lower = alias.to_lowercase();
        let same_prefix = aliases
            .iter()
            .filter(|existing| existing.starts_with(&lower))
            .count();
        if same_prefix > 0 || is_reserved_word(&lower) {
            alias.push('_');
            alias.push_str(&same_prefix.to_string());
        }
        aliases.push(alias.to_lowercase());
    }
    aliases
}

/// Generate the grouping query (DBeaver's `SQLGroupingQueryGenerator.generateGroupingQuery`).
///
/// `custom_query` is a query result's statement, wrapped as `FROM (<query>) src`; `table_base`
/// is a table page's filtered `SELECT * FROM ...`, rewritten in place. Either way the grid's
/// grouping columns and functions become the select list and `GROUP BY` keys.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn build_grouping_query(
    dialect: DriverDialect,
    table_base: Option<&str>,
    custom_query: Option<&str>,
    attributes: &[String],
    functions: &[String],
    show_duplicates_only: bool,
    default_sorting: GroupingSort,
) -> GroupingQuery {
    build_grouping_query_view(
        dialect,
        table_base,
        custom_query,
        attributes,
        functions,
        show_duplicates_only,
        default_sorting,
        None,
        "",
    )
}

/// [`build_grouping_query`] plus the grouping viewer's own secondary sort and filter (DBeaver's
/// `GroupingResultsContainer.rebuildGrouping` / `GroupingDataContainer.readData`): clicking a
/// grouping result header sorts the grouped rows (`ORDER BY`), and a filter expression wraps the
/// grouping query as `SELECT * FROM (<sql>) gbq_ WHERE <filter>`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_grouping_query_view(
    dialect: DriverDialect,
    table_base: Option<&str>,
    custom_query: Option<&str>,
    attributes: &[String],
    functions: &[String],
    show_duplicates_only: bool,
    default_sorting: GroupingSort,
    secondary_sort: Option<(&str, bool)>,
    filter: &str,
) -> GroupingQuery {
    let aliases = make_group_function_aliases(functions);
    let attribute_sql: Vec<String> = attributes
        .iter()
        .map(|attribute| prepare_grouping_attribute(dialect, attribute))
        .collect();
    let mut select_items: Vec<String> = attribute_sql.clone();
    for (function, alias) in functions.iter().zip(aliases.iter()) {
        select_items.push(format!("{} as {}", function.trim(), alias));
    }

    let mut sql = String::new();
    if let Some(query) = custom_query {
        let base = trim_statement(query);
        sql.push_str("SELECT ");
        sql.push_str(&select_items.join(", "));
        sql.push_str(" FROM (\n");
        sql.push_str(base);
        sql.push_str("\n) src");
    } else {
        let base = table_base.unwrap_or("");
        let rest = base.strip_prefix("SELECT * ").unwrap_or(base);
        sql.push_str("SELECT ");
        sql.push_str(&select_items.join(", "));
        if !rest.is_empty() {
            sql.push(' ');
            sql.push_str(rest);
        }
    }
    sql.push_str("\nGROUP BY ");
    sql.push_str(&attribute_sql.join(", "));
    if show_duplicates_only {
        sql.push_str("\nHAVING COUNT(*) > 1");
    }
    if let Some((column, descending)) = secondary_sort {
        sql.push_str("\nORDER BY ");
        sql.push_str(&quote_grouping_identifier(dialect, column));
        sql.push_str(if descending { " DESC" } else { " ASC" });
    } else if is_default_grouping(functions)
        && let Some(direction) = default_sorting.sql_direction()
        && let Some(alias) = aliases.last()
    {
        sql.push_str("\nORDER BY ");
        sql.push_str(alias);
        sql.push(' ');
        sql.push_str(direction);
    }
    let filter = filter.trim().trim_end_matches(';').trim_end();
    if !filter.is_empty() {
        sql = format!("SELECT * FROM (\n{sql}\n) gbq_ WHERE {filter}");
    }
    GroupingQuery { sql, aliases }
}

/// The query that counts the base rows for the "Percent from total rows" column.
pub(super) fn build_grouping_count_query(
    table_base: Option<&str>,
    custom_query: Option<&str>,
) -> String {
    if let Some(query) = custom_query {
        let base = trim_statement(query);
        format!("SELECT COUNT(*) FROM (\n{base}\n) src")
    } else if let Some(base) = table_base {
        let rest = base.strip_prefix("SELECT * ").unwrap_or(base);
        format!("SELECT COUNT(*) {rest}")
    } else {
        String::new()
    }
}

/// Format a count as a percentage of the total like Java's `DecimalFormat("0.##%")`:
/// `0.25` → `25%`, `0.1234` → `12.34%`.
pub(super) fn format_percent(value: f64, total: f64) -> String {
    if total == 0.0 {
        return "0%".to_string();
    }
    let percent = value / total * 100.0;
    let mut text = format!("{percent:.2}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text.push('%');
    text
}

/// A cell as a number for the percent-of-total transform.
fn cell_number(cell: &CellValue) -> Option<f64> {
    match cell {
        CellValue::Int(value) => Some(*value as f64),
        CellValue::Uint(value) => Some(*value as f64),
        CellValue::Float(value) => Some(*value),
        CellValue::Text(value) => value.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn grouping_sort_options() -> Vec<ComboOption> {
    [
        GroupingSort::Unsorted,
        GroupingSort::Ascending,
        GroupingSort::Descending,
    ]
    .into_iter()
    .map(|sort| ComboOption::new(sort.value(), t!(sort.label_key()).to_string()))
    .collect()
}

impl GridView {
    /// The grid's base query for grouping: a query result's statement, or a table page's
    /// filtered `SELECT *`.
    fn grouping_base_query(&self) -> (Option<String>, Option<String>) {
        if let Some(sql) = self.state.sql.as_ref() {
            (None, Some(sql.clone()))
        } else if !self.state.table.is_empty() {
            let filters = self.state.filter_conditions();
            let base = crate::session::table_base_sql(
                self.state.dialect,
                &self.state.database,
                &self.state.table,
                &filters,
                &self.state.all_columns,
            );
            (Some(base), None)
        } else {
            (None, None)
        }
    }

    fn grouping_base_key(&self) -> String {
        let (table_base, custom_query) = self.grouping_base_query();
        match (table_base, custom_query) {
            (_, Some(query)) => format!("q:{}", trim_statement(&query)),
            (Some(base), None) => format!("t:{base}"),
            (None, None) => String::new(),
        }
    }

    /// Close the grouping panel when another bottom panel takes the band.
    pub(super) fn close_grouping_panel(&mut self) {
        self.grouping.open = false;
    }

    /// Toggle the grouping panel (footer button, Ctrl+Alt+F5). Opening it takes the band below
    /// the rows: the F2 value editor is saved/closed and the Calc panel closes.
    pub(super) fn toggle_grouping_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state.key_status.is_some() || self.state.documents {
            return;
        }
        if self.grouping.open {
            self.grouping.open = false;
            cx.notify();
            return;
        }
        if self.record_view.is_some() {
            self.exit_record_view(cx);
        }
        if self.value_editor.is_some() {
            self.save_value_editor(window, cx);
        }
        self.close_calc_panel();
        self.grouping.open = true;
        let key = self.grouping_base_key();
        let stale = self.grouping.base_key.as_deref() != Some(key.as_str());
        self.grouping.base_key = Some(key);
        if !self.grouping.attributes.is_empty() && (stale || self.grouping.result.is_none()) {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    /// Re-run the grouping query when the grid's base SQL/filter changed while the panel is
    /// open (a page reload after a filter or refresh). Returns whether a query was started.
    pub(super) fn sync_grouping_with_base(&mut self, cx: &mut Context<'_, Self>) -> bool {
        if !self.grouping.open {
            return false;
        }
        let key = self.grouping_base_key();
        if self.grouping.base_key.as_deref() == Some(key.as_str()) {
            return false;
        }
        self.grouping.base_key = Some(key);
        if self.grouping.attributes.is_empty() {
            return false;
        }
        self.grouping_rebuild(cx);
        true
    }

    /// Apply the configuration dialog's grouping attributes and functions and re-run.
    pub(super) fn apply_grouping_config(
        &mut self,
        attributes: Vec<String>,
        functions: Vec<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.grouping.attributes = attributes;
        self.grouping.functions = functions;
        self.grouping.selected_column = None;
        self.grouping.result = None;
        self.grouping.error = None;
        self.grouping.reset_view_filters();
        self.sync_grouping_filter_input(cx);
        if self.grouping.open {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    fn ensure_grouping_sort_combo(&mut self, cx: &mut Context<'_, Self>) {
        if self.grouping.sort_combo.is_some() {
            return;
        }
        let theme = self.theme;
        let selected = self.grouping.default_sorting.value();
        let weak = self.self_weak.clone();
        let combo = cx.new(|cx| {
            ComboBox::new(theme, grouping_sort_options(), selected, 114.0, cx)
                .searchable(false)
                .field_width(96.0)
                .height(22.0)
                .text_size(11.0)
                .radius(6.0)
                .on_select(Rc::new(move |value, _window, cx| {
                    let sort = GroupingSort::from_value(value);
                    let _ = weak.update(cx, |grid, cx| grid.grouping_set_sort(sort, cx));
                }))
        });
        self.grouping.sort_combo = Some(combo);
    }

    /// Keep the sort picker's theme in step with an app theme switch.
    pub(super) fn sync_grouping_theme(&mut self, theme: Theme, cx: &mut Context<'_, Self>) {
        if let Some(combo) = self.grouping.sort_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
        if let Some(input) = self.grouping.filter_input.clone() {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
    }

    fn grouping_set_sort(&mut self, sort: GroupingSort, cx: &mut Context<'_, Self>) {
        if self.grouping.default_sorting == sort {
            return;
        }
        self.grouping.default_sorting = sort;
        if self.grouping.open && !self.grouping.attributes.is_empty() {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    fn grouping_toggle_duplicates(&mut self, cx: &mut Context<'_, Self>) {
        self.grouping.show_duplicates_only = !self.grouping.show_duplicates_only;
        if self.grouping.open && !self.grouping.attributes.is_empty() {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    fn grouping_toggle_percent(&mut self, cx: &mut Context<'_, Self>) {
        self.grouping.percent_of_total = !self.grouping.percent_of_total;
        if self.grouping.open && !self.grouping.attributes.is_empty() {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    fn grouping_clear(&mut self, cx: &mut Context<'_, Self>) {
        self.grouping.attributes.clear();
        self.grouping.functions = vec![GROUPING_COUNT_FUNCTION.to_string()];
        self.grouping.selected_column = None;
        self.grouping.result = None;
        self.grouping.error = None;
        self.grouping.loading = false;
        self.grouping.reset_view_filters();
        self.sync_grouping_filter_input(cx);
        self.grouping.epoch = self.grouping.epoch.wrapping_add(1);
        cx.notify();
    }

    /// Add the grid column at display index `column_index` as a grouping key (a column header
    /// dropped on the grouping panel, DBeaver's `GroupingResultsDecorator.dropColumns`).
    pub(super) fn grouping_add_attribute_from_drag(
        &mut self,
        column_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(column) = self.state.columns.get(column_index) else {
            return;
        };
        let name = quote_grouping_identifier(self.state.dialect, &column.name);
        if self.grouping.attributes.iter().any(|attr| attr == &name) {
            return;
        }
        self.grouping.attributes.push(name);
        self.grouping.selected_column = None;
        if self.grouping.open {
            self.grouping_rebuild(cx);
        }
    }

    /// A grouping result header click (DBeaver's grouping viewer column header): sort the
    /// grouped rows ascending → descending → unsorted, and keep the column selected for
    /// 移除分组列.
    fn grouping_header_click(&mut self, column: usize, cx: &mut Context<'_, Self>) {
        let Some(name) = self
            .grouping
            .result
            .as_ref()
            .and_then(|result| result.columns.get(column))
            .map(|column| column.name.clone())
        else {
            return;
        };
        self.grouping.selected_column = Some(column);
        self.grouping.secondary_sort = match self.grouping.secondary_sort.as_ref() {
            Some((current, false)) if current == &name => Some((name, true)),
            Some((current, true)) if current == &name => None,
            _ => Some((name, false)),
        };
        if self.grouping.open && !self.grouping.attributes.is_empty() {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    fn ensure_grouping_filter_input(&mut self, cx: &mut Context<'_, Self>) {
        if self.grouping.filter_input.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = self.self_weak.clone();
        let change = weak.clone();
        let submit = weak;
        let input = cx.new(|cx| {
            TextInput::new(
                theme,
                "",
                TextInputOptions {
                    placeholder: t!("grid.grouping.filter_placeholder").to_string().into(),
                    text_size: Some(12.0),
                    size: Some(gpui_kit::component::Size::XSmall),
                    // The wrapper paints the frame (brand-tinted while a filter is applied).
                    bare: true,
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change.update(cx, |grid, cx| {
                    grid.grouping.filter_text = text.to_string();
                    cx.notify();
                });
            }))
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit.update(cx, |grid, cx| grid.grouping_apply_filter(cx));
            }))
        });
        self.grouping.filter_input = Some(input);
    }

    pub(super) fn sync_grouping_filter_input(&mut self, cx: &mut Context<'_, Self>) {
        let text = self.grouping.filter_text.clone();
        if let Some(input) = self.grouping.filter_input.clone() {
            input.update(cx, |input, cx| input.set_text(text, cx));
        }
    }

    fn grouping_apply_filter(&mut self, cx: &mut Context<'_, Self>) {
        let applied = self.grouping.filter_text.trim().to_string();
        if applied == self.grouping.filter_expression {
            return;
        }
        self.grouping.filter_expression = applied;
        if self.grouping.open && !self.grouping.attributes.is_empty() {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    fn grouping_clear_filter(&mut self, cx: &mut Context<'_, Self>) {
        self.grouping.filter_text.clear();
        self.grouping.filter_expression.clear();
        self.sync_grouping_filter_input(cx);
        if self.grouping.open && !self.grouping.attributes.is_empty() {
            self.grouping_rebuild(cx);
        }
        cx.notify();
    }

    /// Whether the result column at `index` can be removed (DBeaver's `canColumnBeRemoved`:
    /// keep at least one attribute and one function).
    fn grouping_can_remove_column(&self, index: usize) -> bool {
        let attributes = self.grouping.attributes.len();
        if index < attributes {
            attributes > 1
        } else {
            let function_index = index - attributes;
            let effective =
                self.grouping.functions.len() + usize::from(self.grouping.percent_of_total);
            if self.grouping.percent_of_total && function_index == self.grouping.functions.len() {
                // The synthetic percent-of-total COUNT(*) column: removing it switches the
                // action off (DBeaver's TransformerGroupingFunctionColumn.afterDeleteAction).
                true
            } else {
                effective > 1
            }
        }
    }

    fn grouping_remove_selected_column(&mut self, cx: &mut Context<'_, Self>) {
        let Some(index) = self.grouping.selected_column else {
            return;
        };
        if !self.grouping_can_remove_column(index) {
            return;
        }
        let attributes = self.grouping.attributes.len();
        if index < attributes {
            self.grouping.attributes.remove(index);
        } else {
            let function_index = index - attributes;
            if self.grouping.percent_of_total && function_index == self.grouping.functions.len() {
                self.grouping.percent_of_total = false;
            } else if function_index < self.grouping.functions.len() {
                self.grouping.functions.remove(function_index);
            }
        }
        self.grouping.selected_column = None;
        self.grouping.reset_view_filters();
        self.sync_grouping_filter_input(cx);
        self.grouping_rebuild(cx);
    }

    fn grouping_open_config_dialog(&mut self, cx: &mut Context<'_, Self>) {
        let grid_id = self.state.id;
        let app = self.app.clone();
        // This runs inside a GridView update; the dialog opener reads the grid's columns, so it
        // must run after this update finishes.
        cx.defer(move |cx| {
            let _ = app.update(cx, |app, cx| {
                app.start_grouping_config_dialog(grid_id, cx);
            });
        });
    }

    /// Generate and run the grouping query (and the percent-of-total count when enabled).
    pub(super) fn grouping_rebuild(&mut self, cx: &mut Context<'_, Self>) {
        let (table_base, custom_query) = self.grouping_base_query();
        let base_key = self.grouping_base_key();
        self.grouping.base_key = Some(base_key);
        self.grouping.epoch = self.grouping.epoch.wrapping_add(1);
        let epoch = self.grouping.epoch;
        let functions =
            effective_grouping_functions(&self.grouping.functions, self.grouping.percent_of_total);
        if self.grouping.attributes.is_empty()
            || functions.is_empty()
            || (table_base.is_none() && custom_query.is_none())
        {
            self.grouping.result = None;
            self.grouping.loading = false;
            self.grouping.error = None;
            cx.notify();
            return;
        }
        let query = build_grouping_query_view(
            self.state.dialect,
            table_base.as_deref(),
            custom_query.as_deref(),
            &self.grouping.attributes,
            &functions,
            self.grouping.show_duplicates_only,
            self.grouping.default_sorting,
            self.grouping
                .secondary_sort
                .as_ref()
                .map(|(name, descending)| (name.as_str(), *descending)),
            &self.grouping.filter_expression,
        );
        let percent_col = self
            .grouping
            .percent_of_total
            .then(|| self.grouping.attributes.len() + functions.len() - 1);
        let count_sql = self
            .grouping
            .percent_of_total
            .then(|| build_grouping_count_query(table_base.as_deref(), custom_query.as_deref()))
            .filter(|sql| !sql.is_empty());

        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let runtime = self.runtime.clone();
        self.grouping.loading = true;
        self.grouping.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let query_database = (!database.is_empty()).then(|| database.clone());
            let query_connection = connection.clone();
            let result = match runtime
                .spawn(async move {
                    let grouped = query_connection
                        .execute_query(query_database.as_deref(), &query.sql)
                        .await?;
                    let total = match count_sql {
                        Some(count_sql) => {
                            let count_connection = connection.clone();
                            let count_database = (!database.is_empty()).then(|| database.clone());
                            let counted = count_connection
                                .execute_query(count_database.as_deref(), &count_sql)
                                .await?;
                            counted
                                .rows
                                .first()
                                .and_then(|row| row.first())
                                .and_then(cell_number)
                        }
                        None => None,
                    };
                    Ok::<_, Error>((grouped, total))
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };

            let _ = this.update(cx, |grid, cx| {
                if grid.grouping.epoch != epoch {
                    return;
                }
                grid.grouping.loading = false;
                match result {
                    Ok((query_result, total)) => {
                        let widths = compute_column_widths_with(
                            &query_result.columns,
                            &query_result.rows,
                            false,
                        );
                        grid.grouping.result = Some(GroupingResult {
                            columns: query_result.columns,
                            rows: Arc::new(query_result.rows),
                            widths,
                            percent_col,
                            percent_total: total,
                        });
                        grid.grouping.error = None;
                    }
                    Err(error) => {
                        grid.grouping.result = None;
                        grid.grouping.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn grouping_toggle(
        &self,
        id: &'static str,
        label: String,
        checked: bool,
        hint: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .h(px(22.0))
            .px(px(5.0))
            .rounded_sm()
            .cursor_pointer()
            .tooltip(ui::text_tooltip(hint))
            .when(checked, move |style| style.bg(rgb(theme.brand_muted)))
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(on_click)
            .child(ui::checkbox_box(checked, theme))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(if checked { theme.brand } else { theme.text }))
                    .whitespace_nowrap()
                    .child(label),
            )
    }

    /// The grouping panel under the grid rows. Returns `None` while the panel is closed.
    pub(super) fn render_grouping_panel(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.grouping.open {
            return None;
        }
        self.ensure_grouping_sort_combo(cx);
        self.ensure_grouping_filter_input(cx);
        let theme = self.theme;
        let grid_id = self.state.id;
        let drop_target = self
            .column_header_drag
            .as_ref()
            .is_some_and(|drag| drag.grouping_drop);
        let can_remove = self
            .grouping
            .selected_column
            .is_some_and(|index| self.grouping_can_remove_column(index));

        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .h(px(28.0))
            .px_2()
            .overflow_hidden()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                svg()
                    .path("icons/grouping.svg")
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_none()
                    .text_color(rgb(theme.brand)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.text))
                    .child(t!("grid.grouping.title").to_string()),
            );
        if let Some(combo) = self.grouping.sort_combo.clone() {
            header = header.child(
                div()
                    .id("grid-grouping-sort")
                    .w(px(114.0))
                    .flex_none()
                    .ml_1()
                    .tooltip(ui::text_tooltip(
                        t!("grid.grouping.default_sorting_hint").to_string(),
                    ))
                    .child(combo),
            );
        }
        header = header
            .child(self.grouping_toggle(
                "grid-grouping-duplicates",
                t!("grid.grouping.show_duplicates_only").to_string(),
                self.grouping.show_duplicates_only,
                t!("grid.grouping.show_duplicates_only_hint").to_string(),
                cx.listener(|this, _event, _window, cx| this.grouping_toggle_duplicates(cx)),
            ))
            .child(ui::toolbar_separator(theme))
            .child(self.grid_icon_button(
                "grid-grouping-edit",
                "icons/edit_columns.svg",
                theme.text,
                true,
                t!("grid.grouping.edit_columns").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.grouping_open_config_dialog(cx)),
            ))
            .child(self.grid_icon_button(
                "grid-grouping-remove",
                "icons/minus.svg",
                theme.danger,
                can_remove,
                t!("grid.grouping.remove_column").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.grouping_remove_selected_column(cx)),
            ))
            .child(self.grid_icon_button(
                "grid-grouping-clear",
                "icons/cross.svg",
                theme.text,
                !self.grouping.attributes.is_empty(),
                t!("grid.grouping.clear").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.grouping_clear(cx)),
            ))
            .child(ui::toolbar_separator(theme))
            .child(self.grid_icon_button(
                "grid-grouping-percent",
                "icons/percent.svg",
                if self.grouping.percent_of_total {
                    theme.primary
                } else {
                    theme.text_muted
                },
                true,
                t!("grid.grouping.percent_hint").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.grouping_toggle_percent(cx)),
            ))
            .child(div().flex_1())
            .child(self.grid_icon_button(
                "grid-grouping-close",
                "icons/cross.svg",
                theme.text_muted,
                true,
                t!("common.close").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| {
                    this.grouping.open = false;
                    cx.notify();
                }),
            ));

        let no_functions = self.grouping.functions.is_empty() && !self.grouping.percent_of_total;
        let body: AnyElement = if self.grouping.attributes.is_empty() {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .px_4()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.text))
                        .child(t!("grid.grouping.empty_title").to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.grouping.empty_hint").to_string()),
                )
                .into_any_element()
        } else if no_functions {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .px_4()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .child(t!("grid.grouping.failed").to_string())
                .into_any_element()
        } else if let Some(error) = self.grouping.error.clone() {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .px_4()
                .text_size(px(12.0))
                .text_color(rgb(theme.danger))
                .child(format!("{}: {error}", t!("grid.grouping.failed")))
                .into_any_element()
        } else if let Some(result) = self.grouping.result.as_ref() {
            self.render_grouping_result(result, grid_id, cx)
        } else {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .child(t!("grid.grouping.loading").to_string())
                .into_any_element()
        };

        let bounds_slot = Rc::clone(&self.grouping.panel_bounds);
        let mut panel = div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .h(px(GROUPING_PANEL_HEIGHT))
            .border_t_1()
            .border_color(rgb(if drop_target {
                theme.brand
            } else {
                theme.border
            }))
            .when(drop_target, |panel| panel.bg(rgb(theme.brand_muted)))
            .on_children_prepainted(move |bounds, _window, _cx| {
                let mut slot = bounds_slot.borrow_mut();
                if let Some(first) = bounds.first() {
                    let (mut left, mut top, mut right, mut bottom) = (
                        f32::from(first.left()),
                        f32::from(first.top()),
                        f32::from(first.right()),
                        f32::from(first.bottom()),
                    );
                    for bound in &bounds[1..] {
                        left = left.min(f32::from(bound.left()));
                        top = top.min(f32::from(bound.top()));
                        right = right.max(f32::from(bound.right()));
                        bottom = bottom.max(f32::from(bound.bottom()));
                    }
                    *slot = Some((left, top, right, bottom));
                } else {
                    *slot = None;
                }
            })
            .child(header);
        if !self.grouping.attributes.is_empty() {
            let filter_active = !self.grouping.filter_expression.trim().is_empty();
            let has_filter_text = !self.grouping.filter_text.trim().is_empty();
            let mut filter_bar = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_none()
                .h(px(26.0))
                .px_2()
                .bg(rgb(theme.toolbar_bg))
                .border_b_1()
                .border_color(rgb(theme.border))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(120.0))
                        .h(px(22.0))
                        .rounded_sm()
                        .bg(rgb(theme.input_bg))
                        .border_1()
                        .border_color(rgb(if filter_active {
                            theme.brand
                        } else {
                            theme.border
                        }))
                        .px(px(4.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .children(self.grouping.filter_input.clone()),
                        ),
                )
                .child(
                    div()
                        .id("grid-grouping-filter-apply")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(22.0))
                        .h(px(22.0))
                        .flex_none()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        .tooltip(ui::text_tooltip(t!("grid.apply").to_string()))
                        .on_click(
                            cx.listener(|this, _event, _window, cx| this.grouping_apply_filter(cx)),
                        )
                        .child(
                            svg()
                                .path("icons/run.svg")
                                .w(px(12.0))
                                .h(px(12.0))
                                .flex_none()
                                .text_color(rgb(theme.success)),
                        ),
                );
            if filter_active || has_filter_text {
                filter_bar = filter_bar.child(
                    div()
                        .id("grid-grouping-filter-clear")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(22.0))
                        .h(px(22.0))
                        .flex_none()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        .tooltip(ui::text_tooltip(t!("grid.filter_clear").to_string()))
                        .on_click(
                            cx.listener(|this, _event, _window, cx| this.grouping_clear_filter(cx)),
                        )
                        .child(
                            svg()
                                .path("icons/cross.svg")
                                .w(px(11.0))
                                .h(px(11.0))
                                .flex_none()
                                .text_color(rgb(theme.text_muted)),
                        ),
                );
            }
            panel = panel.child(filter_bar);
        }
        Some(panel.child(body).into_any_element())
    }

    fn render_grouping_result(
        &self,
        result: &GroupingResult,
        grid_id: u64,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let columns = &result.columns;
        let widths = &result.widths;
        let total_width: f32 = GROUPING_GUTTER_WIDTH + widths.iter().sum::<f32>();
        let selected_column = self.grouping.selected_column;
        let secondary_sort = self.grouping.secondary_sort.as_ref();

        let mut header_row = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h(px(22.0))
            .w(px(total_width))
            .bg(rgb(theme.header_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex_none()
                    .w(px(GROUPING_GUTTER_WIDTH))
                    .h_full()
                    .border_r_1()
                    .border_color(rgb(theme.border)),
            );
        for (index, column) in columns.iter().enumerate() {
            let width = widths.get(index).copied().unwrap_or(120.0);
            let selected = selected_column == Some(index);
            let sort_direction = secondary_sort
                .and_then(|(name, descending)| (name == &column.name).then_some(*descending));
            let mut label = column.name.clone();
            if result.percent_col == Some(index) {
                label.push_str(" (%)");
            }
            header_row = header_row.child(
                div()
                    .id(SharedString::from(format!(
                        "grid-grouping-col-{grid_id}-{index}"
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .w(px(width))
                    .h_full()
                    .px(px(6.0))
                    .gap_1()
                    .border_r_1()
                    .border_color(rgb(theme.grid_line))
                    .cursor_pointer()
                    .when(selected, |cell| cell.bg(rgb(theme.grid_selection_bg)))
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.grouping_header_click(index, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text))
                            .child(label),
                    )
                    .when(sort_direction.is_some(), |cell| {
                        cell.child(
                            Icon::new(if sort_direction == Some(true) {
                                IconName::SortDescending
                            } else {
                                IconName::SortAscending
                            })
                            .w(px(12.0))
                            .h(px(12.0))
                            .flex_none()
                            .text_color(rgb(theme.primary)),
                        )
                    }),
            );
        }

        let aligns: Arc<Vec<GridColumnAlign>> = Arc::new(
            columns
                .iter()
                .map(|column| grid_column_alignment_with(&column.data_type, true, true, true))
                .collect(),
        );
        let row_count = result.rows.len();
        let percent_col = result.percent_col;
        let percent_total = result.percent_total;
        let percent_unknown = total_is_unknown(result);
        let column_count = columns.len();
        let list_widths: Arc<Vec<f32>> = Arc::new(widths.clone());
        let list_rows = Arc::clone(&result.rows);
        let list = uniform_list(
            SharedString::from(format!("grid-grouping-rows-{grid_id}")),
            row_count,
            move |range, _window, _cx| {
                range
                    .map(|row_index| {
                        let row = &list_rows[row_index];
                        let background = if row_index % 2 == 0 {
                            theme.editor_bg
                        } else {
                            theme.row_alt_bg
                        };
                        let mut row_div = div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .h(px(22.0))
                            .w(px(total_width))
                            .bg(rgb(background))
                            .border_b_1()
                            .border_color(rgb(theme.grid_line))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_end()
                                    .flex_none()
                                    .w(px(GROUPING_GUTTER_WIDTH))
                                    .h_full()
                                    .pr(px(5.0))
                                    .bg(rgb(theme.header_bg))
                                    .border_r_1()
                                    .border_color(rgb(theme.border))
                                    .text_size(px(11.0))
                                    .text_color(rgb(theme.text_muted))
                                    .child((row_index + 1).to_string()),
                            );
                        for col_index in 0..column_count {
                            let width = list_widths.get(col_index).copied().unwrap_or(120.0);
                            let cell = row.get(col_index);
                            let text = if percent_col == Some(col_index) {
                                match (cell.and_then(cell_number), percent_total) {
                                    (Some(value), Some(total)) => format_percent(value, total),
                                    (Some(value), None) if percent_unknown => format!("{value}"),
                                    _ => cell
                                        .filter(|cell| !matches!(cell, CellValue::Null))
                                        .map(CellValue::as_display)
                                        .unwrap_or_default(),
                                }
                            } else {
                                cell.filter(|cell| !matches!(cell, CellValue::Null))
                                    .map(CellValue::as_display)
                                    .unwrap_or_default()
                            };
                            let align = aligns
                                .get(col_index)
                                .copied()
                                .unwrap_or(GridColumnAlign::Left);
                            let mut cell_div = div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .flex_none()
                                .w(px(width))
                                .h_full()
                                .px(px(6.0))
                                .border_r_1()
                                .border_color(rgb(theme.grid_line))
                                .text_size(px(11.5))
                                .text_color(rgb(theme.text));
                            cell_div = match align {
                                GridColumnAlign::Right => cell_div.justify_end(),
                                GridColumnAlign::Center => cell_div.justify_center(),
                                GridColumnAlign::Left => cell_div,
                            };
                            row_div = row_div
                                .child(cell_div.child(div().min_w(px(0.0)).truncate().child(text)));
                        }
                        row_div
                    })
                    .collect::<Vec<_>>()
            },
        )
        .flex_1()
        .min_h(px(0.0))
        .w_full();

        div()
            .id("grid-grouping-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_x_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(total_width))
                    .w(px(total_width))
                    .child(header_row)
                    .child(list),
            )
            .into_any_element()
    }
}

/// The percent column shows the raw count when the count query did not produce a total.
fn total_is_unknown(result: &GroupingResult) -> bool {
    result.percent_total.is_none()
}

/// The two editable lists of the grouping configuration dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum GroupingField {
    Attribute,
    Function,
}

/// One editable row of the grouping configuration dialog. The id is stable across reordering so
/// the text input's change callback always updates its own row.
pub(super) struct GroupingDialogEntry {
    pub id: u64,
    pub text: String,
    pub input: Entity<TextInput>,
}

/// The "Grouping configuration" modal state (DBeaver's `GroupingConfigDialog`).
pub(super) struct GroupingConfigDialog {
    pub grid_id: u64,
    /// The result grid's column names (already quoted), offered by the add pickers.
    pub columns: Vec<String>,
    pub attributes: Vec<GroupingDialogEntry>,
    pub functions: Vec<GroupingDialogEntry>,
    pub selected_attribute: Option<usize>,
    pub selected_function: Option<usize>,
    pub next_entry_id: u64,
    pub add_column_combo: Option<Entity<ComboBox>>,
    pub add_function_combo: Option<Entity<ComboBox>>,
    /// Clear the picker triggers on the next body render; updating a combo from inside its own
    /// selection callback would re-enter the entity.
    pub clear_column_selection: bool,
    pub clear_function_selection: bool,
}

impl GroupingConfigDialog {
    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        for entry in self.attributes.iter().chain(self.functions.iter()) {
            entry
                .input
                .update(cx, |input, cx| input.set_theme(theme, cx));
        }
        if let Some(combo) = self.add_column_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
        if let Some(combo) = self.add_function_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
    }

    fn first_input(&self) -> Option<Entity<TextInput>> {
        self.attributes
            .first()
            .or_else(|| self.functions.first())
            .map(|entry| entry.input.clone())
    }

    fn column_add_options(&self) -> Vec<ComboOption> {
        let mut options = vec![ComboOption::new(
            GROUPING_CUSTOM_VALUE,
            t!("grid.grouping.dialog.custom").to_string(),
        )];
        for column in &self.columns {
            options.push(ComboOption::new(column.clone(), column.clone()));
        }
        options
    }

    fn function_add_options(&self) -> Vec<ComboOption> {
        let mut options = vec![ComboOption::new(
            GROUPING_CUSTOM_VALUE,
            t!("grid.grouping.dialog.custom").to_string(),
        )];
        let mut columns = vec!["*".to_string()];
        columns.extend(self.columns.iter().cloned());
        for function in GROUPING_DEFAULT_FUNCTIONS {
            for column in &columns {
                let expression = format!("{function}({column})");
                options.push(ComboOption::new(expression.clone(), expression));
            }
        }
        options
    }
}

fn make_grouping_entry_input(
    theme: Theme,
    initial: String,
    weak: WeakEntity<AppView>,
    kind: GroupingField,
    entry_id: u64,
    cx: &mut Context<'_, AppView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        clearable: true,
        text_size: Some(12.0),
        ..Default::default()
    };
    cx.new(move |cx| {
        TextInput::new(theme, initial, options, cx).on_change(Rc::new(move |text, _window, cx| {
            let _ = weak.update(cx, |app, cx| {
                app.grouping_dialog_entry_changed(kind, entry_id, text, cx);
            });
        }))
    })
}

impl AppView {
    /// Open the grouping configuration dialog for `grid_id`, seeded with the grid's columns and
    /// the panel's current attributes/functions.
    pub(super) fn start_grouping_config_dialog(
        &mut self,
        grid_id: u64,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
        else {
            return;
        };
        let (columns, attributes, functions) = {
            let grid = grid.read(cx);
            let columns: Vec<String> = grid
                .state
                .columns
                .iter()
                .take(grid.state.visible_columns.max(1))
                .map(|column| quote_grouping_identifier(grid.state.dialect, &column.name))
                .collect();
            (
                columns,
                grid.grouping.attributes.clone(),
                grid.grouping.functions.clone(),
            )
        };
        if columns.is_empty() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let mut next_entry_id = 1u64;
        let mut make_entries = |kind: GroupingField, texts: Vec<String>| {
            let mut entries = Vec::with_capacity(texts.len());
            for text in texts {
                let id = next_entry_id;
                next_entry_id += 1;
                let input =
                    make_grouping_entry_input(theme, text.clone(), weak.clone(), kind, id, cx);
                entries.push(GroupingDialogEntry { id, text, input });
            }
            entries
        };
        let attributes = make_entries(GroupingField::Attribute, attributes);
        let functions = make_entries(GroupingField::Function, functions);
        self.grouping_dialog = Some(GroupingConfigDialog {
            grid_id,
            columns,
            attributes,
            functions,
            selected_attribute: None,
            selected_function: None,
            next_entry_id,
            add_column_combo: None,
            add_function_combo: None,
            clear_column_selection: false,
            clear_function_selection: false,
        });
        self.ensure_grouping_dialog_combos(cx);
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn ensure_grouping_dialog_combos(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        let weak = cx.weak_entity();
        let Some(dialog) = self.grouping_dialog.as_mut() else {
            return;
        };
        if dialog.add_column_combo.is_none() {
            let options = dialog.column_add_options();
            let placeholder = t!("grid.grouping.dialog.add_column").to_string();
            let column_weak = weak.clone();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, options, "", 140.0, cx)
                    .searchable(false)
                    .field_width(128.0)
                    .height(22.0)
                    .text_size(11.0)
                    .radius(6.0)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = column_weak.update(cx, |app, cx| {
                            app.grouping_dialog_add(GroupingField::Attribute, value, cx);
                        });
                    }))
            });
            combo.update(cx, |combo, cx| combo.set_placeholder(placeholder, cx));
            dialog.add_column_combo = Some(combo);
        }
        if dialog.add_function_combo.is_none() {
            let options = dialog.function_add_options();
            let placeholder = t!("grid.grouping.dialog.add_function").to_string();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, options, "", 160.0, cx)
                    .field_width(142.0)
                    .height(22.0)
                    .text_size(11.0)
                    .radius(6.0)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.grouping_dialog_add(GroupingField::Function, value, cx);
                        });
                    }))
            });
            combo.update(cx, |combo, cx| combo.set_placeholder(placeholder, cx));
            dialog.add_function_combo = Some(combo);
        }
    }

    fn grouping_dialog_entry_changed(
        &mut self,
        kind: GroupingField,
        entry_id: u64,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.grouping_dialog.as_mut() {
            let entries = match kind {
                GroupingField::Attribute => &mut dialog.attributes,
                GroupingField::Function => &mut dialog.functions,
            };
            if let Some(entry) = entries.iter_mut().find(|entry| entry.id == entry_id) {
                entry.text = text.to_string();
            }
        }
        cx.notify();
    }

    fn grouping_dialog_select(
        &mut self,
        kind: GroupingField,
        index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.grouping_dialog.as_mut() {
            match kind {
                GroupingField::Attribute => dialog.selected_attribute = Some(index),
                GroupingField::Function => dialog.selected_function = Some(index),
            }
        }
        cx.notify();
    }

    /// Add a row from either add picker; `__custom__` inserts an empty editable row, a preset
    /// inserts its expression/column name, then the picker's trigger is cleared.
    fn grouping_dialog_add(
        &mut self,
        kind: GroupingField,
        value: String,
        cx: &mut Context<'_, Self>,
    ) {
        let theme = self.theme;
        let weak = cx.weak_entity();
        let Some(dialog) = self.grouping_dialog.as_mut() else {
            return;
        };
        let text = if value == GROUPING_CUSTOM_VALUE {
            String::new()
        } else {
            value
        };
        let id = dialog.next_entry_id;
        dialog.next_entry_id += 1;
        let input = make_grouping_entry_input(theme, text.clone(), weak, kind, id, cx);
        let entry = GroupingDialogEntry { id, text, input };
        match kind {
            GroupingField::Attribute => {
                dialog.attributes.push(entry);
                dialog.selected_attribute = Some(dialog.attributes.len() - 1);
            }
            GroupingField::Function => {
                dialog.functions.push(entry);
                dialog.selected_function = Some(dialog.functions.len() - 1);
            }
        }
        match kind {
            GroupingField::Attribute => dialog.clear_column_selection = true,
            GroupingField::Function => dialog.clear_function_selection = true,
        }
        cx.notify();
    }

    /// Clear the add pickers' triggers after a pick (called from the dialog body render, never
    /// from inside the combo's own selection callback).
    fn sync_grouping_dialog_combos(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grouping_dialog.as_mut() else {
            return;
        };
        let clear_column = std::mem::take(&mut dialog.clear_column_selection);
        let clear_function = std::mem::take(&mut dialog.clear_function_selection);
        let column_combo = dialog.add_column_combo.clone();
        let function_combo = dialog.add_function_combo.clone();
        if clear_column && let Some(combo) = column_combo {
            combo.update(cx, |combo, cx| combo.clear_selection(cx));
        }
        if clear_function && let Some(combo) = function_combo {
            combo.update(cx, |combo, cx| combo.clear_selection(cx));
        }
    }

    fn grouping_dialog_remove(&mut self, kind: GroupingField, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grouping_dialog.as_mut() else {
            return;
        };
        let (entries, selected) = match kind {
            GroupingField::Attribute => (&mut dialog.attributes, &mut dialog.selected_attribute),
            GroupingField::Function => (&mut dialog.functions, &mut dialog.selected_function),
        };
        let Some(index) = *selected else {
            return;
        };
        if index >= entries.len() {
            return;
        }
        entries.remove(index);
        *selected = if entries.is_empty() {
            None
        } else {
            Some(index.min(entries.len() - 1))
        };
        cx.notify();
    }

    fn grouping_dialog_clear_list(&mut self, kind: GroupingField, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grouping_dialog.as_mut() else {
            return;
        };
        match kind {
            GroupingField::Attribute => {
                dialog.attributes.clear();
                dialog.selected_attribute = None;
            }
            GroupingField::Function => {
                dialog.functions.clear();
                dialog.selected_function = None;
            }
        }
        cx.notify();
    }

    fn grouping_dialog_move(
        &mut self,
        kind: GroupingField,
        delta: i32,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.grouping_dialog.as_mut() else {
            return;
        };
        let (entries, selected) = match kind {
            GroupingField::Attribute => (&mut dialog.attributes, &mut dialog.selected_attribute),
            GroupingField::Function => (&mut dialog.functions, &mut dialog.selected_function),
        };
        let Some(index) = *selected else {
            return;
        };
        let target = index as i32 + delta;
        if target < 0 || target as usize >= entries.len() {
            return;
        }
        entries.swap(index, target as usize);
        *selected = Some(target as usize);
        cx.notify();
    }

    pub(super) fn grouping_dialog_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.grouping_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    fn grouping_dialog_submit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grouping_dialog.as_ref() else {
            return;
        };
        let grid_id = dialog.grid_id;
        let attributes: Vec<String> = dialog
            .attributes
            .iter()
            .map(|entry| entry.text.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect();
        let functions: Vec<String> = dialog
            .functions
            .iter()
            .map(|entry| entry.text.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect();
        self.grouping_dialog = None;
        self.dialog_focus_done = false;
        if let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
        {
            grid.update(cx, |grid, cx| {
                grid.apply_grouping_config(attributes, functions, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn open_grouping_config_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                (
                    t!("grid.grouping.dialog.title").to_string(),
                    app.grouping_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(720.0))
                .centered()
                .content(move |content, window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.grouping_dialog_body(cx).into_any_element()
                    });
                    if content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done))
                        && let Some(input) = content_app
                            .read(cx)
                            .grouping_dialog
                            .as_ref()
                            .and_then(|dialog| dialog.first_input())
                    {
                        input.update(cx, |input, cx| input.focus_state(window, cx));
                    }
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("form.ok").to_string())
                        .cancel_text(t!("form.cancel").to_string())
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| {
                                app.grouping_dialog_submit(cx);
                            });
                            false
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.grouping_dialog_cancel(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.grouping_dialog_cancel(cx));
                })
        });
    }

    fn grouping_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_2()
            .w_full()
            .h(px(46.0))
            .child(ui::button(
                "grouping-dialog-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.grouping_dialog_cancel(cx)),
            ))
            .child(ui::button(
                "grouping-dialog-ok",
                t!("form.ok").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| this.grouping_dialog_submit(cx)),
            ))
    }

    fn grouping_dialog_body(&mut self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.sync_grouping_dialog_combos(cx);
        let Some(dialog) = self.grouping_dialog.as_ref() else {
            return div().into_any_element();
        };
        let columns_combo = dialog.add_column_combo.clone();
        let functions_combo = dialog.add_function_combo.clone();
        let columns = self.grouping_dialog_section(
            GroupingField::Attribute,
            t!("grid.grouping.dialog.columns").to_string(),
            t!("grid.grouping.dialog.empty_columns").to_string(),
            t!("grid.grouping.dialog.add_column").to_string(),
            columns_combo,
            cx,
        );
        let functions = self.grouping_dialog_section(
            GroupingField::Function,
            t!("grid.grouping.dialog.functions").to_string(),
            t!("grid.grouping.dialog.empty_functions").to_string(),
            t!("grid.grouping.dialog.add_function").to_string(),
            functions_combo,
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(columns)
            .child(functions)
            .into_any_element()
    }

    fn grouping_dialog_section(
        &self,
        kind: GroupingField,
        title: String,
        empty_label: String,
        add_hint: String,
        combo: Option<Entity<ComboBox>>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.grouping_dialog.as_ref() else {
            return div().into_any_element();
        };
        let (entries, selected) = match kind {
            GroupingField::Attribute => (&dialog.attributes, dialog.selected_attribute),
            GroupingField::Function => (&dialog.functions, dialog.selected_function),
        };
        let can_move_up = selected.is_some_and(|index| index > 0);
        let can_move_down = selected.is_some_and(|index| index + 1 < entries.len());
        let mut toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.text))
                    .child(title),
            )
            .child(div().flex_1());
        if let Some(combo) = combo {
            toolbar = toolbar.child(
                div()
                    .id(match kind {
                        GroupingField::Attribute => "grouping-dialog-add-column",
                        GroupingField::Function => "grouping-dialog-add-function",
                    })
                    .w(px(140.0))
                    .flex_none()
                    .tooltip(ui::text_tooltip(add_hint))
                    .child(combo),
            );
        }
        toolbar = toolbar
            .child(ui::plain_button(
                match kind {
                    GroupingField::Attribute => "grouping-dialog-remove-attr",
                    GroupingField::Function => "grouping-dialog-remove-fn",
                },
                "−".to_string(),
                selected.is_some(),
                theme,
                cx.listener(move |this, _event, _window, cx| this.grouping_dialog_remove(kind, cx)),
            ))
            .child(ui::plain_button(
                match kind {
                    GroupingField::Attribute => "grouping-dialog-clear-attr",
                    GroupingField::Function => "grouping-dialog-clear-fn",
                },
                t!("grid.grouping.dialog.clear").to_string(),
                !entries.is_empty(),
                theme,
                cx.listener(move |this, _event, _window, cx| {
                    this.grouping_dialog_clear_list(kind, cx)
                }),
            ))
            .child(ui::plain_button(
                match kind {
                    GroupingField::Attribute => "grouping-dialog-up-attr",
                    GroupingField::Function => "grouping-dialog-up-fn",
                },
                "↑".to_string(),
                can_move_up,
                theme,
                cx.listener(move |this, _event, _window, cx| {
                    this.grouping_dialog_move(kind, -1, cx)
                }),
            ))
            .child(ui::plain_button(
                match kind {
                    GroupingField::Attribute => "grouping-dialog-down-attr",
                    GroupingField::Function => "grouping-dialog-down-fn",
                },
                "↓".to_string(),
                can_move_down,
                theme,
                cx.listener(move |this, _event, _window, cx| {
                    this.grouping_dialog_move(kind, 1, cx)
                }),
            ));

        let mut list = div()
            .id(match kind {
                GroupingField::Attribute => "grouping-dialog-attr-list",
                GroupingField::Function => "grouping-dialog-fn-list",
            })
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .w_full()
            .h(px(128.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .overflow_y_scroll();
        if entries.is_empty() {
            list = list.child(
                div()
                    .p_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(empty_label),
            );
        } else {
            for (index, entry) in entries.iter().enumerate() {
                let is_selected = selected == Some(index);
                let icon = match kind {
                    GroupingField::Attribute => "icons/dbeaver/column.svg",
                    GroupingField::Function => "icons/function.svg",
                };
                let row_id = format!("grouping-dialog-{kind:?}-row-{}", entry.id);
                list = list.child(
                    div()
                        .id(SharedString::from(row_id))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .when(is_selected, |row| row.bg(rgb(theme.tree_selected_bg)))
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.grouping_dialog_select(kind, index, cx);
                        }))
                        .child(
                            svg()
                                .path(icon)
                                .w(px(12.0))
                                .h(px(12.0))
                                .flex_none()
                                .text_color(rgb(theme.text_muted)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(20.0))
                                .child(entry.input.clone()),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .child(toolbar)
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn grouping_query_wraps_custom_queries_and_aliases_functions() {
        let query = build_grouping_query(
            DriverDialect::Postgres,
            None,
            Some("SELECT id, name, amount FROM public.orders WHERE amount > 0;"),
            &strings(&["name"]),
            &strings(&["COUNT(*)", "SUM(amount)"]),
            false,
            GroupingSort::Unsorted,
        );
        assert_eq!(
            query.sql,
            "SELECT name, COUNT(*) as count, SUM(amount) as sum_amount FROM (\n\
             SELECT id, name, amount FROM public.orders WHERE amount > 0\n\
             ) src\nGROUP BY name"
        );
        assert_eq!(query.aliases, strings(&["count", "sum_amount"]));
    }

    #[test]
    fn grouping_query_rewrites_table_pages_with_duplicates_and_default_sorting() {
        let base = "SELECT * FROM \"public\".\"orders\" WHERE \"amount\" > 0";
        let query = build_grouping_query(
            DriverDialect::Postgres,
            Some(base),
            None,
            &strings(&["status"]),
            &strings(&["COUNT(*)"]),
            true,
            GroupingSort::Descending,
        );
        assert_eq!(
            query.sql,
            "SELECT status, COUNT(*) as count FROM \"public\".\"orders\" WHERE \"amount\" > 0\n\
             GROUP BY status\nHAVING COUNT(*) > 1\nORDER BY count DESC"
        );

        // Default sorting only applies to the single default COUNT(*) function.
        let multi = build_grouping_query(
            DriverDialect::Postgres,
            Some(base),
            None,
            &strings(&["status"]),
            &strings(&["COUNT(*)", "MAX(created_at)"]),
            false,
            GroupingSort::Ascending,
        );
        assert!(!multi.sql.contains("ORDER BY"));

        let unsorted = build_grouping_query(
            DriverDialect::Postgres,
            Some(base),
            None,
            &strings(&["status"]),
            &strings(&["COUNT(*)"]),
            false,
            GroupingSort::Unsorted,
        );
        assert!(!unsorted.sql.contains("ORDER BY"));
    }

    #[test]
    fn grouping_view_applies_secondary_sort_and_filter() {
        let base = "SELECT * FROM \"public\".\"orders\" WHERE \"amount\" > 0";
        let query = build_grouping_query_view(
            DriverDialect::Postgres,
            Some(base),
            None,
            &strings(&["status"]),
            &strings(&["COUNT(*)"]),
            false,
            GroupingSort::Descending,
            Some(("count", true)),
            "count > 2;",
        );
        assert_eq!(
            query.sql,
            "SELECT * FROM (\n\
             SELECT status, COUNT(*) as count FROM \"public\".\"orders\" WHERE \"amount\" > 0\n\
             GROUP BY status\n\
             ORDER BY count DESC\n\
             ) gbq_ WHERE count > 2"
        );

        // A secondary header sort takes precedence over the default COUNT(*) sorting.
        let sorted = build_grouping_query_view(
            DriverDialect::Postgres,
            Some(base),
            None,
            &strings(&["status"]),
            &strings(&["COUNT(*)"]),
            false,
            GroupingSort::Descending,
            Some(("status", false)),
            "",
        );
        assert!(sorted.sql.contains("ORDER BY status ASC"));
        assert!(!sorted.sql.contains("count DESC"));
        assert!(!sorted.sql.contains("gbq_"));
    }

    #[test]
    fn grouping_function_aliases_follow_dbeaver_rules() {
        assert_eq!(
            make_group_function_aliases(&strings(&[
                "COUNT(*)",
                "SUM(amount)",
                "SUM(amount)",
                "ORDER",
                "COUNT((a))",
            ])),
            vec!["count", "sum_amount", "sum_amount_1", "order_0", "count__a"]
        );
        assert_eq!(make_group_function_aliases(&strings(&["((("])), vec!["i_0"]);
    }

    #[test]
    fn grouping_attributes_quote_only_when_needed() {
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Postgres, "name"),
            "name"
        );
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Postgres, "User Name"),
            "\"User Name\""
        );
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Postgres, "order"),
            "\"order\""
        );
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Postgres, "MixedCase"),
            "\"MixedCase\""
        );
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Postgres, "lower(name)"),
            "lower(name)"
        );
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Oracle, "NAME"),
            "NAME"
        );
        assert_eq!(
            prepare_grouping_attribute(DriverDialect::Oracle, "name"),
            "\"name\""
        );
    }

    #[test]
    fn grouping_count_query_wraps_or_rewrites_the_base() {
        assert_eq!(
            build_grouping_count_query(None, Some("SELECT id FROM t;")),
            "SELECT COUNT(*) FROM (\nSELECT id FROM t\n) src"
        );
        assert_eq!(
            build_grouping_count_query(Some("SELECT * FROM t WHERE a > 1"), None),
            "SELECT COUNT(*) FROM t WHERE a > 1"
        );
    }

    #[test]
    fn percent_formatting_matches_decimal_format() {
        assert_eq!(format_percent(1.0, 4.0), "25%");
        assert_eq!(format_percent(1.0, 3.0), "33.33%");
        assert_eq!(format_percent(0.0, 5.0), "0%");
        assert_eq!(format_percent(1.0, 0.0), "0%");
        assert_eq!(format_percent(1234.0, 1000.0), "123.4%");
        assert_eq!(format_percent(5.0, 5.0), "100%");
    }
}

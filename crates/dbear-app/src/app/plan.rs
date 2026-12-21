//! PostgreSQL's `EXPLAIN` output, turned into the plan grid DBeaver shows.
//!
//! DBeaver does not display the raw `QUERY PLAN` text: it parses the plan into a tree table
//! with the columns 节点类型 / 实体 / 成本 / 行 / 时间 / 条件, one row per plan node, with the
//! condition rows folded into their node. PostgreSQL prints the plan as indented text, so the
//! parser here walks that text and rebuilds the same table.
//!
//! A plan line looks like
//!
//! ```text
//!   ->  Index Scan using train_users_pkey on train_users  (cost=0.28..8.29 rows=3 width=64) (actual time=0.007..0.009 rows=3 loops=1)
//!         Index Cond: (id < 50)
//! ```
//!
//! where the indentation gives the depth, `->` marks a child, and the following, deeper
//! indented `Label: expression` lines are the node's conditions.

use dbear_core::{CellValue, ColumnInfo, DriverDialect, QueryResult};
use rust_i18n::t;

/// One parsed plan node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PlanNode {
    /// The node type (`Seq Scan`, `Index Scan`, `Nested Loop`, ...).
    pub node_type: String,
    /// The relation or index the node reads, empty when it has none.
    pub entity: String,
    /// The estimated cost range (`0.00 - 14.12`).
    pub cost: String,
    /// The estimated row count.
    pub rows: String,
    /// The actual execution time in milliseconds, empty when the plan was not executed.
    pub time: String,
    /// The node's conditions (`Filter: (id < 50)`), one per line.
    pub condition: String,
}

/// The plan grid's columns, in DBeaver's order.
pub(super) const PLAN_COLUMNS: [&str; 6] = [
    "plan.node_type",
    "plan.entity",
    "plan.cost",
    "plan.rows",
    "plan.time",
    "plan.condition",
];

/// Parse PostgreSQL's `EXPLAIN` text into plan nodes.
///
/// The rows are the raw `QUERY PLAN` column, one entry per printed line. A line that is not a
/// plan node (an empty line, a `Planning Time:` footer) is skipped, unless it is a condition
/// line, which belongs to the node above it.
pub(super) fn parse_postgres_plan(rows: &[Vec<CellValue>]) -> Vec<PlanNode> {
    let mut nodes: Vec<PlanNode> = Vec::new();
    for row in rows {
        let Some(text) = row.first().map(CellValue::as_display) else {
            continue;
        };
        let line = text.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim_start();
        // `->` marks a child node; the node text follows it.
        let (depth, body) = match trimmed.strip_prefix("->") {
            Some(rest) => (indent, rest.trim_start()),
            None => (indent, trimmed),
        };
        if let Some(node) = parse_node(body) {
            // The depth only orders the nodes; the grid shows them in the order PostgreSQL
            // printed them, with the condition lines folded into their node.
            nodes.push(node);
            continue;
        }
        // A condition line (`Filter: …`, `Index Cond: …`, `Recheck Cond: …`) belongs to the
        // node above it.
        if let Some((label, expression)) = body.split_once(':')
            && is_condition_label(label)
            && let Some(node) = nodes.last_mut()
        {
            let condition = expression.trim();
            if node.condition.is_empty() {
                node.condition = condition.to_string();
            } else {
                node.condition.push('\n');
                node.condition.push_str(condition);
            }
            let _ = depth;
        }
    }
    nodes
}

/// Whether a label introduces a node condition (and not a node of its own).
fn is_condition_label(label: &str) -> bool {
    let label = label.trim().to_ascii_lowercase();
    label.ends_with("cond")
        || label == "filter"
        || label == "join filter"
        || label == "hash cond"
        || label == "merge cond"
        || label == "group key"
        || label == "sort key"
        || label == "output"
        || label == "conflict key"
}

/// Parse one plan node's text: `Seq Scan on train_users  (cost=…) (actual time=…)`.
///
/// A node line always carries its `(cost=…)` group; the condition and footer lines
/// (`Filter: …`, `Planning Time: …`) do not, and are therefore not nodes.
fn parse_node(body: &str) -> Option<PlanNode> {
    // The cost and the actual-time parentheses are at the end of the line.
    let (head, cost, time, rows) = split_plan_tail(body);
    if head.is_empty() || cost.is_empty() {
        return None;
    }
    let (node_type, entity) = split_node_type_and_entity(&head);
    Some(PlanNode {
        node_type,
        entity,
        cost,
        rows,
        time,
        condition: String::new(),
    })
}

/// Split a node line into its head, its cost range, its actual time and its row estimate.
fn split_plan_tail(body: &str) -> (String, String, String, String) {
    let mut cost = String::new();
    let mut time = String::new();
    let mut rows = String::new();
    let mut head_end = body.len();
    let mut rest = body;
    // The parentheses come last, so peel them off from the right.
    while let Some(open) = rest.rfind('(') {
        let close = match rest[open..].find(')') {
            Some(offset) => open + offset,
            None => break,
        };
        let inner = rest[open + 1..close].trim();
        let before = rest[..open].trim_end();
        if inner.starts_with("cost=") {
            // The estimated rows live inside the cost group: `cost=0.00..14.12 rows=3 width=64`.
            let group = inner.trim_start_matches("cost=");
            cost = format_cost(group.split_whitespace().next().unwrap_or_default());
            if rows.is_empty()
                && let Some(estimated) = group
                    .split_whitespace()
                    .find_map(|part| part.strip_prefix("rows="))
            {
                rows = estimated.to_string();
            }
            head_end = before.len();
            rest = before;
            continue;
        }
        if inner.starts_with("actual ") {
            let (actual_time, actual_rows) = parse_actual(inner.trim_start_matches("actual "));
            time = actual_time;
            if !actual_rows.is_empty() {
                rows = actual_rows;
            }
            head_end = before.len();
            rest = before;
            continue;
        }
        // An unknown parenthesised group (width=, loops=, …) is not part of the head.
        break;
    }
    (rest[..head_end].trim().to_string(), cost, time, rows)
}

/// Render a cost range (`0.00..14.12`) the way the plan grid shows it (`0.00 - 14.12`).
fn format_cost(cost: &str) -> String {
    let cost = cost.trim();
    match cost.split_once("..") {
        Some((start, end)) => format!("{start} - {end}"),
        None => cost.to_string(),
    }
}

/// The actual-time group: `time=0.007..0.009 rows=3 loops=1`.
fn parse_actual(inner: &str) -> (String, String) {
    let mut time = String::new();
    let mut rows = String::new();
    for part in inner.split_whitespace() {
        if let Some(value) = part.strip_prefix("time=") {
            time = value.split("..").next().unwrap_or(value).trim().to_string();
        } else if let Some(value) = part.strip_prefix("rows=") {
            rows = value.trim().to_string();
        }
    }
    (time, rows)
}

/// Split a node's head into its type and the relation it reads:
/// `Index Scan using train_users_pkey on train_users` → (`Index Scan`, `train_users`).
fn split_node_type_and_entity(head: &str) -> (String, String) {
    let head = head.trim();
    if let Some((before, after)) = head.rsplit_once(" on ") {
        // `Index Scan using idx` has no relation, but `Seq Scan on tbl` does.
        let entity = after.split_whitespace().next().unwrap_or("").to_string();
        let before = before.trim();
        let node_type = match before.split_once(" using ") {
            Some((kind, index)) => {
                let _ = index;
                kind.trim().to_string()
            }
            None => before.to_string(),
        };
        return (node_type, entity);
    }
    if let Some((kind, index)) = head.split_once(" using ") {
        return (kind.trim().to_string(), index.trim().to_string());
    }
    (head.to_string(), String::new())
}

/// The plan grid's columns, as the column metadata the grid needs.
pub(super) fn plan_columns() -> Vec<ColumnInfo> {
    PLAN_COLUMNS
        .iter()
        .map(|key| ColumnInfo {
            name: t!(*key).to_string(),
            data_type: "TEXT".to_string(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            generated: false,
            comment: String::new(),
            complex: None,
        })
        .collect()
}

/// The plan grid's rows: one per node, in the order PostgreSQL printed them.
pub(super) fn plan_rows(nodes: &[PlanNode]) -> Vec<Vec<CellValue>> {
    nodes
        .iter()
        .map(|node| {
            vec![
                CellValue::Text(node.node_type.clone()),
                CellValue::Text(node.entity.clone()),
                CellValue::Text(node.cost.clone()),
                CellValue::Text(node.rows.clone()),
                CellValue::Text(node.time.clone()),
                CellValue::Text(node.condition.clone()),
            ]
        })
        .collect()
}

/// The statements a plan run sends for `statement`, in the engine's own dialect.
///
/// * PostgreSQL / MySQL: `EXPLAIN <statement>`.
/// * SQLite: `EXPLAIN QUERY PLAN <statement>` — the bare `EXPLAIN` prints VM opcodes, which
///   is engine internals, not a plan.
/// * Oracle: `EXPLAIN PLAN FOR <statement>` followed by `DBMS_XPLAN.DISPLAY`, joined with `;`
///   so they run on the same pinned session (the plan table is session-private). Only the
///   second produces a result set, so the plan tab holds just the report.
/// * SQL Server: `SET SHOWPLAN_ALL ON` / statement / `SET SHOWPLAN_ALL OFF` — three
///   `;`-separated statements, because T-SQL requires the SET alone in its batch. They run on
///   the pinned session in order; the run machinery best-effort re-sends the OFF afterwards,
///   so a failed statement cannot leave the session returning plans instead of rows.
/// * `None`: the engine has no plan support (Redis, Access and ODBC gateways).
pub(super) fn explain_statements(dialect: DriverDialect, statement: &str) -> Option<String> {
    match dialect {
        DriverDialect::Postgres | DriverDialect::Mysql => Some(format!("EXPLAIN {statement}")),
        DriverDialect::Sqlite => Some(format!("EXPLAIN QUERY PLAN {statement}")),
        DriverDialect::Oracle => Some(format!(
            "EXPLAIN PLAN FOR {statement};\nSELECT * FROM TABLE(DBMS_XPLAN.DISPLAY)"
        )),
        DriverDialect::SqlServer => Some(format!(
            "SET SHOWPLAN_ALL ON;\n{statement};\nSET SHOWPLAN_ALL OFF"
        )),
        DriverDialect::Generic => None,
    }
}

/// Turn one engine's raw plan result into the DBeaver tree table, keyed by dialect.
///
/// PostgreSQL, Oracle and SQL Server print or return a tree the grid can render as the
/// 节点类型/实体/成本/行/时间/条件 table; MySQL's and SQLite's `EXPLAIN` are already
/// tabular result sets and pass through unchanged. A result that parses to no nodes (an
/// error text, an empty plan) also passes through unchanged.
pub(super) fn format_plan_result(dialect: DriverDialect, result: QueryResult) -> QueryResult {
    let nodes = match dialect {
        DriverDialect::Postgres => parse_postgres_plan(&result.rows),
        DriverDialect::Oracle => parse_oracle_plan(&result.rows),
        DriverDialect::SqlServer => parse_sqlserver_plan(&result),
        _ => Vec::new(),
    };
    if nodes.is_empty() {
        result
    } else {
        QueryResult {
            columns: plan_columns(),
            rows: plan_rows(&nodes),
            ..result
        }
    }
}

/// Parse Oracle's `DBMS_XPLAN.DISPLAY` report into plan nodes.
///
/// The report is a single text column, one line per row. The plan table rows look like
///
/// ```text
/// |   0 | SELECT STATEMENT  |      |     1 |       |     2   (0)| 00:00:01 |
/// |*  1 |  TABLE ACCESS FULL| T    |     1 |       |     2   (0)| 00:00:01 |
/// ```
///
/// and a `Predicate Information` section below lists `id - predicate` lines that fold back
/// into the node with that id.
pub(super) fn parse_oracle_plan(rows: &[Vec<CellValue>]) -> Vec<PlanNode> {
    let mut nodes: Vec<(usize, PlanNode)> = Vec::new();
    let mut in_predicates = false;
    for row in rows {
        let Some(text) = row.first().map(CellValue::as_display) else {
            continue;
        };
        let line = text.trim_end();
        let trimmed = line.trim();
        // The plan table's data rows: a leading `|`, a numeric (possibly `*`-marked) id, and
        // at least the operation/name/rows/cost cells. The header (`Id | Operation | …`) and
        // the dashed separators are skipped by the id parse.
        if let Some(rest) = trimmed.strip_prefix('|')
            && trimmed.ends_with('|')
        {
            let cells: Vec<&str> = rest.trim_end_matches('|').split('|').collect();
            let id_cell = cells.first().map(|cell| cell.trim()).unwrap_or("");
            let id_text = id_cell.trim_start_matches('*').trim();
            if let Ok(id) = id_text.parse::<usize>()
                && cells.len() >= 6
            {
                nodes.push((
                    id,
                    PlanNode {
                        node_type: cells[1].trim().to_string(),
                        entity: cells[2].trim().to_string(),
                        rows: cells[3].trim().to_string(),
                        cost: cells[5].trim().to_string(),
                        time: cells
                            .get(6)
                            .map(|cell| cell.trim().to_string())
                            .unwrap_or_default(),
                        condition: String::new(),
                    },
                ));
                continue;
            }
        }
        if trimmed.contains("Predicate Information") {
            in_predicates = true;
            continue;
        }
        // The predicate lines: `   1 - filter("ID"=1)`, folded into node 1. Note lines like
        // `   - dynamic sampling…` have no id and are skipped.
        if in_predicates
            && let Some((id_text, predicate)) = trimmed.split_once(" - ")
            && let Ok(id) = id_text.trim().parse::<usize>()
            && let Some((_, node)) = nodes.iter_mut().find(|(node_id, _)| *node_id == id)
        {
            let predicate = predicate.trim();
            if node.condition.is_empty() {
                node.condition = predicate.to_string();
            } else {
                node.condition.push('\n');
                node.condition.push_str(predicate);
            }
        }
    }
    nodes.into_iter().map(|(_, node)| node).collect()
}

/// Parse SQL Server's `SET SHOWPLAN_ALL` result set into plan nodes.
///
/// The result set is a wide table (StmtText/PhysicalOp/LogicalOp/Argument/EstimateRows/
/// TotalSubtreeCost/…); the rows come back in tree order, with the physical operator as the
/// node type and the argument carrying either the scanned object or the predicate.
pub(super) fn parse_sqlserver_plan(result: &QueryResult) -> Vec<PlanNode> {
    let stmt_text = column_index(&result.columns, "StmtText");
    let physical_op = column_index(&result.columns, "PhysicalOp");
    let logical_op = column_index(&result.columns, "LogicalOp");
    let argument = column_index(&result.columns, "Argument");
    let estimate_rows = column_index(&result.columns, "EstimateRows");
    let total_cost = column_index(&result.columns, "TotalSubtreeCost");
    let mut nodes = Vec::new();
    for row in &result.rows {
        let text = stmt_text
            .map(|index| cell_text(row, index))
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let mut node_type = physical_op
            .map(|index| cell_text(row, index))
            .filter(|text| !text.is_empty())
            .or_else(|| logical_op.map(|index| cell_text(row, index)))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| {
                // The top row has no operator: its StmtText is the statement itself.
                text.split_whitespace().next().unwrap_or("").to_string()
            });
        if node_type.is_empty() {
            node_type = text.trim().to_string();
        }
        // The argument names the scanned object (`OBJECT:([db].[dbo].[t] as [alias])`) and,
        // in the same cell, the node's predicate (`WHERE:([t].[id]=(1))`).
        let argument = argument
            .map(|index| cell_text(row, index))
            .unwrap_or_default();
        let (entity, condition) = if let Some(object) = argument.strip_prefix("OBJECT:") {
            object_parts(object)
        } else {
            (String::new(), argument)
        };
        nodes.push(PlanNode {
            node_type,
            entity,
            cost: total_cost
                .map(|index| cell_text(row, index))
                .unwrap_or_default(),
            rows: estimate_rows
                .map(|index| cell_text(row, index))
                .unwrap_or_default(),
            time: String::new(),
            condition,
        });
    }
    nodes
}

/// The plan result set's column index by (case-insensitive) name.
fn column_index(columns: &[ColumnInfo], name: &str) -> Option<usize> {
    columns
        .iter()
        .position(|column| column.name.eq_ignore_ascii_case(name))
}

/// One row cell as text; NULL and out-of-range cells are empty.
fn cell_text(row: &[CellValue], index: usize) -> String {
    match row.get(index) {
        Some(CellValue::Null) | None => String::new(),
        Some(cell) => cell.as_display(),
    }
}

/// Split `OBJECT:`'s body into the object name and the predicate that follows it in the same
/// cell: `([db].[dbo].[t] as [alias]), WHERE:(…)` → (`db.dbo.t`, `WHERE:(…)`). The name drops
/// the brackets and alias; the predicate part is empty when there is none.
fn object_parts(object: &str) -> (String, String) {
    // The spec runs to the first top-level comma (a `WHERE:`/`ON:` part follows it).
    let mut depth = 0usize;
    let mut end = object.len();
    for (index, character) in object.char_indices() {
        if character == ',' && depth == 0 {
            end = index;
            break;
        }
        if matches!(character, '(' | '[') {
            depth += 1;
        } else if matches!(character, ')' | ']') && depth > 0 {
            depth -= 1;
        }
    }
    let spec = &object[..end];
    let rest = &object[end..];
    let inner = spec.trim().trim_start_matches('(').trim_end_matches(')');
    let name = inner.split(" as ").next().unwrap_or(inner);
    (
        name.replace(['[', ']'], ""),
        rest.trim_start_matches(',').trim().to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> Vec<Vec<CellValue>> {
        lines
            .iter()
            .map(|line| vec![CellValue::Text((*line).to_string())])
            .collect()
    }

    #[test]
    fn parses_a_scan_with_a_filter() {
        let nodes = parse_postgres_plan(&rows(&[
            "Seq Scan on train_users  (cost=0.00..14.12 rows=3 width=64) (actual time=0.007..0.009 rows=3 loops=1)",
            "  Filter: (id < 50)",
        ]));
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].node_type, "Seq Scan");
        assert_eq!(nodes[0].entity, "train_users");
        assert_eq!(nodes[0].cost, "0.00 - 14.12");
        assert_eq!(nodes[0].rows, "3");
        assert_eq!(nodes[0].time, "0.007");
        assert_eq!(nodes[0].condition, "(id < 50)");
    }

    #[test]
    fn parses_an_index_scan_and_keeps_the_node_order() {
        let nodes = parse_postgres_plan(&rows(&[
            "Limit  (cost=0.28..8.30 rows=3 width=64) (actual time=0.009..0.010 rows=3 loops=1)",
            "  ->  Index Scan using train_users_pkey on train_users  (cost=0.28..8.29 rows=3 width=64) (actual time=0.008..0.010 rows=3 loops=1)",
            "        Index Cond: (id < 50)",
        ]));
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].node_type, "Limit");
        assert_eq!(nodes[0].entity, "");
        assert_eq!(nodes[1].node_type, "Index Scan");
        assert_eq!(nodes[1].entity, "train_users");
        assert_eq!(nodes[1].condition, "(id < 50)");
    }

    #[test]
    fn a_join_node_reports_both_relations() {
        let nodes = parse_postgres_plan(&rows(&[
            "Nested Loop  (cost=1.00..5.00 rows=2 width=128) (actual time=0.010..0.012 rows=2 loops=1)",
            "  ->  Seq Scan on a  (cost=0.00..1.00 rows=1 width=64) (actual time=0.002..0.002 rows=1 loops=1)",
            "  ->  Index Scan using b_pkey on b  (cost=0.28..0.30 rows=1 width=64) (actual time=0.004..0.004 rows=1 loops=1)",
            "        Index Cond: (b.id = a.id)",
        ]));
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[1].entity, "a");
        assert_eq!(nodes[2].entity, "b");
        assert_eq!(nodes[2].condition, "(b.id = a.id)");
    }

    #[test]
    fn the_footer_lines_are_skipped() {
        let nodes = parse_postgres_plan(&rows(&[
            "Seq Scan on t  (cost=0.00..1.00 rows=1 width=8)",
            "Planning Time: 0.123 ms",
        ]));
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].node_type, "Seq Scan");
    }

    #[test]
    fn a_plan_without_an_execution_has_no_time() {
        let nodes =
            parse_postgres_plan(&rows(&["Seq Scan on t  (cost=0.00..1.00 rows=1 width=8)"]));
        assert_eq!(nodes[0].time, "");
        assert_eq!(nodes[0].rows, "1");
    }

    #[test]
    fn explain_statements_match_the_dialect() {
        use dbear_core::DriverDialect;
        assert_eq!(
            explain_statements(DriverDialect::Postgres, "SELECT 1").as_deref(),
            Some("EXPLAIN SELECT 1")
        );
        assert_eq!(
            explain_statements(DriverDialect::Sqlite, "SELECT 1").as_deref(),
            Some("EXPLAIN QUERY PLAN SELECT 1")
        );
        assert_eq!(
            explain_statements(DriverDialect::Oracle, "SELECT 1").as_deref(),
            Some("EXPLAIN PLAN FOR SELECT 1;\nSELECT * FROM TABLE(DBMS_XPLAN.DISPLAY)")
        );
        let sqlserver = explain_statements(DriverDialect::SqlServer, "SELECT 1").unwrap();
        // Three batches: T-SQL requires the SET alone in its own batch.
        assert_eq!(
            sqlserver,
            "SET SHOWPLAN_ALL ON;\nSELECT 1;\nSET SHOWPLAN_ALL OFF"
        );
        assert_eq!(explain_statements(DriverDialect::Generic, "SELECT 1"), None);
    }

    #[test]
    fn parses_an_oracle_xplan_report() {
        let nodes = parse_oracle_plan(&rows(&[
            "Plan hash value: 2927627011",
            "",
            "--------------------------------------------------------------------------",
            "| Id  | Operation          | Name | Rows  | Bytes | Cost (%CPU)| Time     |",
            "--------------------------------------------------------------------------",
            "|   0 | SELECT STATEMENT   |      |     1 |       |     2   (0)| 00:00:01 |",
            "|*  1 |  TABLE ACCESS FULL | T    |     1 |       |     2   (0)| 00:00:01 |",
            "--------------------------------------------------------------------------",
            "",
            "Predicate Information (identified by operation id):",
            "---------------------------------------------------",
            "",
            "   1 - filter(\"ID\"=1)",
            "   - dynamic sampling used for this statement",
        ]));
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].node_type, "SELECT STATEMENT");
        assert_eq!(nodes[1].node_type, "TABLE ACCESS FULL");
        assert_eq!(nodes[1].entity, "T");
        assert_eq!(nodes[1].rows, "1");
        assert_eq!(nodes[1].cost, "2   (0)");
        assert_eq!(nodes[1].time, "00:00:01");
        assert_eq!(nodes[1].condition, "filter(\"ID\"=1)");
        assert_eq!(nodes[0].condition, "");
    }

    #[test]
    fn parses_a_sqlserver_showplan_all_result() {
        let text = |text: &str| CellValue::Text(text.to_string());
        let columns = |names: &[&str]| {
            names
                .iter()
                .map(|name| ColumnInfo {
                    name: (*name).to_string(),
                    data_type: String::new(),
                    nullable: false,
                    primary_key: false,
                    auto_increment: false,
                    generated: false,
                    comment: String::new(),
                    complex: None,
                })
                .collect()
        };
        let result = QueryResult {
            statement: String::new(),
            columns: columns(&[
                "StmtText",
                "PhysicalOp",
                "Argument",
                "EstimateRows",
                "TotalSubtreeCost",
            ]),
            rows: vec![
                vec![text("SELECT * FROM t WHERE id = 1")],
                vec![
                    text("  |--Table Scan(OBJECT:([db].[dbo].[t]), WHERE:([t].[id]=(1)))"),
                    text("Table Scan"),
                    text("OBJECT:([db].[dbo].[t]), WHERE:([t].[id]=(1))"),
                    text("1.0"),
                    text("0.003"),
                ],
            ],
            rows_affected: 0,
            has_result_set: true,
            last_insert_id: None,
            truncated: false,
        };
        let nodes = parse_sqlserver_plan(&result);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].node_type, "SELECT");
        assert_eq!(nodes[0].entity, "");
        assert_eq!(nodes[1].node_type, "Table Scan");
        assert_eq!(nodes[1].entity, "db.dbo.t");
        assert_eq!(nodes[1].rows, "1.0");
        assert_eq!(nodes[1].cost, "0.003");
        assert_eq!(nodes[1].condition, "WHERE:([t].[id]=(1))");
    }

    #[test]
    fn format_plan_result_rewrites_the_dialects_that_have_a_tree() {
        use dbear_core::DriverDialect;
        let raw = QueryResult {
            statement: String::new(),
            columns: Vec::new(),
            rows: rows(&["Seq Scan on t  (cost=0.00..1.00 rows=1 width=8)"]),
            rows_affected: 0,
            has_result_set: true,
            last_insert_id: None,
            truncated: false,
        };
        let formatted = format_plan_result(DriverDialect::Postgres, raw);
        assert_eq!(formatted.columns.len(), 6);
        assert_eq!(formatted.rows.len(), 1);

        // MySQL/SQLite pass through untouched; the grid already shows their tabular output.
        let raw = QueryResult {
            statement: String::new(),
            columns: Vec::new(),
            rows: Vec::new(),
            rows_affected: 0,
            has_result_set: true,
            last_insert_id: None,
            truncated: false,
        };
        assert!(
            format_plan_result(DriverDialect::Mysql, raw.clone())
                .columns
                .is_empty()
        );
    }
}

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

use rustgrid_core::{CellValue, ColumnInfo};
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
            cost = format_cost(
                group
                    .split_whitespace()
                    .next()
                    .unwrap_or_default(),
            );
            if rows.is_empty()
                && let Some(estimated) = group.split_whitespace().find_map(|part| {
                    part.strip_prefix("rows=")
                })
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
            time = value
                .split("..")
                .next()
                .unwrap_or(value)
                .trim()
                .to_string();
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
        let nodes = parse_postgres_plan(&rows(&[
            "Seq Scan on t  (cost=0.00..1.00 rows=1 width=8)",
        ]));
        assert_eq!(nodes[0].time, "");
        assert_eq!(nodes[0].rows, "1");
    }
}

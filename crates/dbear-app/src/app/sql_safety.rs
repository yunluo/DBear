//! SQL safety rules: a DBA-style pre-flight check over user-authored SQL.
//!
//! Each statement is parsed with `sqlparser` for the connection's dialect; the parsed AST
//! decides the DML rules (missing WHERE, tautological WHERE, unbounded SELECT). When parsing fails
//! the statement falls back to a comment/string-aware lexical scan for the keyword rules and the
//! simple DML shapes, and is reported as [`RuleId::Unparsed`] at the confirm level instead of being
//! silently allowed. Keyword rules (DROP/TRUNCATE/ALTER/accounts/server control/file access) run on
//! the lexical pass even when parsing succeeds, so vendor-specific statements are caught too.

use std::collections::BTreeMap;

use dbear_config::SqlSafetyLevel;
use dbear_core::DriverDialect;
use sqlparser::ast::{
    BinaryOperator, CopyTarget, Expr, ObjectType, Query, Select, SetExpr, Statement, UnaryOperator,
    Value,
};
use sqlparser::parser::Parser;

use crate::sql::sqlparser_dialect;

/// One configurable safety rule, plus the non-configurable parse-failure fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RuleId {
    UpdateWithoutWhere,
    DeleteWithoutWhere,
    WhereAlwaysTrue,
    DropDatabase,
    Truncate,
    DropObject,
    AlterTable,
    UserPrivilege,
    ServerControl,
    FileIo,
    UnboundedSelect,
    /// The statement could not be parsed; always confirm (never configurable).
    Unparsed,
}

impl RuleId {
    /// The configurable rules, in the order Options → 安全 lists them.
    pub(crate) const CONFIGURABLE: [RuleId; 11] = [
        RuleId::UpdateWithoutWhere,
        RuleId::DeleteWithoutWhere,
        RuleId::WhereAlwaysTrue,
        RuleId::DropDatabase,
        RuleId::Truncate,
        RuleId::DropObject,
        RuleId::AlterTable,
        RuleId::UserPrivilege,
        RuleId::ServerControl,
        RuleId::FileIo,
        RuleId::UnboundedSelect,
    ];

    /// Stable key used in `settings.json` (`sql_safety_rules`).
    pub(crate) fn key(self) -> &'static str {
        match self {
            RuleId::UpdateWithoutWhere => "update_without_where",
            RuleId::DeleteWithoutWhere => "delete_without_where",
            RuleId::WhereAlwaysTrue => "where_always_true",
            RuleId::DropDatabase => "drop_database",
            RuleId::Truncate => "truncate",
            RuleId::DropObject => "drop_object",
            RuleId::AlterTable => "alter_table",
            RuleId::UserPrivilege => "user_privilege",
            RuleId::ServerControl => "server_control",
            RuleId::FileIo => "file_io",
            RuleId::UnboundedSelect => "unbounded_select",
            RuleId::Unparsed => "unparsed",
        }
    }

    /// Locale key of the rule's title.
    pub(crate) fn title_key(self) -> &'static str {
        match self {
            RuleId::UpdateWithoutWhere => "safety.rule.update_without_where.title",
            RuleId::DeleteWithoutWhere => "safety.rule.delete_without_where.title",
            RuleId::WhereAlwaysTrue => "safety.rule.where_always_true.title",
            RuleId::DropDatabase => "safety.rule.drop_database.title",
            RuleId::Truncate => "safety.rule.truncate.title",
            RuleId::DropObject => "safety.rule.drop_object.title",
            RuleId::AlterTable => "safety.rule.alter_table.title",
            RuleId::UserPrivilege => "safety.rule.user_privilege.title",
            RuleId::ServerControl => "safety.rule.server_control.title",
            RuleId::FileIo => "safety.rule.file_io.title",
            RuleId::UnboundedSelect => "safety.rule.unbounded_select.title",
            RuleId::Unparsed => "safety.rule.unparsed.title",
        }
    }

    /// Locale key of the rule's one-line explanation.
    pub(crate) fn description_key(self) -> &'static str {
        match self {
            RuleId::UpdateWithoutWhere => "safety.rule.update_without_where.desc",
            RuleId::DeleteWithoutWhere => "safety.rule.delete_without_where.desc",
            RuleId::WhereAlwaysTrue => "safety.rule.where_always_true.desc",
            RuleId::DropDatabase => "safety.rule.drop_database.desc",
            RuleId::Truncate => "safety.rule.truncate.desc",
            RuleId::DropObject => "safety.rule.drop_object.desc",
            RuleId::AlterTable => "safety.rule.alter_table.desc",
            RuleId::UserPrivilege => "safety.rule.user_privilege.desc",
            RuleId::ServerControl => "safety.rule.server_control.desc",
            RuleId::FileIo => "safety.rule.file_io.desc",
            RuleId::UnboundedSelect => "safety.rule.unbounded_select.desc",
            RuleId::Unparsed => "safety.rule.unparsed.desc",
        }
    }

    /// The default level of a configurable rule (the non-configurable `Unparsed` is confirm).
    pub(crate) fn default_level(self) -> SqlSafetyLevel {
        match self {
            RuleId::UpdateWithoutWhere
            | RuleId::DeleteWithoutWhere
            | RuleId::WhereAlwaysTrue
            | RuleId::DropDatabase
            | RuleId::Truncate
            | RuleId::ServerControl => SqlSafetyLevel::Block,
            RuleId::DropObject
            | RuleId::AlterTable
            | RuleId::UserPrivilege
            | RuleId::FileIo
            | RuleId::Unparsed => SqlSafetyLevel::Confirm,
            RuleId::UnboundedSelect => SqlSafetyLevel::Off,
        }
    }

    fn configurable_index(self) -> Option<usize> {
        Self::CONFIGURABLE.iter().position(|rule| *rule == self)
    }
}

/// The resolved safety levels for one connection at one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SafetyPolicy {
    pub enabled: bool,
    /// Levels aligned with [`RuleId::CONFIGURABLE`].
    pub levels: [SqlSafetyLevel; 11],
}

impl SafetyPolicy {
    /// A disabled policy (nothing is checked).
    pub(crate) fn disabled() -> Self {
        Self {
            enabled: false,
            levels: RuleId::CONFIGURABLE.map(RuleId::default_level),
        }
    }

    /// Resolve the global settings plus the per-rule overrides (missing rules keep defaults).
    pub(crate) fn from_settings(
        enabled: bool,
        overrides: &BTreeMap<String, SqlSafetyLevel>,
    ) -> Self {
        let levels = RuleId::CONFIGURABLE.map(|rule| {
            overrides
                .get(rule.key())
                .copied()
                .unwrap_or_else(|| rule.default_level())
        });
        Self { enabled, levels }
    }

    /// Apply a connection's override: inherit follows `enabled`, enabled forces the checks on,
    /// disabled turns them off.
    pub(crate) fn for_connection(mut self, mode: dbear_core::SqlSafetyMode) -> Self {
        match mode {
            dbear_core::SqlSafetyMode::Inherit => {}
            dbear_core::SqlSafetyMode::Enabled => self.enabled = true,
            dbear_core::SqlSafetyMode::Disabled => self.enabled = false,
        }
        self
    }

    /// The effective level of `rule`; `Unparsed` is always confirm.
    pub(crate) fn level(&self, rule: RuleId) -> SqlSafetyLevel {
        match rule.configurable_index() {
            Some(index) => self.levels[index],
            None => SqlSafetyLevel::Confirm,
        }
    }
}

/// One rule match on one statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SafetyFinding {
    pub rule: RuleId,
    /// `Confirm` or `Block` (never `Off`).
    pub level: SqlSafetyLevel,
    /// 0-based index into the checked statement list.
    pub statement_index: usize,
    /// A single-line preview of the statement, for the confirmation dialog.
    pub snippet: String,
}

/// Check a run's full statement list against `policy`. An empty result means the run may proceed.
pub(crate) fn check_statements(
    statements: &[String],
    dialect: DriverDialect,
    policy: &SafetyPolicy,
) -> Vec<SafetyFinding> {
    if !policy.enabled {
        return Vec::new();
    }
    let mysql = matches!(dialect, DriverDialect::Mysql);
    let mut findings = Vec::new();
    for (index, statement) in statements.iter().enumerate() {
        if statement.trim().is_empty() {
            continue;
        }
        let snippet = statement_snippet(statement);
        let (rules, parse_failed) = evaluate_rules(statement, dialect, mysql);
        let before = findings.len();
        for rule in rules {
            let level = policy.level(rule);
            if level == SqlSafetyLevel::Off {
                continue;
            }
            findings.push(SafetyFinding {
                rule,
                level,
                statement_index: index,
                snippet: snippet.clone(),
            });
        }
        if parse_failed && findings.len() == before {
            findings.push(SafetyFinding {
                rule: RuleId::Unparsed,
                level: SqlSafetyLevel::Confirm,
                statement_index: index,
                snippet,
            });
        }
    }
    findings
}

/// Whether the statement only reads (DBeaver's `SQLSemanticProcessor.isSelectQuery` behind the
/// production connection's `confirmExecute` guard): a parsed query whose body is plain
/// `SELECT`/`VALUES` branches (a `WITH … SELECT` counts), or — for statements the parser cannot
/// read and for session/utility verbs — a known read-only keyword. Everything else
/// (INSERT/UPDATE/DELETE/DDL/commands) is data-changing and needs the production confirmation.
pub(crate) fn is_readonly_statement(sql: &str, dialect: DriverDialect, mysql: bool) -> bool {
    let words = scan_words(sql, mysql);
    if words.is_empty() {
        return true;
    }
    let top: Vec<&LexWord> = words.iter().filter(|word| word.depth == 0).collect();
    let dialect_object = sqlparser_dialect(dialect);
    let rewritten;
    // The same bracket-identifier rewrite the rule check uses (the generic `sqlparser` dialect
    // does not lex SQL Server / Access / SQLite brackets).
    let parse_input = if matches!(
        dialect,
        DriverDialect::SqlServer | DriverDialect::Sqlite | DriverDialect::Generic
    ) {
        rewritten = rewrite_bracket_identifiers(sql);
        rewritten.as_str()
    } else {
        sql
    };
    if let Ok(statements) = Parser::parse_sql(dialect_object.as_ref(), parse_input) {
        return statements.iter().all(|statement| match statement {
            Statement::Query(query) => {
                // A mutating CTE (`WITH t AS (DELETE …) SELECT …`) makes the statement
                // data-changing too, like the body's own set-expression variants.
                query.with.as_ref().is_none_or(|with| {
                    with.cte_tables
                        .iter()
                        .all(|cte| set_expr_is_readonly(&cte.query.body))
                }) && set_expr_is_readonly(&query.body)
            }
            // Session/utility verbs stay read-only; DML and DDL do not.
            _ => lexically_safe_utility(&top),
        });
    }
    // The parser cannot read the statement: only known read-only verbs pass without a
    // confirmation.
    let first = top
        .first()
        .map(|word| word.text.to_ascii_uppercase())
        .unwrap_or_default();
    matches!(first.as_str(), "SELECT" | "WITH") || lexically_safe_utility(&top)
}

/// Whether a query body's branches are all plain reads (a `WITH x AS (…) UPDATE/DELETE …` body
/// carries its statement in a set-expression variant, which is data-changing).
fn set_expr_is_readonly(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(_) | SetExpr::Values(_) | SetExpr::Table(_) => true,
        SetExpr::Query(query) => set_expr_is_readonly(&query.body),
        SetExpr::SetOperation { left, right, .. } => {
            set_expr_is_readonly(left) && set_expr_is_readonly(right)
        }
        // Update / Delete / Insert / Merge.
        _ => false,
    }
}

/// Collapse whitespace and cap the length of a statement preview.
pub(crate) fn statement_snippet(sql: &str) -> String {
    let collapsed = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    const LIMIT: usize = 240;
    if collapsed.chars().count() <= LIMIT {
        collapsed
    } else {
        let mut out: String = collapsed.chars().take(LIMIT).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Rule evaluation
// ---------------------------------------------------------------------------------------------

/// Returns the detected rules and whether the parser failed to understand the statement (the
/// caller falls back to the confirm-level `Unparsed` finding when no enabled rule matched).
fn evaluate_rules(sql: &str, dialect: DriverDialect, mysql: bool) -> (Vec<RuleId>, bool) {
    let words = scan_words(sql, mysql);
    if words.is_empty() {
        return (Vec::new(), false);
    }
    let mut rules = Vec::new();
    let top: Vec<&LexWord> = words.iter().filter(|word| word.depth == 0).collect();
    lexical_keyword_rules(&words, &top, &mut rules);

    let dialect_object = sqlparser_dialect(dialect);
    let rewritten;
    let parse_input = if matches!(
        dialect,
        DriverDialect::SqlServer | DriverDialect::Sqlite | DriverDialect::Generic
    ) {
        // `sqlparser`'s generic dialect does not lex SQL Server / Access / SQLite bracket-quoted
        // identifiers, so rewrite them as double-quoted identifiers for the parse (the original
        // statement still supplies the dialog preview).
        rewritten = rewrite_bracket_identifiers(sql);
        rewritten.as_str()
    } else {
        sql
    };
    match Parser::parse_sql(dialect_object.as_ref(), parse_input) {
        Ok(statements) if !statements.is_empty() => {
            for statement in &statements {
                evaluate_ast(statement, &mut rules);
            }
            (rules, false)
        }
        // A parse failure (or a parse that produced no statement despite having words) is never
        // silently allowed: the lexical pass still reports simple DML shapes, and the caller adds
        // `Unparsed` when nothing else matched. Plain session/transaction/utility commands the
        // parser does not know (Oracle's ALTER SESSION, SQL*Plus's SET, ...) are recognised as
        // harmless here instead of prompting on every run.
        _ => {
            lexical_dml_fallback(&top, &mut rules);
            (rules, !lexically_safe_utility(&top))
        }
    }
}

/// Plain session/transaction/utility commands that do not modify data or schema when they are
/// rejected by `sqlparser` (mostly vendor session statements such as Oracle's `ALTER SESSION`).
fn lexically_safe_utility(top: &[&LexWord]) -> bool {
    let first = top.first().map(|word| word.text.as_str()).unwrap_or("");
    let second = top.get(1).map(|word| word.text.as_str()).unwrap_or("");
    match first {
        "SET" | "SHOW" | "USE" | "DESCRIBE" | "DESC" | "COMMIT" | "ROLLBACK" | "SAVEPOINT"
        | "RELEASE" | "ANALYZE" | "VACUUM" | "PRAGMA" => true,
        "ALTER" if second == "SESSION" => true,
        "START" if second.is_empty() || matches!(second, "TRANSACTION" | "WORK") => true,
        "BEGIN" if top.len() == 1 || matches!(second, "TRANSACTION" | "WORK") => true,
        "UNLOCK" if second == "TABLES" => true,
        _ => false,
    }
}

fn add_rule(rules: &mut Vec<RuleId>, rule: RuleId) {
    if !rules.contains(&rule) {
        rules.push(rule);
    }
}

/// Rule checks that rely on the top-level keywords and work on the lexical token stream, so they
/// catch vendor-specific syntax even when the parser rejects the statement.
fn lexical_keyword_rules(words: &[LexWord], top: &[&LexWord], rules: &mut Vec<RuleId>) {
    let first = top.first().map(|word| word.text.as_str()).unwrap_or("");
    let second = top.get(1).map(|word| word.text.as_str()).unwrap_or("");
    let third = top.get(2).map(|word| word.text.as_str()).unwrap_or("");

    match first {
        "DROP" => {
            if second == "USER" && third == "MAPPING" {
                // A foreign-data-wrapper user mapping is an object, not an account.
                add_rule(rules, RuleId::DropObject);
            } else if matches!(
                second,
                "DATABASE" | "SCHEMA" | "USER" | "ROLE" | "LOGIN" | "TABLESPACE"
            ) {
                add_rule(rules, RuleId::DropDatabase);
            } else if !second.is_empty() {
                add_rule(rules, RuleId::DropObject);
            }
        }
        "TRUNCATE" => add_rule(rules, RuleId::Truncate),
        "ALTER" if second == "TABLE" => add_rule(rules, RuleId::AlterTable),
        "RENAME" if second == "TABLE" => add_rule(rules, RuleId::AlterTable),
        "GRANT" | "REVOKE" => add_rule(rules, RuleId::UserPrivilege),
        "CREATE" | "ALTER" if matches!(second, "USER" | "ROLE" | "LOGIN") => {
            if !(second == "USER" && third == "MAPPING") {
                add_rule(rules, RuleId::UserPrivilege);
            }
        }
        "FLUSH" | "SHUTDOWN" | "KILL" | "DBCC" => add_rule(rules, RuleId::ServerControl),
        "ALTER" if second == "SYSTEM" => add_rule(rules, RuleId::ServerControl),
        "SET" if global_set_target(second) => add_rule(rules, RuleId::ServerControl),
        "LOAD" if second == "DATA" => add_rule(rules, RuleId::FileIo),
        "BULK" if second == "INSERT" => add_rule(rules, RuleId::FileIo),
        "COPY" if top.iter().any(|word| word.text == "PROGRAM") => {
            add_rule(rules, RuleId::FileIo);
        }
        "SELECT" | "WITH"
            if top.windows(2).any(|pair| {
                pair[0].text == "INTO" && matches!(pair[1].text.as_str(), "OUTFILE" | "DUMPFILE")
            }) =>
        {
            add_rule(rules, RuleId::FileIo);
        }
        _ => {}
    }

    // Function-like or named server-control operations anywhere in the statement (strings and
    // comments are already stripped by the scanner).
    if words.iter().any(|word| {
        matches!(word.text.as_str(), "SP_CONFIGURE" | "XP_CMDSHELL")
            || (matches!(
                word.text.as_str(),
                "PG_TERMINATE_BACKEND" | "PG_CANCEL_BACKEND"
            ) && word.followed_by_paren)
    }) {
        add_rule(rules, RuleId::ServerControl);
    }
    if words.iter().any(|word| {
        word.text == "OPENROWSET"
            || word.text == "UTL_FILE"
            || (matches!(
                word.text.as_str(),
                "LOAD_FILE" | "PG_READ_FILE" | "PG_READ_BINARY_FILE" | "LO_IMPORT" | "LO_EXPORT"
            ) && word.followed_by_paren)
    }) {
        add_rule(rules, RuleId::FileIo);
    }
}

/// Whether a `SET` statement changes a server-global variable: `SET GLOBAL` or MySQL's
/// `SET @@GLOBAL...` / `SET PERSIST` / `SET PERSIST_ONLY` forms.
fn global_set_target(second: &str) -> bool {
    second == "GLOBAL"
        || matches!(second, "PERSIST" | "PERSIST_ONLY")
        || matches!(second, "@@GLOBAL" | "@@PERSIST" | "@@PERSIST_ONLY")
        || second.starts_with("@@GLOBAL.")
        || second.starts_with("@@PERSIST.")
        || second.starts_with("@@PERSIST_ONLY.")
}

/// Lexical fallback for the statement-shape checks when the parser rejects the SQL: leading CTE
/// words are skipped to find the first top-level DML keyword, then top-level WHERE/LIMIT keywords
/// are checked at depth 0 (a WHERE inside a subquery does not restrict the outer statement).
fn lexical_dml_fallback(top: &[&LexWord], rules: &mut Vec<RuleId>) {
    let Some((index, keyword)) = top.iter().enumerate().find_map(|(index, word)| {
        matches!(
            word.text.as_str(),
            "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE"
        )
        .then_some((index, word.text.as_str()))
    }) else {
        return;
    };
    let rest = &top[index + 1..];
    let has_where = rest.iter().any(|word| word.text == "WHERE");
    match keyword {
        "UPDATE" if !has_where => add_rule(rules, RuleId::UpdateWithoutWhere),
        "DELETE" if !has_where => add_rule(rules, RuleId::DeleteWithoutWhere),
        "SELECT" => {
            let has_from = rest.iter().any(|word| word.text == "FROM");
            let bounded = rest
                .iter()
                .any(|word| matches!(word.text.as_str(), "LIMIT" | "FETCH" | "TOP" | "WHERE"));
            if has_from && !bounded {
                add_rule(rules, RuleId::UnboundedSelect);
            }
        }
        _ => {}
    }
}

fn evaluate_ast(statement: &Statement, rules: &mut Vec<RuleId>) {
    match statement {
        Statement::Update(update) => {
            evaluate_dml(update.selection.as_ref(), RuleId::UpdateWithoutWhere, rules);
        }
        Statement::Delete(delete) => {
            evaluate_dml(delete.selection.as_ref(), RuleId::DeleteWithoutWhere, rules);
        }
        Statement::Query(query) => {
            evaluate_query_dml(&query.body, rules);
            if query_is_unbounded(query) {
                add_rule(rules, RuleId::UnboundedSelect);
            }
        }
        Statement::Truncate(_) => add_rule(rules, RuleId::Truncate),
        Statement::Drop { object_type, .. } => {
            if matches!(
                object_type,
                ObjectType::Database
                    | ObjectType::Schema
                    | ObjectType::User
                    | ObjectType::Role
                    | ObjectType::Group
            ) {
                add_rule(rules, RuleId::DropDatabase);
            } else {
                add_rule(rules, RuleId::DropObject);
            }
        }
        Statement::AlterTable(_) => add_rule(rules, RuleId::AlterTable),
        Statement::CreateUser(_)
        | Statement::AlterUser(_)
        | Statement::CreateRole(_)
        | Statement::AlterRole { .. }
        | Statement::Grant(_)
        | Statement::Revoke(_) => add_rule(rules, RuleId::UserPrivilege),
        Statement::Kill { .. } | Statement::Flush { .. } => add_rule(rules, RuleId::ServerControl),
        Statement::Copy { target, .. } => {
            if matches!(target, CopyTarget::Program { .. } | CopyTarget::File { .. }) {
                add_rule(rules, RuleId::FileIo);
            }
        }
        Statement::Explain {
            statement, analyze, ..
        } if *analyze => evaluate_ast(statement, rules),
        _ => {}
    }
}

fn evaluate_dml(selection: Option<&Expr>, without_rule: RuleId, rules: &mut Vec<RuleId>) {
    match selection {
        None => add_rule(rules, without_rule),
        Some(expr) => {
            if truth_value(expr) == Tri::True {
                add_rule(rules, RuleId::WhereAlwaysTrue);
            }
        }
    }
}

/// DML embedded in a `WITH` query body (`WITH x AS (...) UPDATE/DELETE ...`).
fn evaluate_query_dml(body: &SetExpr, rules: &mut Vec<RuleId>) {
    match body {
        SetExpr::SetOperation { left, right, .. } => {
            evaluate_query_dml(left, rules);
            evaluate_query_dml(right, rules);
        }
        SetExpr::Query(query) => evaluate_query_dml(&query.body, rules),
        SetExpr::Update(statement)
        | SetExpr::Delete(statement)
        | SetExpr::Insert(statement)
        | SetExpr::Merge(statement) => evaluate_ast(statement, rules),
        SetExpr::Select(_) | SetExpr::Values(_) | SetExpr::Table(_) => {}
    }
}

/// Whether a top-level query is an unbounded SELECT: at least one SELECT branch has a FROM, no
/// WHERE/PREWHERE and no TOP, and the query has no LIMIT/FETCH.
fn query_is_unbounded(query: &Query) -> bool {
    if query.limit_clause.is_some() || query.fetch.is_some() {
        return false;
    }
    set_expr_is_unbounded(&query.body)
}

fn set_expr_is_unbounded(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select_is_unbounded(select),
        SetExpr::Query(query) => query_is_unbounded(query),
        SetExpr::SetOperation { left, right, .. } => {
            set_expr_is_unbounded(left) || set_expr_is_unbounded(right)
        }
        _ => false,
    }
}

fn select_is_unbounded(select: &Select) -> bool {
    select.top.is_none()
        && !select.from.is_empty()
        && select.selection.is_none()
        && select.prewhere.is_none()
}

// ---------------------------------------------------------------------------------------------
// WHERE tautology (three-valued constant evaluation)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tri {
    True,
    False,
    Unknown,
}

fn tri_not(value: Tri) -> Tri {
    match value {
        Tri::True => Tri::False,
        Tri::False => Tri::True,
        Tri::Unknown => Tri::Unknown,
    }
}

fn tri_and(left: Tri, right: Tri) -> Tri {
    match (left, right) {
        (Tri::False, _) | (_, Tri::False) => Tri::False,
        (Tri::True, Tri::True) => Tri::True,
        _ => Tri::Unknown,
    }
}

fn tri_or(left: Tri, right: Tri) -> Tri {
    match (left, right) {
        (Tri::True, _) | (_, Tri::True) => Tri::True,
        (Tri::False, Tri::False) => Tri::False,
        _ => Tri::Unknown,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Const {
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
}

fn const_value(expr: &Expr) -> Option<Const> {
    match expr {
        Expr::Nested(inner) => const_value(inner),
        Expr::Value(value) => match &value.value {
            Value::Number(number, _) => number.parse::<f64>().ok().map(Const::Num),
            Value::SingleQuotedString(text)
            | Value::DoubleQuotedString(text)
            | Value::TripleSingleQuotedString(text)
            | Value::TripleDoubleQuotedString(text)
            | Value::EscapedStringLiteral(text)
            | Value::UnicodeStringLiteral(text)
            | Value::NationalStringLiteral(text) => Some(Const::Str(text.clone())),
            Value::Boolean(value) => Some(Const::Bool(*value)),
            Value::Null => Some(Const::Null),
            _ => None,
        },
        Expr::UnaryOp { op, expr } => match op {
            UnaryOperator::Plus => const_value(expr),
            UnaryOperator::Minus => match const_value(expr)? {
                Const::Num(number) => Some(Const::Num(-number)),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn same_expression(left: &Expr, right: &Expr) -> bool {
    let left = left.to_string();
    let right = right.to_string();
    let left = left.trim();
    let right = right.trim();
    // Quoted identifiers are case-sensitive (PostgreSQL folds unquoted names, never quoted
    // ones), so only unquoted expressions may be compared case-insensitively.
    let quoted = |text: &str| text.contains('"') || text.contains('`') || text.contains('[');
    if quoted(left) || quoted(right) {
        left == right
    } else {
        left.eq_ignore_ascii_case(right)
    }
}

fn compare_consts(left: &Const, op: &BinaryOperator, right: &Const) -> Tri {
    match (left, right) {
        (Const::Null, _) | (_, Const::Null) => Tri::Unknown,
        (Const::Num(a), Const::Num(b)) => compare_ordered(*a, op, *b),
        (Const::Str(a), Const::Str(b)) => match op {
            BinaryOperator::Eq => bool_tri(a == b),
            BinaryOperator::NotEq => bool_tri(a != b),
            BinaryOperator::Lt => bool_tri(a < b),
            BinaryOperator::LtEq => bool_tri(a <= b),
            BinaryOperator::Gt => bool_tri(a > b),
            BinaryOperator::GtEq => bool_tri(a >= b),
            _ => Tri::Unknown,
        },
        (Const::Bool(a), Const::Bool(b)) => match op {
            BinaryOperator::Eq => bool_tri(a == b),
            BinaryOperator::NotEq => bool_tri(a != b),
            _ => Tri::Unknown,
        },
        _ => Tri::Unknown,
    }
}

fn compare_ordered(a: f64, op: &BinaryOperator, b: f64) -> Tri {
    match op {
        BinaryOperator::Eq => bool_tri(a == b),
        BinaryOperator::NotEq => bool_tri(a != b),
        BinaryOperator::Lt => bool_tri(a < b),
        BinaryOperator::LtEq => bool_tri(a <= b),
        BinaryOperator::Gt => bool_tri(a > b),
        BinaryOperator::GtEq => bool_tri(a >= b),
        _ => Tri::Unknown,
    }
}

fn bool_tri(value: bool) -> Tri {
    if value { Tri::True } else { Tri::False }
}

/// Evaluate an expression as a WHERE condition. Unknown stands for anything that depends on row
/// data; `a = a` is treated as true (like all non-null rows, which is the DBA-relevant part).
fn truth_value(expr: &Expr) -> Tri {
    match expr {
        Expr::Nested(inner) => truth_value(inner),
        Expr::Value(value) => match &value.value {
            Value::Boolean(true) => Tri::True,
            Value::Boolean(false) => Tri::False,
            Value::Number(number, _) => match number.parse::<f64>() {
                Ok(value) if value != 0.0 => Tri::True,
                Ok(_) => Tri::False,
                Err(_) => Tri::Unknown,
            },
            _ => Tri::Unknown,
        },
        Expr::UnaryOp { op, expr } => match op {
            UnaryOperator::Not | UnaryOperator::BangNot => tri_not(truth_value(expr)),
            UnaryOperator::Plus => truth_value(expr),
            _ => Tri::Unknown,
        },
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And => tri_and(truth_value(left), truth_value(right)),
            BinaryOperator::Or => tri_or(truth_value(left), truth_value(right)),
            BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq => {
                if let (Some(a), Some(b)) = (const_value(left), const_value(right)) {
                    compare_consts(&a, op, &b)
                } else if same_expression(left, right) {
                    match op {
                        BinaryOperator::Eq | BinaryOperator::LtEq | BinaryOperator::GtEq => {
                            Tri::True
                        }
                        BinaryOperator::NotEq | BinaryOperator::Lt | BinaryOperator::Gt => {
                            Tri::False
                        }
                        _ => Tri::Unknown,
                    }
                } else {
                    Tri::Unknown
                }
            }
            _ => Tri::Unknown,
        },
        Expr::IsNull(inner) => match const_value(inner) {
            Some(Const::Null) => Tri::True,
            Some(_) => Tri::False,
            None => Tri::Unknown,
        },
        Expr::IsNotNull(inner) => match const_value(inner) {
            Some(Const::Null) => Tri::False,
            Some(_) => Tri::True,
            None => Tri::Unknown,
        },
        Expr::IsTrue(inner) => match truth_value(inner) {
            Tri::True => Tri::True,
            Tri::False | Tri::Unknown => Tri::Unknown,
        },
        Expr::IsNotTrue(inner) => match truth_value(inner) {
            Tri::True | Tri::Unknown => Tri::Unknown,
            Tri::False => Tri::True,
        },
        Expr::IsFalse(inner) => match truth_value(inner) {
            Tri::False => Tri::True,
            Tri::True | Tri::Unknown => Tri::Unknown,
        },
        Expr::IsNotFalse(inner) => match truth_value(inner) {
            Tri::False | Tri::Unknown => Tri::Unknown,
            Tri::True => Tri::True,
        },
        _ => Tri::Unknown,
    }
}

/// Rewrite `[identifier]` / `[a]]b]` bracket-quoted identifiers into double-quoted identifiers so
/// the generic `sqlparser` dialect accepts SQL Server / Access / SQLite statements. Strings,
/// comments and the other quoted forms are copied verbatim.
fn rewrite_bracket_identifiers(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < len {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                let start = i;
                i += 1;
                while i < len {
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
                out.push_str(&sql[start..i]);
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                let end = sql[i..].find('\n').map_or(len, |at| i + at);
                out.push_str(&sql[i..end]);
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = sql[i..].find('\n').map_or(len, |at| i + at);
                out.push_str(&sql[i..end]);
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = sql[i + 2..].find("*/").map_or(len, |at| i + 2 + at + 2);
                out.push_str(&sql[i..end]);
                i = end;
            }
            b'[' => {
                let mut j = i + 1;
                let mut close = None;
                while j < len {
                    if bytes[j] == b']' {
                        if bytes.get(j + 1) == Some(&b']') {
                            j += 2;
                            continue;
                        }
                        close = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(close) = close {
                    let inner = sql[i + 1..close].replace("]]", "]");
                    out.push('"');
                    for character in inner.chars() {
                        if character == '"' {
                            out.push('"');
                        }
                        out.push(character);
                    }
                    out.push('"');
                    i = close + 1;
                } else {
                    out.push('[');
                    i += 1;
                }
            }
            _ => {
                let character = sql[i..].chars().next().unwrap_or(' ');
                out.push(character);
                i += character.len_utf8();
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Lightweight lexical scanner (comments, strings and quoted identifiers stripped)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LexWord {
    text: String,
    depth: usize,
    followed_by_paren: bool,
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80
}

/// Scan unquoted words outside strings, comments and quoted identifiers, recording each word's
/// parenthesis depth and whether an opening parenthesis follows it.
fn scan_words(sql: &str, mysql: bool) -> Vec<LexWord> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let line_end = |from: usize| sql[from..].find('\n').map_or(len, |at| from + at);
    let quoted_end = |start: usize, quote: u8, backslash: bool| {
        let mut i = start + 1;
        while i < len {
            if backslash && bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == quote {
                if bytes.get(i + 1) == Some(&quote) {
                    i += 2;
                    continue;
                }
                return i + 1;
            }
            i += 1;
        }
        len
    };
    let mut words = Vec::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < len {
        let byte = bytes[i];
        match byte {
            b'\'' => {
                let escape_prefix = !mysql
                    && i >= 1
                    && matches!(bytes[i - 1], b'e' | b'E')
                    && (i < 2 || !is_word_byte(bytes[i - 2]));
                i = quoted_end(i, b'\'', mysql || escape_prefix);
            }
            b'"' => {
                // A string on MySQL, a quoted identifier elsewhere; either way not a keyword.
                i = quoted_end(i, b'"', mysql);
            }
            b'`' => i = quoted_end(i, b'`', false),
            b'[' => {
                // SQL Server / SQLite bracket-quoted identifier. PG/SQLite array subscripts are
                // skipped too, which only hides data expressions, never a clause keyword.
                i += 1;
                while i < len {
                    if bytes[i] == b']' {
                        if bytes.get(i + 1) == Some(&b']') {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => i = line_end(i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => i = line_end(i),
            b'#' if mysql => i = line_end(i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                if mysql && bytes.get(i + 2) == Some(&b'!') {
                    // MySQL executable comment (`/*!50000 DROP TABLE t */`): its content runs on
                    // the server, so only the opener is skipped and the words inside are scanned.
                    i += 3;
                } else {
                    i = sql[i + 2..].find("*/").map_or(len, |at| i + 2 + at + 2);
                }
            }
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                i = sql[i + 2..].find('}').map_or(len, |at| i + 2 + at + 1);
            }
            b'$' if !mysql => {
                let tag_end = sql[i + 1..]
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map(|at| i + 1 + at);
                match tag_end.filter(|&end| bytes.get(end) == Some(&b'$')) {
                    Some(end) => {
                        let tag = &sql[i..=end];
                        i = sql[end + 1..]
                            .find(tag)
                            .map_or(len, |at| end + 1 + at + tag.len());
                    }
                    None => i += 1,
                }
            }
            b':' if bytes
                .get(i + 1)
                .is_some_and(|byte| is_word_byte(*byte) && !byte.is_ascii_digit()) =>
            {
                i += 2;
                while i < len && is_word_byte(bytes[i]) {
                    i += 1;
                }
            }
            b'@' => {
                let start = i;
                i += 1;
                while i < len && (is_word_byte(bytes[i]) || matches!(bytes[i], b'@' | b'.')) {
                    i += 1;
                }
                // System variables (`@@GLOBAL.x` / `@@PERSIST.x`) are kept as words so `SET`
                // can recognise global-variable forms; plain `@var` parameters stay hidden.
                if sql[start..].starts_with("@@") {
                    words.push(LexWord {
                        text: sql[start..i].to_ascii_uppercase(),
                        depth,
                        followed_by_paren: false,
                    });
                }
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'0'..=b'9' => {
                i += 1;
                while i < len && (is_word_byte(bytes[i]) || bytes[i] == b'.') {
                    i += 1;
                }
            }
            byte if is_word_byte(byte) => {
                let start = i;
                while i < len && is_word_byte(bytes[i]) {
                    i += 1;
                }
                let text = sql[start..i].to_ascii_uppercase();
                let mut look = i;
                while look < len && bytes[look].is_ascii_whitespace() {
                    look += 1;
                }
                let followed_by_paren = bytes.get(look) == Some(&b'(');
                words.push(LexWord {
                    text,
                    depth,
                    followed_by_paren,
                });
            }
            _ => i += 1,
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy_with(overrides: &[(&str, SqlSafetyLevel)]) -> SafetyPolicy {
        let mut map = BTreeMap::new();
        for (key, level) in overrides {
            map.insert((*key).to_string(), *level);
        }
        SafetyPolicy::from_settings(true, &map)
    }

    fn default_policy() -> SafetyPolicy {
        SafetyPolicy::from_settings(true, &BTreeMap::new())
    }

    fn findings_for(sql: &str, dialect: DriverDialect) -> Vec<RuleId> {
        let statements = vec![sql.to_string()];
        check_statements(&statements, dialect, &default_policy())
            .into_iter()
            .map(|finding| finding.rule)
            .collect()
    }

    #[test]
    fn production_readonly_detection_follows_dbeavers_is_select_query() {
        let dialect = DriverDialect::Postgres;
        assert!(super::is_readonly_statement(
            "SELECT * FROM users WHERE id = 1",
            dialect,
            false
        ));
        assert!(super::is_readonly_statement(
            "WITH t AS (SELECT 1) SELECT * FROM t",
            dialect,
            false
        ));
        assert!(!super::is_readonly_statement(
            "UPDATE users SET name = 'x'",
            dialect,
            false
        ));
        assert!(!super::is_readonly_statement(
            "DELETE FROM users",
            dialect,
            false
        ));
        // A mutating CTE makes the statement data-changing.
        assert!(!super::is_readonly_statement(
            "WITH gone AS (DELETE FROM users RETURNING *) SELECT * FROM gone",
            dialect,
            false
        ));
        assert!(!super::is_readonly_statement(
            "DROP TABLE users",
            dialect,
            false
        ));
        assert!(!super::is_readonly_statement(
            "CREATE TABLE t (id int)",
            dialect,
            false
        ));
        assert!(
            super::is_readonly_statement(
                "INSERT INTO t (id) VALUES (1) RETURNING id",
                dialect,
                false
            ) == false
        );
        // Session/utility statements never need the production confirmation.
        assert!(super::is_readonly_statement(
            "SET search_path TO public",
            dialect,
            false
        ));
        assert!(super::is_readonly_statement(
            "SHOW TABLES",
            DriverDialect::Mysql,
            false
        ));
        // Statements the parser cannot read: known read-only verbs pass, the rest stay dangerous.
        assert!(super::is_readonly_statement(
            "PRAGMA table_info(users)",
            DriverDialect::Sqlite,
            false
        ));
        assert!(!super::is_readonly_statement(
            "EXEC my_procedure",
            dialect,
            false
        ));
    }

    #[test]
    fn update_and_delete_without_where_are_blocked() {
        for dialect in [
            DriverDialect::Postgres,
            DriverDialect::Mysql,
            DriverDialect::Sqlite,
            DriverDialect::SqlServer,
            DriverDialect::Generic,
        ] {
            assert!(
                findings_for("UPDATE users SET name = 'x'", dialect)
                    .contains(&RuleId::UpdateWithoutWhere)
            );
            assert!(
                findings_for("DELETE FROM users", dialect).contains(&RuleId::DeleteWithoutWhere)
            );
            // A WHERE in a subquery does not restrict the outer table.
            assert!(
                findings_for(
                    "UPDATE users SET name = (SELECT max(name) FROM other WHERE id = 1)",
                    dialect
                )
                .contains(&RuleId::UpdateWithoutWhere)
            );
        }
    }

    #[test]
    fn where_clause_prevents_the_without_where_rule() {
        let rules = findings_for("DELETE FROM users WHERE id = 1", DriverDialect::Postgres);
        assert!(!rules.contains(&RuleId::DeleteWithoutWhere));
        assert!(!rules.contains(&RuleId::WhereAlwaysTrue));
    }

    #[test]
    fn tautological_where_is_detected() {
        for sql in [
            "DELETE FROM users WHERE 1 = 1",
            "DELETE FROM users WHERE TRUE",
            "DELETE FROM users WHERE 'a' = 'a'",
            "DELETE FROM users WHERE id = id",
            "DELETE FROM users WHERE 1 = 1 OR id = 5",
            "DELETE FROM users WHERE id = 5 OR 1 = 1",
            "UPDATE users SET active = 0 WHERE (2 > 1)",
            "UPDATE users SET active = 0 WHERE NOT FALSE",
            "DELETE FROM users WHERE NULL IS NULL",
            r#"DELETE FROM users WHERE "id" = "id""#,
            "DELETE FROM users WHERE id = ID",
        ] {
            assert!(
                findings_for(sql, DriverDialect::Postgres).contains(&RuleId::WhereAlwaysTrue),
                "expected tautology for {sql}"
            );
        }
    }

    #[test]
    fn real_conditions_are_not_tautologies() {
        for sql in [
            "DELETE FROM users WHERE id = 5",
            "DELETE FROM users WHERE 1 = 1 AND id = 5",
            "DELETE FROM users WHERE id = 1 OR name = 'a'",
            "UPDATE users SET active = 0 WHERE id IS NOT NULL",
            "DELETE FROM users WHERE 1 = 2",
            // Quoted identifiers are case-sensitive: `"Name"` and `"name"` are different
            // columns in PostgreSQL, not a tautology.
            r#"DELETE FROM users WHERE "Name" = "name""#,
        ] {
            let rules = findings_for(sql, DriverDialect::Postgres);
            assert!(
                !rules.contains(&RuleId::WhereAlwaysTrue),
                "unexpected tautology for {sql}"
            );
        }
    }

    #[test]
    fn drop_truncate_alter_and_account_statements_map_to_rules() {
        let dialect = DriverDialect::Postgres;
        assert!(
            findings_for("DROP DATABASE prod", dialect).contains(&RuleId::DropDatabase),
            "DROP DATABASE"
        );
        assert!(
            findings_for("DROP SCHEMA public CASCADE", dialect).contains(&RuleId::DropDatabase)
        );
        assert!(findings_for("DROP USER bob", dialect).contains(&RuleId::DropDatabase));
        assert!(findings_for("DROP ROLE bob", dialect).contains(&RuleId::DropDatabase));
        assert!(findings_for("DROP TABLE users", dialect).contains(&RuleId::DropObject));
        assert!(findings_for("DROP VIEW v_users", dialect).contains(&RuleId::DropObject));
        assert!(findings_for("TRUNCATE TABLE users", dialect).contains(&RuleId::Truncate));
        assert!(
            findings_for("ALTER TABLE users DROP COLUMN name", dialect)
                .contains(&RuleId::AlterTable)
        );
        assert!(
            findings_for("GRANT SELECT ON users TO bob", dialect).contains(&RuleId::UserPrivilege)
        );
        assert!(findings_for("CREATE USER bob", dialect).contains(&RuleId::UserPrivilege));
        assert!(findings_for("ALTER ROLE bob SUPERUSER", dialect).contains(&RuleId::UserPrivilege));
    }

    #[test]
    fn server_control_and_file_access_are_detected() {
        assert!(
            findings_for(
                "ALTER SYSTEM SET max_connections = 100",
                DriverDialect::Postgres
            )
            .contains(&RuleId::ServerControl)
        );
        assert!(
            findings_for("SET GLOBAL max_connections = 100", DriverDialect::Mysql)
                .contains(&RuleId::ServerControl)
        );
        assert!(findings_for("KILL 42", DriverDialect::Mysql).contains(&RuleId::ServerControl));
        assert!(
            findings_for("SELECT pg_terminate_backend(42)", DriverDialect::Postgres)
                .contains(&RuleId::ServerControl)
        );
        assert!(
            findings_for("EXEC xp_cmdshell 'whoami'", DriverDialect::SqlServer)
                .contains(&RuleId::ServerControl)
        );
        assert!(
            findings_for("DBCC CHECKDB", DriverDialect::SqlServer).contains(&RuleId::ServerControl)
        );
        assert!(
            findings_for(
                "LOAD DATA INFILE '/tmp/a.csv' INTO TABLE t",
                DriverDialect::Mysql
            )
            .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for(
                "SELECT * FROM t INTO OUTFILE '/tmp/a.csv'",
                DriverDialect::Mysql
            )
            .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for(
                "COPY t FROM PROGRAM 'cat /etc/passwd'",
                DriverDialect::Postgres
            )
            .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for("BULK INSERT t FROM 'c:\\a.csv'", DriverDialect::SqlServer)
                .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for(
                "SELECT * FROM OPENROWSET('x', 'y')",
                DriverDialect::SqlServer
            )
            .contains(&RuleId::FileIo)
        );
        // Server-side file read/write through PostgreSQL COPY files and helper functions.
        assert!(
            findings_for("COPY users FROM '/etc/passwd'", DriverDialect::Postgres)
                .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for("COPY users TO '/tmp/users.csv'", DriverDialect::Postgres)
                .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for(
                "SELECT pg_read_file('/etc/passwd')",
                DriverDialect::Postgres
            )
            .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for(
                "SELECT pg_catalog.pg_read_binary_file('/etc/passwd')",
                DriverDialect::Postgres
            )
            .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for("SELECT lo_import('/etc/passwd')", DriverDialect::Postgres)
                .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for("SELECT LOAD_FILE('/etc/passwd')", DriverDialect::Mysql)
                .contains(&RuleId::FileIo)
        );
        assert!(
            findings_for(
                "SELECT utl_file.fopen('DIR', 'a.txt', 'R') FROM dual",
                DriverDialect::Oracle
            )
            .contains(&RuleId::FileIo)
        );
        // STDIN/STDOUT read/write through the client protocol, not a server file.
        assert!(
            !findings_for("COPY users FROM STDIN", DriverDialect::Postgres)
                .contains(&RuleId::FileIo)
        );
        assert!(
            !findings_for("COPY users TO STDOUT", DriverDialect::Postgres)
                .contains(&RuleId::FileIo)
        );
    }

    #[test]
    fn global_variable_forms_are_server_control() {
        for sql in [
            "SET GLOBAL max_connections = 100",
            "SET @@GLOBAL.max_connections = 100",
            "SET @@global.max_connections = 100",
            "SET PERSIST max_connections = 100",
            "SET PERSIST_ONLY max_connections = 100",
            "SET @@PERSIST.max_connections = 100",
            "SET @@PERSIST_ONLY.max_connections = 100",
        ] {
            assert!(
                findings_for(sql, DriverDialect::Mysql).contains(&RuleId::ServerControl),
                "expected ServerControl for {sql}"
            );
        }
        // Session-scoped variables are not instance administration.
        for sql in [
            "SET SESSION max_connections = 100",
            "SET @@SESSION.sql_mode = ''",
            "SET NAMES utf8",
        ] {
            assert!(
                !findings_for(sql, DriverDialect::Mysql).contains(&RuleId::ServerControl),
                "unexpected ServerControl for {sql}"
            );
        }
    }

    #[test]
    fn user_mapping_drops_are_not_database_drops() {
        let rules = findings_for(
            "DROP USER MAPPING FOR bob SERVER s",
            DriverDialect::Postgres,
        );
        assert!(!rules.contains(&RuleId::DropDatabase), "{rules:?}");
        assert!(rules.contains(&RuleId::DropObject), "{rules:?}");
        // Creating and altering mappings are not account/privilege changes either.
        let rules = findings_for(
            "CREATE USER MAPPING FOR bob SERVER s",
            DriverDialect::Postgres,
        );
        assert!(!rules.contains(&RuleId::UserPrivilege), "{rules:?}");
        let rules = findings_for(
            "ALTER USER MAPPING FOR bob SERVER s OPTIONS (user 'x')",
            DriverDialect::Postgres,
        );
        assert!(!rules.contains(&RuleId::UserPrivilege), "{rules:?}");
        assert!(!rules.contains(&RuleId::DropDatabase), "{rules:?}");
    }

    #[test]
    fn comments_strings_and_quoted_identifiers_do_not_trigger_rules() {
        let dialect = DriverDialect::Postgres;
        // A comment saying DROP TABLE is not a statement.
        assert!(findings_for("SELECT 1 -- DROP TABLE users", dialect).is_empty());
        assert!(findings_for("SELECT 'DROP TABLE users'", dialect).is_empty());
        // A quoted identifier named where does not count as a WHERE clause.
        assert!(
            findings_for("UPDATE t SET \"where\" = 1", dialect)
                .contains(&RuleId::UpdateWithoutWhere)
        );
        // A bracket-quoted identifier on SQL Server does not hide the missing WHERE.
        assert!(
            findings_for("UPDATE t SET [where] = 1", DriverDialect::SqlServer)
                .contains(&RuleId::UpdateWithoutWhere)
        );
        // MySQL # comment hides the rest of the line.
        assert!(findings_for("SELECT 1 # DROP TABLE users", DriverDialect::Mysql).is_empty());
        // MySQL executable comments are not comments: what follows `/*!` runs on the server.
        assert!(
            findings_for("/*!50000 DROP TABLE users */", DriverDialect::Mysql)
                .contains(&RuleId::DropObject)
        );
    }

    #[test]
    fn with_cte_update_and_delete_are_checked() {
        let dialect = DriverDialect::Postgres;
        assert!(
            findings_for(
                "WITH doomed AS (SELECT id FROM users) DELETE FROM users",
                dialect
            )
            .contains(&RuleId::DeleteWithoutWhere)
        );
        assert!(
            findings_for(
                "WITH doomed AS (SELECT id FROM users) DELETE FROM users WHERE id IN (SELECT id FROM doomed)",
                dialect
            )
            .contains(&RuleId::WhereAlwaysTrue)
                == false
        );
    }

    #[test]
    fn unbounded_select_is_off_by_default_and_configurable() {
        let dialect = DriverDialect::Postgres;
        let findings = findings_for("SELECT * FROM users", dialect);
        assert!(!findings.contains(&RuleId::UnboundedSelect));

        let policy = policy_with(&[("unbounded_select", SqlSafetyLevel::Confirm)]);
        let statements = vec!["SELECT * FROM users".to_string()];
        let found = check_statements(&statements, dialect, &policy);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].rule, RuleId::UnboundedSelect);
        assert_eq!(found[0].level, SqlSafetyLevel::Confirm);

        let statements = vec!["SELECT 1".to_string()];
        assert!(check_statements(&statements, dialect, &policy).is_empty());
        let statements = vec!["SELECT * FROM users WHERE id = 1".to_string()];
        assert!(check_statements(&statements, dialect, &policy).is_empty());
        let statements = vec!["SELECT * FROM users LIMIT 10".to_string()];
        assert!(check_statements(&statements, dialect, &policy).is_empty());
    }

    #[test]
    fn parse_failures_fall_back_to_lexical_rules_and_confirm() {
        let dialect = DriverDialect::Postgres;
        // A vendor block the parser does not understand: never silently allowed.
        let findings = findings_for(
            "BEGIN FOR r IN (SELECT 1) LOOP NULL; END LOOP; END;",
            dialect,
        );
        assert!(findings.contains(&RuleId::Unparsed));

        // Mock syntax that fails to parse still yields the lexically visible missing WHERE.
        let findings = findings_for("DELETE FROM users RETURNING ???", dialect);
        assert!(findings.contains(&RuleId::DeleteWithoutWhere));
    }

    #[test]
    fn common_safe_statements_do_not_trip_the_unparsed_confirm() {
        let cases: &[(DriverDialect, &str)] = &[
            (DriverDialect::Postgres, "SELECT 1"),
            (DriverDialect::Postgres, "SELECT * FROM users WHERE id = 1"),
            (DriverDialect::Postgres, "INSERT INTO users (id) VALUES (1)"),
            (DriverDialect::Postgres, "CREATE TABLE users (id int)"),
            (DriverDialect::Postgres, "SET search_path TO public"),
            (DriverDialect::Postgres, "BEGIN"),
            (DriverDialect::Postgres, "COMMIT"),
            (DriverDialect::Postgres, "VACUUM"),
            (DriverDialect::Postgres, "ANALYZE users"),
            (
                DriverDialect::Postgres,
                "EXPLAIN SELECT * FROM users WHERE id = 1",
            ),
            (DriverDialect::Mysql, "SHOW TABLES"),
            (DriverDialect::Mysql, "USE shop"),
            (DriverDialect::Mysql, "SET NAMES utf8"),
            (DriverDialect::Mysql, "DESCRIBE users"),
            (DriverDialect::Mysql, "EXPLAIN SELECT 1"),
            (DriverDialect::Mysql, "CREATE TABLE users (id INT)"),
            (DriverDialect::SqlServer, "SELECT TOP 10 * FROM users"),
            (DriverDialect::SqlServer, "USE shop"),
            (DriverDialect::Sqlite, "PRAGMA table_info('users')"),
            (DriverDialect::Sqlite, "SELECT 1"),
            (DriverDialect::Generic, "SELECT * FROM [users] WHERE id = 1"),
            (DriverDialect::Oracle, "SELECT 1 FROM dual"),
            (
                DriverDialect::Oracle,
                "ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD'",
            ),
        ];
        for (dialect, sql) in cases {
            let findings = findings_for(sql, *dialect);
            assert!(
                !findings.contains(&RuleId::Unparsed),
                "{dialect:?}: {sql} -> {findings:?}"
            );
        }
    }

    #[test]
    fn per_connection_override_follows_global_and_can_force_off_or_on() {
        let mut overrides = BTreeMap::new();
        overrides.insert("delete_without_where".to_string(), SqlSafetyLevel::Confirm);
        let global_off = SafetyPolicy::from_settings(false, &overrides);
        assert!(!global_off.enabled);
        assert_eq!(
            global_off.level(RuleId::DeleteWithoutWhere),
            SqlSafetyLevel::Confirm
        );
        assert!(
            !global_off
                .clone()
                .for_connection(dbear_core::SqlSafetyMode::Inherit)
                .enabled
        );
        assert!(
            global_off
                .clone()
                .for_connection(dbear_core::SqlSafetyMode::Enabled)
                .enabled
        );
        assert!(
            !global_off
                .for_connection(dbear_core::SqlSafetyMode::Disabled)
                .enabled
        );
    }

    #[test]
    fn rule_levels_can_turn_rules_off_or_upgrade_them() {
        let policy = policy_with(&[
            ("delete_without_where", SqlSafetyLevel::Off),
            ("drop_object", SqlSafetyLevel::Block),
        ]);
        let statements = vec![
            "DELETE FROM users".to_string(),
            "DROP TABLE users".to_string(),
        ];
        let findings = check_statements(&statements, DriverDialect::Postgres, &policy);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, RuleId::DropObject);
        assert_eq!(findings[0].level, SqlSafetyLevel::Block);
        assert_eq!(findings[0].statement_index, 1);
        assert_eq!(findings[0].snippet, "DROP TABLE users");
    }
}

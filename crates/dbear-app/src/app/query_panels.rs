//! DBeaver SQL editor side panels and query transformers.
//!
//! DBeaver's `SQLEditor.createControlsBar` puts the query actions in a vertical toolbar on the
//! left of the editor and the 输出 / 执行日志 / 变量 / 大纲 panels (`SQLEditorOutputViewer`,
//! `SQLLogPanel`, `SQLVariablesPanel`, `SQLEditorOutlinePage`) as tabs beside the code. The pure
//! helpers here compute what those panels show (the `QueryLogViewer` columns, the variable rows
//! and the statement outline); the renderers are driven by `AppView` state.

use super::*;
use sqlparser::ast::{GroupByExpr, SelectItem, SetExpr, Statement};
use sqlparser::parser::Parser;

/// One row of the 执行日志 panel, modelled on DBeaver's `QueryLogViewer` columns (Time, Type,
/// Text, Duration, Rows, Result). The SQL log panel is created with `showConnection = false`, so
/// it has no Data Source / Context columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QueryLogRow {
    pub time: String,
    pub kind: &'static str,
    pub text: String,
    pub duration: String,
    pub rows: String,
    pub result: String,
    pub failed: bool,
}

/// `at` as the logs' `MMM-dd HH:mm:ss` / `yyyy-MM-dd HH:mm:ss.SSS` columns show it.
fn format_log_time(at: std::time::SystemTime) -> String {
    let datetime: chrono::DateTime<chrono::Local> = at.into();
    datetime.format("%m-%d %H:%M:%S").to_string()
}

/// Statement text on one line, truncated the way `CommonUtils.getSingleLineString` does for the
/// log table (DBeaver truncates the full text to 4000 chars; the visible column is ellipsized).
fn single_line_statement(statement: &str) -> String {
    let mut out = String::new();
    for (index, line) in statement.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if index > 0 && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
        if out.len() >= 4000 {
            out.truncate(
                out.char_indices()
                    .take_while(|(offset, _)| *offset < 4000)
                    .last()
                    .map_or(0, |(offset, ch)| offset + ch.len_utf8()),
            );
            break;
        }
    }
    out
}

/// The rows the 执行日志 panel lists for a query tab: every executed statement of the last run in
/// execution order, with its wall-clock time, duration, affected/fetched row count and outcome.
pub(super) fn query_log_rows(query: &QueryTab) -> Vec<QueryLogRow> {
    let mut rows: Vec<QueryLogRow> = Vec::new();
    let start = query.last_run_at;
    let mut offset = std::time::Duration::ZERO;
    let success = t!("query.panel.log_success").to_string();
    let mut push = |statement: &str,
                    elapsed: std::time::Duration,
                    error: Option<&str>,
                    has_result_set: bool,
                    row_count: usize,
                    rows_affected: u64| {
        let time = start
            .map(|start| format_log_time(start + offset))
            .unwrap_or_else(|| "--".to_string());
        offset += elapsed;
        let rows_value = if error.is_some() {
            String::new()
        } else if has_result_set {
            row_count.to_string()
        } else if rows_affected > 0 {
            rows_affected.to_string()
        } else {
            String::new()
        };
        rows.push(QueryLogRow {
            time,
            kind: "SQL",
            text: single_line_statement(statement),
            duration: super::query_editor::format_elapsed(elapsed),
            rows: rows_value,
            result: error.map(str::to_string).unwrap_or_else(|| success.clone()),
            failed: error.is_some(),
        });
    };

    if let Some(batch) = &query.batch {
        if let Some(error) = &query.result_error {
            push(
                &query.last_sql,
                std::time::Duration::ZERO,
                Some(error),
                false,
                0,
                0,
            );
        }
        for target in &batch.targets {
            if let Some(error) = &target.error {
                push(
                    &target.name,
                    target.elapsed.unwrap_or_default(),
                    Some(error),
                    false,
                    0,
                    0,
                );
            }
            for result in &target.results {
                push(
                    &result.statement,
                    result.elapsed,
                    result.error.as_deref(),
                    result.has_result_set,
                    result.row_count,
                    result.rows_affected,
                );
            }
        }
        return rows;
    }

    for result in &query.results {
        push(
            &result.statement,
            result.elapsed,
            result.error.as_deref(),
            result.has_result_set,
            result.row_count,
            result.rows_affected,
        );
    }
    if let Some(error) = &query.result_error {
        push(
            &query.last_sql,
            std::time::Duration::ZERO,
            Some(error),
            false,
            0,
            0,
        );
    }
    rows
}

/// The type of a SQL editor variable row: `:name` is a bind parameter, `${name}` a script
/// variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SqlVariableKind {
    Parameter,
    Variable,
}

impl SqlVariableKind {
    pub fn label(self) -> String {
        match self {
            SqlVariableKind::Parameter => t!("query.panel.variable_parameter").to_string(),
            SqlVariableKind::Variable => t!("query.panel.variable_variable").to_string(),
        }
    }
}

/// One row of the 变量 panel (`SQLVariablesPanel`: Variable / Value / Type).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SqlVariableRow {
    /// The token as written in the editor (`:id` / `${id}`).
    pub token: String,
    pub name: String,
    pub value: String,
    pub kind: SqlVariableKind,
}

/// The variables and parameters the current script uses, in order of first appearance, with the
/// values remembered on the tab (DBeaver's script context).
pub(super) fn query_variable_rows(query: &QueryTab, mysql: bool) -> Vec<SqlVariableRow> {
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for param in sql_lex::parameters(&query.sql, mysql) {
        let kind = if param.quoted {
            SqlVariableKind::Parameter
        } else {
            SqlVariableKind::Variable
        };
        if !seen.insert((param.name.clone(), param.quoted)) {
            continue;
        }
        let token = if param.quoted {
            format!(":{}", param.name)
        } else {
            format!("${{{}}}", param.name)
        };
        let value = query
            .param_values
            .get(&param.name)
            .cloned()
            .unwrap_or_default();
        rows.push(SqlVariableRow {
            token,
            name: param.name,
            value,
            kind,
        });
    }
    rows
}

/// One entry of the 大纲 panel: one statement of the script, its line and the tables it
/// references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OutlineEntry {
    pub start: usize,
    pub line: usize,
    pub preview: String,
    pub tables: Vec<String>,
}

fn line_of_offset(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    text.as_bytes()[..offset]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
        + 1
}

/// The statements of `text` as trimmed byte ranges, skipping comment-only fragments. MySQL /
/// MariaDB use the app's MySQL scanner (DELIMITER, routine bodies); other engines use
/// [`crate::sql::statement_spans`], whose quotation/comment and Oracle PL/SQL rules match
/// `current_statement`.
pub(super) fn statement_ranges(
    text: &str,
    mysql: bool,
    dialect: dbear_core::DriverDialect,
) -> Vec<std::ops::Range<usize>> {
    let raw = if mysql {
        sql_lex::split_script(text, true)
    } else {
        crate::sql::statement_spans(text, dialect)
    };
    raw.into_iter()
        .filter_map(|range| {
            let slice = &text[range.clone()];
            let start = range.start + (slice.len() - slice.trim_start().len());
            let end = range.start + slice.trim_end().len();
            (start < end && sql_lex::has_code(&text[start..end], mysql)).then_some(start..end)
        })
        .collect()
}

/// The statement range containing `caret` (a caret in the whitespace before a statement belongs
/// to that next statement; a caret right after a `;` belongs to the statement just ended).
pub(super) fn statement_range_at(
    ranges: &[std::ops::Range<usize>],
    caret: usize,
) -> Option<std::ops::Range<usize>> {
    if let Some(range) = ranges
        .iter()
        .find(|range| range.start <= caret && caret <= range.end)
    {
        return Some(range.clone());
    }
    ranges
        .iter()
        .rev()
        .find(|range| range.start <= caret)
        .or_else(|| ranges.first())
        .cloned()
}

/// `statement`'s first non-empty code line, whitespace-collapsed and truncated for the outline
/// label. Leading comment-only lines are skipped so a statement preceded by `-- note` is labelled
/// by its SQL, not by the comment.
fn outline_preview(statement: &str) -> String {
    let is_comment_line = |line: &str| {
        line.starts_with("--")
            || line.starts_with("//")
            || line.starts_with('#')
            || line.starts_with("/*")
            || line.starts_with('*')
    };
    let first = statement
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !is_comment_line(line))
        .or_else(|| {
            statement
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
        })
        .unwrap_or("");
    let mut preview = String::new();
    for word in first.split_whitespace() {
        if !preview.is_empty() {
            preview.push(' ');
        }
        if preview.chars().count() + word.chars().count() > 64 {
            let remaining = 64usize.saturating_sub(preview.chars().count());
            if remaining > 0 {
                if !preview.is_empty() {
                    preview.push(' ');
                }
                preview.extend(word.chars().take(remaining.saturating_sub(1)));
            }
            preview.push('…');
            return preview;
        }
        preview.push_str(word);
    }
    preview
}

/// The outline entries of a script: one node per statement, with the tables it references
/// (DBeaver's `SQLEditorOutlinePage` shows the script's statements and objects).
pub(super) fn query_outline_entries(
    text: &str,
    mysql: bool,
    dialect: dbear_core::DriverDialect,
) -> Vec<OutlineEntry> {
    statement_ranges(text, mysql, dialect)
        .into_iter()
        .map(|range| {
            let statement = &text[range.clone()];
            let mut tables = Vec::new();
            for table in crate::sql::referenced_tables(statement) {
                let name = match table.database {
                    Some(database) => format!("{database}.{}", table.name),
                    None => table.name,
                };
                if !tables.contains(&name) {
                    tables.push(name);
                }
            }
            OutlineEntry {
                start: range.start,
                line: line_of_offset(text, range.start),
                preview: outline_preview(statement),
                tables,
            }
        })
        .collect()
}

/// The bracket pair surrounding `caret`: returns `(current, matching)` byte offsets of the
/// bracket at (or immediately before) the caret and its partner. Brackets inside strings and
/// comments are ignored, using the app's SQL lexer.
pub(super) fn matching_bracket(text: &str, caret: usize, mysql: bool) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let caret = caret.min(bytes.len());
    let is_bracket = |byte: u8| matches!(byte, b'(' | b')' | b'[' | b']' | b'{' | b'}');
    let current = if bytes.get(caret).is_some_and(|&byte| is_bracket(byte)) {
        caret
    } else if caret > 0 && is_bracket(bytes[caret - 1]) {
        caret - 1
    } else {
        return None;
    };

    let masked: Vec<std::ops::Range<usize>> = sql_lex::tokens(text, mysql)
        .into_iter()
        .filter(|(_, kind)| {
            matches!(
                kind,
                sql_lex::TokenKind::String | sql_lex::TokenKind::Comment
            )
        })
        .map(|(range, _)| range)
        .collect();
    let mut mask_index = 0usize;
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        while mask_index < masked.len() && masked[mask_index].end <= index {
            mask_index += 1;
        }
        if mask_index < masked.len() && masked[mask_index].start <= index {
            index = masked[mask_index].end;
            continue;
        }
        let byte = bytes[index];
        let close = match byte {
            b'(' => Some(b')'),
            b'[' => Some(b']'),
            b'{' => Some(b'}'),
            _ => None,
        };
        if let Some(close_byte) = close {
            stack.push((close_byte, index));
        } else if matches!(byte, b')' | b']' | b'}') {
            if let Some(&(expected, open_index)) = stack.last() {
                if expected == byte {
                    let open_index = open_index;
                    stack.pop();
                    if index == current {
                        return Some((current, open_index));
                    }
                    if open_index == current {
                        return Some((current, index));
                    }
                }
            }
        }
        index += 1;
    }
    None
}

/// DBeaver's `SQLQueryTransformerCount`: a `SELECT COUNT(*)` over the statement. MySQL injects
/// the count into the query (its `isAmbiguousCountBroken` path), other engines wrap the query
/// (with a top-level `ORDER BY` removed, as DBeaver does) as
/// `SELECT COUNT(*) FROM (<query>) dbvrcnt`.
pub(super) fn count_query_sql(source: &str, dialect: dbear_core::DriverDialect) -> String {
    let trimmed = source.trim().trim_end_matches(';').trim();
    if dialect == dbear_core::DriverDialect::Mysql
        && let Some(injected) = inject_count_mysql(trimmed, dialect)
    {
        return injected;
    }
    let query_text = strip_order_by(trimmed, dialect).unwrap_or_else(|| trimmed.to_string());
    format!("SELECT COUNT(*) FROM (\n{query_text}\n) dbvrcnt")
}

fn parser_dialect(dialect: dbear_core::DriverDialect) -> Box<dyn sqlparser::dialect::Dialect> {
    crate::sql::sqlparser_dialect(dialect)
}

fn parse_single_statement(sql: &str, dialect: dbear_core::DriverDialect) -> Option<Statement> {
    let statements = Parser::parse_sql(parser_dialect(dialect).as_ref(), sql).ok()?;
    (statements.len() == 1)
        .then(|| statements.into_iter().next())
        .flatten()
}

/// The projection DBeaver's `tryInjectCount` builds: `COUNT(*)`, or `COUNT(DISTINCT expr, …)`
/// when the query was `SELECT DISTINCT`.
fn count_projection(distinct: bool, select: &sqlparser::ast::Select) -> Option<Vec<SelectItem>> {
    let sql = if distinct {
        let mut expressions = Vec::new();
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr) => expressions.push(expr.to_string()),
                SelectItem::ExprWithAlias { expr, .. } => expressions.push(expr.to_string()),
                _ => return None,
            }
        }
        format!("SELECT COUNT(DISTINCT {})", expressions.join(", "))
    } else {
        "SELECT COUNT(*)".to_string()
    };
    let Statement::Query(query) = parse_single_statement(&sql, dbear_core::DriverDialect::Generic)?
    else {
        return None;
    };
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    Some(select.projection.clone())
}

fn inject_count_mysql(sql: &str, dialect: dbear_core::DriverDialect) -> Option<String> {
    let mut statement = parse_single_statement(sql, dialect)?;
    let Statement::Query(query) = &mut statement else {
        return None;
    };
    let SetExpr::Select(select) = query.body.as_mut() else {
        return None;
    };
    if select.having.is_some() {
        return None;
    }
    if let GroupByExpr::Expressions(expressions, _) = &select.group_by
        && !expressions.is_empty()
    {
        return None;
    }
    let distinct = select.distinct.take().is_some();
    let projection = count_projection(distinct, select)?;
    select.projection = projection;
    query.order_by = None;
    Some(statement.to_string())
}

/// Remove a top-level `ORDER BY` the way DBeaver's `wrapSourceQuery` does before wrapping the
/// query in `SELECT COUNT(*) FROM (…) dbvrcnt`. Returns `None` when there is nothing to remove
/// (the caller then wraps the original text untouched).
fn strip_order_by(sql: &str, dialect: dbear_core::DriverDialect) -> Option<String> {
    let mut statement = parse_single_statement(sql, dialect)?;
    let Statement::Query(query) = &mut statement else {
        return None;
    };
    if !matches!(query.body.as_ref(), SetExpr::Select(_)) {
        return None;
    }
    query.order_by.take()?;
    Some(statement.to_string())
}

/// DBeaver's `SQLQueryTransformerExpression`: `SELECT <expression>`, plus `FROM DUAL` on Oracle
/// (the only engine in DBear whose dialect defines a dual table).
pub(super) fn expression_query_sql(source: &str, dialect: dbear_core::DriverDialect) -> String {
    let expression = source.trim().trim_end_matches(';').trim();
    let mut sql = format!("SELECT {expression}");
    if dialect == dbear_core::DriverDialect::Oracle {
        sql.push_str(" FROM DUAL");
    }
    sql
}

impl AppView {
    /// DBeaver's `showExtraView` toggle: a side-toolbar button opens the panel tab, or closes it
    /// again when the tab is already open.
    pub(super) fn toggle_sql_extra_panel(
        &mut self,
        query_index: usize,
        panel: SqlExtraPanel,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(query) = self.queries.get_mut(query_index) else {
            return;
        };
        if let Some(at) = query.extra_panels.iter().position(|open| *open == panel) {
            query.extra_panels.remove(at);
            if query.active_extra_panel == Some(panel) {
                query.active_extra_panel = query.extra_panels.last().copied();
            }
        } else {
            query.extra_panels.push(panel);
            query.active_extra_panel = Some(panel);
            if panel == SqlExtraPanel::Variables {
                self.query_variables_cache.remove(&query.id);
            }
        }
        cx.notify();
    }

    pub(super) fn select_sql_extra_panel(
        &mut self,
        query_index: usize,
        panel: SqlExtraPanel,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(query) = self.queries.get_mut(query_index) else {
            return;
        };
        if query.extra_panels.contains(&panel) {
            query.active_extra_panel = Some(panel);
            cx.notify();
        }
    }

    pub(super) fn close_sql_extra_panel(
        &mut self,
        query_index: usize,
        panel: SqlExtraPanel,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(query) = self.queries.get_mut(query_index) else {
            return;
        };
        let Some(at) = query.extra_panels.iter().position(|open| *open == panel) else {
            return;
        };
        query.extra_panels.remove(at);
        if query.active_extra_panel == Some(panel) {
            query.active_extra_panel = query.extra_panels.last().copied();
        }
        cx.notify();
    }

    /// DBeaver's 切换结果面板 (Ctrl+T): hide or show the bottom results area.
    pub(super) fn toggle_query_result_panel(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(query) = self.queries.get_mut(query_index) {
            query.result_hidden = !query.result_hidden;
            if !query.result_hidden {
                query.result_maximized = false;
            }
            cx.notify();
        }
    }

    /// DBeaver's 切换自动换行 (Ctrl+Alt+Shift+W): flip the editor wrap setting and push it to every
    /// open SQL editor.
    pub(super) fn toggle_editor_word_wrap(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.editor_word_wrap = !self.editor_word_wrap;
        self.apply_editor_display_settings(window, cx);
        self.schedule_settings_save(cx);
        cx.notify();
    }

    /// Close result tab `tab` (`1..=n`, the n-th result grid; `0` is 统计 and cannot be closed
    /// here): remove that result set's summary and grid, renumbering the remaining tabs.
    pub(super) fn close_query_result_tab(
        &mut self,
        query_index: usize,
        tab: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if tab == 0 {
            return;
        }
        let Some(query) = self.queries.get_mut(query_index) else {
            return;
        };
        if query.batch.is_some() {
            return;
        }
        let Some(result_index) = query
            .results
            .iter()
            .enumerate()
            .filter(|(index, _)| query.result_grids.get(*index).copied().flatten().is_some())
            .nth(tab - 1)
            .map(|(index, _)| index)
        else {
            return;
        };
        let removed_grid = query.result_grids.remove(result_index);
        query.results.remove(result_index);
        let grid_tabs = query
            .results
            .iter()
            .zip(&query.result_grids)
            .filter(|(_, grid)| grid.is_some())
            .count();
        query.active_result = if query.active_result == tab {
            if grid_tabs >= tab {
                tab
            } else if grid_tabs > 0 {
                grid_tabs
            } else {
                0
            }
        } else if query.active_result > tab {
            query.active_result - 1
        } else {
            query.active_result
        };
        let active_grid = if query.active_result == 0 {
            None
        } else {
            query
                .results
                .iter()
                .zip(&query.result_grids)
                .filter_map(|(_, grid)| *grid)
                .nth(query.active_result - 1)
        };
        query.grid_id = active_grid;
        if let Some(id) = removed_grid
            && let Some(position) = self
                .grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
        {
            self.grids.remove(position);
        }
        if self.active_query == Some(query_index) {
            self.active_grid = active_grid.and_then(|id| {
                self.grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
            });
        }
        cx.notify();
    }

    /// DBeaver's 关闭标签页 (Ctrl+Shift+\): close the active result tab.
    pub(super) fn close_active_query_result_tab(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(tab) = self
            .queries
            .get(query_index)
            .map(|query| query.active_result)
        else {
            return;
        };
        if tab > 0 {
            self.close_query_result_tab(query_index, tab, cx);
        }
    }

    /// Show the results area again when a run starts (DBeaver clears the maximized editor state
    /// in `processQueries` so the new result is visible).
    pub(super) fn reveal_query_results(&mut self, query_index: usize) {
        if let Some(query) = self.queries.get_mut(query_index) {
            query.result_hidden = false;
        }
    }

    /// Move the query editor's caret (or selection) to `range` and focus the editor.
    pub(super) fn focus_query_selection(
        &mut self,
        query_index: usize,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(Some(editor)) = self.query_editors.get(query_index) {
            let editor = editor.clone();
            editor.update(cx, |editor, cx| editor.set_selection(range, window, cx));
        }
        cx.notify();
    }

    /// The query editor's live text and caret, or the mirrored tab text when the editor has not
    /// been built yet.
    pub(super) fn query_text_and_caret(&self, query_index: usize, cx: &App) -> (String, usize) {
        let mirror = self
            .queries
            .get(query_index)
            .map(|tab| tab.sql.clone())
            .unwrap_or_default();
        let Some(editor) = self
            .query_editors
            .get(query_index)
            .and_then(|editor| editor.as_ref())
        else {
            return (mirror, 0);
        };
        let editor = editor.read(cx);
        let text = editor.live_text(cx);
        let (start, end) = editor.selected_range(cx);
        (text, end.max(start))
    }

    /// DBeaver's 下一个查询 / 上一个查询 (Alt+Down / Alt+Up): jump the caret to the next or
    /// previous statement's start.
    pub(super) fn jump_query_statement(
        &mut self,
        query_index: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((mysql, dialect)) = self.query_lex_scope(query_index) else {
            return;
        };
        let (text, caret) = self.query_text_and_caret(query_index, cx);
        let ranges = statement_ranges(&text, mysql, dialect);
        let target = if forward {
            ranges
                .iter()
                .find(|range| range.start > caret)
                .map(|range| range.start)
        } else {
            ranges
                .iter()
                .rev()
                .find(|range| range.start < caret)
                .map(|range| range.start)
        };
        if let Some(target) = target {
            self.focus_query_selection(query_index, target..target, window, cx);
        }
    }

    /// DBeaver's 转到匹配的括号 / 选择匹配的括号 (`Ctrl+Shift+[` / `Ctrl+Shift+]`).
    pub(super) fn jump_matching_bracket(
        &mut self,
        query_index: usize,
        select: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((mysql, _)) = self.query_lex_scope(query_index) else {
            return;
        };
        let (text, caret) = self.query_text_and_caret(query_index, cx);
        let Some((current, matching)) = matching_bracket(&text, caret, mysql) else {
            return;
        };
        let range = if select {
            current.min(matching)..current.max(matching) + 1
        } else {
            matching..matching
        };
        self.focus_query_selection(query_index, range, window, cx);
    }

    /// The tab's MySQL lexer switch and SQL dialect.
    pub(super) fn query_lex_scope(
        &self,
        query_index: usize,
    ) -> Option<(bool, dbear_core::DriverDialect)> {
        let tab = self.queries.get(query_index)?;
        let connection_index = tab.connection_index?;
        let mysql = self.driver_dialect(connection_index) == dbear_core::DriverDialect::Mysql;
        Some((mysql, self.driver_dialect(connection_index)))
    }

    /// The left vertical toolbar DBeaver builds in `SQLEditor.createControlsBar`: the execute
    /// actions on top (toolbar config defaults: run statement, run in new tab, run script,
    /// explain), and 输出 / 执行日志 / 变量 / 大纲 plus the preferences gear at the bottom.
    pub(super) fn render_query_side_toolbar(
        &self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let os = cx.platform_info().os;
        let Some(query) = self.queries.get(query_index) else {
            return div().into_any_element();
        };
        let is_sql = query.routine.is_none() && query.view.is_none();
        let running = query.running;
        let batch = query.batch.is_some();
        let has_connection = batch
            || query
                .connection_index
                .and_then(|index| self.connection_arc(index))
                .is_some();
        let run_enabled = is_sql && has_connection && !running;
        let open_panels = query.extra_panels.clone();
        let shortcut = |id: &str, fallback: &str| match self.command_shortcut_label(id, os) {
            Some(shortcut) => format!(" ({shortcut})"),
            None => fallback.to_string(),
        };

        let mut top = div().flex().flex_col().items_center().gap_0p5();
        top = top
            .child(self.query_side_button(
                SharedString::from(format!("query-side-run-{query_index}")),
                "icons/sql_exec.svg",
                format!(
                    "{}{}",
                    t!("query.run_statement"),
                    shortcut("query.run_selected", " (Ctrl+Enter)")
                ),
                run_enabled,
                false,
                theme.icon_connection,
                cx.listener(move |this, _event, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.run_query(RunScope::SelectionOrStatement, cx);
                }),
            ))
            .child(self.query_side_button(
                SharedString::from(format!("query-side-run-new-{query_index}")),
                "icons/sql_exec_new.svg",
                format!(
                    "{}{}",
                    t!("query.run_statement_new_tab"),
                    shortcut("query.run_new_tab", " (Ctrl+\\)")
                ),
                run_enabled,
                false,
                theme.icon_connection,
                cx.listener(move |this, _event, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.run_query_new_tab(RunScope::SelectionOrStatement, cx);
                }),
            ))
            .child(self.query_side_button(
                SharedString::from(format!("query-side-script-{query_index}")),
                "icons/sql_script_exec.svg",
                format!(
                    "{}{}",
                    t!("query.run_script"),
                    shortcut("query.run_script", " (Alt+X)")
                ),
                run_enabled,
                false,
                theme.icon_connection,
                cx.listener(move |this, _event, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.run_query(RunScope::All, cx);
                }),
            ))
            .child(self.query_side_button(
                SharedString::from(format!("query-side-explain-{query_index}")),
                "icons/sql_plan.svg",
                format!(
                    "{}{}",
                    t!("query.explain"),
                    shortcut("query.explain", " (Ctrl+Shift+E)")
                ),
                run_enabled,
                false,
                theme.icon_connection,
                cx.listener(move |this, _event, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.explain_query(cx);
                }),
            ));
        if running {
            top = top.child(self.query_side_button(
                SharedString::from(format!("query-side-cancel-{query_index}")),
                "icons/sql_cancel.svg",
                t!("menu.sql_editor.cancel_query").to_string(),
                true,
                false,
                theme.danger,
                cx.listener(move |this, _event, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.stop_query(cx);
                }),
            ));
        }

        let mut bottom = div().flex().flex_col().items_center().gap_0p5();
        for panel in SqlExtraPanel::ALL {
            let active = open_panels.contains(&panel);
            bottom = bottom.child(self.query_side_button(
                SharedString::from(format!(
                    "query-side-panel-{}-{query_index}",
                    panel.command_id()
                )),
                panel.icon(),
                t!(panel.tooltip_key()).to_string(),
                true,
                active,
                theme.icon_connection,
                cx.listener(move |this, _event, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.toggle_sql_extra_panel(query_index, panel, cx);
                }),
            ));
        }
        bottom = bottom.child(self.query_side_button(
            SharedString::from(format!("query-side-prefs-{query_index}")),
            "icons/configuration.svg",
            t!("query.configure").to_string(),
            true,
            false,
            theme.icon_connection,
            cx.listener(|this, _event, _window, cx| {
                this.open_options_at(OptionsSection::Editor, "", cx);
            }),
        ));

        div()
            .flex()
            .flex_col()
            .items_center()
            .w(px(30.0))
            .h_full()
            .flex_none()
            .py_1()
            .gap_1()
            .bg(rgb(theme.toolbar_bg))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(top)
            .child(div().flex_1())
            .child(bottom)
            .into_any_element()
    }

    /// One flat vertical-toolbar button (`ToolBar VERTICAL | FLAT` in DBeaver): a 16px icon in a
    /// 24px hit box, tinted when inactive and highlighted while its panel tab is open.
    #[allow(clippy::too_many_arguments)]
    fn query_side_button(
        &self,
        id: SharedString,
        icon: &'static str,
        tooltip: String,
        enabled: bool,
        active: bool,
        tint: u32,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(24.0))
            .h(px(24.0))
            .flex_none()
            .rounded(px(4.0))
            .when(active, move |style| style.bg(rgb(theme.brand_muted)))
            .when(!active && enabled, move |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .when(enabled, |this| this.cursor_pointer().on_click(on_click))
            .when(!enabled, |this| this.opacity(0.35))
            .tooltip(ui::text_tooltip(tooltip))
            .child(
                svg()
                    .path(icon)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_none()
                    .text_color(rgb(if enabled { tint } else { theme.text_muted })),
            )
    }

    /// The extra panel column beside the editor: a tab strip with the open panels and the active
    /// panel's body. `None` while no panel is open (the editor then owns the full width).
    pub(super) fn render_query_extra_panels(
        &mut self,
        query_index: usize,
        width: f32,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let query = self.queries.get(query_index)?;
        if query.extra_panels.is_empty() {
            return None;
        }
        let theme = self.theme;
        let open = query.extra_panels.clone();
        let active = query
            .active_extra_panel
            .filter(|panel| open.contains(panel))
            .unwrap_or(open[0]);
        let tab_id = query.id;

        let mut strip = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(26.0))
            .flex_none()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border));
        for panel in &open {
            let selected = *panel == active;
            let panel = *panel;
            strip = strip.child(
                div()
                    .id(SharedString::from(format!(
                        "query-extra-tab-{tab_id}-{}",
                        panel.command_id()
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h_full()
                    .px_2()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .when(selected, move |style| style.bg(rgb(theme.editor_bg)))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(rgb(if selected {
                        theme.text
                    } else {
                        theme.text_muted
                    }))
                    .hover(move |style| style.text_color(rgb(theme.text)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.select_sql_extra_panel(query_index, panel, cx);
                    }))
                    .child(svg().path(panel.icon()).w(px(12.0)).h(px(12.0)).flex_none())
                    .child(t!(panel.label_key()).to_string())
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "query-extra-tab-close-{tab_id}-{}",
                                panel.command_id()
                            )))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(3.0))
                            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.close_sql_extra_panel(query_index, panel, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/cross.svg")
                                    .w(px(9.0))
                                    .h(px(9.0))
                                    .text_color(rgb(theme.text_muted)),
                            ),
                    ),
            );
        }

        let body = match active {
            SqlExtraPanel::Output => self.render_query_output_panel(),
            SqlExtraPanel::ExecutionLog => self.render_query_log_panel(query_index),
            SqlExtraPanel::Variables => self.render_query_variables_panel(query_index),
            SqlExtraPanel::Outline => self.render_query_outline_panel(query_index, cx),
        };

        Some(
            div()
                .flex()
                .flex_col()
                .w(px(width))
                .h_full()
                .flex_none()
                .min_h(px(0.0))
                .overflow_hidden()
                .bg(rgb(theme.editor_bg))
                .border_l_1()
                .border_color(rgb(theme.border))
                .child(strip)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(body),
                )
                .into_any_element(),
        )
    }

    /// 输出 (`SQLEditorOutputViewer`): the database server output console. DBear's drivers do not
    /// surface server notices yet, so an empty console shows the same empty area (and errors are
    /// listed in 执行日志, as in DBeaver).
    fn render_query_output_panel(&self) -> AnyElement {
        let theme = self.theme;
        div()
            .id("query-output-panel")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .p_2()
            .overflow_y_scroll()
            .font_family("Consolas")
            .text_size(px(11.5))
            .text_color(rgb(theme.text_muted))
            .child(t!("query.panel.output_empty").to_string())
            .into_any_element()
    }

    /// 执行日志 (`SQLLogPanel` / `QueryLogViewer`): the last run's statements with Time, Type,
    /// Text, Duration, Rows and Result columns.
    fn render_query_log_panel(&self, query_index: usize) -> AnyElement {
        let theme = self.theme;
        let Some(query) = self.queries.get(query_index) else {
            return div().into_any_element();
        };
        let rows = query_log_rows(query);
        let header_cell = |label: String, width: Option<f32>, grow: bool| -> AnyElement {
            let mut cell = div()
                .flex()
                .items_center()
                .h(px(22.0))
                .px_1()
                .text_size(px(11.0))
                .text_color(rgb(theme.text_muted))
                .whitespace_nowrap();
            cell = if grow {
                cell.flex_1().min_w(px(40.0))
            } else {
                cell.w(px(width.unwrap_or(60.0))).flex_none()
            };
            cell.child(label).into_any_element()
        };
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .bg(rgb(theme.header_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(header_cell(
                t!("query.panel.log_time").to_string(),
                Some(86.0),
                false,
            ))
            .child(header_cell(
                t!("query.panel.log_type").to_string(),
                Some(28.0),
                false,
            ))
            .child(header_cell(
                t!("query.panel.log_text").to_string(),
                None,
                true,
            ))
            .child(header_cell(
                t!("query.panel.log_duration").to_string(),
                Some(54.0),
                false,
            ))
            .child(header_cell(
                t!("query.panel.log_rows").to_string(),
                Some(30.0),
                false,
            ))
            .child(header_cell(
                t!("query.panel.log_result").to_string(),
                Some(64.0),
                false,
            ));

        let mut body = div()
            .id(SharedString::from(format!("query-log-panel-{}", query.id)))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();
        for (index, row) in rows.iter().enumerate() {
            let text_color = if row.failed { theme.danger } else { theme.text };
            let cell = |text: String, width: Option<f32>, grow: bool, color: u32| -> AnyElement {
                let mut cell = div()
                    .flex()
                    .items_center()
                    .h(px(22.0))
                    .px_1()
                    .text_size(px(11.0))
                    .text_color(rgb(color))
                    .whitespace_nowrap()
                    .truncate();
                cell = if grow {
                    cell.flex_1().min_w(px(40.0))
                } else {
                    cell.w(px(width.unwrap_or(60.0))).flex_none()
                };
                cell.child(text).into_any_element()
            };
            let line = div()
                .id(SharedString::from(format!(
                    "query-log-row-{}-{index}",
                    query.id
                )))
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .when(index % 2 == 1, move |style| style.bg(rgb(theme.row_alt_bg)))
                .child(cell(row.time.clone(), Some(86.0), false, theme.text_muted))
                .child(cell(
                    row.kind.to_string(),
                    Some(28.0),
                    false,
                    theme.text_muted,
                ))
                .child(cell(row.text.clone(), None, true, text_color))
                .child(cell(
                    row.duration.clone(),
                    Some(54.0),
                    false,
                    theme.text_muted,
                ))
                .child(cell(row.rows.clone(), Some(30.0), false, theme.text_muted))
                .child(cell(row.result.clone(), Some(64.0), false, text_color))
                .tooltip(ui::text_tooltip(row.text.clone()));
            body = body.child(line);
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// 变量 (`SQLVariablesPanel`): the script's `:name` / `${name}` variables with their remembered
    /// values, as a Variable / Value / Type table.
    fn render_query_variables_panel(&mut self, query_index: usize) -> AnyElement {
        let theme = self.theme;
        let Some((tab_id, sql_revision, mysql)) = self.queries.get(query_index).map(|query| {
            (
                query.id,
                query.sql_revision,
                query.connection_index.is_some_and(|index| {
                    self.driver_dialect(index) == dbear_core::DriverDialect::Mysql
                }),
            )
        }) else {
            return div().into_any_element();
        };
        let rows = {
            let cached = self.query_variables_cache.get(&tab_id).cloned();
            match cached {
                Some((revision, cached_mysql, rows))
                    if revision == sql_revision && cached_mysql == mysql =>
                {
                    rows
                }
                _ => {
                    let Some(query) = self.queries.get(query_index) else {
                        return div().into_any_element();
                    };
                    let rows: std::rc::Rc<Vec<SqlVariableRow>> = std::rc::Rc::new(
                        query_variable_rows(query, mysql)
                            .into_iter()
                            .map(|mut row| {
                                row.value = query
                                    .param_values
                                    .get(&row.name)
                                    .cloned()
                                    .unwrap_or_default();
                                row
                            })
                            .collect(),
                    );
                    self.query_variables_cache
                        .insert(tab_id, (sql_revision, mysql, std::rc::Rc::clone(&rows)));
                    rows
                }
            }
        };
        let header_cell = |label: String, width: Option<f32>, grow: bool| -> AnyElement {
            let mut cell = div()
                .flex()
                .items_center()
                .h(px(22.0))
                .px_1()
                .text_size(px(11.0))
                .text_color(rgb(theme.text_muted))
                .whitespace_nowrap();
            cell = if grow {
                cell.flex_1().min_w(px(40.0))
            } else {
                cell.w(px(width.unwrap_or(60.0))).flex_none()
            };
            cell.child(label).into_any_element()
        };
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .bg(rgb(theme.header_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(header_cell(
                t!("query.panel.variables_header_variable").to_string(),
                None,
                true,
            ))
            .child(header_cell(
                t!("query.panel.variables_header_value").to_string(),
                None,
                true,
            ))
            .child(header_cell(
                t!("query.panel.variables_header_type").to_string(),
                Some(62.0),
                false,
            ));
        let mut body = div()
            .id(SharedString::from(format!(
                "query-variables-panel-{tab_id}"
            )))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();
        for (index, row) in rows.iter().enumerate() {
            let cell = |text: String, width: Option<f32>, grow: bool, color: u32| -> AnyElement {
                let mut cell = div()
                    .flex()
                    .items_center()
                    .h(px(22.0))
                    .px_1()
                    .text_size(px(11.0))
                    .text_color(rgb(color))
                    .whitespace_nowrap()
                    .truncate();
                cell = if grow {
                    cell.flex_1().min_w(px(40.0))
                } else {
                    cell.w(px(width.unwrap_or(60.0))).flex_none()
                };
                cell.child(text).into_any_element()
            };
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(theme.grid_line))
                    .when(index % 2 == 1, move |style| style.bg(rgb(theme.row_alt_bg)))
                    .child(cell(row.token.clone(), None, true, theme.text))
                    .child(cell(row.value.clone(), None, true, theme.text))
                    .child(cell(row.kind.label(), Some(62.0), false, theme.text_muted)),
            );
        }
        let empty = rows.is_empty().then(|| {
            div()
                .p_2()
                .text_size(px(11.5))
                .text_color(rgb(theme.text_muted))
                .child(t!("query.panel.variables_empty").to_string())
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(header)
            .children(empty)
            .child(body)
            .into_any_element()
    }

    /// 大纲 (`SQLEditorOutlinePage`): the script's statements with their line number, preview and
    /// referenced tables; clicking an entry moves the editor caret to it.
    fn render_query_outline_panel(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some((tab_id, sql_revision, mysql, dialect)) =
            self.queries.get(query_index).map(|query| {
                let dialect = query
                    .connection_index
                    .map(|index| self.driver_dialect(index))
                    .unwrap_or_default();
                let mysql = query.connection_index.is_some_and(|index| {
                    self.driver_dialect(index) == dbear_core::DriverDialect::Mysql
                });
                (query.id, query.sql_revision, mysql, dialect)
            })
        else {
            return div().into_any_element();
        };
        let entries = {
            let cached = self.query_outline_cache.get(&tab_id).cloned();
            match cached {
                Some((revision, cached_mysql, cached_dialect, entries))
                    if revision == sql_revision
                        && cached_mysql == mysql
                        && cached_dialect == dialect =>
                {
                    entries
                }
                _ => {
                    let Some(query) = self.queries.get(query_index) else {
                        return div().into_any_element();
                    };
                    let entries: std::rc::Rc<Vec<OutlineEntry>> =
                        std::rc::Rc::new(query_outline_entries(&query.sql, mysql, dialect));
                    self.query_outline_cache.insert(
                        tab_id,
                        (sql_revision, mysql, dialect, std::rc::Rc::clone(&entries)),
                    );
                    entries
                }
            }
        };
        let mut body = div()
            .id(SharedString::from(format!("query-outline-panel-{tab_id}")))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .p_1();
        if entries.is_empty() {
            body = body.child(
                div()
                    .p_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("query.panel.outline_empty").to_string()),
            );
        }
        for (index, entry) in entries.iter().enumerate() {
            let start = entry.start;
            let mut row = div()
                .id(SharedString::from(format!(
                    "query-outline-row-{tab_id}-{index}"
                )))
                .flex()
                .flex_row()
                .items_start()
                .gap_1()
                .px_1()
                .py_0p5()
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                .on_click(cx.listener(move |this, _event, window, cx| {
                    this.activate_query(query_index, cx);
                    this.focus_query_selection(query_index, start..start, window, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .w(px(34.0))
                        .text_size(px(10.5))
                        .text_color(rgb(theme.text_muted))
                        .child(format!("{}", entry.line)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.text))
                                .truncate()
                                .child(entry.preview.clone()),
                        ),
                );
            if !entry.tables.is_empty() {
                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "query-outline-tables-{tab_id}-{index}"
                        )))
                        .flex_none()
                        .max_w(px(130.0))
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(rgb(theme.text_muted))
                        .tooltip(ui::text_tooltip(entry.tables.join(", ")))
                        .child(entry.tables.join(", ")),
                );
            }
            body = body.child(row);
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbear_core::DriverDialect;

    #[test]
    fn count_query_wraps_and_removes_the_order_by() {
        let sql = count_query_sql("SELECT id FROM users ORDER BY id;", DriverDialect::Postgres);
        assert!(sql.starts_with("SELECT COUNT(*) FROM (\n"));
        assert!(sql.ends_with("\n) dbvrcnt"));
        assert!(!sql.contains("ORDER BY"));
        assert!(sql.contains("SELECT id FROM users"));
    }

    #[test]
    fn count_query_injects_into_mysql_selects() {
        let sql = count_query_sql(
            "SELECT id, name FROM users ORDER BY name",
            DriverDialect::Mysql,
        );
        assert!(sql.to_ascii_uppercase().contains("COUNT(*)"));
        assert!(!sql.to_ascii_uppercase().contains("ORDER BY"));
        assert!(!sql.contains("dbvrcnt"));
    }

    #[test]
    fn count_query_wraps_grouped_mysql_queries() {
        let sql = count_query_sql(
            "SELECT kind, COUNT(*) FROM t GROUP BY kind",
            DriverDialect::Mysql,
        );
        assert!(sql.contains("dbvrcnt"));
    }

    #[test]
    fn expression_query_uses_dual_only_on_oracle() {
        assert_eq!(
            expression_query_sql(" 1 + 1 ", DriverDialect::Postgres),
            "SELECT 1 + 1"
        );
        assert_eq!(
            expression_query_sql("1 + 1;", DriverDialect::Oracle),
            "SELECT 1 + 1 FROM DUAL"
        );
    }

    #[test]
    fn statement_ranges_skip_comments_and_track_quotes() {
        let text = "SELECT ';' AS a; -- note\nSELECT 2";
        let ranges = statement_ranges(text, false, DriverDialect::Postgres);
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].clone()], "SELECT ';' AS a");
        assert!(text[ranges[1].clone()].trim_end().ends_with("SELECT 2"));
        assert!(text[ranges[1].clone()].contains("-- note\nSELECT 2"));
    }

    #[test]
    fn outline_lists_statements_with_line_numbers_and_tables() {
        let text = "SELECT * FROM users;\n\nSELECT id FROM public.orders";
        let entries = query_outline_entries(text, false, DriverDialect::Postgres);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].line, 1);
        assert_eq!(entries[0].tables, vec!["users"]);
        assert!(entries[0].preview.starts_with("SELECT * FROM users"));
        assert_eq!(entries[1].line, 3);
        assert_eq!(entries[1].tables, vec!["public.orders"]);
    }

    #[test]
    fn outline_skips_leading_comment_lines_and_comment_only_fragments() {
        let entries = query_outline_entries(
            "-- just a comment;\nSELECT 1;\n-- trailing only",
            false,
            DriverDialect::Postgres,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].preview, "SELECT 1");
    }

    #[test]
    fn matching_bracket_ignores_strings_and_comments() {
        let text = "SELECT ('a )' || (1 + 2)) -- )\nFROM t";
        let pair = matching_bracket(text, 7, false).expect("open paren at 7");
        assert_eq!(pair.0, 7);
        assert_eq!(text.as_bytes()[pair.1], b')');
        assert_eq!(&text[pair.0..=pair.1], "('a )' || (1 + 2))");
        // A bracket inside a string is not matched.
        assert!(matching_bracket(text, 9, false).is_none());
    }

    #[test]
    fn matching_bracket_reports_the_closer_from_the_caret() {
        let text = "SELECT (1)";
        let pair = matching_bracket(text, 9, false).expect("closer at 9");
        assert_eq!(pair.0, 9);
        assert_eq!(pair.1, 7);
    }

    #[test]
    fn query_variables_keep_first_appearance_and_bound_values() {
        let mut tab = QueryTab::new(1);
        tab.sql = "SELECT :id, ${name}, :id".into();
        tab.param_values.insert("id".into(), "42".into());
        let rows = query_variable_rows(&tab, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].token, ":id");
        assert_eq!(rows[0].value, "42");
        assert_eq!(rows[0].kind, SqlVariableKind::Parameter);
        assert_eq!(rows[1].token, "${name}");
        assert_eq!(rows[1].kind, SqlVariableKind::Variable);
    }

    #[test]
    fn log_rows_report_rows_duration_and_errors() {
        let mut tab = QueryTab::new(1);
        tab.last_run_at = Some(std::time::SystemTime::UNIX_EPOCH);
        tab.results.push(QueryResultSummary {
            statement: "SELECT 1".into(),
            elapsed: std::time::Duration::from_millis(12),
            error: None,
            has_result_set: true,
            row_count: 3,
            rows_affected: 0,
            plan: false,
        });
        tab.results.push(QueryResultSummary {
            statement: "DELETE FROM t".into(),
            elapsed: std::time::Duration::from_millis(5),
            error: Some("boom".into()),
            has_result_set: false,
            row_count: 0,
            rows_affected: 0,
            plan: false,
        });
        let rows = query_log_rows(&tab);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "SELECT 1");
        assert_eq!(rows[0].rows, "3");
        assert!(!rows[0].failed);
        assert_eq!(rows[1].rows, "");
        assert_eq!(rows[1].result, "boom");
        assert!(rows[1].failed);
    }
}

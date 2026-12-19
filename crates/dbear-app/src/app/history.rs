//! The executed-statement history (DBeaver's Query Manager log).
//!
//! Every statement the app runs is recorded with its time, connection, text, duration and
//! result, and the panel lists them newest first — the same columns DBeaver's query log shows
//! (时间 / 类型 / 文本 / 时长 / 行数 / 结果 / 连接).

use super::*;
use rust_i18n::t;

/// The history panel's columns and their widths, in DBeaver's order.
const COLUMNS: [(&str, f32); 7] = [
    ("history.col.time", 80.0),
    ("history.col.type", 70.0),
    ("history.col.text", 0.0),
    ("history.col.duration", 90.0),
    ("history.col.rows", 70.0),
    ("history.col.result", 120.0),
    ("history.col.connection", 130.0),
];

impl AppView {
    /// The history page: the executed statements of this session, newest first.
    pub(super) fn render_history(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let entries = &self.query_history;
        if entries.is_empty() {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .bg(rgb(theme.editor_bg))
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .child(t!("history.empty").to_string())
                .into_any_element();
        }

        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(24.0))
            .flex_none()
            .px_2()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border));
        for (key, width) in COLUMNS {
            header = header.child(
                div()
                    .flex()
                    .flex_none()
                    .w(if width > 0.0 { px(width) } else { px(0.0) })
                    .flex_1()
                    .min_w(px(0.0))
                    .px_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.text_muted))
                    .child(t!(key).to_string()),
            );
        }

        let mut body = div()
            .id("history-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();
        for (index, entry) in entries.iter().enumerate() {
            let row = self.history_row(index, entry, theme, cx);
            body = body.child(row);
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(rgb(theme.editor_bg))
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// One history row. A double click loads the statement into a new query tab, which is what
    /// DBeaver's log does with a double click on an entry.
    fn history_row(
        &self,
        index: usize,
        entry: &QueryHistoryEntry,
        theme: Theme,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let cells: [(SharedString, f32); 7] = [
            (SharedString::from(format_time(entry.at)), COLUMNS[0].1),
            (
                SharedString::from(t!("history.type.sql").to_string()),
                COLUMNS[1].1,
            ),
            (
                SharedString::from(single_line(&entry.statement)),
                COLUMNS[2].1,
            ),
            (
                SharedString::from(format_duration(entry.elapsed)),
                COLUMNS[3].1,
            ),
            (SharedString::from(entry.rows.to_string()), COLUMNS[4].1),
            (
                SharedString::from(match &entry.error {
                    Some(error) => single_line(error),
                    None => t!("history.result.ok").to_string(),
                }),
                COLUMNS[5].1,
            ),
            (SharedString::from(entry.connection.clone()), COLUMNS[6].1),
        ];
        let mut row = div()
            .id(("history-row", index))
            .flex()
            .flex_row()
            .items_center()
            .h(px(22.0))
            .px_2()
            .border_b_1()
            .border_color(rgb(theme.border))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)));
        for (text, width) in cells {
            let failed = entry.error.is_some();
            row = row.child(
                div()
                    .flex()
                    .flex_none()
                    .w(if width > 0.0 { px(width) } else { px(0.0) })
                    .flex_1()
                    .min_w(px(0.0))
                    .px_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.5))
                    .text_color(rgb(if failed { theme.danger } else { theme.text }))
                    .child(text),
            );
        }
        row.on_click(cx.listener(move |this, _event, _window, cx| {
            this.reuse_history_statement(index, cx);
        }))
        .into_any_element()
    }

    /// Load a history entry's statement into a new query tab.
    pub(super) fn reuse_history_statement(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(entry) = self.query_history.get(index).cloned() else {
            return;
        };
        self.open_new_query(cx);
        let Some(active) = self.active_query else {
            return;
        };
        if let Some(tab) = self.queries.get_mut(active) {
            tab.sql = entry.statement;
            tab.sql_revision += 1;
            tab.caret = tab.sql.len();
            // A reused statement has no saved file to diff against, so the tab starts clean.
            tab.baseline = tab.sql.clone();
        }
        cx.notify();
    }
}

/// The statement's time, as `HH:MM:SS`.
fn format_time(at: std::time::SystemTime) -> String {
    let datetime: chrono::DateTime<chrono::Local> = chrono::DateTime::from(at);
    datetime.format("%H:%M:%S").to_string()
}

/// A duration as DBeaver shows it: milliseconds below a second, then seconds.
fn format_duration(elapsed: std::time::Duration) -> String {
    let millis = elapsed.as_millis();
    if millis < 1000 {
        format!("{millis} ms")
    } else {
        format!("{:.2} s", elapsed.as_secs_f64())
    }
}

/// The statement on one line: the history column is narrow, and a wrapped statement would
/// break the row height.
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

//! The query editor's 输出 panel (DBeaver's `SQLEditorOutputViewer` over `SQLEditorOutputConsoleViewer`):
//! the database server output log — every message the server sent while running the tab's
//! statements (PostgreSQL notices, MySQL warnings, SQL Server `PRINT`, Oracle `DBMS_OUTPUT`) — with
//! a text filter, a severity filter, copy and clear.

use std::rc::Rc;
use std::sync::Arc;

use dbear_core::{OutputSeverity, ServerMessage};
use gpui_kit::component::Size;

use super::*;
use crate::session::{OUTPUT_MAX_RECORDS, OutputPanelState, OutputRecord};

/// One console line's height (`StyledText` with the monospace output font at 11.5px).
const OUTPUT_LINE_HEIGHT: f32 = 15.0;

/// Whether the console lists `record` (DBeaver's `filterOutput`): its severity is checked (or it
/// has none) and its line contains the filter text.
pub(super) fn output_record_listed(
    record: &OutputRecord,
    filter: &str,
    hidden_severities: &BTreeSet<OutputSeverity>,
) -> bool {
    if let Some(severity) = record.severity
        && hidden_severities.contains(&severity)
    {
        return false;
    }
    filter.is_empty() || record.line.contains(filter)
}

/// The records the console lists right now, in order.
fn listed_records(state: &OutputPanelState) -> impl Iterator<Item = &OutputRecord> {
    let filter = state.filter.as_str();
    state
        .records
        .iter()
        .filter(move |record| output_record_listed(record, filter, &state.hidden_severities))
}

/// The indexes into [`OutputPanelState::records`] of the listed records, for the list's row
/// callback, which reads the records back from the view instead of cloning them per frame.
fn listed_record_indices(state: &OutputPanelState) -> Vec<usize> {
    let filter = state.filter.as_str();
    state
        .records
        .iter()
        .enumerate()
        .filter(|(_, record)| output_record_listed(record, filter, &state.hidden_severities))
        .map(|(index, _)| index)
        .collect()
}

/// The listed records as clipboard text, one line each.
fn listed_text(state: &OutputPanelState) -> String {
    listed_records(state)
        .map(|record| record.line.as_str())
        .collect::<Vec<_>>()
        .join("\r\n")
}

impl AppView {
    /// The severities the tab's engine reports its server output with (DBeaver's
    /// `DBCServerOutputReaderExt#getSupportedSeverities`); empty while disconnected, or for an
    /// engine whose output has no severity.
    pub(super) fn query_output_severities(&self, query_index: usize) -> &'static [OutputSeverity] {
        self.queries
            .get(query_index)
            .and_then(|tab| tab.connection_index)
            .and_then(|index| self.connections.get(index))
            .and_then(|node| match &node.status {
                ConnectionStatus::Connected(connection) => Some(connection.output_severities()),
                _ => None,
            })
            .unwrap_or(&[])
    }

    /// The panel's filter field, built for the active tab (its text follows the tab's filter, so
    /// switching tabs rebuilds it).
    fn ensure_query_output_filter(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> Option<Entity<TextInput>> {
        let tab = self.queries.get(query_index)?;
        let tab_id = tab.id;
        if self.query_output_filter_tab == Some(tab_id)
            && let Some(input) = self.query_output_filter.clone()
        {
            return Some(input);
        }
        let theme = self.theme;
        let filter = tab.output.filter.clone();
        let weak = cx.entity().downgrade();
        let input = cx.new(|cx| {
            TextInput::new(
                theme,
                filter,
                TextInputOptions {
                    placeholder: t!("query.output.filter_placeholder").to_string().into(),
                    clearable: true,
                    text_size: Some(12.0),
                    size: Some(Size::XSmall),
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = weak.update(cx, |app, cx| app.set_query_output_filter(tab_id, text, cx));
            }))
        });
        self.query_output_filter = Some(input.clone());
        self.query_output_filter_tab = Some(tab_id);
        Some(input)
    }

    pub(super) fn set_query_output_filter(
        &mut self,
        tab_id: u64,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(tab) = self.queries.iter_mut().find(|tab| tab.id == tab_id) {
            tab.output.filter = text.to_string();
            cx.notify();
        }
    }

    /// Adds the server's messages of a finished run to the tab's 输出 panel (DBeaver's
    /// `dumpQueryServerOutput` → `SQLEditorOutputViewer#println`). While the panel is not showing,
    /// a run's new output opens it (`OUTPUT_PANEL_AUTO_SHOW`) or alerts its toolbar button
    /// (`updateOutputViewerIcon`), until the panel is opened.
    pub(super) fn append_query_output(
        &mut self,
        query_index: usize,
        generation: u64,
        messages: &[ServerMessage],
        cx: &mut Context<'_, Self>,
    ) {
        if messages.is_empty() {
            return;
        }
        let Some(tab) = self.queries.get_mut(query_index) else {
            return;
        };
        if tab.run_generation != generation {
            return;
        }
        {
            let records = &mut tab.output.records;
            for message in messages {
                records.push(OutputRecord {
                    severity: message.severity,
                    line: message.text.clone(),
                });
            }
            // The console trims its oldest lines past the water mark.
            let excess = records.len().saturating_sub(OUTPUT_MAX_RECORDS);
            if excess > 0 {
                records.drain(..excess);
            }
        }
        let showing = tab.extra_panels.contains(&SqlExtraPanel::Output)
            && tab.active_extra_panel == Some(SqlExtraPanel::Output);
        if showing || self.sql_output_auto_show {
            if !tab.extra_panels.contains(&SqlExtraPanel::Output) {
                tab.extra_panels.push(SqlExtraPanel::Output);
            }
            tab.active_extra_panel = Some(SqlExtraPanel::Output);
            tab.output.unread = false;
            let last = listed_records(&tab.output).count();
            // Applied on the list's next layout, so the new last line is at the bottom.
            self.query_output_scroll
                .scroll_to_item_strict(last.saturating_sub(1), ScrollStrategy::Bottom);
        } else {
            tab.output.unread = true;
        }
        cx.notify();
    }

    /// `SQLEditorOutputViewer#clearOutput`: the context menu's 清除.
    pub(super) fn clear_query_output(&mut self, query_index: usize, cx: &mut Context<'_, Self>) {
        if let Some(tab) = self.queries.get_mut(query_index) {
            tab.output.records.clear();
            tab.output.unread = false;
            cx.notify();
        }
    }

    /// Opens or closes the severity checkboxes (DBeaver's filter drop-down menu).
    fn toggle_query_output_severity_filter(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(tab) = self.queries.get_mut(query_index) {
            tab.output.severity_filter_open = !tab.output.severity_filter_open;
            cx.notify();
        }
    }

    /// Checks or unchecks one severity in the filter (`ToggleSeverityAction#run`).
    fn toggle_query_output_severity(
        &mut self,
        query_index: usize,
        severity: OutputSeverity,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(tab) = self.queries.get_mut(query_index) {
            let hidden = &mut tab.output.hidden_severities;
            if !hidden.remove(&severity) {
                hidden.insert(severity);
            }
            cx.notify();
        }
    }

    /// Copies the listed lines to the clipboard (`fillDefaultStyledTextContextMenu`'s Copy, for
    /// the whole console since a range of it cannot be selected here).
    fn copy_query_output(&mut self, query_index: usize, cx: &mut Context<'_, Self>) {
        if let Some(tab) = self.queries.get(query_index) {
            let text = listed_text(&tab.output);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    /// The 输出 panel body: the filter row, the severity checkboxes while open, and the console.
    pub(super) fn render_query_output_panel(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(filter_input) = self.ensure_query_output_filter(query_index, cx) else {
            return div().into_any_element();
        };
        let Some(query) = self.queries.get(query_index) else {
            return div().into_any_element();
        };
        let tab_id = query.id;
        let severities = self.query_output_severities(query_index);
        let filter_open = query.output.severity_filter_open;
        let hidden = query.output.hidden_severities.clone();
        let listed: Arc<Vec<usize>> = Arc::new(listed_record_indices(&query.output));
        let count = listed.len();

        // The filter row (`filterComposite`): the search field, the severity filter and the
        // console's own actions.
        let mut filter_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .flex_none()
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(div().flex_1().min_w(px(80.0)).child(filter_input));
        if !severities.is_empty() {
            filter_row = filter_row.child(
                ui::icon_button(
                    format!("query-output-severities-{tab_id}"),
                    "icons/filter.svg",
                    if filter_open {
                        theme.brand
                    } else {
                        theme.text_muted
                    },
                    20.0,
                    20.0,
                    false,
                    theme,
                    cx.listener(move |this, _event, _window, cx| {
                        this.toggle_query_output_severity_filter(query_index, cx)
                    }),
                )
                .tooltip(ui::text_tooltip(t!("query.output.filter_severities"))),
            );
        }
        filter_row = filter_row
            .child(
                ui::icon_button(
                    format!("query-output-copy-{tab_id}"),
                    "icons/copy.svg",
                    theme.text_muted,
                    20.0,
                    20.0,
                    false,
                    theme,
                    cx.listener(move |this, _event, _window, cx| {
                        this.copy_query_output(query_index, cx)
                    }),
                )
                .tooltip(ui::text_tooltip(t!("query.output.copy"))),
            )
            .child(
                ui::icon_button(
                    format!("query-output-clear-{tab_id}"),
                    "icons/cross.svg",
                    theme.text_muted,
                    20.0,
                    20.0,
                    false,
                    theme,
                    cx.listener(move |this, _event, _window, cx| {
                        this.clear_query_output(query_index, cx)
                    }),
                )
                .tooltip(ui::text_tooltip(t!("query.output.clear"))),
            );

        let severity_row = (filter_open && !severities.is_empty()).then(|| {
            let mut row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .flex_none()
                .border_b_1()
                .border_color(rgb(theme.border));
            for &severity in severities {
                let checked = !hidden.contains(&severity);
                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "query-output-severity-{tab_id}-{}",
                            severity.label_key()
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text))
                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.toggle_query_output_severity(query_index, severity, cx)
                        }))
                        .child(checkbox_box(checked, theme))
                        .child(t!(severity.label_key()).to_string()),
                );
            }
            row
        });

        let body: AnyElement = if count == 0 {
            div()
                .flex()
                .flex_1()
                .min_h(px(0.0))
                .items_center()
                .justify_center()
                .p_2()
                .text_color(rgb(theme.text_muted))
                .child(t!("query.panel.output_empty").to_string())
                .into_any_element()
        } else {
            // The rows read their record back from the view, so nothing is cloned per frame but
            // the handful of lines on screen.
            let weak = cx.entity().downgrade();
            uniform_list(
                SharedString::from(format!("query-output-lines-{tab_id}")),
                count,
                move |range, _window, cx| {
                    let view = weak.upgrade();
                    range
                        .map(|index| {
                            let mut line = div()
                                .id(SharedString::from(format!(
                                    "query-output-line-{tab_id}-{index}"
                                )))
                                .flex()
                                .flex_none()
                                .items_center()
                                .h(px(OUTPUT_LINE_HEIGHT))
                                .px_2()
                                .whitespace_nowrap()
                                .text_color(rgb(theme.text));
                            let text = view.as_ref().and_then(|view| {
                                let tab = view.read(cx).queries.get(query_index)?;
                                let record = tab.output.records.get(*listed.get(index)?)?;
                                Some(record.line.clone())
                            });
                            if let Some(text) = text {
                                line = line.tooltip(ui::text_tooltip(text.clone())).child(text);
                            }
                            line.into_any_element()
                        })
                        .collect::<Vec<_>>()
                },
            )
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .track_scroll(&self.query_output_scroll)
            .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(rgb(theme.editor_bg))
            .font_family("Consolas")
            .text_size(px(11.5))
            .child(filter_row)
            .children(severity_row)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(severity: Option<OutputSeverity>, line: &str) -> OutputRecord {
        OutputRecord {
            severity,
            line: line.to_string(),
        }
    }

    #[test]
    fn a_hidden_severity_is_not_listed_and_a_line_without_one_always_is() {
        let mut hidden = BTreeSet::new();
        hidden.insert(OutputSeverity::Notice);
        assert!(!output_record_listed(
            &record(Some(OutputSeverity::Notice), "notice"),
            "",
            &hidden
        ));
        assert!(output_record_listed(
            &record(Some(OutputSeverity::Warning), "warning"),
            "",
            &hidden
        ));
        assert!(output_record_listed(
            &record(None, "DBMS_OUTPUT line"),
            "",
            &hidden
        ));
    }

    #[test]
    fn the_filter_text_matches_a_part_of_the_line() {
        let state = OutputPanelState {
            records: vec![
                record(
                    Some(OutputSeverity::Notice),
                    "relation does not exist, skipping",
                ),
                record(None, "Data truncated for column 'a' at row 1"),
                record(
                    Some(OutputSeverity::Warning),
                    "there is no transaction in progress",
                ),
            ],
            filter: "tr".to_string(),
            ..Default::default()
        };
        let indices = listed_record_indices(&state);
        assert_eq!(indices, vec![1, 2]);
        let listed: Vec<&str> = listed_records(&state)
            .map(|record| record.line.as_str())
            .collect();
        assert_eq!(
            listed,
            [
                "Data truncated for column 'a' at row 1",
                "there is no transaction in progress",
            ]
        );
        assert_eq!(
            listed_text(&state),
            "Data truncated for column 'a' at row 1\r\nthere is no transaction in progress"
        );

        // An empty filter lists every record; a hidden severity drops its lines even then.
        let mut unfiltered = state.clone();
        unfiltered.filter.clear();
        assert_eq!(listed_record_indices(&unfiltered), vec![0, 1, 2]);
        unfiltered.hidden_severities.insert(OutputSeverity::Warning);
        assert_eq!(listed_record_indices(&unfiltered), vec![0, 1]);
    }
}

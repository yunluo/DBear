//! The grid's value viewer (F2), as in Navicat: a panel under the grid that shows the selected
//! cell's whole value in a multi-line editor, for reading or editing long text. Like DBeaver's
//! value viewer it offers representation tabs — 文本 (the editable raw text), JSON (a
//! highlighted, 格式化-able read-only preview) and 十六进制 (a hex dump of the bytes).
//!
//! The panel takes the focus. Ctrl/⌘+Enter saves through the in-place editor's own commit path
//! (so undo, pending inserts and the unsaved marker behave exactly as for an inline edit) and Esc
//! closes it; on a read-only grid it is a viewer. The representation tabs keep one editor each,
//! built on demand: the text editor holds the user's in-progress edit, the JSON and hex editors
//! are read-only previews of the loaded value.

use super::*;
use gpui_kit::component::switch::Switch;

/// The value editor's height, in px.
const VALUE_EDITOR_HEIGHT: f32 = 180.0;

/// One representation tab of the value viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueViewKind {
    /// The raw text, editable on a writable grid.
    Text,
    /// The value as JSON: highlighted, with the 格式化 switch; read-only.
    Json,
    /// A hex dump of the value's UTF-8 bytes; read-only.
    Hex,
}

impl ValueViewKind {
    /// Every representation, in tab order.
    pub(super) const ALL: [ValueViewKind; 3] =
        [ValueViewKind::Text, ValueViewKind::Json, ValueViewKind::Hex];

    /// The slot in [`ValueEditor::editors`].
    fn index(self) -> usize {
        match self {
            ValueViewKind::Text => 0,
            ValueViewKind::Json => 1,
            ValueViewKind::Hex => 2,
        }
    }

    /// The i18n key of the tab label.
    fn label_key(self) -> &'static str {
        match self {
            ValueViewKind::Text => "grid.value.view.text",
            ValueViewKind::Json => "grid.value.view.json",
            ValueViewKind::Hex => "grid.value.view.hex",
        }
    }
}

/// An open value viewer.
pub(super) struct ValueEditor {
    row: usize,
    col: usize,
    column: String,
    /// The value it was loaded with, to tell whether the panel's text was changed.
    original: String,
    /// The active representation tab.
    view: ValueViewKind,
    /// Whether the JSON tab pretty-prints (the 格式化 switch, shown for valid JSON only).
    json_formatted: bool,
    /// One editor per representation, built lazily by `ensure_value_editor_view`. Keeping
    /// separate entities preserves the text tab's in-progress edit across tab switches.
    editors: [Option<Entity<ui::SqlEditor>>; 3],
    /// Focus the active editor on the next frame (it is built on its first render, or the tab
    /// has just changed).
    focus_pending: bool,
}

impl ValueEditor {
    /// The value the JSON tab shows: pretty-printed when the 格式化 switch is on, otherwise the
    /// value as loaded. A value that is not valid JSON shows as-is.
    fn json_content(&self) -> String {
        if !self.json_formatted {
            return self.original.clone();
        }
        serde_json::from_str::<serde_json::Value>(&self.original)
            .ok()
            .and_then(|value| serde_json::to_string_pretty(&value).ok())
            .unwrap_or_else(|| self.original.clone())
    }

    /// The value the active representation's editor starts with.
    fn view_content(&self, view: ValueViewKind) -> String {
        match view {
            ValueViewKind::Text => self.original.clone(),
            ValueViewKind::Json => self.json_content(),
            ValueViewKind::Hex => hex_dump(&self.original),
        }
    }

    /// The text tab's current text — the edit a save writes back. The tab's editor is built
    /// lazily, so an unopened tab falls back to the loaded value.
    fn text_tab_value(&self, cx: &App) -> String {
        self.editors[ValueViewKind::Text.index()]
            .as_ref()
            .map(|editor| editor.read(cx).text().to_string())
            .unwrap_or_else(|| self.original.clone())
    }
}

impl GridView {
    /// F2: open the value viewer on the cursor cell (closing any in-place editor first).
    pub(super) fn open_value_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        // F2 again closes it.
        if self.value_editor.is_some() {
            self.save_value_editor(window, cx);
            return;
        }
        let Some((row, col)) = self.selection_cursor_logical() else {
            return;
        };
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        let (value, column) = self.cell_value_and_column(row, col);
        let view = auto_view_for(&value);
        self.close_calc_panel();
        self.close_grouping_panel();
        if self.record_view.is_none() {
            self.state.selection = Some(CellSelection::new(row, col));
        }
        self.value_editor = Some(ValueEditor {
            row,
            col,
            column,
            original: value,
            view,
            json_formatted: true,
            editors: [None, None, None],
            focus_pending: true,
        });
        cx.notify();
    }

    /// A cell's current text (a staged edit, else the loaded value) and its column's name.
    fn cell_value_and_column(&self, row: usize, col: usize) -> (String, String) {
        let value = self
            .staged_value(row, col)
            .cloned()
            .flatten()
            .unwrap_or_else(|| match self.row_at(row) {
                Some(GridRow::Data(data)) => self.state.rows[data]
                    .get(self.state.source_col(col))
                    .map(|cell| cell.as_edit_string())
                    .unwrap_or_default(),
                _ => String::new(),
            });
        let column = self
            .state
            .columns
            .get(col)
            .map(|column| column.name.clone())
            .unwrap_or_default();
        (value, column)
    }

    /// Write `text` into `(row, col)` through the in-place editor's commit path (undo, pending
    /// inserts and auto-commit behave as for an inline edit), keeping the current selection.
    fn store_cell_text(
        &mut self,
        (row, col): (usize, usize),
        text: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.state.editable {
            return;
        }
        // Record view keeps its own transposed selection; the grid selection is only swapped in
        // grid mode (where begin_edit reads it to build a multi-cell preview).
        let selection = if self.record_view.is_none() {
            let saved = self.state.selection.take();
            self.state.selection = Some(CellSelection::new(row, col));
            Some(saved)
        } else {
            None
        };
        self.begin_edit((row, col), None, window, cx);
        if let Some(cell_editor) = self.cell_editor.as_mut() {
            cell_editor.value = text;
        }
        self.commit_editor(cx);
        if let Some(selection) = selection {
            self.state.selection = selection;
        }
    }

    /// While the panel is open, follow the grid's cursor: when it moved to another cell, save a
    /// changed value into the old cell first, then show the new cell's value. The editors are
    /// rebuilt around the new value (which may deserve another representation tab).
    fn follow_cursor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(cursor) = self.selection_cursor_logical() else {
            return;
        };
        let Some(value_editor) = self.value_editor.as_ref() else {
            return;
        };
        let old = (value_editor.row, value_editor.col);
        if cursor == old
            || cursor.0 >= self.display_row_count()
            || cursor.1 >= self.state.visible_columns
        {
            return;
        }
        let text = value_editor.text_tab_value(cx);
        if text != value_editor.original {
            self.store_cell_text(old, text, window, cx);
        }
        let (value, column) = self.cell_value_and_column(cursor.0, cursor.1);
        if let Some(value_editor) = self.value_editor.as_mut() {
            value_editor.row = cursor.0;
            value_editor.col = cursor.1;
            value_editor.column = column;
            value_editor.original = value.clone();
            // Keep the tab the user picked when the new value still fits it; a JSON tab over
            // non-JSON falls back to the text editor, like the auto choice would.
            if value_editor.view == ValueViewKind::Json && !value_is_json(&value) {
                value_editor.view = ValueViewKind::Text;
            }
            value_editor.json_formatted = true;
            value_editor.editors = [None, None, None];
        }
    }

    /// Save the value viewer's text tab into its cell (when the grid is editable) and close it.
    pub(super) fn save_value_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(value_editor) = self.value_editor.take() else {
            return;
        };
        let text = value_editor.text_tab_value(cx);
        if text != value_editor.original {
            self.store_cell_text((value_editor.row, value_editor.col), text, window, cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Close the value viewer without saving.
    fn close_value_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.value_editor.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Switch the value viewer's representation tab.
    pub(super) fn set_value_view(&mut self, view: ValueViewKind, cx: &mut Context<'_, Self>) {
        let Some(value_editor) = self.value_editor.as_mut() else {
            return;
        };
        if value_editor.view == view {
            return;
        }
        value_editor.view = view;
        value_editor.focus_pending = true;
        cx.notify();
    }

    /// The JSON tab's 格式化 switch: on pretty-prints the value, off shows it as loaded.
    pub(super) fn set_value_json_formatted(&mut self, formatted: bool, cx: &mut Context<'_, Self>) {
        let Some(value_editor) = self.value_editor.as_mut() else {
            return;
        };
        value_editor.json_formatted = formatted;
        if let Some(editor) = value_editor.editors[ValueViewKind::Json.index()].as_ref() {
            let content = value_editor.json_content();
            editor.update(cx, |editor, cx| editor.set_text(content, cx));
        }
        cx.notify();
    }

    /// Build the representation's editor (options and read-only per tab).
    fn build_value_editor(
        view: ValueViewKind,
        editable: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<ui::SqlEditor> {
        let options = match view {
            ValueViewKind::Text => ui::SqlEditorOptions {
                language: "text".into(),
                line_number: false,
                readonly: !editable,
                ..Default::default()
            },
            ValueViewKind::Json => ui::SqlEditorOptions {
                language: "json".into(),
                line_number: true,
                readonly: true,
                ..Default::default()
            },
            ValueViewKind::Hex => ui::SqlEditorOptions {
                language: "text".into(),
                line_number: false,
                readonly: true,
                ..Default::default()
            },
        };
        let editor = cx.new(|cx| ui::SqlEditor::new(cx).options(options));
        editor.update(cx, |editor, cx| editor.focus_when_ready(window, cx));
        editor
    }

    /// Make sure the active representation tab has its editor, building it on demand.
    fn ensure_value_editor_view(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(value_editor) = self.value_editor.as_mut() else {
            return;
        };
        let view = value_editor.view;
        if value_editor.editors[view.index()].is_some() {
            return;
        }
        let editable = self.state.editable;
        let content = value_editor.view_content(view);
        let editor = Self::build_value_editor(view, editable, window, cx);
        editor.update(cx, |editor, cx| editor.set_text(content, cx));
        value_editor.editors[view.index()] = Some(editor);
    }

    /// The panel under the grid, when the value viewer is open.
    pub(super) fn render_value_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        self.follow_cursor(window, cx);
        let theme = self.theme;
        let editable = self.state.editable;
        self.ensure_value_editor_view(window, cx);

        // Snapshot what the header and the editor need, so the `value_editor` borrow ends before
        // the widget tree is built (its listeners need `&self`).
        let (view, json_formatted, column, show_format_switch, editor) = {
            let value_editor = self.value_editor.as_mut()?;
            if value_editor.focus_pending
                && let Some(editor) = value_editor.editors[value_editor.view.index()].as_ref()
            {
                if editor.update(cx, |editor, cx| editor.focus(window, cx)) {
                    value_editor.focus_pending = false;
                } else {
                    cx.notify();
                }
            }
            (
                value_editor.view,
                value_editor.json_formatted,
                value_editor.column.clone(),
                value_editor.view == ValueViewKind::Json && value_is_json(&value_editor.original),
                value_editor.editors[value_editor.view.index()].clone(),
            )
        };
        let hint = if editable {
            t!("grid.value_editor.hint_edit").to_string()
        } else {
            t!("grid.value_editor.hint_read").to_string()
        };

        let mut tabs = div().flex().flex_row().items_center().gap_1();
        for tab in ValueViewKind::ALL {
            tabs = tabs.child(self.value_view_tab(tab, view == tab, cx));
        }

        let weak = cx.entity().downgrade();
        Some(
            div()
                .id("grid-value-editor")
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .h(px(VALUE_EDITOR_HEIGHT))
                .border_t_1()
                .border_color(rgb(theme.border))
                .bg(rgb(theme.input_bg))
                // Ctrl/⌘+Enter saves and Esc closes; captured before the editor sees them.
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let keystroke = &event.keystroke;
                    let secondary = keystroke.modifiers.control || keystroke.modifiers.platform;
                    if keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close_value_editor(window, cx);
                    } else if (keystroke.key == "f2" && !secondary)
                        || (keystroke.key == "enter" && secondary)
                    {
                        cx.stop_propagation();
                        this.save_value_editor(window, cx);
                    }
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(column)
                        .child(div().flex_1())
                        .child(tabs)
                        .when(show_format_switch, |header| {
                            header.child(
                                Switch::new("grid-value-editor-format")
                                    .xsmall()
                                    .checked(json_formatted)
                                    .label(t!("grid.value_editor.format").to_string())
                                    .tooltip(t!("grid.value_editor.format_hint").to_string())
                                    .on_change(move |checked, _window, cx| {
                                        let checked = *checked;
                                        let _ = weak.update(cx, |grid, cx| {
                                            grid.set_value_json_formatted(checked, cx)
                                        });
                                    }),
                            )
                        })
                        .child(hint),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .when_some(editor, |area, editor| area.child(editor)),
                )
                .into_any_element(),
        )
    }

    /// One representation tab button, styled like the routine editor's sub-tabs.
    fn value_view_tab(
        &self,
        tab: ValueViewKind,
        active: bool,
        cx: &mut Context<'_, Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id(SharedString::from(format!(
                "grid-value-view-{}",
                tab.index()
            )))
            .flex()
            .items_center()
            .justify_center()
            .px_2()
            .h(px(18.0))
            .rounded_sm()
            .text_size(px(11.0))
            .cursor_pointer()
            .when(active, move |style| {
                style
                    .bg(rgb(theme.brand_muted))
                    .text_color(rgb(theme.brand))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!active, move |style| {
                style
                    .text_color(rgb(theme.text_muted))
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.set_value_view(tab, cx);
            }))
            .child(t!(tab.label_key()).to_string())
    }
}

/// The representation a value starts on: JSON gets the highlighted tab, byte soup gets the hex
/// dump, everything else the plain text editor.
fn auto_view_for(value: &str) -> ValueViewKind {
    if value_is_json(value) {
        ValueViewKind::Json
    } else if value_looks_binary(value) {
        ValueViewKind::Hex
    } else {
        ValueViewKind::Text
    }
}

/// Whether the value is a JSON object or array (scalars would turn every number into "JSON").
fn value_is_json(value: &str) -> bool {
    let trimmed = value.trim_start();
    (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
}

/// Whether the value looks like binary data rather than text: NUL bytes or many control
/// characters in the first KiB.
fn value_looks_binary(value: &str) -> bool {
    let sample = &value.as_bytes()[..value.len().min(1024)];
    let controls = sample
        .iter()
        .filter(|&&byte| {
            byte == 0 || (byte < 0x20 && byte != b'\n' && byte != b'\r' && byte != b'\t')
        })
        .count();
    controls * 20 > sample.len()
}

/// The value's UTF-8 bytes as a hex dump (`offset  hex pairs  |ascii|`), capped at 8 KiB with a
/// trailing notice.
fn hex_dump(value: &str) -> String {
    const LIMIT: usize = 8 * 1024;
    const WIDTH: usize = 16;
    let bytes = value.as_bytes();
    let mut out = String::new();
    let mut offset = 0;
    while offset < bytes.len() && offset < LIMIT {
        let end = (offset + WIDTH).min(bytes.len());
        let chunk = &bytes[offset..end];
        out.push_str(&format!("{offset:08X}  "));
        for index in 0..WIDTH {
            if index == 8 {
                out.push(' ');
            }
            match chunk.get(index) {
                Some(byte) => out.push_str(&format!("{byte:02X} ")),
                None => out.push_str("   "),
            }
        }
        out.push_str(" |");
        for byte in chunk {
            out.push(if (0x20..0x7F).contains(byte) {
                *byte as char
            } else {
                '.'
            });
        }
        out.push_str("|\n");
        offset += WIDTH;
    }
    if bytes.len() > LIMIT {
        out.push_str(&t!("grid.value.hex_truncated").to_string());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_view_detects_json_objects_and_arrays() {
        assert_eq!(auto_view_for(r#"{"a": 1}"#), ValueViewKind::Json);
        assert_eq!(auto_view_for("[1, 2, 3]"), ValueViewKind::Json);
        // Scalars and broken JSON stay on the text tab.
        assert_eq!(auto_view_for("42"), ValueViewKind::Text);
        assert_eq!(auto_view_for("\"text\""), ValueViewKind::Text);
        assert_eq!(auto_view_for("{not json"), ValueViewKind::Text);
        assert_eq!(auto_view_for(""), ValueViewKind::Text);
    }

    #[test]
    fn auto_view_detects_binary_values() {
        let mut binary = String::from("PK");
        binary.push('\u{0}');
        binary.push_str(&"x".repeat(10));
        assert_eq!(auto_view_for(&binary), ValueViewKind::Hex);
        // A single stray NUL in mostly-readable text stays on the text tab.
        let mut mostly_text = String::from("hello");
        mostly_text.push('\u{0}');
        mostly_text.push_str(&"x".repeat(200));
        assert_eq!(auto_view_for(&mostly_text), ValueViewKind::Text);
        assert_eq!(
            auto_view_for("plain text\nwith newlines"),
            ValueViewKind::Text
        );
        assert_eq!(auto_view_for("tab\tseparated"), ValueViewKind::Text);
    }

    #[test]
    fn hex_dump_formats_offsets_ascii_and_truncates() {
        let dump = hex_dump("AB");
        assert!(dump.starts_with("00000000  41 42"), "dump: {dump}");
        assert!(dump.contains("|AB|"), "dump: {dump}");

        let long = "x".repeat(8 * 1024 + 4);
        let dump = hex_dump(&long);
        assert!(dump.contains("…"), "expected the truncation notice: {dump}");
    }

    #[test]
    fn json_content_pretty_prints_and_keeps_invalid_asis() {
        let mut editor = editor_with("{\"a\":1}");
        editor.json_formatted = true;
        assert_eq!(
            editor.json_content(),
            "{\n  \"a\": 1\n}",
            "pretty: {}",
            editor.json_content()
        );
        editor.json_formatted = false;
        assert_eq!(editor.json_content(), "{\"a\":1}");
        editor.original = "{broken".into();
        editor.json_formatted = true;
        assert_eq!(editor.json_content(), "{broken");
    }

    /// A [`ValueEditor`] with every field at its open-time default.
    fn editor_with(original: &str) -> ValueEditor {
        ValueEditor {
            row: 0,
            col: 0,
            column: "notes".into(),
            original: original.into(),
            view: auto_view_for(original),
            json_formatted: true,
            editors: [None, None, None],
            focus_pending: false,
        }
    }
}

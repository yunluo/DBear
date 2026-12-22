//! DBeaver's result-grid clipboard extensions: Advanced Copy (Copy Special / Copy Special with
//! last settings), Advanced Paste (Paste Special), quote-aware TSV formatting/parsing and the two
//! modal dialogs' state and rendering.
//!
//! The formatting/parsing rules mirror DBeaver's `SpreadsheetPresentation.copySelection` and
//! `parseGridLines`, and the dialog fields mirror `AdvancedCopyConfigDialog` /
//! `AdvancedPasteConfigDialog`.

use super::dialogs::{DIALOG_ENTRANCE, take_dialog_focus};
use super::*;
use dbear_config::{GridCopyFormat, GridCopySettings, GridPasteSettings};
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;

/// DBeaver's ordinary Ctrl+C settings: plain TSV, quoting cells that contain a delimiter, no
/// header/row numbers.
pub(super) fn plain_copy_settings() -> GridCopySettings {
    GridCopySettings {
        copy_header: false,
        copy_row_numbers: false,
        quote_cells: true,
        force_quotes: false,
        copy_html: false,
        ..GridCopySettings::default()
    }
}

/// Format a copied cell matrix as delimited text (DBeaver's `copySelection` quoting rule: a cell
/// is wrapped in the quote string when always-quote is on, or quoting is on, more than one cell is
/// selected, the cell is non-empty and it contains the column or row delimiter).
pub(super) fn format_copy_text(
    block: &[Vec<Option<String>>],
    headers: Option<&[String]>,
    row_numbers: Option<&[usize]>,
    settings: &GridCopySettings,
    multiple_cells: bool,
) -> String {
    let column_delimiter = if settings.column_delimiter.is_empty() {
        "\t"
    } else {
        &settings.column_delimiter
    };
    let row_delimiter = if settings.row_delimiter.is_empty() {
        "\n"
    } else {
        &settings.row_delimiter
    };
    let quote = if settings.quote_string.is_empty() {
        "\""
    } else {
        &settings.quote_string
    };
    let quote_cells = settings.quote_cells && multiple_cells;
    let force_quotes = settings.force_quotes;
    let mut out = String::new();
    if settings.copy_header
        && let Some(headers) = headers
    {
        if settings.copy_row_numbers {
            out.push('#');
            out.push_str(column_delimiter);
        }
        for (index, header) in headers.iter().enumerate() {
            if index > 0 {
                out.push_str(column_delimiter);
            }
            out.push_str(header);
        }
        out.push_str(row_delimiter);
    }
    for (row_index, row) in block.iter().enumerate() {
        if row_index > 0 {
            out.push_str(row_delimiter);
        }
        let mut first = true;
        if settings.copy_row_numbers {
            if let Some(number) = row_numbers
                .and_then(|numbers| numbers.get(row_index))
                .copied()
                .or(Some(row_index + 1))
            {
                out.push_str(&number.to_string());
                first = false;
            }
        }
        for value in row {
            if !first {
                out.push_str(column_delimiter);
            }
            first = false;
            let text = value.as_deref().unwrap_or("");
            out.push_str(&maybe_quoted(
                text,
                quote,
                column_delimiter,
                row_delimiter,
                quote_cells,
                force_quotes,
            ));
        }
    }
    out
}

fn maybe_quoted(
    text: &str,
    quote: &str,
    column_delimiter: &str,
    row_delimiter: &str,
    quote_cells: bool,
    force_quotes: bool,
) -> String {
    let wrap = force_quotes
        || (quote_cells
            && !text.is_empty()
            && (text.contains(column_delimiter) || text.contains(row_delimiter)));
    if wrap {
        format!("{quote}{text}{quote}")
    } else {
        text.to_string()
    }
}

/// Port of DBeaver's `SpreadsheetPresentation.parseGridLines`: tab-separated cells, newline row
/// delimiter (kept inside a cell when `split_rows` is off), `\r` ignored outside quotes and
/// double-quote quoting unless `ignore_quotes` is set.
pub(super) fn parse_grid_lines(
    text: &str,
    split_rows: bool,
    ignore_quotes: bool,
) -> Vec<Vec<String>> {
    const COLUMN_DELIMITER: char = '\t';
    const ROW_DELIMITER: char = '\n';
    const TRASH_DELIMITER: char = '\r';
    const QUOTE: char = '"';
    let chars: Vec<char> = text.chars().collect();
    let length = chars.len();
    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut cell = String::new();
    let mut current_line: Vec<String> = Vec::new();
    let mut in_quote = false;
    for i in 0..length {
        let c = chars[i];
        if in_quote && c != QUOTE {
            cell.push(c);
            continue;
        }
        match c {
            COLUMN_DELIMITER | ROW_DELIMITER => {
                current_line.push(std::mem::take(&mut cell));
                if c == ROW_DELIMITER && split_rows {
                    lines.push(std::mem::take(&mut current_line));
                }
            }
            TRASH_DELIMITER => {}
            QUOTE => {
                if ignore_quotes {
                    cell.push(c);
                } else if in_quote {
                    if i == length - 1
                        || matches!(
                            chars[i + 1],
                            COLUMN_DELIMITER | TRASH_DELIMITER | ROW_DELIMITER
                        )
                    {
                        in_quote = false;
                    } else {
                        cell.push(c);
                    }
                } else if cell.is_empty() {
                    let mut closes = false;
                    for k in (i + 1)..length {
                        if chars[k] == QUOTE
                            && (k == length - 1
                                || matches!(
                                    chars[k + 1],
                                    COLUMN_DELIMITER | TRASH_DELIMITER | ROW_DELIMITER
                                ))
                        {
                            closes = true;
                            break;
                        }
                    }
                    if closes {
                        in_quote = true;
                    } else {
                        cell.push(c);
                    }
                } else {
                    cell.push(c);
                }
            }
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() {
        current_line.push(cell);
    }
    if !current_line.is_empty() {
        lines.push(current_line);
    }
    lines
}

/// Plain paste parser over [`parse_grid_lines`]: `NULL` stays SQL NULL and empty lines are
/// dropped like the old TSV parser.
pub(super) fn parse_clipboard_cells(text: &str) -> Vec<Vec<Option<String>>> {
    parse_grid_lines(text, true, false)
        .into_iter()
        .filter(|line| !(line.len() == 1 && line[0].is_empty()))
        .map(|line| {
            line.into_iter()
                .map(|cell| if cell == "NULL" { None } else { Some(cell) })
                .collect()
        })
        .collect()
}

impl GridView {
    /// Open DBeaver's Advanced Copy dialog for this grid (Ctrl+Shift+C).
    pub(super) fn open_copy_special_dialog(&mut self, cx: &mut Context<'_, Self>) {
        let grid_id = self.state.id;
        let app = self.app.clone();
        cx.defer(move |cx| {
            let _ = app.update(cx, |app, cx| {
                app.start_copy_special_dialog(grid_id, cx);
            });
        });
    }

    /// Ctrl+Shift+Alt+C: copy with the last Advanced Copy settings, without opening the dialog.
    pub(super) fn copy_special_with_last_settings(&mut self, cx: &mut Context<'_, Self>) {
        let settings = self
            .app
            .upgrade()
            .map(|app| app.read(cx).grid_copy_settings.clone())
            .unwrap_or_else(plain_copy_settings);
        self.copy_selection_with_settings(&settings, cx);
    }

    /// Open DBeaver's Advanced Paste Options dialog for this grid (Ctrl+Shift+V).
    pub(super) fn open_paste_special_dialog(&mut self, cx: &mut Context<'_, Self>) {
        let grid_id = self.state.id;
        let app = self.app.clone();
        cx.defer(move |cx| {
            let _ = app.update(cx, |app, cx| {
                app.start_paste_special_dialog(grid_id, cx);
            });
        });
    }

    fn write_copied_clipboard(
        &mut self,
        block: Vec<Vec<Option<String>>>,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        {
            let mut clipboard = self.clipboard.borrow_mut();
            clipboard.block = Some(block);
            clipboard.text = Some(text);
        }
        cx.notify();
    }

    /// DBeaver's `copySelection` over the grid or record view, formatted by `settings`.
    pub(super) fn copy_selection_with_settings(
        &mut self,
        settings: &GridCopySettings,
        cx: &mut Context<'_, Self>,
    ) {
        if self.record_view.is_some() {
            self.copy_record_selection_with_settings(settings, cx);
            return;
        }
        let Some(selection) = self.state.selection.clone() else {
            return;
        };
        let (start_row, end_row) = selection.rows();
        let (start_col, end_col) = selection.cols();
        if start_row > end_row || start_col > end_col {
            return;
        }
        let headers: Vec<String> = (start_col..=end_col)
            .map(|col| {
                self.state
                    .columns
                    .get(col)
                    .map(|column| column.name.clone())
                    .unwrap_or_default()
            })
            .collect();
        let row_numbers: Vec<usize> = (start_row..=end_row).map(|row| row + 1).collect();
        let mut block = Vec::with_capacity(end_row - start_row + 1);
        for row in start_row..=end_row {
            let mut values = Vec::with_capacity(end_col - start_col + 1);
            for col in start_col..=end_col {
                values.push(if selection.contains(row, col) {
                    self.cell_edit_value(row, col)
                } else {
                    None
                });
            }
            block.push(values);
        }
        let multiple_cells = !selection.is_single_cell();
        let text = format_copy_text(
            &block,
            Some(&headers),
            Some(&row_numbers),
            settings,
            multiple_cells,
        );
        self.write_copied_clipboard(block, text, cx);
    }

    /// The record view's transposed copy: rows are fields, columns are the records shown as
    /// columns (`行 #N` headers).
    pub(super) fn copy_record_selection_with_settings(
        &mut self,
        settings: &GridCopySettings,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(view) = self.record_view.as_ref() else {
            return;
        };
        let Some(selection) = view.selection.clone() else {
            return;
        };
        let records = view.records.clone();
        let layout = self.record_rows();
        let (field_start, field_end) = selection.rows();
        let (record_start, record_end) = selection.cols();
        if field_start > field_end || record_start > record_end || field_start >= layout.len() {
            return;
        }
        let field_end = field_end.min(layout.len() - 1);
        let headers: Vec<String> = (record_start..=record_end)
            .map(|record| {
                let row = records.get(record).copied().unwrap_or(record) + 1;
                t!("grid.record.row_header", row = row).to_string()
            })
            .collect();
        let row_numbers: Vec<usize> = (field_start..=field_end).map(|row| row + 1).collect();
        let mut block = Vec::with_capacity(field_end - field_start + 1);
        for layout_row in field_start..=field_end {
            let Some(entry) = layout.get(layout_row) else {
                continue;
            };
            let mut values = Vec::with_capacity(record_end - record_start + 1);
            for record in record_start..=record_end {
                let value = if selection.contains(layout_row, record) {
                    if entry.path.is_empty() {
                        records
                            .get(record)
                            .and_then(|&row| self.cell_edit_value(row, entry.field))
                    } else {
                        self.record_child_cell(entry.field, &entry.path, record)
                            .and_then(|cell| cell.copy)
                    }
                } else {
                    None
                };
                values.push(value);
            }
            block.push(values);
        }
        let multiple_cells = !selection.is_single_cell();
        let text = format_copy_text(
            &block,
            Some(&headers),
            Some(&row_numbers),
            settings,
            multiple_cells,
        );
        self.write_copied_clipboard(block, text, cx);
    }

    /// Advanced Paste (DBeaver's `SpreadsheetPresentation.pasteFromClipboard(settings)`).
    pub(super) fn paste_special(
        &mut self,
        settings: &GridPasteSettings,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.state.editable || self.state.visible_columns == 0 {
            return;
        }
        let system_text = cx.read_from_clipboard().and_then(|item| item.text());
        let text = system_text.or_else(|| self.clipboard.borrow().text.clone());
        let Some(text) = text else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let lines = parse_grid_lines(&text, settings.insert_multiple_rows, settings.ignore_quotes);
        if lines.is_empty() {
            return;
        }
        if self.record_view.is_some() {
            self.paste_record_special(&lines, settings, cx);
            return;
        }
        let selection = self.state.selection.clone();
        if selection
            .as_ref()
            .is_some_and(|selection| selection.ranges.len() > 1)
        {
            self.show_toast(
                ToastKind::Info,
                t!("grid.paste_special.multiple_ranges").to_string(),
                cx,
            );
            return;
        }
        let (start_row, start_col, range_end) = match selection.as_ref() {
            Some(selection) => {
                let range = selection.active();
                let (start_row, end_row) = range.rows();
                let (start_col, end_col) = range.cols();
                let end = (range.anchor != range.cursor).then_some((end_row, end_col));
                (start_row, start_col, end)
            }
            None => (0, 0, None),
        };
        let line_columns = lines.iter().map(Vec::len).max().unwrap_or(0);
        if start_col >= self.state.visible_columns || line_columns == 0 {
            return;
        }
        let null_mark = settings.null_value_mark.as_str();
        let mut action = Vec::new();
        if settings.insert_new_rows {
            // Insert one blank pending row per pasted line before the selection's first row
            // (DBeaver's preserveNewRows).
            let anchor = self.row_at(start_row).and_then(|origin| match origin {
                GridRow::Data(data) => Some(data),
                GridRow::Insert(_) | GridRow::ComplexChild { .. } => None,
            });
            let mut created = Vec::with_capacity(lines.len());
            for _ in &lines {
                self.inserts.push(PendingInsert {
                    values: BTreeMap::new(),
                    after: anchor,
                    before: anchor.is_some(),
                });
                created.push(self.inserts.len() - 1);
            }
            self.new_row_opened(cx);
            let target_rows: Vec<usize> = created
                .iter()
                .filter_map(|&index| self.insert_display_row(index))
                .collect();
            for (row_offset, line) in lines.iter().enumerate() {
                let Some(&target_row) = target_rows.get(row_offset) else {
                    continue;
                };
                for (col_offset, cell) in line.iter().enumerate() {
                    let target_col = start_col + col_offset;
                    if target_col >= self.state.visible_columns {
                        break;
                    }
                    if let Some((_, end_col)) = range_end
                        && start_col != end_col
                        && target_col > end_col
                    {
                        break;
                    }
                    let value = paste_special_value(cell, settings, null_mark);
                    self.stage_paste_cell(target_row, target_col, &value, &mut action);
                }
            }
        } else {
            if range_end.is_none() {
                while start_row + lines.len() > self.display_row_count() {
                    self.inserts.push(PendingInsert::appended());
                }
                self.new_row_opened(cx);
            }
            if start_row >= self.display_row_count() {
                return;
            }
            for (row_offset, line) in lines.iter().enumerate() {
                let target_row = start_row + row_offset;
                if let Some((end_row, _)) = range_end
                    && target_row > end_row
                {
                    break;
                }
                if target_row >= self.display_row_count() {
                    break;
                }
                for (col_offset, cell) in line.iter().enumerate() {
                    let target_col = start_col + col_offset;
                    if target_col >= self.state.visible_columns {
                        break;
                    }
                    if let Some((_, end_col)) = range_end
                        && start_col != end_col
                        && target_col > end_col
                    {
                        break;
                    }
                    let value = paste_special_value(cell, settings, null_mark);
                    self.stage_paste_cell(target_row, target_col, &value, &mut action);
                }
            }
        }
        if !action.is_empty() {
            self.state.redo.clear();
            self.state.undo.push(action);
            if self.state.undo.len() > 256 {
                self.state.undo.remove(0);
            }
        }
        cx.notify();
    }

    /// Record view advanced paste: rows of the pasted block map to fields, columns to the records
    /// shown as columns (same transposed layout as [`Self::copy_record_selection_with_settings`]).
    fn paste_record_special(
        &mut self,
        lines: &[Vec<String>],
        settings: &GridPasteSettings,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(view) = self.record_view.as_ref() else {
            return;
        };
        let Some(selection) = view.selection.clone() else {
            return;
        };
        if selection.ranges.len() > 1 {
            self.show_toast(
                ToastKind::Info,
                t!("grid.paste_special.multiple_ranges").to_string(),
                cx,
            );
            return;
        }
        let range = selection.active();
        let (start_field, end_field) = range.rows();
        let (start_record, end_record) = range.cols();
        let records = view.records.clone();
        let layout = self.record_rows();
        let single = range.anchor == range.cursor;
        let null_mark = settings.null_value_mark.as_str();
        let mut action = Vec::new();
        for (row_offset, line) in lines.iter().enumerate() {
            let layout_row = start_field + row_offset;
            if layout_row >= layout.len() || (!single && layout_row > end_field) {
                break;
            }
            let Some(entry) = layout.get(layout_row) else {
                break;
            };
            // Expanded complex child rows are read-only; skip pasted rows that land on one.
            if !entry.path.is_empty() {
                continue;
            }
            for (col_offset, cell) in line.iter().enumerate() {
                let record = start_record + col_offset;
                if !single && record > end_record {
                    break;
                }
                let Some(&row) = records.get(record) else {
                    break;
                };
                if row >= self.display_row_count() {
                    continue;
                }
                let value = paste_special_value(cell, settings, null_mark);
                self.stage_paste_cell(row, entry.field, &value, &mut action);
            }
        }
        if !action.is_empty() {
            self.state.redo.clear();
            self.state.undo.push(action);
            if self.state.undo.len() > 256 {
                self.state.undo.remove(0);
            }
        }
        cx.notify();
    }
}

fn paste_special_value(
    cell: &str,
    settings: &GridPasteSettings,
    null_mark: &str,
) -> Option<String> {
    if settings.insert_nulls && cell.eq_ignore_ascii_case(null_mark) {
        None
    } else {
        Some(cell.to_string())
    }
}

// ----- Dialogs -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CopySpecialField {
    CopyHeader,
    CopyRowNumbers,
    QuoteCells,
    ForceQuotes,
    CopyHtml,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CopyDelimiterField {
    Column,
    Row,
    Quote,
    Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PasteSpecialField {
    InsertMultipleRows,
    InsertNewRows,
    IgnoreQuotes,
    InsertNulls,
}

pub(super) struct CopySpecialDialog {
    pub(super) grid_id: u64,
    pub(super) settings: GridCopySettings,
    pub(super) column_combo: Option<Entity<ComboBox>>,
    pub(super) row_combo: Option<Entity<ComboBox>>,
    pub(super) quote_combo: Option<Entity<ComboBox>>,
    pub(super) format_combo: Option<Entity<ComboBox>>,
}

pub(super) struct PasteSpecialDialog {
    pub(super) grid_id: u64,
    pub(super) settings: GridPasteSettings,
    pub(super) null_mark_combo: Option<Entity<ComboBox>>,
}

impl CopySpecialDialog {
    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        for combo in [
            &self.column_combo,
            &self.row_combo,
            &self.quote_combo,
            &self.format_combo,
        ]
        .into_iter()
        .flatten()
        {
            let combo = combo.clone();
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
    }
}

impl PasteSpecialDialog {
    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        if let Some(combo) = self.null_mark_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
    }
}

fn escaped_delimiter_label(value: &str) -> String {
    match value {
        "\t" => "\\t (Tab)".to_string(),
        "\n" => "\\n (New line)".to_string(),
        other => other.to_string(),
    }
}

fn delimiter_options(values: &[&str], selected: &str) -> Vec<ComboOption> {
    let mut options: Vec<ComboOption> = values
        .iter()
        .map(|value| ComboOption::new(*value, escaped_delimiter_label(value)))
        .collect();
    if !values.contains(&selected) {
        options.push(ComboOption::new(
            selected.to_string(),
            escaped_delimiter_label(selected),
        ));
    }
    options
}

fn format_options() -> Vec<ComboOption> {
    vec![
        ComboOption::new("ui", t!("grid.copy_special.format_display").to_string()),
        ComboOption::new("edit", t!("grid.copy_special.format_editable").to_string()),
        ComboOption::new("native", t!("grid.copy_special.format_native").to_string()),
    ]
}

fn format_id(format: GridCopyFormat) -> &'static str {
    match format {
        GridCopyFormat::Ui => "ui",
        GridCopyFormat::Edit => "edit",
        GridCopyFormat::Native => "native",
    }
}

fn format_from_id(value: &str) -> GridCopyFormat {
    match value {
        "edit" => GridCopyFormat::Edit,
        "native" => GridCopyFormat::Native,
        _ => GridCopyFormat::Ui,
    }
}

impl AppView {
    pub(super) fn start_copy_special_dialog(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        let settings = self.grid_copy_settings.clone();
        let weak = cx.weak_entity();
        let make_delim = |options, selected: String, width, field, cx: &mut Context<'_, Self>| {
            let weak = weak.clone();
            cx.new(move |cx| {
                let weak = weak.clone();
                ComboBox::new(theme, options, selected, width, cx)
                    .searchable(false)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.copy_special_delimiter_changed(field, value, cx);
                        });
                    }))
            })
        };
        let column_combo = make_delim(
            delimiter_options(&["\t", ";", ","], &settings.column_delimiter),
            settings.column_delimiter.clone(),
            220.0,
            CopyDelimiterField::Column,
            cx,
        );
        let row_combo = make_delim(
            delimiter_options(&["\n", "|", "^", ","], &settings.row_delimiter),
            settings.row_delimiter.clone(),
            220.0,
            CopyDelimiterField::Row,
            cx,
        );
        let quote_combo = make_delim(
            delimiter_options(&["\"", "'"], &settings.quote_string),
            settings.quote_string.clone(),
            220.0,
            CopyDelimiterField::Quote,
            cx,
        );
        let format_combo = make_delim(
            format_options(),
            format_id(settings.format).to_string(),
            220.0,
            CopyDelimiterField::Format,
            cx,
        );
        self.copy_special_dialog = Some(CopySpecialDialog {
            grid_id,
            settings,
            column_combo: Some(column_combo),
            row_combo: Some(row_combo),
            quote_combo: Some(quote_combo),
            format_combo: Some(format_combo),
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn copy_special_delimiter_changed(
        &mut self,
        field: CopyDelimiterField,
        value: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.copy_special_dialog.as_mut() {
            match field {
                CopyDelimiterField::Column => dialog.settings.column_delimiter = value.to_string(),
                CopyDelimiterField::Row => dialog.settings.row_delimiter = value.to_string(),
                CopyDelimiterField::Quote => dialog.settings.quote_string = value.to_string(),
                CopyDelimiterField::Format => dialog.settings.format = format_from_id(value),
            }
        }
        cx.notify();
    }

    fn copy_special_toggle(&mut self, field: CopySpecialField, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.copy_special_dialog.as_mut() {
            let settings = &mut dialog.settings;
            match field {
                CopySpecialField::CopyHeader => settings.copy_header = !settings.copy_header,
                CopySpecialField::CopyRowNumbers => {
                    settings.copy_row_numbers = !settings.copy_row_numbers
                }
                CopySpecialField::QuoteCells => settings.quote_cells = !settings.quote_cells,
                CopySpecialField::ForceQuotes => settings.force_quotes = !settings.force_quotes,
                CopySpecialField::CopyHtml => settings.copy_html = !settings.copy_html,
            }
        }
        cx.notify();
    }

    pub(super) fn copy_special_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.copy_special_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    pub(super) fn copy_special_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.copy_special_dialog.take() else {
            return false;
        };
        self.dialog_focus_done = false;
        let settings = dialog.settings;
        let changed = self.grid_copy_settings != settings;
        self.grid_copy_settings = settings.clone();
        if changed {
            self.schedule_settings_save(cx);
        }
        if let Some(grid) = self.find_grid(dialog.grid_id, cx) {
            grid.update(cx, |grid, cx| {
                grid.copy_selection_with_settings(&settings, cx);
            });
        }
        cx.notify();
        true
    }

    pub(super) fn start_paste_special_dialog(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        let settings = self.grid_paste_settings.clone();
        let weak = cx.weak_entity();
        let mut mark_options = vec![
            ComboOption::new("NULL", "NULL".to_string()),
            ComboOption::new("", t!("grid.paste_special.empty_mark").to_string()),
        ];
        if !settings.null_value_mark.is_empty() && settings.null_value_mark != "NULL" {
            mark_options.push(ComboOption::new(
                settings.null_value_mark.clone(),
                settings.null_value_mark.clone(),
            ));
        }
        let selected = settings.null_value_mark.clone();
        let null_mark_combo = cx.new(move |cx| {
            let weak = weak.clone();
            ComboBox::new(theme, mark_options, selected, 180.0, cx)
                .searchable(false)
                .on_select(Rc::new(move |value, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.paste_special_mark_changed(value, cx);
                    });
                }))
        });
        self.paste_special_dialog = Some(PasteSpecialDialog {
            grid_id,
            settings,
            null_mark_combo: Some(null_mark_combo),
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn paste_special_mark_changed(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.paste_special_dialog.as_mut() {
            dialog.settings.null_value_mark = value.to_string();
        }
        cx.notify();
    }

    fn paste_special_toggle(&mut self, field: PasteSpecialField, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.paste_special_dialog.as_mut() {
            let settings = &mut dialog.settings;
            match field {
                PasteSpecialField::InsertMultipleRows => {
                    settings.insert_multiple_rows = !settings.insert_multiple_rows
                }
                PasteSpecialField::InsertNewRows => {
                    settings.insert_new_rows = !settings.insert_new_rows
                }
                PasteSpecialField::IgnoreQuotes => settings.ignore_quotes = !settings.ignore_quotes,
                PasteSpecialField::InsertNulls => settings.insert_nulls = !settings.insert_nulls,
            }
        }
        cx.notify();
    }

    pub(super) fn paste_special_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.paste_special_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    pub(super) fn paste_special_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.paste_special_dialog.take() else {
            return false;
        };
        self.dialog_focus_done = false;
        let settings = dialog.settings;
        let changed = self.grid_paste_settings != settings;
        self.grid_paste_settings = settings.clone();
        if changed {
            self.schedule_settings_save(cx);
        }
        if let Some(grid) = self.find_grid(dialog.grid_id, cx) {
            grid.update(cx, |grid, cx| {
                grid.paste_special(&settings, cx);
            });
        }
        cx.notify();
        true
    }

    pub(super) fn open_copy_special_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                (
                    t!("grid.copy_special.title").to_string(),
                    app.copy_special_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(460.0))
                .centered()
                .content(move |content, _window, cx| {
                    let body = content_app
                        .update(cx, |app, cx| app.copy_special_body(cx).into_any_element());
                    content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done));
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
                                app.copy_special_submit(cx);
                            });
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| {
                                app.copy_special_cancel(cx);
                            });
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.copy_special_cancel(cx));
                })
        });
    }

    pub(super) fn open_paste_special_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                (
                    t!("grid.paste_special.title").to_string(),
                    app.paste_special_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(460.0))
                .centered()
                .content(move |content, _window, cx| {
                    let body = content_app
                        .update(cx, |app, cx| app.paste_special_body(cx).into_any_element());
                    content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done));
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
                                app.paste_special_submit(cx);
                            });
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| {
                                app.paste_special_cancel(cx);
                            });
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.paste_special_cancel(cx));
                })
        });
    }

    fn copy_special_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
                "copy-special-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.copy_special_cancel(cx)),
            ))
            .child(ui::button(
                "copy-special-ok",
                t!("form.ok").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.copy_special_submit(cx);
                }),
            ))
    }

    fn paste_special_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
                "paste-special-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.paste_special_cancel(cx)),
            ))
            .child(ui::button(
                "paste-special-ok",
                t!("form.ok").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.paste_special_submit(cx);
                }),
            ))
    }

    fn copy_special_check_row(
        &self,
        id: &'static str,
        field: CopySpecialField,
        label: String,
        hint: Option<String>,
        checked: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let mut text = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text))
                    .child(label),
            );
        if let Some(hint) = hint {
            text = text.child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(hint),
            );
        }
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_start()
            .gap_2()
            .w_full()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.copy_special_toggle(field, cx);
            }))
            .child(div().pt(px(1.0)).child(checkbox_box(checked, theme)))
            .child(text)
            .into_any_element()
    }

    fn copy_special_delimiter_row(
        &self,
        id: &'static str,
        label: String,
        combo: Option<Entity<ComboBox>>,
    ) -> AnyElement {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text))
                    .child(label),
            )
            .when_some(combo, |row, combo| row.child(combo))
            .into_any_element()
    }

    fn copy_special_body(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.copy_special_dialog.as_ref() else {
            return div().into_any_element();
        };
        let settings = &dialog.settings;
        let hotkey = self
            .command_shortcut_label("grid.copy_special_last", cx.platform_info().os)
            .unwrap_or_else(|| "Ctrl+Shift+Alt+C".to_string());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t!("grid.copy_special.options").to_string()),
            )
            .child(self.copy_special_check_row(
                "copy-special-header",
                CopySpecialField::CopyHeader,
                t!("grid.copy_special.copy_header").to_string(),
                None,
                settings.copy_header,
                cx,
            ))
            .child(self.copy_special_check_row(
                "copy-special-row-numbers",
                CopySpecialField::CopyRowNumbers,
                t!("grid.copy_special.copy_row_numbers").to_string(),
                None,
                settings.copy_row_numbers,
                cx,
            ))
            .child(self.copy_special_check_row(
                "copy-special-quote-cells",
                CopySpecialField::QuoteCells,
                t!("grid.copy_special.quote_cells").to_string(),
                Some(t!("grid.copy_special.quote_cells_hint").to_string()),
                settings.quote_cells,
                cx,
            ))
            .child(self.copy_special_check_row(
                "copy-special-force-quotes",
                CopySpecialField::ForceQuotes,
                t!("grid.copy_special.force_quotes").to_string(),
                Some(t!("grid.copy_special.force_quotes_hint").to_string()),
                settings.force_quotes,
                cx,
            ))
            .child(self.copy_special_check_row(
                "copy-special-html",
                CopySpecialField::CopyHtml,
                t!("grid.copy_special.copy_html").to_string(),
                Some(t!("grid.copy_special.copy_html_hint").to_string()),
                settings.copy_html,
                cx,
            ))
            .child(div().h(px(6.0)))
            .child(self.copy_special_delimiter_row(
                "copy-special-column-delimiter",
                t!("grid.copy_special.column_delimiter").to_string(),
                dialog.column_combo.clone(),
            ))
            .child(self.copy_special_delimiter_row(
                "copy-special-row-delimiter",
                t!("grid.copy_special.row_delimiter").to_string(),
                dialog.row_combo.clone(),
            ))
            .child(self.copy_special_delimiter_row(
                "copy-special-quote-char",
                t!("grid.copy_special.quote_character").to_string(),
                dialog.quote_combo.clone(),
            ))
            .child(self.copy_special_delimiter_row(
                "copy-special-format",
                t!("grid.copy_special.value_format").to_string(),
                dialog.format_combo.clone(),
            ))
            .child(
                div()
                    .pt_1()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.copy_special.hotkey_hint", hotkey = hotkey).to_string()),
            )
            .into_any_element()
    }

    fn paste_special_check_row(
        &self,
        id: &'static str,
        field: PasteSpecialField,
        label: String,
        hint: Option<String>,
        checked: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let mut text = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text))
                    .child(label),
            );
        if let Some(hint) = hint {
            text = text.child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(hint),
            );
        }
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_start()
            .gap_2()
            .w_full()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.paste_special_toggle(field, cx);
            }))
            .child(div().pt(px(1.0)).child(checkbox_box(checked, theme)))
            .child(text)
            .into_any_element()
    }

    fn paste_special_body(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.paste_special_dialog.as_ref() else {
            return div().into_any_element();
        };
        let settings = &dialog.settings;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(self.paste_special_check_row(
                "paste-special-multiple-rows",
                PasteSpecialField::InsertMultipleRows,
                t!("grid.paste_special.insert_multiple_rows").to_string(),
                Some(t!("grid.paste_special.insert_multiple_rows_hint").to_string()),
                settings.insert_multiple_rows,
                cx,
            ))
            .child(self.paste_special_check_row(
                "paste-special-new-rows",
                PasteSpecialField::InsertNewRows,
                t!("grid.paste_special.insert_new_rows").to_string(),
                Some(t!("grid.paste_special.insert_new_rows_hint").to_string()),
                settings.insert_new_rows,
                cx,
            ))
            .child(self.paste_special_check_row(
                "paste-special-ignore-quotes",
                PasteSpecialField::IgnoreQuotes,
                t!("grid.paste_special.ignore_quotes").to_string(),
                Some(t!("grid.paste_special.ignore_quotes_hint").to_string()),
                settings.ignore_quotes,
                cx,
            ))
            .child(self.paste_special_check_row(
                "paste-special-insert-nulls",
                PasteSpecialField::InsertNulls,
                t!("grid.paste_special.insert_nulls").to_string(),
                Some(t!("grid.paste_special.insert_nulls_hint").to_string()),
                settings.insert_nulls,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .w_full()
                    .child(
                        div()
                            .w(px(150.0))
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(if settings.insert_nulls {
                                rgb(theme.text)
                            } else {
                                rgb(theme.text_muted)
                            })
                            .child(t!("grid.paste_special.null_value_mark").to_string()),
                    )
                    .when_some(dialog.null_mark_combo.clone(), |row, combo| {
                        row.child(combo)
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::grid_edit_ops::{CellDefaultKind, cell_default};
    use super::*;

    fn cell(value: &str) -> Option<String> {
        Some(value.to_string())
    }

    #[test]
    fn copy_text_quotes_cells_with_delimiters_only_when_multi_cell() {
        let settings = plain_copy_settings();
        let block = vec![vec![cell("a\tb"), cell("plain")]];
        let text = format_copy_text(&block, None, None, &settings, true);
        assert_eq!(text, "\"a\tb\"\tplain");
        let single = format_copy_text(&block, None, None, &settings, false);
        assert_eq!(single, "a\tb\tplain");
    }

    #[test]
    fn copy_text_adds_header_row_numbers_and_force_quotes() {
        let settings = GridCopySettings {
            copy_header: true,
            copy_row_numbers: true,
            force_quotes: true,
            column_delimiter: ";".to_string(),
            row_delimiter: "|".to_string(),
            quote_string: "'".to_string(),
            quote_cells: false,
            ..GridCopySettings::default()
        };
        let block = vec![vec![cell("1"), None], vec![cell("2"), cell("x")]];
        let headers = vec!["id".to_string(), "name".to_string()];
        let text = format_copy_text(&block, Some(&headers), Some(&[5, 6]), &settings, true);
        assert_eq!(text, "#;id;name|5;'1';''|6;'2';'x'");
    }

    #[test]
    fn parse_grid_lines_matches_dbeaver_quote_and_multiline_handling() {
        let lines = parse_grid_lines("\"a\tb\"\tplain\n\"line1\nline2\"\tx\n", true, false);
        assert_eq!(
            lines,
            vec![
                vec!["a\tb".to_string(), "plain".to_string()],
                vec!["line1\nline2".to_string(), "x".to_string()],
            ]
        );
        let joined = parse_grid_lines("a\nb", false, false);
        assert_eq!(joined, vec![vec!["a".to_string(), "b".to_string()]]);
        let ignored = parse_grid_lines("\"a\"\tb", true, true);
        assert_eq!(ignored, vec![vec!["\"a\"".to_string(), "b".to_string()]]);
    }

    #[test]
    fn parse_clipboard_cells_keeps_nulls_and_empty_cells_apart() {
        let block = parse_clipboard_cells("NULL\t\r\n\tx");
        assert_eq!(block[0][0], None);
        assert_eq!(block[0][1], Some(String::new()));
        assert_eq!(block[1][0], Some(String::new()));
        assert_eq!(block[1][1], Some("x".to_string()));
    }

    #[test]
    fn paste_special_null_mark_and_ignore_quotes() {
        let mut settings = GridPasteSettings {
            insert_nulls: true,
            null_value_mark: "NULL".to_string(),
            ..GridPasteSettings::default()
        };
        assert_eq!(paste_special_value("NULL", &settings, "NULL"), None);
        assert_eq!(paste_special_value("null", &settings, "NULL"), None);
        assert_eq!(
            paste_special_value("x", &settings, "NULL"),
            Some("x".to_string())
        );
        settings.insert_nulls = false;
        assert_eq!(
            paste_special_value("NULL", &settings, "NULL"),
            Some("NULL".to_string())
        );
    }

    #[test]
    fn default_generators_mirror_dbeaver_value_handlers() {
        assert_eq!(
            cell_default("varchar(20)", DriverDialect::Postgres),
            Some((CellDefaultKind::EmptyString, String::new()))
        );
        assert_eq!(
            cell_default("integer", DriverDialect::Postgres),
            Some((CellDefaultKind::Zero, "0".to_string()))
        );
        assert_eq!(
            cell_default("boolean", DriverDialect::Postgres),
            Some((CellDefaultKind::False, "false".to_string()))
        );
        assert_eq!(
            cell_default("bit", DriverDialect::SqlServer),
            Some((CellDefaultKind::False, "0".to_string()))
        );
        assert!(cell_default("bytea", DriverDialect::Postgres).is_none());
        let (kind, _) = cell_default("timestamp", DriverDialect::Postgres).unwrap();
        assert_eq!(kind, CellDefaultKind::CurrentTime);
        let (kind, value) = cell_default("date", DriverDialect::Postgres).unwrap();
        assert_eq!(kind, CellDefaultKind::CurrentTime);
        assert_eq!(value.len(), 10);
    }
}

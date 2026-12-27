//! Table-data export writers for DBear: `.xlsx`, `.csv`, `.sql`, `.txt`, `.json`, `.md`,
//! `.html` and `.xml`.
//!
//! The app decodes table rows into engine-agnostic [`CellValue`]s through
//! [`dbear_core::Connection`] and feeds them in pages, so memory stays bounded for every
//! format. The `.xlsx` sink streams too: its worksheet is created in rust_xlsxwriter's
//! `constant_memory` mode (rows are flushed to a temporary file as they are written, so a large
//! table never sits in RAM whole), which also means `autofit` is unavailable — column widths are
//! accumulated while writing instead.
//!
//! Formatting lives here rather than in the UI so a new output format is a change to one crate.
//! The SQL writer is parameterised by [`SqlDialect`] because identifier quoting and string
//! escaping differ per engine.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime};
use dbear_core::CellValue;
use rust_xlsxwriter::{Format, FormatBorder, Workbook, Worksheet, XlsxError};

/// Cell strings Excel accepts; longer ones would make `write_string` fail.
const XLSX_MAX_CELL_CHARS: usize = 32_767;
/// Rows per `INSERT` statement in the SQL writer.
const SQL_BATCH_ROWS: usize = 500;
/// Byte budget per `INSERT` statement, keeping it under the server's `max_allowed_packet`.
const SQL_BATCH_BYTES: usize = 2 * 1024 * 1024;
/// Narrowest column the width accumulator may produce (Excel character width).
const XLSX_MIN_COL_WIDTH: f64 = 8.0;
/// Widest column the width accumulator may produce, so one long text cell does not stretch the
/// sheet to unreadable widths.
const XLSX_MAX_COL_WIDTH: f64 = 60.0;

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("export I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("spreadsheet error: {0}")]
    Xlsx(#[from] XlsxError),
}

pub type Result<T> = std::result::Result<T, ExportError>;

/// The output file kinds offered by the export wizard's first page, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Xlsx,
    Csv,
    Sql,
    Txt,
    Json,
    Markdown,
    Html,
    Xml,
}

impl ExportFormat {
    /// Every format, in the order P1 presents them.
    pub const ALL: [ExportFormat; 8] = [
        ExportFormat::Xlsx,
        ExportFormat::Csv,
        ExportFormat::Sql,
        ExportFormat::Txt,
        ExportFormat::Json,
        ExportFormat::Markdown,
        ExportFormat::Html,
        ExportFormat::Xml,
    ];

    /// The file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Xlsx => "xlsx",
            ExportFormat::Csv => "csv",
            ExportFormat::Sql => "sql",
            ExportFormat::Txt => "txt",
            ExportFormat::Json => "json",
            ExportFormat::Markdown => "md",
            ExportFormat::Html => "html",
            ExportFormat::Xml => "xml",
        }
    }

    /// The i18n key of the format's P1 label.
    pub fn label_key(self) -> &'static str {
        match self {
            ExportFormat::Xlsx => "export.format.xlsx",
            ExportFormat::Csv => "export.format.csv",
            ExportFormat::Sql => "export.format.sql",
            ExportFormat::Txt => "export.format.txt",
            ExportFormat::Json => "export.format.json",
            ExportFormat::Markdown => "export.format.markdown",
            ExportFormat::Html => "export.format.html",
            ExportFormat::Xml => "export.format.xml",
        }
    }
}

/// The per-run options gathered on the wizard's options page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportOptions {
    /// Whether the header row (CSV/TXT/XLSX) or column list (SQL) is included.
    pub include_header: bool,
    /// Whether an existing output file may be replaced. Off by default so a batch export cannot
    /// silently truncate files left by an earlier run.
    pub overwrite: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            include_header: true,
            overwrite: false,
        }
    }
}

/// How a SQL script quotes identifiers and string literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlDialect {
    #[default]
    MySql,
    Postgres,
    Oracle,
}

impl SqlDialect {
    fn quote_identifier(self, name: &str) -> String {
        match self {
            SqlDialect::MySql => format!("`{}`", name.replace('`', "``")),
            SqlDialect::Postgres | SqlDialect::Oracle => {
                format!("\"{}\"", name.replace('"', "\"\""))
            }
        }
    }

    /// Quote a possibly schema-qualified name part by part: `public.users` becomes
    /// `"public"."users"`, not one identifier containing a dot.
    fn quote_table_name(self, name: &str) -> String {
        name.split('.')
            .map(|part| self.quote_identifier(part))
            .collect::<Vec<_>>()
            .join(".")
    }

    /// Render one value as a SQL literal. `column_type` is only consulted by the Oracle dialect,
    /// which wraps a temporal value in `TO_DATE`/`TO_TIMESTAMP` so the script does not depend on
    /// the session's NLS settings.
    fn literal(self, value: &CellValue, column_type: Option<&str>) -> String {
        if self == SqlDialect::Oracle
            && let CellValue::Text(text) = value
            && let Some(column_type) = column_type
            && let Some(literal) = oracle_temporal_literal(text, column_type)
        {
            return literal;
        }
        match self {
            SqlDialect::MySql => match value {
                CellValue::Null => "NULL".to_string(),
                CellValue::Bool(value) => u8::from(*value).to_string(),
                CellValue::Int(value) => value.to_string(),
                CellValue::Uint(value) => value.to_string(),
                CellValue::Float(value) => {
                    if value.is_finite() {
                        value.to_string()
                    } else {
                        "NULL".to_string()
                    }
                }
                CellValue::Text(text) => quote_mysql_string(text),
                CellValue::Bytes(bytes) => {
                    let mut hex = String::with_capacity(bytes.len() * 2 + 2);
                    hex.push_str("0x");
                    for byte in bytes {
                        hex.push_str(&format!("{byte:02X}"));
                    }
                    hex
                }
            },
            SqlDialect::Postgres => match value {
                CellValue::Null => "NULL".to_string(),
                CellValue::Bool(value) => {
                    if *value {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    }
                }
                CellValue::Int(value) => value.to_string(),
                CellValue::Uint(value) => value.to_string(),
                CellValue::Float(value) => {
                    if value.is_finite() {
                        value.to_string()
                    } else {
                        "NULL".to_string()
                    }
                }
                CellValue::Text(text) => quote_postgres_string(text),
                CellValue::Bytes(bytes) => {
                    let mut hex = String::with_capacity(bytes.len() * 2 + 3);
                    hex.push_str("'\\x");
                    for byte in bytes {
                        hex.push_str(&format!("{byte:02x}"));
                    }
                    hex.push('\'');
                    hex
                }
            },
            SqlDialect::Oracle => match value {
                // Oracle has no SQL boolean literal; numbers are the portable representation.
                CellValue::Null => "NULL".to_string(),
                CellValue::Bool(value) => u8::from(*value).to_string(),
                CellValue::Int(value) => value.to_string(),
                CellValue::Uint(value) => value.to_string(),
                CellValue::Float(value) => {
                    if value.is_finite() {
                        value.to_string()
                    } else {
                        "NULL".to_string()
                    }
                }
                // Oracle stores the empty string as `NULL`, so render it that way.
                CellValue::Text(text) if text.is_empty() => "NULL".to_string(),
                CellValue::Text(text) => quote_oracle_string(text),
                CellValue::Bytes(bytes) => {
                    if bytes.is_empty() {
                        return "NULL".to_string();
                    }
                    let mut hex = String::with_capacity(bytes.len() * 2 + 10);
                    hex.push_str("HEXTORAW('");
                    for byte in bytes {
                        hex.push_str(&format!("{byte:02X}"));
                    }
                    hex.push_str("')");
                    hex
                }
            },
        }
    }
}

/// Escape a string as an Oracle single-quoted literal (`''` for an embedded quote).
fn quote_oracle_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Wrap a driver-decoded temporal value as an NLS-independent Oracle literal. The Oracle driver
/// renders `DATE`/`TIMESTAMP` as ISO-ish text (`2025-01-02T03:04:05.123456789Z`); a plain
/// `2025-01-02[ 03:04:05]` is accepted too. Returns `None` when the column is not temporal or the
/// text is not a recognizable datetime, so an ordinary string is still emitted quoted.
fn oracle_temporal_literal(text: &str, column_type: &str) -> Option<String> {
    let base = column_type.trim().to_ascii_uppercase();
    let timestamp = base.starts_with("TIMESTAMP");
    if !timestamp && !base.starts_with("DATE") {
        return None;
    }
    let (datetime, offset) = split_iso_datetime(text)?;
    if timestamp {
        return Some(match offset {
            Some(offset) => format!(
                "TO_TIMESTAMP_TZ('{datetime} {offset}', 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')"
            ),
            None => format!("TO_TIMESTAMP('{datetime}', 'YYYY-MM-DD HH24:MI:SS.FF9')"),
        });
    }
    // A DATE has whole seconds; drop any (always-zero) fractional part.
    let date = datetime.split('.').next().unwrap_or(&datetime);
    Some(format!("TO_DATE('{date}', 'YYYY-MM-DD HH24:MI:SS')"))
}

/// Split an ISO-ish datetime into `("YYYY-MM-DD HH:MM:SS[.f…]", Some("±HH:MM"))`, normalizing the
/// `T` separator to a space and expanding a bare date to midnight. `None` when the text is not a
/// plain ASCII datetime, so a genuine string is never rewritten.
fn split_iso_datetime(text: &str) -> Option<(String, Option<String>)> {
    let text = text.trim();
    if text.len() < 10 || !text.is_ascii() {
        return None;
    }
    let (body, offset) = if let Some(body) = text.strip_suffix('Z') {
        (body, Some("+00:00".to_string()))
    } else if let Some(index) = text[10..].find(['+', '-']) {
        let index = index + 10;
        let offset = &text[index..];
        // The offset is interpolated into a `TO_TIMESTAMP_TZ` literal unquoted; only the exact
        // `±HH:MM` shape is accepted so no text can close the literal.
        if !is_timezone_offset(offset) {
            return None;
        }
        (&text[..index], Some(offset.to_string()))
    } else {
        (text, None)
    };
    let body = body.trim();
    if body.len() < 10 {
        return None;
    }
    let normalized = body.replace('T', " ");
    let normalized = if normalized.len() == 10 {
        format!("{normalized} 00:00:00")
    } else {
        normalized
    };
    if !normalized
        .chars()
        .all(|character| character.is_ascii_digit() || " -:.".contains(character))
    {
        return None;
    }
    Some((normalized, offset))
}

/// Whether `offset` is exactly `±HH:MM`, the only shape accepted for an Oracle time-zone literal.
fn is_timezone_offset(offset: &str) -> bool {
    let bytes = offset.as_bytes();
    bytes.len() == 6
        && matches!(bytes[0], b'+' | b'-')
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3] == b':'
        && bytes[4].is_ascii_digit()
        && bytes[5].is_ascii_digit()
}

/// Escape a string as a PostgreSQL standard-conforming single-quoted literal.
fn quote_postgres_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Escape a string as a MySQL single-quoted literal.
fn quote_mysql_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for character in value.chars() {
        match character {
            '\0' => out.push_str("\\0"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{1a}' => out.push_str("\\Z"),
            _ => out.push(character),
        }
    }
    out.push('\'');
    out
}

/// A streaming writer for one table's data. Callers feed pages of decoded rows through
/// [`TableWriter::write_rows`] and seal the file with [`TableWriter::finish`].
pub struct TableWriter {
    inner: Inner,
}

enum Inner {
    Xlsx(Box<XlsxSink>),
    Csv(TextSink),
    Txt(TextSink),
    Sql(SqlSink),
    Json(JsonSink),
    Markdown(MarkdownSink),
    Html(HtmlSink),
    Xml(XmlSink),
}

impl TableWriter {
    /// Create the output file and write any header the format/options call for.
    pub fn create(
        path: &Path,
        table: &str,
        columns: &[String],
        column_types: &[String],
        format: ExportFormat,
        options: ExportOptions,
        dialect: SqlDialect,
    ) -> Result<Self> {
        if !options.overwrite && path.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} already exists", path.display()),
            )
            .into());
        }
        let inner = match format {
            ExportFormat::Xlsx => Inner::Xlsx(Box::new(XlsxSink::create_typed(
                path,
                table,
                columns,
                column_types,
                options.include_header,
            )?)),
            ExportFormat::Csv => Inner::Csv(TextSink::create(
                path,
                columns,
                options.include_header,
                ',',
                false,
            )?),
            ExportFormat::Txt => Inner::Txt(TextSink::create(
                path,
                columns,
                options.include_header,
                '\t',
                true,
            )?),
            ExportFormat::Sql => Inner::Sql(SqlSink::create(
                path,
                table,
                columns,
                column_types,
                options.include_header,
                dialect,
            )?),
            // JSON objects carry the column names whatever the checkbox says; a Markdown table
            // has no headerless form, so both formats accept the shared option but keep a header.
            ExportFormat::Json => Inner::Json(JsonSink::create(path, columns)?),
            ExportFormat::Markdown => Inner::Markdown(MarkdownSink::create(path, columns)?),
            ExportFormat::Html => Inner::Html(HtmlSink::create(
                path,
                table,
                columns,
                options.include_header,
            )?),
            // The XML row elements are named after the columns, so the column list is structural
            // and the header option (like JSON's) has nothing to switch off.
            ExportFormat::Xml => Inner::Xml(XmlSink::create(path, table, columns)?),
        };
        Ok(Self { inner })
    }

    /// Append a page of rows.
    pub fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        match &mut self.inner {
            Inner::Xlsx(sink) => sink.write_rows(rows),
            Inner::Csv(sink) => sink.write_rows(rows),
            Inner::Txt(sink) => sink.write_rows(rows),
            Inner::Sql(sink) => sink.write_rows(rows),
            Inner::Json(sink) => sink.write_rows(rows),
            Inner::Markdown(sink) => sink.write_rows(rows),
            Inner::Html(sink) => sink.write_rows(rows),
            Inner::Xml(sink) => sink.write_rows(rows),
        }
    }

    /// Flush the remaining buffered data and close the file.
    pub fn finish(self) -> Result<()> {
        match self.inner {
            Inner::Xlsx(sink) => (*sink).finish(),
            Inner::Csv(sink) => sink.finish(),
            Inner::Txt(sink) => sink.finish(),
            Inner::Sql(sink) => sink.finish(),
            Inner::Json(sink) => sink.finish(),
            Inner::Markdown(sink) => sink.finish(),
            Inner::Html(sink) => sink.finish(),
            Inner::Xml(sink) => sink.finish(),
        }
    }
}

/// One result set written into a multi-sheet `.xlsx` workbook by [`write_workbook`].
pub struct WorkbookSheet<'a> {
    /// The sheet title; sanitised and made unique within the workbook.
    pub name: &'a str,
    pub columns: &'a [String],
    /// The columns' engine types, parallel to `columns`; drives Excel date/number typing.
    pub column_types: &'a [String],
    pub rows: &'a [Vec<CellValue>],
}

/// The header row's style: bold on a light grey fill with a thin bottom rule — DBeaver's grid
/// header shape, which also keeps the frozen first row visually distinct from the data.
fn xlsx_header_format() -> Format {
    Format::new()
        .set_bold()
        .set_background_color(0xE7E6E6u32)
        .set_border_bottom(FormatBorder::Thin)
}

/// The sheet identity a streaming multi-sheet workbook needs; the rows are emitted separately.
pub struct WorkbookSheetMeta<'a> {
    pub name: &'a str,
    pub columns: &'a [String],
    pub column_types: &'a [String],
}

/// Write several result sets into one `.xlsx`, one worksheet per result, without holding the
/// whole workbook or every sheet's rows in memory. Each worksheet uses rust_xlsxwriter's
/// `constant_memory` mode (rows are flushed to its temporary file as they are written); column
/// widths are accumulated from the cells emitted for each sheet, like the single-table XLSX sink.
///
/// `sheet_rows` is called once per entry in `sheets`; it should emit that sheet's rows in order
/// through the provided callback.
pub fn write_workbook_streaming<'a, F>(
    path: &Path,
    sheets: &[WorkbookSheetMeta<'a>],
    options: ExportOptions,
    mut sheet_rows: F,
) -> Result<()>
where
    F: FnMut(usize, &mut dyn FnMut(&[CellValue]) -> Result<()>) -> Result<()>,
{
    let mut workbook = Workbook::new();
    let header = xlsx_header_format();
    let mut names: Vec<String> = Vec::with_capacity(sheets.len());
    for (sheet_index, sheet) in sheets.iter().enumerate() {
        let column_kinds: Vec<XlsxColumnKind> = sheet
            .column_types
            .iter()
            .map(|column_type| XlsxColumnKind::from_type(Some(column_type)))
            .collect();
        let mut widths: Vec<f64> = sheet
            .columns
            .iter()
            .map(|name| display_width(name) as f64)
            .collect();
        let mut next_row = 0u32;
        {
            let worksheet = workbook.add_worksheet_with_constant_memory()?;
            worksheet.set_name(unique_sheet_name(sheet.name, &mut names))?;
            if options.include_header {
                for (col, name) in sheet.columns.iter().enumerate() {
                    worksheet.write_string_with_format(0, col as u16, name, &header)?;
                }
                // A frozen header row keeps the field names visible while the results scroll.
                worksheet.set_freeze_panes(1, 0)?;
                next_row = 1;
            }
        }
        sheet_rows(sheet_index, &mut |cells: &[CellValue]| {
            let worksheet = workbook.worksheet_from_index(sheet_index)?;
            for (col, value) in cells.iter().enumerate() {
                write_xlsx_cell(worksheet, next_row, col, value, column_kinds.get(col))?;
                if let Some(width) = widths.get_mut(col) {
                    let text_width = match value {
                        CellValue::Null => 0,
                        other => cell_value_display_width(other),
                    };
                    if text_width as f64 > *width {
                        *width = text_width as f64;
                    }
                }
            }
            next_row += 1;
            Ok(())
        })?;
        let worksheet = workbook.worksheet_from_index(sheet_index)?;
        for (col, width) in widths.into_iter().enumerate() {
            let width = (width + 2.0).clamp(XLSX_MIN_COL_WIDTH, XLSX_MAX_COL_WIDTH);
            worksheet.set_column_width(col as u16, width)?;
        }
    }
    workbook.save(path)?;
    Ok(())
}

/// Write several result sets into one `.xlsx` file, one worksheet per result. Used when a query
/// run produced multiple result sets and the user exports them together: Excel's sheet model is
/// the natural container, so the user gets one file instead of one file per result.
pub fn write_workbook(
    path: &Path,
    sheets: &[WorkbookSheet<'_>],
    options: ExportOptions,
) -> Result<()> {
    let meta: Vec<WorkbookSheetMeta<'_>> = sheets
        .iter()
        .map(|sheet| WorkbookSheetMeta {
            name: sheet.name,
            columns: sheet.columns,
            column_types: sheet.column_types,
        })
        .collect();
    write_workbook_streaming(path, &meta, options, |index, emit| {
        for row in sheets[index].rows {
            emit(row)?;
        }
        Ok(())
    })
}

/// A `.xlsx` worksheet written in rust_xlsxwriter's constant-memory mode: each row is flushed to
/// the library's temporary file as it is written, so exporting a huge table never holds more than
/// one page of rows. The mode forbids `autofit` (it needs every cell in memory), so each column's
/// width is accumulated from the values seen and applied on `finish`.
struct XlsxSink {
    path: PathBuf,
    workbook: Workbook,
    sheet: usize,
    next_row: u32,
    /// Precomputed Excel cell kinds of the columns, parallel to them; a missing entry falls back
    /// to the value's own kind.
    column_kinds: Vec<XlsxColumnKind>,
    /// Widest display width seen per column (in Excel character units).
    widths: Vec<f64>,
}

impl XlsxSink {
    fn create_typed(
        path: &Path,
        table: &str,
        columns: &[String],
        column_types: &[String],
        include_header: bool,
    ) -> Result<Self> {
        let mut workbook = Workbook::new();
        let widths: Vec<f64> = columns
            .iter()
            .map(|name| display_width(name) as f64)
            .collect();
        let next_row = {
            let worksheet = workbook.add_worksheet_with_constant_memory()?;
            worksheet.set_name(sheet_name(table))?;
            if include_header {
                let header = xlsx_header_format();
                for (col, name) in columns.iter().enumerate() {
                    worksheet.write_string_with_format(0, col as u16, name, &header)?;
                }
                worksheet.set_freeze_panes(1, 0)?;
                1
            } else {
                0
            }
        };
        Ok(Self {
            path: path.to_path_buf(),
            workbook,
            sheet: 0,
            next_row,
            column_kinds: column_types
                .iter()
                .map(|column_type| XlsxColumnKind::from_type(Some(column_type)))
                .collect(),
            widths,
        })
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        let worksheet = self.workbook.worksheet_from_index(self.sheet)?;
        for row in rows {
            for (col, value) in row.iter().enumerate() {
                write_xlsx_cell(
                    worksheet,
                    self.next_row,
                    col,
                    value,
                    self.column_kinds.get(col),
                )?;
                if let Some(width) = self.widths.get_mut(col) {
                    let text_width = match value {
                        CellValue::Null => 0,
                        other => cell_value_display_width(other),
                    };
                    if text_width as f64 > *width {
                        *width = text_width as f64;
                    }
                }
            }
            self.next_row += 1;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        let widths = std::mem::take(&mut self.widths);
        let worksheet = self.workbook.worksheet_from_index(self.sheet)?;
        for (col, width) in widths.into_iter().enumerate() {
            let width = (width + 2.0).clamp(XLSX_MIN_COL_WIDTH, XLSX_MAX_COL_WIDTH);
            worksheet.set_column_width(col as u16, width)?;
        }
        self.workbook.save(&self.path)?;
        Ok(())
    }
}

/// What a column's engine type says about the Excel value its (text-encoded) values represent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemporalKind {
    Date,
    DateTime,
    Time,
}

/// Classify an engine type name as a temporal kind. Matches every engine's spelling: PostgreSQL
/// `date`/`timestamp[tz]`, MySQL `datetime`, SQL Server `datetime2`/`smalldatetime`, Oracle
/// `DATE`/`TIMESTAMP`, SQLite's declared types.
fn temporal_kind(column_type: &str) -> Option<TemporalKind> {
    let base = column_type.trim().to_ascii_lowercase();
    if base.contains("timestamp") || base.contains("datetime") {
        Some(TemporalKind::DateTime)
    } else if base.contains("date") {
        Some(TemporalKind::Date)
    } else if base == "time" || base.starts_with("time ") || base.starts_with("time(") {
        Some(TemporalKind::Time)
    } else {
        None
    }
}

/// Whether an engine type name is numeric, so a text-encoded value (PostgreSQL's `numeric`,
/// MySQL's `decimal`, Oracle's `NUMBER`) writes into Excel as a number instead of a string.
fn numeric_type(column_type: &str) -> bool {
    let base = column_type.trim().to_ascii_lowercase();
    const NUMERIC: [&str; 22] = [
        "int",
        "integer",
        "smallint",
        "bigint",
        "tinyint",
        "mediumint",
        "int2",
        "int4",
        "int8",
        "serial",
        "bigserial",
        "decimal",
        "numeric",
        "number",
        "real",
        "double",
        "float",
        "binary_float",
        "binary_double",
        "money",
        "currency",
        "year",
    ];
    NUMERIC.iter().any(|name| {
        base == *name
            || base
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('('))
    })
}

/// The Excel value kind a column's engine type implies, resolved once per column instead of
/// re-classifying the type for every cell.
enum XlsxColumnKind {
    Text,
    Numeric,
    Temporal(TemporalKind, Format),
}

impl XlsxColumnKind {
    fn from_type(column_type: Option<&str>) -> Self {
        let Some(column_type) = column_type else {
            return Self::Text;
        };
        if let Some(kind) = temporal_kind(column_type) {
            let format = Format::new().set_num_format(temporal_number_format(kind));
            Self::Temporal(kind, format)
        } else if numeric_type(column_type) {
            Self::Numeric
        } else {
            Self::Text
        }
    }
}

/// Expand a two-digit time-zone offset (`+08`) to the `+08:00` spelling chrono's `%:z` parses.
/// PostgreSQL's `timestamptz` display uses the short form (`2025-01-02 03:04:05.123+08`).
fn expand_short_offset(text: &str) -> std::borrow::Cow<'_, str> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    if len >= 6 {
        let sign = bytes[len - 3];
        if (sign == b'+' || sign == b'-')
            && bytes[len - 2].is_ascii_digit()
            && bytes[len - 1].is_ascii_digit()
            // An offset always follows a time part (`…03:04:05+08`), never a date's `-02`.
            && text[..len - 3].contains(':')
        {
            return std::borrow::Cow::Owned(format!("{}:00", text));
        }
    }
    std::borrow::Cow::Borrowed(text)
}

/// Parse a driver-rendered temporal string. The engines hand temporal columns over as text; the
/// common spellings are ISO (`2025-01-02T03:04:05.123456789Z`, what the Oracle driver emits),
/// PostgreSQL's `2025-01-02 03:04:05.123+08`, and bare dates/times.
fn parse_temporal(text: &str, kind: TemporalKind) -> Option<NaiveDateTime> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let expanded = expand_short_offset(text);
    let text: &str = expanded.as_ref();
    let datetime = || -> Option<NaiveDateTime> {
        if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
            return Some(parsed.naive_local());
        }
        // Offset spellings: `+0800`, `+08:00` and (after normalization) the short `+08`.
        for format in [
            "%Y-%m-%d %H:%M:%S%.f %z",
            "%Y-%m-%d %H:%M:%S%.f%z",
            "%Y-%m-%d %H:%M:%S%.f %:z",
            "%Y-%m-%d %H:%M:%S%.f%:z",
            "%Y-%m-%dT%H:%M:%S%.f%z",
            "%Y-%m-%dT%H:%M:%S%.f%:z",
        ] {
            if let Ok(parsed) = DateTime::parse_from_str(text, format) {
                return Some(parsed.naive_local());
            }
        }
        for format in [
            "%Y-%m-%d %H:%M:%S%.f",
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%d %H:%M",
        ] {
            if let Ok(parsed) = NaiveDateTime::parse_from_str(text, format) {
                return Some(parsed);
            }
        }
        None
    };
    match kind {
        TemporalKind::DateTime => datetime(),
        TemporalKind::Date => {
            if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                return date.and_hms_opt(0, 0, 0);
            }
            // A date column handed over with a time part still lands as a date.
            datetime()
        }
        TemporalKind::Time => {
            for format in ["%H:%M:%S%.f", "%H:%M"] {
                if let Ok(time) = NaiveTime::parse_from_str(text, format) {
                    return NaiveDate::from_ymd_opt(1899, 12, 30)?.and_time(time).into();
                }
            }
            datetime()
        }
    }
}

/// The Excel number format a temporal column's cells are written with.
fn temporal_number_format(kind: TemporalKind) -> &'static str {
    match kind {
        TemporalKind::Date => "yyyy-mm-dd",
        TemporalKind::DateTime => "yyyy-mm-dd hh:mm:ss",
        TemporalKind::Time => "hh:mm:ss",
    }
}

/// Write one cell, choosing the Excel type from the decoded value and the column's engine type.
/// `NULL` cells are left blank (a genuinely empty cell). A temporal or numeric text value lands as
/// a real Excel date/number so the sheet sorts, filters and computes natively; anything that does
/// not parse keeps its text.
fn write_xlsx_cell(
    worksheet: &mut Worksheet,
    row: u32,
    col: usize,
    value: &CellValue,
    column_kind: Option<&XlsxColumnKind>,
) -> Result<()> {
    let col = col as u16;
    match value {
        CellValue::Null => {}
        CellValue::Bool(value) => {
            worksheet.write_boolean(row, col, *value)?;
        }
        CellValue::Int(value) => {
            worksheet.write_number(row, col, *value as f64)?;
        }
        CellValue::Uint(value) => {
            worksheet.write_number(row, col, *value as f64)?;
        }
        CellValue::Float(value) => {
            if value.is_finite() {
                worksheet.write_number(row, col, *value)?;
            }
        }
        CellValue::Text(value) => {
            match column_kind {
                Some(XlsxColumnKind::Temporal(kind, format)) => {
                    if let Some(datetime) = parse_temporal(value, *kind) {
                        worksheet.write_datetime_with_format(row, col, datetime, format)?;
                        return Ok(());
                    }
                }
                Some(XlsxColumnKind::Numeric) => {
                    // A text-encoded number (arbitrary-precision decimal) becomes a number when
                    // it round-trips cleanly; exponential or non-finite spellings stay text.
                    if let Some(number) = xlsx_numeric_text(value) {
                        worksheet.write_number(row, col, number)?;
                        return Ok(());
                    }
                }
                Some(XlsxColumnKind::Text) | None => {}
            }
            worksheet.write_string(row, col, truncate(value))?;
        }
        CellValue::Bytes(_) => {
            worksheet.write_string(row, col, truncate(&value.as_display()))?;
        }
    }
    Ok(())
}

/// The `f64` a numeric-typed text cell should be written as, or `None` when parsing would change
/// the value (arbitrary-precision decimals, exponential spellings) and it must stay text.
fn xlsx_numeric_text(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    let number = trimmed.parse::<f64>().ok()?;
    (number.is_finite() && number.to_string() == trimmed).then_some(number)
}

/// The display width of a non-NULL [`CellValue`] without materializing its display string.
fn cell_value_display_width(value: &CellValue) -> usize {
    use std::fmt::Write;

    struct WidthCounter(usize);
    impl Write for WidthCounter {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 += display_width(text);
            Ok(())
        }
    }

    match value {
        CellValue::Null => 4,
        CellValue::Bool(value) => {
            if *value {
                4
            } else {
                5
            }
        }
        CellValue::Int(value) => {
            let mut counter = WidthCounter(0);
            let _ = write!(counter, "{value}");
            counter.0
        }
        CellValue::Uint(value) => {
            let mut counter = WidthCounter(0);
            let _ = write!(counter, "{value}");
            counter.0
        }
        CellValue::Float(value) => {
            let mut counter = WidthCounter(0);
            let _ = write!(counter, "{value}");
            counter.0
        }
        CellValue::Text(text) => display_width(text),
        CellValue::Bytes(bytes) => bytes.len() * 2,
    }
}

/// The display width of a string in Excel character units: East Asian wide characters take two
/// columns, everything else one (the same rule the grid's own column fitting uses).
fn display_width(text: &str) -> usize {
    text.chars()
        .map(|character| if (character as u32) >= 0x1100 { 2 } else { 1 })
        .sum()
}

/// An Excel sheet name: invalid characters replaced, capped at 31 characters.
fn sheet_name(table: &str) -> String {
    let cleaned: String = table
        .chars()
        .map(|character| {
            if "[]:*?/\\".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    let name = if trimmed.is_empty() {
        "Sheet1".to_string()
    } else {
        trimmed.to_string()
    };
    name.chars().take(31).collect()
}

/// Make `name` a valid, case-insensitively unique Excel sheet name. Excel rejects duplicates and
/// matches names case-insensitively, so `结果1` / `结果1` would make `save` fail.
fn unique_sheet_name(name: &str, used: &mut Vec<String>) -> String {
    let base = sheet_name(name);
    let mut candidate = base.clone();
    let mut number = 2u32;
    while used
        .iter()
        .any(|seen| seen.eq_ignore_ascii_case(&candidate))
    {
        let suffix = format!(" ({number})");
        let keep = 31usize.saturating_sub(suffix.chars().count());
        candidate = format!("{}{}", base.chars().take(keep).collect::<String>(), suffix);
        number += 1;
    }
    used.push(candidate.clone());
    candidate
}

fn truncate(value: &str) -> &str {
    match value.char_indices().nth(XLSX_MAX_CELL_CHARS) {
        Some((index, _)) => &value[..index],
        None => value,
    }
}

/// Write delimiter-separated text (CSV with RFC 4180 quoting, or tab-separated plain text).
struct TextSink {
    out: BufWriter<File>,
    delimiter: char,
    /// Plain text keeps one record per line, so it replaces rather than quotes special characters.
    plain: bool,
}

impl TextSink {
    fn create(
        path: &Path,
        columns: &[String],
        include_header: bool,
        delimiter: char,
        plain: bool,
    ) -> Result<Self> {
        let mut sink = Self {
            out: file_writer(path)?,
            delimiter,
            plain,
        };
        if include_header {
            let cells: Vec<String> = columns.to_vec();
            sink.write_row(&cells)?;
        }
        Ok(sink)
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        for row in rows {
            let cells: Vec<String> = row.iter().map(text_cell).collect();
            self.write_row(&cells)?;
        }
        Ok(())
    }

    fn write_row(&mut self, cells: &[String]) -> Result<()> {
        for (index, cell) in cells.iter().enumerate() {
            if index > 0 {
                write!(self.out, "{}", self.delimiter)?;
            }
            if self.plain {
                write!(self.out, "{}", escape_plain(cell))?;
            } else {
                write!(self.out, "{}", escape_csv(cell, self.delimiter))?;
            }
        }
        writeln!(self.out)?;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.out.flush()?;
        Ok(())
    }
}

/// RFC 4180 CSV escaping: quote when the field contains the delimiter, a quote or a line break.
/// A cell that a spreadsheet would treat as a formula is prefixed with `'` first (see
/// [`spreadsheet_safe`]).
fn escape_csv(value: &str, delimiter: char) -> String {
    let value = spreadsheet_safe(value);
    if value.contains(delimiter)
        || value.contains('"')
        || value.contains('\n')
        || value.contains('\r')
    {
        let escaped = value.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        value.into_owned()
    }
}

/// Protect a cell from spreadsheet formula execution (CWE-1236): a leading `=`, `+`, `@`, tab or
/// carriage return — and a `-` that does not start a number — is prefixed with `'`, which Excel
/// and LibreOffice keep as literal text. Negative numbers stay numeric.
fn spreadsheet_safe(value: &str) -> std::borrow::Cow<'_, str> {
    let dangerous = match value.chars().next() {
        Some('=') | Some('+') | Some('@') | Some('\t') | Some('\r') => true,
        Some('-') => value.parse::<f64>().is_err(),
        _ => false,
    };
    if dangerous {
        std::borrow::Cow::Owned(format!("'{value}"))
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

/// Keep one plain-text record on one line by replacing the delimiter and line breaks with spaces.
fn escape_plain(value: &str) -> String {
    spreadsheet_safe(value).replace(['\t', '\n', '\r'], " ")
}

/// The text representation of a cell for CSV/TXT: `NULL` is an empty field, everything else is its
/// display form (bytes as uppercase hex).
fn text_cell(value: &CellValue) -> String {
    match value {
        CellValue::Null => String::new(),
        other => other.as_display(),
    }
}

/// Write a JSON array of objects, streaming one item per row: `[` on create, one compact object
/// per row (the column names are the keys, `NULL` is `null`), `]` on finish. No dependency: the
/// escaping is the four required sequences plus the C0 controls.
struct JsonSink {
    out: BufWriter<File>,
    columns: Vec<String>,
    first: bool,
}

impl JsonSink {
    fn create(path: &Path, columns: &[String]) -> Result<Self> {
        let mut sink = Self {
            out: file_writer(path)?,
            columns: columns.to_vec(),
            first: true,
        };
        write!(sink.out, "[")?;
        Ok(sink)
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        for row in rows {
            if self.first {
                self.first = false;
            } else {
                write!(self.out, ",")?;
            }
            write!(self.out, "\n  {{")?;
            for (index, cell) in row.iter().enumerate() {
                let Some(column) = self.columns.get(index) else {
                    continue;
                };
                if index > 0 {
                    write!(self.out, ", ")?;
                }
                write!(self.out, "{}: {}", json_string(column), json_value(cell))?;
            }
            write!(self.out, "}}")?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        writeln!(self.out, "\n]")?;
        self.out.flush()?;
        Ok(())
    }
}

/// A JSON string literal: the two required escapes, the three shorthand control escapes, and
/// every other C0 control as `\u00XX`.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32))
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// One cell as a JSON value: `NULL`/non-finite floats are `null`, numbers stay numbers, bytes
/// keep the same uppercase-hex form the CSV/TXT sinks use.
fn json_value(value: &CellValue) -> String {
    match value {
        CellValue::Null => "null".to_string(),
        CellValue::Bool(flag) => flag.to_string(),
        CellValue::Int(number) => number.to_string(),
        CellValue::Uint(number) => number.to_string(),
        CellValue::Float(number) if number.is_finite() => number.to_string(),
        CellValue::Float(_) => "null".to_string(),
        CellValue::Text(text) => json_string(text),
        other => json_string(&other.as_display()),
    }
}

/// Write a Markdown table. The header is structural — Markdown has no headerless table — so the
/// column names always come, whatever the shared include-header option says.
struct MarkdownSink {
    out: BufWriter<File>,
}

impl MarkdownSink {
    fn create(path: &Path, columns: &[String]) -> Result<Self> {
        let mut sink = Self {
            out: file_writer(path)?,
        };
        let header = columns
            .iter()
            .map(|column| md_cell(column))
            .collect::<Vec<_>>()
            .join(" | ");
        writeln!(sink.out, "| {header} |")?;
        let rule = std::iter::repeat("---")
            .take(columns.len())
            .collect::<Vec<_>>()
            .join(" | ");
        writeln!(sink.out, "| {rule} |")?;
        Ok(sink)
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        for row in rows {
            let cells = row
                .iter()
                .map(|cell| md_cell(&text_cell(cell)))
                .collect::<Vec<_>>()
                .join(" | ");
            writeln!(self.out, "| {cells} |")?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.out.flush()?;
        Ok(())
    }
}

/// Escape one cell of a Markdown table: a raw `|` would split the row and a line break would end
/// it, so pipes are escaped and line breaks become spaces.
fn md_cell(value: &str) -> String {
    value.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// Escape text as XML character data: the three markup characters become entities, and the C0
/// controls other than tab/CR/LF are dropped — XML 1.0 forbids them outright, even as character
/// references, so escaping them would produce an unparsable document.
fn xml_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            control if (control as u32) < 0x20 && !matches!(control, '\t' | '\n' | '\r') => {}
            other => out.push(other),
        }
    }
    out
}

/// Escape text as HTML data: DBeaver's exporter escapes the five markup characters.
fn html_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// One HTML table cell: escaped, with line breaks kept as `<br>` (the browser would otherwise
/// fold a multi-line value into one space, losing the record's shape).
fn html_cell(value: &str) -> String {
    html_text(value)
        .replace("\r\n", "<br>")
        .replace(['\r', '\n'], "<br>")
}

/// Whether `character` may start an XML element name (XML 1.0 `NameStartChar`).
fn is_xml_name_start(character: char) -> bool {
    matches!(character, ':' | 'A'..='Z' | '_' | 'a'..='z')
        || ('\u{C0}'..='\u{D6}').contains(&character)
        || ('\u{D8}'..='\u{F6}').contains(&character)
        || ('\u{F8}'..='\u{2FF}').contains(&character)
        || ('\u{370}'..='\u{37D}').contains(&character)
        || ('\u{37F}'..='\u{1FFF}').contains(&character)
        || ('\u{200C}'..='\u{200D}').contains(&character)
        || ('\u{2070}'..='\u{218F}').contains(&character)
        || ('\u{2C00}'..='\u{2FEF}').contains(&character)
        || ('\u{3001}'..='\u{D7FF}').contains(&character)
        || ('\u{F900}'..='\u{FDCF}').contains(&character)
        || ('\u{FDF0}'..='\u{FFFD}').contains(&character)
        || ('\u{10000}'..='\u{EFFFF}').contains(&character)
}

/// Whether `character` may appear inside an XML element name (XML 1.0 `NameChar`).
fn is_xml_name_char(character: char) -> bool {
    is_xml_name_start(character)
        || matches!(character, '-' | '.' | '0'..='9' | '\u{B7}')
        || ('\u{300}'..='\u{36F}').contains(&character)
        || ('\u{203F}'..='\u{2040}').contains(&character)
}

/// Turn a table or column name into a valid XML element name (the same shape DBeaver's
/// `escapeXmlElementName` produces): every character outside `NameChar` becomes `_`, a name that
/// cannot start one gets a `_` prefix, and the empty name becomes `_`. A schema-qualified table
/// (`public.users`) keeps its dots — they are legal past the first character.
fn xml_element_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|character| {
            if is_xml_name_char(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    if !out.chars().next().is_some_and(is_xml_name_start) {
        out.insert(0, '_');
    }
    out
}

/// The inline style DBeaver's HTML export emits: blue table rules, tinted monospace headers and
/// zebra-striped rows. Kept verbatim (modulo formatting) so an exported file looks the same opened
/// from either tool.
const HTML_STYLE: &str = "table {border: medium solid #6495ed; border-collapse: collapse; width: 100%;} \
th {font-family: monospace; border: thin solid #6495ed; padding: 5px; background-color: #D0E3FA; text-align: left;} \
td {font-family: sans-serif; border: thin solid #6495ed; padding: 5px; text-align: center;} \
.odd {background: #e8edff;}";

/// Write an HTML document holding one table. Follows DBeaver's HTML exporter: an optional
/// table-title row (`<th colspan=N>` with the table name) and column-header row, then one `<tr>`
/// per row with even rows striped. NULL cells render as empty `<td>`s.
struct HtmlSink {
    out: BufWriter<File>,
    rows_written: usize,
}

impl HtmlSink {
    fn create(path: &Path, table: &str, columns: &[String], include_header: bool) -> Result<Self> {
        let mut out = file_writer(path)?;
        writeln!(out, "<!DOCTYPE html>")?;
        writeln!(out, "<html>")?;
        writeln!(out, "<head>")?;
        writeln!(out, "<meta charset=\"utf-8\"/>")?;
        writeln!(out, "<style>{HTML_STYLE}</style>")?;
        writeln!(out, "</head>")?;
        writeln!(out, "<body>")?;
        writeln!(out, "<table>")?;
        if include_header {
            writeln!(
                out,
                "<tr><th colspan=\"{}\"><pre><code>{}</code></pre></th></tr>",
                columns.len().max(1),
                html_text(table)
            )?;
            let cells = columns
                .iter()
                .map(|column| format!("<th>{}</th>", html_text(column)))
                .collect::<Vec<_>>()
                .join("");
            writeln!(out, "<tr>{cells}</tr>")?;
        }
        Ok(Self {
            out,
            rows_written: 0,
        })
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        for row in rows {
            // DBeaver stripes the first row and every second one after it.
            let odd = self.rows_written % 2 == 0;
            self.rows_written += 1;
            let cells = row
                .iter()
                .map(|cell| format!("<td>{}</td>", html_cell(&text_cell(cell))))
                .collect::<Vec<_>>()
                .join("");
            if odd {
                writeln!(self.out, "<tr class=\"odd\">{cells}</tr>")?;
            } else {
                writeln!(self.out, "<tr>{cells}</tr>")?;
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        writeln!(self.out, "</table></body></html>")?;
        self.out.flush()?;
        Ok(())
    }
}

/// Write an XML document shaped like DBeaver's: the table name is the root element, each row is a
/// `<DATA_RECORD>` and each column a like-named element holding its display text (`NULL` is empty
/// content). The column list is structural — the element names are the keys — so the shared
/// include-header option has nothing to switch off here.
struct XmlSink {
    out: BufWriter<File>,
    root: String,
    columns: Vec<String>,
}

impl XmlSink {
    fn create(path: &Path, table: &str, columns: &[String]) -> Result<Self> {
        let mut sink = Self {
            out: file_writer(path)?,
            root: xml_element_name(table),
            columns: columns
                .iter()
                .map(|column| xml_element_name(column))
                .collect(),
        };
        writeln!(sink.out, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>")?;
        writeln!(sink.out, "<{}>", sink.root)?;
        Ok(sink)
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        for row in rows {
            writeln!(self.out, "  <DATA_RECORD>")?;
            for (index, cell) in row.iter().enumerate() {
                let Some(column) = self.columns.get(index) else {
                    continue;
                };
                writeln!(
                    self.out,
                    "    <{column}>{}</{column}>",
                    xml_text(&text_cell(cell))
                )?;
            }
            writeln!(self.out, "  </DATA_RECORD>")?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        writeln!(self.out, "</{}>", self.root)?;
        self.out.flush()?;
        Ok(())
    }
}

/// Write an engine-flavoured SQL script: a table comment, then batched multi-row `INSERT`s.
struct SqlSink {
    out: BufWriter<File>,
    table: String,
    columns: Vec<String>,
    /// Column engine types, parallel to `columns`; the Oracle dialect wraps temporal values.
    column_types: Vec<String>,
    dialect: SqlDialect,
    include_columns: bool,
    batch: Vec<String>,
    batch_bytes: usize,
}

impl SqlSink {
    fn create(
        path: &Path,
        table: &str,
        columns: &[String],
        column_types: &[String],
        include_columns: bool,
        dialect: SqlDialect,
    ) -> Result<Self> {
        let mut out = file_writer(path)?;
        // Every generated PostgreSQL literal assumes standard-conforming strings; set it in the
        // script so replaying it in a session configured with `off` cannot interpret a backslash
        // in a data value as an escape.
        if dialect == SqlDialect::Postgres {
            writeln!(out, "SET standard_conforming_strings = on;")?;
        }
        writeln!(out, "-- Table: {}", dbear_core::split::comment_text(table))?;
        Ok(Self {
            out,
            table: table.to_string(),
            columns: columns.to_vec(),
            column_types: column_types.to_vec(),
            dialect,
            include_columns,
            batch: Vec::new(),
            batch_bytes: 0,
        })
    }

    fn write_rows(&mut self, rows: &[Vec<CellValue>]) -> Result<()> {
        for row in rows {
            let values: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    self.dialect
                        .literal(value, self.column_types.get(index).map(String::as_str))
                })
                .collect();
            let literal = format!("({})", values.join(", "));
            let bytes = literal.len() + 2;
            let full = !self.batch.is_empty()
                && (self.batch.len() >= SQL_BATCH_ROWS
                    || self.batch_bytes + bytes > SQL_BATCH_BYTES);
            if full {
                self.flush()?;
            }
            self.batch.push(literal);
            self.batch_bytes += bytes;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.batch.is_empty() {
            return Ok(());
        }
        let target = self.dialect.quote_table_name(&self.table);
        if self.include_columns && !self.columns.is_empty() {
            let columns = self
                .columns
                .iter()
                .map(|column| self.dialect.quote_identifier(column))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(self.out, "INSERT INTO {target} ({columns}) VALUES")?;
        } else {
            writeln!(self.out, "INSERT INTO {target} VALUES")?;
        }
        writeln!(self.out, "{}", self.batch.join(",\n"))?;
        writeln!(self.out, ";")?;
        self.batch.clear();
        self.batch_bytes = 0;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.flush()?;
        self.out.flush()?;
        Ok(())
    }
}

fn file_writer(path: &Path) -> Result<BufWriter<File>> {
    Ok(BufWriter::new(File::create(path)?))
}

/// Derive a default output path for `table` in `directory`.
pub fn default_output_path(directory: &str, table: &str, format: ExportFormat) -> String {
    let file = format!("{}.{}", sanitize_file_stem(table), format.extension());
    Path::new(directory)
        .join(file)
        .to_string_lossy()
        .into_owned()
}

/// Strip path separators and other characters that cannot appear in a file name.
pub fn sanitize_file_stem(table: &str) -> String {
    let cleaned: String = table
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => character,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "table".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_file(extension: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("dbear-export-{unique}.{extension}"))
    }

    fn columns() -> Vec<String> {
        vec!["id".to_string(), "name".to_string()]
    }

    fn rows() -> Vec<Vec<CellValue>> {
        vec![
            vec![CellValue::Int(1), CellValue::Text("a,b".to_string())],
            vec![CellValue::Null, CellValue::Text("say \"hi\"".to_string())],
        ]
    }

    fn write(format: ExportFormat, options: ExportOptions) -> (PathBuf, String) {
        let path = temp_file(format.extension());
        let mut writer = TableWriter::create(
            &path,
            "users",
            &columns(),
            &[],
            format,
            options,
            SqlDialect::MySql,
        )
        .unwrap();
        writer.write_rows(&rows()).unwrap();
        writer.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        (path, text)
    }

    #[test]
    fn json_is_an_array_of_objects_with_escapes() {
        let (path, text) = write(ExportFormat::Json, ExportOptions::default());
        assert_eq!(
            text,
            "[\n  {\"id\": 1, \"name\": \"a,b\"},\n  {\"id\": null, \"name\": \"say \\\"hi\\\"\"}\n]\n"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn json_renders_non_finite_floats_as_null() {
        assert_eq!(json_value(&CellValue::Float(f64::NAN)), "null");
        assert_eq!(json_value(&CellValue::Bool(true)), "true");
        assert_eq!(json_value(&CellValue::Uint(7)), "7");
    }

    #[test]
    fn markdown_is_a_pipe_table_with_the_header_always_present() {
        let (path, text) = write(
            ExportFormat::Markdown,
            ExportOptions {
                include_header: false,
                ..Default::default()
            },
        );
        // The header survives the shared option: a Markdown table has no headerless form.
        assert_eq!(
            text,
            "| id | name |\n| --- | --- |\n| 1 | a,b |\n|  | say \"hi\" |\n"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn markdown_cells_escape_pipes_and_breaks() {
        assert_eq!(md_cell("a|b\nc"), "a\\|b c");
    }

    #[test]
    fn xml_is_dbeaver_shaped() {
        let (path, text) = write(ExportFormat::Xml, ExportOptions::default());
        assert_eq!(
            text,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<users>\n  <DATA_RECORD>\n    <id>1</id>\n    <name>a,b</name>\n  </DATA_RECORD>\n  <DATA_RECORD>\n    <id></id>\n    <name>say \"hi\"</name>\n  </DATA_RECORD>\n</users>\n"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn xml_names_are_sanitized_for_element_use() {
        assert_eq!(xml_element_name("1st col"), "_1st_col");
        assert_eq!(xml_element_name("金额"), "金额");
        assert_eq!(xml_element_name("public.users"), "public.users");
        assert_eq!(xml_element_name(""), "_");
        assert_eq!(xml_element_name("a<b>&c"), "a_b__c");
    }

    #[test]
    fn xml_escapes_markup_and_drops_illegal_controls() {
        assert_eq!(xml_text("a<b>&c\u{1}d"), "a&lt;b&gt;&amp;cd");
        assert_eq!(xml_text("line\nbreak"), "line\nbreak", "tab/CR/LF stay");
    }

    #[test]
    fn html_has_title_headers_and_zebra_stripes() {
        let (path, text) = write(ExportFormat::Html, ExportOptions::default());
        assert!(text.starts_with("<!DOCTYPE html>\n<html>"));
        assert!(text.contains("<tr><th colspan=\"2\"><pre><code>users</code></pre></th></tr>"));
        assert!(text.contains("<tr><th>id</th><th>name</th></tr>"));
        assert!(text.contains("<tr class=\"odd\"><td>1</td><td>a,b</td></tr>"));
        assert!(text.contains("<tr><td></td><td>say &quot;hi&quot;</td></tr>"));
        assert!(text.trim_end().ends_with("</table></body></html>"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn html_without_headers_is_a_bare_table() {
        let (path, text) = write(
            ExportFormat::Html,
            ExportOptions {
                include_header: false,
                ..Default::default()
            },
        );
        assert!(!text.contains("<th>"));
        assert!(!text.contains("<pre>"));
        assert!(text.contains("<tr class=\"odd\"><td>1</td><td>a,b</td></tr>"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn html_cells_escape_and_break_lines() {
        assert_eq!(html_cell("a\r\nb\rc\nd"), "a<br>b<br>c<br>d");
        assert_eq!(html_cell("&<>\"'"), "&amp;&lt;&gt;&quot;&#39;");
    }

    #[test]
    fn csv_quotes_and_headers() {
        let (path, text) = write(ExportFormat::Csv, ExportOptions::default());
        assert_eq!(text, "id,name\n1,\"a,b\"\n,\"say \"\"hi\"\"\"\n");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn csv_without_headers() {
        let (path, text) = write(
            ExportFormat::Csv,
            ExportOptions {
                include_header: false,
                ..Default::default()
            },
        );
        assert_eq!(text.lines().count(), 2);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn an_existing_file_is_not_replaced_unless_allowed() {
        let path = temp_file("csv");
        std::fs::write(&path, "keep").unwrap();
        let columns = columns();
        let blocked = TableWriter::create(
            &path,
            "users",
            &columns,
            &[],
            ExportFormat::Csv,
            ExportOptions::default(),
            SqlDialect::MySql,
        );
        assert!(blocked.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep");

        let writer = TableWriter::create(
            &path,
            "users",
            &columns,
            &[],
            ExportFormat::Csv,
            ExportOptions {
                overwrite: true,
                ..Default::default()
            },
            SqlDialect::MySql,
        )
        .expect("overwrite is allowed");
        writer.finish().unwrap();
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn csv_neutralizes_spreadsheet_formulas() {
        assert_eq!(escape_csv("=1+1", ','), "'=1+1");
        assert_eq!(escape_csv("@SUM(A1)", ','), "'@SUM(A1)");
        // A plain negative number keeps its numeric form; a formula-like one is neutralized.
        assert_eq!(escape_csv("-5", ','), "-5");
        assert_eq!(escape_csv("-cmd|' /C calc'!A0", ','), "'-cmd|' /C calc'!A0");
    }

    #[test]
    fn a_qualified_table_name_is_quoted_per_part() {
        assert_eq!(
            SqlDialect::Postgres.quote_table_name("public.users"),
            "\"public\".\"users\""
        );
        assert_eq!(
            SqlDialect::MySql.quote_table_name("app.users"),
            "`app`.`users`"
        );
    }

    #[test]
    fn sql_batches_and_escapes() {
        let (path, text) = write(ExportFormat::Sql, ExportOptions::default());
        assert!(text.contains("-- Table: users"));
        assert!(text.contains("INSERT INTO `users` (`id`, `name`) VALUES"));
        assert!(text.contains("(1, 'a,b')"));
        assert!(text.contains("(NULL, 'say \\\"hi\\\"')"));
        assert!(text.trim_end().ends_with(';'));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn oracle_sql_wraps_temporal_literals() {
        let path = temp_file("sql");
        let columns = vec![
            "id".to_string(),
            "hired".to_string(),
            "stamp".to_string(),
            "note".to_string(),
        ];
        let types = vec![
            "NUMBER".to_string(),
            "DATE".to_string(),
            "TIMESTAMP".to_string(),
            "VARCHAR2".to_string(),
        ];
        let mut writer = TableWriter::create(
            &path,
            "emp",
            &columns,
            &types,
            ExportFormat::Sql,
            ExportOptions::default(),
            SqlDialect::Oracle,
        )
        .unwrap();
        writer
            .write_rows(&[vec![
                CellValue::Int(1),
                CellValue::Text("2025-01-02T00:00:00.000000000Z".to_string()),
                CellValue::Text("2025-01-02T03:04:05.123456789+08:30".to_string()),
                // A VARCHAR2 that merely looks like a datetime must stay quoted.
                CellValue::Text("2025-01-02T03:04:05".to_string()),
            ]])
            .unwrap();
        writer.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("TO_DATE('2025-01-02 00:00:00', 'YYYY-MM-DD HH24:MI:SS')"));
        assert!(text.contains(
            "TO_TIMESTAMP_TZ('2025-01-02 03:04:05.123456789 +08:30', 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')"
        ));
        assert!(text.contains("'2025-01-02T03:04:05'"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn txt_is_tab_delimited_and_single_line() {
        let path = temp_file("txt");
        let mut writer = TableWriter::create(
            &path,
            "users",
            &columns(),
            &[],
            ExportFormat::Txt,
            ExportOptions::default(),
            SqlDialect::MySql,
        )
        .unwrap();
        writer
            .write_rows(&[vec![
                CellValue::Int(1),
                CellValue::Text("a\tb\nc".to_string()),
            ]])
            .unwrap();
        writer.finish().unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "id\tname\n1\ta b c\n"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn xlsx_writes_a_non_empty_workbook() {
        let path = temp_file("xlsx");
        let mut writer = TableWriter::create(
            &path,
            "users",
            &columns(),
            &[],
            ExportFormat::Xlsx,
            ExportOptions::default(),
            SqlDialect::MySql,
        )
        .unwrap();
        writer.write_rows(&rows()).unwrap();
        writer.finish().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn workbook_writes_one_sheet_per_result() {
        let path = temp_file("xlsx");
        let first_rows = rows();
        let second_rows = vec![vec![CellValue::Int(2), CellValue::Text("b".to_string())]];
        let first_columns = columns();
        let second_columns = columns();
        let types = vec!["integer".to_string(), "text".to_string()];
        write_workbook(
            &path,
            &[
                WorkbookSheet {
                    name: "Result 1",
                    columns: &first_columns,
                    column_types: &types,
                    rows: &first_rows,
                },
                WorkbookSheet {
                    name: "Result 1",
                    columns: &second_columns,
                    column_types: &types,
                    rows: &second_rows,
                },
            ],
            ExportOptions::default(),
        )
        .unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        // The constant-memory multi-sheet path still writes every sheet's header and rows.
        use calamine::{Data, Reader as _, open_workbook};
        let mut workbook =
            open_workbook::<calamine::Xlsx<std::io::BufReader<File>>, _>(&path).unwrap();
        let names = workbook.sheet_names();
        assert_eq!(names.len(), 2);
        assert_eq!(names[1], "Result 1 (2)");
        let first = workbook.worksheet_range(&names[0]).unwrap();
        assert_eq!(first.get_value((1, 0)), Some(&Data::Float(1.0)));
        assert_eq!(
            first.get_value((1, 1)),
            Some(&Data::String("a,b".to_string()))
        );
        let second = workbook.worksheet_range(&names[1]).unwrap();
        assert_eq!(second.get_value((1, 0)), Some(&Data::Float(2.0)));
        assert_eq!(
            second.get_value((1, 1)),
            Some(&Data::String("b".to_string()))
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn xlsx_display_width_matches_display_string_and_truncate_borrows() {
        let values = [
            CellValue::Null,
            CellValue::Bool(true),
            CellValue::Bool(false),
            CellValue::Int(-12345),
            CellValue::Uint(9),
            CellValue::Float(1.5),
            CellValue::Text("中文ab".to_string()),
            CellValue::Bytes(vec![0x0a, 0xff]),
        ];
        for value in values {
            assert_eq!(
                cell_value_display_width(&value),
                display_width(&value.as_display())
            );
        }
        let long = "a".repeat(XLSX_MAX_CELL_CHARS + 10);
        assert_eq!(truncate(&long).chars().count(), XLSX_MAX_CELL_CHARS);
        assert_eq!(truncate("short"), "short");
    }

    #[test]
    fn xlsx_keeps_dates_and_numbers_typed() {
        let path = temp_file("xlsx");
        let columns = vec![
            "id".to_string(),
            "hired".to_string(),
            "stamp".to_string(),
            "amount".to_string(),
            "note".to_string(),
        ];
        let types = vec![
            "integer".to_string(),
            "date".to_string(),
            "timestamp with time zone".to_string(),
            "numeric".to_string(),
            "text".to_string(),
        ];
        let rows = vec![vec![
            CellValue::Int(1),
            // PostgreSQL DATE as text, and the driver-rendered timestamptz with an offset.
            CellValue::Text("2025-01-02".to_string()),
            CellValue::Text("2025-01-02 03:04:05.123+08".to_string()),
            // An arbitrary-precision decimal arrives as text and must become a number.
            CellValue::Text("123.45".to_string()),
            CellValue::Text("00123".to_string()),
        ]];
        let mut writer = TableWriter::create(
            &path,
            "emp",
            &columns,
            &types,
            ExportFormat::Xlsx,
            ExportOptions::default(),
            SqlDialect::MySql,
        )
        .unwrap();
        writer.write_rows(&rows).unwrap();
        writer.finish().unwrap();

        use calamine::{Data, Reader as _, open_workbook};
        let mut workbook =
            open_workbook::<calamine::Xlsx<std::io::BufReader<File>>, _>(&path).unwrap();
        let sheet = workbook.sheet_names()[0].clone();
        let range = workbook.worksheet_range(&sheet).unwrap();
        // Header row is row 0; the data row is row 1.
        let cell = |row: u32, col: u32| range.get_value((row, col)).cloned().unwrap_or(Data::Empty);
        assert!(matches!(cell(1, 0), Data::Float(_)), "id should be numeric");
        assert!(
            matches!(cell(1, 1), Data::DateTime(_)),
            "date should be a real Excel date, got {:?}",
            cell(1, 1)
        );
        assert!(
            matches!(cell(1, 2), Data::DateTime(_)),
            "timestamp should be a real Excel datetime, got {:?}",
            cell(1, 2)
        );
        assert!(
            matches!(cell(1, 3), Data::Float(value) if (value - 123.45).abs() < 1e-9),
            "decimal text should be numeric, got {:?}",
            cell(1, 3)
        );
        assert!(
            matches!(cell(1, 4), Data::String(ref text) if text == "00123"),
            "a text column keeps its leading zeroes, got {:?}",
            cell(1, 4)
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn xlsx_numeric_text_keeps_values_that_would_round() {
        assert_eq!(xlsx_numeric_text("123.45"), Some(123.45));
        assert_eq!(xlsx_numeric_text("-42"), Some(-42.0));
        assert_eq!(xlsx_numeric_text("12345678901234567890.1234567890"), None);
        assert_eq!(xlsx_numeric_text("1E+10"), None);
    }

    #[test]
    fn temporal_parsing_covers_driver_spellings() {
        use TemporalKind::{Date, DateTime};
        assert!(
            parse_temporal("2025-01-02T03:04:05.123456789Z", DateTime).is_some(),
            "Oracle's ISO spelling"
        );
        assert!(
            parse_temporal("2025-01-02 03:04:05.123+08", DateTime).is_some(),
            "PostgreSQL's timestamptz display"
        );
        assert!(
            parse_temporal("2025-01-02 03:04:05", DateTime).is_some(),
            "a plain datetime"
        );
        assert!(parse_temporal("2025-01-02", Date).is_some(), "a bare date");
        assert!(parse_temporal("not a date", DateTime).is_none());
        assert_eq!(temporal_kind("timestamp with time zone"), Some(DateTime));
        assert_eq!(temporal_kind("DATETIME"), Some(DateTime));
        assert_eq!(temporal_kind("date"), Some(Date));
        assert_eq!(temporal_kind("varchar(32)"), None);
    }

    #[test]
    fn default_paths_are_sanitized() {
        let path = default_output_path("C:\\out", "a/b", ExportFormat::Csv);
        assert!(path.ends_with("a_b.csv"));
    }
}

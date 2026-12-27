//! DBeaver's Value viewer panel (`ValueViewerPanel`, the result panel `value-view`) for the grid:
//! a band under the rows that follows the focused cell and shows its whole value in the
//! representation picked from the 显示为 menu — 文本 (editable), JSON (editable, highlighted),
//! 十六进制 (a hex dump of the bytes) or 图像 (an image BLOB), DBeaver's stream value managers
//! `TextStreamValueManager`, `JSONStreamValueManager`, `BinaryStreamValueManager` and
//! `ImageStreamValueManager`.
//!
//! Edits reach the cell as in DBeaver's panel: with 自动应用值 on (DBeaver's default,
//! `RS_EDIT_AUTO_UPDATE_VALUE`) every change is written to the cell at once, through the grid's
//! own undo stack (one undo step per visit to a cell); otherwise 保存 (Ctrl+Enter or the 保存
//! button) writes it, and so does leaving the cell or hiding the panel, so a typed value is never
//! lost. The representation is remembered per column (`ContentPanelEditor.setCurrentStreamManager`
//! saves it per attribute), as are the editor settings of the 显示为 menu (自动换行 / 自动格式化 /
//! 保存紧凑值, `AbstractTextPanelEditor.contributeSettings`). The toolbar carries DBeaver's
//! content actions (保存到文件 / 在外部编辑器中打开 / 从文件加载) and the value dialog's
//! 设置为 NULL. A value longer than the text limit shows truncated and read-only with the limit
//! stated (`AbstractTextPanelEditor.showLimitedContent`).

use std::io::Cursor;

use super::*;
use gpui::{Image, ImageFormat, ObjectFit};
use gpui_kit::base::Placement;
use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use image::ImageDecoder as _;

/// The panel header's height, the same band style as the Calc and grouping panels.
const VALUE_PANEL_HEADER_HEIGHT: f32 = 28.0;
/// The strip along the panel's top edge that drags its height (DBeaver's panel sash).
const VALUE_PANEL_RESIZE_STRIP: f32 = 5.0;
/// The most bytes the 十六进制 representation dumps; a longer value is cut with a notice.
const HEX_DUMP_LIMIT: usize = 256 * 1024;
const HEX_DUMP_WIDTH: usize = 16;
/// The most pixels the 图像 representation hands to gpui (a decompression-bomb guard, 8192²).
const MAX_IMAGE_PIXELS: u64 = 67_108_864;
/// The font the panel's editors are built with (`SqlEditorOptions::default()`).
const VALUE_EDITOR_FONT: (&str, f32) = ("Consolas", 14.0);

/// One representation ("显示为") of the value viewer: DBeaver's stream value managers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ValueViewKind {
    /// The raw text (`TextStreamValueManager`); editable on a writable cell.
    Text,
    /// The value as JSON (`JSONStreamValueManager`): highlighted, editable, with 自动格式化 /
    /// 保存紧凑值.
    Json,
    /// A hex dump of the bytes (`BinaryStreamValueManager`); read-only.
    Hex,
    /// An image BLOB (`ImageStreamValueManager`); read-only.
    Image,
}

/// The number of representations.
pub(super) const VALUE_VIEW_COUNT: usize = 4;

/// The 显示为 menu's order (DBeaver sorts the managers by label: Binary, Image, JSON, Text).
const VALUE_VIEW_MENU_ORDER: [ValueViewKind; VALUE_VIEW_COUNT] = [
    ValueViewKind::Hex,
    ValueViewKind::Image,
    ValueViewKind::Json,
    ValueViewKind::Text,
];

impl ValueViewKind {
    pub(super) const ALL: [ValueViewKind; VALUE_VIEW_COUNT] = [
        ValueViewKind::Text,
        ValueViewKind::Json,
        ValueViewKind::Hex,
        ValueViewKind::Image,
    ];

    /// The id stored in settings for the column's remembered choice.
    pub(super) fn id(self) -> &'static str {
        match self {
            ValueViewKind::Text => "text",
            ValueViewKind::Json => "json",
            ValueViewKind::Hex => "hex",
            ValueViewKind::Image => "image",
        }
    }

    /// The representation a stored id names.
    pub(super) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.id() == id)
    }

    fn index(self) -> usize {
        match self {
            ValueViewKind::Text => 0,
            ValueViewKind::Json => 1,
            ValueViewKind::Hex => 2,
            ValueViewKind::Image => 3,
        }
    }

    /// The i18n key of the representation's label.
    pub(super) fn label_key(self) -> &'static str {
        match self {
            ValueViewKind::Text => "grid.value.view.text",
            ValueViewKind::Json => "grid.value.view.json",
            ValueViewKind::Hex => "grid.value.view.hex",
            ValueViewKind::Image => "grid.value.view.image",
        }
    }

    /// Whether typing in it edits the cell: DBeaver's text panel editors extend
    /// `AbstractTextPanelEditor`; the hex dump and the image are views.
    fn editable(self) -> bool {
        matches!(self, ValueViewKind::Text | ValueViewKind::Json)
    }

    /// Whether the representation is a text editor at all (the 图像 view has no editor).
    fn has_editor(self) -> bool {
        self != ValueViewKind::Image
    }

    /// DBeaver's `IStreamValueManager.matchesTo` for a value; `json` says the value is JSON
    /// content (a JSON column, or text that parses as a JSON document).
    fn matches(self, content: &ValueContent, json: bool) -> ValueMatch {
        match self {
            // TextStreamValueManager: the default representation of text, unless the value is
            // JSON (JSONStreamValueManager is primary then); applies to anything else.
            ValueViewKind::Text => match content {
                ValueContent::Null if json => ValueMatch::Default,
                ValueContent::Null => ValueMatch::Primary,
                ValueContent::Text(_) if json => ValueMatch::Default,
                ValueContent::Text(_) => ValueMatch::Primary,
                ValueContent::Bytes(_) => ValueMatch::Applies,
            },
            // JSONStreamValueManager: primary for a JSON value, applies to every other one.
            ValueViewKind::Json if json => ValueMatch::Primary,
            ValueViewKind::Json => ValueMatch::Applies,
            // BinaryStreamValueManager: the hex editor applies to any value.
            ValueViewKind::Hex => ValueMatch::Default,
            // ImageStreamValueManager: primary for an image, none for anything else.
            ValueViewKind::Image if matches!(content, ValueContent::Bytes(bytes) if image_header(bytes).is_some()) => {
                ValueMatch::Primary
            }
            ValueViewKind::Image => ValueMatch::None,
        }
    }
}

/// DBeaver's `IStreamValueManager.MatchType`, ordered by preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ValueMatch {
    None,
    Applies,
    Default,
    Primary,
}

/// The representations a value can be shown in and how well each fits (DBeaver's
/// `ValueManagerRegistry.getApplicableStreamManagers` / `getStreamManagersByMimeType`), in
/// menu order.
pub(super) fn applicable_views(
    content: &ValueContent,
    json_column: bool,
) -> Vec<(ValueViewKind, ValueMatch)> {
    let json = json_column || content.is_json();
    VALUE_VIEW_MENU_ORDER
        .into_iter()
        .filter_map(|view| {
            let matched = view.matches(content, json);
            (matched != ValueMatch::None).then_some((view, matched))
        })
        .collect()
}

/// DBeaver's `detectCurrentStreamManager`: the remembered choice while it still applies, else
/// the best match (PRIMARY, then DEFAULT, then APPLIES).
pub(super) fn detect_view(
    applicable: &[(ValueViewKind, ValueMatch)],
    remembered: Option<ValueViewKind>,
) -> Option<ValueViewKind> {
    if let Some(view) = remembered.filter(|view| applicable.iter().any(|(kind, _)| kind == view)) {
        return Some(view);
    }
    applicable
        .iter()
        .max_by_key(|(_, matched)| *matched)
        .map(|(view, _)| *view)
}

/// One editor setting of the 显示为 menu (DBeaver's `AbstractTextPanelEditor.contributeSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueViewSetting {
    /// 自动换行 (`content.text.editor.word-wrap`).
    WordWrap,
    /// 自动格式化 (`content.text.editor.auto-format`): pretty-print a JSON value when loaded.
    AutoFormat,
    /// 保存紧凑值 (`content.text.editor.minify`): write a JSON value back without whitespace.
    Minify,
}

impl ValueViewSetting {
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            ValueViewSetting::WordWrap => "grid.value.word_wrap",
            ValueViewSetting::AutoFormat => "grid.value.auto_format",
            ValueViewSetting::Minify => "grid.value.minify",
        }
    }
}

/// An image BLOB as the 图像 representation shows it: the encoded bytes handed to gpui (which
/// decodes and scales them) and the pixel size read from the header.
#[derive(Debug, Clone)]
pub(super) struct ValueImage {
    pub source: Arc<Image>,
    pub width: u32,
    pub height: u32,
}

/// The cell's value as the viewer shows it (DBeaver's `previewController.getValue()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ValueContent {
    Null,
    Text(String),
    Bytes(Vec<u8>),
}

impl ValueContent {
    /// Whether the text is a JSON document (an object or an array; scalars would turn every
    /// number into "JSON").
    fn is_json(&self) -> bool {
        matches!(self, ValueContent::Text(text) if value_is_json(text))
    }

    /// The image the bytes decode to (DBeaver's `ImageDetector`: the content is an image when
    /// its header parses); `None` for text and for bytes that are not an image.
    fn image(&self) -> Option<ValueImage> {
        let ValueContent::Bytes(bytes) = self else {
            return None;
        };
        let (format, width, height) = image_header(bytes)?;
        Some(ValueImage {
            source: Arc::new(Image::from_bytes(format, bytes.clone())),
            width,
            height,
        })
    }

    /// The text an editor starts from (DBeaver's `getValueDisplayString(EDIT)`): binary values
    /// as their hex string, the way the grid shows them.
    fn edit_text(&self) -> String {
        match self {
            ValueContent::Null => String::new(),
            ValueContent::Text(text) => text.clone(),
            ValueContent::Bytes(bytes) => hex_string(bytes),
        }
    }

    /// The bytes the 十六进制 representation dumps (text in its UTF-8 bytes, like DBeaver's
    /// `setBinaryContent`).
    fn bytes(&self) -> &[u8] {
        match self {
            ValueContent::Null => &[],
            ValueContent::Text(text) => text.as_bytes(),
            ValueContent::Bytes(bytes) => bytes,
        }
    }
}

/// The open value viewer panel (DBeaver's `ValueViewerPanel`).
pub(super) struct ValueEditor {
    /// The cell on show; `None` while the panel is open but has no cell (its empty state, "选择一个
    /// 单元格以查看/编辑值").
    cell: Option<ValueCell>,
    /// One editor per text representation, built on demand for the current cell. Keeping separate
    /// entities preserves each one's text across 显示为 switches (the raw text and the formatted
    /// JSON differ); the 图像 view has no editor.
    editors: [Option<Entity<ui::SqlEditor>>; VALUE_VIEW_COUNT],
    /// Focus the active editor on the next frame (the panel was opened for editing, the cell was
    /// re-loaded while the keyboard sat in it, or the representation changed).
    focus_pending: bool,
}

impl Default for ValueEditor {
    fn default() -> Self {
        Self {
            cell: None,
            editors: empty_editors(),
            focus_pending: false,
        }
    }
}

/// The empty editor slots of a [`ValueEditor`] (an `Entity` is not `Copy`, so the array cannot
/// be repeated from `None`).
fn empty_editors() -> [Option<Entity<ui::SqlEditor>>; VALUE_VIEW_COUNT] {
    std::array::from_fn(|_| None)
}

/// The cell the value viewer shows.
struct ValueCell {
    row: usize,
    col: usize,
    /// The column's name (DBeaver's value name: the dialog title and the default file name).
    column: String,
    /// The settings key the column's remembered representation is stored under; `None` for a
    /// grid whose columns are not a table's.
    key: Option<String>,
    /// Whether the cell's text may be written (the grid is editable, the column is not generated
    /// and the row is not staged for deletion); binary values never are, as the grid writes text.
    editable: bool,
    /// The value as last loaded into, or written from, the viewer. A cell value that differs
    /// from it was changed elsewhere (undo, an inline edit, a reload) and is re-loaded.
    loaded: ValueContent,
    view: ValueViewKind,
    image: Option<ValueImage>,
    /// The value exceeded the text limit: the editor shows its first part and is read-only.
    limited: bool,
    /// The editor text as last loaded or applied; the panel is dirty while the live text differs
    /// (自动应用值 off).
    text: String,
    /// Whether the live text differs from `text` (自动应用值 off and the user typed).
    dirty: bool,
    /// The live text's length in characters (the header's 长度 label).
    live_length: usize,
    /// The editor settings the active editor was built with; a change re-wraps or re-builds it.
    wrap: bool,
    auto_format: bool,
}

impl ValueCell {
    /// The active representation's editor entity.
    fn entity(&self, editor: &ValueEditor) -> Option<Entity<ui::SqlEditor>> {
        editor.editors[self.view.index()].clone()
    }

    /// Whether the representation's text may be written to the cell: the cell is writable, the
    /// representation is an editor, and the value is text. Binary values stay read-only — the
    /// grid writes text, and a BLOB written back as its hex preview would be corrupted.
    fn text_editable(&self) -> bool {
        self.editable && self.view.editable() && !matches!(self.loaded, ValueContent::Bytes(_))
    }
}

/// Where the 显示为 and 保存 buttons sit (window coordinates), so their menus open under them.
#[derive(Debug, Default)]
pub(super) struct ValueMenuAnchors {
    pub view_as: Point<Pixels>,
    pub save: Point<Pixels>,
}

/// A drag of the panel's top edge.
#[derive(Debug, Clone, Copy)]
pub(super) struct ValueResize {
    start_y: f32,
    start_height: f32,
    height: f32,
}

/// What the 显示为 menu lists (DBeaver's `ContentTypeSwitchAction.createMenu`).
pub(super) struct ValueViewAsModel {
    pub applicable: Vec<(ValueViewKind, ValueMatch)>,
    pub current: ValueViewKind,
    /// Whether the text editors' settings are shown (DBeaver's `contributeSettings`: the text
    /// panel editors; the image view has none).
    pub text_editor: bool,
    /// Whether 保存紧凑值 is offered (DBeaver's `supportMinify`: the JSON editor only).
    pub json: bool,
    pub wrap: bool,
    pub auto_format: bool,
    pub minify: bool,
}

/// The settings key of one column's remembered representation (DBeaver's `makeValueId`: the
/// data source, its table and the column). The unit separator cannot appear in an identifier, so
/// it keeps the four parts apart.
pub(super) fn value_view_key(
    connection_id: &str,
    database: &str,
    table: &str,
    column: &str,
) -> String {
    format!("{connection_id}\u{1f}{database}\u{1f}{table}\u{1f}{column}")
}

/// Whether the value is a JSON object or array.
fn value_is_json(value: &str) -> bool {
    let trimmed = value.trim_start();
    (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
}

/// DBeaver's `JSONFormattingStrategy`: the document pretty-printed; `None` when it does not parse.
fn pretty_json(text: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
}

/// DBeaver's `JSONPanelEditor.minify` (`GSON_UNFORMATTED`): the document compact; text that does
/// not parse is kept as it is.
fn minify_json(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| serde_json::to_string(&value).ok())
        .unwrap_or_else(|| text.to_string())
}

/// Bytes as their lowercase hex string, the grid's text form of a binary value.
fn hex_string(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let mut rendered = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(rendered, "{byte:02x}");
    }
    rendered
}

/// A hex dump (`offset  hex pairs  |ascii|`) of the first [`HEX_DUMP_LIMIT`] bytes, and whether
/// the dump was cut.
fn hex_dump(bytes: &[u8]) -> (String, bool) {
    use std::fmt::Write;

    let shown = &bytes[..bytes.len().min(HEX_DUMP_LIMIT)];
    let mut out = String::with_capacity(shown.len() * 4);
    for (offset, chunk) in shown.chunks(HEX_DUMP_WIDTH).enumerate() {
        let _ = write!(out, "{:08X}  ", offset * HEX_DUMP_WIDTH);
        for index in 0..HEX_DUMP_WIDTH {
            if index == 8 {
                out.push(' ');
            }
            match chunk.get(index) {
                Some(byte) => {
                    let _ = write!(out, "{byte:02X} ");
                }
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
    }
    (out, shown.len() < bytes.len())
}

/// DBeaver's `showLimitedContent`: cut the text to the first `max_bytes` (on a character
/// boundary), and say whether it was cut.
fn limit_text(text: String, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// The text a representation's editor starts with (DBeaver's `primeEditorValue` →
/// `showRegularContent` / `applyEditorStyle`): JSON pretty-printed when 自动格式化 is on, a
/// text editor cut at the text limit, the hex dump with a notice where it was cut.
fn view_text(
    content: &ValueContent,
    view: ValueViewKind,
    auto_format: bool,
    max_kb: u32,
) -> (String, bool) {
    match view {
        ValueViewKind::Image => (String::new(), false),
        ValueViewKind::Hex => {
            let (mut dump, cut) = hex_dump(content.bytes());
            if cut {
                dump.push_str(
                    &t!("grid.value.hex_truncated", kb = HEX_DUMP_LIMIT / 1024).to_string(),
                );
            }
            (dump, false)
        }
        ValueViewKind::Text => limit_text(content.edit_text(), max_kb as usize * 1000),
        ValueViewKind::Json => {
            let text = content.edit_text();
            let text = if auto_format {
                pretty_json(&text).unwrap_or(text)
            } else {
                text
            };
            limit_text(text, max_kb as usize * 1000)
        }
    }
}

/// Whether the representation's editor shows line numbers.
fn line_numbers_for(view: ValueViewKind) -> bool {
    view == ValueViewKind::Json
}

/// The image format and pixel size a byte string's header declares, for the formats gpui
/// decodes (`Image::to_image_data`); `None` for anything else.
fn image_header(bytes: &[u8]) -> Option<(ImageFormat, u32, u32)> {
    let guessed = image::guess_format(bytes).ok()?;
    let format = match guessed {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        image::ImageFormat::Tiff => ImageFormat::Tiff,
        image::ImageFormat::Ico => ImageFormat::Ico,
        _ => return None,
    };
    let decoder = image::ImageReader::with_format(Cursor::new(bytes), guessed)
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return None;
    }
    Some((format, width, height))
}

/// A row-action icon button: gpui-kit's ghost button holding a full-colour DBeaver icon, like
/// DBeaver's own toolbar buttons (`ValueViewerPanel` contributes the content actions).
fn value_image_button(
    id: &'static str,
    icon: &'static str,
    enabled: bool,
    tooltip: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .ghost()
        .tab_stop(false)
        .accessibility_label(tooltip.clone())
        .w(px(24.0))
        .h(px(22.0))
        .p_0()
        .rounded_sm()
        .tooltip_placement(Placement::Top)
        .when(enabled, |this| this.cursor_pointer().on_click(on_click))
        .when(!enabled, |this| this.disabled(true))
        .child(img(icon).w(px(16.0)).h(px(16.0)).flex_none())
        .tooltip(tooltip)
}

/// The on-screen size of an image preview inside a box: scaled down to fit when it is larger,
/// never enlarged past its pixel size, keeping the aspect ratio.
fn fit_image_size(
    image_width: u32,
    image_height: u32,
    available_width: f32,
    available_height: f32,
) -> (f32, f32) {
    if image_width == 0 || image_height == 0 || available_width <= 0.0 || available_height <= 0.0 {
        return (0.0, 0.0);
    }
    let scale = (available_width / image_width as f32)
        .min(available_height / image_height as f32)
        .min(1.0);
    (image_width as f32 * scale, image_height as f32 * scale)
}

/// A column name turned into the stem of a file name.
fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect();
    if stem.is_empty() {
        "value".to_string()
    } else {
        stem
    }
}

/// What `ensure_value_editor_view` has to do with the active editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorPlan {
    /// Apply the changed 自动换行 to the existing editor.
    Wrap,
    /// Format the JSON editor's current document in place (自动格式化 changed).
    FormatJson,
    /// Build the editor (first show, a new cell, or a new representation).
    Build,
}

impl GridView {
    /// The value viewer's settings as the panel reads them each frame: 自动应用值, 自动换行,
    /// 自动格式化, 保存紧凑值, the panel height and the text limit (KB).
    #[allow(clippy::type_complexity)]
    fn value_settings(&self, cx: &App) -> (bool, bool, bool, bool, f32, u32) {
        self.app
            .upgrade()
            .map(|app| {
                let app = app.read(cx);
                let (auto_apply, wrap, auto_format, minify) = app.value_viewer_settings();
                (
                    auto_apply,
                    wrap,
                    auto_format,
                    minify,
                    app.value_panel_height(),
                    app.value_max_text_kb(),
                )
            })
            .unwrap_or((
                true,
                false,
                false,
                false,
                dbear_config::DEFAULT_VALUE_PANEL_HEIGHT,
                dbear_config::DEFAULT_VALUE_MAX_TEXT_KB,
            ))
    }

    /// Whether the column at `col` has a JSON type (DBeaver's JSON content types come from the
    /// column: `PostgreContentJSON` and the like).
    fn value_column_is_json(&self, col: usize) -> bool {
        self.state
            .columns
            .get(col)
            .is_some_and(|column| column.data_type.to_ascii_lowercase().contains("json"))
    }

    /// The cell's value as the viewer shows it: a staged edit or insert value (or a new row's
    /// default), else the loaded `CellValue`, with binary values kept as bytes.
    fn cell_content(&self, row: usize, col: usize) -> ValueContent {
        if let Some((vindex, _)) = self.virtual_column_at(col) {
            return match self.evaluate_virtual_cell_at_row(row, vindex) {
                CellValue::Null => ValueContent::Null,
                CellValue::Bytes(bytes) => ValueContent::Bytes(bytes),
                value => ValueContent::Text(value.as_display()),
            };
        }
        if col >= self.state.visible_columns {
            return ValueContent::Null;
        }
        if let Some(staged) = self.staged_value(row, col) {
            return staged
                .clone()
                .map_or(ValueContent::Null, ValueContent::Text);
        }
        match self.row_at(row) {
            Some(GridRow::Data(data)) => {
                match self
                    .state
                    .rows
                    .get(data)
                    .and_then(|values| values.get(self.state.source_col(col)))
                {
                    Some(CellValue::Null) | None => ValueContent::Null,
                    Some(CellValue::Bytes(bytes)) => ValueContent::Bytes(bytes.clone()),
                    Some(cell) => ValueContent::Text(cell.as_edit_string()),
                }
            }
            Some(GridRow::Insert(_)) => ValueContent::Text(self.new_row_prefill(col)),
            Some(GridRow::ComplexChild { data, path }) => self
                .complex_child_cell(data, col, &path)
                .and_then(|child| child.copy)
                .map_or(ValueContent::Null, ValueContent::Text),
            None => ValueContent::Null,
        }
    }

    /// Whether the cell's value is still `loaded`, compared without copying the value (the check
    /// runs every frame the panel is open).
    fn cell_content_matches(&self, row: usize, col: usize, loaded: &ValueContent) -> bool {
        if let Some((vindex, _)) = self.virtual_column_at(col) {
            let value = self.evaluate_virtual_cell_at_row(row, vindex);
            return match (&value, loaded) {
                (CellValue::Null, ValueContent::Null) => true,
                (CellValue::Bytes(bytes), ValueContent::Bytes(loaded)) => bytes == loaded,
                (CellValue::Null, _) | (CellValue::Bytes(_), _) => false,
                (_, ValueContent::Text(text)) => value.as_display() == *text,
                _ => false,
            };
        }
        if col >= self.state.visible_columns {
            return matches!(loaded, ValueContent::Null);
        }
        if let Some(staged) = self.staged_value(row, col) {
            return match staged {
                None => matches!(loaded, ValueContent::Null),
                Some(text) => matches!(loaded, ValueContent::Text(loaded) if loaded == text),
            };
        }
        match self.row_at(row) {
            Some(GridRow::Data(data)) => {
                match self
                    .state
                    .rows
                    .get(data)
                    .and_then(|values| values.get(self.state.source_col(col)))
                {
                    Some(CellValue::Null) | None => matches!(loaded, ValueContent::Null),
                    Some(CellValue::Bytes(bytes)) => {
                        matches!(loaded, ValueContent::Bytes(loaded) if loaded == bytes)
                    }
                    Some(CellValue::Text(text)) => {
                        matches!(loaded, ValueContent::Text(loaded) if loaded == text)
                    }
                    Some(cell) => {
                        matches!(loaded, ValueContent::Text(text) if *text == cell.as_edit_string())
                    }
                }
            }
            Some(GridRow::Insert(_)) => {
                matches!(loaded, ValueContent::Text(text) if *text == self.new_row_prefill(col))
            }
            Some(GridRow::ComplexChild { data, path }) => {
                match self
                    .complex_child_cell(data, col, &path)
                    .and_then(|child| child.copy)
                {
                    Some(child) => matches!(loaded, ValueContent::Text(text) if *text == child),
                    None => matches!(loaded, ValueContent::Null),
                }
            }
            None => matches!(loaded, ValueContent::Null),
        }
    }

    /// Whether the viewer may write the cell (DBeaver's `valueController.isReadOnly`): the grid
    /// is editable, the column is not generated, and the row is neither staged for deletion nor
    /// an expanded complex child row.
    fn value_cell_editable(&self, row: usize, col: usize) -> bool {
        if !self.state.editable {
            return false;
        }
        if self
            .state
            .columns
            .get(col)
            .is_none_or(|column| column.generated)
        {
            return false;
        }
        match self.row_at(row) {
            Some(GridRow::Data(data)) => !self.state.deletes.contains(&data),
            Some(GridRow::Insert(_)) => true,
            Some(GridRow::ComplexChild { .. }) | None => false,
        }
    }

    /// Ctrl+Alt+F2 / the footer button (DBeaver's `togglePanel value-view`): show the panel, or
    /// hide it (after writing an edit not applied yet).
    pub(super) fn toggle_value_panel(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.value_editor.is_some() {
            self.save_value_editor(window, cx);
            return;
        }
        self.show_value_panel(false, cx);
    }

    /// F2 / 编辑值 / the footer's 编辑单元格 (DBeaver's Edit command): show the panel and put the
    /// keyboard in its editor, ready to type; with the panel already showing, just focus it
    /// (DBeaver's `showValueEditor`).
    pub(super) fn open_value_editor(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.show_value_panel(true, cx)
            && let Some(editor) = self.value_editor.as_mut()
        {
            editor.focus_pending = true;
            cx.notify();
        }
    }

    /// Show the panel, taking the band below the rows from the Calc and grouping panels.
    /// Returns whether it was opened (it was closed before).
    fn show_value_panel(&mut self, focus: bool, cx: &mut Context<'_, Self>) -> bool {
        if self.value_editor.is_some() {
            return false;
        }
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        self.close_calc_panel();
        self.close_grouping_panel();
        self.value_editor = Some(ValueEditor {
            focus_pending: focus,
            ..Default::default()
        });
        self.value_apply_undo = None;
        cx.notify();
        true
    }

    /// Hide the panel after writing an edit not applied yet (自动应用值 off), and hand the
    /// keyboard back to the grid.
    pub(super) fn save_value_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.value_editor.is_none() {
            return;
        }
        self.apply_value_editor(cx);
        self.value_editor = None;
        self.value_apply_undo = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The page behind the panel is about to be replaced: the panel stays, but its cell address
    /// no longer describes a record, so it shows the empty state until the cursor is followed
    /// again.
    pub(super) fn detach_value_editor(&mut self) {
        self.value_apply_undo = None;
        if let Some(editor) = self.value_editor.as_mut() {
            editor.cell = None;
            editor.editors = empty_editors();
            editor.focus_pending = false;
        }
    }

    /// The shown cell, if any.
    fn value_cell(&self) -> Option<&ValueCell> {
        self.value_editor
            .as_ref()
            .and_then(|editor| editor.cell.as_ref())
    }

    /// Write the viewer's current text into its cell when it differs from what was applied
    /// (DBeaver's `saveValue`); with 自动应用值 on every change was already written.
    fn apply_value_editor(&mut self, cx: &mut Context<'_, Self>) {
        let pending = self
            .value_editor
            .as_ref()
            .and_then(|editor| {
                editor
                    .cell
                    .as_ref()
                    .filter(|cell| cell.dirty)
                    .and_then(|cell| cell.entity(editor))
            })
            .map(|entity| entity.read(cx).live_text(cx));
        if let Some(text) = pending {
            self.stage_value_editor_text(&text, cx);
        }
    }

    /// The editor's text changed (DBeaver's `ControlModifyListener`): the header's 长度 label
    /// follows it, and with 自动应用值 on it is written to the cell at once.
    fn value_editor_changed(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let auto_apply = self.value_settings(cx).0;
        let dirty = {
            let Some(cell) = self
                .value_editor
                .as_mut()
                .and_then(|editor| editor.cell.as_mut())
            else {
                return;
            };
            cell.live_length = text.chars().count();
            cell.dirty = !auto_apply && text != cell.text;
            cell.dirty
        };
        if auto_apply {
            self.stage_value_editor_text(text, cx);
            // The stage can bail out (an emptied field over a NULL): the length label still
            // needs its repaint.
            cx.notify();
        } else if dirty {
            cx.notify();
        }
    }

    /// Stage the viewer's text into its cell through the grid's own edit map and undo stack, the
    /// way an inline edit commits (DBeaver's `previewController.updateValue`). A JSON value is
    /// written compact when 保存紧凑值 is on (`JSONPanelEditor.minify`). Consecutive writes to one
    /// cell while it is shown are one undo step.
    fn stage_value_editor_text(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let minify = self.value_settings(cx).3;
        let Some((row, col, view)) = self
            .value_cell()
            .filter(|cell| cell.text_editable() && !cell.limited)
            .map(|cell| (cell.row, cell.col, cell.view))
        else {
            return;
        };
        // An emptied field over a NULL leaves the cell as it is (the inline editor's rule).
        if text.is_empty() && self.cell_edit_value(row, col).is_none() {
            return;
        }
        let staged = if view == ValueViewKind::Json && minify {
            minify_json(text)
        } else {
            text.to_string()
        };
        match self.row_at(row) {
            Some(GridRow::Data(data)) => {
                let key = (data, col);
                // The viewer's previous write to this cell is the top undo entry: fold this one
                // into it, so undo takes the whole visit back to the value the cell started with.
                let popped = (self.value_apply_undo == Some(key)
                    && self
                        .state
                        .undo
                        .last()
                        .is_some_and(|last| last.len() == 1 && last[0].0 == key))
                .then(|| self.state.undo.pop())
                .flatten();
                let mut action = Vec::new();
                self.stage_cell_value(row, col, Some(staged.clone()), &mut action);
                if !action.is_empty() {
                    if let Some(original) = popped.as_ref().and_then(|previous| previous.first())
                        && let Some(entry) = action.first_mut()
                    {
                        entry.1 = original.1.clone();
                    }
                    self.push_edit_action(action);
                    self.value_apply_undo = Some(key);
                } else if let Some(previous) = popped {
                    // Nothing changed after all: the history stands as it was.
                    self.state.undo.push(previous);
                }
            }
            Some(GridRow::Insert(index)) => {
                self.stage_insert_text(index, col, &staged);
            }
            Some(GridRow::ComplexChild { .. }) | None => {}
        }
        // The cell now holds this text: a later frame must not take it for an outside change.
        if let Some(cell) = self
            .value_editor
            .as_mut()
            .and_then(|editor| editor.cell.as_mut())
        {
            cell.text = text.to_string();
            cell.dirty = false;
            cell.loaded = ValueContent::Text(staged);
        }
        cx.notify();
    }

    /// The 显示为 menu's pick (DBeaver's `setCurrentStreamManager`): show the cell in `view` and
    /// remember it for the column.
    pub(super) fn set_value_view(&mut self, view: ValueViewKind, cx: &mut Context<'_, Self>) {
        let (key, column) = {
            let Some(cell) = self
                .value_editor
                .as_mut()
                .and_then(|editor| editor.cell.as_mut())
            else {
                return;
            };
            if cell.view == view {
                return;
            }
            cell.view = view;
            (cell.key.clone(), cell.column.clone())
        };
        if let Some(key) = key {
            if let Some(app) = self.app.upgrade() {
                app.update(cx, |app, cx| {
                    app.set_value_view_for(key, Some(view.id()), cx)
                });
            }
        } else {
            self.value_views_local.insert(column, view);
        }
        if let Some(editor) = self.value_editor.as_mut() {
            editor.focus_pending = true;
        }
        cx.notify();
    }

    /// 保存: write the viewer's text into the cell now (DBeaver's `resultset.cell.save`).
    pub(super) fn value_panel_save(&mut self, cx: &mut Context<'_, Self>) {
        self.apply_value_editor(cx);
        cx.notify();
    }

    /// 设置为 NULL: stage SQL `NULL` into the cell (the value dialog's `makeNullValue`) and show
    /// the cleared value.
    pub(super) fn set_value_null(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let Some((row, col)) = self
            .value_cell()
            .filter(|cell| cell.editable)
            .map(|cell| (cell.row, cell.col))
        else {
            return;
        };
        self.set_cells_null(vec![(row, col)], cx);
        self.value_apply_undo = None;
        self.reload_value_cell(row, col, window, cx);
    }

    /// Re-read `(row, col)` into the panel.
    fn reload_value_cell(
        &mut self,
        row: usize,
        col: usize,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.value_apply_undo = None;
        let content = self.cell_content(row, col);
        let editable = self.value_cell_editable(row, col);
        self.prime_value_cell(row, col, content, editable, window, cx);
    }

    /// Follow the cursor (DBeaver's `refreshValue`): load the focused cell, or re-load the shown
    /// one when its value changed elsewhere. Returns whether the panel is open.
    fn sync_value_panel(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> bool {
        if self.value_editor.is_none() {
            return false;
        }
        let rows = self.display_row_count();
        let cols = self.state.visible_columns;
        let cursor = self
            .selection_cursor_logical()
            .filter(|&(row, col)| row < rows && col < cols);
        let Some((row, col)) = cursor else {
            self.detach_value_editor();
            return true;
        };
        let Some((shown_row, shown_col, editable)) = self
            .value_cell()
            .map(|cell| (cell.row, cell.col, cell.editable))
        else {
            self.value_apply_undo = None;
            self.reload_value_cell(row, col, window, cx);
            return true;
        };
        if (shown_row, shown_col) != (row, col) {
            // A text not applied yet (自动应用值 off) goes into the cell it was typed for.
            self.apply_value_editor(cx);
            self.value_apply_undo = None;
            self.reload_value_cell(row, col, window, cx);
            return true;
        }
        // Changed elsewhere (undo, an inline edit, a reload), or its writability changed.
        let stale = editable != self.value_cell_editable(row, col)
            || self
                .value_cell()
                .is_none_or(|cell| !self.cell_content_matches(row, col, &cell.loaded));
        if stale {
            self.reload_value_cell(row, col, window, cx);
        }
        true
    }

    /// Show `(row, col)`'s `content` in the panel (DBeaver's `primeEditorValue`): pick the
    /// representation, cut a value past the text limit, and drop the previous cell's editors.
    fn prime_value_cell(
        &mut self,
        row: usize,
        col: usize,
        content: ValueContent,
        editable: bool,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (_auto_apply, wrap, auto_format, _minify, _height, max_kb) = self.value_settings(cx);
        let column = self
            .state
            .columns
            .get(col)
            .map(|column| column.name.clone())
            .unwrap_or_default();
        let key =
            (!self.state.connection_id.is_empty() && !self.state.table.is_empty()).then(|| {
                value_view_key(
                    &self.state.connection_id,
                    &self.state.database,
                    &self.state.table,
                    &column,
                )
            });
        let remembered = key
            .as_deref()
            .and_then(|key| {
                self.app
                    .upgrade()
                    .and_then(|app| app.read(cx).value_view_for(key))
                    .and_then(ValueViewKind::from_id)
            })
            .or_else(|| self.value_views_local.get(&column).copied());
        let applicable = applicable_views(&content, self.value_column_is_json(col));
        // The same cell keeps its representation; another one takes the column's remembered
        // choice; either falls back to the best match.
        let shown = self
            .value_cell()
            .filter(|cell| cell.row == row && cell.col == col)
            .map(|cell| cell.view);
        let view = shown
            .or(remembered)
            .and_then(|view| detect_view(&applicable, Some(view)))
            .or_else(|| detect_view(&applicable, None));
        let Some(view) = view else {
            self.detach_value_editor();
            return;
        };
        // While the keyboard sits in the panel, a re-loaded editor must take it back.
        let keyboard_in_panel = !self.focus.is_focused(window);
        let image = content.image();
        let (text, limited) = view_text(&content, view, auto_format, max_kb);
        let live_length = text.chars().count();
        if let Some(editor) = self.value_editor.as_mut() {
            editor.cell = Some(ValueCell {
                row,
                col,
                column,
                key,
                editable,
                loaded: content,
                view,
                image,
                limited,
                text,
                dirty: false,
                live_length,
                wrap,
                auto_format,
            });
            editor.editors = empty_editors();
            editor.focus_pending = editor.focus_pending || keyboard_in_panel;
        }
        cx.notify();
    }

    /// Make sure the active representation has its editor, built with the current text and
    /// settings, and keep 自动换行 / 自动格式化 in step with the settings.
    fn ensure_value_editor_view(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let (auto_apply, wrap, auto_format, _minify, _height, max_kb) = self.value_settings(cx);
        let plan = {
            let Some(editor) = self.value_editor.as_mut() else {
                return;
            };
            let Some(cell) = editor.cell.as_mut() else {
                return;
            };
            if !cell.view.has_editor() {
                return;
            }
            if editor.editors[cell.view.index()].is_none() {
                EditorPlan::Build
            } else if cell.wrap != wrap {
                cell.wrap = wrap;
                EditorPlan::Wrap
            } else if cell.view == ValueViewKind::Json && cell.auto_format != auto_format {
                cell.auto_format = auto_format;
                EditorPlan::FormatJson
            } else {
                return;
            }
        };
        match plan {
            EditorPlan::Wrap => {
                let entity = self
                    .value_editor
                    .as_ref()
                    .and_then(|editor| editor.cell.as_ref().and_then(|cell| cell.entity(editor)));
                let view = self
                    .value_cell()
                    .map_or(ValueViewKind::Text, |cell| cell.view);
                if let Some(entity) = entity {
                    entity.update(cx, |editor, cx| {
                        editor.set_display_options(
                            VALUE_EDITOR_FONT.0.into(),
                            VALUE_EDITOR_FONT.1,
                            line_numbers_for(view),
                            wrap,
                            window,
                            cx,
                        )
                    });
                }
            }
            EditorPlan::FormatJson => {
                // DBeaver's `applyEditorStyle`: toggling 自动格式化 formats the editor's current
                // document in place; a modification is applied under 自动应用值 like any edit.
                let Some(entity) = self
                    .value_editor
                    .as_ref()
                    .and_then(|editor| editor.cell.as_ref().and_then(|cell| cell.entity(editor)))
                else {
                    return;
                };
                let live = entity.read(cx).live_text(cx);
                let formatted = if auto_format {
                    pretty_json(&live).unwrap_or(live)
                } else {
                    live
                };
                let (formatted, limited) = limit_text(formatted, max_kb as usize * 1000);
                let dirty = {
                    let Some(cell) = self
                        .value_editor
                        .as_mut()
                        .and_then(|editor| editor.cell.as_mut())
                    else {
                        return;
                    };
                    cell.limited = limited;
                    cell.live_length = formatted.chars().count();
                    cell.text = formatted.clone();
                    if auto_apply {
                        false
                    } else {
                        formatted != cell.loaded.edit_text()
                    }
                };
                entity.update(cx, |editor, cx| editor.set_text(formatted.clone(), cx));
                if auto_apply {
                    self.stage_value_editor_text(&formatted, cx);
                } else if let Some(cell) = self
                    .value_editor
                    .as_mut()
                    .and_then(|editor| editor.cell.as_mut())
                {
                    cell.dirty = dirty;
                    cx.notify();
                }
            }
            EditorPlan::Build => {
                let (view, readonly, text, keyboard_in_panel) = {
                    let Some(editor) = self.value_editor.as_mut() else {
                        return;
                    };
                    let Some(cell) = editor.cell.as_mut() else {
                        return;
                    };
                    let (text, limited) = view_text(&cell.loaded, cell.view, auto_format, max_kb);
                    cell.limited = limited;
                    cell.text = text.clone();
                    cell.live_length = text.chars().count();
                    cell.auto_format = auto_format;
                    cell.wrap = wrap;
                    let keyboard_in_panel = !self.focus.is_focused(window);
                    (
                        cell.view,
                        !cell.text_editable() || cell.limited,
                        text,
                        keyboard_in_panel,
                    )
                };
                let weak = self.self_weak.clone();
                let line_number = line_numbers_for(view);
                let language = match view {
                    ValueViewKind::Json => "json",
                    _ => "text",
                };
                let entity = cx.new(|cx| {
                    ui::SqlEditor::new(cx)
                        .options(ui::SqlEditorOptions {
                            language: language.into(),
                            line_number,
                            readonly,
                            ..Default::default()
                        })
                        .word_wrap(wrap)
                        .on_change(Rc::new(move |text, cx| {
                            let _ = weak.update(cx, |grid, cx| grid.value_editor_changed(text, cx));
                        }))
                });
                entity.update(cx, |editor, cx| editor.set_text(text, cx));
                if keyboard_in_panel {
                    entity.update(cx, |editor, cx| editor.focus_when_ready(window, cx));
                }
                if let Some(editor) = self.value_editor.as_mut()
                    && let Some(cell) = editor.cell.as_ref()
                {
                    editor.editors[cell.view.index()] = Some(entity);
                    // A re-built editor under the keyboard takes the focus back.
                    if keyboard_in_panel {
                        editor.focus_pending = true;
                    }
                }
            }
        }
    }

    /// Open the 显示为 menu under its button (DBeaver's `ContentTypeSwitchAction`).
    pub(super) fn open_value_view_as_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_value_menu(
            ContextTarget::GridValueViewAs {
                grid_id: self.state.id,
            },
            false,
            window,
            cx,
        );
    }

    /// Open the 保存 menu under its button (DBeaver's `SaveValueAction`).
    pub(super) fn open_value_save_menu(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_value_menu(
            ContextTarget::GridValueSave {
                grid_id: self.state.id,
            },
            true,
            window,
            cx,
        );
    }

    fn open_value_menu(
        &mut self,
        target: ContextTarget,
        save: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        window.focus(&self.focus, cx);
        let position = {
            let anchors = self.value_menu_anchors.borrow();
            if save { anchors.save } else { anchors.view_as }
        };
        let Some(app) = self.app.upgrade() else {
            return;
        };
        app.update(cx, |app, cx| {
            app.context_menu = Some(ContextMenu { target, position });
            cx.notify();
        });
    }

    /// What the 显示为 menu lists, for `AppView` to build it. The editor settings come from the
    /// caller because the menu is built while `AppView` renders (its own entity cannot be read
    /// back then).
    pub(super) fn value_view_as_model(
        &self,
        wrap: bool,
        auto_format: bool,
        minify: bool,
    ) -> Option<ValueViewAsModel> {
        let cell = self.value_cell()?;
        Some(ValueViewAsModel {
            applicable: applicable_views(&cell.loaded, self.value_column_is_json(cell.col)),
            current: cell.view,
            text_editor: cell.view.editable(),
            json: cell.view == ValueViewKind::Json,
            wrap,
            auto_format,
            minify,
        })
    }

    /// 保存到文件 (DBeaver's `ContentValueManager.saveToFile`): write the cell's value to the
    /// file the user picks — text as UTF-8, binary as its bytes.
    pub(super) fn value_save_to_file(&mut self, cx: &mut Context<'_, Self>) {
        let Some((column, bytes, extension)) = self.value_cell().and_then(|cell| {
            let extension = match (&cell.loaded, cell.view) {
                (ValueContent::Null, _) => return None,
                (_, ValueViewKind::Json) => "json",
                (ValueContent::Text(_), _) => "txt",
                (ValueContent::Bytes(_), _) => "bin",
            };
            let bytes = match &cell.loaded {
                ValueContent::Text(text) => text.as_bytes().to_vec(),
                ValueContent::Bytes(bytes) => bytes.clone(),
                ValueContent::Null => unreachable!("handled above"),
            };
            Some((cell.column.clone(), bytes, extension))
        }) else {
            return;
        };
        let file_name = format!("{}.{extension}", file_stem(&column));
        let title = t!("grid.value.save_to_file").to_string();
        let default_dir = super::export::default_export_dir();
        cx.spawn(async move |this, cx| {
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title(title)
                .set_file_name(file_name);
            if !default_dir.is_empty() {
                dialog = dialog.set_directory(&default_dir);
            }
            let Some(handle) = dialog.save_file().await else {
                return;
            };
            let path = handle.path().to_path_buf();
            let shown = path.to_string_lossy().into_owned();
            let written = cx
                .background_executor()
                .spawn(async move { std::fs::write(&path, bytes) })
                .await;
            let _ = this.update(cx, |this, cx| match written {
                Ok(()) => this.show_toast(
                    ToastKind::Success,
                    t!("grid.value.saved_toast", path = shown).to_string(),
                    cx,
                ),
                Err(error) => this.show_toast(
                    ToastKind::Error,
                    t!("grid.value.save_failed", error = error.to_string()).to_string(),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// 在外部编辑器中打开 (DBeaver's "Open in external editor"): copy the value into a
    /// temporary file and open that with the system's default editor.
    pub(super) fn value_open_external(&mut self, cx: &mut Context<'_, Self>) {
        let Some((column, bytes, view)) = self.value_cell().and_then(|cell| match &cell.loaded {
            ValueContent::Null => None,
            ValueContent::Text(text) => {
                Some((cell.column.clone(), text.as_bytes().to_vec(), cell.view))
            }
            ValueContent::Bytes(bytes) => Some((
                cell.column.clone(),
                hex_string(bytes).into_bytes(),
                cell.view,
            )),
        }) else {
            return;
        };
        let extension = match view {
            ValueViewKind::Json => "json",
            _ => "txt",
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "dbear-value-{}-{stamp}.{extension}",
            file_stem(&column)
        ));
        if std::fs::write(&path, bytes).is_ok() {
            cx.open_url(path.to_string_lossy().as_ref());
        }
    }

    /// The file types 从文件加载 offers first: the text formats a text column can hold.
    const VALUE_LOAD_EXTENSIONS: &[&str] = &[
        "txt", "json", "xml", "csv", "sql", "log", "md", "html", "yml", "yaml",
    ];

    /// 从文件加载 (DBeaver's `ContentValueManager.loadFromFile`): replace the cell's value with
    /// a file's content, as text (a binary write path the grid does not have).
    pub(super) fn value_load_from_file(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.value_cell().is_some_and(|cell| cell.text_editable()) {
            return;
        }
        let title = t!("grid.value.load_from_file").to_string();
        cx.spawn_in(window, async move |this, cx| {
            let dialog =
                super::file_dialog::open_dialog(title, "Text", Self::VALUE_LOAD_EXTENSIONS);
            let Some(handle) = dialog.pick_file().await else {
                return;
            };
            let path = handle.path().to_path_buf();
            let read = cx
                .background_executor()
                .spawn(async move { std::fs::read(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match read {
                Ok(bytes) => this.value_file_loaded(bytes, window, cx),
                Err(error) => this.show_toast(
                    ToastKind::Error,
                    t!("grid.value.load_failed", error = error.to_string()).to_string(),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// A file picked by 从文件加载 was read: stage its content and show it in the panel.
    fn value_file_loaded(&mut self, bytes: Vec<u8>, window: &Window, cx: &mut Context<'_, Self>) {
        let Some((row, col)) = self
            .value_cell()
            .filter(|cell| cell.text_editable())
            .map(|cell| (cell.row, cell.col))
        else {
            return;
        };
        self.stage_value_editor_text(&String::from_utf8_lossy(&bytes), cx);
        self.reload_value_cell(row, col, window, cx);
        self.show_toast(
            ToastKind::Success,
            t!("grid.value.loaded_toast").to_string(),
            cx,
        );
    }

    /// The panel's top edge was pressed: drag its height from here.
    pub(super) fn value_resize_start(&mut self, y: f32, cx: &mut Context<'_, Self>) {
        let height = self.value_settings(cx).4;
        self.value_resize = Some(ValueResize {
            start_y: y,
            start_height: height,
            height,
        });
        cx.notify();
    }

    /// The pointer moved while the panel's top edge is held.
    pub(super) fn value_resize_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<'_, Self>) {
        let Some(resize) = self.value_resize.as_mut() else {
            return;
        };
        if event.pressed_button.is_none() {
            self.value_resize = None;
            cx.notify();
            return;
        }
        let (min, max) = dbear_config::VALUE_PANEL_HEIGHT_RANGE;
        let height =
            (resize.start_height + (resize.start_y - f32::from(event.position.y))).clamp(min, max);
        if resize.height != height {
            resize.height = height;
            cx.notify();
        }
    }

    /// The panel's top edge was released: remember the height.
    pub(super) fn value_resize_end(&mut self, cx: &mut Context<'_, Self>) {
        let Some(resize) = self.value_resize.take() else {
            return;
        };
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| app.set_value_panel_height(resize.height, cx));
        }
        cx.notify();
    }

    /// The drag handle along the panel's top edge (DBeaver's panel sash).
    fn value_resize_handle(&self, cx: &mut Context<'_, Self>) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id("grid-value-resize")
            .flex()
            .flex_none()
            .w_full()
            .h(px(VALUE_PANEL_RESIZE_STRIP))
            .cursor_row_resize()
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.value_resize_start(f32::from(event.position.y), cx);
                    cx.stop_propagation();
                }),
            )
    }

    /// A small labelled toolbar button of the panel header: an icon, a text label and, with
    /// `chevron`, the drop-down arrow (DBeaver's `ContentTypeSwitchAction` / `SaveValueAction`).
    fn value_tool_label_button(
        &self,
        id: &'static str,
        icon: Option<&'static str>,
        label: String,
        color: u32,
        chevron: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(20.0))
            .px_1p5()
            .flex_none()
            .rounded_sm()
            .text_size(px(11.0))
            .text_color(rgb(color))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(on_click)
            .when_some(icon, |button, icon| {
                // DBeaver's toolbar icons carry their own fills; `img` keeps them full colour.
                button.child(img(icon).w(px(16.0)).h(px(16.0)).flex_none())
            })
            .child(div().flex_none().whitespace_nowrap().child(label))
            .when(chevron, |button| {
                button.child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .w(px(10.0))
                        .h(px(10.0))
                        .flex_none()
                        .text_color(rgb(theme.text_muted)),
                )
            })
    }

    /// The panel's header: the title, the shown column, the 显示为 menu, the content actions and
    /// 保存 / 关闭. Without a cell (the panel's empty state) only the title and 关闭 show.
    fn value_panel_header(
        &self,
        cell: Option<&ValueCell>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let close = |cx: &mut Context<'_, Self>| {
            self.grid_icon_button(
                "grid-value-close",
                "icons/cross.svg",
                theme.text_muted,
                true,
                t!("common.close").to_string(),
                None,
                cx.listener(|this, _event, window, cx| this.save_value_editor(window, cx)),
            )
        };
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .h(px(VALUE_PANEL_HEADER_HEIGHT))
            .px_2()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                svg()
                    .path("icons/panel_value.svg")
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
                    .child(t!("grid.value.title").to_string()),
            );
        let Some(cell) = cell else {
            return header
                .child(div().flex_1())
                .child(close(cx))
                .into_any_element();
        };
        let anchors = self.value_menu_anchors.clone();
        let save_anchors = anchors.clone();
        let non_null = !matches!(cell.loaded, ValueContent::Null);
        header = header
            .child(
                div()
                    .flex_none()
                    .max_w(px(240.0))
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(cell.column.clone()),
            )
            // DBeaver's value dialog states the value's length (`Length: {0}`).
            .when(cell.view.has_editor(), |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.value.length", length = cell.live_length).to_string()),
                )
            })
            .child(div().flex_1())
            // 显示为 (DBeaver's `ContentTypeSwitchAction`): the current representation's label,
            // with its menu under the button.
            .child(
                div()
                    .flex()
                    .flex_none()
                    .on_children_prepainted(move |bounds, _window, _cx| {
                        if let Some(first) = bounds.first() {
                            anchors.borrow_mut().view_as = Point::new(first.left(), first.bottom());
                        }
                    })
                    .child(self.value_tool_label_button(
                        "grid-value-view-as",
                        Some("icons/pages.svg"),
                        t!(cell.view.label_key()).to_string(),
                        theme.text,
                        true,
                        cx.listener(|this, _event, window, cx| {
                            this.open_value_view_as_menu(window, cx)
                        }),
                    )),
            )
            // DBeaver's content actions (`ContentValueManager.contributeContentActions`).
            .child(value_image_button(
                "grid-value-save-to-file",
                "icons/save_as.svg",
                non_null,
                t!("grid.value.save_to_file").to_string(),
                cx.listener(|this, _event, _window, cx| this.value_save_to_file(cx)),
            ))
            .child(value_image_button(
                "grid-value-open-external",
                "icons/file.svg",
                non_null && cell.view.has_editor(),
                t!("grid.value.open_external").to_string(),
                cx.listener(|this, _event, _window, cx| this.value_open_external(cx)),
            ))
            .child(value_image_button(
                "grid-value-load-from-file",
                "icons/load.svg",
                cell.text_editable(),
                t!("grid.value.load_from_file").to_string(),
                cx.listener(|this, _event, window, cx| this.value_load_from_file(window, cx)),
            ));
        if cell.editable {
            // The value dialog's 设置为 NULL, then DBeaver's 保存 (SaveValueAction): the button
            // saves, the arrow opens its menu (自动应用值).
            header = header
                .child(ui::toolbar_separator(theme))
                .child(value_image_button(
                    "grid-value-set-null",
                    "icons/checked_null.svg",
                    non_null,
                    t!("grid.set_null").to_string(),
                    cx.listener(|this, _event, window, cx| this.set_value_null(window, cx)),
                ));
        }
        if cell.text_editable() {
            header = header
                .child(self.value_tool_label_button(
                    "grid-value-save",
                    Some("icons/save.svg"),
                    t!("grid.value.save").to_string(),
                    if cell.dirty { theme.brand } else { theme.text },
                    false,
                    cx.listener(|this, _event, _window, cx| this.value_panel_save(cx)),
                ))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .on_children_prepainted(move |bounds, _window, _cx| {
                            if let Some(first) = bounds.first() {
                                save_anchors.borrow_mut().save =
                                    Point::new(first.left(), first.bottom());
                            }
                        })
                        .child(
                            div()
                                .id("grid-value-save-menu")
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(14.0))
                                .h(px(20.0))
                                .flex_none()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                .on_click(cx.listener(|this, _event, window, cx| {
                                    this.open_value_save_menu(window, cx)
                                }))
                                .child(
                                    svg()
                                        .path("icons/chevron-down.svg")
                                        .w(px(10.0))
                                        .h(px(10.0))
                                        .flex_none()
                                        .text_color(rgb(theme.text_muted)),
                                ),
                        ),
                );
        }
        header.child(close(cx)).into_any_element()
    }

    /// The panel's frame: its top-edge drag handle and the keys it captures before the editor
    /// (DBeaver's `handleTraverseEvent`: Tab returns to the grid).
    fn value_panel_root(&self, height: f32, cx: &mut Context<'_, Self>) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id("grid-value-editor")
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .h(px(height))
            .border_t_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            // Esc hides the panel (after writing the pending edit), Ctrl/⌘+Enter saves and Tab
            // hands the keyboard back to the grid; captured before the editor sees them.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                let secondary = keystroke.modifiers.control || keystroke.modifiers.platform;
                if keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.save_value_editor(window, cx);
                } else if keystroke.key == "enter" && secondary {
                    cx.stop_propagation();
                    this.value_panel_save(cx);
                } else if keystroke.key == "tab" {
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                }
            }))
            .child(self.value_resize_handle(cx))
    }

    /// The band under the rows, when the panel is open.
    pub(super) fn render_value_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.sync_value_panel(window, cx) {
            return None;
        }
        let theme = self.theme;
        let settings = self.value_settings(cx);
        let height = self
            .value_resize
            .as_ref()
            .map_or(settings.4, |resize| resize.height);
        self.ensure_value_editor_view(window, cx);

        // Put the keyboard into the editor on the frame it exists (DBeaver's `activatePanel` →
        // `setFocus`); the 图像 view has no editor to focus.
        if let Some(editor) = self.value_editor.as_mut()
            && editor.focus_pending
        {
            match editor
                .cell
                .as_ref()
                .and_then(|cell| cell.entity(editor))
                .as_ref()
            {
                Some(entity) => {
                    if entity.update(cx, |editor, cx| editor.focus(window, cx)) {
                        editor.focus_pending = false;
                    } else {
                        cx.notify();
                    }
                }
                None => editor.focus_pending = false,
            }
        }

        let Some(cell) = self.value_cell() else {
            // The empty state (DBeaver's paint listener): "选择一个单元格以查看/编辑值" and the
            // hint how to hide the panel.
            let os = cx.platform_info().os;
            let hide = self
                .app
                .upgrade()
                .and_then(|app| app.read(cx).command_shortcut_label("grid.value_panel", os))
                .unwrap_or_else(|| "Ctrl+Alt+F2".to_string());
            let empty = self
                .value_panel_root(height, cx)
                .child(self.value_panel_header(None, cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.value.select_cell").to_string())
                        .child(t!("grid.value.hide_hint", key = hide).to_string()),
                );
            return Some(empty.into_any_element());
        };
        let header = self.value_panel_header(Some(cell), cx);
        // The editor (or image) and the shown state, read before the tree is built.
        let (view, limited, image, entity) = {
            let editor = self.value_editor.as_ref()?;
            (
                cell.view,
                cell.limited,
                cell.image.clone(),
                cell.entity(editor),
            )
        };

        let mut body = div().flex().flex_col().flex_1().min_h(px(0.0)).w_full();
        if limited {
            // DBeaver's message bar above a limited content.
            body = body.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(20.0))
                    .px_2()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.value.limited", kb = settings.5).to_string()),
            );
        }
        let body = match view {
            ValueViewKind::Image => {
                let (image_width, image_height) = image
                    .as_ref()
                    .map_or((0, 0), |image| (image.width, image.height));
                // Size the preview inside the panel body (the grid's width gives the available
                // width; the body is the panel less its header, resize strip, size label, padding
                // and the limited-content bar).
                let available_width =
                    (f32::from(self.grid_pane_bounds.borrow().size.width) - 16.0).max(1.0);
                let chrome = VALUE_PANEL_HEADER_HEIGHT
                    + VALUE_PANEL_RESIZE_STRIP
                    + 18.0
                    + 16.0
                    + if limited { 20.0 } else { 0.0 };
                let available_height = (height - chrome).max(1.0);
                let (fit_width, fit_height) =
                    fit_image_size(image_width, image_height, available_width, available_height);
                let picture = image.map_or_else(
                    || div().into_any_element(),
                    |image| {
                        img(ImageSource::Image(image.source))
                            .w(px(fit_width))
                            .h(px(fit_height))
                            .flex_none()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    },
                );
                body.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .items_center()
                        .justify_center()
                        .child(picture),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .h(px(18.0))
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(
                            t!(
                                "grid.value.image_size",
                                width = image_width,
                                height = image_height
                            )
                            .to_string(),
                        ),
                )
            }
            _ => body.when_some(entity, |body, entity| {
                body.child(div().flex_1().min_h(px(0.0)).w_full().child(entity))
            }),
        };
        Some(
            self.value_panel_root(height, cx)
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> ValueContent {
        ValueContent::Text(value.to_string())
    }

    #[test]
    fn text_values_offer_text_json_and_hex_with_text_primary() {
        let views = applicable_views(&text("hello"), false);
        assert_eq!(
            views,
            vec![
                (ValueViewKind::Hex, ValueMatch::Default),
                (ValueViewKind::Json, ValueMatch::Applies),
                (ValueViewKind::Text, ValueMatch::Primary),
            ]
        );
        assert_eq!(detect_view(&views, None), Some(ValueViewKind::Text));
    }

    #[test]
    fn json_values_make_json_primary_and_images_are_their_own_view() {
        let views = applicable_views(&text(r#"{"a": [1, 2]}"#), false);
        assert_eq!(
            views,
            vec![
                (ValueViewKind::Hex, ValueMatch::Default),
                (ValueViewKind::Json, ValueMatch::Primary),
                (ValueViewKind::Text, ValueMatch::Default),
            ]
        );
        assert_eq!(detect_view(&views, None), Some(ValueViewKind::Json));
        // A JSON column's NULL opens the JSON editor too (DBeaver's JSON content types).
        let views = applicable_views(&ValueContent::Null, true);
        assert_eq!(detect_view(&views, None), Some(ValueViewKind::Json));

        // Binary content: an image is primary, and the 图像 view is not offered for other bytes.
        let png = sample_png();
        let views = applicable_views(&ValueContent::Bytes(png), false);
        assert_eq!(detect_view(&views, None), Some(ValueViewKind::Image));
        let views = applicable_views(&ValueContent::Bytes(vec![0x00, 0x01, 0x02]), false);
        assert!(!views.iter().any(|(view, _)| *view == ValueViewKind::Image));
        assert_eq!(detect_view(&views, None), Some(ValueViewKind::Hex));
    }

    #[test]
    fn a_remembered_view_wins_while_it_applies() {
        let views = applicable_views(&text("hello"), false);
        assert_eq!(
            detect_view(&views, Some(ValueViewKind::Json)),
            Some(ValueViewKind::Json)
        );
        // Remembered for a column that now holds bytes that are not an image: 图像 no longer
        // applies, so the best match takes over.
        let views = applicable_views(&ValueContent::Bytes(vec![1, 2, 3]), false);
        assert_eq!(
            detect_view(&views, Some(ValueViewKind::Image)),
            Some(ValueViewKind::Hex)
        );
    }

    #[test]
    fn view_ids_round_trip() {
        for view in ValueViewKind::ALL {
            assert_eq!(ValueViewKind::from_id(view.id()), Some(view));
        }
        assert_eq!(ValueViewKind::from_id("xml"), None);
    }

    #[test]
    fn json_is_an_object_or_array_only() {
        assert!(value_is_json(r#" {"a":1} "#));
        assert!(value_is_json(" [1, 2] "));
        assert!(!value_is_json("42"));
        assert!(!value_is_json("\"text\""));
        assert!(!value_is_json("{not json"));
        assert!(!value_is_json(""));
    }

    #[test]
    fn json_is_pretty_printed_and_minified_like_dbeaver() {
        assert_eq!(
            pretty_json(r#"{"a":1,"b":[1,2]}"#).unwrap(),
            "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ]\n}"
        );
        assert_eq!(
            minify_json("{\n  \"a\": 1,\n  \"b\": [1, 2]\n}"),
            r#"{"a":1,"b":[1,2]}"#
        );
        // Text that does not parse is kept as it is.
        assert_eq!(minify_json("{broken"), "{broken");
        assert_eq!(pretty_json("{broken"), None);
    }

    #[test]
    fn hex_dump_formats_offsets_ascii_and_reports_a_cut() {
        let (dump, cut) = hex_dump(b"AB");
        assert!(!cut);
        assert!(dump.starts_with("00000000  41 42"), "dump: {dump}");
        assert!(dump.contains("|AB|"), "dump: {dump}");
        assert_eq!(dump.lines().count(), 1);

        let (dump, cut) = hex_dump(&vec![b'x'; HEX_DUMP_LIMIT + 4]);
        assert!(cut);
        assert_eq!(dump.lines().count(), HEX_DUMP_LIMIT / HEX_DUMP_WIDTH);
    }

    #[test]
    fn long_text_is_cut_on_a_character_boundary_and_marked_read_only() {
        let (kept, limited) = limit_text("abc".to_string(), 2);
        assert!(limited);
        assert_eq!(kept, "ab");

        // Two bytes per 'é': a cut between them must back up to the boundary before it.
        let (kept, limited) = limit_text("ééé".to_string(), 3);
        assert!(limited);
        assert_eq!(kept, "é");

        let (kept, limited) = limit_text("short".to_string(), 10);
        assert!(!limited);
        assert_eq!(kept, "short");
    }

    #[test]
    fn view_text_formats_json_only_when_auto_format_is_on() {
        let content = text(r#"{"a":1}"#);
        assert_eq!(
            view_text(&content, ValueViewKind::Text, true, 1024).0,
            r#"{"a":1}"#
        );
        assert_eq!(
            view_text(&content, ValueViewKind::Json, false, 1024).0,
            r#"{"a":1}"#
        );
        assert_eq!(
            view_text(&content, ValueViewKind::Json, true, 1024).0,
            "{\n  \"a\": 1\n}"
        );
        // The text limit is in KB, cut on a character boundary.
        let (kept, limited) = view_text(&text("abcdef"), ValueViewKind::Text, false, 0);
        assert!(limited);
        assert_eq!(kept, "");
        let (_, limited) = view_text(&text("abcde"), ValueViewKind::Text, false, 1);
        assert!(!limited, "1 KB holds five bytes");
        // The hex dump is a view: never "limited" (read-only anyway), cut with a notice.
        let (dump, limited) = view_text(
            &ValueContent::Bytes(vec![b'x'; HEX_DUMP_LIMIT + 1]),
            ValueViewKind::Hex,
            false,
            0,
        );
        assert!(!limited);
        assert!(dump.contains("…"), "expected the truncation notice: …");
    }

    #[test]
    fn the_settings_key_keeps_connection_table_and_column_apart() {
        assert_eq!(
            value_view_key("conn", "db", "public.t", "col"),
            "conn\u{1f}db\u{1f}public.t\u{1f}col"
        );
    }

    #[test]
    fn image_headers_are_recognized_with_their_size() {
        let png = sample_png();
        assert_eq!(image_header(&png), Some((ImageFormat::Png, 3, 2)));
        assert_eq!(image_header(b"not an image"), None);
        assert_eq!(image_header(&[]), None);
        // The bytes become the image the 图像 view hands to gpui.
        let image = ValueContent::Bytes(png).image().expect("an image");
        assert_eq!((image.width, image.height), (3, 2));
        assert_eq!(image.source.format, ImageFormat::Png);
    }

    #[test]
    fn file_stems_keep_letters_digits_and_underscores() {
        assert_eq!(file_stem("user name (old)"), "user_name__old_");
        assert_eq!(file_stem(""), "value");
    }

    #[test]
    fn image_previews_fit_the_box_without_upscaling() {
        // A large image scales down keeping its ratio.
        assert_eq!(fit_image_size(400, 200, 100.0, 100.0), (100.0, 50.0));
        assert_eq!(fit_image_size(200, 400, 100.0, 100.0), (50.0, 100.0));
        // A small image keeps its pixel size.
        assert_eq!(fit_image_size(64, 32, 1000.0, 500.0), (64.0, 32.0));
        // Degenerate inputs never divide by zero.
        assert_eq!(fit_image_size(0, 10, 100.0, 100.0), (0.0, 0.0));
    }

    /// A 3×2 PNG built with the `image` crate.
    fn sample_png() -> Vec<u8> {
        let image = image::DynamicImage::new_rgb8(3, 2);
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode png");
        bytes.into_inner()
    }
}

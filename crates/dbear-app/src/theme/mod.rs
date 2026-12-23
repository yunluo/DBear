//! 界面主题：一套基本颜色推出整套配色（参考 Winc 的 `Tokens` → `Palette` 做法）。
//!
//! 每套主题只写十来种**基本颜色**（底色、文字、强调色、语法色），其余层次色——悬停底、
//! 选中底、描边、分隔线、滚动条、树的三种行状态——由 [`Palette::build`] 按同一套比例推算。
//! 于是各套主题的层次深浅与对比度天然一致，换主题只是换基本色。
//!
//! 模块分层：
//! - [`tokens`]：基本颜色的定义；
//! - [`catalog`]：内置主题清单（按外观分组）与按 id 取主题；
//! - [`custom`]：用户主题文件（JSON，`base` 继承内置主题）。

pub mod catalog;
mod custom;
mod kit;
mod tokens;

pub use catalog::{ThemeEntry, built_in};
pub use custom::{UserTheme, load_user_themes, palette_of, theme_file};
pub(crate) use kit::apply_to_kit;
pub use tokens::{Palette, ThemeTokens, on_color};

/// 一套界面的配色。字段按用途分组：底色、线条、文字、交互状态、网格、图标、语法。
///
/// 配色由 [`ThemeTokens`]（基本颜色）推出，见 [`Palette::build`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    // 底色
    /// 窗口底色：标题栏、侧栏、编辑区两张卡片四周的留白。
    pub window_bg: u32,
    /// 侧栏底色；所有配色里都与编辑区相同。
    pub sidebar_bg: u32,
    /// 编辑区底色，SQL 与网格都画在此颜色上。
    pub editor_bg: u32,
    /// 工具栏底色。
    pub toolbar_bg: u32,
    /// 标题栏底色。
    pub titlebar_bg: u32,
    /// 浮层底色：菜单、下拉、对话框。
    pub dialog_bg: u32,
    /// 对话框内的卡片底色。
    pub dialog_face: u32,
    /// 输入框底色。
    pub input_bg: u32,
    /// 表头底色（数据网格、对象列表）。
    pub header_bg: u32,
    /// 数据网格的隔行底色。
    pub row_alt_bg: u32,
    /// 正在编辑的单元格底色。
    pub cell_edit_bg: u32,
    /// 数据网格待删除行的底色(保存后才真正 DELETE)。
    pub row_delete_bg: u32,
    /// 数据网格待保存新行的底色。
    pub row_insert_bg: u32,

    // 线条与阴影
    /// 卡片与浮层的描边。
    pub border: u32,
    /// 数据网格的单元格分隔线。
    pub grid_line: u32,
    /// 浮层的投影颜色（半透明的黑）。
    pub overlay: u32,

    // 文字
    /// 界面正文。
    pub text: u32,
    /// 次要文字：说明、占位符。
    pub text_muted: u32,
    /// NULL 值的文字颜色。
    pub text_null: u32,

    // 交互状态
    /// 按钮底色。
    pub button_bg: u32,
    /// 按钮悬停底色。
    pub button_hover_bg: u32,
    /// 按钮描边。
    pub button_border: u32,
    /// 默认按钮（确定）的描边，比普通按钮深。
    pub button_default_border: u32,
    /// 滚动条轨道。
    pub scroll_track: u32,
    /// 滚动条滑块。
    pub scroll_thumb: u32,
    /// 主色：实心按钮与选中控件的底色。
    pub primary: u32,
    /// 主色按钮/控件的悬停底色（在主色上向黑或白偏一档，仍保持文字可读）。
    pub primary_hover: u32,
    /// 主色上的文字颜色（由 `primary` 的亮度自动选黑/白）。
    pub primary_foreground: u32,
    /// 品牌强调色：图标、链接、当前标签。
    pub brand: u32,
    /// 品牌强调色的浅色底（当前标签、徽标）。
    pub brand_muted: u32,
    /// 连接树的悬停行底色。
    pub tree_hover_bg: u32,
    /// 连接树的选中行底色。
    pub tree_selected_bg: u32,
    /// 连接树选中行的文字颜色。
    pub tree_selected_text: u32,
    /// 连接树中"当前打开的对象"所在行的底色。
    pub tree_active_bg: u32,
    /// 连接树"当前打开的对象"所在行的文字颜色。
    pub tree_active_text: u32,
    /// 展开/收起的箭头颜色。
    pub chevron: u32,

    // 数据网格
    /// 网格中选中单元格的底色。
    pub grid_selection_bg: u32,
    /// 网格中选中单元格的文字颜色。
    pub grid_selection_text: u32,
    /// 查找/替换会话与同值高亮命中的单元格底色（DBeaver `backgroundMatched`）。
    pub grid_match_bg: u32,
    /// 数据类型着色（DBeaver `colorizeDataTypes`）：数值、日期时间、字符串、布尔、二进制文字色。
    pub grid_type_numeric: u32,
    pub grid_type_datetime: u32,
    pub grid_type_string: u32,
    pub grid_type_boolean: u32,
    pub grid_type_binary: u32,

    // 对象图标（按对象种类给，与主题无关，只分深浅两套）
    pub icon_connection: u32,
    pub icon_database: u32,
    pub icon_database_active: u32,
    pub icon_tables: u32,
    pub icon_views: u32,
    pub icon_functions: u32,
    pub icon_procedure: u32,
    pub icon_queries: u32,
    pub icon_backups: u32,
    pub icon_users: u32,
    pub icon_group: u32,
    pub icon_table: u32,
    pub icon_view: u32,

    // 状态色
    pub warning: u32,
    pub success: u32,
    pub danger: u32,
    /// 危险色（出错红）上的文字颜色。
    pub danger_foreground: u32,
    pub neutral: u32,

    // 语法高亮（SQL 编辑器与选项预览共用）
    pub sql_keyword: u32,
    pub sql_function: u32,
    pub sql_string: u32,
    pub sql_number: u32,
    pub sql_comment: u32,
}

impl Theme {
    /// 由基本颜色推出一整套配色。
    pub fn from_tokens(tokens: ThemeTokens) -> Self {
        Palette::build(&tokens)
    }

    /// 浅色配色：白底近黑字，层次靠描边与浅灰填充给出（同 DBeaver 浅色）。
    pub fn light() -> Self {
        Palette::build(&tokens::LIGHT)
    }

    /// 深色配色：近黑底浅色字（同 DBeaver 深色）。
    pub fn dark() -> Self {
        Palette::build(&tokens::DARK)
    }

    /// 这套配色是否为深色：按窗口底色的亮度判断（每套配色都自洽）。
    pub fn is_dark(&self) -> bool {
        let red = (self.window_bg >> 16) & 0xff;
        let green = (self.window_bg >> 8) & 0xff;
        let blue = self.window_bg & 0xff;
        (red * 299 + green * 587 + blue * 114) / 1000 < 128
    }
}

/// 一个连接的环境色，涂在连接树的子树与标签上（参考 Navicat）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionColor {
    Red,
    Yellow,
    Green,
}

impl ConnectionColor {
    /// 菜单里提供的全部颜色，按显示顺序。
    pub const ALL: [ConnectionColor; 3] = [Self::Red, Self::Yellow, Self::Green];

    /// 存进 `settings.json` 的稳定标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Green => "green",
        }
    }

    /// 解析存下来的标识；不认识的值表示"没有颜色"。
    pub fn from_id(value: &str) -> Option<Self> {
        match value {
            "red" => Some(Self::Red),
            "yellow" => Some(Self::Yellow),
            "green" => Some(Self::Green),
            _ => None,
        }
    }

    /// 这个环境色的实色，按当前配色解出，保证深浅两套里都看得清。
    pub fn accent(self, theme: Theme) -> u32 {
        let dark = theme.is_dark();
        match self {
            Self::Red if dark => 0xf87171,
            Self::Red => 0xdc2626,
            Self::Yellow if dark => 0xfacc15,
            Self::Yellow => 0xeab308,
            Self::Green if dark => 0x4ade80,
            Self::Green => 0x16a34a,
        }
    }

    /// 这个环境色的半透明底（`0xRRGGBBAA`）：叠在配色自己的底色上，给出 Navicat 那种淡彩底。
    pub fn tint(self, theme: Theme, alpha: u32) -> u32 {
        (self.accent(theme) << 8) | (alpha & 0xff)
    }

    /// 这个颜色名称的 i18n 键。
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Red => "color.red",
            Self::Yellow => "color.yellow",
            Self::Green => "color.green",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_and_dark_palettes_read_as_their_appearance() {
        assert!(!Theme::light().is_dark());
        assert!(Theme::dark().is_dark());
    }
}

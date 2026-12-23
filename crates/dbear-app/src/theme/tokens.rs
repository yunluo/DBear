//! 主题的基本颜色与由此推出的整套配色。
//!
//! 每套主题只写 [`ThemeTokens`] 里的十几种基本颜色；其余层次色（描边、悬停、选中、
//! 滚动条、树的行状态……）由 [`Palette::build`] 按同一套比例推出。于是各套主题的层次
//! 深浅与对比度一致，换主题只是换基本色。

use super::Theme;

/// SQL 语法高亮的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxTokens {
    pub keyword: u32,
    pub function: u32,
    pub string: u32,
    pub number: u32,
    pub comment: u32,
}

/// 一套主题的基本颜色。字段按用途分组：底色、文字、强调色、状态色、语法色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    /// 是否为深色配色；决定其余层次色叠白还是叠黑。
    pub dark: bool,
    /// 窗体底色：标题栏、工具栏、侧栏与编辑区四周的留白。
    pub frame: u32,
    /// 卡片底色：编辑区、数据网格。
    pub card: u32,
    /// 浮层底色：菜单、下拉、对话框。
    pub popup: u32,
    /// 界面正文颜色。
    pub text: u32,
    /// 次要文字：说明、占位符。
    pub text_muted: u32,
    /// 最淡的文字：箭头、NULL 值。
    pub text_dim: u32,
    /// 品牌强调色：图标、链接、当前标签。
    pub accent: u32,
    /// 铺满的强调色：主按钮、选中控件。
    pub accent_fill: u32,
    /// 出错时的文字、图标与描边颜色。
    pub error: u32,
    /// 需要留意的提醒颜色。
    pub warning: u32,
    /// 成功、正常状态的颜色。
    pub success: u32,
    /// 语法高亮。
    pub syntax: SyntaxTokens,
}

/// 把 `fg` 按 `percent`（0–100）叠在 `bg` 上，得到不透明的颜色。
///
/// 深浅两套配色用同一组比例：深色在卡片上叠白，浅色在卡片上叠黑。
const fn mix(fg: u32, bg: u32, percent: u32) -> u32 {
    let red = mix_channel(fg >> 16 & 0xff, bg >> 16 & 0xff, percent);
    let green = mix_channel(fg >> 8 & 0xff, bg >> 8 & 0xff, percent);
    let blue = mix_channel(fg & 0xff, bg & 0xff, percent);
    (red << 16) | (green << 8) | blue
}

/// 一个通道的叠色。
const fn mix_channel(fg: u32, bg: u32, percent: u32) -> u32 {
    let fg = fg as i64;
    let bg = bg as i64;
    let value = bg + (fg - bg) * percent as i64 / 100;
    if value < 0 {
        0
    } else if value > 255 {
        255
    } else {
        value as u32
    }
}

/// 颜色的相对亮度（0–255 的整数近似），用来挑前景色。
const fn luminance(color: u32) -> u32 {
    let red = color >> 16 & 0xff;
    let green = color >> 8 & 0xff;
    let blue = color & 0xff;
    (red * 299 + green * 587 + blue * 114) / 1000
}

/// 在 `bg` 上读得清的颜色：底色亮就用深字，底色暗就用白字。
pub const fn on_color(bg: u32) -> u32 {
    if luminance(bg) > 140 {
        0x111111
    } else {
        0xffffff
    }
}

/// 深色配色里"墨"（叠在卡片上的白）与浅色配色里"墨"（叠在卡片上的黑）的比例。
///
/// 描边、悬停底这类层次色由它推出：深色下叠白、浅色下叠黑，两边看上去一样深。
struct Shares {
    border: u32,
    grid_line: u32,
    header: u32,
    row_alt: u32,
    button: u32,
    button_hover: u32,
    dialog_face: u32,
    scroll_track: u32,
    scroll_thumb: u32,
    button_default: u32,
    brand_muted: u32,
    tree_selected: u32,
    tree_active: u32,
}

const DARK_SHARES: Shares = Shares {
    border: 12,
    grid_line: 9,
    header: 5,
    row_alt: 2,
    button: 8,
    button_hover: 16,
    dialog_face: 4,
    scroll_track: 4,
    scroll_thumb: 26,
    button_default: 70,
    brand_muted: 14,
    tree_selected: 20,
    tree_active: 34,
};

const LIGHT_SHARES: Shares = Shares {
    border: 11,
    grid_line: 8,
    header: 3,
    row_alt: 2,
    button: 4,
    button_hover: 9,
    dialog_face: 2,
    scroll_track: 3,
    scroll_thumb: 28,
    button_default: 30,
    brand_muted: 10,
    tree_selected: 12,
    tree_active: 22,
};

/// 由基本颜色推出一整套配色。
pub struct Palette;

impl Palette {
    /// 按基本颜色 `tokens` 算出整套配色。
    pub const fn build(tokens: &ThemeTokens) -> Theme {
        let dark = tokens.dark;
        // "墨"：深色配色里是白（叠出比卡片亮的层次），浅色配色里是黑。
        let ink = if dark { 0xffffff } else { 0x09090b };
        let shares = if dark { &DARK_SHARES } else { &LIGHT_SHARES };
        let card = tokens.card;
        // 主色即品牌强调色：主按钮、勾选、排序箭头、链接统一成一种蓝（DBeaver 的蓝），
        // 深浅两套都按底色的亮度自动挑黑/白文字。悬停时在浅色下压暗、深色下提亮一档。
        let primary = tokens.accent;
        let primary_hover = mix(if dark { 0xffffff } else { 0x000000 }, primary, 12);
        let accent_fill = tokens.accent_fill;
        // 选中底色不用纯饱和色：浅色在卡片上混入约三成强调色、深色混入约一半，读起来柔和，
        // 文字再用 `on_color` 自动挑深/白，避免暗色下出现一整块刺眼的高饱和蓝。
        let grid_selection_bg = mix(accent_fill, card, if dark { 52 } else { 34 });
        // 查找/同值高亮的黄框：DBeaver 浅色是亮黄、深色是琥珀棕。
        let match_seed = if dark { 0xd97706 } else { 0xfacc15 };
        Theme {
            window_bg: tokens.frame,
            titlebar_bg: tokens.frame,
            toolbar_bg: tokens.frame,
            // 侧栏比编辑区略深一档（深色）或略灰一档（浅色），让主体编辑区浮起来。
            sidebar_bg: if dark {
                mix(0x000000, card, 12)
            } else {
                mix(ink, card, 3)
            },
            editor_bg: card,
            dialog_bg: tokens.popup,
            dialog_face: mix(ink, card, shares.dialog_face),
            input_bg: card,
            header_bg: mix(ink, card, shares.header),
            row_alt_bg: mix(ink, card, shares.row_alt),
            cell_edit_bg: mix(tokens.warning, card, if dark { 18 } else { 12 }),
            row_delete_bg: mix(tokens.error, card, if dark { 18 } else { 11 }),
            row_insert_bg: mix(tokens.success, card, if dark { 18 } else { 11 }),

            border: mix(ink, card, shares.border),
            grid_line: mix(ink, card, shares.grid_line),
            overlay: if dark { 0x000000b8 } else { 0x0000004d },

            text: tokens.text,
            text_muted: tokens.text_muted,
            text_null: tokens.text_dim,

            button_bg: mix(ink, card, shares.button),
            button_hover_bg: mix(ink, card, shares.button_hover),
            button_border: mix(ink, card, shares.border),
            button_default_border: mix(ink, card, shares.button_default),
            scroll_track: mix(ink, card, shares.scroll_track),
            scroll_thumb: mix(ink, card, shares.scroll_thumb),
            primary,
            primary_hover,
            primary_foreground: on_color(primary),
            brand: tokens.accent,
            brand_muted: mix(tokens.accent, card, shares.brand_muted),
            tree_hover_bg: mix(ink, card, shares.button),
            tree_selected_bg: mix(tokens.accent_fill, card, shares.tree_selected),
            tree_selected_text: tokens.text,
            tree_active_bg: mix(tokens.accent, card, shares.tree_active),
            tree_active_text: tokens.text,
            chevron: tokens.text_dim,

            grid_selection_bg,
            grid_selection_text: on_color(grid_selection_bg),
            grid_match_bg: mix(match_seed, card, if dark { 26 } else { 42 }),
            grid_type_numeric: tokens.accent,
            grid_type_datetime: tokens.success,
            grid_type_string: tokens.text,
            grid_type_boolean: tokens.text_muted,
            grid_type_binary: tokens.warning,

            icon_connection: pick(ICON_CONNECTION, dark),
            icon_database: pick(ICON_DATABASE, dark),
            icon_database_active: pick(ICON_CONNECTION, dark),
            icon_tables: pick(ICON_CONNECTION, dark),
            icon_views: pick(ICON_VIEWS, dark),
            icon_functions: pick(ICON_FUNCTIONS, dark),
            icon_procedure: pick(ICON_PROCEDURE, dark),
            icon_queries: pick(ICON_QUERIES, dark),
            icon_backups: pick(ICON_BACKUPS, dark),
            icon_users: pick(ICON_FUNCTIONS, dark),
            icon_group: pick(ICON_GROUP, dark),
            icon_table: pick(ICON_CONNECTION, dark),
            icon_view: pick(ICON_VIEWS, dark),

            warning: tokens.warning,
            success: tokens.success,
            danger: tokens.error,
            danger_foreground: on_color(tokens.error),
            neutral: mix(ink, card, if dark { 26 } else { 32 }),

            sql_keyword: tokens.syntax.keyword,
            sql_function: tokens.syntax.function,
            sql_string: tokens.syntax.string,
            sql_number: tokens.syntax.number,
            sql_comment: tokens.syntax.comment,
        }
    }
}

/// 从深浅两色里取一个：深色配色用亮色。
const fn pick(pair: [u32; 2], dark: bool) -> u32 {
    if dark { pair[0] } else { pair[1] }
}

/// 对象图标的颜色：按对象种类给，与主题无关，只分深浅两套（像 Winc 的 `file_kind`）。
///
/// 深色配色用亮色、浅色配色用暗色，同一种对象在任何主题里都是同一个颜色。
pub(super) const ICON_CONNECTION: [u32; 2] = [0x4ade80, 0x16a34a];
pub(super) const ICON_DATABASE: [u32; 2] = [0xa1a1aa, 0x71717a];
pub(super) const ICON_VIEWS: [u32; 2] = [0x60a5fa, 0x3b82f6];
pub(super) const ICON_FUNCTIONS: [u32; 2] = [0xfbbf24, 0xd97706];
pub(super) const ICON_PROCEDURE: [u32; 2] = [0xa78bfa, 0x7c3aed];
pub(super) const ICON_QUERIES: [u32; 2] = [0x2dd4bf, 0x0d9488];
pub(super) const ICON_BACKUPS: [u32; 2] = [0xfacc15, 0xca8a04];
pub(super) const ICON_GROUP: [u32; 2] = [0xa1a1aa, 0x71717a];

/// 浅色配色：白卡片、浅灰壳层与近黑字，与 DBeaver 的浅色一致。
pub const LIGHT: ThemeTokens = ThemeTokens {
    dark: false,
    frame: 0xf1f3f6,
    card: 0xffffff,
    popup: 0xffffff,
    text: 0x111827,
    text_muted: 0x5b6472,
    text_dim: 0x8791a2,
    accent: 0x2563eb,
    accent_fill: 0x3b82f6,
    error: 0xdc2626,
    warning: 0xb45309,
    success: 0x15803d,
    syntax: SyntaxTokens {
        keyword: 0x800000,
        function: 0x00008b,
        string: 0x008000,
        number: 0x0000ff,
        comment: 0x808080,
    },
};

/// 深色配色：炭灰底浅色字，与 DBeaver 的深色一致。
pub const DARK: ThemeTokens = ThemeTokens {
    dark: true,
    frame: 0x0f1115,
    card: 0x181b22,
    popup: 0x20242e,
    text: 0xe8ecf2,
    text_muted: 0x9aa4b2,
    text_dim: 0x5e6877,
    accent: 0x6aa5ff,
    accent_fill: 0x3b82f6,
    error: 0xf87171,
    warning: 0xfbbf24,
    success: 0x4ade80,
    syntax: SyntaxTokens {
        keyword: 0x739eca,
        function: 0xc1aa6c,
        string: 0xcac580,
        number: 0xc0c0c0,
        comment: 0x669768,
    },
};

/// 蓝色调：窗体与卡片带上一点冷色，强调色更蓝。
pub const BLUE_LIGHT: ThemeTokens = ThemeTokens {
    frame: 0xedf3fb,
    card: 0xfbfdff,
    popup: 0xffffff,
    text: 0x112438,
    text_muted: 0x4d6780,
    text_dim: 0x7d93a8,
    accent: 0x1d4ed8,
    accent_fill: 0x2563eb,
    error: 0xdc2626,
    warning: 0xb45309,
    success: 0x15803d,
    syntax: SyntaxTokens {
        keyword: 0x1d4ed8,
        function: 0x0369a1,
        string: 0x047857,
        number: 0x1d4ed8,
        comment: 0x64748b,
    },
    ..LIGHT
};

/// 蓝色调的深色版。
pub const BLUE_DARK: ThemeTokens = ThemeTokens {
    dark: true,
    frame: 0x0b1420,
    card: 0x101c2e,
    popup: 0x172639,
    text: 0xe6eefb,
    text_muted: 0x93a9c2,
    text_dim: 0x5d7690,
    accent: 0x60a5fa,
    accent_fill: 0x2563eb,
    error: 0xf87171,
    warning: 0xfbbf24,
    success: 0x4ade80,
    syntax: SyntaxTokens {
        keyword: 0x7dd3fc,
        function: 0x93c5fd,
        string: 0x86efac,
        number: 0xfcd34d,
        comment: 0x64748b,
    },
    ..DARK
};

/// 绿色调：窗体与卡片带上一点草绿。
pub const GREEN_LIGHT: ThemeTokens = ThemeTokens {
    frame: 0xeff6ec,
    card: 0xfafdf8,
    popup: 0xffffff,
    text: 0x172412,
    text_muted: 0x4f6648,
    text_dim: 0x7f937a,
    accent: 0x15803d,
    accent_fill: 0x16a34a,
    error: 0xdc2626,
    warning: 0xb45309,
    success: 0x15803d,
    syntax: SyntaxTokens {
        keyword: 0x15803d,
        function: 0x0369a1,
        string: 0x047857,
        number: 0x1d4ed8,
        comment: 0x6b7f6b,
    },
    ..LIGHT
};

/// 绿色调的深色版。
pub const GREEN_DARK: ThemeTokens = ThemeTokens {
    dark: true,
    frame: 0x09130e,
    card: 0x0e1b15,
    popup: 0x15251d,
    text: 0xe4f3e9,
    text_muted: 0x91ad9b,
    text_dim: 0x5d7a66,
    accent: 0x4ade80,
    accent_fill: 0x16a34a,
    error: 0xf87171,
    warning: 0xfbbf24,
    success: 0x4ade80,
    syntax: SyntaxTokens {
        keyword: 0x7dd3fc,
        function: 0x93c5fd,
        string: 0x86efac,
        number: 0xfcd34d,
        comment: 0x6b8f78,
    },
    ..DARK
};

/// 暖色调：窗体与卡片带上一点琥珀色。
pub const WARM_LIGHT: ThemeTokens = ThemeTokens {
    frame: 0xf8f2e6,
    card: 0xfefbf5,
    popup: 0xffffff,
    text: 0x2b2113,
    text_muted: 0x6d5a40,
    text_dim: 0x9c886d,
    accent: 0xb45309,
    accent_fill: 0xc2620a,
    error: 0xdc2626,
    warning: 0xb45309,
    success: 0x15803d,
    syntax: SyntaxTokens {
        keyword: 0xb45309,
        function: 0x9a3412,
        string: 0x047857,
        number: 0x1d4ed8,
        comment: 0x8a7a63,
    },
    ..LIGHT
};

/// 暖色调的深色版。
pub const WARM_DARK: ThemeTokens = ThemeTokens {
    dark: true,
    frame: 0x130e08,
    card: 0x1c150d,
    popup: 0x261c12,
    text: 0xf2ebdf,
    text_muted: 0xb5a68e,
    text_dim: 0x786a55,
    accent: 0xfbbf24,
    accent_fill: 0xd97706,
    error: 0xf87171,
    warning: 0xfbbf24,
    success: 0x4ade80,
    syntax: SyntaxTokens {
        keyword: 0xfbbf24,
        function: 0xfdba74,
        string: 0x86efac,
        number: 0xfcd34d,
        comment: 0x8a7a63,
    },
    ..DARK
};

/// 高对比浅色：纯白底、纯黑字与纯黑描边。
pub const CONTRAST_LIGHT: ThemeTokens = ThemeTokens {
    frame: 0xffffff,
    card: 0xffffff,
    popup: 0xffffff,
    text: 0x000000,
    text_muted: 0x333333,
    text_dim: 0x666666,
    accent: 0x0033cc,
    accent_fill: 0x0033cc,
    error: 0xcc0000,
    warning: 0xa05600,
    success: 0x006600,
    syntax: SyntaxTokens {
        keyword: 0x0000cc,
        function: 0x000080,
        string: 0x006600,
        number: 0x0000cc,
        comment: 0x666666,
    },
    ..LIGHT
};

/// 高对比深色：纯黑底、纯白字与纯白描边。
pub const CONTRAST_DARK: ThemeTokens = ThemeTokens {
    dark: true,
    frame: 0x000000,
    card: 0x000000,
    popup: 0x111111,
    text: 0xffffff,
    text_muted: 0xd6d6d6,
    text_dim: 0x9a9a9a,
    accent: 0xffd400,
    accent_fill: 0xffd400,
    error: 0xff5555,
    warning: 0xffcc00,
    success: 0x66ff66,
    syntax: SyntaxTokens {
        keyword: 0x9ecbff,
        function: 0x9ecbff,
        string: 0xa3e09f,
        number: 0xffd75f,
        comment: 0xbbbbbb,
    },
    ..DARK
};

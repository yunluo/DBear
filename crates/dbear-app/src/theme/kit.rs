//! 把 DBear 的 [`Theme`] 写进 gpui-kit 的全局主题。
//!
//! 应用界面绝大多数颜色直接取自 [`Theme`] 的字段，但按钮、输入框、下拉菜单、提示气泡等
//! gpui-kit 控件读取的是 `gpui_kit::component::Theme::global`。此前两边只在深浅模式上同步，
//! 切换蓝色/绿色/暖色等主题时 kit 控件仍是默认的黑白 shadcn 配色。这里把应用主题的语义色
//! 映射过去，让整扇窗口（包括 kit 控件）统一用同一套配色。

use gpui::{App, Hsla, px, rgb, rgba};
use gpui_kit::component::{Theme as KitTheme, ThemeColor};

use super::{Theme, on_color};

/// 把 `theme` 的颜色与圆角同步到 gpui-kit 的全局主题。
pub(crate) fn apply_to_kit(theme: Theme, cx: &mut App) {
    let mut colors = if theme.is_dark() {
        *ThemeColor::dark()
    } else {
        *ThemeColor::light()
    };
    let solid = |color: u32| Hsla::from(rgb(color));

    colors.background = solid(theme.editor_bg);
    colors.foreground = solid(theme.text);
    colors.border = solid(theme.border);
    // gpui-kit 的 `input` 同时用于输入框描边和深色模式的半透明输入底（`input_background()`
    // 在深色下是 `input` 的 80% 透明叠层，浅色下用 `background`）。给描边色即可：浅色输入框
    // 落在白色 `background` 上、深色输入框比卡片略亮一档，与 DBeaver 的输入框观感一致。
    colors.input = solid(theme.border);
    colors.ring = solid(theme.brand);
    colors.caret = solid(theme.brand);

    colors.primary = solid(theme.primary);
    colors.primary_foreground = solid(theme.primary_foreground);
    colors.primary_hover = solid(theme.primary_hover);
    colors.primary_active = solid(theme.primary_hover);

    colors.button = solid(theme.button_bg);
    colors.button_hover = solid(theme.button_hover_bg);
    colors.button_active = solid(theme.tree_selected_bg);
    colors.button_foreground = solid(theme.text);

    colors.secondary = solid(theme.button_bg);
    colors.secondary_hover = solid(theme.button_hover_bg);
    colors.secondary_active = solid(theme.tree_selected_bg);
    colors.secondary_foreground = solid(theme.text);

    colors.muted = solid(theme.header_bg);
    colors.muted_foreground = solid(theme.text_muted);
    colors.accent = solid(theme.tree_selected_bg);
    colors.accent_foreground = solid(theme.text);
    colors.selection = solid(theme.grid_selection_bg);

    colors.popover = solid(theme.dialog_bg);
    colors.popover_foreground = solid(theme.text);
    colors.accordion = solid(theme.editor_bg);
    colors.group_box = solid(theme.dialog_face);
    colors.group_box_foreground = solid(theme.text);

    colors.danger = solid(theme.danger);
    colors.danger_foreground = solid(theme.danger_foreground);
    colors.danger_hover = solid(theme.tree_selected_bg);
    colors.danger_active = solid(theme.danger);
    colors.success = solid(theme.success);
    colors.success_foreground = solid(on_color(theme.success));
    colors.success_hover = solid(theme.tree_selected_bg);
    colors.success_active = solid(theme.success);
    colors.warning = solid(theme.warning);
    colors.warning_foreground = solid(on_color(theme.warning));
    colors.warning_hover = solid(theme.tree_selected_bg);
    colors.warning_active = solid(theme.warning);
    colors.info = solid(theme.brand);
    colors.info_foreground = solid(on_color(theme.brand));

    colors.link = solid(theme.brand);
    colors.link_hover = solid(theme.text);
    colors.link_active = solid(theme.brand);

    colors.list = solid(theme.editor_bg);
    colors.list_hover = solid(theme.tree_hover_bg);
    colors.list_active = solid(theme.tree_selected_bg);
    colors.list_active_border = solid(theme.brand);
    colors.list_head = solid(theme.header_bg);
    colors.list_even = solid(theme.row_alt_bg);
    colors.list_highlight_foreground = solid(theme.brand);

    colors.table = solid(theme.editor_bg);
    colors.table_head = solid(theme.header_bg);
    colors.table_head_foreground = solid(theme.text);
    colors.table_hover = solid(theme.tree_hover_bg);
    colors.table_even = solid(theme.row_alt_bg);
    colors.table_row_border = solid(theme.grid_line);
    colors.table_active = solid(theme.tree_selected_bg);
    colors.table_active_border = solid(theme.brand);
    colors.table_foot = solid(theme.toolbar_bg);
    colors.table_foot_foreground = solid(theme.text_muted);

    colors.sidebar = solid(theme.sidebar_bg);
    colors.sidebar_border = solid(theme.border);
    colors.sidebar_foreground = solid(theme.text);
    colors.sidebar_accent = solid(theme.tree_active_bg);
    colors.sidebar_accent_foreground = solid(theme.text);
    colors.sidebar_primary = solid(theme.primary);
    colors.sidebar_primary_foreground = solid(theme.primary_foreground);

    colors.tab = solid(theme.editor_bg);
    colors.tab_active = solid(theme.editor_bg);
    colors.tab_active_foreground = solid(theme.text);
    colors.tab_bar = solid(theme.toolbar_bg);
    colors.tab_foreground = solid(theme.text_muted);

    colors.scrollbar = solid(theme.scroll_track);
    colors.scrollbar_thumb = solid(theme.scroll_thumb);
    colors.scrollbar_thumb_hover = solid(theme.button_default_border);

    colors.title_bar = solid(theme.titlebar_bg);
    colors.title_bar_border = solid(theme.border);
    colors.status_bar = solid(theme.toolbar_bg);
    colors.status_bar_border = solid(theme.border);
    colors.window_border = solid(theme.border);
    colors.overlay = Hsla::from(rgba(theme.overlay));

    colors.switch = solid(theme.button_bg);
    colors.switch_thumb = solid(theme.editor_bg);
    colors.drag_border = solid(theme.brand);
    colors.drop_target = Hsla::from(rgba((theme.brand << 8) | 0x33));

    KitTheme::update(cx, |kit| {
        kit.colors = colors;
        // Windows 10 风格的方方正正：控件、浮层与窗口全部直角。`radius` 为 0 时 kit 的
        // `radius_full()` 与投影后的 `radius_tokens()` 也全部归零（胶囊/圆点/滑块同样变方），
        // 一套设置覆盖整扇窗口。
        kit.radius = px(0.0);
        kit.radius_lg = px(0.0);
        kit.window_radius = px(0.0);
    });
}

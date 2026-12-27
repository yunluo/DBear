//! Internal design-system primitives.
//!
//! Everything user-facing that is not a one-off view belongs here so the classic
//! Win32/Navicat look stays consistent and a future UI-library swap only has to touch this
//! module. The rules (compact control metrics, `Theme` colors, `ButtonKind` variants, window
//! corners) are described in `AGENTS.md` under "UI conventions".

use gpui::{
    Anchor, AnyView, App, BoxShadow, ClickEvent, Corners, Div, Entity, IntoElement, Pixels, Point,
    SharedString, Stateful, Window, anchored, deferred, div, prelude::*, px, relative, rgb, rgba,
    svg,
};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::stepper::{Stepper, StepperItem};
use gpui_kit::component::{Disableable, Sizable, Size};

use crate::theme::Theme;

mod calendar;
mod combo;
pub(super) mod spinner;
mod sql_editor;
mod text_area;
mod text_input;
mod titlebar;
mod views;

pub(crate) use calendar::{compact_calendar, picker_date, picker_time};
pub(crate) use combo::{ComboBox, ComboOption};
pub(crate) use sql_editor::{SqlEditor, SqlEditorOptions, syntax_style};
pub(crate) use text_area::{TextArea, TextAreaOptions};
pub(crate) use text_input::{InputDecorator, TextInput, TextInputOptions, TextKeyCallback};
pub(crate) use titlebar::{action_cluster, bar_title, title_bar, window_options, window_title_bar};
pub(super) use views::{
    ColumnGrid, DETAIL_BADGE_SIZE, DetailColumns, DetailList, DetailScroll, DetailSort, SortKey,
    ViewMode, approx_text_wider_than, approx_text_width, detail_cell_text, detail_column_width,
    detail_content_width, detail_header_cell, detail_header_column, detail_header_row, detail_row,
    grid_column, grid_columns, grid_item_sized, grid_item_width, leading_icon_badge, marquee_rect,
    rename_field, reveal_vertically, tag_chip, view_mode_toggle,
};

/// Blend `over` onto `base` by `percent` (0–100), matching the theme's derived-color rule.
pub(super) fn blend_color(over: u32, base: u32, percent: u32) -> u32 {
    let channel = |shift: u32| -> u32 {
        let over = ((over >> shift) & 0xff) as i64;
        let base = ((base >> shift) & 0xff) as i64;
        (base + (over - base) * percent as i64 / 100).clamp(0, 255) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// An allocation-free [`gpui::ElementId`] for per-grid interactive elements: a 4-byte tag plus the
/// grid id (64 bits) and two indices (32 bits each) packed into `ElementId::OpaqueId`'s 20 bytes.
/// Replaces the `format!("…-{grid_id}-{row}-{col}")` strings that hot render loops used to build
/// for every cell on every frame; the tag keeps the kinds apart and no bit is dropped, so the ids
/// stay unique for every grid/row/column.
pub(super) fn grid_element_id(
    tag: &[u8; 4],
    grid_id: u64,
    first: u32,
    second: u32,
) -> gpui::ElementId {
    let mut id = [0u8; 20];
    id[..4].copy_from_slice(tag);
    id[4..12].copy_from_slice(&grid_id.to_le_bytes());
    id[12..16].copy_from_slice(&first.to_le_bytes());
    id[16..20].copy_from_slice(&second.to_le_bytes());
    gpui::ElementId::OpaqueId(id)
}

/// The variant of a push button. See `win_button` / `dialog_button`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ButtonKind {
    Normal,
    Default,
    Danger,
    /// A push button that is rendered but cannot be clicked (e.g. Save with nothing selected).
    Disabled,
}

/// A push button, the single source of truth for button chrome. Backed by the gpui-kit
/// (shadcn-style) button so dialog and command buttons match the rest of the UI kit. Rendered at
/// `Size::Small` (24px, the app's compact dialog metric) rather than the kit's 32px medium.
pub(super) fn button(
    id: impl Into<SharedString>,
    label: String,
    kind: ButtonKind,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    sized_button(id, label, kind, Size::Small, theme, on_click)
}

/// A compact dialog button (24px, matching the toolbar items) for the app's floating popups.
pub(super) fn popup_button(
    id: impl Into<SharedString>,
    label: String,
    primary: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let kind = if primary {
        ButtonKind::Default
    } else {
        ButtonKind::Normal
    };
    sized_button(id, label, kind, Size::XSmall, theme, on_click)
}

fn sized_button(
    id: impl Into<SharedString>,
    label: String,
    kind: ButtonKind,
    size: Size,
    _theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let button = match kind {
        ButtonKind::Normal => Button::new(id.into()).outline(),
        ButtonKind::Default => Button::new(id.into()).primary(),
        ButtonKind::Danger => Button::new(id.into()).danger(),
        ButtonKind::Disabled => Button::new(id.into()).outline().disabled(true),
    };
    button
        .compact()
        .with_size(size)
        .label(label)
        .on_click(on_click)
}

/// A simple text bubble tooltip, shared by chrome items that would otherwise have none.
///
/// It renders gpui-kit's own tooltip surface, so the app's tooltips match the kit's components
/// (same popover background, border, radius and shadow) instead of hand-drawing a bubble.
pub(super) fn text_tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| {
        cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(text.clone()))
            .into()
    }
}

/// A multi-line labelled tooltip (DBeaver's connection node tooltip,
/// `navigator_provider_element_tooltip_datasource_*`): one `label  value` row per line, muted
/// labels over plain values.
pub(super) fn lines_tooltip(
    theme: crate::theme::Theme,
    lines: Vec<(String, String)>,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| {
        let lines = lines.clone();
        cx.new(|_| {
            gpui_kit::component::tooltip::Tooltip::element(move |_, _| {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(lines.iter().map(|(label, value)| {
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme.text_muted))
                                    .child(label.clone()),
                            )
                            .child(div().min_w(px(0.0)).truncate().child(value.clone()))
                    }))
                    .into_any_element()
            })
        })
        .into()
    }
}

/// A dialog push button; `primary` selects the default (accent-bordered) variant.
pub(super) fn dialog_button(
    id: impl Into<SharedString>,
    label: String,
    primary: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let kind = if primary {
        ButtonKind::Default
    } else {
        ButtonKind::Normal
    };
    button(id, label, kind, theme, on_click)
}

/// The corner radii of the kit's client-side window frame for `window`.
///
/// The kit rounds the frame, the window surface and the title bar from the theme's
/// `window_radius` (set in `main.rs`), and reports square corners for a tiled, fullscreen or
/// server-decorated window.
///
/// GPUI clips content with a rectangular mask, so the kit cannot clip an app's elements to the
/// frame: an element that paints a background in a window corner must round that corner with
/// these radii itself, or its square corner covers the frame's. Every window's own root background
/// does, and so does each footer bar that paints its own background in a window's bottom edge.
pub(super) fn window_radii(window: &Window, cx: &App) -> Corners<Pixels> {
    gpui_kit::component::window_corner_radii(window, cx)
}

/// A flat icon+label item used by the main and object toolbars, backed by the kit's ghost
/// button so it picks up the shadcn hover/disabled states.
///
/// The kit's own button typography (16px at the default size) is larger than the app's chrome, so
/// the content is supplied as explicit children: a 16px icon and a 12px label.
pub(super) fn toolbar_item(
    id: impl Into<SharedString>,
    icon: &'static str,
    label: String,
    enabled: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let color = if enabled {
        theme.text
    } else {
        theme.text_muted
    };
    Button::new(id.into())
        .ghost()
        .compact()
        .small()
        .disabled(!enabled)
        .on_click(on_click)
        .child(
            svg()
                .path(icon)
                .w(px(16.0))
                .h(px(16.0))
                .flex_none()
                .text_color(rgb(color)),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(color))
                .child(label),
        )
}

/// The step strip at the top of the export/import wizards: the kit's `Stepper` at the app's
/// compact size. A step before the current one is clickable (it navigates back); later steps are
/// disabled, because moving forward runs each page's validation through its own button.
pub(super) fn wizard_steps(
    id: &'static str,
    labels: &[String],
    current: usize,
    on_click: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let items = labels.iter().enumerate().map(|(index, label)| {
        let item = StepperItem::new().child(label.clone());
        item.disabled(index > current)
    });
    Stepper::new(id)
        .xsmall()
        .selected_index(current)
        .items(items)
        .on_click(on_click)
        .w_full()
        .flex_none()
        .px_3()
        .py_2()
}

/// Paint a kit `PopupMenu` at the pointer that opened it. `anchored` measures the menu after
/// layout, so a menu opened near an edge flips its anchor corner instead of being clamped by a
/// guessed height; `deferred` keeps it above the panes it overlays, like the kit's own menus.
pub(super) fn popup_menu_layer(
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
) -> impl IntoElement {
    deferred(
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(8.0))
            .anchor(Anchor::TopLeft)
            .child(view),
    )
    .with_priority(gpui_kit::base::POPUP_PRIORITY)
    // A context menu near the window's edge opens past it like a native one: on a platform that
    // can draw outside the window the layer becomes its own surface, and the anchored element
    // snaps to the screen's visible area instead of the window.
    .beyond_window()
}

/// A small square icon button, the shared chrome for the filter/sort builders' row actions.
/// `bordered` picks the raised face (button background + border) used for add buttons; otherwise
/// it is a flat hover-highlighted icon.
#[allow(clippy::too_many_arguments)]
pub(super) fn icon_button(
    id: impl Into<SharedString>,
    icon: &'static str,
    color: u32,
    width: f32,
    height: f32,
    bordered: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let icon_size = width.min(height) * 0.58;
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .when(bordered, move |style| {
            style
                .border_1()
                .border_color(rgb(theme.border))
                .bg(rgb(theme.button_bg))
        })
        .cursor_pointer()
        .hover(move |style| {
            let style = style.bg(rgb(theme.tree_hover_bg));
            if bordered {
                style.border_color(rgb(theme.button_default_border))
            } else {
                style
            }
        })
        .on_click(on_click)
        .child(
            svg()
                .path(icon)
                .w(px(icon_size))
                .h(px(icon_size))
                .flex_none()
                .text_color(rgb(color)),
        )
}

/// A borderless text button for a toolbar action that should read as plain text (the prototype's
/// 设置 TTL / 刷新), with the same compact 12px typography as the toolbar.
pub(super) fn plain_button(
    id: impl Into<SharedString>,
    label: String,
    enabled: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let color = if enabled {
        theme.text
    } else {
        theme.text_muted
    };
    div()
        .id(id.into())
        .flex()
        .items_center()
        .px_2()
        .py_1()
        .text_size(px(12.0))
        .text_color(rgb(color))
        .when(enabled, move |button| {
            button
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
        })
        .when(!enabled, |button| button.opacity(0.5))
        .on_click(on_click)
        .child(label)
}

fn separator(theme: Theme, height: f32) -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(height))
        .flex_none()
        .mx_1()
        .bg(rgb(theme.border))
}

/// A thin 16px separator between toolbar items.
pub(super) fn toolbar_separator(theme: Theme) -> impl IntoElement {
    separator(theme, 16.0)
}

/// A separator between main toolbar groups, sized to the current toolbar height.
pub(super) fn main_separator(theme: Theme, height: f32) -> impl IntoElement {
    separator(theme, height)
}

/// A stateless check box: 14px square box, primary fill when checked. It is drawn
/// rather than using the kit's `Checkbox` because these appear inside rows that own the click
/// and must keep their exact size (and a stateful element would need a unique id per row).
pub(super) fn checkbox_box(checked: bool, theme: Theme) -> impl IntoElement {
    let foreground = theme.primary_foreground;
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(rgb(if checked { theme.primary } else { theme.border }))
        .bg(rgb(if checked {
            theme.primary
        } else {
            theme.input_bg
        }))
        .text_color(rgb(foreground))
        .text_size(px(10.0))
        .child(if checked { "✓" } else { "" }.to_string())
}

/// A stateless shadcn radio dot, sized to match [`checkbox_box`]. Like the check box it is drawn
/// rather than using the kit's stateful control, so it can sit inside a row that owns the click.
pub(super) fn radio_box(selected: bool, theme: Theme) -> impl IntoElement {
    let foreground = theme.primary_foreground;
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(rgb(if selected {
            theme.primary
        } else {
            theme.border
        }))
        .bg(rgb(if selected {
            theme.primary
        } else {
            theme.input_bg
        }))
        .child(
            div()
                .w(px(6.0))
                .h(px(6.0))
                .rounded_full()
                .when(selected, move |style| style.bg(rgb(foreground))),
        )
}

/// The shared chrome for an app-drawn floating surface (popup menus, dropdown lists, pickers):
/// absolutely positioned with the dialog face, a border and the soft shadow.
///
/// It also sets `.occlude()`, which is the important part: gpui dispatches `ScrollEvent` to
/// *every* scrollable hitbox under the cursor (each `overflow_*` container handles it without
/// stopping propagation), so a popup list that overlays a scrollable pane would scroll both.
/// `.occlude()` makes every hitbox behind the popup report `should_handle_scroll() == false`
/// (see `HitboxBehavior::BlockMouse`), leaving only the popup's own list scrollable.
///
/// Every app-drawn floating surface must be built on this helper so that behaviour stays global —
/// do not hand-roll `div().absolute()` popups, and do not drop the occlusion.
pub(super) fn popup_panel(theme: Theme) -> Div {
    div()
        .absolute()
        .occlude()
        .flex()
        .flex_col()
        .bg(rgb(theme.dialog_bg))
        .border_1()
        .border_color(rgb(theme.border))
        .shadow(dialog_shadow())
}

/// A blocking "busy" card centered over a `relative()` pane: a spinner, a message and a
/// translucent backdrop that also stops mouse input. Used while a long write runs (a large
/// delete, an imported batch, emptying a table) so the pane never looks frozen. The caller adds
/// it as an absolutely positioned child of the container it should cover.
pub(super) fn busy_overlay(
    id: impl Into<SharedString>,
    message: impl Into<SharedString>,
    theme: Theme,
) -> impl IntoElement {
    div()
        .id(id.into())
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba((theme.window_bg << 8) | 0xB4))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .px_5()
                .py_4()
                .bg(rgb(theme.dialog_bg))
                .border_1()
                .border_color(rgb(theme.border))
                .shadow(soft_shadow())
                .child(spinner::Spinner::new().color(rgb(theme.text_muted).into()))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(message.into()),
                ),
        )
}

/// The soft drop shadow behind every floating surface (dialogs and popup menus).
pub(super) fn dialog_shadow() -> Vec<BoxShadow> {
    vec![
        // Tight contact shadow gives the floating panel a crisp edge; the wider soft layer
        // lifts it off the content underneath.
        BoxShadow {
            color: rgba(0x0000001a).into(),
            offset: Point {
                x: px(0.0),
                y: px(2.0),
            },
            blur_radius: px(4.0),
            spread_radius: px(0.0),
            inset: false,
        },
        BoxShadow {
            color: rgba(0x00000029).into(),
            offset: Point {
                x: px(0.0),
                y: px(8.0),
            },
            blur_radius: px(22.0),
            spread_radius: px(0.0),
            inset: false,
        },
    ]
}

/// The very soft shadow used by the filter builder's cards and floating pills, matching the
/// reference design's `shadow-[0_2px_8px_-2px_rgba(15,23,42,0.06)]`.
pub(super) fn soft_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(0x0f172a0f).into(),
        offset: Point {
            x: px(0.0),
            y: px(2.0),
        },
        blur_radius: px(8.0),
        spread_radius: px(-2.0),
        inset: false,
    }]
}

/// The neutral input face shared by text fields, combos and dropdowns. Callers add layout,/// sizing, focus and children.
pub(super) fn text_field(theme: Theme) -> Div {
    div()
        .bg(rgb(theme.input_bg))
        .border_1()
        .border_color(rgb(theme.border))
}

/// Thumb length and its travel range for a scrollbar track of `viewport` px showing
/// `viewport + max` px of content.
pub(super) fn scrollbar_thumb(viewport: f32, max: f32) -> (f32, f32) {
    if viewport <= 0.0 || max <= 0.0 {
        return (24.0, 0.0);
    }
    let content = (viewport + max).max(1.0);
    let thumb = (viewport * viewport / content).clamp(24.0, viewport.max(24.0));
    (thumb, (viewport - thumb).max(0.0))
}

/// The thumb's `(top, length)` as fractions of the track, for `relative()` placement. Because the
/// thumb is sized and positioned relative to the track it is drawn in, it can never overflow the
/// track even when the viewport used for the math and the track's own size disagree. An
/// unmeasured viewport (a fresh scroll handle's first frame) paints **no** thumb: treating it as
/// a full-length one made a scrollbar flash into place whenever the handle was replaced.
pub(super) fn scrollbar_fractions(viewport: f32, max: f32, scroll: f32) -> (f32, f32) {
    if viewport <= 0.0 {
        return (0.0, 0.0);
    }
    if max <= 0.0 {
        return (0.0, 1.0);
    }
    let content = (viewport + max).max(1.0);
    let min_len = (24.0 / viewport).min(1.0);
    let length = (viewport / content).clamp(min_len, 1.0);
    let travel = 1.0 - length;
    let top = if max > 0.0 {
        (scroll / max).clamp(0.0, 1.0) * travel
    } else {
        0.0
    };
    (top, length)
}

/// A vertical scrollbar track (14px wide) with its thumb placed by fraction of the track:
/// `thumb_top`/`thumb_len` are in `[0, 1]`, so the thumb is always inside the track. gpui 0.2
/// does not paint scrollbars for `overflow_*`, so every scrollable pane draws its own; callers
/// attach the drag handler.
pub(super) fn vscrollbar_track(
    id: impl Into<SharedString>,
    theme: Theme,
    thumb_top: f32,
    thumb_len: f32,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .relative()
        .flex_none()
        .w(px(14.0))
        .h_full()
        .overflow_hidden()
        .bg(rgb(theme.scroll_track))
        .border_l_1()
        .border_color(rgb(theme.border))
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(relative(thumb_top))
                .w(px(10.0))
                .h(relative(thumb_len))
                .bg(rgb(theme.scroll_thumb)),
        )
}

/// A horizontal scrollbar track (14px tall) with its thumb placed by fraction of the track.
pub(super) fn hscrollbar_track(
    id: impl Into<SharedString>,
    theme: Theme,
    thumb_left: f32,
    thumb_len: f32,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .relative()
        .flex_none()
        .w_full()
        .h(px(14.0))
        .overflow_hidden()
        .bg(rgb(theme.scroll_track))
        .border_t_1()
        .border_color(rgb(theme.border))
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .left(relative(thumb_left))
                .top(px(2.0))
                .w(relative(thumb_len))
                .h(px(10.0))
                .bg(rgb(theme.scroll_thumb)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unmeasured_scrollbar_paints_no_thumb() {
        // A fresh scroll handle knows no viewport yet. A full-length thumb for that one frame is
        // exactly what made applying a filter or a sort flicker; nothing is drawn instead.
        assert_eq!(scrollbar_fractions(0.0, 500.0, 0.0), (0.0, 0.0));
        assert_eq!(scrollbar_fractions(0.0, 500.0, 100.0), (0.0, 0.0));
    }

    #[test]
    fn a_measured_scrollbar_keeps_its_thumb_inside_the_track() {
        assert_eq!(scrollbar_fractions(200.0, 0.0, 0.0), (0.0, 1.0));
        let (top, length) = scrollbar_fractions(200.0, 800.0, 400.0);
        assert!(length > 0.0 && length < 1.0);
        assert!(top > 0.0 && top + length <= 1.0);
        assert_eq!(scrollbar_fractions(200.0, 800.0, 9_999.0).0, 1.0 - length);
    }
}

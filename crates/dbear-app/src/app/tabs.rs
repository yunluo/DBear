use super::props_edit::PropsEditSection;
use super::ui::spinner::Spinner;
use super::*;
use gpui::HitboxBehavior;
use gpui::StyleRefinement;
use gpui::{Anchor, Focusable as _, anchored};
use std::cell::Cell;
use std::rc::Rc;

/// The bare object name: everything after the last `.` of a possibly schema-qualified name
/// (`public.products` → `products`, `schema.func(integer)` → `func(integer)`). Names without a
/// dot pass through unchanged.
fn bare_object_name(qualified: &str) -> &str {
    qualified
        .rsplit_once('.')
        .map(|(_, bare)| bare)
        .unwrap_or(qualified)
}

/// A table/design tab row: `(index, id, title, tooltip, is_view, is_key, environment colour)`.
/// The title is the bare object name (what the tab shows); the tooltip carries the full
/// qualified form (`table @database (connection) - kind`).
type ObjectTabRow = (
    usize,
    u64,
    String,
    String,
    bool,
    bool,
    Option<ConnectionColor>,
);

/// A design tab row: `(index, id, title, tooltip, is_view, environment colour)`.
type DesignTabRow = (usize, u64, String, String, bool, Option<ConnectionColor>);

/// A query/editor tab row: `(index, id, title, tooltip, icon, icon colour, environment colour)`.
type QueryTabRow = (
    usize,
    u64,
    String,
    String,
    &'static str,
    u32,
    Option<ConnectionColor>,
);

/// The widest a tab grows before its title is ellipsized. A tab sizes itself to its title (the
/// titles carry the object, database and connection), so a short tab stays narrow while a long one
/// uses the room it needs; the full title is always in the tab's tooltip.
const TAB_MAX_WIDTH: f32 = 260.0;

/// The narrowest a tab ever is: a short title does not shrink the tab below this, keeping room for
/// the icon, a few title characters and the close button.
const TAB_MIN_WIDTH: f32 = 120.0;

/// The background fill of a tab (`0xRRGGBBAA`). Every tab of a connection with an environment
/// colour is tinted with it (a stronger shade on the active tab), so the whole tab strip reads as
/// that environment (参考 Navicat); the bar itself stays neutral so tabs never blend into it.
fn tab_background(theme: Theme, color: Option<ConnectionColor>, alpha: u32, fallback: u32) -> u32 {
    match color {
        Some(color) => color.tint(theme, alpha),
        None => (fallback << 8) | 0xff,
    }
}

/// DBeaver's active editor tab highlight: a 2px accent stripe along the tab's top edge
/// (`swt-selected-tab-highlight`; the editor stack keeps `swt-selected-highlight-top: true`).
/// A connection-coloured tab takes its own accent, as `DBeaverCTabFolderRenderer` derives the
/// highlight from the connection colour.
fn tab_active_highlight(theme: Theme, color: Option<ConnectionColor>) -> impl IntoElement {
    let accent = match color {
        Some(color) => color.accent(theme),
        None => theme.brand,
    };
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(2.0))
        .bg(rgb(accent))
}

/// The highlight on the tab a dragged tab hovers: a brand-coloured edge on the side the dragged
/// tab would land, plus a light fill. Zed's tabs show the drop side the same way. The dragged
/// tab's own slot gets no highlight, so dropping back where it started reads as a no-op.
fn tab_drop_target_style(
    style: StyleRefinement,
    theme: Theme,
    target_index: usize,
    dragged: &DraggedTab,
) -> StyleRefinement {
    if target_index == dragged.source_index {
        return style;
    }
    let style = style
        .bg(rgb(theme.tree_hover_bg))
        .border_color(rgb(theme.brand));
    if target_index < dragged.source_index {
        style.border_l_2()
    } else {
        style.border_r_2()
    }
}

/// The reorder a drop performs: the dragged item leaves its slot, then takes the hovered tab's
/// display index (`usize::MAX` = the strip's end). Removing first is what makes the highlight
/// honest — a target on the left receives the item before it, a target on the right after it,
/// exactly the edge shown while hovering.
fn move_tab_in_order<T>(order: &mut Vec<T>, from: usize, target_index: usize) {
    if order.len() <= 1 || from >= order.len() {
        return;
    }
    let key = order.remove(from);
    let at = target_index.min(order.len());
    order.insert(at, key);
}

/// The display data of a tab, used to draw the floating copy while it is dragged.
#[derive(Clone)]
struct TabVisual {
    title: String,
    icon: &'static str,
    icon_color: u32,
    /// Full-colour DBeaver marks (`icons/dbeaver/…`) rasterize with their own fills; the
    /// single-path icons take the theme tint through [`tree_icon`].
    full_color: bool,
    color: Option<ConnectionColor>,
}

/// One row of the tab strip's overflow dropdown (DBeaver's chevron list, backed by
/// `BasicPartList`): the tab's stable target, its caption and leading mark, and whether it is
/// the active tab.
#[derive(Clone)]
struct TabListEntry {
    target: TabTarget,
    title: String,
    icon: &'static str,
    icon_color: u32,
    full_color: bool,
    active: bool,
}

/// A tab's leading mark: the tinted single-path glyph or the full-colour DBeaver one.
fn tab_icon(icon: &'static str, icon_color: u32, full_color: bool) -> AnyElement {
    if full_color {
        tree_img(icon).into_any_element()
    } else {
        tree_icon(icon, icon_color).into_any_element()
    }
}

/// What a tab drag carries: the tab's stable identity and the display position it started from,
/// so a hovered tab can show on which side the dragged tab would land.
#[derive(Clone, Copy)]
struct DraggedTab {
    source: TabTarget,
    source_index: usize,
}

/// The floating copy of a dragged tab. The engine builds this view once when the drag starts and
/// paints it at the pointer on every frame, so following the pointer never re-renders the tab
/// strip or the page (Zed's tab drag uses the same mechanism).
struct TabDragPreview {
    theme: Theme,
    visual: TabVisual,
    width: f32,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let visual = &self.visual;
        let background = rgba(tab_background(theme, visual.color, 0xa0, theme.editor_bg));
        div()
            .w(px(self.width))
            .h(px(28.0))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .overflow_hidden()
            .bg(background)
            .border_1()
            .border_color(rgb(theme.brand))
            .shadow(ui::dialog_shadow())
            .text_size(px(12.0))
            .child(tab_icon(visual.icon, visual.icon_color, visual.full_color))
            .child(
                div()
                    .flex_grow_1()
                    .min_w(px(0.0))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(visual.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(16.0))
                    .h(px(16.0))
                    .text_color(rgb(theme.text_muted))
                    .child("✕"),
            )
    }
}

impl AppView {
    pub(super) fn render_content(
        &mut self,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let main_font = self.main_font();
        let main_font_size = self.main_font_size();
        let ui_zoom = self.ui_ctrl_wheel_zoom;
        let busy_message = self.busy.clone();
        // Whether the active page is a list (where Ctrl + wheel zooms the main panel). Grids and
        // editors own their own zoom gesture, so they are left out.
        let mut main_zoom = false;

        let body: AnyElement =
            if let Some(design) = self.active_design.and_then(|index| self.designs.get(index)) {
                design
                    .clone()
                    .cached(cached_style(|d| {
                        d.flex().flex_col().flex_1().min_w(px(0.0)).min_h(px(0.0))
                    }))
                    .into_any_element()
            } else if let Some(index) = self.active_query {
                self.render_query_view(index, window, cx).into_any_element()
            } else if let Some(grid) = self.active_grid.and_then(|index| self.grids.get(index)) {
                // A real table grid carries the DBeaver-style sub-tabs (数据/属性/DDL); a
                // query-result grid stays as-is — it has no table to describe.
                let is_table_grid = {
                    let grid = grid.read(cx);
                    grid.state.sql.is_none() && !grid.state.table.is_empty()
                };
                if is_table_grid {
                    self.render_table_editor(grid.clone(), cx)
                        .into_any_element()
                } else {
                    grid.clone()
                        .cached(cached_style(|d| {
                            d.flex().flex_col().flex_1().min_w(px(0.0)).min_h(px(0.0))
                        }))
                        .into_any_element()
                }
            } else if self.main_tab == MainTab::Users {
                main_zoom = true;
                self.clear_row_rects(MarqueeTarget::Users);
                self.render_users(cx).into_any_element()
            } else if self.main_tab == MainTab::Queries {
                main_zoom = true;
                self.clear_row_rects(MarqueeTarget::Queries);
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.render_query_object_toolbar(cx))
                    .child(self.render_saved_queries(cx))
                    .into_any_element()
            } else if self.main_tab == MainTab::Backups {
                main_zoom = true;
                self.clear_row_rects(MarqueeTarget::Backups);
                self.render_backups(cx).into_any_element()
            } else if self.main_tab == MainTab::History {
                main_zoom = true;
                self.render_history(cx).into_any_element()
            } else if self.main_tab == MainTab::Dashboard {
                main_zoom = true;
                self.render_dashboard_detail(window, cx).into_any_element()
            } else if self.main_tab == MainTab::Monitor {
                main_zoom = true;
                self.render_monitor_page(window, cx).into_any_element()
            } else if self.main_tab == MainTab::Ai {
                main_zoom = true;
                self.render_ai_assistant(window, cx).into_any_element()
            } else if self.catalog_page.is_some() {
                main_zoom = true;
                self.render_catalog_page(window, cx)
            } else if matches!(self.main_tab, MainTab::Functions | MainTab::Views)
                && self.object_pane.is_none()
            {
                main_zoom = true;
                div().flex_1().into_any_element()
            } else if let Some(pane) = self.object_pane.clone() {
                main_zoom = true;
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.render_object_toolbar(&pane, cx))
                    .child(pane.clone())
                    .into_any_element()
            } else {
                div().into_any_element()
            };

        // The open-tab strip stays visible on every main tab (including Backup), so the tabs a
        // user already has open do not disappear when they switch views. The strip carries only
        // closable editor tabs now (the pinned Objects tab is gone, DBeaver-aligned); the object
        // list itself is reached from the connection tree, so it does not keep the strip alive.
        let has_tabs = !self.grids.is_empty()
            || !self.designs.is_empty()
            || !self.queries.is_empty()
            || self.main_tab == MainTab::Queries
            || self.main_tab == MainTab::Users;
        let mut content = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .key_context(PAGE_CONTEXT)
            // DBeaver's save lives at the editor level: Ctrl+S anywhere inside the page saves
            // the active table's 属性 edit session, like the bottom bar's 保存. The query,
            // designer and row-form contexts bind their own Ctrl+S deeper, shadowing this one.
            .on_action(cx.listener(move |this, _: &SaveProps, _window, cx| {
                let active = this.active_grid;
                if let Some(grid) = active
                    .and_then(|index| this.grids.get(index))
                    .map(|grid| grid.read(cx).state.id)
                {
                    this.save_props_columns(grid, cx);
                }
            }))
            .bg(rgb(theme.editor_bg))
            .text_size(px(main_font_size));
        if let Some(font) = main_font {
            content = content.font_family(font);
        }
        if has_tabs {
            // Cached again so a re-render of the page (a grid scroll, the status bar, ...) does
            // not rebuild every tab; `tab_revision` notifies it when its own inputs or the
            // strip's width change, and a tab drop notifies it directly.
            let tab_bar_height = self.main_tab_bar_height();
            content = content.child(self.tab_bar.clone().cached(cached_style(move |d| {
                d.flex()
                    .flex_row()
                    .h(px(tab_bar_height))
                    .flex_none()
                    .w_full()
            })));
        }
        let mut body_frame = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .overflow_hidden();
        if main_zoom && ui_zoom {
            let app = cx.weak_entity();
            body_frame = body_frame.child(
                canvas(
                    |bounds, window, _cx| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_bounds, hitbox, window, _cx| {
                        let app = app.clone();
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture
                                || !hitbox.should_handle_scroll(window)
                            {
                                return;
                            }
                            if !(event.modifiers.control || event.modifiers.platform) {
                                return;
                            }
                            let dy = match event.delta {
                                ScrollDelta::Lines(delta) => delta.y,
                                ScrollDelta::Pixels(delta) => f32::from(delta.y),
                            };
                            if dy == 0.0 {
                                return;
                            }
                            let app = app.clone();
                            let consumed = app
                                .update(cx, |app, cx| {
                                    app.zoom_main_font(if dy > 0.0 { 1.0 } else { -1.0 }, cx)
                                })
                                .unwrap_or(false);
                            if consumed {
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        let mut content = content.child(body_frame.child(body));
        if let Some(message) = busy_message {
            content = content.child(ui::busy_overlay("app-busy-overlay", message, theme));
        }
        content
    }

    /// The DBeaver-style table editor wrapped around a table grid: a sub-tab strip (属性/数据)
    /// above the grid's own content. 属性 loads lazily on first visit and caches per grid; its left
    /// page list follows DBeaver's table editor (列/约束/外键/索引/依赖关系/参考/分区/触发器/规则/
    /// Policies/Statistics/权限/DDL/虚拟).
    fn render_table_editor(
        &mut self,
        grid: Entity<GridView>,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let grid_id = grid.read(cx).state.id;
        let active = self
            .grid_sub_tabs
            .get(&grid_id)
            .copied()
            .unwrap_or(GridSubTab::Properties);
        let props_app = cx.weak_entity();
        let data_app = cx.weak_entity();
        let sub_tab_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .h(px(GRID_TOOLBAR_HEIGHT))
            .flex_none()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(table_sub_tab_switch(
                theme,
                grid_id,
                active,
                move |_event, _window, cx| {
                    let _ = props_app.update(cx, |app, cx| {
                        app.set_grid_sub_tab(grid_id, GridSubTab::Properties, cx);
                    });
                },
                move |_event, _window, cx| {
                    let _ = data_app.update(cx, |app, cx| {
                        app.set_grid_sub_tab(grid_id, GridSubTab::Data, cx);
                    });
                },
            ));

        let page: AnyElement = match active {
            GridSubTab::Data => grid
                .clone()
                .cached(cached_style(|d| {
                    d.flex().flex_col().flex_1().min_w(px(0.0)).min_h(px(0.0))
                }))
                .into_any_element(),
            GridSubTab::Properties => self.render_grid_props_page(grid_id, cx),
        };

        let mut editor = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden();
        if active == GridSubTab::Properties {
            // The 属性 page carries the same compact 属性/数据 bar (same height and position as the
            // data grid's toolbar switch), so switching pages does not resize or jump the control.
            editor = editor.child(sub_tab_bar).child(page);
        } else {
            // The 数据 page gives the sub-tab band back to the grid: its 属性/数据 switch lives at
            // the left of the grid's own toolbar (see GridView::render_grid_toolbar).
            editor = editor.child(page);
        }
        editor
    }

    /// The 属性 sub-tab, laid out like DBeaver's table editor: a header form (name/schema/owner/
    /// description/RLS/partition) above a left-hand page list and the selected page's grid.
    fn render_grid_props_page(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let weak = cx.weak_entity();
        let active = self
            .grid_props_pages
            .get(&grid_id)
            .copied()
            .unwrap_or(GridPropsPage::Columns);
        self.ensure_grid_table_properties(grid_id, cx);
        if active == GridPropsPage::Ddl {
            self.ensure_grid_ddl(grid_id, cx);
        }

        let mut list = div()
            .id(ui::grid_element_id(b"gpls", grid_id, 0, 0))
            .flex_none()
            .w(px(140.0))
            .flex()
            .flex_col()
            .py_1()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(theme.border));
        for (page, label_key, icon) in [
            (
                GridPropsPage::Columns,
                "tree.folder.columns",
                "icons/dbeaver/folder_table.svg",
            ),
            (
                GridPropsPage::Constraints,
                "tree.folder.constraints",
                "icons/dbeaver/folder_constraint.svg",
            ),
            (
                GridPropsPage::ForeignKeys,
                "tree.folder.foreign_keys",
                "icons/dbeaver/folder_link.svg",
            ),
            (
                GridPropsPage::Indexes,
                "tree.folder.indexes",
                "icons/dbeaver/folder.svg",
            ),
            (
                GridPropsPage::Dependencies,
                "grid.props.page_dependencies",
                "icons/dbeaver/folder_link.svg",
            ),
            (
                GridPropsPage::References,
                "grid.props.page_references",
                "icons/dbeaver/reference.svg",
            ),
            (
                GridPropsPage::Partitions,
                "tree.folder.partitions",
                "icons/dbeaver/partition.svg",
            ),
            (
                GridPropsPage::Triggers,
                "tree.folder.triggers",
                "icons/dbeaver/trigger.svg",
            ),
            (
                GridPropsPage::Rules,
                "grid.props.page_rules",
                "icons/dbeaver/constraint.svg",
            ),
            (
                GridPropsPage::Policies,
                "grid.props.page_policies",
                "icons/lock.svg",
            ),
            (
                GridPropsPage::Statistics,
                "grid.props.page_statistics",
                "icons/activity.svg",
            ),
            (
                GridPropsPage::Privileges,
                "grid.props.page_privileges",
                "icons/dbeaver/user.svg",
            ),
            (GridPropsPage::Ddl, "grid.props.page_ddl", "icons/code.svg"),
            (
                GridPropsPage::Virtual,
                "grid.props.page_virtual",
                "icons/form.svg",
            ),
        ] {
            let selected = active == page;
            let click_app = cx.weak_entity();
            list = list.child(
                div()
                    .id(ui::grid_element_id(b"gppg", grid_id, page as u32, 0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(26.0))
                    .mx_1()
                    .px_2()
                    .cursor_pointer()
                    .overflow_hidden()
                    .when(selected, move |style| {
                        style
                            .bg(rgb(theme.tree_active_bg))
                            .text_color(rgb(theme.tree_active_text))
                    })
                    .when(!selected, move |style| {
                        style
                            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                            .text_color(rgb(theme.text))
                    })
                    .child(tree_img(icon))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(t!(label_key).to_string()),
                    )
                    .on_click(move |_event, _window, cx| {
                        let _ = click_app.update(cx, |app, cx| {
                            app.set_grid_props_page(grid_id, page, cx);
                        });
                    }),
            );
        }

        let body: AnyElement = match self.grid_table_properties.get(&grid_id) {
            None | Some(Loadable::Idle) => div()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new().small())
                .into_any_element(),
            Some(Loadable::Loading) => div()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new().small())
                .into_any_element(),
            Some(Loadable::Failed(error)) => div()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(rgb(theme.danger))
                .child(error.clone())
                .into_any_element(),
            Some(Loadable::Loaded(properties)) => {
                let content: AnyElement = match active {
                    GridPropsPage::Columns => match self.props_column_edits.get(&grid_id) {
                        Some(PropsColumnsEdit::Loading) => div()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().small())
                            .into_any_element(),
                        Some(PropsColumnsEdit::Ready(_)) => {
                            self.render_props_columns_edit(grid_id, weak.clone(), theme)
                        }
                        None => self.render_props_columns_page(grid_id, weak.clone(), properties),
                    },
                    GridPropsPage::Constraints => match self.props_column_edits.get(&grid_id) {
                        Some(PropsColumnsEdit::Loading) => div()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().small())
                            .into_any_element(),
                        Some(PropsColumnsEdit::Ready(_)) => {
                            self.render_props_constraints_edit(grid_id, weak.clone(), theme)
                        }
                        None => {
                            self.render_props_constraints_page(grid_id, weak.clone(), properties)
                        }
                    },
                    GridPropsPage::ForeignKeys => match self.props_column_edits.get(&grid_id) {
                        Some(PropsColumnsEdit::Loading) => div()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().small())
                            .into_any_element(),
                        Some(PropsColumnsEdit::Ready(_)) => {
                            self.render_props_foreign_keys_edit(grid_id, weak.clone(), theme)
                        }
                        None => {
                            self.render_props_foreign_keys_page(grid_id, weak.clone(), properties)
                        }
                    },
                    GridPropsPage::Indexes => match self.props_column_edits.get(&grid_id) {
                        Some(PropsColumnsEdit::Loading) => div()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().small())
                            .into_any_element(),
                        Some(PropsColumnsEdit::Ready(_)) => {
                            self.render_props_indexes_edit(grid_id, weak.clone(), theme)
                        }
                        None => self.render_props_indexes_page(grid_id, weak.clone(), properties),
                    },
                    GridPropsPage::Dependencies => self.render_props_dependencies_page(properties),
                    GridPropsPage::References => self.render_props_references_page(properties),
                    GridPropsPage::Partitions => {
                        // Only MySQL/MariaDB can save a changed `PARTITION BY …` clause; the
                        // other engines keep the page read-only.
                        let editable = self.grid_supports_partition_edit(grid_id, cx);
                        match self.props_column_edits.get(&grid_id) {
                            Some(PropsColumnsEdit::Loading) => div()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .child(Spinner::new().small())
                                .into_any_element(),
                            Some(PropsColumnsEdit::Ready(_)) if editable => {
                                self.render_props_partitions_edit(grid_id, weak.clone(), theme)
                            }
                            _ => self.render_props_partitions_page(
                                grid_id,
                                weak.clone(),
                                properties,
                                editable,
                            ),
                        }
                    }
                    GridPropsPage::Triggers => match self.props_column_edits.get(&grid_id) {
                        Some(PropsColumnsEdit::Loading) => div()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().small())
                            .into_any_element(),
                        Some(PropsColumnsEdit::Ready(_)) => {
                            self.render_props_triggers_edit(grid_id, weak.clone(), theme)
                        }
                        None => self.render_props_triggers_page(grid_id, weak.clone(), properties),
                    },
                    GridPropsPage::Rules => self.render_props_rules_page(properties),
                    GridPropsPage::Policies => self.render_props_policies_page(properties),
                    GridPropsPage::Statistics => self.render_props_statistics_page(properties),
                    GridPropsPage::Privileges => {
                        self.render_props_privileges_page(grid_id, properties, cx)
                    }
                    GridPropsPage::Ddl => self.render_grid_ddl_page(grid_id),
                    GridPropsPage::Virtual => {
                        self.render_props_virtual_page(grid_id, properties, cx)
                    }
                };
                // DBeaver's list toolbar lives at the pane's bottom edge (刷新/保存/撤销 plus
                // the page's row actions and the item count), under the category list as well
                // as the page. The save also answers the page's Ctrl+S.
                let blank_supports_partition_edit = active != GridPropsPage::Partitions
                    || self.grid_supports_partition_edit(grid_id, cx);
                let blank_app = cx.weak_entity();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(self.props_header_form(grid_id, properties, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(list)
                            .child(
                                // The page's blank-area right click opens the same 创建 menu a
                                // row's menu carries, without a delete (a blank has no row).
                                // Pages without object actions (依赖关系 / 权限 / ...) open
                                // nothing rather than an empty menu.
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .min_h(px(0.0))
                                    .overflow_hidden()
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        move |event: &MouseDownEvent, _window, cx| {
                                            let has_actions = matches!(
                                                active,
                                                GridPropsPage::Columns
                                                    | GridPropsPage::Constraints
                                                    | GridPropsPage::ForeignKeys
                                                    | GridPropsPage::Indexes
                                                    | GridPropsPage::Triggers
                                            ) || (active
                                                == GridPropsPage::Partitions
                                                && blank_supports_partition_edit);
                                            if !has_actions {
                                                return;
                                            }
                                            let _ = blank_app.update(cx, |app, cx| {
                                                app.context_menu = Some(ContextMenu {
                                                    target: ContextTarget::PropsPage {
                                                        grid_id,
                                                        page: active,
                                                        row: None,
                                                    },
                                                    position: event.position,
                                                });
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    )
                                    .child(content),
                            ),
                    )
                    .child(self.props_page_bottom_bar(
                        grid_id,
                        active,
                        properties,
                        weak.clone(),
                        theme,
                        cx,
                    ))
                    .into_any_element()
            }
        };

        body
    }

    /// Whether the table's driver can reorder columns (DBeaver's MySQL column reorderer):
    /// MySQL/MariaDB diff a changed column order with `MODIFY ... AFTER`.
    pub(super) fn grid_supports_column_reorder(
        &self,
        grid_id: u64,
        cx: &Context<'_, Self>,
    ) -> bool {
        self.grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .is_some_and(|grid| {
                matches!(
                    grid.read(cx).state.connection.driver_id().as_str(),
                    "mysql" | "mariadb"
                )
            })
    }

    /// Whether the table's driver can save a changed `PARTITION BY …` clause: only MySQL/
    /// MariaDB diff the partitioning; the other engines expose it read-only.
    pub(super) fn grid_supports_partition_edit(
        &self,
        grid_id: u64,
        cx: &Context<'_, Self>,
    ) -> bool {
        self.grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .is_some_and(|grid| {
                matches!(
                    grid.read(cx).state.connection.driver_id().as_str(),
                    "mysql" | "mariadb"
                )
            })
    }

    /// The 列 page: DBeaver's column grid (列名/#/数据类型/标识/排序规则/非空/默认值/注释).
    /// The widths here must stay in step with the hand-built cells below (unlike the other
    /// 属性 pages this one does not go through `props_grid`), or every header lands over the
    /// wrong cell — the header row must not run out before the body does. A row's right click
    /// opens the 创建/删除 menu; 删除 names the clicked row through the pending action.
    fn render_props_columns_page(
        &self,
        grid_id: u64,
        weak: WeakEntity<AppView>,
        properties: &dbear_core::TableProperties,
    ) -> AnyElement {
        let theme = self.theme;
        let menu_app = weak;
        let columns = [
            (t!("grid.columns.name").to_string(), 220.0),
            ("#".to_string(), 36.0),
            (t!("grid.columns.type").to_string(), 170.0),
            (t!("grid.props.col_identity").to_string(), 48.0),
            (t!("grid.props.col_collation").to_string(), 100.0),
            (t!("grid.props.col_not_null").to_string(), 48.0),
            // Wide enough for a full `nextval('…'::regclass)` so the value is not cut short.
            (t!("grid.props.col_default").to_string(), 280.0),
            (t!("grid.columns.comment").to_string(), 0.0),
        ];
        let mut page = div()
            .id("props-columns-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        page = page.child(Self::props_header_row(theme, &columns));
        for (row, column) in properties.columns.iter().enumerate() {
            let row_menu = menu_app.clone();
            let identity = !column.identity.is_empty() || column.auto_increment;
            page = page.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .h(px(22.0))
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(theme.grid_line))
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_mouse_down(
                        MouseButton::Right,
                        move |event: &MouseDownEvent, _window, cx| {
                            let _ = row_menu.update(cx, |app, cx| {
                                app.context_menu = Some(ContextMenu {
                                    target: ContextTarget::PropsPage {
                                        grid_id,
                                        page: GridPropsPage::Columns,
                                        row: Some((PropsEditSection::Columns, row)),
                                    },
                                    position: event.position,
                                });
                                cx.notify();
                            });
                            cx.stop_propagation();
                        },
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(220.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(tree_img(super::sidebar::column_type_icon(
                                &column.data_type,
                            )))
                            .child(column.name.clone()),
                    )
                    .child(Self::props_cell(
                        theme,
                        column.ordinal.to_string(),
                        36.0,
                        true,
                    ))
                    .child(Self::props_cell(
                        theme,
                        column.data_type.clone(),
                        170.0,
                        true,
                    ))
                    .child(Self::props_check_cell(theme, identity, 48.0))
                    .child(Self::props_cell(
                        theme,
                        column.collation.clone(),
                        100.0,
                        true,
                    ))
                    .child(Self::props_check_cell(theme, !column.nullable, 48.0))
                    .child(Self::props_cell(
                        theme,
                        column.default.clone(),
                        280.0,
                        false,
                    ))
                    .child(Self::props_cell(theme, column.comment.clone(), 0.0, true)),
            );
        }
        page.into_any_element()
    }

    /// The 约束 page: primary/unique/check/exclude constraints in DBeaver's columns.
    fn render_props_constraints_page(
        &self,
        _grid_id: u64,
        _weak: WeakEntity<AppView>,
        properties: &dbear_core::TableProperties,
    ) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .constraints
            .iter()
            .map(|constraint| {
                (
                    "icons/dbeaver/constraint.svg",
                    vec![
                        constraint.name.clone(),
                        "—".to_string(),
                        constraint.owner.clone(),
                        constraint.kind.clone(),
                        constraint.expression.clone(),
                        constraint.comment.clone(),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 160.0),
                (t!("grid.props.col_attribute").to_string(), 55.0),
                (t!("grid.props.col_owner").to_string(), 90.0),
                (t!("grid.props.col_type").to_string(), 85.0),
                (t!("grid.props.col_expression").to_string(), 0.0),
                (t!("grid.columns.comment").to_string(), 100.0),
            ],
            rows,
        )
        .into_any_element()
    }

    /// The 外键 page: outgoing foreign keys in DBeaver's columns.
    fn render_props_foreign_keys_page(
        &self,
        _grid_id: u64,
        _weak: WeakEntity<AppView>,
        properties: &dbear_core::TableProperties,
    ) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .foreign_keys
            .iter()
            .map(Self::props_foreign_key_row)
            .collect::<Vec<_>>();
        Self::props_foreign_key_grid(theme, rows).into_any_element()
    }

    /// The 参考 page: foreign keys that point at this table.
    fn render_props_references_page(&self, properties: &dbear_core::TableProperties) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .references
            .iter()
            .map(Self::props_foreign_key_row)
            .collect::<Vec<_>>();
        Self::props_foreign_key_grid(theme, rows)
    }

    fn props_foreign_key_row(key: &dbear_core::PropertyForeignKey) -> (&'static str, Vec<String>) {
        (
            "icons/dbeaver/foreign_key.svg",
            vec![
                key.name.clone(),
                "—".to_string(),
                key.owner.clone(),
                key.kind.clone(),
                key.referenced_constraint.clone(),
                key.referenced_entity.clone(),
                key.match_type.clone(),
                key.delete_rule.clone(),
                key.update_rule.clone(),
            ],
        )
    }

    fn props_foreign_key_grid(theme: Theme, rows: Vec<(&'static str, Vec<String>)>) -> AnyElement {
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 140.0),
                (t!("grid.props.col_attribute").to_string(), 45.0),
                (t!("grid.props.col_owner").to_string(), 80.0),
                (t!("grid.props.col_type").to_string(), 90.0),
                (t!("grid.props.col_referenced").to_string(), 100.0),
                (t!("grid.props.col_referenced_entity").to_string(), 90.0),
                (t!("grid.props.col_match_type").to_string(), 55.0),
                (t!("grid.props.col_delete_rule").to_string(), 60.0),
                (t!("grid.props.col_update_rule").to_string(), 0.0),
            ],
            rows,
        )
    }

    /// The 索引 page: every declared index in DBeaver's columns.
    fn render_props_indexes_page(
        &self,
        _grid_id: u64,
        _weak: WeakEntity<AppView>,
        properties: &dbear_core::TableProperties,
    ) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .indexes
            .iter()
            .map(|index| {
                let columns = index
                    .columns
                    .iter()
                    .map(|column| column.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                let operator_classes = index
                    .columns
                    .iter()
                    .map(|column| column.operator_class.clone())
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                let descending = index.columns.iter().any(|column| column.descending);
                (
                    "icons/dbeaver/index.svg",
                    vec![
                        index.name.clone(),
                        columns,
                        index.table.clone(),
                        if descending {
                            "DESC".to_string()
                        } else {
                            "—".to_string()
                        },
                        match index.nullable {
                            Some(true) => "✓".to_string(),
                            Some(false) => "—".to_string(),
                            None => "—".to_string(),
                        },
                        if index.unique {
                            "✓".to_string()
                        } else {
                            "—".to_string()
                        },
                        operator_classes,
                        index.predicate.clone(),
                        index
                            .size_bytes
                            .map(Self::format_props_bytes)
                            .unwrap_or_default(),
                        index.method.clone(),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_index_name").to_string(), 130.0),
                (t!("grid.props.col_columns").to_string(), 80.0),
                (t!("grid.props.col_table").to_string(), 70.0),
                (t!("grid.props.col_ascending").to_string(), 40.0),
                (t!("grid.props.col_nullable").to_string(), 50.0),
                (t!("grid.props.col_unique").to_string(), 40.0),
                (t!("grid.props.col_operator_class").to_string(), 60.0),
                (t!("grid.props.col_predicate").to_string(), 80.0),
                (t!("grid.props.col_relative_size").to_string(), 50.0),
                (t!("grid.props.col_access_method").to_string(), 50.0),
            ],
            rows,
        )
        .into_any_element()
    }

    /// The 触发器 page: DBeaver's trigger grid.
    fn render_props_triggers_page(
        &self,
        _grid_id: u64,
        _weak: WeakEntity<AppView>,
        properties: &dbear_core::TableProperties,
    ) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .triggers
            .iter()
            .map(|trigger| {
                (
                    "icons/dbeaver/trigger.svg",
                    vec![
                        trigger.name.clone(),
                        trigger.timing.clone(),
                        trigger.manipulation.clone(),
                        trigger.kind.clone(),
                        trigger.columns.clone(),
                        trigger.enabled.clone(),
                        trigger.object_id.clone(),
                        trigger.when_expression.clone(),
                        trigger.function.clone(),
                        trigger.description.clone(),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 140.0),
                (t!("grid.props.col_timing").to_string(), 45.0),
                (t!("grid.props.col_manipulation").to_string(), 70.0),
                (t!("grid.props.col_type").to_string(), 50.0),
                (t!("grid.props.col_columns").to_string(), 55.0),
                (t!("grid.props.col_enabled").to_string(), 50.0),
                (t!("grid.props.col_object_id").to_string(), 50.0),
                (t!("grid.props.col_when").to_string(), 90.0),
                (t!("grid.props.col_function").to_string(), 80.0),
                (t!("grid.props.col_description").to_string(), 0.0),
            ],
            rows,
        )
        .into_any_element()
    }

    /// The 依赖关系 page: the table's own attributes/constraints/indexes plus the sequences and
    /// TOAST relation it owns.
    fn render_props_dependencies_page(
        &self,
        properties: &dbear_core::TableProperties,
    ) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .dependencies
            .iter()
            .map(|dependency| {
                (
                    "icons/dbeaver/attribute.svg",
                    vec![
                        dependency.name.clone(),
                        dependency.kind.clone(),
                        dependency.table.clone(),
                        dependency.schema.clone(),
                        dependency.object.clone(),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 160.0),
                (t!("grid.props.col_type").to_string(), 90.0),
                (t!("grid.props.col_table").to_string(), 100.0),
                (t!("grid.props.col_schema").to_string(), 70.0),
                (t!("grid.props.col_object").to_string(), 0.0),
            ],
            rows,
        )
    }

    /// The 分区 page: the table's partitions, as DBeaver lists them. `editable` (MySQL/MariaDB)
    /// puts the 编辑 entry into the pane's bottom bar.
    fn render_props_partitions_page(
        &self,
        _grid_id: u64,
        _weak: WeakEntity<AppView>,
        properties: &dbear_core::TableProperties,
        _editable: bool,
    ) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .partitions
            .iter()
            .map(|partition| {
                (
                    "icons/dbeaver/partition.svg",
                    vec![
                        partition.name.clone(),
                        partition.parent.clone(),
                        partition.object_id.clone(),
                        partition.owner.clone(),
                        partition.extra_options.clone(),
                        partition.description.clone(),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_table").to_string(), 140.0),
                (t!("grid.props.col_partition_parent").to_string(), 130.0),
                (t!("grid.props.col_object_id").to_string(), 70.0),
                (t!("grid.props.col_owner").to_string(), 90.0),
                (t!("grid.props.col_extra_options").to_string(), 150.0),
                (t!("grid.props.col_description").to_string(), 0.0),
            ],
            rows,
        )
        .into_any_element()
    }

    /// The 规则 page: rewrite rules in DBeaver's columns.
    fn render_props_rules_page(&self, properties: &dbear_core::TableProperties) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .rules
            .iter()
            .map(|rule| {
                (
                    "icons/dbeaver/constraint.svg",
                    vec![
                        rule.name.clone(),
                        rule.object_id.clone(),
                        rule.kind.clone(),
                        rule.enabled.clone(),
                        if rule.instead {
                            "✓".to_string()
                        } else {
                            "—".to_string()
                        },
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 160.0),
                (t!("grid.props.col_object_id").to_string(), 70.0),
                (t!("grid.props.col_type").to_string(), 70.0),
                (t!("grid.props.col_enabled").to_string(), 70.0),
                (t!("grid.props.col_instead").to_string(), 0.0),
            ],
            rows,
        )
    }

    /// The Policies page: row-level security policies.
    fn render_props_policies_page(&self, properties: &dbear_core::TableProperties) -> AnyElement {
        let theme = self.theme;
        let rows = properties
            .policies
            .iter()
            .map(|policy| {
                (
                    "icons/lock.svg",
                    vec![
                        policy.name.clone(),
                        policy.roles.clone(),
                        policy.kind.clone(),
                        policy.event.clone(),
                        policy.using.clone(),
                        policy.with_check.clone(),
                    ],
                )
            })
            .collect::<Vec<_>>();
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 140.0),
                (t!("grid.props.col_roles").to_string(), 100.0),
                (t!("grid.props.col_type").to_string(), 80.0),
                (t!("grid.props.col_event").to_string(), 60.0),
                (t!("grid.props.col_using").to_string(), 150.0),
                (t!("grid.props.col_with_check").to_string(), 0.0),
            ],
            rows,
        )
    }

    /// The Statistics page: DBeaver's name/value rows.
    fn render_props_statistics_page(&self, properties: &dbear_core::TableProperties) -> AnyElement {
        let theme = self.theme;
        let statistics = &properties.statistics;
        let mut rows: Vec<(&'static str, Vec<String>)> = Vec::new();
        if let Some(value) = statistics.row_estimate {
            rows.push((
                "",
                vec![t!("grid.props.stats_rows").to_string(), value.to_string()],
            ));
        }
        if let Some(value) = statistics.disk_space {
            rows.push((
                "",
                vec![
                    t!("grid.props.stats_disk").to_string(),
                    Self::format_props_bytes(value),
                ],
            ));
        }
        if let Some(value) = statistics.relative_size {
            rows.push((
                "",
                vec![
                    t!("grid.props.stats_relative").to_string(),
                    Self::format_props_bytes(value),
                ],
            ));
        }
        Self::props_grid(
            theme,
            &[
                (t!("grid.props.col_name").to_string(), 200.0),
                (t!("grid.props.col_value").to_string(), 0.0),
            ],
            rows,
        )
    }

    /// The 权限 page. PostgreSQL renders DBeaver's split layout: a role list on the left (every
    /// server role plus PUBLIC, bold when it holds grants) and, for the selected role, a
    /// privilege checklist with 全部授权/全部撤销 — clicking a checkbox or button grants/revokes
    /// at once. Other engines keep the read-only grant grid.
    fn render_props_privileges_page(
        &self,
        grid_id: u64,
        properties: &dbear_core::TableProperties,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(Loadable::Loaded(roles)) = self.grid_props_roles.get(&grid_id) else {
            return Self::props_grid(
                theme,
                &[
                    (t!("grid.props.col_grantee").to_string(), 150.0),
                    (t!("grid.props.col_permission").to_string(), 120.0),
                    (t!("grid.props.col_with_grant").to_string(), 80.0),
                    (t!("grid.props.col_with_hierarchy").to_string(), 0.0),
                ],
                properties
                    .privileges
                    .iter()
                    .map(|privilege| {
                        (
                            "icons/dbeaver/user.svg",
                            vec![
                                privilege.grantee.clone(),
                                privilege.privilege.clone(),
                                if privilege.grantable {
                                    "✓".to_string()
                                } else {
                                    "—".to_string()
                                },
                                if privilege.hierarchy {
                                    "✓".to_string()
                                } else {
                                    "—".to_string()
                                },
                            ],
                        )
                    })
                    .collect::<Vec<_>>(),
            );
        };

        let selected: Option<String> = self.grid_props_role.get(&grid_id).cloned().flatten();
        // The grantees the table carries grants for (the bold roles of DBeaver's list).
        let grantees: std::collections::HashSet<&str> = properties
            .privileges
            .iter()
            .map(|privilege| privilege.grantee.as_str())
            .collect();
        let granted = |privilege: &str| {
            properties.privileges.iter().any(|entry| {
                Some(entry.grantee.as_str()) == selected.as_deref() && entry.privilege == privilege
            })
        };
        let grantable = |privilege: &str| {
            properties.privileges.iter().any(|entry| {
                Some(entry.grantee.as_str()) == selected.as_deref()
                    && entry.privilege == privilege
                    && entry.grantable
            })
        };

        // The left role list: one row per role, selectable like DBeaver's filtered navigator tree.
        let mut list = div()
            .id(SharedString::from(format!("props-roles-{grid_id}")))
            .flex_none()
            .w(px(180.0))
            .flex()
            .flex_col()
            .py_1()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(theme.border))
            .text_size(px(12.0));
        if roles.is_empty() {
            list = list.child(
                div()
                    .p_2()
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.props.roles_empty").to_string()),
            );
        }
        for role in roles {
            let selected_role = selected.as_deref() == Some(role.as_str());
            let has_grants = grantees.contains(role.as_str());
            let click_app = cx.weak_entity();
            let row_role = role.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!(
                        "props-role-{grid_id}-{}",
                        row_role
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(26.0))
                    .mx_1()
                    .px_2()
                    .cursor_pointer()
                    .overflow_hidden()
                    .when(selected_role, move |style| {
                        style
                            .bg(rgb(theme.tree_active_bg))
                            .text_color(rgb(theme.tree_active_text))
                    })
                    .when(!selected_role, move |style| {
                        style
                            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                            .text_color(rgb(theme.text))
                    })
                    .child(tree_img("icons/dbeaver/user.svg"))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .when(has_grants, |style| style.font_weight(FontWeight::BOLD))
                            .child(role.clone()),
                    )
                    .on_click(move |_event, _window, cx| {
                        let _ = click_app.update(cx, |app, cx| {
                            app.grid_props_role.insert(grid_id, Some(row_role.clone()));
                            cx.notify();
                        });
                    }),
            );
        }

        // The right panel: the selected role's checklist, the two batch buttons and the object
        // name — DBeaver's permission table, buttons and read-only text.
        let privileges = match selected.clone() {
            None => div()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(rgb(theme.text_muted))
                .child(t!("grid.props.select_role").to_string()),
            Some(grantee) => {
                let mut panel = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0));
                let mut table = div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .text_size(px(12.0))
                    .child(Self::props_header_row(
                        theme,
                        &[
                            (t!("grid.props.col_permission").to_string(), 150.0),
                            (t!("grid.props.col_with_grant").to_string(), 90.0),
                            (t!("grid.props.col_with_hierarchy").to_string(), 0.0),
                        ],
                    ));
                for privilege in properties.privilege_types.iter() {
                    let checked = granted(privilege);
                    let click_app = cx.weak_entity();
                    let action = if checked {
                        dbear_core::PrivilegeAction::Revoke
                    } else {
                        dbear_core::PrivilegeAction::Grant
                    };
                    let row_privilege = privilege.clone();
                    let row_grantee = grantee.clone();
                    table = table.child(
                        div()
                            .id(SharedString::from(format!(
                                "props-privilege-{grid_id}-{row_privilege}"
                            )))
                            .flex()
                            .flex_row()
                            .flex_none()
                            .h(px(24.0))
                            .items_center()
                            .border_b_1()
                            .border_color(rgb(theme.grid_line))
                            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                            .cursor_pointer()
                            .on_click(move |_event, _window, cx| {
                                let _ = click_app.update(cx, |app, cx| {
                                    app.apply_props_privilege(
                                        grid_id,
                                        &row_grantee,
                                        &[(action, row_privilege.clone())],
                                        cx,
                                    );
                                });
                            })
                            .child(Self::props_check_cell(theme, checked, 26.0))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(124.0))
                                    .px_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(privilege.clone()),
                            )
                            .child(Self::props_cell(
                                theme,
                                if grantable(privilege) {
                                    "X".to_string()
                                } else {
                                    String::new()
                                },
                                90.0,
                                true,
                            ))
                            .child(Self::props_cell(theme, String::new(), 0.0, true)),
                    );
                }
                panel = panel.child(table);

                // 全部授权 / 全部撤销: one batched GRANT / REVOKE per press.
                let grant_app = cx.weak_entity();
                let revoke_app = cx.weak_entity();
                let types = properties.privilege_types.clone();
                let revoke_types = properties.privilege_types.clone();
                let grantee_for_grant = grantee.clone();
                let grantee_for_revoke = grantee.clone();
                panel = panel.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .py_2()
                        .child(
                            div()
                                .id(SharedString::from(format!("props-grant-all-{grid_id}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .h(px(22.0))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text))
                                .border_1()
                                .border_color(rgb(theme.button_border))
                                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                .on_click(move |_event, _window, cx| {
                                    let actions = types
                                        .iter()
                                        .map(|privilege| {
                                            (dbear_core::PrivilegeAction::Grant, privilege.clone())
                                        })
                                        .collect::<Vec<_>>();
                                    let _ = grant_app.update(cx, |app, cx| {
                                        app.apply_props_privilege(
                                            grid_id,
                                            &grantee_for_grant,
                                            &actions,
                                            cx,
                                        );
                                    });
                                })
                                .child(t!("grid.props.grant_all").to_string()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("props-revoke-all-{grid_id}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .h(px(22.0))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text))
                                .border_1()
                                .border_color(rgb(theme.button_border))
                                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                .on_click(move |_event, _window, cx| {
                                    let actions = revoke_types
                                        .iter()
                                        .map(|privilege| {
                                            (dbear_core::PrivilegeAction::Revoke, privilege.clone())
                                        })
                                        .collect::<Vec<_>>();
                                    let _ = revoke_app.update(cx, |app, cx| {
                                        app.apply_props_privilege(
                                            grid_id,
                                            &grantee_for_revoke,
                                            &actions,
                                            cx,
                                        );
                                    });
                                })
                                .child(t!("grid.props.revoke_all").to_string()),
                        ),
                );

                // The selected object's name, filling the rest like DBeaver's read-only text.
                let object = if properties.schema.is_empty() {
                    properties.name.clone()
                } else {
                    format!("{}.{}", properties.schema, properties.name)
                };
                panel = panel.child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .mt_1()
                        .p_2()
                        .border_1()
                        .border_color(rgb(theme.border))
                        .bg(rgb(theme.input_bg))
                        .text_color(rgb(theme.text))
                        .child(object),
                );
                panel
            }
        };

        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(list)
            .child(privileges.flex_1().min_w(px(0.0)))
            .into_any_element()
    }

    /// The 虚拟 page (DBeaver's Virtual Structure page): client-side virtual unique keys and
    /// virtual foreign keys remembered per table, plus the incoming virtual references derived from
    /// other tables' virtual foreign keys. Virtual expression columns are not implemented.
    fn render_props_virtual_page(
        &self,
        grid_id: u64,
        _properties: &dbear_core::TableProperties,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let (structure, incoming) = {
            let Some(grid) = self
                .grids
                .iter()
                .find(|grid| grid.read(cx).state.id == grid_id)
            else {
                return div().into_any_element();
            };
            let grid = grid.read(cx);
            let key = grid_virtual::virtual_structure_key_for_state(&grid.state);
            let structure = key
                .as_ref()
                .and_then(|key| self.grid_virtual_structures.get(key).cloned())
                .unwrap_or_default();
            let mut incoming: Vec<(String, dbear_config::VirtualForeignKey)> = Vec::new();
            if let Some(key) = key.as_ref()
                && let Some((prefix, _)) = key.rsplit_once('\u{1f}')
            {
                for (other_key, other) in &self.grid_virtual_structures {
                    if other_key == key {
                        continue;
                    }
                    let Some((other_prefix, other_table)) = other_key.rsplit_once('\u{1f}') else {
                        continue;
                    };
                    if other_prefix != prefix {
                        continue;
                    }
                    for vfk in &other.foreign_keys {
                        let Some(def) = grid_virtual::virtual_foreign_key_def(vfk) else {
                            continue;
                        };
                        if grid_references::fk_references_table(&def, &grid.state.table) {
                            incoming.push((other_table.to_string(), vfk.clone()));
                        }
                    }
                }
            }
            (structure, incoming)
        };
        let labels = |columns: &[(&str, f32)]| {
            columns
                .iter()
                .map(|(key, width)| (t!(*key).to_string(), *width))
                .collect::<Vec<_>>()
        };
        let section_header = |title_key: &str, action: Option<AnyElement>| {
            let mut header = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(t!(title_key).to_string()),
                )
                .child(div().flex_1());
            if let Some(action) = action {
                header = header.child(action);
            }
            header
        };

        let column_rows = structure
            .columns
            .iter()
            .map(|column| {
                (
                    "icons/function.svg",
                    vec![column.name.clone(), column.expression.clone()],
                )
            })
            .collect::<Vec<_>>();
        let columns_section = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(0.0))
            .child(section_header(
                "grid.props.virtual_columns",
                Some(
                    ui::plain_button(
                        "props-virtual-columns",
                        t!("grid.virtual.edit_columns").to_string(),
                        true,
                        theme,
                        cx.listener(move |this, _event, _window, cx| {
                            this.start_virtual_columns_dialog(grid_id, cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ),
            ))
            .child(Self::props_grid(
                theme,
                &labels(&[
                    ("grid.props.col_name", 90.0),
                    ("grid.props.col_expression", 0.0),
                ]),
                column_rows,
            ));
        let key_rows = structure
            .unique_keys
            .iter()
            .map(|key| {
                (
                    "icons/dbeaver/key.svg",
                    vec![key.name.clone(), key.columns.join(", ")],
                )
            })
            .collect::<Vec<_>>();
        let keys_section = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(0.0))
            .child(section_header(
                "grid.props.virtual_unique_keys",
                Some(
                    ui::plain_button(
                        "props-virtual-keys",
                        t!("grid.virtual.edit_keys").to_string(),
                        true,
                        theme,
                        cx.listener(move |this, _event, _window, cx| {
                            this.start_virtual_keys_dialog(grid_id, cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ),
            ))
            .child(Self::props_grid(
                theme,
                &labels(&[
                    ("grid.props.col_key_name", 90.0),
                    ("grid.props.col_columns", 0.0),
                ]),
                key_rows,
            ));
        let fk_rows = structure
            .foreign_keys
            .iter()
            .map(|fk| {
                (
                    "icons/dbeaver/foreign_key.svg",
                    vec![
                        fk.name.clone(),
                        fk.referenced_table.clone(),
                        fk.columns.join(", "),
                        fk.referenced_columns.join(", "),
                    ],
                )
            })
            .collect::<Vec<_>>();
        let fks_section = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(0.0))
            .child(section_header(
                "grid.props.virtual_foreign_keys",
                Some(
                    ui::plain_button(
                        "props-virtual-fks",
                        t!("grid.virtual.edit_fks").to_string(),
                        true,
                        theme,
                        cx.listener(move |this, _event, _window, cx| {
                            this.start_virtual_fk_dialog(grid_id, cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ),
            ))
            .child(Self::props_grid(
                theme,
                &labels(&[
                    ("grid.props.col_name", 64.0),
                    ("grid.props.col_target_table", 92.0),
                    ("grid.props.col_columns", 86.0),
                    ("grid.props.col_referenced", 0.0),
                ]),
                fk_rows,
            ));
        let reference_rows = incoming
            .iter()
            .map(|(table, fk)| {
                (
                    "icons/dbeaver/foreign_key.svg",
                    vec![
                        table.clone(),
                        fk.columns.join(", "),
                        fk.referenced_columns.join(", "),
                    ],
                )
            })
            .collect::<Vec<_>>();
        let references_section = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(0.0))
            .child(section_header("grid.props.virtual_references", None))
            .child(Self::props_grid(
                theme,
                &labels(&[
                    ("grid.props.col_source_table", 96.0),
                    ("grid.props.col_columns", 86.0),
                    ("grid.props.col_referenced", 0.0),
                ]),
                reference_rows,
            ));
        div()
            .id("props-virtual")
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .p_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(columns_section)
                    .child(keys_section),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(fks_section)
                    .child(references_section),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.props.virtual_hint").to_string()),
            )
            .into_any_element()
    }

    /// DBeaver's table header form: name/schema/owner/description/RLS/partition/object id.
    /// PostgreSQL renders it editable — the four fields and the RLS switch stage into a draft
    /// (see [`Self::save_props_header`]), and 保存/重置 appear while the draft differs from the
    /// server. Other engines keep the read-only form.
    fn props_header_form(
        &self,
        grid_id: u64,
        properties: &dbear_core::TableProperties,
        cx: &Context<'_, Self>,
    ) -> Div {
        let theme = self.theme;
        let form = self.grid_props_header.get(&grid_id);
        let dirty = form.is_some_and(|form| form.is_dirty(cx));
        let column = |children: Vec<Div>| {
            let mut column = div().flex().flex_col().gap_2().flex_1().min_w(px(0.0));
            for child in children {
                column = column.child(child);
            }
            column
        };
        // One editable field: the label plus the draft's input. The input fills the field box the
        // read-only variant draws, so switching an engine between the two keeps the geometry;
        // 描述 gets the taller box (its multi-line textarea wraps inside it).
        let input_field = |label: String, input: &Entity<TextInput>, height: f32| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_none()
                .child(
                    div()
                        .flex_none()
                        .w(px(70.0))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(height))
                        .min_h(px(height))
                        .overflow_hidden()
                        .child(input.clone()),
                )
        };
        // One checkbox + label of the RLS switch; the draft's copy is clickable.
        let rls_content = |checked: bool| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(Self::props_checkbox(theme, checked))
                .child(t!("grid.props.rls").to_string())
        };
        let rls_check: AnyElement = match form {
            Some(form) => {
                let app = cx.weak_entity();
                rls_content(form.row_level_security)
                    .id(ui::grid_element_id(b"phrl", grid_id, 0, 0))
                    .cursor_pointer()
                    .on_click(move |_event, _window, cx| {
                        let _ = app.update(cx, |app, cx| {
                            if let Some(form) = app.grid_props_header.get_mut(&grid_id) {
                                form.row_level_security = !form.row_level_security;
                            }
                            cx.notify();
                        });
                    })
                    .into_any_element()
            }
            None => rls_content(properties.row_level_security).into_any_element(),
        };
        let name_field = match form {
            Some(form) => input_field(t!("grid.props.table_name").to_string(), &form.name, 24.0),
            None => Self::props_form_field(
                theme,
                t!("grid.props.table_name").to_string(),
                properties.name.clone(),
                24.0,
            ),
        };
        let description_field = match form {
            Some(form) => input_field(
                t!("grid.props.description").to_string(),
                &form.description,
                52.0,
            ),
            None => Self::props_form_field(
                theme,
                t!("grid.props.description").to_string(),
                properties.description.clone(),
                52.0,
            ),
        };
        let tablespace_field = match form {
            Some(form) => input_field(
                t!("grid.props.tablespace").to_string(),
                &form.tablespace,
                24.0,
            ),
            None => Self::props_form_field(
                theme,
                t!("grid.props.tablespace").to_string(),
                properties.tablespace.clone(),
                24.0,
            ),
        };
        let owner_field = match form {
            Some(form) => input_field(t!("grid.props.owner").to_string(), &form.owner, 24.0),
            None => Self::props_form_field(
                theme,
                t!("grid.props.owner").to_string(),
                properties.owner.clone(),
                24.0,
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .flex_none()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(theme.border))
            .text_size(px(12.0))
            .when(dirty, |style| {
                let app = cx.weak_entity();
                let reset_app = cx.weak_entity();
                style.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id(ui::grid_element_id(b"phsv", grid_id, 0, 0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .h(px(20.0))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.brand))
                                .border_1()
                                .border_color(rgb(theme.brand))
                                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                .on_click(move |_event, _window, cx| {
                                    let _ = app
                                        .update(cx, |app, cx| app.save_props_header(grid_id, cx));
                                })
                                .child(t!("common.save").to_string()),
                        )
                        .child(
                            div()
                                .id(ui::grid_element_id(b"phrs", grid_id, 0, 0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .h(px(20.0))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text_muted))
                                .border_1()
                                .border_color(rgb(theme.border))
                                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                .on_click(move |_event, _window, cx| {
                                    let _ = reset_app
                                        .update(cx, |app, cx| app.reset_props_header(grid_id, cx));
                                })
                                .child(t!("form.reset").to_string()),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .child(column(vec![name_field, description_field]))
                    .child(column(vec![
                        tablespace_field,
                        owner_field,
                        Self::props_form_field(
                            theme,
                            t!("grid.props.partition_key").to_string(),
                            properties.partition_key.clone(),
                            24.0,
                        ),
                    ]))
                    .child(column(vec![
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(rls_check)
                            .child(Self::props_form_check(
                                theme,
                                t!("grid.props.partitioned").to_string(),
                                properties.partitioned,
                            )),
                        Self::props_form_field(
                            theme,
                            t!("grid.props.extra_options").to_string(),
                            properties.extra_options.clone(),
                            24.0,
                        ),
                        Self::props_form_field(
                            theme,
                            t!("grid.props.object_id").to_string(),
                            properties.object_id.clone(),
                            24.0,
                        ),
                    ])),
            )
    }

    /// One label + read-only field of the header form.
    fn props_form_field(theme: Theme, label: String, value: String, height: f32) -> Div {
        let multiline = height > 30.0;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_none()
            .child(
                div()
                    .flex_none()
                    .w(px(70.0))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(height))
                    .min_h(px(height))
                    .px_2()
                    .flex()
                    .when(multiline, |style| style.items_start().py_1())
                    .when(!multiline, |style| style.items_center())
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.input_bg))
                    .text_color(rgb(theme.text))
                    .when(!multiline, |style| style.whitespace_nowrap())
                    .child(value),
            )
    }

    /// One checkbox + label of the header form.
    fn props_form_check(theme: Theme, label: String, checked: bool) -> Div {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(Self::props_checkbox(theme, checked))
            .child(label)
    }

    pub(super) fn props_checkbox(theme: Theme, checked: bool) -> Div {
        let checkbox = div()
            .flex_none()
            .w(px(13.0))
            .h(px(13.0))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(rgb(theme.button_border))
            .bg(rgb(theme.input_bg));
        if checked {
            checkbox.child(
                svg()
                    .path("icons/check.svg")
                    .w(px(10.0))
                    .h(px(10.0))
                    .text_color(rgb(theme.brand)),
            )
        } else {
            checkbox
        }
    }

    /// A checkbox cell of a metadata grid.
    fn props_check_cell(theme: Theme, checked: bool, width: f32) -> Div {
        let cell = if width > 0.0 {
            div().flex_none().w(px(width))
        } else {
            div().flex_1().min_w(px(0.0))
        };
        cell.px_2()
            .flex()
            .items_center()
            .child(Self::props_checkbox(theme, checked))
    }

    /// A human-readable byte count (`32.0 KB`) for the statistics and index size cells.
    fn format_props_bytes(bytes: u64) -> String {
        const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
        let mut value = bytes as f64;
        let mut unit = 0;
        while value >= 1024.0 && unit < UNITS.len() - 1 {
            value /= 1024.0;
            unit += 1;
        }
        if unit == 0 {
            format!("{bytes} B")
        } else {
            format!("{value:.1} {}", UNITS[unit])
        }
    }

    /// One metadata cell: a fixed or stretching column of text (`muted` dims it like DBeaver's
    /// non-name columns).
    pub(super) fn props_cell(theme: Theme, text: String, width: f32, muted: bool) -> Div {
        let cell = if width > 0.0 {
            div().flex_none().w(px(width))
        } else {
            div().flex_1().min_w(px(0.0))
        };
        cell.px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .when(muted, |style| style.text_color(rgb(theme.text_muted)))
            .child(text)
    }

    /// A metadata grid's header row: `(label, width)` pairs (`0.0` = stretch).
    pub(super) fn props_header_row(theme: Theme, columns: &[(String, f32)]) -> Div {
        let mut header = div()
            .flex()
            .flex_row()
            .flex_none()
            .h(px(24.0))
            .items_center()
            .bg(rgb(theme.header_bg))
            .text_color(rgb(theme.text_muted))
            .border_b_1()
            .border_color(rgb(theme.border));
        for (label, width) in columns {
            let cell = if *width > 0.0 {
                div().flex_none().w(px(*width))
            } else {
                div().flex_1().min_w(px(0.0))
            };
            header = header.child(
                cell.px_2()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(label.clone()),
            );
        }
        header
    }

    /// A metadata grid: the header row plus `(icon, cells…)` rows of the given widths
    /// (`0.0` = stretch). The first column carries the icon, the rest render muted.
    fn props_grid(
        theme: Theme,
        columns: &[(String, f32)],
        rows: Vec<(&'static str, Vec<String>)>,
    ) -> AnyElement {
        let mut page = div()
            .id("props-grid-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        page = page.child(Self::props_header_row(theme, columns));
        if rows.is_empty() {
            return page
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .py_8()
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.props.no_items").to_string()),
                )
                .into_any_element();
        }
        for (icon, cells) in rows {
            let mut row = div()
                .flex()
                .flex_row()
                .flex_none()
                .h(px(22.0))
                .items_center()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)));
            for (position, (_label, width)) in columns.iter().enumerate() {
                let text = cells.get(position).cloned().unwrap_or_default();
                if position == 0 {
                    let mut first = div()
                        .flex_none()
                        .w(px(*width))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .overflow_hidden()
                        .whitespace_nowrap();
                    if !icon.is_empty() {
                        first = first.child(tree_img(icon));
                    }
                    row = row.child(first.child(text));
                } else {
                    let cell = if *width > 0.0 {
                        div().flex_none().w(px(*width))
                    } else {
                        div().flex_1().min_w(px(0.0))
                    };
                    row = row.child(
                        cell.px_2()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(rgb(theme.text_muted))
                            .child(text),
                    );
                }
            }
            page = page.child(row);
        }
        page.into_any_element()
    }

    /// The DDL sub-tab: the table's `CREATE` statement, from the driver's backup metadata.
    fn render_grid_ddl_page(&self, grid_id: u64) -> AnyElement {
        let theme = self.theme;
        match self.grid_ddl.get(&grid_id) {
            None | Some(Loadable::Idle) => div().into_any_element(),
            Some(Loadable::Loading) => div()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new().small())
                .into_any_element(),
            Some(Loadable::Failed(error)) => div()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(rgb(theme.danger))
                .child(error.clone())
                .into_any_element(),
            Some(Loadable::Loaded(ddl)) => {
                if ddl.trim().is_empty() {
                    return div()
                        .id(SharedString::from(format!("grid-ddl-page-{grid_id}")))
                        .flex_1()
                        .min_h(px(0.0))
                        .p_2()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.ddl_unavailable").to_string())
                        .into_any_element();
                }
                match self.grid_ddl_editors.get(&grid_id).cloned() {
                    Some(editor) => div()
                        .id(SharedString::from(format!("grid-ddl-page-{grid_id}")))
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .bg(rgb(theme.editor_bg))
                        .child(editor)
                        .into_any_element(),
                    None => div()
                        .flex_1()
                        .min_h(px(0.0))
                        .p_2()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("common.loading").to_string())
                        .into_any_element(),
                }
            }
        }
    }

    /// Switch a table grid's sub-tab, lazily loading 属性 the first time it is shown.
    pub(super) fn set_grid_sub_tab(
        &mut self,
        grid_id: u64,
        tab: GridSubTab,
        cx: &mut Context<'_, Self>,
    ) {
        self.grid_sub_tabs.insert(grid_id, tab);
        if tab == GridSubTab::Properties {
            self.ensure_grid_table_properties(grid_id, cx);
            // The 属性 grid is directly editable (edit a cell, hit 底部 保存), so switching to
            // the page opens the edit session on its own; `begin` keeps its own guards (query
            // grids and Redis stay read-only).
            self.begin_props_columns_edit(grid_id, None, cx);
        }
        cx.notify();
    }

    /// Switch the 属性 editor's page list selection. Every page reads the one shared
    /// `table_properties` document; DDL is fetched separately.
    pub(super) fn set_grid_props_page(
        &mut self,
        grid_id: u64,
        page: GridPropsPage,
        cx: &mut Context<'_, Self>,
    ) {
        if self.grid_props_pages.get(&grid_id).copied() != Some(page) {
            // Each page's list control has its own search field (DBeaver's folder page control).
            self.close_props_search(cx);
        }
        self.grid_props_pages.insert(grid_id, page);
        self.ensure_grid_table_properties(grid_id, cx);
        if page == GridPropsPage::Ddl {
            self.ensure_grid_ddl(grid_id, cx);
        }
        cx.notify();
    }

    /// Fetch the table's 属性 document once for the property pages (columns, constraints, foreign
    /// keys, indexes, dependencies, references, partitions, triggers, rules, policies, statistics,
    /// grants and the header form).
    pub(super) fn ensure_grid_table_properties(
        &mut self,
        grid_id: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if self.grid_table_properties.contains_key(&grid_id) {
            return;
        }
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let (connection, database, table) = {
            let state = &grid.read(cx).state;
            (
                state.connection.clone(),
                state.database.clone(),
                state.table.clone(),
            )
        };
        // The editable header form and the 权限 role list are PostgreSQL's alone; every other
        // engine keeps the read-only form and grant grid.
        let editable = connection.driver_id().as_str() == "postgresql";
        let roles_connection = connection.clone();
        self.grid_table_properties
            .insert(grid_id, Loadable::Loading);
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.table_properties(&database, &table).await })
                .await
            {
                Ok(inner) => inner.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                match &result {
                    Ok(properties) => {
                        this.grid_table_properties
                            .insert(grid_id, Loadable::Loaded(properties.clone()));
                        this.sync_props_header(grid_id, editable, properties, cx);
                        if editable {
                            this.ensure_props_roles(grid_id, &roles_connection, cx);
                        }
                    }
                    Err(error) => {
                        this.grid_table_properties
                            .insert(grid_id, Loadable::Failed(error.clone()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Sync the header form's draft with a freshly loaded document. A clean draft (nothing the
    /// user touched) is rewritten to the server's values; a dirty one keeps the user's edits —
    /// e.g. when a grant refresh reloaded the document under them.
    fn sync_props_header(
        &mut self,
        grid_id: u64,
        editable: bool,
        properties: &dbear_core::TableProperties,
        cx: &mut Context<'_, Self>,
    ) {
        if !editable {
            self.grid_props_header.remove(&grid_id);
            return;
        }
        let baseline = super::PropsHeaderBaseline {
            name: properties.name.clone(),
            description: properties.description.clone(),
            tablespace: properties.tablespace.clone(),
            owner: properties.owner.clone(),
            row_level_security: properties.row_level_security,
        };
        match self.grid_props_header.get_mut(&grid_id) {
            Some(form) => {
                if !form.is_dirty(cx) {
                    form.baseline = baseline.clone();
                    form.row_level_security = baseline.row_level_security;
                    form.name
                        .update(cx, |input, cx| input.set_text(baseline.name.clone(), cx));
                    form.description.update(cx, |input, cx| {
                        input.set_text(baseline.description.clone(), cx)
                    });
                    form.tablespace.update(cx, |input, cx| {
                        input.set_text(baseline.tablespace.clone(), cx)
                    });
                    form.owner
                        .update(cx, |input, cx| input.set_text(baseline.owner.clone(), cx));
                }
            }
            None => {
                let theme = self.theme;
                let make_input = |text: String, multiline: bool, cx: &mut Context<'_, Self>| {
                    let app = cx.weak_entity();
                    cx.new(|cx| {
                        TextInput::new(
                            theme,
                            text,
                            TextInputOptions {
                                multiline,
                                ..Default::default()
                            },
                            cx,
                        )
                        .on_change(Rc::new(move |_text, _window, cx| {
                            // Typing only re-renders the 保存/重置 buttons; the draft itself
                            // lives in the input.
                            let _ = app.update(cx, |_, cx| cx.notify());
                        }))
                    })
                };
                self.grid_props_header.insert(
                    grid_id,
                    super::PropsHeaderForm {
                        name: make_input(baseline.name.clone(), false, cx),
                        description: make_input(baseline.description.clone(), true, cx),
                        tablespace: make_input(baseline.tablespace.clone(), false, cx),
                        owner: make_input(baseline.owner.clone(), false, cx),
                        row_level_security: baseline.row_level_security,
                        saving: false,
                        baseline,
                    },
                );
            }
        }
    }

    /// Fetch the 权限 page's role list once: every server role plus PUBLIC, sorted.
    fn ensure_props_roles(
        &mut self,
        grid_id: u64,
        connection: &std::sync::Arc<dyn dbear_core::Connection>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.grid_props_roles.contains_key(&grid_id) {
            return;
        }
        self.grid_props_roles.insert(grid_id, Loadable::Loading);
        let connection = connection.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let mut roles = match runtime
                .spawn(async move { connection.database_owners().await })
                .await
            {
                Ok(Ok(roles)) => roles,
                Ok(Err(_)) | Err(_) => Vec::new(),
            };
            if !roles.iter().any(|role| role == "PUBLIC") {
                roles.push("PUBLIC".to_string());
            }
            roles.sort_by_key(|role| role.to_lowercase());
            let _ = this.update(cx, |this, cx| {
                this.grid_props_roles
                    .insert(grid_id, Loadable::Loaded(roles));
                cx.notify();
            });
        })
        .detach();
    }

    /// Save the header form's draft: diff it against the server's values and let the driver
    /// apply the changes (COMMENT/ALTER for PostgreSQL). The form is dropped afterwards and
    /// rebuilt from the reload, so its baseline always matches the server.
    fn save_props_header(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let (connection, connection_name, database) = {
            let state = &grid.read(cx).state;
            (
                state.connection.clone(),
                state.connection_name.clone(),
                state.database.clone(),
            )
        };
        let Some(Loadable::Loaded(properties)) = self.grid_table_properties.get(&grid_id) else {
            return;
        };
        let (schema, table) = (properties.schema.clone(), properties.name.clone());
        let Some(form) = self.grid_props_header.get_mut(&grid_id) else {
            return;
        };
        if form.saving {
            return;
        }
        let staged = form.staged(cx);
        let baseline = form.baseline.clone();
        let mut changes = dbear_core::TablePropertyChanges::default();
        let new_name = staged.name.trim().to_string();
        if !new_name.is_empty() && new_name != baseline.name {
            changes.name = Some(new_name.clone());
        }
        if staged.description != baseline.description {
            changes.description = Some(staged.description.clone());
        }
        if staged.tablespace != baseline.tablespace {
            changes.tablespace = Some(staged.tablespace.trim().to_string());
        }
        let new_owner = staged.owner.trim().to_string();
        if !new_owner.is_empty() && new_owner != baseline.owner {
            changes.owner = Some(new_owner);
        }
        if staged.row_level_security != baseline.row_level_security {
            changes.row_level_security = Some(staged.row_level_security);
        }
        if changes == dbear_core::TablePropertyChanges::default() {
            return;
        }
        let renamed = changes.name.clone();
        form.saving = true;
        self.begin_busy(t!("grid.props.saving_props").to_string(), cx);

        let runtime = self.runtime.clone();
        let old_table = table.clone();
        let schema_for_title = schema.clone();
        let audit_database = database.clone();
        let audit_sql = format!("-- table properties {schema}.{table} changed");
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn({
                    let connection = connection.clone();
                    let database = database.clone();
                    async move {
                        connection
                            .save_table_properties(&database, &schema, &table, &changes)
                            .await
                    }
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(dbear_core::Error::other(error)),
            };
            let _ = this.update(cx, |this, cx| {
                this.end_busy(cx);
                let elapsed = started.elapsed();
                let outcome = match &result {
                    Ok(()) => None,
                    Err(error) => Some(error.to_string()),
                };
                this.audit_write_named(
                    &connection_name,
                    Some(audit_database.as_str()),
                    &audit_sql,
                    u64::from(result.is_ok()),
                    elapsed,
                    outcome.as_deref(),
                );
                match result {
                    Ok(()) => {
                        // The form's draft is now the server's state: drop it and let the reload
                        // rebuild it (clearing the caches makes the next render re-fetch).
                        this.grid_props_header.remove(&grid_id);
                        this.grid_table_properties.remove(&grid_id);
                        this.grid_ddl.remove(&grid_id);
                        let was_renamed = renamed.is_some();
                        let final_table = renamed.unwrap_or_else(|| old_table.clone());
                        if was_renamed {
                            // The grid (and its tab title) follows the rename. `state.table` may
                            // be the bare name or the schema-qualified one (however it was
                            // opened), so both sides compare on the bare name and the replacement
                            // keeps the original shape.
                            let old_bare = old_table
                                .rsplit('.')
                                .next()
                                .unwrap_or(&old_table)
                                .to_string();
                            for grid in &this.grids {
                                let (matches, qualified) = {
                                    let state = &grid.read(cx).state;
                                    let bare =
                                        state.table.rsplit('.').next().unwrap_or(&state.table);
                                    (
                                        state.sql.is_none()
                                            && state.database == database
                                            && bare == old_bare
                                            && std::sync::Arc::ptr_eq(
                                                &state.connection,
                                                &connection,
                                            ),
                                        state.table.contains('.'),
                                    )
                                };
                                if matches {
                                    let new_name = if qualified {
                                        format!("{schema_for_title}.{final_table}")
                                    } else {
                                        final_table.clone()
                                    };
                                    grid.update(cx, |grid, cx| {
                                        grid.state.table = new_name;
                                        grid.load_page(cx);
                                    });
                                }
                            }
                            // And the tree's table list follows too.
                            if let Some((ci, di)) = this.tree_location_of(&connection, &database) {
                                this.reload_tables(ci, di, cx);
                            }
                        }
                        this.refresh_table_grids(&connection, &database, &final_table, cx);
                        this.toast(
                            ToastKind::Success,
                            t!("grid.props.saved_props").to_string(),
                            cx,
                        );
                    }
                    Err(error) => {
                        this.error_dialog = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Drop the header form's draft, restoring the server's values in every field.
    fn reset_props_header(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        let Some(form) = self.grid_props_header.get_mut(&grid_id) else {
            return;
        };
        let baseline = form.baseline.clone();
        form.row_level_security = baseline.row_level_security;
        form.name
            .update(cx, |input, cx| input.set_text(baseline.name.clone(), cx));
        form.description.update(cx, |input, cx| {
            input.set_text(baseline.description.clone(), cx)
        });
        form.tablespace.update(cx, |input, cx| {
            input.set_text(baseline.tablespace.clone(), cx)
        });
        form.owner
            .update(cx, |input, cx| input.set_text(baseline.owner.clone(), cx));
        cx.notify();
    }

    /// Apply one 权限-page gesture: grant or revoke the given privileges for `grantee`, then
    /// reload the document so the checklist reflects the server.
    fn apply_props_privilege(
        &mut self,
        grid_id: u64,
        grantee: &str,
        actions: &[(dbear_core::PrivilegeAction, String)],
        cx: &mut Context<'_, Self>,
    ) {
        if actions.is_empty() {
            return;
        }
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let connection = grid.read(cx).state.connection.clone();
        let connection_name = grid.read(cx).state.connection_name.clone();
        let database = grid.read(cx).state.database.clone();
        let Some(Loadable::Loaded(properties)) = self.grid_table_properties.get(&grid_id) else {
            return;
        };
        let (schema, table) = (properties.schema.clone(), properties.name.clone());
        self.begin_busy(t!("grid.props.applying_privileges").to_string(), cx);
        let grantee = grantee.to_string();
        let actions = actions.to_vec();
        let runtime = self.runtime.clone();
        let audit_database = database.clone();
        let audit_sql = format!(
            "-- table privileges {schema}.{table} ({grantee}): {} change(s)",
            actions.len()
        );
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn({
                    let connection = connection.clone();
                    let database = database.clone();
                    let grantee = grantee.clone();
                    async move {
                        // The engine-facing slice borrows the owned actions, so the borrow lives
                        // inside this future only.
                        let actions: Vec<(dbear_core::PrivilegeAction, &str)> = actions
                            .iter()
                            .map(|(action, privilege)| (*action, privilege.as_str()))
                            .collect();
                        connection
                            .apply_table_privileges(&database, &schema, &table, &grantee, &actions)
                            .await
                    }
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(dbear_core::Error::other(error)),
            };
            let _ = this.update(cx, |this, cx| {
                this.end_busy(cx);
                let elapsed = started.elapsed();
                let outcome = match &result {
                    Ok(()) => None,
                    Err(error) => Some(error.to_string()),
                };
                this.audit_write_named(
                    &connection_name,
                    Some(audit_database.as_str()),
                    &audit_sql,
                    u64::from(result.is_ok()),
                    elapsed,
                    outcome.as_deref(),
                );
                match result {
                    Ok(()) => {
                        // Reload the document so every page (and the bold role markers) refresh.
                        this.grid_table_properties.remove(&grid_id);
                        this.grid_ddl.remove(&grid_id);
                    }
                    Err(error) => {
                        this.error_dialog = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetch the table's `CREATE` statement once for the DDL page.
    fn ensure_grid_ddl(&mut self, grid_id: u64, cx: &mut Context<'_, Self>) {
        if self.grid_ddl.contains_key(&grid_id) {
            return;
        }
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
        else {
            return;
        };
        let (connection, database, table) = {
            let state = &grid.read(cx).state;
            (
                state.connection.clone(),
                state.database.clone(),
                state.table.clone(),
            )
        };
        self.grid_ddl.insert(grid_id, Loadable::Loading);
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move {
                    connection
                        .backup_object_metadata(
                            &database,
                            dbear_core::BackupObjectKind::Table,
                            &table,
                        )
                        .await
                })
                .await
            {
                Ok(inner) => inner
                    .map(|meta| meta.ddl)
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                let loaded = match result {
                    Ok(ddl) => {
                        if !ddl.trim().is_empty() {
                            let editor = this.ensure_grid_ddl_editor(grid_id, cx);
                            editor.update(cx, |editor, cx| editor.set_text(ddl.clone(), cx));
                        }
                        Loadable::Loaded(ddl)
                    }
                    Err(error) => Loadable::Failed(error),
                };
                this.grid_ddl.insert(grid_id, loaded);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The DDL page's read-only SQL editor for one grid: selectable, Ctrl+C-copyable and syntax
    /// highlighted, like the info pane's DDL view.
    fn ensure_grid_ddl_editor(
        &mut self,
        grid_id: u64,
        cx: &mut Context<'_, Self>,
    ) -> Entity<ui::SqlEditor> {
        if let Some(editor) = self.grid_ddl_editors.get(&grid_id) {
            return editor.clone();
        }
        let (font, size) = (self.editor_font(), self.editor_font_size());
        let word_wrap = self.editor_word_wrap;
        let weak = cx.weak_entity();
        let editor = cx.new(|cx| {
            ui::SqlEditor::new(cx)
                .options(ui::SqlEditorOptions {
                    language: "sql".into(),
                    font_family: font.into(),
                    font_size: size,
                    line_number: false,
                    readonly: true,
                    ..Default::default()
                })
                .word_wrap(word_wrap)
                .on_zoom(Rc::new(move |step, cx| {
                    weak.update(cx, |app, cx| app.zoom_editor_font(step, cx))
                        .unwrap_or(false)
                }))
        });
        self.grid_ddl_editors.insert(grid_id, editor.clone());
        editor
    }

    /// F5 / the Shortcuts command: refresh whatever the page is showing. A focused grid keeps its
    /// own `GridRefresh` binding; this path covers the list pages and a grid whose focus sits
    /// elsewhere.
    pub(super) fn refresh_current_page(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(index) = self.active_grid
            && let Some(grid) = self.grids.get(index).cloned()
        {
            grid.update(cx, |grid, cx| grid.refresh(cx));
            return;
        }
        if self.active_query.is_some() || self.active_design.is_some() {
            return;
        }
        match self.main_tab {
            MainTab::Users => self.refresh_users_feedback(cx),
            MainTab::Queries => self.refresh_query_files_feedback(cx),
            MainTab::Backups => self.refresh_selected_backup(cx),
            MainTab::Dashboard => self.run_dashboard_query(cx),
            MainTab::Monitor => self.monitor_refresh(cx),
            // The history is a log of what already ran; the AI/MCP page is refreshed live.
            MainTab::History | MainTab::Ai => {}
            MainTab::Tables | MainTab::Views | MainTab::Functions => {
                let Some(pane) = self.object_pane.as_ref() else {
                    return;
                };
                let (connection_index, database_index, category) = {
                    let pane = pane.read(cx);
                    (pane.connection_index, pane.database_index, pane.category)
                };
                self.refresh_object_category(category, connection_index, database_index, cx);
            }
        }
    }
}

impl TabBar {
    pub(super) fn new(app: WeakEntity<AppView>) -> Self {
        Self {
            app,
            scroll: ScrollHandle::new(),
            overflow_extent: Rc::new(Cell::new(0.0)),
            tab_list_open: false,
            tab_list_menu: None,
            tab_list_sub: None,
            tab_list_anchor: Rc::new(RefCell::new(None)),
        }
    }

    /// The window-space rectangle of the tab at display position `index` in the last layout, if it
    /// was drawn. The strip's tracked scroll handle records one per child, scroll offset included.
    fn tab_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        self.scroll.bounds_for_item(index)
    }

    /// The rows of the overflow tab list: every open tab in strip order with the same mark and
    /// caption as its tab plus a trailing close button, like the tab itself. Tabs hidden from the
    /// strip render italic (DBeaver's `DBeaverPartList` italicizes non-showing parts), and the
    /// active tab is bold. Clicking the row activates the tab; clicking the trailing ✕ closes it
    /// without activating it and dismisses the list.
    fn tab_list_items(
        &self,
        theme: Theme,
        entries: &[TabListEntry],
        visible: &[bool],
    ) -> Vec<PopupMenuItem> {
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let title = entry.title.clone();
                let icon = entry.icon;
                let icon_color = entry.icon_color;
                let full_color = entry.full_color;
                let active = entry.active;
                let hidden = !visible.get(index).copied().unwrap_or(true);
                let app = self.app.clone();
                let target = entry.target;
                let close_app = self.app.clone();
                let close_id = SharedString::from(format!("tab-list-close-{index}"));
                PopupMenuItem::element(move |_, _| {
                    let close_app = close_app.clone();
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1()
                        .child(tab_icon(icon, icon_color, full_color))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .when(active, |style| style.font_weight(FontWeight::SEMIBOLD))
                                .when(hidden, |style| style.italic())
                                .child(title.clone()),
                        )
                        .child(
                            div()
                                .id(close_id.clone())
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .w(px(16.0))
                                .h(px(16.0))
                                .cursor_pointer()
                                .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                                .on_click(move |_event, window, cx| {
                                    // The row itself activates the tab on click; the close
                                    // button must only close (and dismiss the list).
                                    cx.stop_propagation();
                                    if let Some(app) = close_app.upgrade() {
                                        let _ = app.update(cx, |app, cx| app.close_tab(target, cx));
                                    }
                                    window.dispatch_action(
                                        Box::new(gpui_kit::base::actions::Cancel),
                                        cx,
                                    );
                                })
                                .child("✕"),
                        )
                })
                .on_click(move |_event, _window, cx| {
                    if let Some(app) = app.upgrade() {
                        let _ = app.update(cx, |app, cx| app.activate_tab(target, cx));
                    }
                })
            })
            .collect()
    }

    /// DBeaver's CTabFolder chevron button, at the far right of the strip: `»` with the number of
    /// tabs the strip currently hides. Clicking toggles the overflow tab list under it.
    fn tab_list_button(
        &self,
        theme: Theme,
        hidden_count: usize,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let anchor = self.tab_list_anchor.clone();
        div()
            .flex()
            .flex_none()
            .h_full()
            .on_children_prepainted(move |bounds, _window, _cx| {
                *anchor.borrow_mut() = bounds.first().copied();
            })
            .child(
                div()
                    .id("tab-list-button")
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(30.0))
                    .h_full()
                    .flex_none()
                    .bg(rgb(theme.toolbar_bg))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .tooltip(ui::text_tooltip(t!("tab.list_tip").to_string()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.tab_list_open = !this.tab_list_open;
                        if !this.tab_list_open {
                            this.tab_list_menu = None;
                            this.tab_list_sub = None;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(14.0))
                            .h(px(14.0))
                            .child(
                                svg()
                                    .path("icons/tab-list.svg")
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_none()
                                    .text_color(rgb(theme.text_muted)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .right(px(-5.0))
                                    .bottom(px(-4.0))
                                    .text_size(px(9.0))
                                    .line_height(px(9.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.text))
                                    .child(hidden_count.to_string()),
                            ),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn query_tab(
        &self,
        theme: Theme,
        target: TabTarget,
        display_index: usize,
        drag_width: f32,
        index: usize,
        id: u64,
        title: String,
        tooltip: String,
        icon: &'static str,
        icon_color: u32,
        active: bool,
        color: Option<ConnectionColor>,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let tab_id = SharedString::from(format!("query-tab-{id}"));
        let close_id = SharedString::from(format!("query-tab-close-{id}"));
        let activate = self.app.clone();
        let close = self.app.clone();
        let menu = self.app.clone();
        let middle = self.app.clone();
        let drop = self.app.clone();
        let drag_visual = TabVisual {
            title: title.clone(),
            icon,
            icon_color,
            full_color: false,
            color,
        };
        let active_bg = rgba(tab_background(theme, color, 0x85, theme.editor_bg));
        let inactive_bg = rgba(tab_background(theme, color, 0x24, theme.button_bg));
        let hover_bg = if active {
            active_bg
        } else {
            rgba(tab_background(theme, color, 0x4d, theme.button_hover_bg))
        };

        div()
            .id(tab_id)
            .tooltip(ui::text_tooltip(tooltip))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h_full()
            .px_2()
            // DBeaver-style tabs: natural width, never squeezed by siblings — the strip scrolls
            // once the tabs no longer fit instead of compressing them.
            .flex_none()
            .min_w(px(TAB_MIN_WIDTH))
            .max_w(px(TAB_MAX_WIDTH))
            .relative()
            .overflow_hidden()
            .cursor_pointer()
            .text_size(px(12.0))
            .when(active, |style| {
                // Every tab draws its own right border, and only the first tab of the strip
                // closes the left edge: a left border on a non-first tab would sit beside the
                // previous tab's right border and make the seam 2px wide.
                let style = style
                    .bg(active_bg)
                    .border_t_1()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text));
                if display_index == 0 {
                    style.border_l_1()
                } else {
                    style
                }
            })
            .when(!active, |style| {
                let style = style
                    .bg(inactive_bg)
                    .border_t_1()
                    .border_b_1()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text_muted));
                if display_index == 0 {
                    style.border_l_1()
                } else {
                    style
                }
            })
            .hover(move |style| style.bg(hover_bg).text_color(rgb(theme.text)))
            .on_drag(
                DraggedTab {
                    source: target,
                    source_index: display_index,
                },
                move |_dragged, _offset, _window, cx| {
                    cx.new(|_| TabDragPreview {
                        theme,
                        visual: drag_visual.clone(),
                        width: drag_width,
                    })
                },
            )
            .drag_over::<DraggedTab>(move |tab, dragged, _window, _cx| {
                tab_drop_target_style(tab, theme, display_index, dragged)
            })
            .on_drop(move |dragged: &DraggedTab, _window, cx| {
                // Deferred, and a plain closure rather than `cx.listener`: the drop reorders the
                // tabs and notifies the tab bar, and neither may happen while this bar is
                // borrowed by its own event listener.
                let app = drop.clone();
                let source = dragged.source;
                cx.defer(move |cx| {
                    let _ = app.update(cx, |app, cx| {
                        app.drop_tab_on(source, display_index, cx);
                    });
                });
            })
            .on_click(cx.listener(move |_this, _event, _window, cx| {
                let _ = activate.update(cx, |app, cx| {
                    if index < app.queries.len() {
                        app.activate_query(index, cx);
                    }
                });
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_this, event: &MouseDownEvent, _window, cx| {
                    let _ = menu.update(cx, |app, cx| {
                        app.context_menu = None;
                        app.tab_menu = Some(TabMenu {
                            target: TabTarget::Query(index),
                            position: event.position,
                        });
                        cx.notify();
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_this, _event, _window, cx| {
                    let _ = middle.update(cx, |app, cx| app.close_query(index, cx));
                }),
            )
            .when(active, |el| el.child(tab_active_highlight(theme, color)))
            .child(tab_icon(icon, icon_color, false))
            .child(
                div()
                    .flex_grow_1()
                    .min_w(px(0.0))
                    .truncate()
                    .when(active, |style| style.font_weight(FontWeight::SEMIBOLD))
                    .child(title),
            )
            .child(
                div()
                    .id(close_id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(16.0))
                    .h(px(16.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                    .on_click(cx.listener(move |_this, _event, _window, cx| {
                        cx.stop_propagation();
                        let _ = close.update(cx, |app, cx| app.close_query(index, cx));
                    }))
                    .child("✕"),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn table_tab(
        &self,
        theme: Theme,
        target: TabTarget,
        display_index: usize,
        drag_width: f32,
        index: usize,
        id: u64,
        title: String,
        tooltip: String,
        is_view: bool,
        is_key: bool,
        color: Option<ConnectionColor>,
        active: bool,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        // The tab carries the same mark as the navigator (DBeaver's editor tabs reuse the
        // object's icon): a Redis key keeps the tinted key glyph, a view/table the full-colour
        // DBeaver one.
        let (icon, icon_color, full_color) = if is_key {
            ("icons/primary_key.svg", theme.brand, false)
        } else if is_view {
            ("icons/dbeaver/view.svg", 0, true)
        } else {
            ("icons/dbeaver/table.svg", 0, true)
        };
        let tab_id = SharedString::from(format!("tab-{id}"));
        let close_id = SharedString::from(format!("tab-close-{id}"));
        let activate = self.app.clone();
        let close = self.app.clone();
        let menu = self.app.clone();
        let middle = self.app.clone();
        let drop = self.app.clone();
        let drag_visual = TabVisual {
            title: title.clone(),
            icon,
            icon_color,
            full_color,
            color,
        };
        let active_bg = rgba(tab_background(theme, color, 0x85, theme.editor_bg));
        let inactive_bg = rgba(tab_background(theme, color, 0x24, theme.button_bg));
        let hover_bg = if active {
            active_bg
        } else {
            rgba(tab_background(theme, color, 0x4d, theme.button_hover_bg))
        };

        div()
            .id(tab_id)
            .tooltip(ui::text_tooltip(tooltip))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h_full()
            .px_2()
            // DBeaver-style tabs: natural width, never squeezed by siblings — the strip scrolls
            // once the tabs no longer fit instead of compressing them.
            .flex_none()
            .min_w(px(TAB_MIN_WIDTH))
            .max_w(px(TAB_MAX_WIDTH))
            .relative()
            .overflow_hidden()
            .cursor_pointer()
            .text_size(px(12.0))
            .when(active, |style| {
                // Every tab draws its own right border, and only the first tab of the strip
                // closes the left edge: a left border on a non-first tab would sit beside the
                // previous tab's right border and make the seam 2px wide.
                let style = style
                    .bg(active_bg)
                    .border_t_1()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text));
                if display_index == 0 {
                    style.border_l_1()
                } else {
                    style
                }
            })
            .when(!active, |style| {
                let style = style
                    .bg(inactive_bg)
                    .border_t_1()
                    .border_b_1()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text_muted));
                if display_index == 0 {
                    style.border_l_1()
                } else {
                    style
                }
            })
            .hover(move |style| style.bg(hover_bg).text_color(rgb(theme.text)))
            .on_drag(
                DraggedTab {
                    source: target,
                    source_index: display_index,
                },
                move |_dragged, _offset, _window, cx| {
                    cx.new(|_| TabDragPreview {
                        theme,
                        visual: drag_visual.clone(),
                        width: drag_width,
                    })
                },
            )
            .drag_over::<DraggedTab>(move |tab, dragged, _window, _cx| {
                tab_drop_target_style(tab, theme, display_index, dragged)
            })
            .on_drop(move |dragged: &DraggedTab, _window, cx| {
                // Deferred, and a plain closure rather than `cx.listener`: the drop reorders the
                // tabs and notifies the tab bar, and neither may happen while this bar is
                // borrowed by its own event listener.
                let app = drop.clone();
                let source = dragged.source;
                cx.defer(move |cx| {
                    let _ = app.update(cx, |app, cx| {
                        app.drop_tab_on(source, display_index, cx);
                    });
                });
            })
            .on_click(cx.listener(move |_this, _event, _window, cx| {
                let _ = activate.update(cx, |app, cx| {
                    if index < app.grids.len() {
                        app.activate_grid(Some(index), cx);
                    }
                });
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_this, event: &MouseDownEvent, _window, cx| {
                    let _ = menu.update(cx, |app, cx| {
                        app.context_menu = None;
                        app.tab_menu = Some(TabMenu {
                            target: TabTarget::Grid(index),
                            position: event.position,
                        });
                        cx.notify();
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_this, _event, _window, cx| {
                    let _ = middle.update(cx, |app, cx| app.close_grid(index, cx));
                }),
            )
            .when(active, |el| el.child(tab_active_highlight(theme, color)))
            .child(tab_icon(icon, icon_color, full_color))
            .child(
                div()
                    .flex_grow_1()
                    .min_w(px(0.0))
                    .truncate()
                    .when(active, |style| style.font_weight(FontWeight::SEMIBOLD))
                    .child(title),
            )
            .child(
                div()
                    .id(close_id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(16.0))
                    .h(px(16.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                    .on_click(cx.listener(move |_this, _event, _window, cx| {
                        cx.stop_propagation();
                        let _ = close.update(cx, |app, cx| app.close_grid(index, cx));
                    }))
                    .child("✕"),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn design_tab(
        &self,
        theme: Theme,
        target: TabTarget,
        display_index: usize,
        drag_width: f32,
        index: usize,
        id: u64,
        title: String,
        tooltip: String,
        is_view: bool,
        color: Option<ConnectionColor>,
        active: bool,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let icon_color = if is_view {
            theme.icon_view
        } else {
            theme.icon_table
        };
        let tab_id = SharedString::from(format!("design-tab-{id}"));
        let close_id = SharedString::from(format!("design-tab-close-{id}"));
        let activate = self.app.clone();
        let close = self.app.clone();
        let menu = self.app.clone();
        let middle = self.app.clone();
        let drop = self.app.clone();
        let drag_visual = TabVisual {
            title: title.clone(),
            icon: "icons/design_table.svg",
            icon_color,
            full_color: false,
            color,
        };
        let active_bg = rgba(tab_background(theme, color, 0x85, theme.editor_bg));
        let inactive_bg = rgba(tab_background(theme, color, 0x24, theme.button_bg));
        let hover_bg = if active {
            active_bg
        } else {
            rgba(tab_background(theme, color, 0x4d, theme.button_hover_bg))
        };

        div()
            .id(tab_id)
            .tooltip(ui::text_tooltip(tooltip))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h_full()
            .px_2()
            // DBeaver-style tabs: natural width, never squeezed by siblings — the strip scrolls
            // once the tabs no longer fit instead of compressing them.
            .flex_none()
            .min_w(px(TAB_MIN_WIDTH))
            .max_w(px(TAB_MAX_WIDTH))
            .relative()
            .overflow_hidden()
            .cursor_pointer()
            .text_size(px(12.0))
            .when(active, |style| {
                // Every tab draws its own right border, and only the first tab of the strip
                // closes the left edge: a left border on a non-first tab would sit beside the
                // previous tab's right border and make the seam 2px wide.
                let style = style
                    .bg(active_bg)
                    .border_t_1()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text));
                if display_index == 0 {
                    style.border_l_1()
                } else {
                    style
                }
            })
            .when(!active, |style| {
                let style = style
                    .bg(inactive_bg)
                    .border_t_1()
                    .border_b_1()
                    .border_r_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text_muted));
                if display_index == 0 {
                    style.border_l_1()
                } else {
                    style
                }
            })
            .hover(move |style| style.bg(hover_bg).text_color(rgb(theme.text)))
            .on_drag(
                DraggedTab {
                    source: target,
                    source_index: display_index,
                },
                move |_dragged, _offset, _window, cx| {
                    cx.new(|_| TabDragPreview {
                        theme,
                        visual: drag_visual.clone(),
                        width: drag_width,
                    })
                },
            )
            .drag_over::<DraggedTab>(move |tab, dragged, _window, _cx| {
                tab_drop_target_style(tab, theme, display_index, dragged)
            })
            .on_drop(move |dragged: &DraggedTab, _window, cx| {
                // Deferred, and a plain closure rather than `cx.listener`: the drop reorders the
                // tabs and notifies the tab bar, and neither may happen while this bar is
                // borrowed by its own event listener.
                let app = drop.clone();
                let source = dragged.source;
                cx.defer(move |cx| {
                    let _ = app.update(cx, |app, cx| {
                        app.drop_tab_on(source, display_index, cx);
                    });
                });
            })
            .on_click(cx.listener(move |_this, _event, _window, cx| {
                let _ = activate.update(cx, |app, cx| {
                    if index < app.designs.len() {
                        app.activate_design(Some(index), cx);
                    }
                });
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_this, event: &MouseDownEvent, _window, cx| {
                    let _ = menu.update(cx, |app, cx| {
                        app.context_menu = None;
                        app.tab_menu = Some(TabMenu {
                            target: TabTarget::Design(index),
                            position: event.position,
                        });
                        cx.notify();
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_this, _event, _window, cx| {
                    let _ = middle.update(cx, |app, cx| app.close_design(index, cx));
                }),
            )
            .when(active, |el| el.child(tab_active_highlight(theme, color)))
            .child(tree_icon("icons/design_table.svg", icon_color))
            .child(
                div()
                    .flex_grow_1()
                    .min_w(px(0.0))
                    .truncate()
                    .when(active, |style| style.font_weight(FontWeight::SEMIBOLD))
                    .child(title),
            )
            .child(
                div()
                    .id(close_id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(16.0))
                    .h(px(16.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                    .on_click(cx.listener(move |_this, _event, _window, cx| {
                        cx.stop_propagation();
                        let _ = close.update(cx, |app, cx| app.close_design(index, cx));
                    }))
                    .child("✕"),
            )
    }
}

impl Render for TabBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let (
            theme,
            active_grid,
            active_query,
            active_design,
            grid_tabs,
            query_tabs,
            design_tabs,
            compact_layout,
        ) = {
            let Some(app) = self.app.upgrade() else {
                return div().into_any_element();
            };
            let app = app.read(cx);
            let grid_tabs: Vec<ObjectTabRow> = app
                .grids
                .iter()
                .enumerate()
                .filter_map(|(index, entity)| {
                    let grid = entity.read(cx);
                    if grid.state.sql.is_some() {
                        return None;
                    }
                    let kind = if grid.state.documents {
                        t!(if grid.state.is_view {
                            "common.view"
                        } else {
                            "common.collection"
                        })
                    } else {
                        t!(if grid.state.is_view {
                            "common.view"
                        } else {
                            "common.table"
                        })
                    }
                    .to_string();
                    let is_key = grid.state.key_status.is_some();
                    // The tab shows the bare object name; the hover tooltip carries the full
                    // `table @database (connection) - kind` form (DBeaver shows the same split:
                    // short caption, qualified hover). A cross-schema listing names a table
                    // `public.products` — the tab drops the schema prefix, the tooltip keeps it.
                    let title = if is_key {
                        // A Redis key's dots are part of its name: keep it whole.
                        grid.state.table.clone()
                    } else {
                        bare_object_name(&grid.state.table).to_string()
                    };
                    let tooltip = if is_key {
                        format!(
                            "{} @{} ({})",
                            grid.state.table, grid.state.database, grid.state.connection_name
                        )
                    } else {
                        format!(
                            "{} @{} ({}) - {}",
                            grid.state.table, grid.state.database, grid.state.connection_name, kind
                        )
                    };
                    let color = app
                        .connection_index_of(&grid.state.connection)
                        .and_then(|connection| app.connection_color(connection));
                    // DBeaver marks a dirty editor with `*` in the tab title; the 属性 edit
                    // session is the table tab's unsaved state.
                    let dirty_mark = if matches!(
                        app.props_column_edits.get(&grid.state.id),
                        Some(PropsColumnsEdit::Ready(ready)) if ready.dirty
                    ) {
                        " *"
                    } else {
                        ""
                    };
                    let title = format!("{title}{dirty_mark}");
                    let tooltip = format!("{tooltip}{dirty_mark}");
                    Some((
                        index,
                        grid.state.id,
                        title,
                        tooltip,
                        grid.state.is_view,
                        is_key,
                        color,
                    ))
                })
                .collect();
            let query_tabs: Vec<QueryTabRow> = app
                .queries
                .iter()
                .enumerate()
                .map(|(index, query)| {
                    let connection_name = query
                        .connection_index
                        .and_then(|connection| app.connections.get(connection))
                        .map(|node| node.profile.name.clone())
                        .unwrap_or_default();
                    let (icon, icon_color, title, tooltip) = if let Some(view) = &query.view {
                        let name = bare_object_name(&view.name).to_string();
                        (
                            "icons/views.svg",
                            app.theme.icon_views,
                            name.clone(),
                            format!(
                                "{} @{} ({}) - {}",
                                name,
                                query.database.clone().unwrap_or_default(),
                                connection_name,
                                t!("common.view")
                            ),
                        )
                    } else if let Some(routine) = &query.routine {
                        let name = bare_object_name(&routine.name).to_string();
                        (
                            "icons/functions.svg",
                            app.theme.icon_functions,
                            name.clone(),
                            format!(
                                "{} @{} ({}) - {}",
                                name,
                                query.database.clone().unwrap_or_default(),
                                connection_name,
                                t!(routine.kind.label_key())
                            ),
                        )
                    } else if let Some(batch) = &query.batch {
                        let group_name = groups::find_group(&app.tree_layout, batch.group_id)
                            .map(|group| group.name.clone())
                            .unwrap_or_else(|| batch.group_name.clone());
                        let title = match &query.name {
                            Some(name) => format!("{name} - {}", t!("common.query")),
                            None => format!(
                                "{} · {} - {}",
                                t!("query.batch.title"),
                                group_name,
                                t!("common.query")
                            ),
                        };
                        let icon = if query.name.is_some() {
                            "icons/queries.svg"
                        } else {
                            "icons/folder.svg"
                        };
                        let tooltip = title.clone();
                        (icon, app.theme.icon_queries, title, tooltip)
                    } else {
                        let title = match &query.name {
                            Some(name) => format!("{name} - {}", t!("common.query")),
                            None => {
                                format!("{} - {}", t!("query.untitled"), t!("common.query"))
                            }
                        };
                        let tooltip = title.clone();
                        ("icons/queries.svg", app.theme.icon_queries, title, tooltip)
                    };
                    let color = query
                        .connection_index
                        .or_else(|| {
                            query
                                .batch
                                .as_ref()
                                .and_then(|batch| batch.targets.first())
                                .and_then(|target| target.connection_index)
                        })
                        .and_then(|connection| app.connection_color(connection));
                    (index, query.id, title, tooltip, icon, icon_color, color)
                })
                .collect();
            let design_tabs: Vec<DesignTabRow> = app
                .designs
                .iter()
                .enumerate()
                .map(|(index, entity)| {
                    let design = entity.read(cx);
                    let kind = t!(if design.is_view {
                        "common.view"
                    } else {
                        "common.table"
                    })
                    .to_string();
                    let name = if design.is_new && design.table.is_empty() {
                        t!("object.new_table").to_string()
                    } else {
                        bare_object_name(&design.table).to_string()
                    };
                    let dirty_mark = if design.dirty { " *" } else { "" };
                    let title = name.clone();
                    let tooltip = format!(
                        "{} @{} ({}) - {}{}",
                        name, design.database, design.connection_name, kind, dirty_mark
                    );
                    let color = app
                        .connection_index_of(&design.connection)
                        .and_then(|connection| app.connection_color(connection));
                    (index, design.id, title, tooltip, design.is_view, color)
                })
                .collect();
            (
                app.theme,
                app.active_grid,
                app.active_query,
                app.active_design,
                grid_tabs,
                query_tabs,
                design_tabs,
                app.compact_layout,
            )
        };

        // The tabs keep their natural width (auto, capped at `TAB_MAX_WIDTH`, floored at
        // `TAB_MIN_WIDTH`) and never shrink. The strip is pinned to the left: tabs that no longer
        // fit are hidden on the right only, never scrolled off the left. The overflow chevron's
        // count is computed from the previous frame's overflow measurement and tab bounds.
        let needs_scroll = self.overflow_extent.get() > 0.0;

        // Draw the tabs in their display order (the same order Ctrl+Tab walks): the opening order,
        // then whatever the user dragged them into.
        let order = self
            .app
            .upgrade()
            .map(|app| app.read(cx).ordered_tabs(cx))
            .unwrap_or_default();
        // O(1) display position lookups (the tab bar used to scan `order` per tab, in every tab
        // kind and again inside the final sort comparison).
        let mut order_positions: std::collections::HashMap<TabTarget, usize> =
            std::collections::HashMap::with_capacity(order.len());
        for (position, target) in order.iter().enumerate() {
            order_positions.insert(*target, position);
        }
        let mut tabs: Vec<(TabTarget, AnyElement)> = Vec::new();
        let mut tab_entries: Vec<TabListEntry> = Vec::new();
        for (index, id, title, tooltip, is_view, is_key, color) in grid_tabs {
            let target = TabTarget::Grid(index);
            let display_index = order_positions.get(&target).copied().unwrap_or(0);
            let drag_width = self
                .tab_bounds(display_index)
                .map(|bounds| f32::from(bounds.size.width))
                .unwrap_or(TAB_MAX_WIDTH);
            let active = active_grid == Some(index);
            let (icon, icon_color, full_color) = if is_key {
                ("icons/primary_key.svg", theme.brand, false)
            } else if is_view {
                ("icons/dbeaver/view.svg", 0, true)
            } else {
                ("icons/dbeaver/table.svg", 0, true)
            };
            tab_entries.push(TabListEntry {
                target,
                title: title.clone(),
                icon,
                icon_color,
                full_color,
                active,
            });
            tabs.push((
                target,
                self.table_tab(
                    theme,
                    target,
                    display_index,
                    drag_width,
                    index,
                    id,
                    title,
                    tooltip,
                    is_view,
                    is_key,
                    color,
                    active,
                    cx,
                )
                .into_any_element(),
            ));
        }
        for (index, id, title, tooltip, is_view, color) in design_tabs {
            let target = TabTarget::Design(index);
            let display_index = order_positions.get(&target).copied().unwrap_or(0);
            let drag_width = self
                .tab_bounds(display_index)
                .map(|bounds| f32::from(bounds.size.width))
                .unwrap_or(TAB_MAX_WIDTH);
            let active = active_design == Some(index);
            let icon_color = if is_view {
                theme.icon_view
            } else {
                theme.icon_table
            };
            tab_entries.push(TabListEntry {
                target,
                title: title.clone(),
                icon: "icons/design_table.svg",
                icon_color,
                full_color: false,
                active,
            });
            tabs.push((
                target,
                self.design_tab(
                    theme,
                    target,
                    display_index,
                    drag_width,
                    index,
                    id,
                    title,
                    tooltip,
                    is_view,
                    color,
                    active,
                    cx,
                )
                .into_any_element(),
            ));
        }
        for (index, id, title, tooltip, icon, icon_color, color) in query_tabs {
            let target = TabTarget::Query(index);
            let display_index = order_positions.get(&target).copied().unwrap_or(0);
            let drag_width = self
                .tab_bounds(display_index)
                .map(|bounds| f32::from(bounds.size.width))
                .unwrap_or(TAB_MAX_WIDTH);
            let active = active_query == Some(index);
            tab_entries.push(TabListEntry {
                target,
                title: title.clone(),
                icon,
                icon_color,
                full_color: false,
                active,
            });
            tabs.push((
                target,
                self.query_tab(
                    theme,
                    target,
                    display_index,
                    drag_width,
                    index,
                    id,
                    title,
                    tooltip,
                    icon,
                    icon_color,
                    active,
                    color,
                    cx,
                )
                .into_any_element(),
            ));
        }
        let order_key =
            |target: &TabTarget| order_positions.get(target).copied().unwrap_or(usize::MAX);
        tabs.sort_by_key(|(target, _)| order_key(target));
        tab_entries.sort_by_key(|entry| order_key(&entry.target));

        // The overflow chevron's count mirrors DBeaver's CTabFolder chevron: how many tabs the
        // strip currently hides (`CTabItem !showing`). The list itself opens the kit part list.
        let viewport = self.scroll.bounds();
        let visible: Vec<bool> = (0..tab_entries.len())
            .map(|index| {
                if !needs_scroll {
                    return true;
                }
                match self.tab_bounds(index) {
                    Some(bounds) => {
                        bounds.left() >= viewport.left() - px(0.5)
                            && bounds.right() <= viewport.right() + px(0.5)
                    }
                    None => true,
                }
            })
            .collect();
        let hidden_count = visible.iter().filter(|visible| !**visible).count();
        if hidden_count == 0 && self.tab_list_open {
            self.tab_list_open = false;
            self.tab_list_menu = None;
            self.tab_list_sub = None;
        }
        if self.tab_list_open && self.tab_list_menu.is_none() && !tab_entries.is_empty() {
            let items = self.tab_list_items(theme, &tab_entries, &visible);
            let view = PopupMenu::build(window, cx, move |menu, _, _| {
                let mut menu = menu.min_w(px(220.0)).max_w(px(380.0)).max_h(px(420.0));
                for item in items {
                    menu = menu.item(item);
                }
                menu
            });
            view.focus_handle(cx).focus(window, cx);
            let subscription = cx.subscribe(&view, |this, _, _: &DismissEvent, cx| {
                this.tab_list_open = false;
                this.tab_list_menu = None;
                this.tab_list_sub = None;
                cx.notify();
            });
            self.tab_list_menu = Some(view);
            self.tab_list_sub = Some(subscription);
        }
        // The tabs are the strip's own children, and the strip's tracked handle records their
        // rectangles for the overflow count and drag previews.
        //
        // A trailing filler is the drag's end target (dropping past the last tab appends). The
        // filler keeps a minimum width once the tabs overflow, exactly as Zed's tab-bar drop
        // target does.
        let end_drop = self.app.clone();
        let strip_end = div()
            .id("tab-strip-end")
            .flex_grow_1()
            .min_w(px(24.0))
            .h_full()
            .child("")
            .on_drop(move |dragged: &DraggedTab, _window, cx| {
                // As on the tabs: defer the reorder past this event's dispatch.
                let app = end_drop.clone();
                let source = dragged.source;
                cx.defer(move |cx| {
                    let _ = app.update(cx, |app, cx| {
                        app.drop_tab_on(source, usize::MAX, cx);
                    });
                });
            })
            .drag_over::<DraggedTab>(move |style, _dragged, _window, _cx| {
                style.bg(rgb(theme.tree_hover_bg))
            });
        let strip = div()
            .id("tab-strip")
            .flex()
            .flex_row()
            .items_end()
            .h_full()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .track_scroll(&self.scroll)
            .children(tabs.into_iter().map(|(_, tab)| tab))
            .child(strip_end);

        // Whether the tabs overflow is known only after layout, so a paint-only canvas over the
        // wrapper (which the strip fills) compares the strip's overflow extent with the last
        // frame's state and asks for one more frame when it changed. The overflow chevron's
        // count is drawn from that previous measurement.
        let overflow = self.overflow_extent.clone();
        let scroll = self.scroll.clone();
        let weak = cx.entity().downgrade();
        let measure = canvas(
            |_bounds, _window: &mut Window, _cx: &mut App| {},
            move |_bounds, _state, window: &mut Window, cx: &mut App| {
                let extent = f32::from(scroll.max_offset().x);
                if overflow.get() != extent {
                    overflow.set(extent);
                    window.request_animation_frame();
                    let _ = weak.update(cx, |_, cx| cx.notify());
                }
            },
        )
        .absolute()
        .inset_0();

        // The bar itself stays neutral; the environment colour lives on the active tab, so tabs
        // never blend into the bar. The overflow chevron (DBeaver's CTabFolder chevron) is the
        // strip's only trailing control once tabs stop fitting; the strip itself never scrolls,
        // so the left-hand tabs always stay visible and overflow is clipped on the right.
        let mut bar = div()
            .flex()
            .flex_row()
            .items_end()
            .gap_1()
            .h(px(if compact_layout { 24.0 } else { 30.0 }))
            .w_full()
            .flex_none()
            .bg(rgb(theme.toolbar_bg));
        bar = bar.child(
            div()
                .relative()
                .flex()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .child(strip)
                .child(measure),
        );
        if hidden_count > 0 {
            bar = bar.child(self.tab_list_button(theme, hidden_count, cx));
        }
        if self.tab_list_open
            && let Some(view) = self.tab_list_menu.as_ref()
            && let Some(anchor) = *self.tab_list_anchor.borrow()
        {
            bar = bar.child(
                deferred(
                    anchored()
                        .attach(anchor, Anchor::BottomRight)
                        .anchor(Anchor::TopRight)
                        .offset(Point::new(px(0.0), px(2.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(view.clone()),
                )
                .with_priority(gpui_kit::base::POPUP_PRIORITY)
                .beyond_window(),
            );
        }
        bar.into_any_element()
    }
}

impl AppView {
    pub(super) fn notify_tab_bar(&self, cx: &mut Context<'_, Self>) {
        self.tab_bar.update(cx, |_, cx| cx.notify());
    }

    /// Bring the tab named by `target` to the front (a row click in the overflow tab list).
    pub(super) fn activate_tab(&mut self, target: TabTarget, cx: &mut Context<'_, Self>) {
        match target {
            TabTarget::Grid(index) => self.activate_grid(Some(index), cx),
            TabTarget::Query(index) => self.activate_query(index, cx),
            TabTarget::Design(index) => self.activate_design(Some(index), cx),
        }
    }

    /// A tab was dropped onto the tab at display position `target_index` (or the strip's empty
    /// area, passed as `usize::MAX`). The dragged tab takes that tab's place: before it when it
    /// comes from the right, after it when it comes from the left (the side the drop highlight
    /// shows). The order changes once, on drop, exactly as it does in Zed's tabs.
    pub(super) fn drop_tab_on(
        &mut self,
        source: TabTarget,
        target_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let order = self.ordered_tabs(cx);
        let Some(from) = order.iter().position(|tab| *tab == source) else {
            return;
        };
        if order.len() > 1 {
            // `ordered_tabs` reconciled the sequence just above, so it mirrors the display order.
            let mut sequence = self.tab_sequence.borrow_mut();
            move_tab_in_order(&mut sequence, from, target_index);
        }
        self.notify_tab_bar(cx);
        self.show_tab(Some(source), cx);
    }

    /// Close every tab to the right of `target` (the tab menu's 关闭右侧).
    pub(super) fn close_tabs_to_right(&mut self, target: TabTarget, cx: &mut Context<'_, Self>) {
        self.tab_menu = None;
        if self.has_unsaved_changes(cx) {
            self.unsaved_confirm = Some(PendingAction::CloseRightTabs { keep: target });
            cx.notify();
            return;
        }
        self.close_tabs_to_right_now(target, cx);
    }

    pub(super) fn close_tabs_to_right_now(
        &mut self,
        target: TabTarget,
        cx: &mut Context<'_, Self>,
    ) {
        let order = self.ordered_tabs(cx);
        let Some(position) = order.iter().position(|tab| *tab == target) else {
            return;
        };
        let active_was_right = self
            .current_tab(cx)
            .and_then(|active| order.iter().position(|tab| *tab == active))
            .is_some_and(|active| active > position);
        // Closing shifts the arrays, so collect stable ids first and resolve each one against the
        // current arrays as it closes.
        let closing = &order[position + 1..];
        let keep = match target {
            TabTarget::Grid(index) => self
                .grids
                .get(index)
                .map(|grid| TabKey::Grid(grid.read(cx).state.id)),
            TabTarget::Query(index) => self.queries.get(index).map(|query| TabKey::Query(query.id)),
            TabTarget::Design(index) => self
                .designs
                .get(index)
                .map(|design| TabKey::Design(design.read(cx).id)),
        };
        let grid_ids: Vec<u64> = closing
            .iter()
            .filter_map(|tab| match tab {
                TabTarget::Grid(index) => self.grids.get(*index).map(|grid| grid.read(cx).state.id),
                _ => None,
            })
            .collect();
        let query_ids: Vec<u64> = closing
            .iter()
            .filter_map(|tab| match tab {
                TabTarget::Query(index) => self.queries.get(*index).map(|query| query.id),
                _ => None,
            })
            .collect();
        let design_ids: Vec<u64> = closing
            .iter()
            .filter_map(|tab| match tab {
                TabTarget::Design(index) => {
                    self.designs.get(*index).map(|design| design.read(cx).id)
                }
                _ => None,
            })
            .collect();
        for id in query_ids {
            if let Some(index) = self.queries.iter().position(|query| query.id == id) {
                self.close_query_now(index, cx);
            }
        }
        for id in design_ids {
            if let Some(index) = self
                .designs
                .iter()
                .position(|design| design.read(cx).id == id)
            {
                self.close_design_now(index, cx);
            }
        }
        for id in grid_ids {
            if let Some(index) = self
                .grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
            {
                self.close_grid_now(index, cx);
            }
        }
        // The tab the user right-clicked stays where it is; if the active tab was one of the ones
        // just closed, show the clicked one instead of an unrelated neighbour. `target`'s index may
        // have shifted while closing, so the tab is resolved by its stable id again.
        if active_was_right || self.current_tab(cx).is_none() {
            let keep = keep.and_then(|key| match key {
                TabKey::Grid(id) => self
                    .grids
                    .iter()
                    .position(|grid| grid.read(cx).state.id == id)
                    .map(TabTarget::Grid),
                TabKey::Query(id) => self
                    .queries
                    .iter()
                    .position(|query| query.id == id)
                    .map(TabTarget::Query),
                TabKey::Design(id) => self
                    .designs
                    .iter()
                    .position(|design| design.read(cx).id == id)
                    .map(TabTarget::Design),
            });
            self.show_tab(keep, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, size};
    use gpui_kit::TestSupportExt as _;
    use gpui_kit::test::TestWindowExt as _;

    /// The tab strip's layout contract (DBeaver-style): a tab sizes itself to its title, stops at
    /// [`TAB_MAX_WIDTH`], keeps short titles at [`TAB_MIN_WIDTH`] and never shrinks — once the
    /// tabs no longer fit, the strip scrolls (the overflow chevron's condition). Widths come from
    /// the flexbox, so they depend only on the tab's content, never on how wide the strip happens
    /// to be.
    struct StripHarness {
        scroll: ScrollHandle,
        count: usize,
        width: f32,
        title: &'static str,
    }

    /// Longer than [`TAB_MAX_WIDTH`], so a tab's natural size reaches the cap.
    const LONG_TITLE: &str =
        "a very long tab title that definitely exceeds the maximum tab width and then some more";

    fn tab_id(index: usize) -> SharedString {
        SharedString::from(format!("test-tab-{index}"))
    }

    impl Render for StripHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let title = self.title;
            let tabs = (0..self.count).map(|index| {
                div()
                    .id(tab_id(index))
                    .test_support()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h_full()
                    .px_2()
                    .flex_none()
                    .min_w(px(TAB_MIN_WIDTH))
                    .max_w(px(TAB_MAX_WIDTH))
                    .overflow_hidden()
                    .child(div().flex_none().w(px(14.0)).h(px(14.0)))
                    .child(div().flex_grow_1().min_w(px(0.0)).truncate().child(title))
                    .child(
                        div()
                            .id(SharedString::from(format!("test-tab-close-{index}")))
                            .test_support()
                            .flex_none()
                            .w(px(16.0))
                            .h(px(16.0)),
                    )
                    .into_any_element()
            });
            div().w(px(self.width)).h(px(30.0)).child(
                div()
                    .id("test-tab-strip")
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap_1()
                    .pt_1()
                    .h_full()
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(tabs),
            )
        }
    }

    fn tab_widths(
        handle: gpui::AnyWindowHandle,
        count: usize,
        cx: &mut TestAppContext,
    ) -> Vec<f32> {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (0..count)
                .map(|index| f32::from(window.find(tab_id(index)).bounds().size.width))
                .collect()
        })
        .expect("window is alive")
    }

    #[gpui_kit::test]
    fn tabs_keep_their_natural_width_and_scroll_when_they_overflow(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let scroll = ScrollHandle::new();
        let harness = cx.update(|cx| {
            cx.new(|_| StripHarness {
                scroll: scroll.clone(),
                count: 5,
                width: 800.0,
                title: LONG_TITLE,
            })
        });
        let (handle, harness) =
            crate::app::open_test_window(cx, size(px(1000.0), px(200.0)), harness);

        // Five long-title tabs cannot share an 800px strip: each keeps its full 260px (the cap)
        // and the strip overflows, which is exactly the ◀ / ▶ pagers' condition.
        let widths = tab_widths(handle, 5, cx);
        for width in &widths {
            assert!(
                (width - TAB_MAX_WIDTH).abs() < 1.0,
                "tabs must keep their natural width instead of squeezing, measured {widths:?}"
            );
        }
        window_pump(handle, cx);
        assert!(
            scroll.max_offset().x > px(0.0),
            "five capped tabs on 800px must overflow (the pagers' condition)"
        );

        // Fewer long tabs still size to their title and stop at the maximum — here they fit.
        harness.update(cx, |harness, cx| {
            harness.count = 2;
            cx.notify();
        });
        for width in tab_widths(handle, 2, cx) {
            assert!(
                (width - TAB_MAX_WIDTH).abs() < 1.0,
                "a long title should reach the maximum width, measured {width}"
            );
        }
        window_pump(handle, cx);
        assert_eq!(scroll.max_offset().x, px(0.0), "two capped tabs fit");

        // A short title keeps its own (minimum) width instead of stretching to fill.
        harness.update(cx, |harness, cx| {
            harness.count = 3;
            harness.title = "q";
            cx.notify();
        });
        let widths = tab_widths(handle, 3, cx);
        for width in &widths {
            assert!(
                (width - TAB_MIN_WIDTH).abs() < 1.0,
                "a short title should stay at the minimum width, measured {widths:?}"
            );
        }
        window_pump(handle, cx);
        assert_eq!(scroll.max_offset().x, px(0.0), "three short tabs fit");

        // Ten long tabs at 800px scroll, exactly as five did: nothing compresses.
        harness.update(cx, |harness, cx| {
            harness.count = 10;
            harness.title = LONG_TITLE;
            cx.notify();
        });
        let widths = tab_widths(handle, 10, cx);
        for width in &widths {
            assert!(
                (width - TAB_MAX_WIDTH).abs() < 1.0,
                "overflowing tabs must keep their natural width, measured {widths:?}"
            );
        }
        window_pump(handle, cx);
        assert!(
            scroll.max_offset().x > px(0.0),
            "ten capped tabs must overflow (the pagers' condition)"
        );

        // Widening the strip (a pane closes, the sidebar narrows) leaves the tab widths alone —
        // the bug this guards is tabs resizing with the strip instead of scrolling.
        harness.update(cx, |harness, cx| {
            harness.width = 1600.0;
            cx.notify();
        });
        let widths = tab_widths(handle, 10, cx);
        for width in &widths {
            assert!(
                (width - TAB_MAX_WIDTH).abs() < 1.0,
                "tabs must not resize with the strip, measured {widths:?}"
            );
        }
        window_pump(handle, cx);
        assert!(
            scroll.max_offset().x > px(0.0),
            "ten capped tabs must overflow 1600px too"
        );
    }

    #[gpui_kit::test]
    fn tab_close_buttons_sit_at_the_right_edge(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let scroll = ScrollHandle::new();
        let harness = cx.update(|cx| {
            cx.new(|_| StripHarness {
                scroll: scroll.clone(),
                count: 3,
                width: 800.0,
                title: "q",
            })
        });
        let (handle, harness) =
            crate::app::open_test_window(cx, size(px(1000.0), px(200.0)), harness);

        let close_insets = |cx: &mut TestAppContext| -> Vec<f32> {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (0..3)
                    .map(|index| {
                        let tab = window.find(tab_id(index)).bounds();
                        let close = window
                            .find(SharedString::from(format!("test-tab-close-{index}")))
                            .bounds();
                        f32::from(
                            (tab.origin.x + tab.size.width) - (close.origin.x + close.size.width),
                        )
                    })
                    .collect()
            })
            .expect("window is alive")
        };

        // Short titles keep the minimum tab width; the close button still hugs the right padding.
        for inset in close_insets(cx) {
            assert!(
                (inset - 8.0).abs() < 1.5,
                "close should sit at the right padding, inset {inset}"
            );
        }

        // Long titles stretch to the cap; the close button stays pinned to the right edge.
        harness.update(cx, |harness, cx| {
            harness.title = LONG_TITLE;
            cx.notify();
        });
        for inset in close_insets(cx) {
            assert!(
                (inset - 8.0).abs() < 1.5,
                "close should stay at the right padding with a long title, inset {inset}"
            );
        }
    }

    #[test]
    fn tab_drop_target_highlights_the_landing_side() {
        let dragged = DraggedTab {
            source: TabTarget::Grid(0),
            source_index: 2,
        };
        let edge = |value: f32| gpui::AbsoluteLength::Pixels(px(value));

        // Dropping on a tab to the left lands before it: the target's left edge lights up.
        let left =
            tab_drop_target_style(gpui::StyleRefinement::default(), Theme::dark(), 0, &dragged);
        assert_eq!(left.border_widths.left, Some(edge(2.0)));
        assert!(left.border_widths.right.is_none());
        assert!(left.background.is_some());

        // Dropping on a tab to the right lands after it: the right edge lights up.
        let right =
            tab_drop_target_style(gpui::StyleRefinement::default(), Theme::dark(), 4, &dragged);
        assert_eq!(right.border_widths.right, Some(edge(2.0)));
        assert!(right.border_widths.left.is_none());
        assert!(right.background.is_some());

        // Its own slot stays plain: dropping back where it started is a no-op.
        let own =
            tab_drop_target_style(gpui::StyleRefinement::default(), Theme::dark(), 2, &dragged);
        assert!(own.background.is_none());
        assert!(own.border_widths.left.is_none());
        assert!(own.border_widths.right.is_none());
    }

    #[test]
    fn tab_drop_reorders_to_the_highlighted_side() {
        // Dropping A on C puts it after C (C's right edge was highlighted).
        let mut tabs = vec!["A", "B", "C"];
        move_tab_in_order(&mut tabs, 0, 2);
        assert_eq!(tabs, ["B", "C", "A"]);

        // Dropping C on A puts it before A (A's left edge was highlighted).
        let mut tabs = vec!["A", "B", "C"];
        move_tab_in_order(&mut tabs, 2, 0);
        assert_eq!(tabs, ["C", "A", "B"]);

        // Dropping B on C puts it after C, and on A before A.
        let mut tabs = vec!["A", "B", "C"];
        move_tab_in_order(&mut tabs, 1, 2);
        assert_eq!(tabs, ["A", "C", "B"]);
        let mut tabs = vec!["A", "B", "C"];
        move_tab_in_order(&mut tabs, 1, 0);
        assert_eq!(tabs, ["B", "A", "C"]);

        // Dropping on itself, or past the last tab, changes nothing / appends.
        let mut tabs = vec!["A", "B", "C"];
        move_tab_in_order(&mut tabs, 1, 1);
        assert_eq!(tabs, ["A", "B", "C"]);
        move_tab_in_order(&mut tabs, 1, usize::MAX);
        assert_eq!(tabs, ["A", "C", "B"]);
    }

    fn window_pump(handle: gpui::AnyWindowHandle, cx: &mut TestAppContext) {
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("window is alive");
    }
}

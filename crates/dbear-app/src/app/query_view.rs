use super::query::query_file_key;
use super::ui::spinner::Spinner;
use super::*;
use gpui_kit::component::{resizable_panel, v_resizable};

impl AppView {
    pub(super) fn render_query_view(
        &mut self,
        query_index: usize,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let (is_routine, is_view) = match self.queries.get(query_index) {
            Some(query) => (query.routine.is_some(), query.view.is_some()),
            None => return div().into_any_element(),
        };
        if is_routine {
            return self.render_routine_view(query_index, cx);
        }
        if is_view {
            return self.render_view_view(query_index, cx);
        }
        self.sync_query_selection(query_index, cx);
        if !self.query_result_height_ready {
            self.query_result_height =
                default_query_result_height(f32::from(window.viewport_size().height));
            self.query_result_height_ready = true;
        }
        let theme = self.theme;
        let is_batch = self
            .queries
            .get(query_index)
            .is_some_and(|query| query.batch.is_some());
        let (
            running,
            grid_id,
            has_error,
            has_results,
            active_result,
            result_maximized,
            result_hidden,
        ) = {
            let Some(query) = self.queries.get(query_index) else {
                return div().into_any_element();
            };
            (
                query.running,
                query.grid_id,
                query.result_error.is_some(),
                if is_batch {
                    query.running
                        || query.last_elapsed.is_some()
                        || query.result_error.is_some()
                        || query.batch.as_ref().is_some_and(|batch| {
                            batch
                                .targets
                                .iter()
                                .any(|target| !target.results.is_empty() || target.error.is_some())
                        })
                } else {
                    !query.results.is_empty()
                },
                query.active_result,
                query.result_maximized,
                query.result_hidden,
            )
        };

        // DBeaver's SQL editor panel (`SQLEditor.createPartControl`): the vertical action
        // toolbar on the left, the editor in the middle and the optional side-panel folder on
        // the right; the results area sits below the whole editor panel.
        let editor = self.render_query_editor(query_index, cx);
        let sidebar = self.render_query_side_toolbar(query_index, cx);
        // DBeaver's `sqlExtraPanelSash` takes about a third of the editor width; clamp it so the
        // editor keeps room on narrow windows and the panel does not grow unboundedly.
        let extra_width = (f32::from(window.viewport_size().width) * 0.25).clamp(300.0, 460.0);
        let extra_panels = self.render_query_extra_panels(query_index, extra_width, cx);
        let editor_area = div()
            .flex()
            .flex_row()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(sidebar)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(editor),
                    )
                    .children(extra_panels),
            );

        let result_grid = grid_id.and_then(|id| {
            self.grids
                .iter()
                .find(|grid| grid.read(cx).state.id == id)
                .cloned()
        });
        let has_result_panel = running || has_error || has_results || result_grid.is_some();
        let body: AnyElement = if !has_result_panel || result_hidden {
            editor_area.into_any_element()
        } else {
            // `active_result` is 0 for the 统计 tab, 1..=n for the n-th result set (or the n-th
            // connection page of a group query).
            let result_body: AnyElement = if is_batch {
                // A group run keeps every connection's state in its own page and updates it live;
                // there is no single "running" placeholder covering them all.
                self.render_group_result(query_index, cx)
            } else if running {
                div()
                    .flex_1()
                    .p_2()
                    .text_color(rgb(theme.text_muted))
                    .child(t!("query.running").to_string())
                    .into_any_element()
            } else if active_result == 0 || has_error {
                self.render_query_info(query_index, cx)
            } else if let Some(grid) = result_grid {
                let chart_open = self
                    .queries
                    .get(query_index)
                    .is_some_and(|query| query.chart.open && query.batch.is_none());
                if chart_open {
                    self.render_query_chart(query_index, grid, cx)
                } else {
                    grid.into_any_element()
                }
            } else {
                div().into_any_element()
            };
            let mut panel = div()
                .flex()
                .flex_col()
                .size_full()
                .min_h(px(0.0))
                .overflow_hidden()
                .bg(rgb(theme.editor_bg));
            if has_results {
                panel = panel.child(self.render_query_result_tabs(query_index, cx));
            }
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(result_body),
            );
            if result_maximized {
                // Maximized results: the grid owns the whole editor/result area. The editor is
                // still built above so its text and scroll state survive the toggle.
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(panel)
                    .into_any_element()
            } else {
                // The kit's vertical resizable group owns the editor/result split and its divider;
                // the result panel keeps the height the user drags it to (and its own min/max), and
                // the editor takes the rest.
                let editor_panel = resizable_panel()
                    .size_range(px(QUERY_EDITOR_MIN_HEIGHT)..Pixels::MAX)
                    .child(editor_area);
                let result_panel = resizable_panel()
                    .size(px(self.query_result_height))
                    .size_range(px(QUERY_RESULT_MIN_HEIGHT)..px(QUERY_RESULT_MAX_HEIGHT))
                    .fixed()
                    .child(panel);
                let app = cx.entity().downgrade();
                let split = v_resizable("query-split")
                    .on_resize(move |state, _window, cx| {
                        let Some(height) = state.read(cx).sizes().get(1).copied() else {
                            return;
                        };
                        if let Some(app) = app.upgrade() {
                            app.update(cx, |this, _| {
                                this.query_result_height = f32::from(height);
                            });
                        }
                    })
                    .child(editor_panel)
                    .child(result_panel);
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(split)
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(0.0))
            .key_context(QUERY_EDITOR_CONTEXT)
            .on_action(cx.listener(move |this, _: &RunInNewTab, _window, cx| {
                this.activate_query(query_index, cx);
                this.run_query_new_tab(RunScope::SelectionOrStatement, cx);
            }))
            .on_action(cx.listener(move |this, _: &RunScriptNewTab, _window, cx| {
                this.activate_query(query_index, cx);
                this.run_script_new_tab(cx);
            }))
            .on_action(
                cx.listener(move |this, _: &RunScriptFromPosition, _window, cx| {
                    this.activate_query(query_index, cx);
                    this.run_script_from_position(cx);
                }),
            )
            .on_action(cx.listener(move |this, _: &RunCount, _window, cx| {
                this.activate_query(query_index, cx);
                this.run_query_count(cx);
            }))
            .on_action(cx.listener(move |this, _: &RunExpression, _window, cx| {
                this.activate_query(query_index, cx);
                this.run_query_expression(cx);
            }))
            .on_action(cx.listener(move |this, _: &QueryNext, window, cx| {
                this.jump_query_statement(query_index, true, window, cx);
            }))
            .on_action(cx.listener(move |this, _: &QueryPrev, window, cx| {
                this.jump_query_statement(query_index, false, window, cx);
            }))
            .on_action(
                cx.listener(move |this, _: &GotoMatchingBracket, window, cx| {
                    this.jump_matching_bracket(query_index, false, window, cx);
                }),
            )
            .on_action(
                cx.listener(move |this, _: &SelectToMatchingBracket, window, cx| {
                    this.jump_matching_bracket(query_index, true, window, cx);
                }),
            )
            .on_action(
                cx.listener(move |this, _: &ToggleResultPanel, _window, cx| {
                    this.toggle_query_result_panel(query_index, cx);
                }),
            )
            .on_action(
                cx.listener(move |this, _: &MaximizeResultPanel, _window, cx| {
                    this.toggle_query_result_maximize(query_index, cx);
                }),
            )
            .on_action(cx.listener(move |this, _: &ToggleWordWrap, window, cx| {
                this.toggle_editor_word_wrap(window, cx);
            }))
            .on_action(
                cx.listener(move |this, _: &ToggleBlockComment, window, cx| {
                    this.edit_query_lines(query_index, window, cx, |text, selection| {
                        Some(line_edit::toggle_block_comment(text, selection))
                    });
                }),
            )
            .on_action(cx.listener(move |this, _: &ShowOutput, _window, cx| {
                this.toggle_sql_extra_panel(query_index, SqlExtraPanel::Output, cx);
            }))
            .on_action(cx.listener(move |this, _: &ShowExecutionLog, _window, cx| {
                this.toggle_sql_extra_panel(query_index, SqlExtraPanel::ExecutionLog, cx);
            }))
            .on_action(cx.listener(move |this, _: &ShowVariables, _window, cx| {
                this.toggle_sql_extra_panel(query_index, SqlExtraPanel::Variables, cx);
            }))
            .on_action(cx.listener(move |this, _: &ShowOutline, _window, cx| {
                this.toggle_sql_extra_panel(query_index, SqlExtraPanel::Outline, cx);
            }))
            .on_action(cx.listener(move |this, _: &CloseResultTab, _window, cx| {
                this.close_active_query_result_tab(query_index, cx);
            }))
            .child(body)
            .into_any_element()
    }

    /// The bottom result tabs (DBeaver's `SQLEditor.resultTabs`): the 统计 tab when DBeaver would
    /// show it, then one 结果 / 执行计划 tag per result set. The tags scroll horizontally and, only
    /// when they do not all fit, ◀ / ▶ buttons page them — the same pattern as the main tab bar
    /// above the pane.
    fn render_query_result_tabs(
        &self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let Some(query) = self.queries.get(query_index) else {
            return div().into_any_element();
        };
        let theme = self.theme;
        let scroll = query.result_tabs.scroll.clone();
        let show_arrows = query.result_tabs.overflow.get();
        let stats_tab = query_shows_stats_tab(query).then(|| {
            self.query_result_tab(
                query_index,
                SharedString::from("query-result-info"),
                t!("query.info_tab").to_string(),
                0,
                query.active_result == 0,
                "icons/page_data_grid.svg",
                false,
                cx,
            )
        });

        let mut strip = div()
            .id("query-result-tab-strip")
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_1()
            .min_w(px(0.0))
            .overflow_x_scroll()
            .track_scroll(&scroll);
        if let Some(batch) = &query.batch {
            // One tag per connection: a failed connection (or a missing password) has a page to
            // report itself in, so every target gets a tag whether or not it produced a grid.
            for (index, target) in batch.targets.iter().enumerate() {
                strip = strip.child(self.group_query_result_tab(
                    query_index,
                    index,
                    target,
                    query.active_result == index + 1,
                    cx,
                ));
            }
        } else {
            let mut result_number = 0usize;
            for (index, result) in query.results.iter().enumerate() {
                if query.result_grids.get(index).copied().flatten().is_none() {
                    continue;
                }
                result_number += 1;
                // An `EXPLAIN` run reports its plan in a 执行计划 tab (DBeaver's naming).
                let (title, icon) = if result.plan {
                    (
                        t!("query.plan_tab", n = result_number).to_string(),
                        "icons/page_explain_plan.svg",
                    )
                } else {
                    (
                        t!("query.result_tab", n = result_number).to_string(),
                        "icons/page_data_grid.svg",
                    )
                };
                strip = strip.child(self.query_result_tab(
                    query_index,
                    SharedString::from(format!("query-result-{index}")),
                    title,
                    result_number,
                    query.active_result == result_number,
                    icon,
                    true,
                    cx,
                ));
            }
        }

        // The strip's content width is only known after layout, so a measurement canvas records
        // the overflow state and asks for one more frame when it changes; the buttons are drawn
        // from the previous measurement.
        let measure_scroll = scroll.clone();
        let overflow = query.result_tabs.overflow.clone();
        let measure = canvas(
            |_bounds, _window: &mut Window, _cx: &mut App| {},
            move |_bounds, _state, window: &mut Window, _cx: &mut App| {
                let overflows = measure_scroll.max_offset().x > px(0.0);
                if overflow.get() != overflows {
                    overflow.set(overflows);
                    window.request_animation_frame();
                }
            },
        );

        let mut bar = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(26.0))
            .flex_none()
            .px_2()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .children(stats_tab);
        if show_arrows {
            bar = bar.child(self.query_result_scroll_button(query_index, true, cx));
        }
        bar = bar.child(strip);
        if show_arrows {
            bar = bar.child(self.query_result_scroll_button(query_index, false, cx));
        }
        let maximized = query.result_maximized;
        let chart_available =
            query.batch.is_none() && query.result_grids.iter().any(|grid| grid.is_some());
        if chart_available {
            bar = bar.child(self.query_result_chart_button(query_index, query.chart.open, cx));
        }
        bar = bar.child(self.query_result_maximize_button(query_index, maximized, cx));
        bar.child(measure.absolute().inset_0()).into_any_element()
    }

    /// The 图表 toggle at the right end of the result tab strip: switches the active result grid
    /// to the bar / line / pie chart view (and back). Hidden for group queries.
    fn query_result_chart_button(
        &self,
        query_index: usize,
        active: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let label = t!("query.chart_toggle").to_string();
        let tooltip = label.clone();
        div()
            .id(SharedString::from(format!(
                "query-result-chart-{query_index}"
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(20.0))
            .px_1p5()
            .flex_none()
            .rounded(px(4.0))
            .cursor_pointer()
            .text_color(rgb(if active {
                theme.brand
            } else {
                theme.text_muted
            }))
            .when(active, move |style| style.bg(rgb(theme.brand_muted)))
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .tooltip(ui::text_tooltip(tooltip))
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.toggle_query_chart(query_index, cx);
            }))
            .child(
                svg()
                    .path("icons/dashboard.svg")
                    .w(px(13.0))
                    .h(px(13.0))
                    .flex_none()
                    .text_color(rgb(if active {
                        theme.brand
                    } else {
                        theme.text_muted
                    })),
            )
            .child(div().text_size(px(11.0)).child(SharedString::from(label)))
            .into_any_element()
    }

    /// Toggle the active result's 图表 view. Opening from the 信息 tab jumps to the first result
    /// set because the chart needs a grid's columns and rows.
    pub(super) fn toggle_query_chart(&mut self, query_index: usize, cx: &mut Context<'_, Self>) {
        let Some(query) = self.queries.get_mut(query_index) else {
            return;
        };
        if query.batch.is_some() {
            return;
        }
        if query.chart.open {
            query.chart.open = false;
            cx.notify();
            return;
        }
        if query.active_result == 0 {
            let Some(first_tab) = query
                .result_grids
                .iter()
                .position(|grid| grid.is_some())
                .map(|index| index + 1)
            else {
                return;
            };
            query.chart.open = true;
            self.select_query_result(first_tab, cx);
            return;
        }
        query.chart.open = true;
        cx.notify();
    }

    /// Lazily create the chart toolbar's X-column picker.
    fn ensure_query_chart_combo(&mut self, cx: &mut Context<'_, Self>) {
        if self.query_chart_x_combo.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        let placeholder = t!("query.chart_x_auto").to_string();
        let combo = cx.new(|cx| {
            let weak = weak.clone();
            ComboBox::new(theme, Vec::new(), placeholder, 180.0, cx)
                .field_width(160.0)
                .height(24.0)
                .text_size(11.5)
                .searchable(true)
                .on_select(Rc::new(move |value, _window, cx| {
                    let value = value.to_string();
                    let _ = weak.update(cx, |app, cx| {
                        if let Some(index) = app.active_query
                            && let Some(query) = app.queries.get_mut(index)
                        {
                            query.chart.x_column = value.parse::<usize>().ok();
                            cx.notify();
                        }
                    });
                }))
        });
        self.query_chart_x_combo = Some(combo);
    }

    /// Draw the active result grid's chart view: chart-type buttons, the X-column picker and the
    /// rendered bar / line / pie chart built from the grid's visible columns and loaded rows.
    fn render_query_chart(
        &mut self,
        query_index: usize,
        grid: Entity<GridView>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        self.ensure_query_chart_combo(cx);
        let theme = self.theme;
        let (column_names, source_indices, rows) = {
            let state = &grid.read(cx).state;
            let visible = state.visible_columns.min(state.columns.len());
            let names = (0..visible)
                .map(|index| state.columns[index].name.clone())
                .collect::<Vec<_>>();
            let sources = (0..visible)
                .map(|index| state.column_order.get(index).copied().unwrap_or(index))
                .collect::<Vec<_>>();
            (names, sources, state.rows.clone())
        };
        let (chart_type, x_source) = self
            .queries
            .get(query_index)
            .map(|query| (query.chart.chart_type.clone(), query.chart.x_column))
            .unwrap_or_else(|| ("bar".to_string(), None));
        let kind = charts::ChartKind::from_setting(&chart_type);
        let x_display =
            x_source.and_then(|source| source_indices.iter().position(|column| *column == source));
        let data = charts::ChartData::from_rows_mapped(
            &column_names,
            &rows,
            Some(&source_indices),
            x_display,
        );

        let mut x_options = vec![ComboOption::new("", t!("query.chart_x_auto").to_string())];
        for (display, &source) in source_indices.iter().enumerate() {
            x_options.push(ComboOption::new(
                source.to_string(),
                column_names[display].clone(),
            ));
        }
        let selected_x = x_source
            .filter(|source| source_indices.contains(source))
            .map(|source| source.to_string())
            .unwrap_or_default();
        if let Some(combo) = self.query_chart_x_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(x_options, cx);
                combo.set_selected(selected_x, cx);
            });
        }

        let mut toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(theme.border));
        for kind_option in [
            charts::ChartKind::Bar,
            charts::ChartKind::Line,
            charts::ChartKind::Pie,
        ] {
            let kind_value = kind_option.setting_value();
            let active = kind == kind_option;
            toolbar = toolbar.child(ui::button(
                SharedString::from(format!("query-chart-{query_index}-{kind_value}")),
                t!(kind_option.label_key()).to_string(),
                if active {
                    ButtonKind::Default
                } else {
                    ButtonKind::Normal
                },
                theme,
                cx.listener(move |this, _event, _window, cx| {
                    if let Some(query) = this.queries.get_mut(query_index) {
                        query.chart.chart_type = kind_value.to_string();
                        cx.notify();
                    }
                }),
            ));
        }
        toolbar = toolbar
            .child(
                div()
                    .ml_2()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(SharedString::from(t!("query.chart_x_label").to_string())),
            )
            .children(self.query_chart_x_combo.clone());

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(0.0))
            .bg(rgb(theme.editor_bg))
            .child(toolbar)
            .child(
                div()
                    .id("query-chart-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p_2()
                    .child(charts::render_chart(
                        "query-result-chart",
                        &data,
                        kind,
                        charts::ChartNumberFormat::Decimal,
                        190.0,
                        theme,
                    )),
            )
            .into_any_element()
    }

    /// The result panel's maximize / restore toggle, pinned to the right end of the result tab
    /// strip. Maximizing hides the editor so the grid takes every pixel of the split area.
    fn query_result_maximize_button(
        &self,
        query_index: usize,
        maximized: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let label = t!(if maximized {
            "query.result_restore"
        } else {
            "query.result_maximize"
        })
        .to_string();
        div()
            .id("query-result-maximize")
            .flex()
            .items_center()
            .justify_center()
            .w(px(20.0))
            .h(px(20.0))
            .flex_none()
            .rounded(px(4.0))
            .cursor_pointer()
            .text_color(rgb(theme.text_muted))
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .tooltip(ui::text_tooltip(label))
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.toggle_query_result_maximize(query_index, cx);
            }))
            .child(
                svg()
                    .path(if maximized {
                        "icons/restore.svg"
                    } else {
                        "icons/maximize.svg"
                    })
                    .w(px(13.0))
                    .h(px(13.0))
                    .flex_none()
                    .text_color(rgb(theme.text_muted)),
            )
            .into_any_element()
    }

    pub(super) fn toggle_query_result_maximize(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(query) = self.queries.get_mut(query_index) {
            query.result_maximized = !query.result_maximized;
            if query.result_maximized {
                query.result_hidden = false;
            }
            cx.notify();
        }
    }

    /// One ◀ / ▶ button of the result tab strip: it pans the tags by about a page.
    fn query_result_scroll_button(
        &self,
        query_index: usize,
        left: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let scroll = self
            .queries
            .get(query_index)
            .map(|query| query.result_tabs.scroll.clone());
        let icon = if left {
            "icons/tab-prev.svg"
        } else {
            "icons/tab-next.svg"
        };
        div()
            .id(SharedString::from(format!(
                "query-result-scroll-{}-{query_index}",
                if left { "left" } else { "right" }
            )))
            .flex()
            .items_center()
            .justify_center()
            .w(px(18.0))
            .h(px(18.0))
            .flex_none()
            .rounded(px(4.0))
            .cursor_pointer()
            .text_color(rgb(theme.text_muted))
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(cx.listener(move |this, _event, _window, cx| {
                let Some(scroll) = scroll.clone() else {
                    return;
                };
                if this.query_result_scroll(&scroll, if left { -180.0 } else { 180.0 }) {
                    cx.notify();
                }
            }))
            .child(
                svg()
                    .path(icon)
                    .w(px(12.0))
                    .h(px(12.0))
                    .flex_none()
                    .text_color(rgb(theme.text_muted)),
            )
            .into_any_element()
    }

    /// Pan the result tab strip by `delta` px. Returns whether it moved.
    fn query_result_scroll(&self, scroll: &ScrollHandle, delta: f32) -> bool {
        let max = f32::from(scroll.max_offset().x);
        if max <= 0.0 {
            return false;
        }
        let current = -f32::from(scroll.offset().x);
        let next = (current + delta).clamp(0.0, max);
        if next == current {
            return false;
        }
        let y = scroll.offset().y;
        scroll.set_offset(Point::new(px(-next), y));
        true
    }

    /// One bottom result tag. `tab` is the value [`AppView::select_query_result`] selects.
    #[allow(clippy::too_many_arguments)]
    fn query_result_tab(
        &self,
        query_index: usize,
        id: SharedString,
        label: String,
        tab: usize,
        active: bool,
        icon: &'static str,
        closable: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let close_id = SharedString::from(format!("{id}-close"));
        let mut element = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .h(px(20.0))
            .px_2()
            .rounded(px(4.0))
            .text_size(px(11.5))
            .cursor_pointer()
            .when(active, move |style| {
                style
                    .bg(rgb(theme.editor_bg))
                    .border_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text))
            })
            .when(!active, move |style| {
                style
                    .bg(rgb(theme.button_bg))
                    .border_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text_muted))
                    .hover(move |style| style.text_color(rgb(theme.text)))
            })
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.select_query_result(tab, cx);
            }))
            .child(svg().path(icon).w(px(12.0)).h(px(12.0)).flex_none())
            .child(label);
        if closable {
            element = element.child(
                div()
                    .id(close_id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(13.0))
                    .h(px(13.0))
                    .rounded(px(3.0))
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        cx.stop_propagation();
                        this.close_query_result_tab(query_index, tab, cx);
                    }))
                    .child(
                        svg()
                            .path("icons/cross.svg")
                            .w(px(9.0))
                            .h(px(9.0))
                            .text_color(rgb(theme.text_muted)),
                    ),
            );
        }
        element.into_any_element()
    }

    /// One group-query result tag: the connection's name, a status dot (red for a failure or a
    /// missing password, brand while connecting/running), and a tooltip with the state.
    fn group_query_result_tab(
        &self,
        query_index: usize,
        target_index: usize,
        target: &BatchTarget,
        active: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let dot = if target.has_error() {
            Some(theme.danger)
        } else {
            match target.state {
                BatchTargetState::Connecting | BatchTargetState::Running => Some(theme.brand),
                _ => None,
            }
        };
        let tooltip = format!(
            "{} · {}",
            target.name,
            super::query_editor::batch_state_label(
                if target.state == BatchTargetState::Done && target.has_error() {
                    BatchTargetState::Failed
                } else {
                    target.state
                }
            )
        );
        div()
            .id(SharedString::from(format!(
                "query-result-target-{query_index}-{target_index}"
            )))
            .flex()
            .items_center()
            .gap_1()
            .h(px(20.0))
            .px_2()
            .max_w(px(200.0))
            .rounded(px(4.0))
            .text_size(px(11.5))
            .cursor_pointer()
            .when(active, move |style| {
                style
                    .bg(rgb(theme.editor_bg))
                    .border_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text))
            })
            .when(!active, move |style| {
                style
                    .bg(rgb(theme.button_bg))
                    .border_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text_muted))
                    .hover(move |style| style.text_color(rgb(theme.text)))
            })
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.select_query_result(target_index + 1, cx);
            }))
            .children(dot.map(|color| {
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .flex_none()
                    .rounded_full()
                    .bg(rgb(color))
            }))
            .child(div().min_w(px(0.0)).truncate().child(target.name.clone()))
            .tooltip(ui::text_tooltip(tooltip))
            .into_any_element()
    }

    /// The body of the bottom panel for a group query: the 信息 page, or the active connection's
    /// page. A group tab always keeps one page per connection, even when the run failed before
    /// producing a grid.
    fn render_group_result(
        &mut self,
        query_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let active = self
            .queries
            .get(query_index)
            .map(|query| query.active_result)
            .unwrap_or(0);
        if active == 0 {
            return self.render_query_info(query_index, cx);
        }
        self.render_group_target_page(query_index, active - 1, cx)
    }

    /// One connection's result page: its state while running, or its statement results/error.
    fn render_group_target_page(
        &mut self,
        query_index: usize,
        target_index: usize,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(query) = self.queries.get(query_index) else {
            return div().into_any_element();
        };
        let tab_id = query.id;
        let Some(target) = query
            .batch
            .as_ref()
            .and_then(|batch| batch.targets.get(target_index))
        else {
            return div().into_any_element();
        };
        let name = target.name.clone();
        let state = target.state;
        let error = target.error.clone();
        let skipped = target.skipped;

        match state {
            BatchTargetState::Pending => {
                return self.group_status_page(t!("query.batch.state_pending").to_string(), false);
            }
            BatchTargetState::Connecting => {
                return self
                    .group_status_page(t!("query.batch.state_connecting").to_string(), true);
            }
            BatchTargetState::Running => {
                return self.group_status_page(t!("query.batch.state_running").to_string(), true);
            }
            BatchTargetState::Stopped => {
                return self.group_status_page(t!("query.batch.state_stopped").to_string(), false);
            }
            BatchTargetState::Failed | BatchTargetState::NeedsPassword => {
                let title = super::query_editor::batch_state_label(state);
                let mut detail = format!(
                    "{name}\n\n{}",
                    error.unwrap_or_else(|| t!("query.batch.no_error_detail").to_string())
                );
                if state == BatchTargetState::NeedsPassword {
                    detail.push_str("\n\n");
                    detail.push_str(t!("query.batch.needs_password_hint").as_ref());
                }
                return self.render_group_error_page(tab_id, title, detail, cx);
            }
            BatchTargetState::Done => {}
        }

        // The connection is done: extract the small per-statement metadata, then release the
        // `queries` borrow so the error editor/grid renderers can use `&mut self`.
        let (results_len, active_result, statements) = {
            let Some(target) = self
                .queries
                .get(query_index)
                .and_then(|query| query.batch.as_ref())
                .and_then(|batch| batch.targets.get(target_index))
            else {
                return div().into_any_element();
            };
            (
                target.results.len(),
                target.active_result,
                target
                    .results
                    .iter()
                    .map(|result| {
                        (
                            result.statement.clone(),
                            result.error.clone(),
                            result.grid_id,
                            result.has_result_set,
                            result.row_count,
                            result.rows_affected,
                            result.elapsed,
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        };
        if results_len == 0 {
            return self.group_status_page(t!("query.batch.no_results").to_string(), false);
        }
        let active_result = active_result.min(results_len - 1);

        let mut page = div().flex().flex_col().flex_1().min_h(px(0.0));
        if results_len > 1 {
            let mut tabs = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .flex_none()
                .bg(rgb(theme.toolbar_bg))
                .border_b_1()
                .border_color(rgb(theme.border));
            for (index, (_, error, _, _, _, _, _)) in statements.iter().enumerate() {
                let active = index == active_result;
                let dot = error.as_ref().map(|_| theme.danger);
                tabs = tabs.child(
                    div()
                        .id(SharedString::from(format!(
                            "group-statement-{query_index}-{target_index}-{index}"
                        )))
                        .flex()
                        .items_center()
                        .gap_1()
                        .h(px(20.0))
                        .px_2()
                        .rounded(px(4.0))
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .when(active, move |style| {
                            style
                                .bg(rgb(theme.editor_bg))
                                .border_1()
                                .border_color(rgb(theme.border))
                                .text_color(rgb(theme.text))
                        })
                        .when(!active, move |style| {
                            style
                                .bg(rgb(theme.button_bg))
                                .border_1()
                                .border_color(rgb(theme.border))
                                .text_color(rgb(theme.text_muted))
                        })
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.select_group_statement(query_index, target_index, index, cx);
                        }))
                        .children(dot.map(|color| {
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(color))
                        }))
                        .child(t!("query.batch.statement_tab", n = index + 1).to_string()),
                );
            }
            page = page.child(tabs);
        }
        if skipped > 0 {
            page = page.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.warning))
                    .child(t!("query.batch.skipped", count = skipped).to_string()),
            );
        }
        let Some((
            statement,
            statement_error,
            grid_id,
            has_result_set,
            row_count,
            rows_affected,
            result_elapsed,
        )) = statements.get(active_result)
        else {
            return div().into_any_element();
        };
        if let Some(error) = statement_error {
            let detail = format!(
                "{} · {name}\n\n{statement}\n\n{error}",
                t!("query.batch.statement_error")
            );
            page.child(self.render_group_error_page(
                tab_id,
                t!("query.batch.statement_error").to_string(),
                detail,
                cx,
            ))
            .into_any_element()
        } else if let Some(grid_id) = grid_id {
            if let Some(grid) = self
                .grids
                .iter()
                .find(|grid| grid.read(cx).state.id == *grid_id)
                .cloned()
            {
                page.child(grid).into_any_element()
            } else {
                div().into_any_element()
            }
        } else {
            let outcome = if *has_result_set {
                t!("query.result_rows", count = row_count).to_string()
            } else if *rows_affected > 0 {
                t!("query.rows_affected", count = rows_affected).to_string()
            } else {
                t!("query.executed").to_string()
            };
            let line = format!(
                "> {outcome}  ·  {} {}",
                t!("query.elapsed"),
                super::query_editor::format_elapsed(*result_elapsed)
            );
            page.child(
                div()
                    .flex()
                    .flex_1()
                    .p_3()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(line),
            )
            .into_any_element()
        }
    }

    /// A centered status page (pending / connecting / running / stopped).
    fn group_status_page(&self, label: String, spinning: bool) -> AnyElement {
        let theme = self.theme;
        let mut row = div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_2()
            .py_4()
            .text_size(px(12.0))
            .text_color(rgb(theme.text_muted));
        if spinning {
            row = row.child(Spinner::new().color(rgb(theme.text_muted).into()));
        }
        row.child(label).into_any_element()
    }

    /// A connection/statement error, with a read-only selectable/copyable editor (the same rule as
    /// the 信息 log: text the user must copy goes through `ui::SqlEditor`).
    fn render_group_error_page(
        &mut self,
        tab_id: u64,
        title: String,
        detail: String,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let editor = self
            .batch_error_editors
            .entry(tab_id)
            .or_insert_with(|| {
                cx.new(|cx| {
                    ui::SqlEditor::new(cx).options(ui::SqlEditorOptions {
                        language: "text".into(),
                        font_size: 12.0,
                        line_number: false,
                        readonly: true,
                        ..Default::default()
                    })
                })
            })
            .clone();
        if editor.read(cx).text() != detail {
            editor.update(cx, |editor, cx| editor.set_text(detail.clone(), cx));
        }
        let copy = detail.clone();
        div()
            .id(SharedString::from(format!("group-error-{tab_id}")))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        svg()
                            .path("icons/warning.svg")
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_none()
                            .text_color(rgb(theme.danger)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(rgb(theme.danger))
                            .child(title),
                    )
                    .child(
                        div()
                            .id("group-error-copy")
                            .flex_none()
                            .h(px(20.0))
                            .px_2()
                            .rounded(px(4.0))
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_muted))
                            .cursor_pointer()
                            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                            .on_click(cx.listener(move |_this, _event, _window, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    copy.clone(),
                                ));
                            }))
                            .child(t!("query.batch.copy_error").to_string()),
                    ),
            )
            .child(div().flex().flex_1().min_h(px(0.0)).child(editor))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn query_tool_button(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        color: u32,
        icon_color: u32,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(24.0))
            .rounded_sm()
            .text_size(px(12.0))
            .text_color(rgb(color))
            .when(enabled, move |style| {
                style
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .when(enabled, |this| this.on_click(on_click))
            // A disabled button (Stop while nothing runs, Run while running) looks disabled.
            .when(!enabled, |this| this.opacity(0.4))
            .child(
                svg()
                    .path(icon)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_none()
                    .text_color(rgb(icon_color)),
            )
            .child(label)
    }

    /// The saved-query list shown under the Queries main tab. Like the Backup tab, it is scoped to
    /// the selected (opened) database and behaves like a folder of `.sql` files: double-click opens,
    /// right-click (or F2 / Ctrl+C / Ctrl+V) manages the file. The list offers the shared
    /// 详细列表 / 平铺网格 layouts.
    pub(super) fn render_saved_queries(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let mut container = div()
            .id("saved-query-list")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .track_focus(&self.query_list_focus)
            .key_context(QUERY_LIST_CONTEXT)
            .on_action(cx.listener(|this, _: &QueryFocusSearch, window, cx| {
                this.focus_object_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameQueryFile, window, cx| {
                if let Some(index) = this.saved_query_selected {
                    this.begin_rename_query(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopyQueryFile, _window, cx| {
                if let Some(index) = this.saved_query_selected {
                    this.copy_query_file(index);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &PasteQueryFile, _window, cx| {
                this.paste_query_file(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAllQueries, _window, cx| {
                this.select_all_queries(cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // A click on the list background is "outside" the in-place rename editor, so it
                    // commits the rename (clicking a non-focusable area does not move focus, so the
                    // blur subscription alone would not end the edit).
                    if this.query_rename.is_some() {
                        this.submit_query_rename(cx);
                        window.focus(&this.query_list_focus, cx);
                        return;
                    }
                    window.focus(&this.query_list_focus, cx);
                    this.begin_marquee(MarqueeTarget::Queries, event.position, event.modifiers, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.context_menu = Some(ContextMenu {
                        target: ContextTarget::QueryList,
                        position: event.position,
                    });
                    cx.notify();
                }),
            )
            // The 平铺 grid draws its own horizontal scrollbar; these keep its drag alive anywhere
            // in the window while the pointer leaves the 14px track.
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.query_detail_columns.borrow_mut().drag_resize(event) {
                    cx.notify();
                }
                this.query_grid_drag(event, cx);
                this.drag_marquee(MarqueeTarget::Queries, event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.query_detail_columns.borrow_mut().end_resize() {
                        cx.notify();
                    }
                    this.query_grid_end(cx);
                    this.end_marquee(cx);
                }),
            );

        if !self.query_list_active(cx) {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .into_any_element();
        }

        let visible =
            self.sorted_visible_query_files(cx, &self.object_search_text(VIEW_PAGE_QUERIES));
        let body = match self.view_mode(VIEW_PAGE_QUERIES) {
            ViewMode::Detail => self.render_query_detail(&visible, theme, cx),
            ViewMode::Grid => self.render_query_tiles(&visible, theme, cx),
        };
        container = container.child(body);
        if let Some(rect) = self.marquee_rect_for(MarqueeTarget::Queries) {
            container = container.child(rect);
        }
        container.into_any_element()
    }

    /// The content-fitted widths of the Queries 详细列表 columns (名称 / 修改日期 / 文件大小).
    fn query_detail_widths(&self, visible: &[usize]) -> Vec<f32> {
        let mut longest = [
            ui::approx_text_width(&t!("common.name")) + 64.0,
            ui::approx_text_width(&t!("backup.field.modified")),
            ui::approx_text_width(&t!("backup.field.size")),
        ];
        for index in visible {
            let Some(file) = self.query_files.get(*index) else {
                continue;
            };
            longest[0] = longest[0].max(ui::approx_text_width(&file.name) + 64.0);
            longest[1] = longest[1].max(ui::approx_text_width(&query_modified_text(file)));
            longest[2] = longest[2].max(ui::approx_text_width(&human_size(file.size)));
        }
        vec![
            ui::detail_column_width(longest[0], 220.0),
            ui::detail_column_width(longest[1], 140.0),
            ui::detail_column_width(longest[2], 80.0),
        ]
    }

    /// The Queries 详细列表: a sortable table of the in-scope saved queries.
    fn render_query_detail(
        &self,
        visible: &[usize],
        theme: Theme,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let sort = self.query_sort;
        let fitted = self.query_detail_widths(visible);
        let widths = self.query_detail_columns.borrow_mut().resolve(&fitted);
        let mut header = ui::detail_header_row(theme);
        for (index, (id, label, column)) in [
            (
                "query-sort-name",
                t!("common.name").to_string(),
                QuerySortColumn::Name,
            ),
            (
                "query-sort-modified",
                t!("backup.field.modified").to_string(),
                QuerySortColumn::Modified,
            ),
            (
                "query-sort-size",
                t!("backup.field.size").to_string(),
                QuerySortColumn::Size,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let width = widths[index];
            let cell = ui::detail_header_cell(
                id,
                label,
                (sort.column == column).then_some(sort.descending),
                theme,
                cx.listener(move |this, _event, _window, cx| this.toggle_query_sort(column, cx)),
            );
            header = header.child(ui::detail_header_column(
                SharedString::from(format!("query-resize-{index}")),
                width,
                self.query_detail_columns.borrow().resizing(index),
                theme,
                cell,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.query_detail_columns.borrow_mut().begin_resize(
                        index,
                        event.position.x,
                        width,
                    );
                    cx.notify();
                }),
            ));
        }

        let mut list = ui::DetailList::new(
            "query-detail",
            &self.query_detail_scroll,
            ui::detail_content_width(&widths),
            header,
        );
        for &index in visible {
            list = list.child(self.query_detail_row(index, &widths, theme, cx));
        }
        list.render(theme)
    }

    /// One 详细列表 row of a saved query.
    fn query_detail_row(
        &self,
        index: usize,
        widths: &[f32],
        theme: Theme,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let file = &self.query_files[index];
        let key = query_file_key(file);
        let selected = self.query_selection.contains(&key);
        let name: AnyElement = match self.query_rename_input(index) {
            Some(input) => div()
                .w(px(widths[0]))
                .flex_none()
                .h(px(22.0))
                .child(ui::rename_field(theme, input))
                .into_any_element(),
            None => div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w(px(widths[0]))
                .flex_none()
                .overflow_hidden()
                .text_color(rgb(theme.text))
                .child(ui::leading_icon_badge(
                    "icons/queries.svg",
                    theme.icon_queries,
                    ui::DETAIL_BADGE_SIZE,
                ))
                .child(ui::detail_cell_text(
                    SharedString::from(format!("query-cell-{index}-0")),
                    file.name.clone(),
                ))
                .child(ui::tag_chip(QUERY_TAG.to_string(), theme))
                .into_any_element(),
        };
        let click_key = key.clone();
        let menu_key = key.clone();
        let row = ui::detail_row(
            SharedString::from(format!("query-file-{index}")),
            selected,
            theme,
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, _window, cx| {
            this.hit_query(&click_key, event.click_count(), event.modifiers(), cx);
            if this.click_opens(event.click_count(), event.modifiers()) {
                this.open_saved_query(index, cx);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                if !this.query_selection.contains(&menu_key) {
                    this.select_query_one(index);
                    this.sync_query_tree_cursor(cx);
                }
                this.context_menu = Some(ContextMenu {
                    target: ContextTarget::QueryFile { index },
                    position: event.position,
                });
                cx.notify();
            }),
        )
        .child(name)
        .child(
            div()
                .w(px(widths[1]))
                .flex_none()
                .text_color(rgb(theme.text_muted))
                .child(ui::detail_cell_text(
                    SharedString::from(format!("query-cell-{index}-1")),
                    query_modified_text(file),
                )),
        )
        .child(
            div()
                .w(px(widths[2]))
                .flex_none()
                .text_color(rgb(theme.text_muted))
                .child(ui::detail_cell_text(
                    SharedString::from(format!("query-cell-{index}-2")),
                    human_size(file.size),
                )),
        );
        list_ops::row_with_rect(cx.weak_entity(), row, MarqueeTarget::Queries, key)
    }

    /// The Queries 平铺网格: the in-scope saved queries in a column-major grid (items fill a column
    /// top-to-bottom, then wrap to the next column), scrolling horizontally like the object list.
    fn render_query_tiles(
        &self,
        visible: &[usize],
        theme: Theme,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let width = ui::grid_item_width(
            visible
                .iter()
                .filter_map(|index| self.query_files.get(*index))
                .map(|file| ui::approx_text_width(&file.name))
                .fold(0.0, f32::max),
        );
        let rows = self.query_grid.rows_per_column();
        let mut columns = ui::grid_columns();
        let mut column = ui::grid_column();
        let mut count = 0usize;
        for &index in visible {
            if count == rows {
                columns = columns.child(column);
                column = ui::grid_column();
                count = 0;
            }
            column = column.child(self.query_grid_item(index, theme, width, cx));
            count += 1;
        }
        if count > 0 {
            columns = columns.child(column);
        }

        let mut grid = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .overflow_hidden();
        grid = grid.child(self.query_grid.scroller("query-grid-scroll", columns));
        if self.query_grid.overflows() {
            grid = grid.child(
                self.query_grid
                    .scrollbar("query-grid-hscrollbar", theme)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            this.query_grid_begin(event.position.x, cx);
                        }),
                    ),
            );
        }
        grid.into_any_element()
    }

    /// One item of a 平铺网格 column: the query's icon badge and name.
    fn query_grid_item(
        &self,
        index: usize,
        theme: Theme,
        width: f32,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let file = &self.query_files[index];
        let key = query_file_key(file);
        let selected = self.query_selection.contains(&key);
        let title: AnyElement = match self.query_rename_input(index) {
            Some(input) => div()
                .flex_1()
                .min_w(px(0.0))
                .h(px(20.0))
                .child(ui::rename_field(theme, input))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(rgb(theme.text))
                .child(file.name.clone())
                .into_any_element(),
        };
        let click_key = key.clone();
        let menu_key = key.clone();
        let item = ui::grid_item_sized(
            SharedString::from(format!("query-tile-{index}")),
            selected,
            theme,
            width,
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, _window, cx| {
            this.hit_query(&click_key, event.click_count(), event.modifiers(), cx);
            if this.click_opens(event.click_count(), event.modifiers()) {
                this.open_saved_query(index, cx);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                if !this.query_selection.contains(&menu_key) {
                    this.select_query_one(index);
                    this.sync_query_tree_cursor(cx);
                }
                this.context_menu = Some(ContextMenu {
                    target: ContextTarget::QueryFile { index },
                    position: event.position,
                });
                cx.notify();
            }),
        )
        .child(ui::leading_icon_badge(
            "icons/queries.svg",
            theme.icon_queries,
            16.0,
        ))
        .child(title);
        list_ops::row_with_rect(cx.weak_entity(), item, MarqueeTarget::Queries, key)
    }

    /// Start dragging the 平铺 grid's horizontal scrollbar.
    fn query_grid_begin(&mut self, mouse_x: Pixels, cx: &mut Context<'_, Self>) {
        if self.query_grid.begin(mouse_x) {
            cx.notify();
        }
    }

    /// Continue dragging the 平铺 grid's horizontal scrollbar.
    fn query_grid_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<'_, Self>) {
        if self.query_grid.drag(event) {
            cx.notify();
        }
    }

    /// Finish dragging the 平铺 grid's horizontal scrollbar.
    fn query_grid_end(&mut self, cx: &mut Context<'_, Self>) {
        if self.query_grid.end() {
            cx.notify();
        }
    }

    /// The in-place rename editor for a query file, when it belongs to this row.
    fn query_rename_input(&self, index: usize) -> Option<Entity<TextInput>> {
        self.query_rename
            .as_ref()
            .filter(|edit| edit.index == index)
            .map(|edit| edit.input.clone())
    }
}

/// Whether the DBeaver-style 统计 tab should show for this run. DBeaver's default
/// `SHOW_STATISTICS_ON_EXECUTION` is `FOR_MULTIPLE_QUERIES`: a single successful SELECT with a
/// result grid shows only its result tab; multiple statements, DML without a result set, a
/// failure or skipped statements also show the statistics tab. Group queries always have the
/// 信息/计划 page.
fn query_shows_stats_tab(query: &QueryTab) -> bool {
    query.batch.is_some()
        || query.result_error.is_some()
        || query.skipped_statements > 0
        || query.results.len() != 1
        || query.result_grids.iter().all(Option::is_none)
}

/// The tag chip shown beside a saved query's name.
const QUERY_TAG: &str = "SQL";

/// A saved query's modified timestamp, or `--` when the filesystem did not report one.
fn query_modified_text(file: &QueryFileInfo) -> String {
    file.modified
        .map(format_file_time)
        .unwrap_or_else(|| "--".to_string())
}

#[cfg(test)]
mod tests {
    use super::default_query_result_height;

    #[test]
    fn the_result_panel_opens_at_half_the_window_clamped() {
        assert_eq!(default_query_result_height(720.0), 360.0);
        assert_eq!(default_query_result_height(1080.0), 540.0);
        assert_eq!(default_query_result_height(300.0), 240.0);
        assert_eq!(default_query_result_height(1600.0), 560.0);
    }
}

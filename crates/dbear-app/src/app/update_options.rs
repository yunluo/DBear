//! The Options → 更新 page: online update check, GitHub repository / mirror and 自动检查更新.

use gpui_kit::base::SelectableText;

use super::options::{section_label, setting_row, settings_card, toggle_row};
use super::toolbar::open_in_browser;
use super::*;

/// The 更新 page's GitHub 代理地址 choices: the official GitHub repository (default) and the
/// `gh.gitcafe.ink` mirror.
pub(super) fn update_repo_options() -> Vec<ComboOption> {
    vec![
        ComboOption::new(
            dbear_config::DEFAULT_UPDATE_REPO_URL,
            t!("options.update.repo_default").to_string(),
        ),
        ComboOption::new(
            super::update::MIRROR_UPDATE_REPO_URL,
            t!("options.update.repo_mirror").to_string(),
        ),
    ]
}

/// The download progress block shared by the update dialog and the 更新 page: a text line with
/// received/total MB and percent, and a thin progress bar.
pub(super) fn update_progress_block(received: u64, total: Option<u64>, theme: Theme) -> AnyElement {
    let text = match total.filter(|total| *total > 0) {
        Some(total) => {
            let received_mb = received as f64 / (1024.0 * 1024.0);
            let total_mb = total as f64 / (1024.0 * 1024.0);
            let percent = ((received as f64 / total as f64) * 100.0)
                .clamp(0.0, 100.0)
                .round() as u32;
            t!(
                "update.dialog.download_progress",
                received = format!("{received_mb:.1}"),
                total = format!("{total_mb:.1}"),
                percent = percent.to_string()
            )
            .to_string()
        }
        None => {
            let received_mb = received as f64 / (1024.0 * 1024.0);
            t!(
                "update.dialog.download_bytes",
                received = format!("{received_mb:.1}")
            )
            .to_string()
        }
    };
    let fraction = total
        .filter(|total| *total > 0)
        .map(|total| (received as f32 / total as f32).clamp(0.0, 1.0))
        .unwrap_or(0.0);
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .w_full()
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_muted))
                .whitespace_normal()
                .child(text),
        )
        .child(
            div()
                .w_full()
                .h(px(6.0))
                .rounded(px(3.0))
                .bg(rgb(theme.header_bg))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(fraction))
                        .rounded(px(3.0))
                        .bg(rgb(theme.primary)),
                ),
        )
        .into_any_element()
}

impl AppView {
    /// Build the 更新 page's repository dropdown on the first open and keep it in step with the
    /// staged selection.
    pub(super) fn ensure_update_options_controls(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.options_update_repo_combo.is_none() {
            let weak = cx.weak_entity();
            let selected = self.options_update_repo_url.clone();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, update_repo_options(), selected, 380.0, cx)
                    .field_width(380.0)
                    .height(24.0)
                    .text_size(12.0)
                    .searchable(false)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.options_update_repo_url = value;
                            cx.notify();
                        });
                    }))
            });
            self.options_update_repo_combo = Some(combo);
        } else if let Some(combo) = self.options_update_repo_combo.clone() {
            let selected = self.options_update_repo_url.clone();
            combo.update(cx, |combo, cx| {
                combo.set_options(update_repo_options(), cx);
                combo.set_selected(selected, cx);
            });
        }
    }

    pub(super) fn options_update_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let repo_combo = Self::combo_element(&self.options_update_repo_combo);
        let checking = matches!(self.update_phase, super::update::UpdatePhase::Checking);
        let check_button = ui::button(
            "options-update-check-now",
            t!("options.update.check_now").to_string(),
            if checking {
                ButtonKind::Disabled
            } else {
                ButtonKind::Normal
            },
            theme,
            cx.listener(|this, _event, _window, cx| this.check_for_updates_from_options(cx)),
        );
        let current_version = div()
            .text_size(px(12.0))
            .text_color(rgb(theme.text_muted))
            .child(super::update::APP_VERSION.to_string())
            .into_any_element();
        let mut card = settings_card(theme)
            .child(setting_row(
                "options-update-current-version",
                theme,
                t!("options.update.current_version").to_string(),
                None,
                current_version,
                true,
            ))
            .child(
                toggle_row(
                    theme,
                    "options-update-auto-check",
                    t!("options.update.auto_check").to_string(),
                    Some(t!("options.update.auto_check_hint").to_string()),
                    self.options_update_auto_check,
                    true,
                )
                .on_mouse_down(
                    MouseButton::Right,
                    self.copy_label_menu(t!("options.update.auto_check").to_string(), cx),
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.options_update_auto_check = !this.options_update_auto_check;
                    cx.notify();
                })),
            )
            .child(
                setting_row(
                    "options-update-repo",
                    theme,
                    t!("options.update.repo").to_string(),
                    Some(t!("options.update.repo_hint").to_string()),
                    repo_combo,
                    true,
                )
                .on_mouse_down(
                    MouseButton::Right,
                    self.copy_label_menu(t!("options.update.repo").to_string(), cx),
                ),
            )
            .child(setting_row(
                "options-update-check",
                theme,
                t!("options.update.check_row").to_string(),
                None,
                check_button.into_any_element(),
                false,
            ));
        if !matches!(self.update_phase, super::update::UpdatePhase::Idle) {
            card = card.child(self.update_options_status(cx));
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(section_label(
                theme,
                t!("options.update.section").to_string(),
            ))
            .child(card)
    }

    /// The inline result of 立即检查更新, rendered under the 检查更新 row.
    fn update_options_status(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let status = div()
            .id("options-update-status")
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .border_t_1()
            .border_color(rgb(theme.border));
        match &self.update_phase {
            super::update::UpdatePhase::Idle => status,
            super::update::UpdatePhase::Checking => status.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("update.status.checking").to_string()),
            ),
            super::update::UpdatePhase::UpToDate { latest } => status.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.success))
                    .whitespace_normal()
                    .child(t!("update.status.up_to_date", version = latest.clone()).to_string()),
            ),
            super::update::UpdatePhase::Failed(error) => status
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.danger))
                        .child(t!("update.status.failed").to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .whitespace_normal()
                        .child(error.clone()),
                ),
            super::update::UpdatePhase::Available(info) => {
                let release_url = info.release_url.clone();
                let mut column = status.child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.primary))
                        .whitespace_normal()
                        .child(
                            t!(
                                "update.status.available",
                                version = info.tag.clone(),
                                current = super::update::APP_VERSION
                            )
                            .to_string(),
                        ),
                );
                match self.update_download_for(&info.tag) {
                    Some(super::update::UpdateDownload::Downloading {
                        received, total, ..
                    }) => {
                        column = column
                            .child(update_progress_block(*received, *total, theme))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.text_muted))
                                    .whitespace_normal()
                                    .child(t!("update.dialog.download_hint").to_string()),
                            );
                    }
                    Some(super::update::UpdateDownload::Ready { .. }) => {
                        column = column
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(theme.text))
                                    .whitespace_normal()
                                    .child(t!("update.dialog.ready").to_string()),
                            )
                            .when(self.has_unsaved_changes(cx), |column| {
                                column.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(theme.danger))
                                        .whitespace_normal()
                                        .child(t!("update.dialog.unsaved_warning").to_string()),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(ui::button(
                                        "options-update-details",
                                        t!("update.dialog.button_details").to_string(),
                                        ButtonKind::Normal,
                                        theme,
                                        move |_event, _window, _cx| open_in_browser(&release_url),
                                    ))
                                    .child(ui::button(
                                        "options-update-restart",
                                        t!("update.dialog.button_restart").to_string(),
                                        ButtonKind::Default,
                                        theme,
                                        cx.listener(|this, _event, _window, cx| {
                                            this.restart_to_apply_update(cx)
                                        }),
                                    )),
                            );
                    }
                    Some(super::update::UpdateDownload::Failed { error, .. }) => {
                        column = column
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(theme.danger))
                                    .child(t!("update.dialog.download_failed").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.text_muted))
                                    .whitespace_normal()
                                    .child(error.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(ui::button(
                                        "options-update-details",
                                        t!("update.dialog.button_details").to_string(),
                                        ButtonKind::Normal,
                                        theme,
                                        move |_event, _window, _cx| open_in_browser(&release_url),
                                    ))
                                    .child(ui::button(
                                        "options-update-retry",
                                        t!("update.dialog.button_retry").to_string(),
                                        ButtonKind::Default,
                                        theme,
                                        cx.listener(|this, _event, _window, cx| {
                                            this.start_update_download(false, cx)
                                        }),
                                    )),
                            );
                    }
                    Some(super::update::UpdateDownload::Restarting { .. }) => {
                        column = column.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text_muted))
                                .child(t!("update.dialog.restarting").to_string()),
                        );
                    }
                    _ => {
                        if !info.notes.trim().is_empty() {
                            column = column.child(
                                div()
                                    .id("options-update-notes-scroll")
                                    .max_h(px(140.0))
                                    .overflow_y_scroll()
                                    .w_full()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(rgb(theme.border))
                                    .bg(rgb(theme.input_bg))
                                    .px_3()
                                    .py_2()
                                    .child(SelectableText::new(
                                        "options-update-notes",
                                        info.notes.clone(),
                                    )),
                            );
                        }
                        column = column.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(ui::button(
                                    "options-update-details",
                                    t!("update.dialog.button_details").to_string(),
                                    ButtonKind::Normal,
                                    theme,
                                    move |_event, _window, _cx| open_in_browser(&release_url),
                                ))
                                .child(ui::button(
                                    "options-update-upgrade",
                                    t!("update.dialog.button_upgrade").to_string(),
                                    ButtonKind::Default,
                                    theme,
                                    cx.listener(|this, _event, _window, cx| {
                                        this.start_update_download(false, cx)
                                    }),
                                )),
                        );
                    }
                }
                column
            }
        }
    }
}

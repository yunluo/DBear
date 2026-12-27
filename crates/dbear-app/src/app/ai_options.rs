//! The Options → AI assistant page: model provider settings and the local MCP server settings.

use super::ai::{self, ApiStyle};
use super::options::{section_label, setting_row, settings_card, toggle_row};
use super::*;
use serde_json::json;

fn api_style_options() -> Vec<ComboOption> {
    vec![
        ComboOption::new(
            ApiStyle::Auto.setting_value(),
            t!("options.ai.style_auto").to_string(),
        ),
        ComboOption::new(
            ApiStyle::Chat.setting_value(),
            t!("options.ai.style_chat").to_string(),
        ),
        ComboOption::new(
            ApiStyle::Responses.setting_value(),
            t!("options.ai.style_responses").to_string(),
        ),
    ]
}

impl AppView {
    pub(super) fn ensure_ai_options_controls(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.options_ai_api_style_combo.is_none() {
            let weak = cx.weak_entity();
            let selected = self.options_ai_api_style.clone();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, api_style_options(), selected, 260.0, cx)
                    .field_width(240.0)
                    .height(24.0)
                    .text_size(12.0)
                    .searchable(false)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.options_ai_api_style = value;
                            cx.notify();
                        });
                    }))
            });
            self.options_ai_api_style_combo = Some(combo);
        } else if let Some(combo) = self.options_ai_api_style_combo.clone() {
            let selected = ApiStyle::from_setting(&self.options_ai_api_style)
                .setting_value()
                .to_string();
            combo.update(cx, |combo, cx| {
                combo.set_options(api_style_options(), cx);
                combo.set_selected(selected, cx);
            });
        }

        if self.options_ai_base_url_input.is_none() {
            let weak = cx.weak_entity();
            let initial = self.options_ai_base_url.clone();
            let input = cx.new(|cx| {
                TextInput::new(
                    theme,
                    initial,
                    TextInputOptions {
                        placeholder: dbear_config::DEFAULT_AI_BASE_URL.to_string().into(),
                        ..Default::default()
                    },
                    cx,
                )
                .on_change(Rc::new(move |text, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.options_ai_base_url = text.to_string();
                        app.options_ai_error = None;
                        cx.notify();
                    });
                }))
            });
            self.options_ai_base_url_input = Some(input);
        } else if let Some(input) = self.options_ai_base_url_input.clone() {
            let text = self.options_ai_base_url.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
        }

        if self.options_ai_api_key_input.is_none() {
            let weak = cx.weak_entity();
            let initial = self.options_ai_api_key.clone();
            let input = cx.new(|cx| {
                TextInput::new(
                    theme,
                    initial,
                    TextInputOptions {
                        masked: true,
                        placeholder: "sk-...".into(),
                        ..Default::default()
                    },
                    cx,
                )
                .on_change(Rc::new(move |text, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.options_ai_api_key = text.to_string();
                        app.options_ai_error = None;
                        cx.notify();
                    });
                }))
            });
            self.options_ai_api_key_input = Some(input);
        } else if let Some(input) = self.options_ai_api_key_input.clone() {
            let text = self.options_ai_api_key.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
        }

        if self.options_ai_model_input.is_none() {
            let weak = cx.weak_entity();
            let initial = self.options_ai_model.clone();
            let input = cx.new(|cx| {
                TextInput::new(
                    theme,
                    initial,
                    TextInputOptions {
                        placeholder: dbear_config::DEFAULT_AI_MODEL.to_string().into(),
                        ..Default::default()
                    },
                    cx,
                )
                .on_change(Rc::new(move |text, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.options_ai_model = text.to_string();
                        app.options_ai_error = None;
                        cx.notify();
                    });
                }))
            });
            self.options_ai_model_input = Some(input);
        } else if let Some(input) = self.options_ai_model_input.clone() {
            let text = self.options_ai_model.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
        }

        if self.options_mcp_port_input.is_none() {
            let weak = cx.weak_entity();
            let initial = self.options_mcp_port.clone();
            let input = cx.new(|cx| {
                TextInput::new(theme, initial, TextInputOptions::default(), cx).on_change(Rc::new(
                    move |text, _window, cx| {
                        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                        let _ = weak.update(cx, |app, cx| {
                            app.options_mcp_port = digits;
                            app.options_ai_error = None;
                            cx.notify();
                        });
                    },
                ))
            });
            self.options_mcp_port_input = Some(input);
        } else if let Some(input) = self.options_mcp_port_input.clone() {
            let text = self.options_mcp_port.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
        }

        if self.options_audit_log_days_input.is_none() {
            let weak = cx.weak_entity();
            let initial = self.options_audit_log_days.clone();
            let input = cx.new(|cx| {
                TextInput::new(theme, initial, TextInputOptions::default(), cx).on_change(Rc::new(
                    move |text, _window, cx| {
                        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                        let _ = weak.update(cx, |app, cx| {
                            app.options_audit_log_days = digits;
                            cx.notify();
                        });
                    },
                ))
            });
            self.options_audit_log_days_input = Some(input);
        } else if let Some(input) = self.options_audit_log_days_input.clone() {
            let text = self.options_audit_log_days.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
        }

        if self.options_mcp_token_input.is_none() {
            let weak = cx.weak_entity();
            let initial = self.options_mcp_token.clone();
            let input = cx.new(|cx| {
                TextInput::new(
                    theme,
                    initial,
                    TextInputOptions {
                        masked: true,
                        placeholder: t!("options.ai.mcp_token_placeholder").to_string().into(),
                        ..Default::default()
                    },
                    cx,
                )
                .on_change(Rc::new(move |text, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.options_mcp_token = text.to_string();
                        app.options_mcp_copied = None;
                        cx.notify();
                    });
                }))
            });
            self.options_mcp_token_input = Some(input);
        } else if let Some(input) = self.options_mcp_token_input.clone() {
            let text = self.options_mcp_token.clone();
            input.update(cx, |input, cx| input.set_text(text, cx));
        }
    }

    /// stdio MCP config for clients that support `mcpServers` JSON and `DBear.exe mcp`.
    pub(super) fn mcp_stdio_config_snippet(&self) -> String {
        let exe = std::env::current_exe()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "DBear.exe".to_string());
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "dbear": {
                    "command": exe,
                    "args": ["mcp"]
                }
            }
        }))
        .unwrap_or_default()
    }

    /// Streamable HTTP MCP config for clients that connect to the loopback endpoint with a token.
    pub(super) fn mcp_http_config_snippet(&self) -> String {
        let port = self
            .options_mcp_port
            .trim()
            .parse::<u16>()
            .unwrap_or(self.mcp_port);
        let token = self.options_mcp_token.trim();
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "dbear": {
                    "type": "http",
                    "url": format!("http://127.0.0.1:{port}/mcp"),
                    "headers": {
                        "Authorization": format!("Bearer {token}")
                    }
                }
            }
        }))
        .unwrap_or_default()
    }

    pub(super) fn options_ai_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let (mcp_status, mcp_running) = self.mcp_status_label();
        let staged_mcp_changed = self.options_mcp_enabled != self.mcp_enabled
            || self.options_mcp_port.trim().parse::<u16>().ok() != Some(self.mcp_port)
            || self.options_mcp_token.trim() != self.mcp_token;
        let base_url_input = div()
            .w(px(350.0))
            .h(px(24.0))
            .flex_none()
            .children(self.options_ai_base_url_input.clone())
            .into_any_element();
        let api_key_input = div()
            .w(px(300.0))
            .h(px(24.0))
            .flex_none()
            .children(self.options_ai_api_key_input.clone())
            .into_any_element();
        let model_input = div()
            .w(px(240.0))
            .h(px(24.0))
            .flex_none()
            .children(self.options_ai_model_input.clone())
            .into_any_element();
        let port_input = div()
            .w(px(84.0))
            .h(px(24.0))
            .flex_none()
            .children(self.options_mcp_port_input.clone())
            .into_any_element();
        let token_input = div()
            .w(px(300.0))
            .h(px(24.0))
            .flex_none()
            .children(self.options_mcp_token_input.clone())
            .into_any_element();
        let style_combo = Self::combo_element(&self.options_ai_api_style_combo);
        let regenerate = ui::button(
            "options-mcp-regenerate",
            t!("options.ai.mcp_regenerate").to_string(),
            ButtonKind::Normal,
            theme,
            cx.listener(|this, _event, _window, cx| {
                this.options_mcp_token = ai::generate_token();
                if let Some(input) = this.options_mcp_token_input.clone() {
                    let token = this.options_mcp_token.clone();
                    input.update(cx, |input, cx| input.set_text(token, cx));
                }
                this.options_mcp_copied = None;
                cx.notify();
            }),
        );
        let copy_stdio = ui::button(
            "options-mcp-copy-stdio",
            t!("options.ai.mcp_copy_stdio").to_string(),
            ButtonKind::Normal,
            theme,
            cx.listener(|this, _event, _window, cx| {
                let snippet = this.mcp_stdio_config_snippet();
                cx.write_to_clipboard(ClipboardItem::new_string(snippet));
                this.options_mcp_copied = Some("stdio");
                cx.notify();
            }),
        );
        let copy_http = ui::button(
            "options-mcp-copy-http",
            t!("options.ai.mcp_copy_http").to_string(),
            ButtonKind::Normal,
            theme,
            cx.listener(|this, _event, _window, cx| {
                let snippet = this.mcp_http_config_snippet();
                cx.write_to_clipboard(ClipboardItem::new_string(snippet));
                this.options_mcp_copied = Some("http");
                cx.notify();
            }),
        );
        let copied = self
            .options_mcp_copied
            .map(|kind| t!("options.ai.mcp_copied", kind = kind).to_string())
            .unwrap_or_default();
        let mcp_status_text = if staged_mcp_changed {
            format!(
                "{} · {}",
                mcp_status,
                t!("options.ai.mcp_apply_hint").to_string()
            )
        } else {
            mcp_status
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .when_some(self.options_ai_error.clone(), |column, error| {
                column.child(
                    div()
                        .w_full()
                        .border_1()
                        .border_color(rgb(theme.danger))
                        .bg(rgb(theme.dialog_face))
                        .px_3()
                        .py_2()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.danger))
                        .whitespace_normal()
                        .child(error),
                )
            })
            .child(section_label(
                theme,
                t!("options.ai.provider_section").to_string(),
            ))
            .child(
                settings_card(theme)
                    .child(
                        setting_row(
                            "options-ai-style",
                            theme,
                            t!("options.ai.style").to_string(),
                            Some(t!("options.ai.style_hint").to_string()),
                            style_combo,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.style").to_string(), cx),
                        ),
                    )
                    .child(
                        setting_row(
                            "options-ai-base-url",
                            theme,
                            t!("options.ai.base_url").to_string(),
                            Some(t!("options.ai.base_url_hint").to_string()),
                            base_url_input,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.base_url").to_string(), cx),
                        ),
                    )
                    .child(
                        setting_row(
                            "options-ai-api-key",
                            theme,
                            t!("options.ai.api_key").to_string(),
                            Some(t!("options.ai.api_key_hint").to_string()),
                            api_key_input,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.api_key").to_string(), cx),
                        ),
                    )
                    .child(
                        setting_row(
                            "options-ai-model",
                            theme,
                            t!("options.ai.model").to_string(),
                            Some(t!("options.ai.model_hint").to_string()),
                            model_input,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.model").to_string(), cx),
                        ),
                    )
                    .child(
                        toggle_row(
                            theme,
                            "options-ai-schema-context",
                            t!("options.ai.schema_context").to_string(),
                            Some(t!("options.ai.schema_context_hint").to_string()),
                            self.options_ai_schema_context,
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.schema_context").to_string(), cx),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_ai_schema_context = !this.options_ai_schema_context;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(section_label(
                theme,
                t!("options.ai.mcp_section").to_string(),
            ))
            .child(
                settings_card(theme)
                    .child(
                        toggle_row(
                            theme,
                            "options-mcp-enabled",
                            t!("options.ai.mcp_enabled").to_string(),
                            Some(t!("options.ai.mcp_enabled_hint").to_string()),
                            self.options_mcp_enabled,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.mcp_enabled").to_string(), cx),
                        )
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                this.options_mcp_enabled = !this.options_mcp_enabled;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        setting_row(
                            "options-mcp-port",
                            theme,
                            t!("options.ai.mcp_port").to_string(),
                            Some(t!("options.ai.mcp_port_hint").to_string()),
                            port_input,
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.mcp_port").to_string(), cx),
                        ),
                    )
                    .child(
                        setting_row(
                            "options-mcp-token",
                            theme,
                            t!("options.ai.mcp_token").to_string(),
                            Some(t!("options.ai.mcp_token_hint").to_string()),
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(token_input)
                                .child(regenerate)
                                .into_any_element(),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.copy_label_menu(t!("options.ai.mcp_token").to_string(), cx),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .w_full()
                            .px(px(14.0))
                            .py(px(10.0))
                            .border_b_1()
                            .border_color(rgb(theme.border))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.text))
                                    .child(t!("options.ai.mcp_status_label").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(if mcp_running {
                                        theme.success
                                    } else {
                                        theme.text_muted
                                    }))
                                    .child(mcp_status_text),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .w_full()
                            .px(px(14.0))
                            .py(px(10.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(theme.text_muted))
                                    .whitespace_normal()
                                    .child(t!("options.ai.mcp_config_hint").to_string()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(copy_stdio)
                                    .child(copy_http)
                                    .when(!copied.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(rgb(theme.success))
                                                .child(copied.clone()),
                                        )
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.dialog_face))
                    .px_3()
                    .py_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .whitespace_normal()
                    .child(t!("options.ai.safety_note").to_string()),
            )
    }
}

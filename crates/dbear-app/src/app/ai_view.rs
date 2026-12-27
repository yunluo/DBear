//! The AI assistant page (main tab) and its chat state.
//!
//! The page only reads schema metadata and talks to the configured model provider. Generated SQL
//! is shown as text with a button that inserts it into a new query tab; nothing here runs SQL.

use super::ai::{self, ApiStyle, HistoryMessage, MessageSegment, SchemaDigest};
use super::*;
use tokio::sync::mpsc;

pub(crate) struct AiChatState {
    pub(crate) messages: Vec<AiChatMessage>,
    pub(crate) input_text: String,
    pub(crate) input: Option<Entity<TextInput>>,
    pub(crate) connection_combo: Option<Entity<ComboBox>>,
    pub(crate) database_combo: Option<Entity<ComboBox>>,
    pub(crate) selected_connection_id: String,
    /// Whether the connection selector may auto-pick a connected profile. Turns false once the
    /// user picks a connection (including "No connection") and back on when the chosen profile
    /// disconnects, so an explicit "No connection" is not undone by the next render.
    pub(crate) connection_auto: bool,
    pub(crate) selected_database: String,
    pub(crate) databases: Vec<String>,
    /// Connection id for which `databases` were loaded (or a load was started).
    pub(crate) databases_for: String,
    pub(crate) databases_loading: bool,
    pub(crate) databases_error: Option<String>,
    pub(crate) sending: bool,
    pub(crate) status: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) generation: u64,
    pub(crate) scroll: ScrollHandle,
    pub(crate) schema_cache: Option<SchemaCacheEntry>,
}

impl AiChatState {
    pub(crate) fn new() -> Self {
        Self {
            messages: Vec::new(),
            input_text: String::new(),
            input: None,
            connection_combo: None,
            database_combo: None,
            selected_connection_id: String::new(),
            connection_auto: true,
            selected_database: String::new(),
            databases: Vec::new(),
            databases_for: String::new(),
            databases_loading: false,
            databases_error: None,
            sending: false,
            status: None,
            error: None,
            generation: 0,
            scroll: ScrollHandle::new(),
            schema_cache: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct AiChatMessage {
    pub(crate) assistant: bool,
    pub(crate) content: String,
    pub(crate) error: Option<String>,
    pub(crate) streaming: bool,
}

impl AiChatMessage {
    fn user(content: String) -> Self {
        Self {
            assistant: false,
            content,
            error: None,
            streaming: false,
        }
    }

    fn assistant_placeholder() -> Self {
        Self {
            assistant: true,
            content: String::new(),
            error: None,
            streaming: true,
        }
    }
}

#[derive(Clone)]
pub(crate) struct SchemaCacheEntry {
    connection_id: String,
    database: String,
    completion_generation: u64,
    digest: SchemaDigest,
}

enum AiStreamEvent {
    Delta(String),
    Done {
        result: Result<ai::AiCompletion, String>,
        digest: Option<SchemaCacheEntry>,
    },
}

impl AppView {
    /// Ensure the chat page's lazily-created controls exist (the theme is applied here and kept in
    /// sync later by `sync_input_themes`).
    pub(super) fn ensure_ai_chat_controls(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.ai_chat.input.is_none() {
            let weak = cx.weak_entity();
            let send_weak = weak.clone();
            let placeholder = t!("ai.input_placeholder").to_string();
            let input = cx.new(|cx| {
                TextInput::new(
                    theme,
                    self.ai_chat.input_text.clone(),
                    TextInputOptions {
                        multiline: true,
                        placeholder: placeholder.into(),
                        ..Default::default()
                    },
                    cx,
                )
                .on_change(Rc::new(move |text, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.ai_chat.input_text = text.to_string();
                        cx.notify();
                    });
                }))
                .on_key(Rc::new(move |event, window, cx| {
                    let enter = event.keystroke.key == "enter";
                    let control =
                        event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
                    if enter && control {
                        let weak = send_weak.clone();
                        window.defer(cx, move |_window, cx| {
                            let _ = weak.update(cx, |app, cx| app.ai_send(cx));
                        });
                        return true;
                    }
                    false
                }))
            });
            self.ai_chat.input = Some(input);
        }
        if self.ai_chat.connection_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), "", 210.0, cx)
                    .field_width(180.0)
                    .height(26.0)
                    .text_size(12.0)
                    .searchable(false)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.ai_chat.connection_auto = false;
                            app.ai_chat.selected_connection_id = value;
                            app.ai_chat.selected_database.clear();
                            app.ai_chat.databases.clear();
                            app.ai_chat.databases_for.clear();
                            app.ai_chat.databases_loading = false;
                            app.ai_chat.databases_error = None;
                            app.ai_chat.schema_cache = None;
                            app.refresh_ai_databases(cx);
                            app.sync_ai_chat_combos(cx);
                            cx.notify();
                        });
                    }))
            });
            self.ai_chat.connection_combo = Some(combo);
        }
        if self.ai_chat.database_combo.is_none() {
            let weak = cx.weak_entity();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), "", 150.0, cx)
                    .field_width(140.0)
                    .height(26.0)
                    .text_size(12.0)
                    .searchable(false)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.ai_chat.selected_database = value;
                            app.ai_chat.schema_cache = None;
                            cx.notify();
                        });
                    }))
            });
            self.ai_chat.database_combo = Some(combo);
        }
    }

    fn default_ai_connection_id(&self) -> String {
        let connected = |index: Option<&usize>| {
            index
                .and_then(|&index| self.connections.get(index))
                .filter(|node| matches!(node.status, ConnectionStatus::Connected(_)))
                .map(|node| node.profile.id.clone())
        };
        if let Some(id) = connected(
            self.active_query
                .and_then(|index| self.queries.get(index))
                .and_then(|tab| tab.connection_index.as_ref()),
        ) {
            return id;
        }
        self.connections
            .iter()
            .find(|node| matches!(node.status, ConnectionStatus::Connected(_)))
            .map(|node| node.profile.id.clone())
            .unwrap_or_default()
    }

    pub(super) fn sync_ai_chat_combos(&mut self, cx: &mut Context<'_, Self>) {
        let connected_now: Vec<(String, String)> = self
            .connections
            .iter()
            .filter(|node| matches!(node.status, ConnectionStatus::Connected(_)))
            .map(|node| (node.profile.id.clone(), node.profile.name.clone()))
            .collect();
        if !self.ai_chat.selected_connection_id.is_empty()
            && !connected_now
                .iter()
                .any(|(id, _)| id == &self.ai_chat.selected_connection_id)
        {
            self.ai_chat.selected_connection_id.clear();
            self.ai_chat.connection_auto = true;
            self.ai_chat.selected_database.clear();
            self.ai_chat.databases.clear();
            self.ai_chat.databases_for.clear();
            self.ai_chat.databases_loading = false;
            self.ai_chat.databases_error = None;
            self.ai_chat.schema_cache = None;
        }
        if self.ai_chat.selected_connection_id.is_empty() && !self.ai_chat.databases_for.is_empty()
        {
            self.ai_chat.databases_for.clear();
            self.ai_chat.databases.clear();
            self.ai_chat.selected_database.clear();
            self.ai_chat.databases_error = None;
            self.ai_chat.schema_cache = None;
        }
        if self.ai_chat.connection_auto
            && self.ai_chat.selected_connection_id.is_empty()
            && !connected_now.is_empty()
            && self.ai_chat.databases_for.is_empty()
        {
            self.ai_chat.selected_connection_id = self.default_ai_connection_id();
            self.ai_chat.connection_auto = false;
        }
        self.refresh_ai_databases(cx);

        let mut connection_options = vec![ComboOption::new("", t!("ai.no_connection").to_string())];
        for (id, name) in &connected_now {
            connection_options.push(ComboOption::new(id.clone(), name.clone()));
        }
        let selected_supported = self.ai_chat.selected_connection_id.is_empty()
            || connected_now
                .iter()
                .any(|(id, _)| id == &self.ai_chat.selected_connection_id);
        if !selected_supported {
            self.ai_chat.selected_connection_id.clear();
        }
        let database_options: Vec<ComboOption> = self
            .ai_chat
            .databases
            .iter()
            .map(ComboOption::plain)
            .collect();
        let has_connection = !self.ai_chat.selected_connection_id.is_empty();
        let db_placeholder = if self.ai_chat.databases_loading {
            t!("ai.database_loading").to_string()
        } else {
            t!("ai.database_placeholder").to_string()
        };
        let connection_placeholder = t!("ai.connection_placeholder").to_string();
        if let Some(combo) = self.ai_chat.connection_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(connection_options, cx);
                combo.set_placeholder(connection_placeholder, cx);
                combo.set_selected(self.ai_chat.selected_connection_id.clone(), cx);
            });
        }
        if let Some(combo) = self.ai_chat.database_combo.clone() {
            let selected = self.ai_chat.selected_database.clone();
            let enabled = has_connection && !self.ai_chat.databases_loading;
            combo.update(cx, |combo, cx| {
                combo.set_options(database_options, cx);
                combo.set_placeholder(db_placeholder, cx);
                combo.set_enabled(enabled, cx);
                combo.set_selected(selected, cx);
            });
        }
    }

    fn refresh_ai_databases(&mut self, cx: &mut Context<'_, Self>) {
        let connection_id = self.ai_chat.selected_connection_id.clone();
        if connection_id.is_empty() {
            return;
        }
        if self.ai_chat.databases_for == connection_id {
            return;
        }
        let Some(index) = self.connections.iter().position(|node| {
            node.profile.id == connection_id
                && matches!(node.status, ConnectionStatus::Connected(_))
        }) else {
            return;
        };
        let connection = self.connection_arc(index);
        let Some(connection) = connection else {
            return;
        };
        let preferred = self.connections[index].profile.database.clone();
        self.ai_chat.databases_for = connection_id.clone();
        self.ai_chat.databases_loading = true;
        self.ai_chat.databases_error = None;
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move { connection.list_databases().await })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.ai_chat.selected_connection_id != connection_id {
                    return;
                }
                app.ai_chat.databases_loading = false;
                match result {
                    Ok(Ok(databases)) => {
                        app.ai_chat.databases = databases
                            .into_iter()
                            .map(|database| database.name)
                            .collect();
                        let keep = !app.ai_chat.selected_database.is_empty()
                            && app
                                .ai_chat
                                .databases
                                .contains(&app.ai_chat.selected_database);
                        if !keep {
                            let preferred_ok = preferred
                                .as_ref()
                                .is_some_and(|name| app.ai_chat.databases.contains(name));
                            app.ai_chat.selected_database = if preferred_ok {
                                preferred.unwrap_or_default()
                            } else {
                                app.ai_chat.databases.first().cloned().unwrap_or_default()
                            };
                        }
                        app.ai_chat.databases_error = None;
                    }
                    Ok(Err(_)) | Err(_) => {
                        app.ai_chat.databases_error = Some(t!("ai.databases_failed").to_string());
                    }
                }
                app.sync_ai_chat_combos(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn ai_history(&self) -> Vec<HistoryMessage> {
        let mut history = Vec::new();
        for message in &self.ai_chat.messages {
            // Skip the streaming placeholder (if any) and empty entries.
            if message.streaming || message.content.trim().is_empty() {
                continue;
            }
            history.push(HistoryMessage {
                assistant: message.assistant,
                content: message.content.clone(),
            });
        }
        ai::bounded_history(&history)
    }

    pub(super) fn ai_send(&mut self, cx: &mut Context<'_, Self>) {
        if self.ai_chat.sending {
            return;
        }
        let prompt = self.ai_chat.input_text.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        if prompt.chars().count() > 20_000 {
            self.ai_chat.error = Some(t!("ai.message_too_long").to_string());
            cx.notify();
            return;
        }
        let config = ai::AiConfig {
            style: ApiStyle::from_setting(&self.ai_api_style),
            base_url: self.ai_base_url.clone(),
            api_key: self.ai_api_key.clone(),
            model: self.ai_model.clone(),
        };
        if let Some(error) = config.validate() {
            self.ai_chat.error = Some(t!("ai.config_missing", error = error).to_string());
            cx.notify();
            return;
        }
        let history = self.ai_history();
        let connection_id = self.ai_chat.selected_connection_id.clone();
        let database = self.ai_chat.selected_database.trim().to_string();
        let connection_index = if connection_id.is_empty() {
            None
        } else {
            self.connections.iter().position(|node| {
                node.profile.id == connection_id
                    && matches!(node.status, ConnectionStatus::Connected(_))
            })
        };
        let context = connection_index.and_then(|index| {
            let node = &self.connections[index];
            match &node.status {
                ConnectionStatus::Connected(handle) => Some((
                    Arc::clone(handle),
                    node.profile.driver.to_string(),
                    node.profile.name.clone(),
                    database.clone(),
                )),
                _ => None,
            }
        });
        let schema_enabled = self.ai_schema_context;
        let completion_generation = self.completion_generation;
        let cached = self.ai_chat.schema_cache.clone().filter(|cache| {
            schema_enabled
                && Some(cache.connection_id.as_str())
                    == (!connection_id.is_empty()).then_some(connection_id.as_str())
                && cache.database == database
                && cache.completion_generation == completion_generation
        });
        self.ai_chat
            .messages
            .push(AiChatMessage::user(prompt.clone()));
        self.ai_chat
            .messages
            .push(AiChatMessage::assistant_placeholder());
        self.ai_chat.input_text.clear();
        if let Some(input) = self.ai_chat.input.clone() {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        self.ai_chat.sending = true;
        self.ai_chat.error = None;
        self.ai_chat.status = Some(t!("ai.status.thinking").to_string());
        self.ai_chat.generation = self.ai_chat.generation.wrapping_add(1);
        let generation = self.ai_chat.generation;
        self.ai_chat.scroll.scroll_to_bottom();

        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let (event_tx, mut event_rx) = mpsc::unbounded_channel::<AiStreamEvent>();
            let delta_tx = event_tx.clone();
            runtime.spawn(async move {
                let digest_entry = if schema_enabled {
                    if let Some(cache) = cached {
                        Some(cache)
                    } else if let Some((connection, driver, name, database)) = context {
                        let digest =
                            ai::build_schema_digest(connection, &driver, &name, &database).await;
                        Some(SchemaCacheEntry {
                            connection_id: connection_id.clone(),
                            database: database.clone(),
                            completion_generation,
                            digest,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                let system_prompt =
                    ai::build_system_prompt(digest_entry.as_ref().map(|entry| &entry.digest));
                let result =
                    ai::request_stream(&config, &system_prompt, &history, &prompt, |delta| {
                        let _ = delta_tx.send(AiStreamEvent::Delta(delta.to_string()));
                    })
                    .await;
                let _ = event_tx.send(AiStreamEvent::Done {
                    result,
                    digest: digest_entry,
                });
            });
            while let Some(event) = event_rx.recv().await {
                match event {
                    AiStreamEvent::Delta(text) => {
                        let sent = this.update(cx, |app, cx| {
                            if app.ai_chat.generation != generation {
                                return;
                            }
                            if let Some(message) = app.ai_chat.messages.last_mut()
                                && message.assistant
                            {
                                message.content.push_str(&text);
                            }
                            app.ai_chat.status = Some(t!("ai.status.generating").to_string());
                            app.ai_chat.scroll.scroll_to_bottom();
                            cx.notify();
                        });
                        if sent.is_err() {
                            break;
                        }
                    }
                    AiStreamEvent::Done { result, digest } => {
                        let _ = this.update(cx, |app, cx| {
                            if app.ai_chat.generation != generation {
                                return;
                            }
                            app.finish_ai_response(result, digest, cx);
                        });
                        break;
                    }
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn finish_ai_response(
        &mut self,
        result: Result<ai::AiCompletion, String>,
        digest: Option<SchemaCacheEntry>,
        cx: &mut Context<'_, Self>,
    ) {
        self.ai_chat.sending = false;
        self.ai_chat.status = None;
        if let Some(digest) = digest {
            self.ai_chat.schema_cache = Some(digest);
        }
        if let Some(message) = self.ai_chat.messages.last_mut()
            && message.assistant
        {
            message.streaming = false;
            match result {
                Ok(completion) => {
                    if message.content.trim().is_empty() {
                        message.content = completion.text;
                    }
                    if message.content.trim().is_empty() {
                        message.error = Some(t!("ai.empty_response").to_string());
                    }
                }
                Err(error) => {
                    message.error = Some(error);
                }
            }
        }
        self.ai_chat.scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn ai_clear_chat(&mut self, cx: &mut Context<'_, Self>) {
        if self.ai_chat.sending {
            return;
        }
        self.ai_chat.generation = self.ai_chat.generation.wrapping_add(1);
        self.ai_chat.messages.clear();
        self.ai_chat.error = None;
        self.ai_chat.status = None;
        cx.notify();
    }

    pub(super) fn ai_insert_sql(&mut self, sql: &str, cx: &mut Context<'_, Self>) {
        let connection_id = (!self.ai_chat.selected_connection_id.is_empty())
            .then(|| self.ai_chat.selected_connection_id.clone());
        let database = (!self.ai_chat.selected_database.is_empty())
            .then(|| self.ai_chat.selected_database.clone());
        match self.open_sql_in_new_query(connection_id.as_deref(), database.as_deref(), sql, cx) {
            Ok(_) => self.toast(
                ToastKind::Info,
                t!("ai.inserted_not_executed").to_string(),
                cx,
            ),
            Err(error) => self.toast(ToastKind::Error, error, cx),
        }
    }

    /// Open a new query tab carrying `sql` **without executing it**. Used by the chat page's SQL
    /// blocks and by the local MCP `propose_sql` tool; this is the only "write-like" action either
    /// surface can trigger, and it only edits an unsaved editor buffer.
    pub(super) fn open_sql_in_new_query(
        &mut self,
        connection_id: Option<&str>,
        database: Option<&str>,
        sql: &str,
        cx: &mut Context<'_, Self>,
    ) -> Result<mcp::McpOpenedQuery, String> {
        let sql = sql.trim();
        if sql.is_empty() {
            return Err(t!("ai.empty_sql").to_string());
        }
        let connection_index = match connection_id {
            Some(id) if !id.trim().is_empty() => {
                let index = self
                    .connections
                    .iter()
                    .position(|node| node.profile.id == id)
                    .ok_or_else(|| t!("ai.unknown_connection", id = id).to_string())?;
                Some(index)
            }
            _ => self
                .active_query
                .and_then(|index| self.queries.get(index))
                .and_then(|tab| tab.connection_index),
        };
        let database = match database.map(str::trim).filter(|value| !value.is_empty()) {
            Some(database) => Some(database.to_string()),
            None => connection_index.and_then(|index| self.default_query_database(index, cx)),
        };
        self.open_query_with(connection_index, database.clone(), None, cx);
        let Some(active) = self.active_query else {
            return Err(t!("ai.query_tab_failed").to_string());
        };
        let tab_id = if let Some(tab) = self.queries.get_mut(active) {
            tab.sql = sql.to_string();
            tab.sql_revision += 1;
            tab.caret = tab.sql.len();
            tab.anchor = tab.sql.len();
            tab.baseline = tab.sql.clone();
            tab.id
        } else {
            return Err(t!("ai.query_tab_failed").to_string());
        };
        self.sync_query_editor_text(active, cx);
        cx.notify();
        let connection_name =
            connection_index.map(|index| self.connections[index].profile.name.clone());
        Ok(mcp::McpOpenedQuery {
            tab_id,
            connection: connection_name,
            database,
        })
    }

    /// Task receiving `propose_sql` requests from the MCP server and opening tabs on the UI thread.
    pub(super) fn start_mcp_ui_task(
        &mut self,
        mut rx: mpsc::Receiver<mcp::McpOpenQueryRequest>,
        cx: &mut Context<'_, Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Some(request) = rx.recv().await {
                let mcp::McpOpenQueryRequest {
                    connection_id,
                    database,
                    sql,
                    reply,
                } = request;
                let outcome = this.update(cx, |app, cx| {
                    let outcome = app.open_sql_in_new_query(
                        connection_id.as_deref(),
                        database.as_deref(),
                        &sql,
                        cx,
                    );
                    if outcome.is_ok() {
                        app.toast(ToastKind::Info, t!("ai.mcp_proposed").to_string(), cx);
                    }
                    outcome
                });
                let reply_value = match outcome {
                    Ok(outcome) => outcome,
                    Err(_) => Err("DBear window is no longer available".to_string()),
                };
                let _ = reply.send(reply_value);
            }
        })
        .detach();
    }

    /// One-time setup called from `render`: spawn the UI task that opens query tabs for MCP
    /// `propose_sql` requests, and start the loopback endpoint if it is enabled in settings.
    /// This must not notify (it runs inside `render`), so it only mutates local state.
    pub(super) fn ensure_mcp_runtime(&mut self, cx: &mut Context<'_, Self>) {
        if !self.mcp_ui_started {
            self.mcp_ui_started = true;
            if let Some(rx) = self.mcp_ui_rx.take() {
                self.start_mcp_ui_task(rx, cx);
            }
        }
        // Push the token only when it changed (Options → AI 应用 it): `set_token` clones the
        // secret and takes the state's write lock, so it must not run every frame.
        if !self.mcp_state.has_token(&self.mcp_token) {
            self.mcp_state.set_token(self.mcp_token.clone());
        }
        if self.mcp_enabled && self.mcp_server.is_none() && self.mcp_server_error.is_none() {
            self.start_mcp_server_internal();
        }
    }

    /// Start (or restart) the loopback MCP endpoint at `self.mcp_port` using the current token.
    fn start_mcp_server_internal(&mut self) {
        self.mcp_state.set_token(self.mcp_token.clone());
        if let Some(server) = self.mcp_server.as_ref()
            && server.port == self.mcp_port
        {
            return;
        }
        self.mcp_server = None;
        match mcp::McpServerHandle::start(&self.runtime, self.mcp_port, Arc::clone(&self.mcp_state))
        {
            Ok(server) => {
                self.mcp_server = Some(server);
                self.mcp_server_error = None;
                self.mcp_connections_fingerprint = 0;
            }
            Err(error) => {
                self.mcp_server = None;
                self.mcp_server_error = Some(error);
            }
        }
    }

    /// Apply MCP setting changes (Options → AI assistant): update the token, stop/restart/start
    /// the endpoint as needed, and notify the UI.
    pub(super) fn sync_mcp_server(&mut self, cx: &mut Context<'_, Self>) {
        self.mcp_state.set_token(self.mcp_token.clone());
        if self.mcp_enabled {
            if let Some(server) = self.mcp_server.as_ref()
                && server.port == self.mcp_port
            {
                self.mcp_server_error = None;
            } else {
                self.mcp_server_error = None;
                self.start_mcp_server_internal();
            }
        } else {
            self.mcp_server = None;
            self.mcp_server_error = None;
        }
        cx.notify();
    }

    pub(super) fn sync_mcp_connections(&mut self) {
        use std::hash::{Hash, Hasher};
        // Fingerprint first, build later: this runs every render frame, so the cheap pass
        // (borrows hashed, nothing cloned) short-circuits the snapshot construction below.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for node in &self.connections {
            let connected = matches!(node.status, ConnectionStatus::Connected(_));
            node.profile.id.hash(&mut hasher);
            node.profile.name.hash(&mut hasher);
            node.profile.driver.hash(&mut hasher);
            node.profile.settings.read_only.hash(&mut hasher);
            connected.hash(&mut hasher);
            node.profile.database.hash(&mut hasher);
            if let ConnectionStatus::Connected(connection) = &node.status {
                (Arc::as_ptr(connection) as *const () as usize).hash(&mut hasher);
            }
        }
        let fingerprint = hasher.finish();
        if fingerprint == self.mcp_connections_fingerprint {
            return;
        }
        self.mcp_connections_fingerprint = fingerprint;
        let snapshot: Vec<mcp::McpConnection> = self
            .connections
            .iter()
            .map(|node| {
                let connected = matches!(node.status, ConnectionStatus::Connected(_));
                let connection = match &node.status {
                    ConnectionStatus::Connected(connection) => Some(Arc::clone(connection)),
                    _ => None,
                };
                let driver = node.profile.driver.to_string();
                let file_based = driver == "sqlite" || driver == "access";
                let default_database = (!file_based)
                    .then(|| node.profile.database.clone())
                    .flatten()
                    .map(|database| database.trim().to_string())
                    .filter(|database| !database.is_empty());
                mcp::McpConnection {
                    id: node.profile.id.clone(),
                    name: node.profile.name.clone(),
                    driver,
                    connected,
                    read_only: node.profile.settings.read_only,
                    default_database,
                    connection,
                }
            })
            .collect();
        self.mcp_state.set_connections(snapshot);
    }

    pub(super) fn mcp_status_label(&self) -> (String, bool) {
        if let Some(server) = self.mcp_server.as_ref() {
            (
                t!("options.ai.mcp_running", port = server.port).to_string(),
                true,
            )
        } else if let Some(error) = self.mcp_server_error.as_ref() {
            (
                t!("options.ai.mcp_error", error = error.as_str()).to_string(),
                false,
            )
        } else if self.mcp_enabled {
            (t!("options.ai.mcp_stopped").to_string(), false)
        } else {
            (t!("options.ai.mcp_disabled").to_string(), false)
        }
    }

    pub(super) fn render_ai_assistant(
        &mut self,
        _window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        self.ensure_ai_chat_controls(cx);
        self.sync_ai_chat_combos(cx);
        let theme = self.theme;
        let configured = ai::AiConfig {
            style: ApiStyle::from_setting(&self.ai_api_style),
            base_url: self.ai_base_url.clone(),
            api_key: self.ai_api_key.clone(),
            model: self.ai_model.clone(),
        }
        .validate()
        .is_none();

        // Header: title, read-only badge, connection/database selectors, schema toggle, clear and
        // settings buttons.
        let schema_label = if self.ai_schema_context {
            t!("ai.schema_on").to_string()
        } else {
            t!("ai.schema_off").to_string()
        };
        let clear_enabled = !self.ai_chat.sending && !self.ai_chat.messages.is_empty();
        let mut header_controls = div().flex().flex_row().items_center().gap_2().flex_none();
        if let Some(combo) = self.ai_chat.connection_combo.clone() {
            header_controls = header_controls.child(combo);
        }
        if let Some(combo) = self.ai_chat.database_combo.clone() {
            header_controls = header_controls.child(combo);
        }
        header_controls = header_controls
            .child(ai_chip(
                "ai-schema-toggle",
                schema_label,
                self.ai_schema_context,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.ai_schema_context = !this.ai_schema_context;
                    this.ai_chat.schema_cache = None;
                    this.schedule_settings_save(cx);
                    cx.notify();
                }),
            ))
            .child(ai_chip(
                "ai-clear",
                t!("ai.clear").to_string(),
                false,
                theme,
                cx.listener(move |this, _event, _window, cx| {
                    if clear_enabled {
                        this.ai_clear_chat(cx);
                    }
                }),
            ))
            .child(ai_chip(
                "ai-settings",
                t!("ai.settings").to_string(),
                false,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.open_options(cx);
                    this.options_section = OptionsSection::Ai;
                    cx.notify();
                }),
            ));
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .flex_none()
            .px_3()
            .py_2()
            .bg(rgb(theme.editor_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text))
                            .child(t!("main.ai").to_string()),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .border_1()
                            .border_color(rgb(theme.border))
                            .text_size(px(10.5))
                            .text_color(rgb(theme.text_muted))
                            .child(t!("ai.read_only_badge").to_string()),
                    ),
            )
            .child(header_controls);

        // Message list.
        let mut list = div()
            .id("ai-chat-messages")
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.ai_chat.scroll)
            .px_4()
            .py_3();
        if self.ai_chat.messages.is_empty() {
            let (mcp_status, mcp_ok) = self.mcp_status_label();
            let config_line = if configured {
                format!("{} · {}", self.ai_model, self.ai_base_url)
            } else {
                t!("ai.not_configured").to_string()
            };
            let mut empty = div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .max_w(px(620.0))
                .mx_auto()
                .py_8()
                .text_size(px(12.5))
                .text_color(rgb(theme.text_muted))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text))
                        .child(t!("ai.empty_title").to_string()),
                )
                .child(div().child(t!("ai.empty_hint").to_string()))
                .child(
                    div()
                        .text_size(px(11.5))
                        .child(t!("ai.empty_no_execute").to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .child(t!("ai.model_summary", config = config_line)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(if mcp_ok {
                            theme.success
                        } else {
                            theme.text_muted
                        }))
                        .child(t!("options.ai.mcp_status", status = mcp_status)),
                );
            if !configured {
                empty = empty.child(ui::button(
                    "ai-empty-settings",
                    t!("ai.open_settings").to_string(),
                    ButtonKind::Default,
                    theme,
                    cx.listener(|this, _event, _window, cx| {
                        this.open_options(cx);
                        this.options_section = OptionsSection::Ai;
                        cx.notify();
                    }),
                ));
            }
            list = list.child(empty);
        } else {
            for (index, message) in self.ai_chat.messages.iter().enumerate() {
                list = list.child(self.render_ai_message(index, message, theme, cx));
            }
        }

        // Footer: error/status line + input + send button.
        let mut footer = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .flex_none()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.editor_bg));
        if let Some(error) = self.ai_chat.databases_error.as_ref() {
            footer = footer.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }
        if let Some(error) = self.ai_chat.error.as_ref() {
            footer = footer.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .whitespace_normal()
                    .child(error.clone()),
            );
        }
        let mut input_row = div().flex().flex_row().items_end().gap_2().w_full();
        if let Some(input) = self.ai_chat.input.clone() {
            input_row = input_row.child(div().flex_1().min_w(px(0.0)).h(px(72.0)).child(input));
        }
        let can_send = !self.ai_chat.sending && !self.ai_chat.input_text.trim().is_empty();
        let send_label = if self.ai_chat.sending {
            t!("ai.sending").to_string()
        } else {
            t!("ai.send").to_string()
        };
        let send_kind = if self.ai_chat.sending {
            ButtonKind::Disabled
        } else if can_send {
            ButtonKind::Default
        } else {
            ButtonKind::Normal
        };
        let input_for_focus = self.ai_chat.input.clone();
        input_row = input_row.child(ui::button(
            "ai-send",
            send_label,
            send_kind,
            theme,
            cx.listener(move |this, _event, window, cx| {
                if this.ai_chat.sending {
                    return;
                }
                this.ai_send(cx);
                if let Some(input) = input_for_focus.clone() {
                    input.update(cx, |input, cx| input.focus_state(window, cx));
                }
            }),
        ));
        let status_line = self.ai_chat.status.clone().unwrap_or_else(|| {
            format!(
                "{} · {}",
                t!("ai.input_hint").to_string(),
                t!("ai.not_executed_hint").to_string()
            )
        });
        footer = footer.child(input_row).child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(theme.text_muted))
                .child(status_line),
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .w_full()
            .overflow_hidden()
            .bg(rgb(theme.editor_bg))
            .key_context(PAGE_CONTEXT)
            .child(header)
            .child(list)
            .child(footer)
            .into_any_element()
    }

    fn render_ai_message(
        &self,
        index: usize,
        message: &AiChatMessage,
        theme: Theme,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let mut bubble = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .w_full()
            .max_w(px(820.0))
            .min_w(px(0.0))
            .border_1()
            .border_color(rgb(theme.border))
            .px_3()
            .py_2();
        bubble = if message.assistant {
            bubble.bg(rgb(theme.dialog_face))
        } else {
            bubble.bg(rgb(theme.header_bg))
        };
        let role_label = if message.assistant {
            t!("ai.role_assistant").to_string()
        } else {
            t!("ai.role_user").to_string()
        };
        bubble = bubble.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .text_size(px(10.5))
                .text_color(rgb(theme.text_muted))
                .child(role_label)
                .when(message.streaming, |row| {
                    row.child(t!("ai.streaming").to_string())
                })
                .when(!message.streaming && !message.assistant, |row| {
                    let content = message.content.clone();
                    row.child(ai_chip(
                        SharedString::from(format!("ai-copy-user-{index}")),
                        t!("ai.copy").to_string(),
                        false,
                        theme,
                        cx.listener(move |this, _event, _window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                            this.toast(ToastKind::Info, t!("ai.copied").to_string(), cx);
                        }),
                    ))
                }),
        );
        if !message.assistant {
            if !message.content.is_empty() {
                bubble = bubble.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text))
                        .whitespace_normal()
                        .child(message.content.clone()),
                );
            }
        } else {
            let segments = ai::message_segments(&message.content);
            if segments.is_empty() && message.streaming {
                bubble = bubble.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("ai.thinking").to_string()),
                );
            }
            for (segment_index, segment) in segments.into_iter().enumerate() {
                match segment {
                    MessageSegment::Text(text) => {
                        if !text.trim().is_empty() {
                            bubble = bubble.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(rgb(theme.text))
                                    .whitespace_normal()
                                    .child(text),
                            );
                        }
                    }
                    MessageSegment::Code(block) => {
                        let code = block.code.clone();
                        let lang_label = if block.lang.trim().is_empty() {
                            "SQL".to_string()
                        } else {
                            block.lang.clone()
                        };
                        let code_for_copy = code.clone();
                        let code_for_insert = code.clone();
                        let insert_enabled = !code.trim().is_empty();
                        let code_header = div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .px_2()
                            .py_1()
                            .bg(rgb(theme.header_bg))
                            .border_b_1()
                            .border_color(rgb(theme.border))
                            .text_size(px(10.5))
                            .text_color(rgb(theme.text_muted))
                            .child(lang_label)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(ai_chip(
                                        SharedString::from(format!(
                                            "ai-copy-code-{index}-{segment_index}"
                                        )),
                                        t!("ai.copy").to_string(),
                                        false,
                                        theme,
                                        cx.listener(move |this, _event, _window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                code_for_copy.clone(),
                                            ));
                                            this.toast(
                                                ToastKind::Info,
                                                t!("ai.copied").to_string(),
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(ai_chip(
                                        SharedString::from(format!(
                                            "ai-insert-code-{index}-{segment_index}"
                                        )),
                                        t!("ai.insert_sql").to_string(),
                                        insert_enabled,
                                        theme,
                                        cx.listener(move |this, _event, _window, cx| {
                                            if insert_enabled {
                                                this.ai_insert_sql(&code_for_insert, cx);
                                            }
                                        }),
                                    )),
                            );
                        let code_box = div().flex().flex_col().w_full().child(
                            div()
                                .px_2()
                                .py_1p5()
                                .font_family("Consolas")
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text))
                                .whitespace_normal()
                                .child(code),
                        );
                        bubble = bubble.child(
                            div()
                                .flex()
                                .flex_col()
                                .w_full()
                                .border_1()
                                .border_color(rgb(theme.border))
                                .overflow_hidden()
                                .child(code_header)
                                .child(code_box),
                        );
                    }
                }
            }
        }
        if let Some(error) = message.error.as_ref() {
            bubble = bubble.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .whitespace_normal()
                    .child(format!("{}: {error}", t!("ai.error_label"))),
            );
        }
        div()
            .flex()
            .flex_row()
            .w_full()
            .min_w(px(0.0))
            .when(message.assistant, |row| row.justify_start())
            .when(!message.assistant, |row| row.justify_end())
            .child(bubble)
            .into_any_element()
    }
}

/// A small clickable pill used by the AI page's header and code-block actions.
fn ai_chip(
    id: impl Into<SharedString>,
    label: String,
    active: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(24.0))
        .px(px(8.0))
        .border_1()
        .border_color(rgb(if active { theme.primary } else { theme.border }))
        .when(active, move |chip| {
            chip.bg(rgb(theme.brand_muted))
                .text_color(rgb(theme.primary))
        })
        .when(!active, move |chip| {
            chip.bg(rgb(theme.dialog_face))
                .text_color(rgb(theme.text_muted))
        })
        .text_size(px(11.0))
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
        .on_click(on_click)
        .child(label)
}

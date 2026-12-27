//! AI assistant provider client, schema context and SQL block helpers.
//!
//! The assistant is deliberately **read-only**: this module can talk to an OpenAI-compatible
//! Chat Completions or Responses endpoint and read table metadata for the prompt, but it has no
//! code path that executes SQL or writes/deletes data. SQL returned by the model is plain text the
//! user may copy or insert into a new query tab; running it remains a manual action.

use std::sync::Arc;
use std::time::Duration;

use dbear_core::{ColumnInfo, Connection, ObjectKind, TableInfo};
use futures_util::future::join_all;
use serde_json::{Value, json};

use super::http_io;

/// Secret-store key holding the AI provider API key.
pub(crate) const API_KEY_SECRET: &str = "ai.api_key";

const MAX_SCHEMA_TABLES: usize = 80;
const MAX_SCHEMA_COLUMNS: usize = 40;
const MAX_SCHEMA_CHARS: usize = 24_000;
const MAX_HISTORY_MESSAGES: usize = 16;
const MAX_MESSAGE_CHARS: usize = 20_000;

/// The provider API flavour. `Auto` picks Responses for the official OpenAI endpoint and Chat
/// Completions for compatible third-party endpoints, falling back to the other flavour if the
/// endpoint rejects it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApiStyle {
    Auto,
    Chat,
    Responses,
}

impl ApiStyle {
    pub(crate) fn from_setting(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "chat" => Self::Chat,
            "responses" => Self::Responses,
            _ => Self::Auto,
        }
    }

    pub(crate) fn setting_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Chat => "chat",
            Self::Responses => "responses",
        }
    }
}

/// The provider settings captured for one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AiConfig {
    pub(crate) style: ApiStyle,
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
}

impl AiConfig {
    /// The user-facing validation message, or `None` when the configuration can be used.
    pub(crate) fn validate(&self) -> Option<String> {
        let base = self.base_url.trim();
        if base.is_empty() {
            return Some("Base URL is not configured.".to_string());
        }
        let url = match http_io::parse_url(base) {
            Ok(url) => url,
            Err(error) => return Some(format!("Base URL is invalid: {error}")),
        };
        if self.model.trim().is_empty() {
            return Some("Model is not configured.".to_string());
        }
        if self.api_key.trim().is_empty() && url.host.eq_ignore_ascii_case("api.openai.com") {
            return Some("API Key is not configured.".to_string());
        }
        None
    }

    fn endpoint(&self, style: ApiStyle) -> Result<(http_io::ParsedUrl, String), String> {
        let base = self.base_url.trim().trim_end_matches('/');
        let path = match style {
            ApiStyle::Chat => format!("{base}/chat/completions"),
            ApiStyle::Responses => format!("{base}/responses"),
            ApiStyle::Auto => unreachable!("endpoint needs a concrete API style"),
        };
        Ok((http_io::parse_url(&path)?, path))
    }
}

/// One message in the conversation history (system prompts are assembled separately).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryMessage {
    pub(crate) assistant: bool,
    pub(crate) content: String,
}

/// One generated code block from an assistant reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeBlock {
    pub(crate) lang: String,
    pub(crate) code: String,
}

/// A reply split into prose and fenced code blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MessageSegment {
    Text(String),
    Code(CodeBlock),
}

/// The result of one provider call. `style` is the API flavour that actually answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AiCompletion {
    pub(crate) text: String,
    pub(crate) style: ApiStyle,
}

/// Split an assistant reply into text and ``` fenced code blocks.
pub(crate) fn message_segments(text: &str) -> Vec<MessageSegment> {
    let mut segments = Vec::new();
    let mut prose = String::new();
    let mut code: Option<CodeBlock> = None;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\r', '\n']);
        let trimmed = bare.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if let Some(mut block) = code.take() {
                if !block.code.is_empty() && !block.code.ends_with('\n') {
                    block.code.push('\n');
                }
                block.code = block.code.trim_end_matches('\n').to_string();
                segments.push(MessageSegment::Code(block));
            } else {
                if !prose.is_empty() {
                    segments.push(MessageSegment::Text(
                        prose.trim_end_matches('\n').to_string(),
                    ));
                    prose.clear();
                }
                code = Some(CodeBlock {
                    lang: rest.trim().to_string(),
                    code: String::new(),
                });
            }
            continue;
        }
        if let Some(block) = code.as_mut() {
            block.code.push_str(line);
        } else {
            prose.push_str(line);
        }
    }
    if let Some(mut block) = code {
        block.code = block.code.trim_end_matches('\n').to_string();
        segments.push(MessageSegment::Code(block));
    }
    if !prose.is_empty() {
        segments.push(MessageSegment::Text(
            prose.trim_end_matches('\n').to_string(),
        ));
    }
    segments
}

/// All fenced code blocks in a reply.
#[cfg(test)]
pub(crate) fn code_blocks(text: &str) -> Vec<CodeBlock> {
    message_segments(text)
        .into_iter()
        .filter_map(|segment| match segment {
            MessageSegment::Code(block) => Some(block),
            MessageSegment::Text(_) => None,
        })
        .collect()
}

#[cfg(test)]
fn is_sql_language(lang: &str) -> bool {
    let lang = lang.trim().to_ascii_lowercase();
    !lang.is_empty()
        && (lang.contains("sql")
            || lang.contains("plsql")
            || lang.contains("tsql")
            || matches!(
                lang.as_str(),
                "postgres" | "postgresql" | "mysql" | "mariadb" | "sqlite" | "oracle" | "sqlserver"
            ))
}

#[cfg(test)]
fn looks_like_sql(text: &str) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    let first = lower.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "select"
            | "insert"
            | "update"
            | "delete"
            | "with"
            | "create"
            | "alter"
            | "drop"
            | "truncate"
            | "show"
            | "describe"
            | "desc"
            | "explain"
            | "merge"
            | "grant"
            | "revoke"
            | "call"
            | "exec"
    ) && text.chars().any(char::is_whitespace)
}

/// Extract the SQL text from an assistant reply for the "insert into query tab" action. SQL-tagged
/// blocks win; untagged blocks are accepted when there is no explicit SQL language; a reply made
/// only of SQL without fences is used as-is. Returns `None` when no SQL is apparent.
#[cfg(test)]
pub(crate) fn extract_sql(text: &str) -> Option<String> {
    let blocks = code_blocks(text);
    if !blocks.is_empty() {
        let mut sql: Vec<String> = blocks
            .iter()
            .filter(|block| is_sql_language(&block.lang))
            .map(|block| block.code.trim().to_string())
            .filter(|code| !code.is_empty())
            .collect();
        if sql.is_empty() {
            sql = blocks
                .iter()
                .map(|block| block.code.trim().to_string())
                .filter(|code| !code.is_empty())
                .collect();
        }
        if !sql.is_empty() {
            return Some(sql.join("\n\n"));
        }
    }
    let trimmed = text.trim();
    if looks_like_sql(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// A generated token for the local MCP bearer authentication (32 hex characters).
pub(crate) fn generate_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Validate and normalise a provider base URL before saving it. An empty value falls back to the
/// default; a non-http(s) URL is rejected.
pub(crate) fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(dbear_config::DEFAULT_AI_BASE_URL.to_string());
    }
    http_io::parse_url(trimmed).map_err(|error| format!("Base URL is invalid: {error}"))?;
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// Effective API order for a configured flavour and endpoint host.
fn style_order(style: ApiStyle, base_url: &str) -> Vec<ApiStyle> {
    match style {
        ApiStyle::Chat => vec![ApiStyle::Chat],
        ApiStyle::Responses => vec![ApiStyle::Responses],
        ApiStyle::Auto => {
            let host = http_io::parse_url(base_url.trim())
                .map(|url| url.host.to_ascii_lowercase())
                .unwrap_or_default();
            if host == "api.openai.com" {
                vec![ApiStyle::Responses, ApiStyle::Chat]
            } else {
                vec![ApiStyle::Chat, ApiStyle::Responses]
            }
        }
    }
}

/// Whether an endpoint error suggests the other API flavour might work (used only in Auto mode).
fn should_try_other_style(status: Option<u16>, message: &str) -> bool {
    if matches!(status, Some(404 | 405)) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    (lower.contains("responses")
        && (lower.contains("not supported")
            || lower.contains("does not support")
            || lower.contains("unsupported")
            || lower.contains("not found")))
        || lower.contains("model_not_supported")
        || lower.contains("the requested model is not supported")
}

fn chat_request_body(
    config: &AiConfig,
    system_prompt: &str,
    history: &[HistoryMessage],
    prompt: &str,
) -> Value {
    let mut messages = Vec::with_capacity(history.len() + 2);
    messages.push(json!({ "role": "system", "content": system_prompt }));
    for message in history {
        messages.push(json!({
            "role": if message.assistant { "assistant" } else { "user" },
            "content": message.content,
        }));
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    json!({
        "model": config.model.trim(),
        "messages": messages,
        "stream": true,
    })
}

fn responses_request_body(
    config: &AiConfig,
    system_prompt: &str,
    history: &[HistoryMessage],
    prompt: &str,
) -> Value {
    let mut input = Vec::with_capacity(history.len() + 1);
    for message in history {
        input.push(json!({
            "role": if message.assistant { "assistant" } else { "user" },
            "content": [{
                "type": if message.assistant { "output_text" } else { "input_text" },
                "text": message.content,
            }],
        }));
    }
    input.push(json!({
        "role": "user",
        "content": [{ "type": "input_text", "text": prompt }],
    }));
    json!({
        "model": config.model.trim(),
        "instructions": system_prompt,
        "input": input,
        "store": false,
        "stream": true,
    })
}

fn request_body(
    style: ApiStyle,
    config: &AiConfig,
    system_prompt: &str,
    history: &[HistoryMessage],
    prompt: &str,
) -> Value {
    match style {
        ApiStyle::Responses => responses_request_body(config, system_prompt, history, prompt),
        _ => chat_request_body(config, system_prompt, history, prompt),
    }
}

fn json_error_message(value: &Value) -> Option<String> {
    if let Some(error) = value.get("error") {
        if let Some(text) = error.as_str() {
            return Some(text.to_string());
        }
        if let Some(message) = error.get("message").and_then(Value::as_str) {
            return Some(match error.get("code").and_then(Value::as_str) {
                Some(code) if !code.is_empty() => format!("{code}: {message}"),
                _ => message.to_string(),
            });
        }
        if let Some(code) = error.get("code").and_then(Value::as_str) {
            return Some(code.to_string());
        }
    }
    for key in ["message", "detail", "error_description"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            return Some(text.to_string());
        }
    }
    None
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join(""),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Parse a non-streaming Chat Completions response.
pub(crate) fn parse_chat_response(value: &Value) -> Result<String, String> {
    if let Some(error) = json_error_message(value)
        && value.get("choices").is_none()
    {
        return Err(error);
    }
    let Some(choices) = value.get("choices").and_then(Value::as_array) else {
        return Err("the response has no choices".to_string());
    };
    let Some(choice) = choices.first() else {
        return Ok(String::new());
    };
    if let Some(message) = choice.get("message") {
        let text = content_text(message.get("content").unwrap_or(&Value::Null));
        if !text.is_empty() {
            return Ok(text);
        }
    }
    if let Some(text) = choice.get("text").and_then(Value::as_str) {
        return Ok(text.to_string());
    }
    Ok(content_text(choice.get("delta").unwrap_or(&Value::Null)))
}

fn responses_output_text(response: &Value) -> String {
    let mut out = String::new();
    if let Some(output) = response.get("output").and_then(Value::as_array) {
        for item in output {
            if item.get("type").and_then(Value::as_str) == Some("message")
                || item.get("role").and_then(Value::as_str).is_some()
            {
                let content = item.get("content").unwrap_or(&Value::Null);
                let text = content_text(content);
                if !text.is_empty() {
                    out.push_str(&text);
                }
            }
        }
    }
    if out.is_empty()
        && let Some(text) = response.get("output_text").and_then(Value::as_str)
    {
        return text.to_string();
    }
    out
}

/// Parse a non-streaming Responses API response.
pub(crate) fn parse_responses_response(value: &Value) -> Result<String, String> {
    if let Some(status) = value.get("status").and_then(Value::as_str)
        && !status.is_empty()
        && status != "completed"
    {
        let detail = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .or_else(|| {
                value
                    .get("incomplete_details")
                    .and_then(|details| details.get("reason"))
                    .and_then(Value::as_str)
            })
            .or_else(|| value.get("error").and_then(Value::as_str));
        return Err(match detail {
            Some(detail) => format!("response did not complete ({status}): {detail}"),
            None => format!("response did not complete: {status}"),
        });
    }
    if let Some(error) = json_error_message(value)
        && value.get("output").is_none()
    {
        return Err(error);
    }
    Ok(responses_output_text(value))
}

/// One SSE `data:` payload step, shared by the streaming loop and unit tests.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SseStep {
    Delta(String),
    Done,
    Ignore,
}

/// Process one SSE data payload; appends streamed text to `text` and returns the new delta (if
/// any). `completed` stores the final complete text from a `response.completed` event so a
/// provider that sends no deltas can still return its answer.
pub(crate) fn process_sse_data(
    style: ApiStyle,
    data: &str,
    text: &mut String,
    completed: &mut Option<String>,
) -> Result<SseStep, String> {
    let data = data.trim();
    if data.is_empty() {
        return Ok(SseStep::Ignore);
    }
    if data == "[DONE]" {
        return Ok(SseStep::Done);
    }
    let value: Value = match serde_json::from_str(data) {
        Ok(value) => value,
        Err(_) => return Ok(SseStep::Ignore),
    };
    if let Some(error) = json_error_message(&value)
        && value.get("choices").is_none()
        && value.get("type").and_then(Value::as_str) != Some("response.output_text.delta")
        && value.get("delta").is_none()
    {
        return Err(error);
    }
    if style == ApiStyle::Responses {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response.output_text.delta" => {
                let delta = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !delta.is_empty() {
                    text.push_str(&delta);
                    return Ok(SseStep::Delta(delta));
                }
                return Ok(SseStep::Ignore);
            }
            "response.completed" => {
                if let Some(response) = value.get("response") {
                    if let Some(status) = response.get("status").and_then(Value::as_str)
                        && !status.is_empty()
                        && status != "completed"
                    {
                        let detail = response
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or(status);
                        return Err(format!("response did not complete: {detail}"));
                    }
                    let full = responses_output_text(response);
                    if !full.is_empty() {
                        *completed = Some(full);
                    }
                }
                Ok(SseStep::Ignore)
            }
            "response.failed" | "response.incomplete" => {
                let detail = value
                    .get("response")
                    .and_then(|response| response.get("error"))
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or(kind);
                Err(format!("response did not complete: {detail}"))
            }
            "error" => Err(json_error_message(&value)
                .unwrap_or_else(|| "the provider returned an error".to_string())),
            _ => Ok(SseStep::Ignore),
        }
    } else {
        if let Some(error) = value.get("error").and_then(json_error_message) {
            return Err(error);
        }
        let Some(choice) = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return Ok(SseStep::Ignore);
        };
        let mut delta = String::new();
        if let Some(content) = choice.pointer("/delta/content") {
            delta.push_str(&content_text(content));
        }
        if delta.is_empty()
            && let Some(content) = choice.pointer("/message/content")
        {
            delta.push_str(&content_text(content));
        }
        if delta.is_empty()
            && let Some(content) = choice.get("text").and_then(Value::as_str)
        {
            delta.push_str(content);
        }
        if delta.is_empty() {
            return Ok(SseStep::Ignore);
        }
        text.push_str(&delta);
        Ok(SseStep::Delta(delta))
    }
}

fn http_error_message(status: u16, body: &str) -> String {
    let trimmed = body.trim();
    let detail = serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|value| json_error_message(&value))
        .unwrap_or_else(|| {
            let compact = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
            compact.chars().take(300).collect()
        });
    if detail.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {detail}")
    }
}

struct AttemptError {
    message: String,
    retry_other_style: bool,
}

async fn request_once<F: FnMut(&str)>(
    style: ApiStyle,
    config: &AiConfig,
    system_prompt: &str,
    history: &[HistoryMessage],
    prompt: &str,
    on_delta: &mut F,
    emitted: &mut bool,
) -> Result<AiCompletion, AttemptError> {
    let (url, endpoint_text) = config.endpoint(style).map_err(|message| AttemptError {
        message,
        retry_other_style: false,
    })?;
    let body = request_body(style, config, system_prompt, history, prompt);
    let body_text = body.to_string();
    let mut headers = vec![
        ("Content-Type", "application/json".to_string()),
        ("Accept", "application/json, text/event-stream".to_string()),
    ];
    if !config.api_key.trim().is_empty() {
        headers.push(("Authorization", format!("Bearer {}", config.api_key.trim())));
    }
    let response = http_io::request(
        "POST",
        &url,
        &headers,
        body_text.as_bytes(),
        Duration::from_secs(20),
        Duration::from_secs(120),
    )
    .await
    .map_err(|message| AttemptError {
        message: format!("{message} ({endpoint_text})"),
        retry_other_style: false,
    })?;
    let status = response.status;
    if !response.is_success() {
        let body = response.text(256 * 1024).await.unwrap_or_default();
        let message = http_error_message(status, &body);
        return Err(AttemptError {
            retry_other_style: should_try_other_style(Some(status), &message),
            message,
        });
    }
    let is_sse = response
        .content_type
        .to_ascii_lowercase()
        .contains("text/event-stream");
    if !is_sse {
        let body = response
            .text(16 * 1024 * 1024)
            .await
            .map_err(|message| AttemptError {
                message,
                retry_other_style: false,
            })?;
        let value: Value = serde_json::from_str(&body).map_err(|_| AttemptError {
            message: "the provider returned an unexpected response".to_string(),
            retry_other_style: false,
        })?;
        let text = match style {
            ApiStyle::Responses => parse_responses_response(&value),
            _ => parse_chat_response(&value),
        }
        .map_err(|message| AttemptError {
            message,
            retry_other_style: false,
        })?;
        if !text.is_empty() {
            *emitted = true;
            on_delta(&text);
        }
        return Ok(AiCompletion { text, style });
    }

    let mut response = response;
    let mut data_buf = String::new();
    let mut text = String::new();
    let mut completed: Option<String> = None;
    let mut saw_done = false;
    loop {
        let line = tokio::time::timeout(Duration::from_secs(180), response.line(16 * 1024 * 1024))
            .await
            .map_err(|_| AttemptError {
                message: "the provider stopped responding".to_string(),
                retry_other_style: false,
            })?
            .map_err(|message| AttemptError {
                message,
                retry_other_style: false,
            })?;
        let Some(line) = line else {
            break;
        };
        if line.is_empty() {
            if !data_buf.is_empty() {
                match process_sse_data(style, &data_buf, &mut text, &mut completed) {
                    Ok(SseStep::Delta(delta)) => {
                        *emitted = true;
                        on_delta(&delta);
                    }
                    Ok(SseStep::Done) => saw_done = true,
                    Ok(SseStep::Ignore) => {}
                    Err(message) => {
                        return Err(AttemptError {
                            message,
                            retry_other_style: false,
                        });
                    }
                }
                data_buf.clear();
                if saw_done || (style == ApiStyle::Responses && completed.is_some()) {
                    break;
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let part = rest.strip_prefix(' ').unwrap_or(rest);
            if !data_buf.is_empty() {
                data_buf.push('\n');
            }
            data_buf.push_str(part);
            // OpenAI-compatible servers send one JSON payload per `data:` line; process it now on
            // the blank-line boundary and also immediately when the payload is complete JSON so
            // streaming stays live even if the server omits blank separator lines.
            if serde_json::from_str::<Value>(&data_buf).is_ok() || data_buf.trim() == "[DONE]" {
                match process_sse_data(style, &data_buf, &mut text, &mut completed) {
                    Ok(SseStep::Delta(delta)) => {
                        *emitted = true;
                        on_delta(&delta);
                    }
                    Ok(SseStep::Done) => saw_done = true,
                    Ok(SseStep::Ignore) => {}
                    Err(message) => {
                        return Err(AttemptError {
                            message,
                            retry_other_style: false,
                        });
                    }
                }
                data_buf.clear();
                if saw_done || (style == ApiStyle::Responses && completed.is_some()) {
                    break;
                }
            }
        }
    }
    if !data_buf.trim().is_empty() {
        match process_sse_data(style, &data_buf, &mut text, &mut completed) {
            Ok(SseStep::Delta(delta)) => {
                *emitted = true;
                on_delta(&delta);
            }
            Ok(SseStep::Done) => saw_done = true,
            Ok(SseStep::Ignore) => {}
            Err(message) => {
                return Err(AttemptError {
                    message,
                    retry_other_style: false,
                });
            }
        }
    }
    if text.is_empty()
        && let Some(full) = completed.as_ref()
        && !full.is_empty()
    {
        *emitted = true;
        on_delta(full);
        text = full.clone();
    }
    if style == ApiStyle::Responses && text.is_empty() && completed.is_none() && !saw_done {
        return Err(AttemptError {
            message: "the provider stream ended before completion".to_string(),
            retry_other_style: false,
        });
    }
    Ok(AiCompletion { text, style })
}

/// Send a chat request and stream text deltas through `on_delta`. Never executes anything: it is
/// a pure provider call. In Auto mode it may retry the other API flavour if the endpoint rejects
/// the first one before any text was emitted.
pub(crate) async fn request_stream<F: FnMut(&str)>(
    config: &AiConfig,
    system_prompt: &str,
    history: &[HistoryMessage],
    prompt: &str,
    mut on_delta: F,
) -> Result<AiCompletion, String> {
    if let Some(error) = config.validate() {
        return Err(error);
    }
    let styles = style_order(config.style, &config.base_url);
    let mut last_error = String::new();
    for (index, style) in styles.iter().copied().enumerate() {
        let mut emitted = false;
        match request_once(
            style,
            config,
            system_prompt,
            history,
            prompt,
            &mut on_delta,
            &mut emitted,
        )
        .await
        {
            Ok(completion) => return Ok(completion),
            Err(error) => {
                last_error = error.message;
                let can_retry = index + 1 < styles.len()
                    && config.style == ApiStyle::Auto
                    && !emitted
                    && error.retry_other_style;
                if !can_retry {
                    return Err(last_error);
                }
            }
        }
    }
    Err(last_error)
}

/// Build the system prompt. It carries the read-only contract and, when available, the bounded
/// schema digest for the selected connection/database.
pub(crate) fn build_system_prompt(digest: Option<&SchemaDigest>) -> String {
    let mut prompt = String::from(
        "You are DBear's AI assistant, acting as a database architect and SQL expert.\n\
         You are strictly read-only: you cannot execute SQL, read live rows, write, update or delete data, and no tool is available to do so. Never claim to have executed anything.\n\
         Rely only on the database schema provided below. Do not invent tables, columns or data.\n\
         By default generate SQL according to the user's request. Place explanations before the SQL and put each SQL statement in a fenced Markdown code block (```sql ... ```). Stick strictly to the connection's SQL dialect.\n\
         The user will review and run any SQL manually.\n\
         Respond in the same language as the user unless asked otherwise.\n",
    );
    match digest {
        Some(digest) => {
            prompt.push_str("\nDatabase context:\n");
            prompt.push_str(&digest.render());
        }
        None => {
            prompt.push_str(
                "\nDatabase context:\nNo database connection/schema is available. Do not assume any table or column names.\n",
            );
        }
    }
    prompt
}

/// One column included in the schema digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DigestColumn {
    pub(crate) name: String,
    pub(crate) data_type: String,
    pub(crate) nullable: bool,
    pub(crate) primary_key: bool,
}

impl DigestColumn {
    fn from_column(column: &ColumnInfo) -> Self {
        Self {
            name: column.name.clone(),
            data_type: column.data_type.clone(),
            nullable: column.nullable,
            primary_key: column.primary_key,
        }
    }
}

/// One table/view included in the schema digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DigestTable {
    pub(crate) name: String,
    pub(crate) kind: ObjectKind,
    pub(crate) columns: Vec<DigestColumn>,
}

/// The bounded schema description attached to an AI request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SchemaDigest {
    pub(crate) connection_name: String,
    pub(crate) driver: String,
    pub(crate) database: String,
    pub(crate) tables: Vec<DigestTable>,
    pub(crate) omitted_tables: usize,
    /// Error note or truncation note shown instead of/after the schema.
    pub(crate) note: Option<String>,
}

impl SchemaDigest {
    pub(crate) fn unavailable(
        connection_name: &str,
        driver: &str,
        database: &str,
        note: &str,
    ) -> Self {
        Self {
            connection_name: connection_name.to_string(),
            driver: driver.to_string(),
            database: database.to_string(),
            tables: Vec::new(),
            omitted_tables: 0,
            note: Some(note.to_string()),
        }
    }

    /// Render the digest within the character budget.
    pub(crate) fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("Connection: {}\n", self.connection_name));
        out.push_str(&format!("Driver: {}\n", self.driver));
        if self.database.is_empty() {
            out.push_str("Database: (default)\n");
        } else {
            out.push_str(&format!("Database: {}\n", self.database));
        }
        if let Some(note) = &self.note {
            out.push_str(note);
            out.push('\n');
        }
        out.push_str("Schema:\n");
        let mut omitted = self.omitted_tables;
        let table_count = self.tables.len();
        for (table_index, table) in self.tables.iter().enumerate() {
            let kind = match table.kind {
                ObjectKind::Table => "table",
                ObjectKind::View => "view",
            };
            let mut entry = format!("- {} ({kind})\n", table.name);
            for (index, column) in table.columns.iter().enumerate() {
                if index >= MAX_SCHEMA_COLUMNS {
                    break;
                }
                entry.push_str(&format!(
                    "    {}{}{}{}\n",
                    column.name,
                    if column.data_type.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", column.data_type)
                    },
                    if column.primary_key { " PK" } else { "" },
                    if column.nullable { "" } else { " NOT NULL" },
                ));
            }
            if table.columns.len() > MAX_SCHEMA_COLUMNS {
                entry.push_str(&format!(
                    "    ... ({} more columns)\n",
                    table.columns.len() - MAX_SCHEMA_COLUMNS
                ));
            }
            if out.len() + entry.len() > MAX_SCHEMA_CHARS {
                // Every remaining table is omitted, not just this one.
                omitted += table_count - table_index;
                break;
            }
            out.push_str(&entry);
        }
        if omitted > 0 {
            out.push_str(&format!(
                "... {omitted} more table(s) omitted (context limit)\n"
            ));
        }
        out
    }
}

/// Build the bounded schema digest for one connection/database. A failure is reported as a digest
/// note rather than blocking the chat; the request still runs without schema context.
pub(crate) async fn build_schema_digest(
    connection: Arc<dyn Connection>,
    driver: &str,
    connection_name: &str,
    database: &str,
) -> SchemaDigest {
    let mut database = database.trim().to_string();
    if database.is_empty() {
        match connection.list_databases().await {
            Ok(databases) => {
                if let Some(first) = databases.first() {
                    database = first.name.clone();
                }
            }
            Err(_) => {
                return SchemaDigest::unavailable(
                    connection_name,
                    driver,
                    "",
                    "Schema introspection failed: no database was selected and the database list could not be read.",
                );
            }
        }
    }
    let tables: Vec<TableInfo> = match connection.list_tables(&database).await {
        Ok(tables) => tables,
        Err(_) => {
            return SchemaDigest::unavailable(
                connection_name,
                driver,
                &database,
                "Schema introspection failed: table metadata could not be read.",
            );
        }
    };
    let total = tables.len();
    let listed = tables.len().min(MAX_SCHEMA_TABLES);
    let omitted_tables = total.saturating_sub(listed);
    let mut digest_tables = Vec::with_capacity(listed);
    let mut char_budget = MAX_SCHEMA_CHARS;
    for chunk in tables[..listed].chunks(8) {
        if char_budget == 0 {
            break;
        }
        let results = join_all(
            chunk
                .iter()
                .map(|table| connection.columns(&database, &table.name)),
        )
        .await;
        for (table, result) in chunk.iter().zip(results) {
            if char_budget == 0 {
                break;
            }
            let columns: Vec<DigestColumn> = match result {
                Ok(columns) => columns.iter().map(DigestColumn::from_column).collect(),
                Err(_) => Vec::new(),
            };
            // Approximate the rendered size before keeping the table.
            let size = table.name.len() + columns.len().min(MAX_SCHEMA_COLUMNS) * 48 + 32;
            if size > char_budget && !digest_tables.is_empty() {
                break;
            }
            char_budget = char_budget.saturating_sub(size);
            digest_tables.push(DigestTable {
                name: table.name.clone(),
                kind: table.kind,
                columns,
            });
        }
    }
    let omitted_tables = omitted_tables + listed.saturating_sub(digest_tables.len());
    SchemaDigest {
        connection_name: connection_name.to_string(),
        driver: driver.to_string(),
        database,
        tables: digest_tables,
        omitted_tables,
        note: None,
    }
}

/// Keep only the most recent history messages and bound each message's size so a long chat cannot
/// overflow the provider's context window.
pub(crate) fn bounded_history(history: &[HistoryMessage]) -> Vec<HistoryMessage> {
    let start = history.len().saturating_sub(MAX_HISTORY_MESSAGES);
    history[start..]
        .iter()
        .map(|message| HistoryMessage {
            assistant: message.assistant,
            content: clamp_chars(&message.content, MAX_MESSAGE_CHARS),
        })
        .collect()
}

pub(crate) fn clamp_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push_str("\n... (truncated)");
        out
    }
}

/// Number of columns/icons isn't used here; keep BTreeMap import available for future metadata
/// tooling? (No — tests use it.)
#[cfg(test)]
mod tests {
    use super::*;

    fn config(style: ApiStyle) -> AiConfig {
        AiConfig {
            style,
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: "sk-test".to_string(),
            model: "gpt-test".to_string(),
        }
    }

    #[test]
    fn api_style_round_trips_settings() {
        assert_eq!(ApiStyle::from_setting("chat"), ApiStyle::Chat);
        assert_eq!(ApiStyle::from_setting("responses"), ApiStyle::Responses);
        assert_eq!(ApiStyle::from_setting("auto"), ApiStyle::Auto);
        assert_eq!(ApiStyle::from_setting("unknown"), ApiStyle::Auto);
        assert_eq!(ApiStyle::Responses.setting_value(), "responses");
    }

    #[test]
    fn style_order_prefers_responses_on_openai_and_chat_elsewhere() {
        assert_eq!(
            style_order(ApiStyle::Auto, "https://api.openai.com/v1"),
            vec![ApiStyle::Responses, ApiStyle::Chat]
        );
        assert_eq!(
            style_order(ApiStyle::Auto, "http://127.0.0.1:11434/v1"),
            vec![ApiStyle::Chat, ApiStyle::Responses]
        );
        assert_eq!(
            style_order(ApiStyle::Chat, "https://api.openai.com/v1"),
            vec![ApiStyle::Chat]
        );
    }

    #[test]
    fn chat_and_responses_bodies_are_wire_compatible() {
        let history = vec![HistoryMessage {
            assistant: true,
            content: "hi".to_string(),
        }];
        let chat = chat_request_body(&config(ApiStyle::Chat), "SYS", &history, "SHOW TABLES");
        assert_eq!(chat["model"], "gpt-test");
        assert_eq!(chat["messages"][0]["role"], "system");
        assert_eq!(chat["messages"][0]["content"], "SYS");
        assert_eq!(chat["messages"][1]["role"], "assistant");
        assert_eq!(chat["messages"][2]["content"], "SHOW TABLES");
        assert_eq!(chat["stream"], true);

        let responses =
            responses_request_body(&config(ApiStyle::Responses), "SYS", &history, "SHOW TABLES");
        assert_eq!(responses["instructions"], "SYS");
        assert_eq!(responses["store"], false);
        assert_eq!(responses["input"][0]["role"], "assistant");
        assert_eq!(responses["input"][0]["content"][0]["type"], "output_text");
        assert_eq!(responses["input"][1]["content"][0]["type"], "input_text");
        assert_eq!(responses["input"][1]["content"][0]["text"], "SHOW TABLES");
        assert!(responses.get("messages").is_none());
    }

    #[test]
    fn parses_non_streaming_chat_and_responses() {
        let chat: Value = serde_json::from_str(
            r#"{"choices":[{"message":{"role":"assistant","content":"hello\n```sql\nSELECT 1;\n```"}}]}"#,
        )
        .expect("json");
        assert_eq!(
            parse_chat_response(&chat).expect("chat"),
            "hello\n```sql\nSELECT 1;\n```"
        );
        let parts: Value = serde_json::from_str(
            r#"{"choices":[{"message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}]}"#,
        )
        .expect("json");
        assert_eq!(parse_chat_response(&parts).expect("parts"), "ab");

        let responses: Value = serde_json::from_str(
            r#"{"status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"SELECT 42;"}]}]}"#,
        )
        .expect("json");
        assert_eq!(
            parse_responses_response(&responses).expect("resp"),
            "SELECT 42;"
        );
        let failed: Value =
            serde_json::from_str(r#"{"status":"failed","error":{"message":"bad things"}}"#)
                .expect("json");
        assert!(
            parse_responses_response(&failed)
                .unwrap_err()
                .contains("bad things")
        );
    }

    #[test]
    fn sse_chunks_accumulate_deltas_and_completed_fallback() {
        let mut text = String::new();
        let mut completed = None;
        assert_eq!(
            process_sse_data(
                ApiStyle::Chat,
                r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
                &mut text,
                &mut completed
            )
            .expect("sse"),
            SseStep::Delta("Hel".to_string())
        );
        assert_eq!(
            process_sse_data(
                ApiStyle::Chat,
                r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
                &mut text,
                &mut completed
            )
            .expect("sse"),
            SseStep::Delta("lo".to_string())
        );
        assert_eq!(
            process_sse_data(ApiStyle::Chat, "[DONE]", &mut text, &mut completed).expect("sse"),
            SseStep::Done
        );
        assert_eq!(text, "Hello");
        assert_eq!(
            process_sse_data(
                ApiStyle::Responses,
                r#"{"type":"response.output_text.delta","delta":"A"}"#,
                &mut text,
                &mut completed
            )
            .expect("sse"),
            SseStep::Delta("A".to_string())
        );
        assert_eq!(
            process_sse_data(
                ApiStyle::Responses,
                r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"AB"}]}]}}"#,
                &mut text,
                &mut completed
            )
            .expect("sse"),
            SseStep::Ignore
        );
        assert_eq!(completed.as_deref(), Some("AB"));
        let err = process_sse_data(
            ApiStyle::Chat,
            r#"{"error":{"message":"rate limited"}}"#,
            &mut text,
            &mut completed,
        )
        .unwrap_err();
        assert!(err.contains("rate limited"));
    }

    #[test]
    fn extracts_sql_blocks_and_falls_back_to_bare_sql() {
        let reply =
            "Here you go:\n```sql\nSELECT *\nFROM users;\n```\nAnd maybe:\n```\nSELECT 2;\n```";
        let blocks = code_blocks(reply);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].lang, "sql");
        assert_eq!(blocks[0].code, "SELECT *\nFROM users;");
        assert_eq!(extract_sql(reply).as_deref(), Some("SELECT *\nFROM users;"));
        assert_eq!(
            extract_sql("```\nSELECT 1;\n```").as_deref(),
            Some("SELECT 1;")
        );
        assert_eq!(extract_sql("SELECT 1;").as_deref(), Some("SELECT 1;"));
        assert_eq!(extract_sql("Here is some prose."), None);
        let segments = message_segments("before\n```sql\nSELECT 1;\n```\nafter");
        assert_eq!(
            segments,
            vec![
                MessageSegment::Text("before".to_string()),
                MessageSegment::Code(CodeBlock {
                    lang: "sql".to_string(),
                    code: "SELECT 1;".to_string()
                }),
                MessageSegment::Text("after".to_string()),
            ]
        );
    }

    #[test]
    fn system_prompt_carries_the_read_only_contract_and_digest() {
        let digest = SchemaDigest {
            connection_name: "local".to_string(),
            driver: "postgresql".to_string(),
            database: "app".to_string(),
            tables: vec![DigestTable {
                name: "public.users".to_string(),
                kind: ObjectKind::Table,
                columns: vec![DigestColumn {
                    name: "id".to_string(),
                    data_type: "integer".to_string(),
                    nullable: false,
                    primary_key: true,
                }],
            }],
            omitted_tables: 0,
            note: None,
        };
        let prompt = build_system_prompt(Some(&digest));
        assert!(prompt.contains("strictly read-only"));
        assert!(prompt.contains("cannot execute SQL"));
        assert!(prompt.contains("public.users"));
        assert!(prompt.contains("id integer PK NOT NULL"));
        assert!(build_system_prompt(None).contains("No database connection/schema"));
    }

    #[test]
    fn digest_render_marks_truncated_tables() {
        let tables = (0..MAX_SCHEMA_TABLES + 1)
            .map(|index| DigestTable {
                name: format!("public.t{index}"),
                kind: ObjectKind::Table,
                columns: vec![DigestColumn {
                    name: "id".to_string(),
                    data_type: "integer".to_string(),
                    nullable: false,
                    primary_key: true,
                }],
            })
            .collect();
        let digest = SchemaDigest {
            connection_name: "c".to_string(),
            driver: "postgresql".to_string(),
            database: "d".to_string(),
            tables,
            omitted_tables: 1,
            note: None,
        };
        let rendered = digest.render();
        assert!(rendered.contains("more table(s) omitted"));
    }

    #[test]
    fn validates_base_url_and_config() {
        assert_eq!(
            validate_base_url("").expect("default"),
            dbear_config::DEFAULT_AI_BASE_URL
        );
        assert_eq!(
            validate_base_url(" https://example.com/v1/ ").expect("normalized"),
            "https://example.com/v1"
        );
        assert!(validate_base_url("not a url").is_err());
        let mut bad = config(ApiStyle::Chat);
        bad.model.clear();
        assert!(bad.validate().is_some());
        let mut local = config(ApiStyle::Chat);
        local.base_url = "http://127.0.0.1:11434/v1".to_string();
        local.api_key.clear();
        assert!(local.validate().is_none());
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut body_start = None;
        let mut content_length = 0usize;
        loop {
            let mut chunk = [0u8; 4096];
            let read = stream.read(&mut chunk).await.expect("read");
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            if body_start.is_none()
                && let Some(index) = buf.windows(4).position(|window| window == b"\r\n\r\n")
            {
                body_start = Some(index + 4);
                let head = String::from_utf8_lossy(&buf[..index]).to_ascii_lowercase();
                for line in head.lines() {
                    if let Some(value) = line.strip_prefix("content-length:") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(start) = body_start
                && buf.len() >= start + content_length
            {
                return String::from_utf8_lossy(&buf[start..start + content_length]).into_owned();
            }
        }
        String::new()
    }

    async fn mock_provider(
        response: (u16, &'static str, String),
    ) -> (u16, tokio::sync::oneshot::Receiver<String>) {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (status, content_type, body) = response;
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let body_in = read_http_request(&mut stream).await;
            let _ = tx.send(body_in);
            let head = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
        (port, rx)
    }

    #[tokio::test]
    async fn streams_chat_completions_over_plain_http() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n",
            "data: [DONE]\n\n"
        )
        .to_string();
        let (port, request_rx) = mock_provider((200, "text/event-stream", sse)).await;
        let mut cfg = config(ApiStyle::Auto);
        cfg.base_url = format!("http://127.0.0.1:{port}/v1");
        cfg.api_key.clear();
        let mut deltas = Vec::new();
        let completion = request_stream(&cfg, "system prompt", &[], "hi", |delta| {
            deltas.push(delta.to_string());
        })
        .await
        .expect("completion");
        assert_eq!(completion.text, "Hello world");
        assert_eq!(completion.style, ApiStyle::Chat);
        assert_eq!(deltas, vec!["Hello ".to_string(), "world".to_string()]);
        let request_body: Value =
            serde_json::from_str(&request_rx.await.expect("request")).expect("request json");
        assert_eq!(request_body["model"], "gpt-test");
        assert_eq!(request_body["messages"][0]["role"], "system");
        assert_eq!(request_body["messages"][0]["content"], "system prompt");
        assert_eq!(request_body["messages"][1]["content"], "hi");
        assert_eq!(request_body["stream"], true);
    }

    #[tokio::test]
    async fn toggles_to_responses_api_and_streams_it() {
        let sse = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Resp \"}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Resp ok\"}]}]}}\n\n"
        )
        .to_string();
        let (port, request_rx) = mock_provider((200, "text/event-stream", sse)).await;
        let mut cfg = config(ApiStyle::Responses);
        cfg.base_url = format!("http://127.0.0.1:{port}/v1");
        let completion = request_stream(&cfg, "system prompt", &[], "hi", |_| {})
            .await
            .expect("completion");
        assert_eq!(completion.text, "Resp ok");
        assert_eq!(completion.style, ApiStyle::Responses);
        let request_body: Value =
            serde_json::from_str(&request_rx.await.expect("request")).expect("request json");
        assert_eq!(request_body["instructions"], "system prompt");
        assert_eq!(request_body["store"], false);
        assert_eq!(request_body["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(request_body["input"][0]["content"][0]["text"], "hi");
    }

    #[tokio::test]
    async fn auto_style_falls_back_after_an_unsupported_endpoint() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let task = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            // First request: chat/completions is rejected; second: responses succeeds.
            let (mut first, _) = listener.accept().await.expect("accept first");
            let _ = read_http_request(&mut first).await;
            let body = r#"{"error":{"message":"chat completions not supported; use responses"}}"#;
            let head = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = first.write_all(head.as_bytes()).await;
            let _ = first.write_all(body.as_bytes()).await;
            let _ = first.shutdown().await;
            let (mut second, _) = listener.accept().await.expect("accept second");
            let _ = read_http_request(&mut second).await;
            let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"fallback\"}\n\n";
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = second.write_all(head.as_bytes()).await;
            let _ = second.write_all(body.as_bytes()).await;
            let _ = second.shutdown().await;
        });
        let mut cfg = config(ApiStyle::Auto);
        cfg.base_url = format!("http://127.0.0.1:{port}/v1");
        let completion = request_stream(&cfg, "system", &[], "hi", |_| {})
            .await
            .expect("fallback completion");
        assert_eq!(completion.style, ApiStyle::Responses);
        assert_eq!(completion.text, "fallback");
        task.await.expect("mock server");
    }
}

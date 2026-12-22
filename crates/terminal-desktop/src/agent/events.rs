// SPDX-License-Identifier: MIT
//! The event adapters that turn each agent CLI's stream-json lines into
//! one normalized [`AgentEvent`] stream.
//!
//! All three protocols are newline-delimited JSON on stdout, one object
//! per line:
//!
//! - **Hermes** (`hermes chat … --format stream-json`, verified against
//!   the CLI v1.0.8 emitter `hermes_cli/stream_json.py`): a
//!   `system`/`init` line (written before credentials and agent init, so
//!   a failed start still yields init plus result), zero or more `text`
//!   deltas (concatenating them reproduces the answer byte for byte; only
//!   `None`/`""` are dropped by the emitter, and the adapter drops them
//!   too), `tool_use`/`tool_result` pairs, then exactly one `result` with
//!   the session id, exit code, final text, token counts, duration and an
//!   optional `error`. Every line carries a `timestamp` (ms epoch).
//! - **Claude Code** (`claude -p --output-format stream-json --verbose`,
//!   shapes from the headless-mode docs — the CLI is not installed on the
//!   build machine, so this adapter is documented but not verified
//!   against a live stream): a `system`/`init` line with the session id,
//!   `assistant` lines whose `message.content` blocks carry `text` and
//!   `tool_use` (whole blocks, not token deltas, unless
//!   `--include-partial-messages` adds `stream_event` lines), `user`
//!   lines carrying `tool_result` blocks, then a terminal `result` with
//!   `subtype`, `is_error`, the answer in `result`, the session id and
//!   token `usage`.
//! - **Codex** (`codex exec --json`, shapes from the CLI v0.149.0
//!   emitter `codex-rs/exec/src/exec_events.rs`, verified against a
//!   live run): a `thread.started` line carrying the thread id (the
//!   session's continuity key — later turns resume it), a `turn.started`
//!   line, `item.started`/`item.completed` lines whose `item` carries
//!   the agent's whole message (`agent_message`), a command execution
//!   (`command_execution`), a file change (`file_change`), an MCP tool
//!   call (`mcp_tool_call`), a web search or the plan, and then the
//!   terminal `turn.completed` with the token `usage` or `turn.failed`
//!   with the error. A bare `error` line is a stream-level error that
//!   does not end the turn. Codex sends whole items, not token deltas.
//!
//! Parsing is defensive on purpose: a line that is not JSON, a `type`
//! this slice does not normalize, or a missing field never fails the run —
//! the line is skipped (the session runtime counts the skips so protocol
//! drift stays visible). Unknown event types are the documented risk of
//! the protocols; skipping them keeps a CLI update from breaking a chat.

use serde::Serialize;
use serde_json::Value;

use super::bridge::AgentKind;

/// One normalized event from an agent CLI's stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum AgentEvent {
    /// The session started: the model and the CLI's session id, either
    /// `None` when the line does not carry them (Hermes writes empty
    /// strings before a failed start).
    Init {
        /// Holds the model the CLI resolved, when reported.
        model: Option<String>,
        /// Holds the CLI's session id, when reported.
        session_id: Option<String>,
    },
    /// A chunk of the answer. Hermes sends deltas, Claude Code sends
    /// whole text blocks; concatenating the chunks reproduces the
    /// answer.
    TextDelta(String),
    /// The agent started a tool call.
    ToolUse {
        /// Holds the tool's name.
        name: String,
        /// Holds the call id the CLI pairs the result with, when reported.
        call_id: Option<String>,
        /// Holds the call arguments, when the CLI reports them as an
        /// object.
        input: Option<Value>,
    },
    /// The result of a tool call.
    ToolResult {
        /// Holds the tool's name, when reported (Claude Code does not
        /// name it; its `call_id` pairs the pair).
        name: Option<String>,
        /// Holds the call id pairing this result with its [`AgentEvent::ToolUse`].
        call_id: Option<String>,
        /// Holds the tool's output, capped by the CLI (Hermes caps at
        /// 5000 characters), lossily as the CLI serialized it.
        output: Option<String>,
        /// Holds the tool's duration in milliseconds, when reported.
        duration_ms: Option<u64>,
        /// Holds whether the tool call failed.
        is_error: bool,
    },
    /// The terminal `result` record of one turn.
    Result(TurnResult),
}

/// The terminal `result` record, normalized across backends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TurnResult {
    /// Holds the CLI's session id, when reported.
    pub session_id: Option<String>,
    /// Holds the exit code the CLI reports for the turn (Hermes's
    /// `result.exit_code`; Claude Code has no such field and the process
    /// exit code covers it), `None` when unreported.
    pub exit_code: Option<i32>,
    /// Holds the final answer text, when reported. Claude Code leaves it
    /// out on the error subtypes.
    pub text: Option<String>,
    /// Holds the token counts, when reported.
    pub tokens: Option<TokenUsage>,
    /// Holds the turn's duration in milliseconds, when reported.
    pub duration_ms: Option<u64>,
    /// Holds why the turn failed: Hermes's `error` string, Claude
    /// Code's error subtype or message, `None` on success.
    pub error: Option<String>,
    /// Holds the number of agentic turns the run took (Claude Code's
    /// `num_turns`), when reported.
    pub num_turns: Option<u64>,
    /// Holds whether Hermes re-attached after the viewer fell behind:
    /// its `text` events stopped at the gap and `text` above is the
    /// whole reply.
    pub replay_gap: bool,
}

/// Token counts of one turn, normalized across backends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TokenUsage {
    /// Holds the prompt tokens.
    pub input: Option<u64>,
    /// Holds the completion tokens.
    pub output: Option<u64>,
    /// Holds the total, when the CLI reports it (Hermes does; Claude
    /// Code's usage is summed when both halves are present).
    pub total: Option<u64>,
    /// Holds the cached prompt tokens read.
    pub cache_read: Option<u64>,
    /// Holds the cached prompt tokens written.
    pub cache_write: Option<u64>,
}

/// Parses one CLI's stream-json lines into [`AgentEvent`]s.
///
/// The adapters are the seam a new backend slots into: every backend's
/// stdout is a line-oriented JSON stream, so one `parse_line` per line
/// covers all of them.
pub trait EventAdapter {
    /// Parses one stdout line into the events it carries: zero (not
    /// JSON, empty, a line whose events this slice does not normalize —
    /// an unknown `type`, or a Codex lifecycle line — skipped
    /// defensively), one, or many (one Claude Code `assistant` line can
    /// carry several blocks).
    fn parse_line(&self, line: &str) -> Vec<AgentEvent>;
}

/// The Hermes stream-json adapter (`hermes_cli/stream_json.py`'s
/// protocol).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HermesAdapter;

/// The Claude Code stream-json adapter (headless `--output-format
/// stream-json`). Documented against the CLI's docs; not verified
/// against a live stream because the CLI is not installed here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClaudeAdapter;

/// The Codex `exec --json` adapter (`codex-rs/exec`'s `ThreadEvent`
/// protocol of the CLI v0.149.0, verified against a live run). Codex
/// sends whole items rather than token deltas: the answer arrives as
/// `agent_message` items and the tools as `command_execution`,
/// `mcp_tool_call`, `file_change` and `web_search` items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodexAdapter;

/// Returns the event adapter for `kind`, or `None` for a backend this
/// slice does not parse (all three installed backends have one).
pub fn adapter_for(kind: AgentKind) -> Option<Box<dyn EventAdapter + Send + Sync>> {
    match kind {
        AgentKind::Hermes => Some(Box::new(HermesAdapter)),
        AgentKind::ClaudeCode => Some(Box::new(ClaudeAdapter)),
        AgentKind::Codex => Some(Box::new(CodexAdapter)),
    }
}

/// Returns the string field `key` of `obj` when it is a non-empty string.
fn non_empty(obj: &Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(String::from)
}

/// Returns the unsigned integer field `key` of `obj`.
fn uint_field(obj: &Value, key: &str) -> Option<u64> {
    obj.get(key).and_then(Value::as_u64)
}

/// Returns the object field `key` of `obj` when it is an object.
fn object_field<'a>(obj: &'a Value, key: &str) -> Option<&'a Value> {
    obj.get(key).filter(|value| value.is_object())
}

impl EventAdapter for HermesAdapter {
    fn parse_line(&self, line: &str) -> Vec<AgentEvent> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            return Vec::new();
        };
        let Some(kind) = obj.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };
        match kind {
            // The emitter writes `init` before credentials and agent
            // init; a failed start still yields it, with empty strings.
            "system" if obj.get("subtype").and_then(Value::as_str) == Some("init") => {
                vec![AgentEvent::Init {
                    model: non_empty(&obj, "model"),
                    session_id: non_empty(&obj, "session_id"),
                }]
            }
            // Only the emitter's None/"" sentinel is dropped; every other
            // delta is part of the answer, byte for byte.
            "text" => match non_empty(&obj, "text") {
                Some(text) => vec![AgentEvent::TextDelta(text)],
                None => Vec::new(),
            },
            "tool_use" => match non_empty(&obj, "name") {
                Some(name) => vec![AgentEvent::ToolUse {
                    name,
                    call_id: non_empty(&obj, "tool_call_id"),
                    input: object_field(&obj, "input").cloned(),
                }],
                None => Vec::new(),
            },
            "tool_result" => vec![AgentEvent::ToolResult {
                name: non_empty(&obj, "name"),
                call_id: non_empty(&obj, "tool_call_id"),
                output: obj.get("output").and_then(Value::as_str).map(String::from),
                duration_ms: uint_field(&obj, "duration_ms"),
                is_error: obj
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }],
            "result" => vec![AgentEvent::Result(TurnResult {
                session_id: non_empty(&obj, "session_id"),
                exit_code: obj
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok()),
                text: obj.get("text").and_then(Value::as_str).map(String::from),
                tokens: object_field(&obj, "tokens").map(|tokens| TokenUsage {
                    input: uint_field(tokens, "input"),
                    output: uint_field(tokens, "output"),
                    total: uint_field(tokens, "total"),
                    cache_read: uint_field(tokens, "cache_read"),
                    cache_write: uint_field(tokens, "cache_write"),
                }),
                duration_ms: uint_field(&obj, "duration_ms"),
                error: non_empty(&obj, "error"),
                num_turns: None,
                replay_gap: obj
                    .get("replay_gap")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })],
            // Anything new in the protocol: skipped, never fatal.
            _ => Vec::new(),
        }
    }
}

impl EventAdapter for ClaudeAdapter {
    fn parse_line(&self, line: &str) -> Vec<AgentEvent> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            return Vec::new();
        };
        let Some(kind) = obj.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };
        match kind {
            "system" if obj.get("subtype").and_then(Value::as_str) == Some("init") => {
                vec![AgentEvent::Init {
                    model: non_empty(&obj, "model"),
                    session_id: non_empty(&obj, "session_id"),
                }]
            }
            "assistant" => content_blocks(&obj)
                .map(|blocks| blocks.iter().filter_map(assistant_block).collect())
                .unwrap_or_default(),
            "user" => content_blocks(&obj)
                .map(|blocks| blocks.iter().filter_map(user_block).collect())
                .unwrap_or_default(),
            "result" => vec![AgentEvent::Result(claude_result(&obj))],
            // `stream_event` (partial messages), `system/api_retry`, the
            // hook and plugin lifecycle lines, `log` and anything new:
            // skipped defensively.
            _ => Vec::new(),
        }
    }
}

/// Returns the `message.content` blocks of a Claude Code line.
fn content_blocks(obj: &Value) -> Option<&Vec<Value>> {
    obj.get("message")?.get("content")?.as_array()
}

/// Maps one `assistant` content block: text and tool calls, nothing else
/// (`thinking` blocks and new block types are skipped).
fn assistant_block(block: &Value) -> Option<AgentEvent> {
    match block.get("type").and_then(Value::as_str)? {
        "text" => non_empty(block, "text").map(AgentEvent::TextDelta),
        "tool_use" => Some(AgentEvent::ToolUse {
            name: non_empty(block, "name")?,
            call_id: non_empty(block, "id"),
            input: object_field(block, "input").cloned(),
        }),
        _ => None,
    }
}

/// Maps one `user` content block: the tool results going back in.
fn user_block(block: &Value) -> Option<AgentEvent> {
    if block.get("type").and_then(Value::as_str)? != "tool_result" {
        return None;
    }
    Some(AgentEvent::ToolResult {
        name: None,
        call_id: non_empty(block, "tool_use_id"),
        output: block.get("content").and_then(tool_result_output),
        duration_ms: None,
        is_error: block
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Returns the text of a Claude Code tool result: a plain string, or the
/// `text` parts of a block array joined in order.
fn tool_result_output(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let mut joined = String::new();
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = block.get("text").and_then(Value::as_str)
                {
                    joined.push_str(text);
                }
            }
            Some(joined)
        }
        _ => None,
    }
}

/// Maps Claude Code's terminal `result` record.
fn claude_result(obj: &Value) -> TurnResult {
    let is_error = obj
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let subtype = obj
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = obj.get("result").and_then(Value::as_str).map(String::from);
    let error = match non_empty(obj, "error") {
        // The CLI's own error string, when it writes one.
        Some(error) => Some(error),
        // An API error can end the run with `subtype: "success"` and
        // `is_error: true`; the answer text is then not an answer.
        None if is_error => Some(text.clone().filter(|text| !text.is_empty()).unwrap_or_else(
            || {
                if subtype.is_empty() {
                    "the run ended in error".to_string()
                } else {
                    subtype.to_string()
                }
            },
        )),
        // The error subtypes (`error_max_turns`,
        // `error_during_execution`, …) carry no answer text.
        None if !subtype.is_empty() && subtype != "success" && subtype != "completion" => {
            Some(subtype.to_string())
        }
        None => None,
    };
    let input = obj.pointer("/usage/input_tokens").and_then(Value::as_u64);
    let output = obj.pointer("/usage/output_tokens").and_then(Value::as_u64);
    TurnResult {
        session_id: non_empty(obj, "session_id"),
        exit_code: None,
        text,
        tokens: obj
            .get("usage")
            .filter(|usage| usage.is_object())
            .map(|usage| TokenUsage {
                input,
                output,
                total: match (input, output) {
                    (Some(input), Some(output)) => Some(input.saturating_add(output)),
                    _ => None,
                },
                cache_read: uint_field(usage, "cache_read_input_tokens"),
                cache_write: uint_field(usage, "cache_creation_input_tokens"),
            }),
        duration_ms: uint_field(obj, "duration_ms"),
        error,
        num_turns: uint_field(obj, "num_turns"),
        replay_gap: false,
    }
}

impl EventAdapter for CodexAdapter {
    fn parse_line(&self, line: &str) -> Vec<AgentEvent> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            return Vec::new();
        };
        let Some(kind) = obj.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };
        match kind {
            // The first line of the stream: the thread id is the
            // session's continuity key (later turns resume it). The
            // model is not reported on this line.
            "thread.started" => vec![AgentEvent::Init {
                model: None,
                session_id: non_empty(&obj, "thread_id"),
            }],
            // `turn.started`, the plan (`todo_list`) items and the
            // reasoning summaries have no normalized counterpart; they
            // are skipped (and counted by the runtime), never fatal.
            "turn.started" | "item.updated" => Vec::new(),
            "item.started" => codex_item_started(&obj),
            "item.completed" => codex_item_completed(&obj),
            // The terminal record on success: the token usage of the
            // thread so far (the CLI reports cumulative totals; on a
            // resumed turn they include earlier turns).
            "turn.completed" => vec![AgentEvent::Result(TurnResult {
                session_id: None,
                exit_code: None,
                text: None,
                tokens: object_field(&obj, "usage").map(codex_usage),
                duration_ms: None,
                error: None,
                num_turns: None,
                replay_gap: false,
            })],
            // The terminal record on failure.
            "turn.failed" => {
                let message = obj
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| "the turn failed".to_string());
                vec![AgentEvent::Result(TurnResult {
                    session_id: None,
                    exit_code: None,
                    text: None,
                    tokens: None,
                    duration_ms: None,
                    error: Some(message),
                    num_turns: None,
                    replay_gap: false,
                })]
            }
            // A stream-level error that does not end the turn (the
            // terminal record is still `turn.failed` or
            // `turn.completed`): it surfaces as a failed tool result.
            "error" => vec![AgentEvent::ToolResult {
                name: None,
                call_id: None,
                output: non_empty(&obj, "message"),
                duration_ms: None,
                is_error: true,
            }],
            // Anything new in the protocol: skipped, never fatal.
            _ => Vec::new(),
        }
    }
}

/// Maps one Codex `item.started` line: the tools that begin become tool
/// uses; everything else (the plan, an item without an id) is skipped.
fn codex_item_started(obj: &Value) -> Vec<AgentEvent> {
    let Some(item) = obj.get("item").filter(|item| item.is_object()) else {
        return Vec::new();
    };
    let Some(call_id) = non_empty(item, "id") else {
        return Vec::new();
    };
    match item.get("type").and_then(Value::as_str) {
        // The CLI reports the command as a plain string; the adapter
        // wraps it so the panel sees one uniform input shape.
        Some("command_execution") => non_empty(item, "command").map(|command| {
            vec![AgentEvent::ToolUse {
                name: "shell".to_string(),
                call_id: Some(call_id),
                input: Some(serde_json::json!({ "command": command })),
            }]
        }),
        Some("mcp_tool_call") => codex_tool_name(item).map(|name| {
            vec![AgentEvent::ToolUse {
                name,
                call_id: Some(call_id),
                input: item
                    .get("arguments")
                    .filter(|arguments| arguments.is_object())
                    .cloned(),
            }]
        }),
        Some("web_search") => Some(vec![AgentEvent::ToolUse {
            name: "web_search".to_string(),
            call_id: Some(call_id),
            input: non_empty(item, "query").map(|query| serde_json::json!({ "query": query })),
        }]),
        _ => None,
    }
    .into_iter()
    .flatten()
    .collect()
}

/// Maps one Codex `item.completed` line: the answer, the tool results
/// and the warnings; the reasoning summaries and the plan are skipped.
fn codex_item_completed(obj: &Value) -> Vec<AgentEvent> {
    let Some(item) = obj.get("item").filter(|item| item.is_object()) else {
        return Vec::new();
    };
    let status = item
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let event = match item.get("type").and_then(Value::as_str) {
        // The answer: whole message blocks; concatenating them
        // reproduces it.
        Some("agent_message") => non_empty(item, "text").map(AgentEvent::TextDelta),
        // A command finished: the exit code and the output land in the
        // result; a failed or declined command is an error.
        Some("command_execution") => Some(AgentEvent::ToolResult {
            name: Some("shell".to_string()),
            call_id: non_empty(item, "id"),
            output: item
                .get("aggregated_output")
                .and_then(Value::as_str)
                .map(String::from),
            duration_ms: None,
            is_error: status == "failed" || status == "declined",
        }),
        // A patch applied (or not): the changes serialize as the
        // output.
        Some("file_change") => Some(AgentEvent::ToolResult {
            name: Some("apply_patch".to_string()),
            call_id: non_empty(item, "id"),
            output: item
                .get("changes")
                .filter(|changes| changes.is_array())
                .and_then(|changes| serde_json::to_string(changes).ok()),
            duration_ms: None,
            is_error: status == "failed",
        }),
        // An MCP tool finished: the error message wins over the
        // result's text content.
        Some("mcp_tool_call") => Some(AgentEvent::ToolResult {
            name: codex_tool_name(item),
            call_id: non_empty(item, "id"),
            output: item
                .pointer("/error/message")
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty())
                .map(String::from)
                .or_else(|| item.pointer("/result/content").and_then(tool_result_output)),
            duration_ms: None,
            is_error: item.get("error").is_some_and(|error| !error.is_null()) || status == "failed",
        }),
        // A web search finished; the item carries no results payload.
        Some("web_search") => Some(AgentEvent::ToolResult {
            name: Some("web_search".to_string()),
            call_id: non_empty(item, "id"),
            output: None,
            duration_ms: None,
            is_error: false,
        }),
        // A non-fatal warning surfaced as an item.
        Some("error") => Some(AgentEvent::ToolResult {
            name: None,
            call_id: non_empty(item, "id"),
            output: non_empty(item, "message"),
            duration_ms: None,
            is_error: true,
        }),
        // Reasoning summaries, the plan and the collaboration tools
        // have no normalized counterpart in this slice.
        _ => None,
    };
    event.into_iter().collect()
}

/// Returns the `server.tool` name of a Codex MCP tool call item, or the
/// bare tool name when the item carries no server.
fn codex_tool_name(item: &Value) -> Option<String> {
    let tool = non_empty(item, "tool")?;
    Some(match non_empty(item, "server") {
        Some(server) => format!("{server}.{tool}"),
        None => tool,
    })
}

/// Maps one Codex `usage` record. Reasoning tokens are a subset of the
/// output tokens and cached input tokens a subset of the input tokens,
/// so the total is the two halves' sum (the CLI's own `total_tokens`).
fn codex_usage(usage: &Value) -> TokenUsage {
    let input = uint_field(usage, "input_tokens");
    let output = uint_field(usage, "output_tokens");
    TokenUsage {
        input,
        output,
        total: match (input, output) {
            (Some(input), Some(output)) => Some(input.saturating_add(output)),
            _ => None,
        },
        cache_read: uint_field(usage, "cached_input_tokens"),
        cache_write: uint_field(usage, "cache_write_input_tokens"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The Hermes sequence the CLI v1.0.8 emitter writes, verbatim in
    /// shape: init, text deltas, a tool pair, more text, result.
    const HERMES_SEQUENCE: &str = concat!(
        r#"{"type":"system","subtype":"init","model":"test-model","session_id":"ses-1","timestamp":1}"#,
        "\n",
        r#"{"type":"text","text":"Hello","timestamp":2}"#,
        "\n",
        r#"{"type":"tool_use","name":"read_file","tool_call_id":"c1","input":{"path":"notes.txt"},"timestamp":3}"#,
        "\n",
        r#"{"type":"tool_result","name":"read_file","tool_call_id":"c1","output":"file body","duration_ms":12,"is_error":false,"timestamp":4}"#,
        "\n",
        r#"{"type":"text","text":" world","timestamp":5}"#,
        "\n",
        r#"{"type":"result","session_id":"ses-1","exit_code":0,"text":"Hello world","tokens":{"input":10,"output":5,"total":15,"cache_read":2,"cache_write":1},"duration_ms":120,"timestamp":6}"#,
        "\n",
    );

    /// Parses the documented Hermes sequence and checks the normalized
    /// stream: init, the deltas concatenating to the answer byte for
    /// byte, the tool pair, and the terminal result.
    #[test]
    fn hermes_documented_sequence_parses() {
        let adapter = HermesAdapter;
        let events: Vec<AgentEvent> = HERMES_SEQUENCE
            .lines()
            .flat_map(|line| adapter.parse_line(line))
            .collect();
        assert_eq!(
            events,
            vec![
                AgentEvent::Init {
                    model: Some("test-model".to_string()),
                    session_id: Some("ses-1".to_string()),
                },
                AgentEvent::TextDelta("Hello".to_string()),
                AgentEvent::ToolUse {
                    name: "read_file".to_string(),
                    call_id: Some("c1".to_string()),
                    input: Some(json!({"path": "notes.txt"})),
                },
                AgentEvent::ToolResult {
                    name: Some("read_file".to_string()),
                    call_id: Some("c1".to_string()),
                    output: Some("file body".to_string()),
                    duration_ms: Some(12),
                    is_error: false,
                },
                AgentEvent::TextDelta(" world".to_string()),
                AgentEvent::Result(TurnResult {
                    session_id: Some("ses-1".to_string()),
                    exit_code: Some(0),
                    text: Some("Hello world".to_string()),
                    tokens: Some(TokenUsage {
                        input: Some(10),
                        output: Some(5),
                        total: Some(15),
                        cache_read: Some(2),
                        cache_write: Some(1),
                    }),
                    duration_ms: Some(120),
                    error: None,
                    num_turns: None,
                    replay_gap: false,
                }),
            ]
        );
        let answer: String = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(answer, "Hello world");
    }

    /// Checks the defensive drops: the emitter's None/"" text sentinel,
    /// lines that are not JSON, empty lines, JSON that is not an object,
    /// and `type`s this slice does not know.
    #[test]
    fn hermes_skips_what_it_cannot_use() {
        let adapter = HermesAdapter;
        for line in [
            "",
            "   ",
            "not json at all",
            r#"["an","array"]"#,
            r#"{"text":"no type field"}"#,
            r#"{"type":"text","text":""}"#,
            r#"{"type":"text"}"#,
            r#"{"type":"tool_use"}"#,
            r#"{"type":"system","subtype":"status","detail":"x"}"#,
            r#"{"type":"carrier_pigeon","coo":true}"#,
        ] {
            assert!(
                adapter.parse_line(line).is_empty(),
                "{line:?} must parse to nothing"
            );
        }
    }

    /// Checks a failed Hermes start: init with the empty strings the
    /// emitter writes before credentials, then a result carrying the
    /// error; and the replay-gap flag.
    #[test]
    fn hermes_failed_start_and_replay_gap() {
        let adapter = HermesAdapter;
        let init = adapter.parse_line(
            r#"{"type":"system","subtype":"init","model":"","session_id":"","timestamp":1}"#,
        );
        assert_eq!(
            init,
            vec![AgentEvent::Init {
                model: None,
                session_id: None,
            }]
        );
        let failed = adapter.parse_line(
            r#"{"type":"result","session_id":"ses-2","exit_code":1,"text":"","tokens":{"input":0,"output":0,"total":0,"cache_read":0,"cache_write":0},"duration_ms":5,"error":"Gateway connection failed","timestamp":6}"#,
        );
        assert_eq!(
            failed,
            vec![AgentEvent::Result(TurnResult {
                session_id: Some("ses-2".to_string()),
                exit_code: Some(1),
                text: Some(String::new()),
                tokens: Some(TokenUsage {
                    input: Some(0),
                    output: Some(0),
                    total: Some(0),
                    cache_read: Some(0),
                    cache_write: Some(0),
                }),
                duration_ms: Some(5),
                error: Some("Gateway connection failed".to_string()),
                num_turns: None,
                replay_gap: false,
            })]
        );
        let gapped = adapter.parse_line(
            r#"{"type":"result","session_id":"ses-3","exit_code":0,"text":"whole reply","tokens":{},"duration_ms":7,"replay_gap":true,"timestamp":8}"#,
        );
        match &gapped[0] {
            AgentEvent::Result(result) => {
                assert!(result.replay_gap);
                assert_eq!(result.text.as_deref(), Some("whole reply"));
            }
            other => panic!("expected a result, got {other:?}"),
        }
    }

    /// Parses the Claude Code shapes the headless docs describe: init,
    /// assistant text and tool-use blocks, a string tool result and an
    /// array one, and the terminal result with its usage.
    #[test]
    fn claude_documented_shapes_parse() {
        let adapter = ClaudeAdapter;
        assert_eq!(
            adapter.parse_line(
                r#"{"type":"system","subtype":"init","session_id":"cl-1","cwd":"/repo","model":"sonnet","permissionMode":"default","tools":["Bash","Read"]}"#
            ),
            vec![AgentEvent::Init {
                model: Some("sonnet".to_string()),
                session_id: Some("cl-1".to_string()),
            }]
        );
        assert_eq!(
            adapter.parse_line(
                r#"{"type":"assistant","session_id":"cl-1","message":{"id":"m1","role":"assistant","model":"sonnet","content":[{"type":"text","text":"Planning."},{"type":"thinking","thinking":"hmm"},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}"#
            ),
            vec![
                AgentEvent::TextDelta("Planning.".to_string()),
                AgentEvent::ToolUse {
                    name: "Bash".to_string(),
                    call_id: Some("toolu_1".to_string()),
                    input: Some(json!({"command": "ls"})),
                },
            ]
        );
        assert_eq!(
            adapter.parse_line(
                r#"{"type":"user","session_id":"cl-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"file1\nfile2\n"}]}}"#
            ),
            vec![AgentEvent::ToolResult {
                name: None,
                call_id: Some("toolu_1".to_string()),
                output: Some("file1\nfile2\n".to_string()),
                duration_ms: None,
                is_error: false,
            }]
        );
        assert_eq!(
            adapter.parse_line(
                r#"{"type":"user","session_id":"cl-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_2","content":[{"type":"text","text":"Task completed"}],"is_error":true}]}}"#
            ),
            vec![AgentEvent::ToolResult {
                name: None,
                call_id: Some("toolu_2".to_string()),
                output: Some("Task completed".to_string()),
                duration_ms: None,
                is_error: true,
            }]
        );
        assert_eq!(
            adapter.parse_line(
                r#"{"type":"result","subtype":"success","session_id":"cl-1","is_error":false,"duration_ms":1234,"num_turns":2,"result":"Done.","total_cost_usd":0.01,"usage":{"input_tokens":150,"output_tokens":70,"cache_read_input_tokens":20,"cache_creation_input_tokens":5}}"#
            ),
            vec![AgentEvent::Result(TurnResult {
                session_id: Some("cl-1".to_string()),
                exit_code: None,
                text: Some("Done.".to_string()),
                tokens: Some(TokenUsage {
                    input: Some(150),
                    output: Some(70),
                    total: Some(220),
                    cache_read: Some(20),
                    cache_write: Some(5),
                }),
                duration_ms: Some(1234),
                error: None,
                num_turns: Some(2),
                replay_gap: false,
            })]
        );
    }

    /// Checks Claude Code's error endings: the error subtypes carry no
    /// answer text, and an API error can keep `subtype: "success"` with
    /// `is_error: true`.
    #[test]
    fn claude_error_results_are_not_answers() {
        let adapter = ClaudeAdapter;
        let max_turns = adapter.parse_line(
            r#"{"type":"result","subtype":"error_max_turns","session_id":"cl-2","is_error":true,"duration_ms":9,"num_turns":10}"#,
        );
        match &max_turns[0] {
            AgentEvent::Result(result) => {
                assert_eq!(result.error.as_deref(), Some("error_max_turns"));
                assert_eq!(result.text, None);
            }
            other => panic!("expected a result, got {other:?}"),
        }
        let api_error = adapter.parse_line(
            r#"{"type":"result","subtype":"success","session_id":"cl-3","is_error":true,"duration_ms":3,"result":"rate limit reached"}"#,
        );
        match &api_error[0] {
            AgentEvent::Result(result) => {
                assert_eq!(result.error.as_deref(), Some("rate limit reached"));
            }
            other => panic!("expected a result, got {other:?}"),
        }
    }

    /// Checks the defensive skips on the Claude side: partial-message
    /// and lifecycle lines, unknown types, and non-JSON lines.
    #[test]
    fn claude_skips_what_it_cannot_use() {
        let adapter = ClaudeAdapter;
        for line in [
            "",
            "broken",
            r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"tok"}}}"#,
            r#"{"type":"system","subtype":"api_retry","attempt":1}"#,
            r#"{"type":"system","subtype":"hook_started","hook":"SessionStart"}"#,
            r#"{"type":"log","level":"info","message":"x"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"x"}]}}"#,
            r#"{"type":"assistant","message":{"content":[]}}"#,
            r#"{"type":"future_thing"}"#,
        ] {
            assert!(
                adapter.parse_line(line).is_empty(),
                "{line:?} must parse to nothing"
            );
        }
    }

    /// Checks the adapter selection: every backend has its adapter.
    #[test]
    fn adapters_exist_per_backend() {
        assert!(adapter_for(AgentKind::Hermes).is_some());
        assert!(adapter_for(AgentKind::ClaudeCode).is_some());
        assert!(adapter_for(AgentKind::Codex).is_some());
    }

    /// Parses the Codex `exec --json` sequence the CLI v0.149.0 emitter
    /// writes (shapes from `codex-rs/exec/src/exec_events.rs`, verified
    /// against a live run): the thread id, a command pair, an MCP pair,
    /// a file change, a web-search pair, the answer and the usage.
    #[test]
    fn codex_documented_sequence_parses() {
        let adapter = CodexAdapter;
        let lines = [
            r#"{"type":"thread.started","thread_id":"01a29c17-0783-7cb3-b4d2-dd64dc975f15"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.started","item":{"id":"item_0","type":"command_execution","command":"ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"ls","aggregated_output":"file1","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"mcp_tool_call","server":"docs","tool":"search","arguments":{"q":"x"},"result":null,"error":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"mcp_tool_call","server":"docs","tool":"search","arguments":{"q":"x"},"result":{"content":[{"type":"text","text":"hit"}]},"error":null,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"file_change","changes":[{"path":"src/main.rs","kind":"update"}],"status":"completed"}}"#,
            // The CLI's flattening emits the web-search item's own id
            // after the wrapper's, so the last `id` wins on the wire
            // (`ws_1`); started and completed share it, so the pair
            // still lines up.
            r#"{"type":"item.started","item":{"id":"item_3","type":"web_search","id":"ws_1","query":"rust 2024","action":{"type":"search"}}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"web_search","id":"ws_1","query":"rust 2024","action":{"type":"search"}}}"#,
            r#"{"type":"item.completed","item":{"id":"item_4","type":"agent_message","text":"Done."}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":2,"cache_write_input_tokens":1,"output_tokens":5,"reasoning_output_tokens":1}}"#,
        ];
        let events: Vec<AgentEvent> = lines
            .iter()
            .flat_map(|line| adapter.parse_line(line))
            .collect();
        assert_eq!(
            events,
            vec![
                AgentEvent::Init {
                    model: None,
                    session_id: Some("01a29c17-0783-7cb3-b4d2-dd64dc975f15".to_string()),
                },
                AgentEvent::ToolUse {
                    name: "shell".to_string(),
                    call_id: Some("item_0".to_string()),
                    input: Some(serde_json::json!({"command": "ls"})),
                },
                AgentEvent::ToolResult {
                    name: Some("shell".to_string()),
                    call_id: Some("item_0".to_string()),
                    output: Some("file1".to_string()),
                    duration_ms: None,
                    is_error: false,
                },
                AgentEvent::ToolUse {
                    name: "docs.search".to_string(),
                    call_id: Some("item_1".to_string()),
                    input: Some(serde_json::json!({"q": "x"})),
                },
                AgentEvent::ToolResult {
                    name: Some("docs.search".to_string()),
                    call_id: Some("item_1".to_string()),
                    output: Some("hit".to_string()),
                    duration_ms: None,
                    is_error: false,
                },
                AgentEvent::ToolResult {
                    name: Some("apply_patch".to_string()),
                    call_id: Some("item_2".to_string()),
                    output: Some(
                        serde_json::to_string(
                            &serde_json::json!([{"path": "src/main.rs", "kind": "update"}])
                        )
                        .expect("serializes")
                    ),
                    duration_ms: None,
                    is_error: false,
                },
                AgentEvent::ToolUse {
                    name: "web_search".to_string(),
                    call_id: Some("ws_1".to_string()),
                    input: Some(serde_json::json!({"query": "rust 2024"})),
                },
                AgentEvent::ToolResult {
                    name: Some("web_search".to_string()),
                    call_id: Some("ws_1".to_string()),
                    output: None,
                    duration_ms: None,
                    is_error: false,
                },
                AgentEvent::TextDelta("Done.".to_string()),
                AgentEvent::Result(TurnResult {
                    session_id: None,
                    exit_code: None,
                    text: None,
                    tokens: Some(TokenUsage {
                        input: Some(10),
                        output: Some(5),
                        total: Some(15),
                        cache_read: Some(2),
                        cache_write: Some(1),
                    }),
                    duration_ms: None,
                    error: None,
                    num_turns: None,
                    replay_gap: false,
                }),
            ]
        );
        let answer: String = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(answer, "Done.");
    }

    /// Checks the Codex failure shapes: the bare `error` line is a
    /// failed tool result that does not end the turn, `turn.failed` is
    /// the terminal record carrying the error, and a failed or declined
    /// command is an error result.
    #[test]
    fn codex_failed_turn_shapes() {
        let adapter = CodexAdapter;
        let error = adapter.parse_line(
            r#"{"type":"error","message":"Your access token could not be refreshed."}"#,
        );
        assert_eq!(
            error,
            vec![AgentEvent::ToolResult {
                name: None,
                call_id: None,
                output: Some("Your access token could not be refreshed.".to_string()),
                duration_ms: None,
                is_error: true,
            }]
        );
        let failed = adapter
            .parse_line(r#"{"type":"turn.failed","error":{"message":"stream disconnected"}}"#);
        match &failed[0] {
            AgentEvent::Result(result) => {
                assert_eq!(result.error.as_deref(), Some("stream disconnected"));
                assert_eq!(result.tokens, None);
            }
            other => panic!("expected a result, got {other:?}"),
        }
        // A `turn.failed` without the error object still reports a
        // failure.
        let bare = adapter.parse_line(r#"{"type":"turn.failed"}"#);
        match &bare[0] {
            AgentEvent::Result(result) => {
                assert_eq!(result.error.as_deref(), Some("the turn failed"));
            }
            other => panic!("expected a result, got {other:?}"),
        }
        let declined = adapter.parse_line(
            r#"{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"rm -rf /","aggregated_output":"","exit_code":null,"status":"declined"}}"#,
        );
        match &declined[0] {
            AgentEvent::ToolResult { is_error, .. } => assert!(is_error),
            other => panic!("expected a tool result, got {other:?}"),
        }
        // An MCP call carrying an error message is an error result.
        let mcp_error = adapter.parse_line(
            r#"{"type":"item.completed","item":{"id":"item_1","type":"mcp_tool_call","server":"docs","tool":"search","arguments":{},"result":null,"error":{"message":"server down"},"status":"failed"}}"#,
        );
        match &mcp_error[0] {
            AgentEvent::ToolResult {
                is_error, output, ..
            } => {
                assert!(is_error);
                assert_eq!(output.as_deref(), Some("server down"));
            }
            other => panic!("expected a tool result, got {other:?}"),
        }
    }

    /// Checks the Codex defensive drops: lifecycle and plan lines,
    /// reasoning summaries, lines that are not JSON, empty lines, JSON
    /// that is not an object, items without an id and `type`s this
    /// slice does not know.
    #[test]
    fn codex_skips_what_it_cannot_use() {
        let adapter = CodexAdapter;
        for line in [
            "",
            "   ",
            "not json at all",
            r#"["an","array"]"#,
            r#"{"message":"no type field"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.updated","item":{"id":"item_0","type":"todo_list","items":[{"text":"plan","completed":false}]}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"reasoning","text":"hmm"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"todo_list","items":[]}}"#,
            r#"{"type":"item.completed","item":{"id":"item_5","type":"agent_message","text":""}}"#,
            r#"{"type":"item.started"}"#,
            r#"{"type":"item.completed","item":"not an object"}"#,
            r#"{"type":"future_thing"}"#,
        ] {
            assert!(
                adapter.parse_line(line).is_empty(),
                "{line:?} must parse to nothing"
            );
        }
        // `thread.started` reports the session start even without an id
        // (there is then no id to record).
        assert_eq!(
            adapter.parse_line(r#"{"type":"thread.started"}"#),
            vec![AgentEvent::Init {
                model: None,
                session_id: None,
            }]
        );
        assert_eq!(
            adapter.parse_line(r#"{"type":"thread.started","thread_id":""}"#),
            vec![AgentEvent::Init {
                model: None,
                session_id: None,
            }]
        );
    }
}

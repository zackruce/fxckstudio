//! OpenAI-compatible HTTP API (`/v1/models`, `/v1/chat/completions`) for FxckStudio.
//!
//! Enables any OpenAI SDK, coding agent, or custom client to drive FxckStudio
//! cleanly over standard Chat Completions (with tool/function calling and SSE
//! streaming):
//! - `model: "fxckstudio-agent"` (or `"fxckstudio-agent/<provider>"`) runs
//!   FxckStudio's autonomous multi-turn tool-calling agent loop end-to-end.
//! - `model: "codex" | "claude" | "opencode" | "antigravity" | "openai" | "gemini" | "ollama"`
//!   (or `"<provider>/<model>"`) proxies directly to the chosen provider with
//!   full `tools` / `tool_calls` support.

use crate::agent::{run_autonomous_agent, AutonomousAgentRequest};
use crate::providers::{
    chat_complete, list_provider_statuses, load_api_config, resolve_effective_provider,
    ChatMessage, ChatRequest, ChatResponse, ToolSpec,
};
use crate::StudioState;
use bytes::Bytes;
use http::{Response, StatusCode};
use http_body_util::Full;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Deserialize)]
pub struct OpenAiChatCompletionReq {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub max_turns: Option<usize>,
}

fn unix_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn completion_id() -> String {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("chatcmpl-fxck-{ns:x}")
}

pub fn cors_preflight_response() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, Authorization, X-Requested-With",
        )
        .header("Access-Control-Max-Age", "86400")
        .body(Full::new(Bytes::new()))
        .unwrap()
}

fn openai_json_resp(status: StatusCode, body: &Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json; charset=utf-8")
        .header("Access-Control-Allow-Origin", "*")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

fn openai_error(
    status: StatusCode,
    err_type: &str,
    message: impl Into<String>,
) -> Response<Full<Bytes>> {
    openai_json_resp(
        status,
        &json!({
            "error": {
                "message": message.into(),
                "type": err_type,
                "param": null,
                "code": null,
            }
        }),
    )
}

/// Handle `GET /v1/models`.
pub fn handle_list_models(state: &StudioState) -> Response<Full<Bytes>> {
    let cfg = load_api_config(&state.root.root_dir);
    let statuses = list_provider_statuses(&cfg);
    let created = unix_ts();
    let mut data = vec![json!({
        "id": "fxckstudio-agent",
        "object": "model",
        "created": created,
        "owned_by": "fxckstudio",
        "ready": statuses.iter().any(|s| s.ready),
        "description": "Autonomous multi-turn FxckStudio video director agent with all Studio tools bound",
    })];
    for st in statuses {
        data.push(json!({
            "id": st.id,
            "object": "model",
            "created": created,
            "owned_by": "fxckstudio-provider",
            "display_name": st.display_name,
            "default_model": st.default_model,
            "ready": st.ready,
            "transport": st.active_transport,
        }));
        data.push(json!({
            "id": format!("fxckstudio-agent/{}", st.id),
            "object": "model",
            "created": created,
            "owned_by": "fxckstudio",
            "ready": st.ready,
            "transport": st.active_transport,
        }));
    }
    openai_json_resp(
        StatusCode::OK,
        &json!({
            "object": "list",
            "data": data,
        }),
    )
}

/// Build an OpenAI `chat.completion` JSON payload from a unified `ChatResponse`.
pub fn format_chat_completion_json(
    id: &str,
    created: u64,
    resp: &ChatResponse,
    extra_meta: Option<Value>,
) -> Value {
    let mut message = json!({
        "role": "assistant",
        "content": resp.content,
    });
    if !resp.tool_calls.is_empty() {
        message["tool_calls"] = json!(resp.tool_calls);
    }
    let usage = resp
        .usage
        .as_ref()
        .map(|u| {
            json!({
                "prompt_tokens": u.prompt_tokens,
                "completion_tokens": u.completion_tokens,
                "total_tokens": u.total_tokens,
            })
        })
        .unwrap_or_else(|| {
            json!({
                "prompt_tokens": 0,
                "completion_tokens": 0,
                "total_tokens": 0,
            })
        });
    let mut out = json!({
        "id": id,
        "object": "chat.completion",
        "created": created,
        "model": resp.model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": resp.finish_reason,
        }],
        "usage": usage,
    });
    if let Some(meta) = extra_meta {
        out["x_fxckstudio"] = meta;
    }
    out
}

/// Format a `ChatResponse` as an OpenAI-compatible Server-Sent Events stream.
pub fn format_chat_completion_sse(id: &str, created: u64, resp: &ChatResponse) -> String {
    let mut out = String::new();
    let role_chunk = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": resp.model,
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": "" },
            "finish_reason": null,
        }]
    });
    out.push_str(&format!("data: {role_chunk}\n\n"));

    if let Some(text) = &resp.content {
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(120) {
            let piece: String = chunk.iter().collect();
            let delta_chunk = json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": resp.model,
                "choices": [{
                    "index": 0,
                    "delta": { "content": piece },
                    "finish_reason": null,
                }]
            });
            out.push_str(&format!("data: {delta_chunk}\n\n"));
        }
    }

    if !resp.tool_calls.is_empty() {
        let tc_deltas: Vec<Value> = resp
            .tool_calls
            .iter()
            .enumerate()
            .map(|(idx, tc)| {
                json!({
                    "index": idx,
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.function.name,
                        "arguments": tc.function.arguments,
                    }
                })
            })
            .collect();
        let tc_chunk = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": resp.model,
            "choices": [{
                "index": 0,
                "delta": { "tool_calls": tc_deltas },
                "finish_reason": null,
            }]
        });
        out.push_str(&format!("data: {tc_chunk}\n\n"));
    }

    let end_chunk = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": resp.model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": resp.finish_reason,
        }]
    });
    out.push_str(&format!("data: {end_chunk}\n\n"));
    out.push_str("data: [DONE]\n\n");
    out
}

fn sse_response(payload: String) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream; charset=utf-8")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .header("Access-Control-Allow-Origin", "*")
        .body(Full::new(Bytes::from(payload)))
        .unwrap()
}

/// Handle `POST /v1/chat/completions`.
pub async fn handle_chat_completions(
    state: &StudioState,
    body_bytes: &[u8],
) -> Response<Full<Bytes>> {
    let req: OpenAiChatCompletionReq = match serde_json::from_slice(body_bytes) {
        Ok(r) => r,
        Err(e) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("Invalid JSON body: {e}"),
            )
        }
    };
    if req.messages.is_empty() {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "messages must be a non-empty array",
        );
    }

    let model_str = req.model.trim();
    let stream = req.stream.unwrap_or(false);
    let id = completion_id();
    let created = unix_ts();

    let is_agent_model = model_str.is_empty()
        || model_str.eq_ignore_ascii_case("fxckstudio-agent")
        || model_str.to_ascii_lowercase().starts_with("fxckstudio-agent/")
        || model_str.to_ascii_lowercase().starts_with("fxckstudio-agent:");

    if is_agent_model && req.tools.is_empty() {
        let sub_provider = model_str
            .split_once('/')
            .or_else(|| model_str.split_once(':'))
            .map(|(_, p)| p.trim().to_string())
            .filter(|s| !s.is_empty());

        let agent_req = AutonomousAgentRequest {
            prompt: String::new(),
            provider: sub_provider,
            model: None,
            max_turns: req.max_turns,
            system_prompt: None,
            history: req.messages,
        };
        return match run_autonomous_agent(state, agent_req).await {
            Ok(res) => {
                let chat_resp = ChatResponse {
                    provider: res.provider.clone(),
                    model: format!("fxckstudio-agent/{}", res.provider),
                    content: Some(res.final_message),
                    tool_calls: Vec::new(),
                    finish_reason: "stop".to_string(),
                    usage: res.usage,
                };
                if stream {
                    sse_response(format_chat_completion_sse(&id, created, &chat_resp))
                } else {
                    let meta = json!({
                        "provider": res.provider,
                        "upstream_model": res.model,
                        "turns": res.turns,
                        "tool_calls_executed": res.tool_trace.len(),
                        "tool_trace": res.tool_trace,
                        "active_project": res.active_project,
                    });
                    openai_json_resp(
                        StatusCode::OK,
                        &format_chat_completion_json(&id, created, &chat_resp, Some(meta)),
                    )
                }
            }
            Err(e) => openai_error(StatusCode::BAD_GATEWAY, "provider_error", e),
        };
    }

    let saved_cfg = load_api_config(&state.root.root_dir);
    let requested_spec = if model_str.is_empty() {
        None
    } else {
        Some(model_str)
    };
    let (kind, cfg) = match resolve_effective_provider(requested_spec, &saved_cfg) {
        Ok(v) => v,
        Err(e) => return openai_error(StatusCode::BAD_REQUEST, "configuration_error", e),
    };
    let chat_req = ChatRequest {
        messages: req.messages,
        tools: req.tools,
        model: if cfg.model.trim().is_empty() {
            None
        } else {
            Some(cfg.model.clone())
        },
        temperature: req.temperature,
        max_tokens: req.max_tokens,
    };
    match chat_complete(kind, &cfg, &chat_req).await {
        Ok(resp) => {
            if stream {
                sse_response(format_chat_completion_sse(&id, created, &resp))
            } else {
                let meta = json!({ "provider": resp.provider });
                openai_json_resp(
                    StatusCode::OK,
                    &format_chat_completion_json(&id, created, &resp, Some(meta)),
                )
            }
        }
        Err(e) => openai_error(StatusCode::BAD_GATEWAY, "provider_error", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{TokenUsage, ToolCall, ToolCallFunction};

    #[test]
    fn openai_json_and_sse_formatting() {
        let resp = ChatResponse {
            provider: "claude".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            content: Some("Your short is rendered and passed QA.".to_string()),
            tool_calls: vec![],
            finish_reason: "stop".to_string(),
            usage: Some(TokenUsage {
                prompt_tokens: 50,
                completion_tokens: 12,
                total_tokens: 62,
            }),
        };
        let j = format_chat_completion_json("chatcmpl-1", 1700000000, &resp, None);
        assert_eq!(j["object"], "chat.completion");
        assert_eq!(
            j["choices"][0]["message"]["content"],
            "Your short is rendered and passed QA."
        );
        assert_eq!(j["usage"]["total_tokens"], 62);

        let sse = format_chat_completion_sse("chatcmpl-1", 1700000000, &resp);
        assert!(sse.contains("chat.completion.chunk"));
        assert!(sse.contains("Your short is rendered and passed QA."));
        assert!(sse.ends_with("data: [DONE]\n\n"));
    }

    #[test]
    fn openai_sse_includes_tool_calls() {
        let resp = ChatResponse {
            provider: "codex".to_string(),
            model: "gpt-5.2-codex".to_string(),
            content: None,
            tool_calls: vec![ToolCall {
                id: "call_abc".to_string(),
                call_type: "function".to_string(),
                function: ToolCallFunction {
                    name: "studio_render".to_string(),
                    arguments: r#"{"workers":3}"#.to_string(),
                },
            }],
            finish_reason: "tool_calls".to_string(),
            usage: None,
        };
        let sse = format_chat_completion_sse("chatcmpl-2", 1700000000, &resp);
        assert!(sse.contains("studio_render"));
        assert!(sse.contains("tool_calls"));
        assert!(sse.ends_with("data: [DONE]\n\n"));
    }
}

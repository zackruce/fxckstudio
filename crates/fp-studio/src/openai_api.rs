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
    data.push(json!({
        "id": "fxckstudio-tts",
        "object": "model",
        "created": created,
        "owned_by": "fxckstudio",
        "ready": true,
        "description": "Local Qwen3-TTS (GPU) + Windows SAPI voice synthesis for /v1/audio/speech",
    }));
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

/// OpenAI Responses API (`POST /v1/responses`) request payload.
#[derive(Debug, Deserialize)]
pub struct OpenAiResponsesReq {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub input: Value,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub max_turns: Option<usize>,
}

/// OpenAI Audio Speech (`POST /v1/audio/speech`) request payload.
#[derive(Debug, Deserialize)]
pub struct OpenAiSpeechReq {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub response_format: Option<String>,
    #[serde(default)]
    pub speed: Option<f64>,
    #[serde(default)]
    pub instructions: Option<String>,
}

fn response_id() -> String {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("resp_fxck_{ns:x}")
}

/// Parse OpenAI Responses API `input` (string or array of message items) +
/// optional `instructions` into normalized `ChatMessage`s.
pub fn parse_responses_input(
    input: &Value,
    instructions: Option<&str>,
) -> Result<Vec<ChatMessage>, String> {
    let mut messages = Vec::new();
    if let Some(inst) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
        messages.push(ChatMessage::system(inst));
    }
    match input {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err("input must not be empty".to_string());
            }
            messages.push(ChatMessage::user(trimmed));
        }
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        messages.push(ChatMessage::user(trimmed));
                    }
                    continue;
                }
                if let Some(obj) = item.as_object() {
                    let role = obj
                        .get("role")
                        .and_then(|v| v.as_str())
                        .unwrap_or("user")
                        .to_string();
                    let content_text = match obj.get("content") {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Array(parts)) => parts
                            .iter()
                            .filter_map(|p| {
                                p.get("text")
                                    .and_then(|t| t.as_str())
                                    .or_else(|| p.as_str())
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => obj
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    };
                    if !content_text.trim().is_empty() {
                        messages.push(ChatMessage {
                            role,
                            content: Some(Value::String(content_text)),
                            name: None,
                            tool_call_id: obj
                                .get("call_id")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string()),
                            tool_calls: None,
                        });
                    }
                }
            }
        }
        _ => return Err("input must be a non-empty string or array of items".to_string()),
    }
    if messages.iter().all(|m| m.role == "system") {
        return Err("input must contain at least one non-empty message".to_string());
    }
    Ok(messages)
}

/// Format a unified `ChatResponse` as an OpenAI Responses API JSON object.
pub fn format_response_json(
    id: &str,
    created: u64,
    resp: &ChatResponse,
    extra_meta: Option<Value>,
) -> Value {
    let text = resp.content.clone().unwrap_or_default();
    let mut output = Vec::new();
    if !text.is_empty() || resp.tool_calls.is_empty() {
        output.push(json!({
            "id": format!("msg_{id}"),
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": text,
                "annotations": [],
            }],
        }));
    }
    for tc in &resp.tool_calls {
        output.push(json!({
            "id": format!("fc_{}", tc.id),
            "type": "function_call",
            "status": "completed",
            "call_id": tc.id,
            "name": tc.function.name,
            "arguments": tc.function.arguments,
        }));
    }
    let usage = resp
        .usage
        .as_ref()
        .map(|u| {
            json!({
                "input_tokens": u.prompt_tokens,
                "output_tokens": u.completion_tokens,
                "total_tokens": u.total_tokens,
            })
        })
        .unwrap_or_else(|| {
            json!({
                "input_tokens": 0,
                "output_tokens": 0,
                "total_tokens": 0,
            })
        });
    let mut out = json!({
        "id": id,
        "object": "response",
        "created_at": created,
        "status": "completed",
        "model": resp.model,
        "output": output,
        "output_text": text,
        "usage": usage,
    });
    if let Some(meta) = extra_meta {
        out["x_fxckstudio"] = meta;
    }
    out
}

/// Format a unified `ChatResponse` as OpenAI Responses API Server-Sent Events.
pub fn format_response_sse(
    id: &str,
    created: u64,
    resp: &ChatResponse,
    extra_meta: Option<Value>,
) -> String {
    let mut out = String::new();
    let created_evt = json!({
        "type": "response.created",
        "response": {
            "id": id,
            "object": "response",
            "created_at": created,
            "status": "in_progress",
            "model": resp.model,
        }
    });
    out.push_str(&format!("event: response.created\ndata: {created_evt}\n\n"));

    if let Some(text) = &resp.content {
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(120) {
            let piece: String = chunk.iter().collect();
            let delta_evt = json!({
                "type": "response.output_text.delta",
                "item_id": format!("msg_{id}"),
                "output_index": 0,
                "content_index": 0,
                "delta": piece,
            });
            out.push_str(&format!(
                "event: response.output_text.delta\ndata: {delta_evt}\n\n"
            ));
        }
    }

    let final_payload = format_response_json(id, created, resp, extra_meta);
    let completed_evt = json!({
        "type": "response.completed",
        "response": final_payload,
    });
    out.push_str(&format!(
        "event: response.completed\ndata: {completed_evt}\n\n"
    ));
    out
}

/// Handle `POST /v1/responses`.
pub async fn handle_responses(
    state: &StudioState,
    body_bytes: &[u8],
) -> Response<Full<Bytes>> {
    let req: OpenAiResponsesReq = match serde_json::from_slice(body_bytes) {
        Ok(r) => r,
        Err(e) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("Invalid JSON body: {e}"),
            )
        }
    };
    let messages = match parse_responses_input(&req.input, req.instructions.as_deref()) {
        Ok(m) => m,
        Err(e) => return openai_error(StatusCode::BAD_REQUEST, "invalid_request_error", e),
    };

    let model_str = req.model.trim();
    let stream = req.stream.unwrap_or(false);
    let id = response_id();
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
            history: messages,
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
                let meta = json!({
                    "provider": res.provider,
                    "upstream_model": res.model,
                    "turns": res.turns,
                    "tool_calls_executed": res.tool_trace.len(),
                    "tool_trace": res.tool_trace,
                    "active_project": res.active_project,
                });
                if stream {
                    sse_response(format_response_sse(&id, created, &chat_resp, Some(meta)))
                } else {
                    openai_json_resp(
                        StatusCode::OK,
                        &format_response_json(&id, created, &chat_resp, Some(meta)),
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
        messages,
        tools: req.tools,
        model: if cfg.model.trim().is_empty() {
            None
        } else {
            Some(cfg.model.clone())
        },
        temperature: req.temperature,
        max_tokens: req.max_output_tokens,
    };
    match chat_complete(kind, &cfg, &chat_req).await {
        Ok(resp) => {
            let meta = json!({ "provider": resp.provider });
            if stream {
                sse_response(format_response_sse(&id, created, &resp, Some(meta)))
            } else {
                openai_json_resp(
                    StatusCode::OK,
                    &format_response_json(&id, created, &resp, Some(meta)),
                )
            }
        }
        Err(e) => openai_error(StatusCode::BAD_GATEWAY, "provider_error", e),
    }
}

/// Map standard OpenAI TTS voice names to FxckStudio Qwen3-TTS speakers,
/// passing through native speaker or SAPI voice names unchanged.
pub fn map_openai_voice_to_speaker(voice: Option<&str>) -> Option<String> {
    let raw = voice?.trim();
    if raw.is_empty() {
        return None;
    }
    let mapped = match raw.to_ascii_lowercase().as_str() {
        "alloy" | "echo" | "onyx" | "ash" | "verse" => "Aiden",
        "nova" | "shimmer" | "coral" | "sage" => "Vivian",
        "fable" | "ballad" => "Ryan",
        _ => raw,
    };
    Some(mapped.to_string())
}

/// Convert an OpenAI TTS `speed` multiplier (`0.25..=4.0`, default `1.0`)
/// into Windows SAPI integer speech rate (`-5..=5`).
pub fn speed_to_sapi_rate(speed: Option<f64>) -> i32 {
    let s = speed.unwrap_or(1.0);
    if !s.is_finite() {
        return 0;
    }
    let clamped = s.clamp(0.25, 4.0);
    (((clamped - 1.0) * 5.0).round() as i32).clamp(-5, 5)
}

/// Handle `POST /v1/audio/speech` using FxckStudio's local Qwen3-TTS / SAPI engine.
pub async fn handle_audio_speech(
    state: &StudioState,
    body_bytes: &[u8],
) -> Response<Full<Bytes>> {
    let req: OpenAiSpeechReq = match serde_json::from_slice(body_bytes) {
        Ok(r) => r,
        Err(e) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("Invalid JSON body: {e}"),
            )
        }
    };
    let text = req.input.trim();
    if text.is_empty() {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "input must be a non-empty string",
        );
    }

    let backend = match req.model.trim().to_ascii_lowercase().as_str() {
        "sapi" | "windows-sapi" => "sapi",
        "qwen3" | "qwen3-tts" => "qwen3",
        _ => "auto",
    };
    let format = req
        .response_format
        .as_deref()
        .unwrap_or("wav")
        .trim()
        .to_ascii_lowercase();
    let content_type = match format.as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "pcm" => "audio/pcm",
        other => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("Unsupported response_format '{other}' (supported: wav, mp3, ogg, opus, flac, pcm)"),
            );
        }
    };

    let cache_dir = state.root.root_dir.join(".cache");
    let _ = std::fs::create_dir_all(&cache_dir);
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_wav = cache_dir.join(format!("v1-speech-{ns}.wav"));
    let temp_words = cache_dir.join(format!("v1-speech-{ns}.words.json"));
    let temp_srt = cache_dir.join("captions.srt");
    let had_cache_srt = temp_srt.exists();

    let speaker = map_openai_voice_to_speaker(req.voice.as_deref());
    let vreq = fp_render::voice::VoiceRequest {
        text: text.to_string(),
        voice_name: req.voice.clone(),
        rate: speed_to_sapi_rate(req.speed),
        out_wav: temp_wav.clone(),
        out_words_json: Some(temp_words.clone()),
        backend: backend.to_string(),
        speaker,
        language: "English".to_string(),
        instruct: req.instructions.clone(),
        studio_root: Some(state.root.root_dir.clone()),
    };

    let report = match fp_render::voice::generate_voice_dispatch(&vreq, Some(&state.tts)).await {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_wav);
            let _ = std::fs::remove_file(&temp_words);
            if !had_cache_srt {
                let _ = std::fs::remove_file(&temp_srt);
            }
            return openai_error(StatusCode::INTERNAL_SERVER_ERROR, "tts_error", e.to_string());
        }
    };

    let audio_bytes: Result<Vec<u8>, String> = if format == "wav" {
        std::fs::read(&temp_wav).map_err(|e| format!("failed to read synthesized WAV: {e}"))
    } else {
        let ext = if format == "opus" { "ogg" } else { format.as_str() };
        let temp_out = cache_dir.join(format!("v1-speech-{ns}.{ext}"));
        let local_ff = state.root.root_dir.join("bin").join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
        let ffmpeg = if local_ff.is_file() {
            local_ff
        } else {
            std::path::PathBuf::from("ffmpeg")
        };
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(&temp_wav);
        match format.as_str() {
            "mp3" => {
                cmd.args(["-codec:a", "libmp3lame", "-b:a", "192k"]);
            }
            "ogg" | "opus" => {
                cmd.args(["-codec:a", "libopus", "-b:a", "96k"]);
            }
            "flac" => {
                cmd.args(["-codec:a", "flac"]);
            }
            "pcm" => {
                cmd.args(["-f", "s16le", "-acodec", "pcm_s16le", "-ar", "24000", "-ac", "1"]);
            }
            _ => {}
        }
        cmd.arg(&temp_out);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let status = cmd.output().await;
        let res = match status {
            Ok(out) if out.status.success() => std::fs::read(&temp_out)
                .map_err(|e| format!("failed to read transcoded {format}: {e}")),
            Ok(out) => Err(format!(
                "ffmpeg transcode to {format} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(e) => Err(format!("ffmpeg launch failed: {e}")),
        };
        let _ = std::fs::remove_file(&temp_out);
        res
    };

    let _ = std::fs::remove_file(&temp_wav);
    let _ = std::fs::remove_file(&temp_words);
    if !had_cache_srt {
        let _ = std::fs::remove_file(&temp_srt);
    }

    match audio_bytes {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", content_type)
            .header("Access-Control-Allow-Origin", "*")
            .header("Cache-Control", "no-store")
            .header("X-FxckStudio-Backend", report.backend)
            .header("X-FxckStudio-Voice", report.voice_used)
            .header(
                "X-FxckStudio-Duration-S",
                format!("{:.3}", report.duration_s),
            )
            .body(Full::new(Bytes::from(bytes)))
            .unwrap(),
        Err(msg) => openai_error(StatusCode::INTERNAL_SERVER_ERROR, "tts_error", msg),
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

    #[test]
    fn responses_api_input_parsing_and_formatting() {
        let msgs = parse_responses_input(&json!("Make a short"), Some("Be concise")).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "system");
        assert_eq!(msgs[1].role, "user");
        assert_eq!(msgs[1].content.as_ref().and_then(|v| v.as_str()), Some("Make a short"));

        let structured = json!([
            {
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "Line one" },
                    { "type": "input_text", "text": "Line two" }
                ]
            }
        ]);
        let msgs2 = parse_responses_input(&structured, None).unwrap();
        assert_eq!(msgs2.len(), 1);
        assert_eq!(msgs2[0].content.as_ref().and_then(|v| v.as_str()), Some("Line one\nLine two"));
        assert!(parse_responses_input(&json!("   "), None).is_err());

        let resp = ChatResponse {
            provider: "opencode".to_string(),
            model: "fxckstudio-agent/opencode".to_string(),
            content: Some("Rendered successfully.".to_string()),
            tool_calls: vec![],
            finish_reason: "stop".to_string(),
            usage: Some(TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 25,
                total_tokens: 125,
            }),
        };
        let j = format_response_json("resp_1", 1700000000, &resp, None);
        assert_eq!(j["object"], "response");
        assert_eq!(j["status"], "completed");
        assert_eq!(j["output_text"], "Rendered successfully.");
        assert_eq!(j["usage"]["input_tokens"], 100);
        assert_eq!(j["usage"]["output_tokens"], 25);

        let sse = format_response_sse("resp_1", 1700000000, &resp, None);
        assert!(sse.contains("event: response.created"));
        assert!(sse.contains("event: response.output_text.delta"));
        assert!(sse.contains("event: response.completed"));
    }

    #[test]
    fn openai_speech_voice_and_speed_mapping() {
        assert_eq!(map_openai_voice_to_speaker(Some("alloy")).as_deref(), Some("Aiden"));
        assert_eq!(map_openai_voice_to_speaker(Some("nova")).as_deref(), Some("Vivian"));
        assert_eq!(map_openai_voice_to_speaker(Some("fable")).as_deref(), Some("Ryan"));
        assert_eq!(map_openai_voice_to_speaker(Some("Ono_Anna")).as_deref(), Some("Ono_Anna"));
        assert_eq!(map_openai_voice_to_speaker(Some("  ")), None);

        assert_eq!(speed_to_sapi_rate(None), 0);
        assert_eq!(speed_to_sapi_rate(Some(1.0)), 0);
        assert_eq!(speed_to_sapi_rate(Some(2.0)), 5);
        assert_eq!(speed_to_sapi_rate(Some(0.25)), -4);
        assert_eq!(speed_to_sapi_rate(Some(f64::NAN)), 0);
    }
}

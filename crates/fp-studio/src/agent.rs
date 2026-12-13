//! Autonomous multi-turn agentic orchestrator & end-to-end production pipeline.
//!
//! Eliminates the need for users or MCP clients to manually re-call the agent
//! turn after turn:
//! - `run_autonomous_agent`: Runs a full multi-turn LLM + MCP tool-calling loop
//!   (up to `max_turns`), executing every tool call directly against `StudioState`
//!   via `dispatch_mcp` and broadcasting live WebSocket progress.
//! - `produce_short_end_to_end`: Single-call end-to-end production pipeline
//!   (script -> project scaffold -> scene copy patch -> voice -> audio mix with
//!   `@sfx/` -> optional render -> optional QA) usable from both HTTP and MCP.
//! - `fix_annotations_end_to_end`: Reads open Circle-to-Edit annotations on the
//!   active project and runs the autonomous agent to apply and verify every fix
//!   in a single call.

use crate::providers::{
    chat_complete, load_api_config, resolve_effective_provider, ChatMessage, ChatRequest,
    TokenUsage, ToolFunctionSpec, ToolSpec,
};
use crate::StudioState;
use fp_core::{
    ceil_1dp, clean_path_string, read_annotations, read_memory_rules, resolve_library_ref,
    set_audio_file, set_project_duration, slugify,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentToolTrace {
    pub turn: usize,
    pub tool_name: String,
    pub arguments: Value,
    pub ok: bool,
    pub result_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomousAgentRequest {
    pub prompt: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub max_turns: Option<usize>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Optional conversation history prior to the latest user prompt.
    #[serde(default)]
    pub history: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomousAgentResult {
    pub ok: bool,
    pub provider: String,
    pub model: String,
    pub final_message: String,
    pub turns: usize,
    pub tool_trace: Vec<AgentToolTrace>,
    pub active_project: String,
    pub usage: Option<TokenUsage>,
}

/// Convert the live MCP `tools/list` catalog into OpenAI-format `ToolSpec`s,
/// excluding recursive agent-runner tools so the loop cannot nest infinitely.
pub async fn mcp_tools_as_openai_specs(state: &StudioState) -> Vec<ToolSpec> {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    });
    let Some(resp) = state.dispatch_mcp(req).await else {
        return Vec::new();
    };
    let Some(arr) = resp.pointer("/result/tools").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut specs = Vec::with_capacity(arr.len());
    for t in arr {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty() || name == "studio_run_agent" || name == "studio_fix_annotations" {
            continue;
        }
        let description = t
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let parameters = t
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type":"object","properties":{}}));
        specs.push(ToolSpec {
            tool_type: "function".to_string(),
            function: ToolFunctionSpec {
                name: name.to_string(),
                description,
                parameters,
            },
        });
    }
    specs
}

/// Execute a single MCP tool call through `StudioState::dispatch_mcp` and
/// return `(ok, compact_json_text)` suitable for feeding back to an LLM.
pub async fn invoke_mcp_tool(state: &StudioState, name: &str, args: Value) -> (bool, String) {
    let rpc = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": args,
        }
    });
    let Some(resp) = state.dispatch_mcp(rpc).await else {
        return (
            false,
            json!({"error": "MCP dispatcher not registered"}).to_string(),
        );
    };
    if let Some(err) = resp.get("error") {
        return (false, err.to_string());
    }
    let result = resp.get("result").cloned().unwrap_or(Value::Null);
    let is_error = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Strip huge base64 PNG image blobs before feeding back into text context,
    // preserving a structured note that the frame was captured.
    let mut text_parts = Vec::new();
    if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
        for block in content {
            match block.get("type").and_then(|v| v.as_str()) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                        text_parts.push(t.to_string());
                    }
                }
                Some("image") => {
                    let mime = block
                        .get("mimeType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("image/png");
                    let bytes = block
                        .get("data")
                        .and_then(|v| v.as_str())
                        .map(|s| s.len())
                        .unwrap_or(0);
                    text_parts.push(format!("[captured {mime} frame, {bytes} base64 chars]"));
                }
                _ => {}
            }
        }
    }
    let combined = if text_parts.is_empty() {
        result.to_string()
    } else {
        text_parts.join("\n")
    };
    // Cap individual tool output so context stays lean across turns.
    let capped = if combined.len() > 16_000 {
        format!(
            "{}\n...[truncated {} bytes]",
            &combined[..16_000],
            combined.len() - 16_000
        )
    } else {
        combined
    };
    (!is_error, capped)
}

fn build_agent_system_prompt(state_root: &Path, active_project: &Path, extra: Option<&str>) -> String {
    let rules = read_memory_rules(state_root).unwrap_or_default();
    let rules_block = if rules.is_empty() {
        "None recorded yet.".to_string()
    } else {
        rules
            .iter()
            .enumerate()
            .map(|(i, r)| format!("{}. {}", i + 1, r))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let proj_name = active_project
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("demo-short");
    let mut base = format!(
        "You are FxckStudio's autonomous video director agent.\n\
         Complete the user's request END-TO-END in one autonomous run using the available tools.\n\
         Do NOT stop halfway and ask the user to invoke you again unless an irreversible ambiguity blocks you.\n\
         Prefer `studio_produce_short` when creating a full new short from an idea so script, project, visuals, voice, mix, render, and QA execute reliably.\n\
         Use `preview_get_annotations`, `project_patch`, `preview_apply_edit`, and `preview_seek` when fixing circled notes.\n\
         Active project: {proj_name}\n\
         Persistent user memory rules:\n{rules_block}"
    );
    if let Some(ex) = extra.map(str::trim).filter(|s| !s.is_empty()) {
        base.push_str("\n\nAdditional instructions:\n");
        base.push_str(ex);
    }
    base
}

/// Run an autonomous multi-turn tool-calling agent loop against `StudioState`.
pub async fn run_autonomous_agent(
    state: &StudioState,
    req: AutonomousAgentRequest,
) -> Result<AutonomousAgentResult, String> {
    let saved_cfg = load_api_config(&state.root.root_dir);
    let (kind, mut cfg) = resolve_effective_provider(req.provider.as_deref(), &saved_cfg)?;
    if let Some(m) = req.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cfg.model = m.to_string();
    }
    let max_turns = req
        .max_turns
        .or(cfg.max_turns)
        .unwrap_or(12)
        .clamp(1, 24);

    let tools = mcp_tools_as_openai_specs(state).await;
    let active_dir = state.get_project_dir().await;
    let sys_prompt = build_agent_system_prompt(
        &state.root.root_dir,
        &active_dir,
        req.system_prompt.as_deref(),
    );

    let mut messages = Vec::new();
    let has_system = req.history.iter().any(|m| m.role == "system");
    if !has_system {
        messages.push(ChatMessage::system(sys_prompt));
    }
    messages.extend(req.history);
    if !req.prompt.trim().is_empty() {
        messages.push(ChatMessage::user(req.prompt.trim()));
    }

    state.broadcast_activity(&format!(
        "Autonomous agent ({}) started — up to {max_turns} turns",
        kind.as_str()
    ));

    let mut tool_trace = Vec::new();
    let mut total_usage = TokenUsage::default();
    let mut saw_usage = false;
    let mut final_model = if cfg.model.trim().is_empty() {
        kind.default_model().to_string()
    } else {
        cfg.model.clone()
    };

    for turn in 1..=max_turns {
        let chat_req = ChatRequest {
            messages: messages.clone(),
            tools: tools.clone(),
            model: if cfg.model.trim().is_empty() {
                None
            } else {
                Some(cfg.model.clone())
            },
            temperature: Some(0.3),
            max_tokens: Some(4096),
        };
        let resp = chat_complete(kind, &cfg, &chat_req).await?;
        final_model = resp.model.clone();
        if let Some(u) = &resp.usage {
            saw_usage = true;
            total_usage.prompt_tokens += u.prompt_tokens;
            total_usage.completion_tokens += u.completion_tokens;
            total_usage.total_tokens += u.total_tokens;
        }

        if resp.tool_calls.is_empty() {
            let final_text = resp.content.unwrap_or_default();
            let final_dir = state.get_project_dir().await;
            state.broadcast_activity(&format!(
                "Autonomous agent ({}) completed in {turn} turn(s), {} tool call(s)",
                kind.as_str(),
                tool_trace.len()
            ));
            return Ok(AutonomousAgentResult {
                ok: true,
                provider: kind.as_str().to_string(),
                model: final_model,
                final_message: final_text,
                turns: turn,
                tool_trace,
                active_project: clean_path_string(&final_dir),
                usage: if saw_usage { Some(total_usage) } else { None },
            });
        }

        messages.push(ChatMessage::assistant(
            resp.content.clone(),
            Some(resp.tool_calls.clone()),
        ));

        for tc in &resp.tool_calls {
            let parsed_args: Value =
                serde_json::from_str(&tc.function.arguments).unwrap_or_else(|_| json!({}));
            state.broadcast_activity(&format!(
                "Agent turn {turn}/{max_turns}: calling {}",
                tc.function.name
            ));
            let (ok, output) = invoke_mcp_tool(state, &tc.function.name, parsed_args.clone()).await;
            tool_trace.push(AgentToolTrace {
                turn,
                tool_name: tc.function.name.clone(),
                arguments: parsed_args,
                ok,
                result_preview: output.chars().take(240).collect(),
            });
            messages.push(ChatMessage::tool_result(
                tc.id.clone(),
                tc.function.name.clone(),
                output,
            ));
        }
    }

    let final_dir = state.get_project_dir().await;
    state.broadcast_activity(&format!(
        "Autonomous agent ({}) reached max_turns={max_turns}",
        kind.as_str()
    ));
    Ok(AutonomousAgentResult {
        ok: true,
        provider: kind.as_str().to_string(),
        model: final_model,
        final_message: format!(
            "Completed {max_turns} autonomous turns ({} tool calls executed).",
            tool_trace.len()
        ),
        turns: max_turns,
        tool_trace,
        active_project: clean_path_string(&final_dir),
        usage: if saw_usage { Some(total_usage) } else { None },
    })
}

/// Read open Circle-to-Edit annotations on the active project and run the
/// autonomous agent to address and verify every one in a single call.
pub async fn fix_annotations_end_to_end(
    state: &StudioState,
    provider: Option<String>,
    model: Option<String>,
    max_turns: Option<usize>,
) -> Result<Value, String> {
    let dir = state.get_project_dir().await;
    let all = read_annotations(&dir).unwrap_or_default();
    let open: Vec<_> = all.into_iter().filter(|a| !a.resolved).collect();
    if open.is_empty() {
        return Ok(json!({
            "ok": true,
            "open_annotations": 0,
            "message": "No open Circle-to-Edit annotations on the active project.",
            "project": clean_path_string(&dir),
        }));
    }
    let summary = open
        .iter()
        .map(|a| {
            format!(
                "- id={} @ {:.2}s (x={:.2}, y={:.2}, r={:.2}, layer={}): {}",
                a.id,
                a.time_s,
                a.x_norm,
                a.y_norm,
                a.radius_norm,
                a.layer_hint.as_deref().unwrap_or("none"),
                a.note
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "Fix all {} open Circle-to-Edit annotation(s) on the active project:\n{}\n\n\
         For each annotation: inspect the relevant project file (`project_read`) or layer (`preview_get_edits`), \
         apply the requested fix with `project_patch` or `preview_apply_edit`, verify the timestamp with `preview_seek`, \
         and summarize every change made.",
        open.len(),
        summary
    );
    let res = run_autonomous_agent(
        state,
        AutonomousAgentRequest {
            prompt,
            provider,
            model,
            max_turns: Some(max_turns.unwrap_or(10)),
            system_prompt: None,
            history: Vec::new(),
        },
    )
    .await?;
    Ok(json!({
        "ok": res.ok,
        "open_annotations": open.len(),
        "provider": res.provider,
        "model": res.model,
        "turns": res.turns,
        "tool_trace": res.tool_trace,
        "final_message": res.final_message,
        "project": res.active_project,
    }))
}

// ============================================================================
// Single-Call End-to-End Short Production Pipeline
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
pub struct ProduceShortRequest {
    pub idea: String,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub style_id: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub aspect: Option<String>,
    #[serde(default)]
    pub voice_backend: Option<String>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub instruct: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub render: Option<bool>,
    #[serde(default)]
    pub run_qa: Option<bool>,
    #[serde(default)]
    pub capture_format: Option<String>,
    #[serde(default)]
    pub workers: Option<usize>,
}

/// Update `style.json` / `data/script.txt` in a newly created project so
/// generated styles reflect the actual headline & narration beats.
fn apply_script_to_project_visuals(project_dir: &Path, idea: &str, script_text: &str) {
    let _ = std::fs::create_dir_all(project_dir.join("data"));
    let _ = std::fs::write(project_dir.join("data").join("script.txt"), script_text);

    let sentences: Vec<String> = script_text
        .split(['.', '!', '?'])
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 4)
        .collect();
    let hook = sentences
        .first()
        .cloned()
        .unwrap_or_else(|| idea.trim().to_string());

    let style_json_path = project_dir.join("style.json");
    if style_json_path.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&style_json_path) {
            if let Ok(mut doc) = serde_json::from_str::<Value>(&raw) {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "title".to_string(),
                        json!(hook.chars().take(64).collect::<String>()),
                    );
                    obj.insert(
                        "kicker".to_string(),
                        json!(idea.chars().take(48).collect::<String>()),
                    );
                    if !sentences.is_empty() {
                        let slides: Vec<Value> = sentences
                            .iter()
                            .take(6)
                            .enumerate()
                            .map(|(i, s)| {
                                json!({
                                    "index": i + 1,
                                    "headline": s.chars().take(72).collect::<String>(),
                                    "body": s,
                                })
                            })
                            .collect();
                        obj.insert("beats".to_string(), json!(slides));
                    }
                    let _ = std::fs::write(
                        &style_json_path,
                        serde_json::to_string_pretty(&doc).unwrap_or(raw),
                    );
                }
            }
        }
    }
}

/// Produce a complete Short in a single call (zero manual multi-turn ping-pong):
/// Script -> Project scaffold -> Visuals patch -> Voice (Qwen3/SAPI) ->
/// Audio mix (-15 LUFS + `@sfx/` hits) -> Optional Render -> Optional QA.
pub async fn produce_short_end_to_end(
    state: &StudioState,
    req: ProduceShortRequest,
) -> Result<Value, String> {
    let idea = req.idea.trim();
    if idea.is_empty() {
        return Err("idea cannot be empty".to_string());
    }
    let mut steps: Vec<String> = Vec::new();
    let mut provider_used = "local".to_string();

    // 1. Resolve or generate narration script.
    let script_text = if let Some(s) = req
        .script
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        steps.push("using supplied script".to_string());
        s.to_string()
    } else {
        let saved_cfg = load_api_config(&state.root.root_dir);
        let eff = resolve_effective_provider(req.provider.as_deref(), &saved_cfg);
        match eff {
            Ok((kind, mut cfg)) => {
                if let Some(m) = req.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    cfg.model = m.to_string();
                }
                provider_used = kind.as_str().to_string();
                state.broadcast_activity(&format!(
                    "Produce Short: writing script via {}",
                    kind.as_str()
                ));
                let chat_req = ChatRequest {
                    messages: vec![
                        ChatMessage::system(
                            "You are the FxckStudio script writer. Write ONLY a punchy 25-40 second spoken narration script (55-85 words) for a vertical YouTube Short. Strong hook in sentence 1, 3 crisp beats, clean payoff. Plain spoken prose only — no markdown, no labels, no timestamps.",
                        ),
                        ChatMessage::user(format!("Video idea:\n{idea}")),
                    ],
                    tools: Vec::new(),
                    model: if cfg.model.trim().is_empty() {
                        None
                    } else {
                        Some(cfg.model.clone())
                    },
                    temperature: Some(0.7),
                    max_tokens: Some(600),
                };
                match chat_complete(kind, &cfg, &chat_req).await {
                    Ok(resp) => {
                        let txt = resp
                            .content
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| idea.to_string());
                        steps.push(format!("script written via {}", kind.as_str()));
                        txt
                    }
                    Err(e) => {
                        steps.push(format!(
                            "provider script fallback ({e}); using idea directly"
                        ));
                        idea.to_string()
                    }
                }
            }
            Err(_) => {
                steps.push("no LLM configured; using idea text directly as narration".to_string());
                idea.to_string()
            }
        }
    };

    // 2. Scaffold or open project.
    let aspect = req.aspect.as_deref().unwrap_or("9:16").to_ascii_lowercase();
    let chosen_style = if let Some(s) = req
        .style_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        s.to_string()
    } else if aspect.contains("carousel") || aspect.contains("4:5") {
        state
            .root
            .list_styles()
            .ok()
            .and_then(|styles| {
                styles
                    .iter()
                    .find(|s| s.style_category() == "carousel")
                    .map(|s| s.id.clone())
            })
            .unwrap_or_else(|| "kinetic-short".to_string())
    } else {
        "kinetic-short".to_string()
    };

    let dir: PathBuf = if let Some(name) = req
        .project_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match state.root.resolve_project(name) {
            Ok(existing) => {
                steps.push(format!("reusing project '{name}'"));
                existing
            }
            Err(_) => {
                let meta = state
                    .root
                    .create_project(name, &chosen_style)
                    .map_err(|e| e.to_string())?;
                steps.push(format!("created project '{name}' ({chosen_style})"));
                PathBuf::from(meta.path)
            }
        }
    } else {
        let mut base: String = slugify(idea)
            .chars()
            .take(40)
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        if base.is_empty() {
            base = "short".to_string();
        }
        let mut candidate = base.clone();
        let mut n = 2u32;
        while state.root.resolve_project(&candidate).is_ok() {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        let meta = state
            .root
            .create_project(&candidate, &chosen_style)
            .map_err(|e| e.to_string())?;
        steps.push(format!("created project '{candidate}' ({chosen_style})"));
        PathBuf::from(meta.path)
    };

    state.set_project_dir(dir.clone()).await;
    apply_script_to_project_visuals(&dir, idea, &script_text);
    steps.push("synced script & beat copy to project".to_string());

    // 3. Voice generation (Qwen3-TTS or Windows SAPI fallback).
    let backend = req
        .voice_backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_string();
    let speaker = req
        .speaker
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Aiden")
        .to_string();
    let _ = std::fs::create_dir_all(dir.join("audio"));
    state.broadcast_activity("Produce Short: synthesizing voiceover & word timings");
    let vreq = fp_render::voice::VoiceRequest {
        text: script_text.clone(),
        voice_name: Some(speaker.clone()),
        rate: 0,
        out_wav: dir.join("audio").join("voice.wav"),
        out_words_json: Some(dir.join("data").join("words.json")),
        backend,
        speaker: Some(speaker),
        language: "English".to_string(),
        instruct: req.instruct.clone(),
        studio_root: Some(state.root.root_dir.clone()),
    };
    let voice_report = fp_render::voice::generate_voice_dispatch(&vreq, Some(&state.tts))
        .await
        .map_err(|e| format!("voice generation failed: {e}"))?;
    let dur = ceil_1dp(voice_report.duration_s);
    let _ = set_project_duration(&dir, dur);
    steps.push(format!(
        "voice generated: {:.1}s, {} words ({})",
        voice_report.duration_s, voice_report.word_count, voice_report.voice_used
    ));

    // 4. Audio mix (-15 LUFS) with subtle starter `@sfx/whoosh.wav` intro hit if available.
    state.broadcast_activity("Produce Short: mixing audio at -15 LUFS");
    let mut sfx = Vec::new();
    if let Ok(whoosh) = resolve_library_ref(&state.root.root_dir, "@sfx/whoosh.wav") {
        if whoosh.is_file() {
            sfx.push(fp_render::audio::SfxInput {
                path: whoosh,
                at_s: 0.15,
                gain_db: -6.0,
            });
        }
    }
    let mix_path = dir.join("audio").join("mix.wav");
    let areq = fp_render::audio::AudioMixRequest {
        voice_file: Some(dir.join("audio").join("voice.wav")),
        music_file: None,
        sfx,
        music_gain_db: None,
        duck_music: true,
        target_lufs: -15.0,
        out_file: mix_path.clone(),
    };
    let mix_report = fp_render::audio::mix_audio(&areq)
        .await
        .map_err(|e| format!("audio mix failed: {e}"))?;
    let _ = set_audio_file(&dir, "audio/mix.wav");
    state.broadcast_audio_update("audio/mix.wav", mix_report.measured_lufs);
    state.broadcast_reload("data/words.json");
    steps.push("audio mixed to -15 LUFS".to_string());

    // 5. Optional render & QA gate.
    let mut render_json = Value::Null;
    let mut qa_json = Value::Null;
    if req.render.unwrap_or(false) {
        let meta = state
            .root
            .inspect_project_dir(&dir)
            .map_err(|e| e.to_string())?;
        let out_file = dir.join("out").join(format!("{}.mp4", meta.name));
        let url = format!(
            "http://127.0.0.1:{}/project/{}?fplive=1",
            state.port, meta.entry_html
        );
        let capture_format = req
            .capture_format
            .as_deref()
            .unwrap_or("jpeg")
            .to_string();
        let workers = req.workers.map(|w| w.clamp(1, 4)).or(Some(3));
        let (progress_tx, mut progress_rx) =
            tokio::sync::mpsc::unbounded_channel::<(u32, u32)>();
        {
            let fwd = state.clone();
            tokio::spawn(async move {
                while let Some((done, total)) = progress_rx.recv().await {
                    fwd.broadcast_render_progress(done, total);
                }
            });
        }
        state.broadcast_activity(&format!(
            "Produce Short: rendering {} ({}x{}, {capture_format}, workers={})",
            meta.name,
            meta.width,
            meta.height,
            fp_render::normalize_workers(workers)
        ));
        let report = state
            .cdp
            .render_video(
                &url,
                meta.width,
                meta.height,
                meta.fps,
                meta.duration_s,
                &out_file,
                Some("h264_nvenc"),
                Some(mix_path.as_path()),
                Some(&capture_format),
                workers,
                Some(progress_tx),
            )
            .await
            .map_err(|e| format!("render failed: {e}"))?;
        steps.push(format!(
            "rendered {} ({} ms)",
            report.output_path, report.elapsed_ms
        ));
        render_json = json!(report);

        if req.run_qa.unwrap_or(true) {
            state.broadcast_activity("Produce Short: running QA audit");
            let qa = fp_qa::audit_video(&out_file)
                .await
                .map_err(|e| format!("qa failed: {e}"))?;
            let qa_dir = dir.join("qa");
            let _ = std::fs::create_dir_all(&qa_dir);
            let _ = std::fs::write(
                qa_dir.join("report.json"),
                serde_json::to_string_pretty(&qa).unwrap_or_default(),
            );
            state.broadcast_qa_update(qa.passed, qa.integrated_lufs);
            steps.push(format!("QA {}", if qa.passed { "PASS" } else { "FAIL" }));
            qa_json = json!(qa);
        }
    }

    let proj_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project")
        .to_string();
    state.broadcast_activity(&format!("Produce Short complete: {proj_name}"));

    Ok(json!({
        "ok": true,
        "provider": provider_used,
        "project": clean_path_string(&dir),
        "project_name": proj_name,
        "style_id": chosen_style,
        "script": script_text,
        "voice": voice_report,
        "mix": mix_report,
        "render": render_json,
        "qa": qa_json,
        "steps": steps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_script_updates_style_json_and_script_txt() {
        let tmp = std::env::temp_dir().join(format!(
            "fxck-agent-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("style.json"),
            r##"{"title":"Old","kicker":"Old","palette":{"bg":"#000"}}"##,
        )
        .unwrap();

        apply_script_to_project_visuals(
            &tmp,
            "Why Rust beats GC pauses",
            "Stop losing frames to garbage collection! Rust manages memory at compile time. Zero pauses, maximum speed.",
        );

        let script = std::fs::read_to_string(tmp.join("data").join("script.txt")).unwrap();
        assert!(script.contains("Rust manages memory"));
        let style: Value =
            serde_json::from_str(&std::fs::read_to_string(tmp.join("style.json")).unwrap())
                .unwrap();
        assert_eq!(style["title"], "Stop losing frames to garbage collection");
        assert_eq!(style["beats"].as_array().unwrap().len(), 3);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

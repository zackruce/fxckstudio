//! Unified multi-provider LLM & CLI backend for FxckStudio.
//!
//! Supports:
//! - `codex` (OpenAI Codex / Chat Completions API + `codex` CLI fallback)
//! - `claude` / `anthropic` (Anthropic Messages API with full tool_use/tool_result + `claude` CLI fallback)
//! - `opencode` (OpenCode HTTP/OpenAI-compatible server or local `opencode run --format json` CLI)
//! - `antigravity` / `agy` (Antigravity HTTP/OpenAI-compatible gateway or local `agy -p --output-format json` CLI)
//! - `openai` / `openai-compatible` (standard OpenAI `/v1/chat/completions` with tools)
//! - `gemini` / `google` (Gemini `generateContent` with function calling)
//! - `ollama` (local Ollama `/api/chat` with tools)

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

/// Canonical provider identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    Codex,
    Claude,
    OpenCode,
    Antigravity,
    OpenAi,
    OpenAiCompatible,
    Gemini,
    Ollama,
}

impl ProviderKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "codex" | "openai-codex" => Some(Self::Codex),
            "claude" | "anthropic" => Some(Self::Claude),
            "opencode" | "open-code" => Some(Self::OpenCode),
            "antigravity" | "agy" => Some(Self::Antigravity),
            "openai" => Some(Self::OpenAi),
            "openai-compatible" | "openai_compatible" | "custom" => Some(Self::OpenAiCompatible),
            "gemini" | "google" => Some(Self::Gemini),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
            Self::Antigravity => "antigravity",
            Self::OpenAi => "openai",
            Self::OpenAiCompatible => "openai-compatible",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Codex => "Codex (OpenAI)",
            Self::Claude => "Claude (Anthropic)",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity (agy)",
            Self::OpenAi => "OpenAI",
            Self::OpenAiCompatible => "OpenAI-Compatible",
            Self::Gemini => "Google Gemini",
            Self::Ollama => "Local Ollama",
        }
    }

    pub fn default_model(&self) -> &'static str {
        match self {
            Self::Codex => "gpt-5.2-codex",
            Self::Claude => "claude-sonnet-4-5",
            Self::OpenCode => "opencode/default",
            Self::Antigravity => "antigravity/default",
            Self::OpenAi => "gpt-4o",
            Self::OpenAiCompatible => "gpt-4o-mini",
            Self::Gemini => "gemini-2.5-flash",
            Self::Ollama => "llama3.2",
        }
    }

    pub fn all() -> &'static [ProviderKind] {
        &[
            Self::Codex,
            Self::Claude,
            Self::OpenCode,
            Self::Antigravity,
            Self::OpenAi,
            Self::OpenAiCompatible,
            Self::Gemini,
            Self::Ollama,
        ]
    }
}

/// Pro Mode & Autonomous Agent provider settings, stored locally in
/// `<root>/.fxckstudio/api-config.json` (never bundled/committed;
/// keys are masked on `GET /api/settings/api`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    /// Execution preference for hybrid providers (`auto` | `api` | `cli`).
    #[serde(default)]
    pub transport: String,
    /// Optional max turns for autonomous multi-turn agent loops (default 12).
    #[serde(default)]
    pub max_turns: Option<usize>,
    #[serde(skip)]
    pub saved: bool,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            api_key: String::new(),
            model: String::new(),
            base_url: String::new(),
            transport: "auto".to_string(),
            max_turns: None,
            saved: false,
        }
    }
}

pub fn api_config_path(root_dir: &Path) -> PathBuf {
    root_dir.join(".fxckstudio").join("api-config.json")
}

pub fn load_api_config(root_dir: &Path) -> ApiConfig {
    let path = api_config_path(root_dir);
    match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<ApiConfig>(&raw) {
            Ok(mut cfg) => {
                cfg.saved = true;
                if cfg.transport.trim().is_empty() {
                    cfg.transport = "auto".to_string();
                }
                cfg
            }
            Err(_) => ApiConfig::default(),
        },
        Err(_) => ApiConfig::default(),
    }
}

pub fn save_api_config(root_dir: &Path, cfg: &ApiConfig) -> std::io::Result<()> {
    let path = api_config_path(root_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut to_write = cfg.clone();
    to_write.saved = false;
    std::fs::write(path, serde_json::to_string_pretty(&to_write)?)
}

pub fn masked_key(key: &str) -> String {
    let key = key.trim();
    if key.is_empty() {
        return String::new();
    }
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("••••{tail}")
}

/// Resolve an API key from config first, then provider-specific env vars.
pub fn resolve_api_key(kind: ProviderKind, cfg: &ApiConfig) -> Option<String> {
    let direct = cfg.api_key.trim();
    if !direct.is_empty() {
        return Some(direct.to_string());
    }
    let env_keys: &[&str] = match kind {
        ProviderKind::Codex => &["CODEX_API_KEY", "OPENAI_API_KEY"],
        ProviderKind::Claude => &["ANTHROPIC_API_KEY", "CLAUDE_API_KEY"],
        ProviderKind::OpenCode => &["OPENCODE_API_KEY", "OPENAI_API_KEY"],
        ProviderKind::Antigravity => &["ANTIGRAVITY_API_KEY", "AGY_API_KEY"],
        ProviderKind::OpenAi | ProviderKind::OpenAiCompatible => &["OPENAI_API_KEY"],
        ProviderKind::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        ProviderKind::Ollama => &[],
    };
    for name in env_keys {
        if let Ok(v) = std::env::var(name) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Locate a CLI binary on PATH (returns absolute path string if found).
pub fn find_cli_binary(candidates: &[&str]) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        vec![
            ".exe".to_string(),
            ".cmd".to_string(),
            ".bat".to_string(),
            "".to_string(),
        ]
    } else {
        vec!["".to_string()]
    };
    for dir in std::env::split_paths(&path_var) {
        for cand in candidates {
            for ext in &exts {
                let p = dir.join(format!("{cand}{ext}"));
                if p.is_file() {
                    return Some(fp_core::clean_path_string(&p));
                }
            }
        }
    }
    None
}

pub fn cli_candidates(kind: ProviderKind) -> &'static [&'static str] {
    match kind {
        ProviderKind::Codex => &["codex"],
        ProviderKind::Claude => &["claude"],
        ProviderKind::OpenCode => &["opencode"],
        ProviderKind::Antigravity => &["agy", "antigravity"],
        ProviderKind::Ollama => &["ollama"],
        ProviderKind::OpenAi | ProviderKind::OpenAiCompatible | ProviderKind::Gemini => &[],
    }
}

/// Runtime availability snapshot for one provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub id: String,
    pub display_name: String,
    pub default_model: String,
    pub ready: bool,
    pub has_api_key: bool,
    pub has_base_url: bool,
    pub cli_path: Option<String>,
    pub active_transport: String,
    pub supports_tools: bool,
}

pub fn provider_status(kind: ProviderKind, cfg: &ApiConfig) -> ProviderStatus {
    let is_selected = ProviderKind::parse(&cfg.provider) == Some(kind);
    let effective_cfg = if is_selected {
        cfg.clone()
    } else {
        ApiConfig::default()
    };
    let has_key = resolve_api_key(kind, &effective_cfg).is_some();
    let has_base_url = is_selected && !cfg.base_url.trim().is_empty();
    let cli_path = find_cli_binary(cli_candidates(kind));

    let (ready, active_transport) = match kind {
        ProviderKind::Ollama => (true, "http".to_string()),
        ProviderKind::OpenAiCompatible => (has_base_url, "api".to_string()),
        ProviderKind::OpenCode | ProviderKind::Antigravity => {
            if has_base_url {
                (true, "api".to_string())
            } else if cli_path.is_some() {
                (true, "cli".to_string())
            } else {
                (false, "unconfigured".to_string())
            }
        }
        ProviderKind::Codex | ProviderKind::Claude => {
            let pref = effective_cfg.transport.trim().to_ascii_lowercase();
            if pref == "cli" && cli_path.is_some() {
                (true, "cli".to_string())
            } else if has_key || has_base_url {
                (true, "api".to_string())
            } else if cli_path.is_some() {
                (true, "cli".to_string())
            } else {
                (false, "unconfigured".to_string())
            }
        }
        ProviderKind::OpenAi | ProviderKind::Gemini => {
            if has_key || has_base_url {
                (true, "api".to_string())
            } else {
                (false, "unconfigured".to_string())
            }
        }
    };

    ProviderStatus {
        id: kind.as_str().to_string(),
        display_name: kind.display_name().to_string(),
        default_model: kind.default_model().to_string(),
        ready,
        has_api_key: has_key,
        has_base_url,
        cli_path,
        active_transport,
        supports_tools: true,
    }
}

pub fn list_provider_statuses(cfg: &ApiConfig) -> Vec<ProviderStatus> {
    ProviderKind::all()
        .iter()
        .map(|k| provider_status(*k, cfg))
        .collect()
}

/// Whether a real provider call can be attempted with the saved `ApiConfig`
/// (or a detected local CLI for `codex`, `claude`, `opencode`, `antigravity`).
pub fn api_config_ready(cfg: &ApiConfig) -> bool {
    let Some(kind) = ProviderKind::parse(&cfg.provider) else {
        return false;
    };
    if !cfg.saved && matches!(kind, ProviderKind::Ollama) {
        return false;
    }
    let st = provider_status(kind, cfg);
    st.ready && (cfg.saved || st.cli_path.is_some() || st.has_api_key)
}

/// Pick the best available provider when none is explicitly requested.
pub fn resolve_effective_provider(
    requested: Option<&str>,
    cfg: &ApiConfig,
) -> Result<(ProviderKind, ApiConfig), String> {
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let (prov_part, model_part) = if let Some((p, m)) = req.split_once(':') {
            (p, Some(m))
        } else if let Some(kind) = ProviderKind::parse(req) {
            (kind.as_str(), None)
        } else if let Some((p, m)) = req.split_once('/') {
            if ProviderKind::parse(p).is_some() {
                (p, Some(m))
            } else {
                (req, None)
            }
        } else {
            (req, None)
        };

        if let Some(kind) = ProviderKind::parse(prov_part) {
            let mut effective = if ProviderKind::parse(&cfg.provider) == Some(kind) {
                cfg.clone()
            } else {
                ApiConfig {
                    provider: kind.as_str().to_string(),
                    ..ApiConfig::default()
                }
            };
            effective.provider = kind.as_str().to_string();
            if let Some(m) = model_part.filter(|s| !s.trim().is_empty()) {
                effective.model = m.trim().to_string();
            }
            return Ok((kind, effective));
        }
    }

    if let Some(kind) = ProviderKind::parse(&cfg.provider) {
        let st = provider_status(kind, cfg);
        if st.ready {
            return Ok((kind, cfg.clone()));
        }
    }

    for kind in [
        ProviderKind::Claude,
        ProviderKind::Codex,
        ProviderKind::Antigravity,
        ProviderKind::OpenCode,
        ProviderKind::OpenAi,
        ProviderKind::Gemini,
    ] {
        let st = provider_status(kind, cfg);
        if st.ready {
            let mut effective = cfg.clone();
            effective.provider = kind.as_str().to_string();
            return Ok((kind, effective));
        }
    }

    Err(
        "No LLM provider is configured or detected. Configure Codex, Claude, OpenCode, Antigravity, OpenAI, Gemini, or Ollama in Settings (/api/settings/api)."
            .to_string(),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "default_function_type")]
    pub call_type: String,
    pub function: ToolCallFunction,
}

fn default_function_type() -> String {
    "function".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(Value::String(text.into())),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(Value::String(text.into())),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant(text: Option<String>, tool_calls: Option<Vec<ToolCall>>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: text.map(Value::String),
            tool_calls: tool_calls.filter(|v| !v.is_empty()),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn tool_result(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(Value::String(output.into())),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
        }
    }

    pub fn content_text(&self) -> String {
        match &self.content {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => {
                let mut out = Vec::new();
                for p in parts {
                    if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                        out.push(t.to_string());
                    }
                }
                out.join("\n")
            }
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolFunctionSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_empty_schema")]
    pub parameters: Value,
}

fn default_empty_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    #[serde(rename = "type", default = "default_function_type")]
    pub tool_type: String,
    pub function: ToolFunctionSpec,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    pub model: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatResponse {
    pub provider: String,
    pub model: String,
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub usage: Option<TokenUsage>,
}

pub async fn curl_json_post(url: &str, headers: &[String], body: &str) -> Result<Value, String> {
    let trimmed_url = url.trim();
    if !(trimmed_url.starts_with("http://") || trimmed_url.starts_with("https://")) {
        return Err(format!(
            "unsupported provider URL scheme (only http:// and https:// are allowed): {trimmed_url}"
        ));
    }
    let mut cmd = tokio::process::Command::new("curl");
    cmd.args([
        "-sS",
        "-m",
        "120",
        "-X",
        "POST",
        "--data-binary",
        "@-",
    ]);
    for header in headers {
        cmd.arg("-H").arg(header);
    }
    cmd.arg("--").arg(trimmed_url);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run curl for provider request: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(body.as_bytes())
            .await
            .map_err(|e| format!("failed to write request body to curl stdin: {e}"))?;
        let _ = stdin.shutdown().await;
    }

    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("curl request failed: {e}"))?;

    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "provider returned an empty response".to_string()
        } else {
            format!(
                "provider request failed: {}",
                err.chars().take(300).collect::<String>()
            )
        });
    }
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "provider returned non-JSON ({e}): {}",
            text.chars().take(300).collect::<String>()
        )
    })
}

pub async fn chat_complete(
    kind: ProviderKind,
    cfg: &ApiConfig,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let m = cfg.model.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or_else(|| kind.default_model())
        .to_string();

    let transport = cfg.transport.trim().to_ascii_lowercase();
    let base_url = cfg.base_url.trim().trim_end_matches('/').to_string();
    let api_key = resolve_api_key(kind, cfg);

    match kind {
        ProviderKind::Codex => {
            if transport != "cli" && (api_key.is_some() || !base_url.is_empty()) {
                let endpoint = if base_url.is_empty() {
                    "https://api.openai.com/v1/chat/completions".to_string()
                } else if base_url.ends_with("/chat/completions") {
                    base_url
                } else {
                    format!("{base_url}/chat/completions")
                };
                call_openai_chat("codex", &endpoint, api_key.as_deref(), &model, req).await
            } else if let Some(bin) = find_cli_binary(cli_candidates(ProviderKind::Codex)) {
                call_codex_cli(&bin, &model, req).await
            } else {
                Err("Codex provider requires OPENAI_API_KEY/CODEX_API_KEY, a custom base_url, or the `codex` CLI on PATH.".to_string())
            }
        }
        ProviderKind::Claude => {
            if transport != "cli" && (api_key.is_some() || !base_url.is_empty()) {
                let endpoint = if base_url.is_empty() {
                    "https://api.anthropic.com/v1/messages".to_string()
                } else if base_url.ends_with("/messages") {
                    base_url
                } else {
                    format!("{base_url}/v1/messages")
                };
                call_anthropic_messages(&endpoint, api_key.as_deref().unwrap_or(""), &model, req)
                    .await
            } else if let Some(bin) = find_cli_binary(cli_candidates(ProviderKind::Claude)) {
                call_claude_cli(&bin, &model, req).await
            } else {
                Err("Claude provider requires ANTHROPIC_API_KEY or the `claude` CLI on PATH.".to_string())
            }
        }
        ProviderKind::OpenCode => {
            if transport != "cli" && !base_url.is_empty() {
                let endpoint = if base_url.ends_with("/chat/completions") {
                    base_url
                } else if base_url.ends_with("/v1") {
                    format!("{base_url}/chat/completions")
                } else {
                    format!("{base_url}/v1/chat/completions")
                };
                call_openai_chat("opencode", &endpoint, api_key.as_deref(), &model, req).await
            } else if let Some(bin) = find_cli_binary(cli_candidates(ProviderKind::OpenCode)) {
                call_opencode_cli(&bin, &model, req).await
            } else {
                Err("OpenCode provider requires `opencode` CLI on PATH or an OpenCode base_url.".to_string())
            }
        }
        ProviderKind::Antigravity => {
            if transport != "cli" && !base_url.is_empty() {
                let endpoint = if base_url.ends_with("/chat/completions") {
                    base_url
                } else if base_url.ends_with("/v1") {
                    format!("{base_url}/chat/completions")
                } else {
                    format!("{base_url}/v1/chat/completions")
                };
                call_openai_chat("antigravity", &endpoint, api_key.as_deref(), &model, req).await
            } else if let Some(bin) = find_cli_binary(cli_candidates(ProviderKind::Antigravity)) {
                call_antigravity_cli(&bin, &model, req).await
            } else {
                Err("Antigravity provider requires `agy` / `antigravity` CLI on PATH or a custom base_url.".to_string())
            }
        }
        ProviderKind::OpenAi | ProviderKind::OpenAiCompatible => {
            let endpoint = if base_url.is_empty() {
                "https://api.openai.com/v1/chat/completions".to_string()
            } else if base_url.ends_with("/chat/completions") {
                base_url
            } else if base_url.ends_with("/v1") {
                format!("{base_url}/chat/completions")
            } else {
                format!("{base_url}/v1/chat/completions")
            };
            call_openai_chat(kind.as_str(), &endpoint, api_key.as_deref(), &model, req).await
        }
        ProviderKind::Gemini => {
            let key = api_key.ok_or_else(|| "Gemini provider requires GEMINI_API_KEY.".to_string())?;
            call_gemini_chat(&key, &model, req).await
        }
        ProviderKind::Ollama => {
            let base = if base_url.is_empty() {
                "http://127.0.0.1:11434".to_string()
            } else {
                base_url
            };
            call_ollama_chat(&base, &model, req).await
        }
    }
}

pub async fn call_llm_text(
    cfg: &ApiConfig,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<String, String> {
    let (kind, eff_cfg) = resolve_effective_provider(None, cfg)?;
    let req = ChatRequest {
        messages: vec![
            ChatMessage::system(system_prompt),
            ChatMessage::user(user_prompt),
        ],
        tools: Vec::new(),
        model: None,
        temperature: Some(0.7),
        max_tokens: Some(1200),
    };
    let resp = chat_complete(kind, &eff_cfg, &req).await?;
    resp.content
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("provider '{}' returned empty text", resp.provider))
}

async fn call_openai_chat(
    provider_label: &str,
    endpoint: &str,
    api_key: Option<&str>,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let mut payload = json!({
        "model": model,
        "messages": req.messages,
    });
    if !req.tools.is_empty() {
        payload["tools"] = json!(req.tools);
        payload["tool_choice"] = json!("auto");
    }
    if let Some(temp) = req.temperature {
        payload["temperature"] = json!(temp);
    }
    if let Some(mt) = req.max_tokens {
        payload["max_tokens"] = json!(mt);
    }
    let mut headers = vec!["Content-Type: application/json".to_string()];
    if let Some(key) = api_key.filter(|k| !k.trim().is_empty()) {
        headers.push(format!("Authorization: Bearer {}", key.trim()));
    }
    let resp = curl_json_post(endpoint, &headers, &payload.to_string()).await?;
    parse_openai_response(provider_label, model, &resp)
}

pub fn parse_openai_response(
    provider_label: &str,
    fallback_model: &str,
    resp: &Value,
) -> Result<ChatResponse, String> {
    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| err.to_string());
        return Err(format!("{provider_label} API error: {msg}"));
    }
    let choice = resp.pointer("/choices/0").ok_or_else(|| {
        format!(
            "{provider_label} response missing choices[0]: {}",
            resp.to_string().chars().take(300).collect::<String>()
        )
    })?;
    let msg = choice.get("message").unwrap_or(&Value::Null);
    let content = msg
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());
    let mut tool_calls = Vec::new();
    if let Some(arr) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        for (idx, tc) in arr.iter().enumerate() {
            let id = tc
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("call_{idx}"));
            let name = tc
                .pointer("/function/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args = match tc.pointer("/function/arguments") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => "{}".to_string(),
            };
            if !name.is_empty() {
                tool_calls.push(ToolCall {
                    id,
                    call_type: "function".to_string(),
                    function: ToolCallFunction {
                        name,
                        arguments: args,
                    },
                });
            }
        }
    }
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|v| v.as_str())
        .unwrap_or(if tool_calls.is_empty() { "stop" } else { "tool_calls" })
        .to_string();
    let usage = resp.get("usage").map(|u| TokenUsage {
        prompt_tokens: u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        completion_tokens: u
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        total_tokens: u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
    });
    let model = resp
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_model)
        .to_string();
    Ok(ChatResponse {
        provider: provider_label.to_string(),
        model,
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

pub fn build_anthropic_payload(model: &str, req: &ChatRequest) -> Value {
    let mut system_parts = Vec::new();
    let mut messages = Vec::new();

    for m in &req.messages {
        match m.role.as_str() {
            "system" => {
                let t = m.content_text();
                if !t.trim().is_empty() {
                    system_parts.push(t);
                }
            }
            "assistant" => {
                let mut blocks = Vec::new();
                let t = m.content_text();
                if !t.trim().is_empty() {
                    blocks.push(json!({ "type": "text", "text": t }));
                }
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        let input: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.function.name,
                            "input": input,
                        }));
                    }
                }
                if !blocks.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            "tool" => {
                let id = m.tool_call_id.clone().unwrap_or_else(|| "call_0".to_string());
                messages.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": m.content_text(),
                    }]
                }));
            }
            _ => {
                messages.push(json!({
                    "role": "user",
                    "content": m.content_text(),
                }));
            }
        }
    }

    let mut body = json!({
        "model": model,
        "max_tokens": req.max_tokens.unwrap_or(4096),
        "messages": messages,
    });
    if !system_parts.is_empty() {
        body["system"] = json!(system_parts.join("\n\n"));
    }
    if let Some(temp) = req.temperature {
        body["temperature"] = json!(temp);
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.function.name,
                    "description": t.function.description,
                    "input_schema": t.function.parameters,
                })
            })
            .collect();
        body["tools"] = json!(tools);
    }
    body
}

pub fn parse_anthropic_response(
    fallback_model: &str,
    resp: &Value,
) -> Result<ChatResponse, String> {
    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| err.to_string());
        return Err(format!("claude API error: {msg}"));
    }
    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();
    if let Some(blocks) = resp.get("content").and_then(|v| v.as_array()) {
        for (idx, block) in blocks.iter().enumerate() {
            match block.get("type").and_then(|v| v.as_str()) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                        text_parts.push(t.to_string());
                    }
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("toolu_{idx}"));
                    let name = block
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    if !name.is_empty() {
                        tool_calls.push(ToolCall {
                            id,
                            call_type: "function".to_string(),
                            function: ToolCallFunction {
                                name,
                                arguments: input.to_string(),
                            },
                        });
                    }
                }
                _ => {}
            }
        }
    }
    let content = if text_parts.is_empty() {
        None
    } else {
        Some(text_parts.join("\n"))
    };
    let finish_reason = match resp.get("stop_reason").and_then(|v| v.as_str()) {
        Some("tool_use") => "tool_calls".to_string(),
        Some("max_tokens") => "length".to_string(),
        _ if !tool_calls.is_empty() => "tool_calls".to_string(),
        _ => "stop".to_string(),
    };
    let usage = resp.get("usage").map(|u| {
        let pt = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let ct = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        TokenUsage {
            prompt_tokens: pt,
            completion_tokens: ct,
            total_tokens: pt + ct,
        }
    });
    let model = resp
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_model)
        .to_string();
    Ok(ChatResponse {
        provider: "claude".to_string(),
        model,
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

async fn call_anthropic_messages(
    endpoint: &str,
    api_key: &str,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let body = build_anthropic_payload(model, req);
    let headers = vec![
        format!("x-api-key: {}", api_key.trim()),
        "anthropic-version: 2023-06-01".to_string(),
        "Content-Type: application/json".to_string(),
    ];
    let resp = curl_json_post(endpoint, &headers, &body.to_string()).await?;
    parse_anthropic_response(model, &resp)
}

async fn call_gemini_chat(
    api_key: &str,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={}",
        api_key.trim()
    );
    let mut system_parts = Vec::new();
    let mut contents = Vec::new();
    for m in &req.messages {
        match m.role.as_str() {
            "system" => {
                let t = m.content_text();
                if !t.trim().is_empty() {
                    system_parts.push(t);
                }
            }
            "assistant" => {
                let mut parts = Vec::new();
                let t = m.content_text();
                if !t.trim().is_empty() {
                    parts.push(json!({ "text": t }));
                }
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        let args: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        parts.push(json!({
                            "functionCall": { "name": tc.function.name, "args": args }
                        }));
                    }
                }
                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            "tool" => {
                let name = m.name.clone().unwrap_or_else(|| "tool".to_string());
                let response: Value = serde_json::from_str(&m.content_text())
                    .unwrap_or_else(|_| json!({ "result": m.content_text() }));
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "functionResponse": { "name": name, "response": response } }]
                }));
            }
            _ => {
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "text": m.content_text() }]
                }));
            }
        }
    }
    let mut body = json!({ "contents": contents });
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({
            "parts": [{ "text": system_parts.join("\n\n") }]
        });
    }
    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.function.name,
                    "description": t.function.description,
                    "parameters": t.function.parameters,
                })
            })
            .collect();
        body["tools"] = json!([{ "functionDeclarations": decls }]);
    }
    let headers = vec!["Content-Type: application/json".to_string()];
    let resp = curl_json_post(&url, &headers, &body.to_string()).await?;
    if let Some(err) = resp.get("error") {
        return Err(format!("gemini API error: {err}"));
    }
    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();
    if let Some(parts) = resp
        .pointer("/candidates/0/content/parts")
        .and_then(|v| v.as_array())
    {
        for (idx, p) in parts.iter().enumerate() {
            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                text_parts.push(t.to_string());
            }
            if let Some(fc) = p.get("functionCall") {
                let name = fc
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                if !name.is_empty() {
                    tool_calls.push(ToolCall {
                        id: format!("gemini_call_{idx}"),
                        call_type: "function".to_string(),
                        function: ToolCallFunction {
                            name,
                            arguments: args.to_string(),
                        },
                    });
                }
            }
        }
    }
    let finish_reason = if tool_calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    }
    .to_string();
    Ok(ChatResponse {
        provider: "gemini".to_string(),
        model: model.to_string(),
        content: if text_parts.is_empty() {
            None
        } else {
            Some(text_parts.join("\n"))
        },
        tool_calls,
        finish_reason,
        usage: None,
    })
}

async fn call_ollama_chat(
    base_url: &str,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let mut body = json!({
        "model": model,
        "messages": req.messages,
        "stream": false,
    });
    if !req.tools.is_empty() {
        body["tools"] = json!(req.tools);
    }
    let headers = vec!["Content-Type: application/json".to_string()];
    let resp =
        curl_json_post(&format!("{base_url}/api/chat"), &headers, &body.to_string()).await?;
    if let Some(err) = resp.get("error").and_then(|v| v.as_str()) {
        return Err(format!("ollama error: {err}"));
    }
    let msg = resp.get("message").unwrap_or(&Value::Null);
    let content = msg
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());
    let mut tool_calls = Vec::new();
    if let Some(arr) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        for (idx, tc) in arr.iter().enumerate() {
            let name = tc
                .pointer("/function/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args = match tc.pointer("/function/arguments") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => "{}".to_string(),
            };
            if !name.is_empty() {
                tool_calls.push(ToolCall {
                    id: format!("ollama_call_{idx}"),
                    call_type: "function".to_string(),
                    function: ToolCallFunction {
                        name,
                        arguments: args,
                    },
                });
            }
        }
    }
    let finish_reason = if tool_calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    }
    .to_string();
    Ok(ChatResponse {
        provider: "ollama".to_string(),
        model: model.to_string(),
        content,
        tool_calls,
        finish_reason,
        usage: None,
    })
}

pub fn flatten_messages_for_cli(req: &ChatRequest) -> String {
    let mut out = String::new();
    if !req.tools.is_empty() {
        out.push_str(
            "You have access to the following tools. If you want to invoke a tool, respond ONLY with a JSON object:\n\
             {\"tool_calls\":[{\"name\":\"<tool_name>\",\"arguments\":{...}}]}\n\
             Otherwise respond normally with your final answer.\n\nAvailable tools:\n",
        );
        for t in &req.tools {
            out.push_str(&format!(
                "- {}: {} (schema: {})\n",
                t.function.name, t.function.description, t.function.parameters
            ));
        }
        out.push('\n');
    }
    for m in &req.messages {
        let role = m.role.to_ascii_uppercase();
        let text = m.content_text();
        if !text.trim().is_empty() {
            out.push_str(&format!("[{role}]\n{text}\n\n"));
        }
        if let Some(tcs) = &m.tool_calls {
            for tc in tcs {
                out.push_str(&format!(
                    "[ASSISTANT TOOL_CALL {} id={}]\n{}\n\n",
                    tc.function.name, tc.id, tc.function.arguments
                ));
            }
        }
    }
    out.trim().to_string()
}

pub fn parse_cli_text_to_response(provider: &str, model: &str, raw_text: &str) -> ChatResponse {
    let trimmed = raw_text.trim();
    let candidate = if trimmed.starts_with("```") {
        trimmed
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim()
    } else {
        trimmed
    };
    if let Ok(val) = serde_json::from_str::<Value>(candidate) {
        if let Some(arr) = val.get("tool_calls").and_then(|v| v.as_array()) {
            let mut tool_calls = Vec::new();
            for (idx, tc) in arr.iter().enumerate() {
                let name = tc
                    .get("name")
                    .or_else(|| tc.pointer("/function/name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = tc
                    .get("arguments")
                    .or_else(|| tc.pointer("/function/arguments"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let args_str = match args {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                if !name.is_empty() {
                    tool_calls.push(ToolCall {
                        id: format!("{provider}_call_{idx}"),
                        call_type: "function".to_string(),
                        function: ToolCallFunction {
                            name,
                            arguments: args_str,
                        },
                    });
                }
            }
            if !tool_calls.is_empty() {
                return ChatResponse {
                    provider: provider.to_string(),
                    model: model.to_string(),
                    content: val
                        .get("content")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    tool_calls,
                    finish_reason: "tool_calls".to_string(),
                    usage: None,
                };
            }
        }
    }

    ChatResponse {
        provider: provider.to_string(),
        model: model.to_string(),
        content: Some(trimmed.to_string()),
        tool_calls: Vec::new(),
        finish_reason: "stop".to_string(),
        usage: None,
    }
}

pub fn extract_text_from_cli_json(stdout: &str) -> String {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        for ptr in [
            "/result",
            "/response",
            "/text",
            "/output",
            "/content",
            "/message/content",
            "/choices/0/message/content",
        ] {
            if let Some(s) = v.pointer(ptr).and_then(|x| x.as_str()) {
                if !s.trim().is_empty() {
                    return s.trim().to_string();
                }
            }
        }
    }
    let mut collected = Vec::new();
    for line in trimmed.lines() {
        let l = line.trim();
        if !l.starts_with('{') {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            for ptr in [
                "/part/text",
                "/text",
                "/delta/text",
                "/message/content",
                "/result",
                "/item/text",
            ] {
                if let Some(s) = v.pointer(ptr).and_then(|x| x.as_str()) {
                    if !s.is_empty() {
                        collected.push(s.to_string());
                        break;
                    }
                }
            }
        }
    }
    if !collected.is_empty() {
        return collected.join("");
    }
    trimmed.to_string()
}

async fn run_cli_with_stdin(
    bin: &str,
    args: &[String],
    stdin_payload: Option<&str>,
) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn CLI '{bin}': {e}"))?;
    let pid = child.id().unwrap_or(0);
    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload.as_bytes())
                .await
                .map_err(|e| format!("failed writing stdin to '{bin}': {e}"))?;
            let _ = stdin.shutdown().await;
        }
    }
    let out = match tokio::time::timeout(
        std::time::Duration::from_secs(180),
        child.wait_with_output(),
    )
    .await
    {
        Ok(res) => res.map_err(|e| format!("CLI '{bin}' execution failed: {e}"))?,
        Err(_) => {
            fp_render::kill_process_tree(pid);
            return Err(format!("CLI '{bin}' timed out after 180s"));
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() && stdout.trim().is_empty() {
        return Err(format!(
            "CLI '{bin}' exited with {}: {}",
            out.status,
            stderr.trim().chars().take(400).collect::<String>()
        ));
    }
    Ok(extract_text_from_cli_json(&stdout))
}

async fn call_codex_cli(bin: &str, model: &str, req: &ChatRequest) -> Result<ChatResponse, String> {
    let prompt = flatten_messages_for_cli(req);
    let mut args = vec!["exec".to_string(), "--json".to_string()];
    if !model.is_empty() && !model.contains("default") {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    args.push("-".to_string());
    let text = run_cli_with_stdin(bin, &args, Some(&prompt)).await?;
    Ok(parse_cli_text_to_response("codex", model, &text))
}

async fn call_claude_cli(
    bin: &str,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let prompt = flatten_messages_for_cli(req);
    let mut args = vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "json".to_string(),
    ];
    if !model.is_empty() && !model.contains("default") {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    let text = run_cli_with_stdin(bin, &args, Some(&prompt)).await?;
    Ok(parse_cli_text_to_response("claude", model, &text))
}

async fn call_opencode_cli(
    bin: &str,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let prompt = flatten_messages_for_cli(req);
    let mut args = vec![
        "run".to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--auto".to_string(),
        "--archived".to_string(),
    ];
    if !model.is_empty() && model != "opencode/default" {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    args.push(prompt);
    let text = run_cli_with_stdin(bin, &args, None).await?;
    Ok(parse_cli_text_to_response("opencode", model, &text))
}

async fn call_antigravity_cli(
    bin: &str,
    model: &str,
    req: &ChatRequest,
) -> Result<ChatResponse, String> {
    let prompt = flatten_messages_for_cli(req);
    let mut args = vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "json".to_string(),
        "--mode".to_string(),
        "auto".to_string(),
    ];
    if !model.is_empty() && model != "antigravity/default" {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    args.push(prompt);
    let text = run_cli_with_stdin(bin, &args, None).await?;
    Ok(parse_cli_text_to_response("antigravity", model, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_kind_parsing_aliases() {
        assert_eq!(ProviderKind::parse("codex"), Some(ProviderKind::Codex));
        assert_eq!(ProviderKind::parse("claude"), Some(ProviderKind::Claude));
        assert_eq!(ProviderKind::parse("anthropic"), Some(ProviderKind::Claude));
        assert_eq!(
            ProviderKind::parse("opencode"),
            Some(ProviderKind::OpenCode)
        );
        assert_eq!(
            ProviderKind::parse("antigravity"),
            Some(ProviderKind::Antigravity)
        );
        assert_eq!(ProviderKind::parse("agy"), Some(ProviderKind::Antigravity));
        assert_eq!(
            ProviderKind::parse("openai-compatible"),
            Some(ProviderKind::OpenAiCompatible)
        );
        assert_eq!(ProviderKind::parse("gemini"), Some(ProviderKind::Gemini));
        assert_eq!(ProviderKind::parse("ollama"), Some(ProviderKind::Ollama));
        assert_eq!(ProviderKind::parse("unknown"), None);
    }

    #[test]
    fn anthropic_payload_and_response_roundtrip_tools() {
        let req = ChatRequest {
            messages: vec![
                ChatMessage::system("You are a video director."),
                ChatMessage::user("Make a short about Rust."),
                ChatMessage::assistant(
                    None,
                    Some(vec![ToolCall {
                        id: "call_1".to_string(),
                        call_type: "function".to_string(),
                        function: ToolCallFunction {
                            name: "studio_list_styles".to_string(),
                            arguments: "{}".to_string(),
                        },
                    }]),
                ),
                ChatMessage::tool_result("call_1", "studio_list_styles", r#"{"styles":[]}"#),
            ],
            tools: vec![ToolSpec {
                tool_type: "function".to_string(),
                function: ToolFunctionSpec {
                    name: "studio_list_styles".to_string(),
                    description: "List styles".to_string(),
                    parameters: json!({"type":"object","properties":{}}),
                },
            }],
            model: Some("claude-sonnet-4-5".to_string()),
            temperature: Some(0.2),
            max_tokens: Some(1024),
        };
        let payload = build_anthropic_payload("claude-sonnet-4-5", &req);
        assert_eq!(payload["system"], "You are a video director.");
        assert_eq!(payload["tools"][0]["name"], "studio_list_styles");
        assert_eq!(payload["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(payload["messages"][2]["content"][0]["type"], "tool_result");

        let fake_resp = json!({
            "model": "claude-sonnet-4-5",
            "stop_reason": "tool_use",
            "content": [
                {"type": "text", "text": "Checking styles now."},
                {"type": "tool_use", "id": "toolu_99", "name": "studio_create_project", "input": {"name": "rust-short", "style_id": "kinetic-short"}}
            ],
            "usage": {"input_tokens": 120, "output_tokens": 45}
        });
        let parsed = parse_anthropic_response("claude-sonnet-4-5", &fake_resp).unwrap();
        assert_eq!(parsed.finish_reason, "tool_calls");
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].function.name, "studio_create_project");
        assert_eq!(parsed.usage.unwrap().total_tokens, 165);
    }

    #[test]
    fn cli_json_and_tool_call_extraction() {
        let ndjson = "{\"type\":\"step\",\"part\":{\"text\":\"Hello \"}}\n{\"type\":\"step\",\"part\":{\"text\":\"world\"}}\n";
        assert_eq!(extract_text_from_cli_json(ndjson), "Hello world");

        let fenced = "```json\n{\"tool_calls\":[{\"name\":\"preview_seek\",\"arguments\":{\"time_s\":2.5}}]}\n```";
        let resp = parse_cli_text_to_response("antigravity", "antigravity/default", fenced);
        assert_eq!(resp.finish_reason, "tool_calls");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].function.name, "preview_seek");
    }
}

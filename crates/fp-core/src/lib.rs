use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;
use walkdir::WalkDir;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Invalid path (escapes workspace root): {0}")]
    PathEscape(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Patch failed: {0}")]
    Patch(String),
    #[error("Already exists: {0}")]
    AlreadyExists(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

pub mod job;
pub mod ledger;

/// Resolve an external CLI binary (`ffmpeg`, `ffprobe`) preferring a
/// bundled copy under `<exe_dir>/bin/` or `<cwd>/bin/` before falling
/// back to the system `PATH`. Lets commercial releases bundle portable
/// FFmpeg binaries with zero PATH setup while still working in dev.
pub fn resolve_tool_bin(tool_name: &str) -> PathBuf {
    #[cfg(windows)]
    let file_name = if tool_name.to_ascii_lowercase().ends_with(".exe") {
        tool_name.to_string()
    } else {
        format!("{tool_name}.exe")
    };
    #[cfg(not(windows))]
    let file_name = tool_name.to_string();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("bin").join(&file_name), dir.join(&file_name)] {
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join("bin").join(&file_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(tool_name)
}

/// Load or create a persistent local AI connection key (`fxck_live_<hex>`)
/// stored under `<root_dir>/.fxckstudio/studio-key.txt`.
pub fn ensure_studio_key(root_dir: &Path) -> String {
    let key_dir = root_dir.join(".fxckstudio");
    let key_path = key_dir.join("studio-key.txt");
    if let Ok(raw) = fs::read_to_string(&key_path) {
        let trimmed = raw.trim();
        if trimmed.starts_with("fxck_live_") && trimmed.len() >= 24 {
            return trimmed.to_string();
        }
    }
    let key = format!("fxck_live_{}", Uuid::new_v4().simple());
    if fs::create_dir_all(&key_dir).is_ok() {
        let _ = fs::write(&key_path, format!("{key}\n"));
    }
    key
}

/// Pure helper that safely merges `"fxckstudio"` into an MCP client's
/// `mcpServers` JSON object without touching any other installed servers.
pub fn merge_mcp_server_config(
    existing_raw: Option<&str>,
    command: &str,
    args: &[String],
) -> CoreResult<String> {
    let mut root_val: serde_json::Value = match existing_raw.map(str::trim) {
        None | Some("") => serde_json::json!({}),
        Some(raw) => serde_json::from_str(raw)?,
    };
    let obj = root_val
        .as_object_mut()
        .ok_or_else(|| CoreError::Patch("MCP config root must be a JSON object".into()))?;
    let servers = obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| serde_json::json!({}));
    let servers_obj = servers
        .as_object_mut()
        .ok_or_else(|| CoreError::Patch("mcpServers field must be a JSON object".into()))?;
    servers_obj.insert(
        "fxckstudio".to_string(),
        serde_json::json!({
            "command": command,
            "args": args,
        }),
    );
    Ok(format!("{}\n", serde_json::to_string_pretty(&root_val)?))
}

/// Check whether a config file already registers `mcpServers.fxckstudio`.
pub fn config_has_fxckstudio(config_path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(config_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    val.get("mcpServers")
        .and_then(|s| s.get("fxckstudio"))
        .is_some()
}

/// Resolve the standard config file path for a supported AI client.
pub fn ai_client_config_path(client: &str, studio_root: &Path) -> Option<PathBuf> {
    match client.trim().to_ascii_lowercase().as_str() {
        "claude" => {
            #[cfg(windows)]
            {
                std::env::var_os("APPDATA")
                    .map(|p| PathBuf::from(p).join("Claude").join("claude_desktop_config.json"))
            }
            #[cfg(not(windows))]
            {
                std::env::var_os("HOME").map(|p| {
                    PathBuf::from(p)
                        .join(".config")
                        .join("Claude")
                        .join("claude_desktop_config.json")
                })
            }
        }
        "cursor" => {
            #[cfg(windows)]
            {
                std::env::var_os("USERPROFILE")
                    .map(|p| PathBuf::from(p).join(".cursor").join("mcp.json"))
            }
            #[cfg(not(windows))]
            {
                std::env::var_os("HOME")
                    .map(|p| PathBuf::from(p).join(".cursor").join("mcp.json"))
            }
        }
        "muse" => Some(studio_root.join(".mcp.json")),
        _ => None,
    }
}

/// Render a filesystem path as a clean display/JSON string.
///
/// Windows canonicalized paths carry a verbatim prefix (`\\?\D:\...`, or
/// `\\?\UNC\server\share\...` for UNC paths) which leaks into
/// `project.json`, `qa/report.json`, and MCP JSON responses and looks
/// broken to users. Strip `\\?\` (converting `\\?\UNC\` to `\\`) so every
/// path this workspace serializes is a plain, readable path.
pub fn clean_path_string(p: &Path) -> String {
    let raw = p.to_string_lossy().to_string();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    }
}

/// Strip the verbatim prefix from a path value, returning a plain path
/// that still works for filesystem operations.
fn clean_path(p: &Path) -> PathBuf {
    PathBuf::from(clean_path_string(p))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StyleStep {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StyleKit {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub blurb: String,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub duration_s: Option<f64>,
    /// Style category: "faceless" | "carousel" | "ai-editor".
    /// Older kits without the field default to "faceless".
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub steps: Vec<StyleStep>,
}

impl StyleKit {
    /// Category with the legacy default applied.
    pub fn style_category(&self) -> &str {
        let c = self.category.trim();
        if c.is_empty() {
            "faceless"
        } else {
            c
        }
    }
}

/// Lowercase ASCII slug: runs of non-alphanumerics become one `-`.
pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub name: String,
    pub path: String,
    pub style_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_s: f64,
    #[serde(default)]
    pub audio_file: Option<String>,
    pub entry_html: String,
    #[serde(default)]
    pub steps: Vec<StepProgress>,
    /// Unknown/external fields from a hand-written `project.json`.
    ///
    /// Captured via `#[serde(flatten)]` and written back verbatim on every
    /// save, so `update_step_status` and future writes never drop custom
    /// fields another tool (or the user) added to the file.
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepProgress {
    pub id: String,
    pub label: String,
    pub status: String, // pending | in_progress | done
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerEdit {
    #[serde(default)]
    pub dx: f64,
    #[serde(default)]
    pub dy: f64,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default)]
    pub hide: bool,
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
}

fn default_scale() -> f64 {
    1.0
}
fn default_opacity() -> f64 {
    1.0
}

impl Default for LayerEdit {
    fn default() -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            scale: 1.0,
            opacity: 1.0,
            hide: false,
            colors: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FpEdits {
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
    #[serde(default)]
    pub layers: BTreeMap<String, LayerEdit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CircleAnnotation {
    pub id: String,
    pub time_s: f64,
    pub x_norm: f64,
    pub y_norm: f64,
    pub radius_norm: f64,
    pub note: String,
    #[serde(default)]
    pub layer_hint: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct StudioRoot {
    pub root_dir: PathBuf,
    pub styles_dir: PathBuf,
    pub projects_dir: PathBuf,
}

impl StudioRoot {
    pub fn new(root_dir: impl AsRef<Path>) -> CoreResult<Self> {
        let root_dir = clean_path(
            &root_dir
                .as_ref()
                .canonicalize()
                .unwrap_or_else(|_| root_dir.as_ref().to_path_buf()),
        );
        let styles_dir = root_dir.join("styles");
        let projects_dir = root_dir.join("projects");
        fs::create_dir_all(&styles_dir)?;
        fs::create_dir_all(&projects_dir)?;
        Ok(Self {
            root_dir,
            styles_dir,
            projects_dir,
        })
    }

    pub fn list_styles(&self) -> CoreResult<Vec<StyleKit>> {
        let mut out = Vec::new();
        if !self.styles_dir.exists() {
            return Ok(out);
        }
        for entry in fs::read_dir(&self.styles_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let kit_path = entry.path().join("kit.json");
                if kit_path.is_file() {
                    let raw = fs::read_to_string(&kit_path)?;
                    if let Ok(kit) = serde_json::from_str::<StyleKit>(&raw) {
                        out.push(kit);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    pub fn list_projects(&self) -> CoreResult<Vec<ProjectMeta>> {
        let mut out = Vec::new();
        if !self.projects_dir.exists() {
            return Ok(out);
        }
        for entry in fs::read_dir(&self.projects_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                if let Ok(meta) = self.inspect_project_dir(&entry.path()) {
                    out.push(meta);
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Shared studio library directory (`<root>/assets/`): holds the
    /// built-in `@sfx/` pack and any user `@music/` beds.
    pub fn assets_dir(&self) -> PathBuf {
        self.root_dir.join("assets")
    }

    /// Built-in starter SFX library (`<root>/assets/sfx/`).
    pub fn sfx_dir(&self) -> PathBuf {
        self.assets_dir().join("sfx")
    }

    pub fn resolve_project(&self, name_or_path: &str) -> CoreResult<PathBuf> {
        let direct = PathBuf::from(name_or_path);
        if direct.is_absolute() && direct.is_dir() {
            return Ok(direct);
        }
        let candidate = safe_join(&self.projects_dir, name_or_path)?;
        if candidate.is_dir() {
            return Ok(candidate);
        }
        Err(CoreError::NotFound(format!("project '{name_or_path}'")))
    }

    /// Resolve the project to open on first boot, scaffolding a starter
    /// project when the workspace is completely empty.
    ///
    /// 1. If `preferred_name` resolves, return it.
    /// 2. Else if any project exists, return the first existing project.
    /// 3. Else (zero projects) create `preferred_name` from the
    ///    `"kinetic-short"` style when present, otherwise the first
    ///    available style, and return the new project's path.
    /// 4. Only when zero styles exist either, fall back to
    ///    `projects_dir.join(preferred_name)` (which may not exist yet).
    pub fn ensure_initial_project(&self, preferred_name: &str) -> CoreResult<PathBuf> {
        if let Ok(existing) = self.resolve_project(preferred_name) {
            return Ok(existing);
        }
        if let Ok(projects) = self.list_projects() {
            if let Some(first) = projects.first() {
                return Ok(PathBuf::from(&first.path));
            }
        }
        if let Ok(styles) = self.list_styles() {
            if !styles.is_empty() {
                let style_id = styles
                    .iter()
                    .find(|s| s.id == "kinetic-short")
                    .map(|s| s.id.clone())
                    .unwrap_or_else(|| styles[0].id.clone());
                let meta = self.create_project(preferred_name, &style_id)?;
                return Ok(PathBuf::from(&meta.path));
            }
        }
        Ok(self.projects_dir.join(preferred_name))
    }

    pub fn inspect_project_dir(&self, dir: &Path) -> CoreResult<ProjectMeta> {
        if !dir.is_dir() {
            return Err(CoreError::NotFound(dir.display().to_string()));
        }
        let meta_path = dir.join("project.json");
        if meta_path.is_file() {
            let mut meta: ProjectMeta = serde_json::from_str(&fs::read_to_string(&meta_path)?)?;
            meta.path = clean_path_string(dir);
            return Ok(meta);
        }

        // Fallback: support any plain HyperFrames / HTML project folder
        let name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("project")
            .to_string();
        Ok(ProjectMeta {
            name,
            path: clean_path_string(dir),
            style_id: "custom".to_string(),
            width: 1080,
            height: 1920,
            fps: 30,
            duration_s: 10.0,
            audio_file: None,
            entry_html: "index.html".to_string(),
            steps: default_steps(),
            extra: BTreeMap::new(),
        })
    }

    pub fn create_project(&self, name: &str, style_id: &str) -> CoreResult<ProjectMeta> {
        let safe_name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect();
        if safe_name.is_empty() {
            return Err(CoreError::Patch("project name cannot be empty".into()));
        }

        let target = self.projects_dir.join(&safe_name);
        if target.exists() {
            return Err(CoreError::AlreadyExists(safe_name));
        }

        let style_dir = safe_join(&self.styles_dir, style_id)?;
        let kit_path = style_dir.join("kit.json");
        if !kit_path.is_file() {
            return Err(CoreError::NotFound(format!("style '{style_id}'")));
        }
        let kit: StyleKit = serde_json::from_str(&fs::read_to_string(&kit_path)?)?;

        fs::create_dir_all(&target)?;
        let template_dir = style_dir.join("template");
        if template_dir.is_dir() {
            copy_dir_recursive(&template_dir, &target)?;
        }

        let skill_src = style_dir.join("SKILL.md");
        if skill_src.is_file() {
            fs::copy(&skill_src, target.join("SKILL.md"))?;
        }

        let steps = if kit.steps.is_empty() {
            default_steps()
        } else {
            kit.steps
                .iter()
                .map(|s| StepProgress {
                    id: s.id.clone(),
                    label: s.label.clone(),
                    status: "pending".to_string(),
                })
                .collect()
        };

        let meta = ProjectMeta {
            name: safe_name,
            path: clean_path_string(&target),
            style_id: kit.id,
            width: kit.width.unwrap_or(1080),
            height: kit.height.unwrap_or(1920),
            fps: kit.fps.unwrap_or(30),
            duration_s: kit.duration_s.unwrap_or(10.0),
            audio_file: None,
            entry_html: "index.html".to_string(),
            steps,
            extra: BTreeMap::new(),
        };
        fs::write(
            target.join("project.json"),
            serde_json::to_string_pretty(&meta)?,
        )?;
        Ok(meta)
    }

    /// Duplicate an existing project into a new folder under `projects/<new_name>`,
    /// skipping heavy `out/` renders and undo snapshots so clones stay fast and clean.
    pub fn duplicate_project(
        &self,
        source_name_or_path: &str,
        new_name: &str,
    ) -> CoreResult<ProjectMeta> {
        let src_dir = self.resolve_project(source_name_or_path)?;
        let safe_name = slugify(new_name);
        if safe_name.is_empty() {
            return Err(CoreError::Patch(
                "new project name must contain at least one alphanumeric character".into(),
            ));
        }
        let target = self.projects_dir.join(&safe_name);
        if target.exists() {
            return Err(CoreError::AlreadyExists(clean_path_string(&target)));
        }
        fs::create_dir_all(&target)?;
        for entry in WalkDir::new(&src_dir).into_iter().filter_map(|e| e.ok()) {
            let p = entry.path();
            let Ok(rel) = p.strip_prefix(&src_dir) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            let first = rel
                .components()
                .next()
                .and_then(|c| c.as_os_str().to_str())
                .unwrap_or("");
            if first.eq_ignore_ascii_case("out")
                || first.eq_ignore_ascii_case("qa")
                || first.eq_ignore_ascii_case(".fxck-undo")
            {
                continue;
            }
            let dest = target.join(rel);
            if entry.file_type().is_dir() {
                fs::create_dir_all(&dest)?;
            } else if entry.file_type().is_file() {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(p, &dest)?;
            }
        }
        let mut meta = self.inspect_project_dir(&target)?;
        meta.name = safe_name;
        meta.path = clean_path_string(&target);
        fs::write(
            target.join("project.json"),
            serde_json::to_string_pretty(&meta)?,
        )?;
        Ok(meta)
    }

    pub fn read_step_guide(&self, project_dir: &Path) -> CoreResult<serde_json::Value> {
        let meta = self.inspect_project_dir(project_dir)?;
        let skill_md = if project_dir.join("SKILL.md").is_file() {
            fs::read_to_string(project_dir.join("SKILL.md"))?
        } else {
            let fallback = self.styles_dir.join(&meta.style_id).join("SKILL.md");
            if fallback.is_file() {
                fs::read_to_string(fallback)?
            } else {
                String::new()
            }
        };
        Ok(serde_json::json!({
            "project": meta,
            "skill_md": skill_md,
        }))
    }
}

pub fn default_steps() -> Vec<StepProgress> {
    vec![
        ("plan", "Write script & hook"),
        ("voice", "Voice & timing"),
        ("cues", "Shot list & pacing"),
        ("build", "Build scenes"),
        ("check", "Visual inspection"),
        ("sound", "SFX & loudness"),
        ("render", "Render MP4"),
        ("qa", "Final QA audit"),
    ]
    .into_iter()
    .map(|(id, label)| StepProgress {
        id: id.into(),
        label: label.into(),
        status: "pending".into(),
    })
    .collect()
}

/// Resolve the optional audio track for a project.
///
/// Priority: the explicit `audio_file` field in `project.json`
/// (project-relative, or absolute), then auto-detection of
/// `audio/mix.wav` / `audio/mix.mp3` inside the project.
pub fn resolve_audio_file(project_dir: &Path, meta: &ProjectMeta) -> Option<PathBuf> {
    if let Some(rel) = meta.audio_file.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(rel);
        if candidate.is_absolute() {
            if candidate.is_file() {
                return Some(candidate);
            }
        } else if let Ok(joined) = safe_join(project_dir, rel) {
            if joined.is_file() {
                return Some(joined);
            }
        }
    }
    for name in ["audio/mix.wav", "audio/mix.mp3"] {
        let candidate = project_dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Load `project.json` (synthesizing defaults for external folders),
/// apply `mutate`, and write it back with a clean path while preserving
/// unknown fields.
fn modify_project_meta<F>(project_dir: &Path, mutate: F) -> CoreResult<ProjectMeta>
where
    F: FnOnce(&mut ProjectMeta) -> CoreResult<()>,
{
    let meta_path = project_dir.join("project.json");
    let mut meta: ProjectMeta = if meta_path.is_file() {
        serde_json::from_str(&fs::read_to_string(&meta_path)?)?
    } else {
        let lookup = StudioRoot {
            root_dir: project_dir.to_path_buf(),
            styles_dir: project_dir.join("styles"),
            projects_dir: project_dir.to_path_buf(),
        };
        lookup.inspect_project_dir(project_dir)?
    };
    meta.path = clean_path_string(project_dir);
    mutate(&mut meta)?;
    fs::write(&meta_path, serde_json::to_string_pretty(&meta)?)?;
    Ok(meta)
}

/// Update one checklist step's status in `project.json` and persist it.
///
/// `status` must be `pending`, `in_progress`, or `done`.
/// Projects without a `project.json` (plain external HyperFrames folders)
/// get one synthesized from their inspected metadata.
pub fn update_step_status(
    project_dir: &Path,
    step_id: &str,
    status: &str,
) -> CoreResult<ProjectMeta> {
    if !matches!(status, "pending" | "in_progress" | "done") {
        return Err(CoreError::Patch(format!(
            "invalid step status '{status}' (expected pending | in_progress | done)"
        )));
    }
    if step_id.trim().is_empty() {
        return Err(CoreError::Patch("step_id cannot be empty".into()));
    }
    modify_project_meta(project_dir, |meta| {
        let step = meta
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| CoreError::NotFound(format!("step '{step_id}'")))?;
        step.status = status.to_string();
        Ok(())
    })
}

/// Set `audio_file` in `project.json` (project-relative) and persist it,
/// preserving any unknown/external fields. Used by the `audio_mix` MCP
/// tool so the freshly mixed track becomes the project's synced audio.
/// An empty value clears the field back to `None`.
pub fn set_audio_file(project_dir: &Path, audio_file: &str) -> CoreResult<ProjectMeta> {
    let trimmed = audio_file.trim().replace('\\', "/");
    modify_project_meta(project_dir, |meta| {
        meta.audio_file = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        Ok(())
    })
}

/// Round a duration up to the nearest tenth of a second (e.g. a
/// 11.901s voiceover becomes a 12.0s project): render frame counts
/// (`duration_s * fps`) stay clean while never truncating speech.
pub fn ceil_1dp(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    (value * 10.0).ceil() / 10.0
}

/// Set `duration_s` in `project.json` and persist it, preserving any
/// unknown/external fields. Used by the `voice_generate` MCP tool
/// (`update_duration: true`) so the render length matches the
/// synthesized narration.
pub fn set_project_duration(project_dir: &Path, duration_s: f64) -> CoreResult<ProjectMeta> {
    modify_project_meta(project_dir, |meta| {
        meta.duration_s = duration_s;
        Ok(())
    })
}

pub fn safe_join(root: &Path, rel: &str) -> CoreResult<PathBuf> {
    if rel.contains('\0') {
        return Err(CoreError::PathEscape(rel.to_string()));
    }
    let rel_norm = rel.trim().replace('\\', "/");
    let rel_clean = rel_norm.trim_start_matches('/');
    let rel_path = Path::new(rel_clean);
    let mut out = root.to_path_buf();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => {
                // Reject Windows drive-letter prefixes (e.g. `C:\evil.txt`, `c:/evil.txt`)
                // consistently across all platforms; Unix treats `C:` as a normal segment.
                let b = seg.as_encoded_bytes();
                if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                    return Err(CoreError::PathEscape(rel.to_string()));
                }
                out.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::PathEscape(rel.to_string()));
            }
        }
    }
    Ok(out)
}

/// Media extensions accepted by `asset_import` (lowercase, no dot).
pub const ASSET_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "svg", "mp4", "webm", "wav", "mp3", "ogg",
    "glb", "gltf", "ttf", "otf", "woff", "woff2",
];

/// Whether `path` carries an allow-listed media extension.
pub fn is_allowed_asset_path(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let lower = ext.to_ascii_lowercase();
            ASSET_EXTENSIONS.contains(&lower.as_str())
        }
        None => false,
    }
}

/// Resolve a shared-library reference (`@sfx/whoosh.wav`, `@music/bed.wav`)
/// safely inside `<studio_root>/assets/<lib>/` via [`safe_join`].
/// Path escapes (`@sfx/../secret.txt`) and unknown library prefixes are
/// rejected. Non-`@` inputs pass through `safe_join` unchanged relative
/// to the studio root only when the caller uses [`resolve_library_ref`]
/// directly — `audio_mix` project-relative resolution stays in `fp-mcp`.
pub fn resolve_library_ref(studio_root: &Path, file: &str) -> CoreResult<PathBuf> {
    let trimmed = file.trim();
    for (prefix, lib) in [("@sfx/", "sfx"), ("@music/", "music")] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.trim().is_empty() {
                return Err(CoreError::PathEscape(file.to_string()));
            }
            let base = studio_root.join("assets").join(lib);
            return safe_join(&base, rest);
        }
    }
    if trimmed.starts_with('@') {
        return Err(CoreError::PathEscape(format!(
            "{file} (unknown library prefix; expected @sfx/ or @music/)"
        )));
    }
    safe_join(studio_root, trimmed)
}

pub fn list_project_files(project_dir: &Path, rel_subdir: Option<&str>) -> CoreResult<Vec<FileEntry>> {
    let base = match rel_subdir {
        Some(sub) if !sub.trim().is_empty() => safe_join(project_dir, sub)?,
        _ => project_dir.to_path_buf(),
    };
    if !base.exists() {
        return Err(CoreError::NotFound(base.display().to_string()));
    }
    let mut entries = Vec::new();
    for entry in WalkDir::new(&base).max_depth(5).into_iter().filter_map(|e| e.ok()) {
        let p = entry.path();
        if p == project_dir {
            continue;
        }
        let rel = p
            .strip_prefix(project_dir)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("node_modules")
            || rel.starts_with(".git")
            || rel.starts_with("target")
            || rel.starts_with(".fxck-undo")
        {
            continue;
        }
        let md = entry.metadata().ok();
        entries.push(FileEntry {
            path: rel,
            is_dir: entry.file_type().is_dir(),
            size: md.map(|m| m.len()).unwrap_or(0),
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

pub fn read_file_numbered(
    project_dir: &Path,
    rel_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> CoreResult<String> {
    let full = safe_join(project_dir, rel_path)?;
    if !full.is_file() {
        return Err(CoreError::NotFound(rel_path.to_string()));
    }
    let text = fs::read_to_string(&full)?;
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start = start_line.unwrap_or(1).max(1);
    let end = end_line.unwrap_or(total).min(total);
    let mut out = String::new();
    for idx in start..=end {
        if let Some(line) = lines.get(idx - 1) {
            out.push_str(&format!("{idx:4} | {line}\n"));
        }
    }
    Ok(out)
}

pub fn write_project_file(project_dir: &Path, rel_path: &str, content: &str) -> CoreResult<PathBuf> {
    let full = safe_join(project_dir, rel_path)?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&full, content)?;
    Ok(full)
}

pub fn patch_project_file(
    project_dir: &Path,
    rel_path: &str,
    old_text: &str,
    new_text: &str,
) -> CoreResult<()> {
    let full = safe_join(project_dir, rel_path)?;
    if !full.is_file() {
        return Err(CoreError::NotFound(rel_path.to_string()));
    }
    let current = fs::read_to_string(&full)?;
    let matches: Vec<_> = current.match_indices(old_text).collect();
    if matches.is_empty() {
        return Err(CoreError::Patch(format!(
            "old_text not found in '{rel_path}'"
        )));
    }
    if matches.len() > 1 {
        return Err(CoreError::Patch(format!(
            "old_text matched {} times in '{rel_path}'; provide more context",
            matches.len()
        )));
    }
    let updated = current.replacen(old_text, new_text, 1);
    fs::write(&full, updated)?;
    Ok(())
}

pub fn read_edits(project_dir: &Path) -> CoreResult<FpEdits> {
    let path = project_dir.join("data").join("fp-edits.json");
    if !path.is_file() {
        return Ok(FpEdits::default());
    }
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

pub fn save_edits(project_dir: &Path, edits: &FpEdits) -> CoreResult<()> {
    let path = project_dir.join("data").join("fp-edits.json");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string_pretty(edits)?)?;
    Ok(())
}

pub fn read_annotations(project_dir: &Path) -> CoreResult<Vec<CircleAnnotation>> {
    let path = project_dir.join("data").join("fp-annotations.json");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

pub fn add_annotation(
    project_dir: &Path,
    time_s: f64,
    x_norm: f64,
    y_norm: f64,
    radius_norm: f64,
    note: String,
    layer_hint: Option<String>,
) -> CoreResult<CircleAnnotation> {
    let mut list = read_annotations(project_dir)?;
    let item = CircleAnnotation {
        id: Uuid::new_v4().to_string(),
        time_s,
        x_norm,
        y_norm,
        radius_norm,
        note,
        layer_hint,
        created_at: Utc::now(),
        resolved: false,
    };
    list.push(item.clone());
    save_annotations(project_dir, &list)?;
    Ok(item)
}

pub fn save_annotations(project_dir: &Path, list: &[CircleAnnotation]) -> CoreResult<()> {
    let path = project_dir.join("data").join("fp-annotations.json");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string_pretty(list)?)?;
    Ok(())
}

pub fn delete_annotation(project_dir: &Path, id: &str) -> CoreResult<bool> {
    let mut list = read_annotations(project_dir)?;
    let before = list.len();
    list.retain(|a| a.id != id);
    if list.len() == before {
        return Ok(false);
    }
    save_annotations(project_dir, &list)?;
    Ok(true)
}

pub fn update_annotation(
    project_dir: &Path,
    id: &str,
    note: Option<String>,
    resolved: Option<bool>,
) -> CoreResult<Option<CircleAnnotation>> {
    let mut list = read_annotations(project_dir)?;
    let mut updated = None;
    for item in &mut list {
        if item.id == id {
            if let Some(n) = note {
                item.note = n;
            }
            if let Some(r) = resolved {
                item.resolved = r;
            }
            updated = Some(item.clone());
            break;
        }
    }
    if updated.is_some() {
        save_annotations(project_dir, &list)?;
    }
    Ok(updated)
}

/// One pre-edit file snapshot stored under `<project>/.fxck-undo/history.json`
/// so users can revert any AI or manual edit in one click (`Ctrl+Z`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoEntry {
    pub id: String,
    pub rel_path: String,
    pub label: String,
    pub existed: bool,
    pub previous_content: Option<String>,
    pub created_at: DateTime<Utc>,
}

const MAX_UNDO_ENTRIES: usize = 20;

fn undo_history_path(project_dir: &Path) -> PathBuf {
    project_dir.join(".fxck-undo").join("history.json")
}

pub fn list_undo_snapshots(project_dir: &Path) -> Vec<UndoEntry> {
    let path = undo_history_path(project_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn record_undo_snapshot(project_dir: &Path, rel_path: &str, label: &str) {
    let Ok(full) = safe_join(project_dir, rel_path) else {
        return;
    };
    let (existed, previous_content) = if full.is_file() {
        match fs::read_to_string(&full) {
            Ok(s) => (true, Some(s)),
            Err(_) => return, // skip binary files
        }
    } else {
        (false, None)
    };
    let mut list = list_undo_snapshots(project_dir);
    list.push(UndoEntry {
        id: Uuid::new_v4().to_string(),
        rel_path: rel_path.replace('\\', "/"),
        label: label.to_string(),
        existed,
        previous_content,
        created_at: Utc::now(),
    });
    if list.len() > MAX_UNDO_ENTRIES {
        let drop_n = list.len() - MAX_UNDO_ENTRIES;
        list.drain(0..drop_n);
    }
    let hist = undo_history_path(project_dir);
    if let Some(parent) = hist.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = fs::write(&hist, json);
    }
}

pub fn pop_undo_snapshot(project_dir: &Path) -> CoreResult<Option<(UndoEntry, usize)>> {
    let mut list = list_undo_snapshots(project_dir);
    let Some(entry) = list.pop() else {
        return Ok(None);
    };
    let full = safe_join(project_dir, &entry.rel_path)?;
    if entry.existed {
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full, entry.previous_content.as_deref().unwrap_or(""))?;
    } else if full.is_file() {
        let _ = fs::remove_file(&full);
    }
    let remaining = list.len();
    let hist = undo_history_path(project_dir);
    if let Some(parent) = hist.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&hist, serde_json::to_string_pretty(&list)?)?;
    Ok(Some((entry, remaining)))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> CoreResult<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

/// Persistent AI memory directory (`<root>/memory/`).
pub fn memory_dir(root_dir: &Path) -> PathBuf {
    root_dir.join("memory")
}

fn memory_rules_path(root_dir: &Path) -> PathBuf {
    memory_dir(root_dir).join("rules.json")
}

/// Read persistent user rules from `<root>/memory/rules.json`.
/// Format: `{"rules": ["...", ...]}` (a bare array is also accepted).
pub fn read_memory_rules(root_dir: &Path) -> CoreResult<Vec<String>> {
    let path = memory_rules_path(root_dir);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let parsed: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let items = match &parsed {
        serde_json::Value::Object(map) => map.get("rules").cloned(),
        other => Some(other.clone()),
    };
    let arr = items.and_then(|v| v.as_array().cloned()).unwrap_or_default();
    Ok(arr
        .iter()
        .filter_map(|v| match v {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Object(map) => map
                .get("rule")
                .or_else(|| map.get("text"))
                .and_then(|t| t.as_str())
                .map(|s| s.to_string()),
            _ => None,
        })
        .collect())
}

fn write_memory_rules(root_dir: &Path, rules: &[String]) -> CoreResult<()> {
    let dir = memory_dir(root_dir);
    fs::create_dir_all(&dir)?;
    let body = serde_json::json!({ "rules": rules });
    fs::write(memory_rules_path(root_dir), serde_json::to_string_pretty(&body)?)?;
    Ok(())
}

/// Append one persistent rule (trimmed, non-empty) and return the list.
pub fn add_memory_rule(root_dir: &Path, rule: &str) -> CoreResult<Vec<String>> {
    let rule = rule.trim();
    if rule.is_empty() {
        return Err(CoreError::Patch("memory rule cannot be empty".into()));
    }
    let mut rules = read_memory_rules(root_dir)?;
    rules.push(rule.to_string());
    write_memory_rules(root_dir, &rules)?;
    Ok(rules)
}

/// Delete the rule at `index`; returns the updated list.
pub fn delete_memory_rule(root_dir: &Path, index: usize) -> CoreResult<Vec<String>> {
    let mut rules = read_memory_rules(root_dir)?;
    if index >= rules.len() {
        return Err(CoreError::NotFound(format!("memory rule index {index}")));
    }
    rules.remove(index);
    write_memory_rules(root_dir, &rules)?;
    Ok(rules)
}

/// One user-saved custom scripting style (`<root>/memory/script-styles.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptStyle {
    pub name: String,
    #[serde(default)]
    pub archetype: String,
    #[serde(default)]
    pub transcript: String,
    #[serde(default)]
    pub created_at: String,
}

fn script_styles_path(root_dir: &Path) -> PathBuf {
    memory_dir(root_dir).join("script-styles.json")
}

/// Built-in viral scripting archetypes (id, blurb).
pub const BUILTIN_ARCHETYPES: &[(&str, &str)] = &[
    ("explainer", "Teach one idea fast: hook, plain-language beats, payoff."),
    ("story-arc", "Cold open, rising tension, twist, emotional landing."),
    ("blunt-take", "One strong opinion, no hedging, memorable closer."),
    ("tier-list", "Rank moments from worst to best with reasons."),
    ("docu-mystery", "Evidence-board narration: clue, question, reveal."),
    ("long-format", "Chaptered deep dive for 3-10 minute videos."),
];

/// Read user-saved custom script styles.
pub fn read_script_styles(root_dir: &Path) -> CoreResult<Vec<ScriptStyle>> {
    let path = script_styles_path(root_dir);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let parsed: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let items = match &parsed {
        serde_json::Value::Object(map) => map.get("styles").cloned(),
        other => Some(other.clone()),
    };
    let raw = items.and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let mut out = Vec::new();
    for item in &raw {
        if let Ok(style) = serde_json::from_value::<ScriptStyle>(item.clone()) {
            if !style.name.trim().is_empty() {
                out.push(style);
            }
        }
    }
    Ok(out)
}

/// Save one custom script style learned from a transcript.
pub fn add_script_style(
    root_dir: &Path,
    name: &str,
    archetype: &str,
    transcript: &str,
) -> CoreResult<Vec<ScriptStyle>> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CoreError::Patch("script style name cannot be empty".into()));
    }
    let mut styles = read_script_styles(root_dir)?;
    styles.push(ScriptStyle {
        name: name.to_string(),
        archetype: archetype.trim().to_string(),
        transcript: transcript.trim().to_string(),
        created_at: Utc::now().to_rfc3339(),
    });
    let dir = memory_dir(root_dir);
    fs::create_dir_all(&dir)?;
    let body = serde_json::json!({ "styles": styles });
    fs::write(script_styles_path(root_dir), serde_json::to_string_pretty(&body)?)?;
    Ok(styles)
}

/// Minimal standalone renderer used when the shared engine copy is
/// unavailable at clone time (normally `styles/_engine/runtime.js`
/// is copied into the cloned template instead).
const CLONE_FALLBACK_SCENE: &str = r##"(() => {
  const c = document.getElementById('stage'); const x = c.getContext('2d');
  const W = c.width, H = c.height, D = 10.0;
  function rr(a,b,w,h,r){x.beginPath();x.moveTo(a+r,b);x.arcTo(a+w,b,a+w,b+h,r);x.arcTo(a+w,b+h,a,b+h,r);x.arcTo(a,b+h,a,b,r);x.arcTo(a,b,a+w,b,r);x.closePath();}
  function frame(t){
    const g = x.createLinearGradient(0,0,0,H);
    g.addColorStop(0,'#14161c'); g.addColorStop(1,'#07080b');
    x.fillStyle=g; x.fillRect(0,0,W,H);
    x.fillStyle='rgba(255,255,255,0.10)';
    for(let i=0;i<W;i+=90) x.fillRect(i,0,2,H);
    x.textAlign='center'; x.fillStyle='#f5f5f7';
    x.font='900 96px "Segoe UI", sans-serif';
    x.fillText('CLONED STYLE', W/2, H*0.42);
    x.font='600 40px "Segoe UI", sans-serif'; x.fillStyle='#c9c9d1';
    x.fillText('Edit scene.js to direct this style', W/2, H*0.42+80);
    const p = Math.max(0,Math.min(1,t/D));
    x.fillStyle='rgba(255,255,255,0.18)'; rr(90,H-190,W-180,14,7); x.fill();
    x.fillStyle='#f5f5f7'; rr(90,H-190,(W-180)*p,14,7); x.fill();
  }
  window.__fpSeek = (t)=>{ frame(Math.max(0,Math.min(D,Number(t)||0))); };
  window.__fpInspect = (t)=>({ time_s:Number(t)||0, duration_s:D, fps:30, width:W, height:H, active_shot:{id:'cloned',start:0,end:D}, shots:[{id:'cloned',start:0,end:D}], layers:['headline','caption'] });
  window.addEventListener('message',(e)=>{ const d=e.data; if(d&&d.source==='hf-parent'&&d.type==='control'&&d.action==='seek') window.__fpSeek(d.time); });
  frame(0);
})();
"##;

fn probe_video_meta(path: &Path) -> CoreResult<(u32, u32, f64, f64)> {
    let out = std::process::Command::new(resolve_tool_bin("ffprobe"))
        .args([
            "-v", "error", "-select_streams", "v:0",
            "-show_entries", "stream=width,height,avg_frame_rate,r_frame_rate",
            "-show_entries", "format=duration", "-of", "json",
        ])
        .arg(path)
        .output()?;
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).unwrap_or(serde_json::json!({}));
    let stream = parsed["streams"].as_array().and_then(|a| a.first()).cloned();
    let stream = stream.unwrap_or(serde_json::json!({}));
    let w = stream["width"].as_u64().unwrap_or(1080) as u32;
    let h = stream["height"].as_u64().unwrap_or(1920) as u32;
    let fps_str = stream["avg_frame_rate"]
        .as_str()
        .or_else(|| stream["r_frame_rate"].as_str())
        .unwrap_or("30/1");
    let mut fps = 30.0f64;
    if let Some((n, d)) = fps_str.split_once('/') {
        let n: f64 = n.parse().unwrap_or(30.0);
        let d: f64 = d.parse().unwrap_or(1.0);
        if d > 0.0 && n > 0.0 {
            fps = n / d;
        }
    } else if let Ok(v) = fps_str.parse::<f64>() {
        if v > 0.0 {
            fps = v;
        }
    }
    let dur = parsed["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(10.0);
    Ok((w, h, fps, dur))
}

fn scene_cut_times(path: &Path) -> Vec<f64> {
    let out = std::process::Command::new(resolve_tool_bin("ffmpeg"))
        .args([
            "-hide_banner", "-i",
        ])
        .arg(path)
        .args([
            "-vf", "select='gt(scene,0.32)',showinfo", "-f", "null", "-",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    let text = String::from_utf8_lossy(&out.stderr);
    let mut times = Vec::new();
    for token in text.split_whitespace() {
        if let Some(rest) = token.strip_prefix("pts_time:") {
            if let Ok(v) = rest.trim_end_matches(|c: char| !c.is_ascii_digit() && c != '.').parse::<f64>() {
                times.push(v);
            }
        }
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    times
}

fn frame_palette(path: &Path, duration_s: f64) -> ([u8; 3], [u8; 3], f64) {
    let mid = (duration_s * 0.5).max(0.0);
    let out = std::process::Command::new(resolve_tool_bin("ffmpeg"))
        .args(["-hide_banner", "-ss"])
        .arg(format!("{mid:.3}"))
        .arg("-i")
        .arg(path)
        .args([
            "-frames:v", "1", "-vf", "scale=64:64", "-f", "rawvideo",
            "-pix_fmt", "rgb24", "-",
        ])
        .output();
    let Ok(out) = out else {
        return ([24, 24, 28], [245, 245, 247], 0.1);
    };
    let px = &out.stdout;
    if px.len() < 3 {
        return ([24, 24, 28], [245, 245, 247], 0.1);
    }
    let mut sr: u64 = 0;
    let mut sg: u64 = 0;
    let mut sb: u64 = 0;
    let mut n: u64 = 0;
    let mut best = [245u8, 245, 247];
    let mut best_lum = -1i32;
    for chunk in px.chunks_exact(3) {
        let (r, g, b) = (chunk[0], chunk[1], chunk[2]);
        sr += r as u64;
        sg += g as u64;
        sb += b as u64;
        n += 1;
        let lum = r as i32 + g as i32 + b as i32;
        if lum > best_lum {
            best_lum = lum;
            best = [r, g, b];
        }
    }
    if n == 0 {
        return ([24, 24, 28], [245, 245, 247], 0.1);
    }
    let avg = [
        (sr / n) as u8,
        (sg / n) as u8,
        (sb / n) as u8,
    ];
    let brightness = ((sr + sg + sb) as f64 / (n as f64 * 765.0)).clamp(0.0, 1.0);
    (avg, best, brightness)
}

/// Style Cloner: measure 1-5 reference MP4s (ffprobe geometry/fps,
/// ffmpeg scene-cut pacing at threshold 0.32, mid-frame palette) and
/// scaffold a reusable `styles/custom-<slug>/` pack whose recipe
/// carries the measured geometry and palette.
pub fn clone_style_from_videos(
    root: &StudioRoot,
    name: &str,
    video_paths: &[String],
) -> CoreResult<serde_json::Value> {
    let display_name = name.trim();
    if display_name.is_empty() {
        return Err(CoreError::Patch("style name cannot be empty".into()));
    }
    if video_paths.is_empty() || video_paths.len() > 5 {
        return Err(CoreError::Patch(
            "style clone needs 1 to 5 reference videos".into(),
        ));
    }
    let slug = slugify(display_name);
    if slug.is_empty() {
        return Err(CoreError::Patch("style name must contain letters or digits".into()));
    }
    let style_id = format!("custom-{slug}");
    let target = root.styles_dir.join(&style_id);
    if target.exists() {
        return Err(CoreError::AlreadyExists(style_id.clone()));
    }

    let mut sources: Vec<serde_json::Value> = Vec::new();
    let (mut sum_w, mut sum_h, mut sum_fps, mut sum_dur) = (0u64, 0u64, 0f64, 0f64);
    let mut cut_total: usize = 0;
    let mut avg_rgb = [0u64; 3];
    let mut accent_rgb = [245u8, 245, 247];
    let mut best_lum = -1i32;
    let mut bright_sum = 0.0f64;

    for raw in video_paths {
        let candidate = PathBuf::from(raw.trim());
        let path = if candidate.is_absolute() {
            candidate
        } else {
            root.root_dir.join(candidate)
        };
        if !path.is_file() {
            return Err(CoreError::NotFound(raw.clone()));
        }
        let (w, h, fps, dur) = probe_video_meta(&path)?;
        let cuts = scene_cut_times(&path);
        let (avg, accent, brightness) = frame_palette(&path, dur);
        sum_w += w as u64;
        sum_h += h as u64;
        sum_fps += fps;
        sum_dur += dur;
        cut_total += cuts.len();
        for i in 0..3 {
            avg_rgb[i] += avg[i] as u64;
        }
        let lum = accent.iter().map(|v| *v as i32).sum::<i32>();
        if lum > best_lum {
            best_lum = lum;
            accent_rgb = accent;
        }
        bright_sum += brightness;
        let avg_shot = if cuts.is_empty() {
            dur
        } else {
            dur / (cuts.len() as f64 + 1.0)
        };
        sources.push(serde_json::json!({
            "path": clean_path_string(&path),
            "width": w, "height": h, "fps": fps, "duration_s": dur,
            "scene_cuts": cuts.len(), "avg_shot_s": avg_shot,
            "palette_avg": avg, "palette_accent": accent,
            "brightness": brightness,
        }));
    }

    let count = sources.len() as u64;
    let count_f = count as f64;
    let width = ((sum_w / count) as u32).clamp(240, 3840);
    let height = ((sum_h / count) as u32).clamp(240, 3840);
    let fps = (sum_fps / count_f).round().clamp(1.0, 120.0) as u32;
    let mean_dur = sum_dur / count_f;
    let avg_shot_s = if cut_total > 0 {
        mean_dur / ((cut_total as f64 / count_f) + 1.0)
    } else {
        mean_dur
    };
    let avg_color = [
        (avg_rgb[0] / count) as u8,
        (avg_rgb[1] / count) as u8,
        (avg_rgb[2] / count) as u8,
    ];
    let brightness = bright_sum / count_f;
    let bg = [
        ((avg_color[0] as f64) * 0.32) as u8,
        ((avg_color[1] as f64) * 0.32) as u8,
        ((avg_color[2] as f64) * 0.32) as u8,
    ];
    let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);

    let template_dir = target.join("template");
    fs::create_dir_all(&template_dir)?;
    let recipe = serde_json::json!({
        "id": style_id,
        "name": display_name,
        "layout": "masthead",
        "texture": "vignette",
        "caption_style": "bold-highlight",
        "motion": "ease-out",
        "width": width, "height": height, "fps": fps.max(1),
        "duration_s": 10.0,
        "palette": {
            "bg": hex(bg), "bg2": hex(avg_color),
            "text": "#f5f5f7", "accent": hex(accent_rgb), "muted": "#8e8e98",
        },
        "typography": { "font": "\"Segoe UI\", Inter, sans-serif", "headline_weight": 900 },
        "shots": [
            { "id": "hook", "kicker": "CLONED LOOK", "headline": ["YOUR HOOK", "GOES HERE"], "sub": "Replace the shot copy in style.json.", "metric": "0.32", "metric_label": "SCENE THRESHOLD" },
            { "id": "body", "kicker": "MEASURED PACING", "headline": ["PACE LIKE", "THE REFERENCE"], "sub": "Average shot length comes from scene-cut detection.", "metric": format!("{:.1}s", avg_shot_s), "metric_label": "AVG SHOT" },
            { "id": "close", "kicker": "PALETTE MATCH", "headline": ["COLORS FROM", "YOUR VIDEO"], "sub": "Background and accent sampled from the reference frames.", "metric": format!("{:.0}%", brightness * 100.0), "metric_label": "BRIGHTNESS" },
        ],
    });
    fs::write(
        template_dir.join("style.json"),
        serde_json::to_string_pretty(&recipe)?,
    )?;

    let engine_src = root.styles_dir.join("_engine").join("runtime.js");
    let copied_engine = engine_src.is_file();
    if copied_engine {
        fs::copy(&engine_src, template_dir.join("engine.js"))?;
        fs::write(
            template_dir.join("scene.js"),
            "(() => { const boot = () => { if (window.FxEngine) window.FxEngine.boot(); }; if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot(); })();\n",
        )?;
    } else {
        fs::write(template_dir.join("scene.js"), CLONE_FALLBACK_SCENE)?;
    }
    let index_html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\" />\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\" />\n<title>{} (cloned)</title>\n<style>html,body{{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:#0c0c0e}}canvas{{width:100%;height:100%;display:block;object-fit:contain}}</style>\n</head>\n<body>\n<canvas id=\"stage\" width=\"{}\" height=\"{}\"></canvas>\n{}\n<script src=\"./scene.js\"></script>\n</body>\n</html>\n",
        display_name,
        width,
        height,
        if copied_engine {
            "<script src=\"./engine.js\"></script>"
        } else {
            ""
        }
    );
    fs::write(template_dir.join("index.html"), index_html)?;
    fs::create_dir_all(template_dir.join("data"))?;
    fs::write(template_dir.join("data").join("fp-edits.json"), "{ \"colors\": {}, \"layers\": {} }\n")?;

    let kit = serde_json::json!({
        "id": style_id,
        "name": format!("{display_name} (cloned)"),
        "version": "1.0.0",
        "blurb": format!("Cloned from {} reference video(s): {}x{} pacing {:.1}s/shot, palette sampled with ffmpeg.", count, width, height, avg_shot_s),
        "formats": ["short"],
        "width": width, "height": height, "fps": fps.max(1),
        "duration_s": 10.0,
        "category": "faceless",
        "steps": [
            { "id": "plan", "label": "Write hook & script" },
            { "id": "voice", "label": "Voice & word timing" },
            { "id": "build", "label": "Direct cloned look (style.json)" },
            { "id": "check", "label": "Inspect contact sheet over MCP" },
            { "id": "render", "label": "Render MP4" },
            { "id": "qa", "label": "Pass studio_qa_audit gate" },
        ],
    });
    fs::write(target.join("kit.json"), serde_json::to_string_pretty(&kit)?)?;
    let skill = format!(
        "# {display_name} (cloned style)\n\nCloned from {count} reference video(s) with the FxckStudio Style Cloner.\nMeasured geometry {width}x{height} at {fps} fps, average shot {avg_shot_s:.2}s (scene threshold 0.32), mean brightness {:.2}.\n\n## Rules\n1. Frames are deterministic from time_s via window.__fpSeek(t).\n2. Keep copy inside the safe zone and honor data/fp-edits.json overrides.\n3. Tune palette, texture, and shots in template/style.json; call preview_seek to inspect.\n",
        brightness
    );
    fs::write(target.join("SKILL.md"), skill)?;

    Ok(serde_json::json!({
        "style_id": style_id,
        "name": display_name,
        "width": width, "height": height, "fps": fps.max(1),
        "scene_cut_threshold": 0.32,
        "avg_shot_s": avg_shot_s,
        "palette": { "avg": avg_color, "accent": accent_rgb, "background": bg, "brightness": brightness },
        "engine_copied": copied_engine,
        "sources": sources,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fp-core-test-{tag}-{}",
            Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        dir
    }

    fn sample_meta(dir: &Path) -> ProjectMeta {
        ProjectMeta {
            name: "sample".into(),
            path: dir.to_string_lossy().to_string(),
            style_id: "custom".into(),
            width: 1080,
            height: 1920,
            fps: 30,
            duration_s: 10.0,
            audio_file: None,
            entry_html: "index.html".into(),
            steps: default_steps(),
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn clean_path_string_strips_verbatim_prefix() {
        assert_eq!(
            clean_path_string(Path::new(r"\\?\D:\fxckstudio\projects\demo")),
            r"D:\fxckstudio\projects\demo"
        );
        assert_eq!(
            clean_path_string(Path::new(r"\\?\UNC\server\share\proj")),
            r"\\server\share\proj"
        );
        // Plain paths pass through untouched.
        assert_eq!(
            clean_path_string(Path::new(r"D:\fxckstudio\projects\demo")),
            r"D:\fxckstudio\projects\demo"
        );
        assert_eq!(clean_path_string(Path::new("relative/x")), "relative/x");
    }

    #[test]
    fn unknown_project_fields_survive_update_step_status() {
        let dir = temp_root("extra-fields");
        let mut meta = sample_meta(&dir);
        meta.extra.insert(
            "custom_external_field".into(),
            serde_json::json!({ "keep": 123, "nested": [true, "x"] }),
        );
        meta.extra
            .insert("handwritten_note".into(), serde_json::json!("do not drop me"));
        fs::write(
            dir.join("project.json"),
            serde_json::to_string_pretty(&meta).expect("write meta with extras"),
        )
        .expect("write project.json");

        let updated = update_step_status(&dir, "plan", "done").expect("update step");
        assert_eq!(
            updated.extra.get("handwritten_note"),
            Some(&serde_json::json!("do not drop me"))
        );

        let on_disk: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.join("project.json")).expect("reread project.json"),
        )
        .expect("parse on-disk project.json");
        assert_eq!(
            on_disk.get("custom_external_field"),
            Some(&serde_json::json!({ "keep": 123, "nested": [true, "x"] })),
            "unknown field must survive the rewrite: {on_disk}"
        );
        assert_eq!(
            on_disk.get("handwritten_note"),
            Some(&serde_json::json!("do not drop me"))
        );
        // Known fields are still updated and the path stays clean.
        let plan = on_disk["steps"]
            .as_array()
            .expect("steps array")
            .iter()
            .find(|s| s["id"] == "plan")
            .expect("plan step");
        assert_eq!(plan["status"], "done");
        assert!(
            !on_disk["path"].as_str().expect("path string").contains(r"\\?\"),
            "path leaked verbatim prefix: {}",
            on_disk["path"]
        );

        // set_audio_file preserves extras too.
        let updated = set_audio_file(&dir, "audio/mix.wav").expect("set audio");
        assert_eq!(updated.audio_file.as_deref(), Some("audio/mix.wav"));
        let on_disk2: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.join("project.json")).expect("reread project.json 2"),
        )
        .expect("parse on-disk 2");
        assert_eq!(on_disk2.get("handwritten_note"), Some(&serde_json::json!("do not drop me")));
        assert_eq!(on_disk2.get("audio_file"), Some(&serde_json::json!("audio/mix.wav")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_path_escape() {
        let root = Path::new("D:/tmp-root");
        assert!(safe_join(root, "../secret.txt").is_err());
        assert!(safe_join(root, "a/../../b").is_err());
        assert!(safe_join(root, "..\\secret.txt").is_err());
        assert!(safe_join(root, "a\\..\\..\\b").is_err());
        assert!(safe_join(root, "C:\\evil.txt").is_err());
        assert!(safe_join(root, "C:/evil.txt").is_err());
        assert!(safe_join(root, "./c:/evil.txt").is_err());
        assert!(safe_join(root, "scene.js").is_ok());
        assert_eq!(
            safe_join(root, "data/fp-edits.json").expect("nested ok"),
            root.join("data").join("fp-edits.json")
        );
        assert_eq!(
            safe_join(root, "./scene.js").expect("dot ok"),
            root.join("scene.js")
        );
    }

    #[test]
    fn sfx_library_ref_resolves_safely_and_rejects_escape() {
        let root = Path::new("D:/fxck-root");
        assert_eq!(
            resolve_library_ref(root, "@sfx/whoosh.wav").expect("sfx resolves"),
            root.join("assets").join("sfx").join("whoosh.wav")
        );
        assert_eq!(
            resolve_library_ref(root, "@music/bed.wav").expect("music resolves"),
            root.join("assets").join("music").join("bed.wav")
        );
        assert!(resolve_library_ref(root, "@sfx/../secret.txt").is_err());
        assert!(resolve_library_ref(root, "@sfx/../../secret.txt").is_err());
        assert!(resolve_library_ref(root, "@sfx/..\\secret.txt").is_err());
        assert!(resolve_library_ref(root, "@unknown/x.wav").is_err());
        assert!(resolve_library_ref(root, "@sfx/").is_err());
    }

    #[test]
    fn asset_extension_allowlist() {
        assert!(is_allowed_asset_path(Path::new("hero.PNG")));
        assert!(is_allowed_asset_path(Path::new("broll/clip1.mp4")));
        assert!(is_allowed_asset_path(Path::new("font.woff2")));
        assert!(!is_allowed_asset_path(Path::new("evil.exe")));
        assert!(!is_allowed_asset_path(Path::new("notes.txt")));
        assert!(!is_allowed_asset_path(Path::new("noext")));
    }

    #[test]
    fn project_creation_read_patch_and_steps() {
        let root_dir = temp_root("create");
        // Minimal style fixture inside the temp workspace root.
        let style_dir = root_dir.join("styles").join("test-style").join("template");
        fs::create_dir_all(&style_dir).expect("style template dir");
        fs::write(
            root_dir.join("styles/test-style/kit.json"),
            r#"{
              "id": "test-style",
              "name": "Test Style",
              "width": 540,
              "height": 960,
              "fps": 30,
              "duration_s": 5.0,
              "steps": [
                { "id": "plan", "label": "Plan it" },
                { "id": "render", "label": "Render it" }
              ]
            }"#,
        )
        .expect("kit.json");
        fs::write(style_dir.join("index.html"), "<html>hello world</html>\n").expect("index");
        fs::write(
            root_dir.join("styles/test-style/SKILL.md"),
            "# Test guide\n",
        )
        .expect("skill");

        let root = StudioRoot::new(&root_dir).expect("studio root");
        let meta = root.create_project("my-proj", "test-style").expect("create");
        assert_eq!(meta.name, "my-proj");
        assert_eq!(meta.style_id, "test-style");
        assert_eq!((meta.width, meta.height, meta.fps), (540, 960, 30));
        assert_eq!(meta.audio_file, None);
        assert_eq!(meta.steps.len(), 2);
        assert!(meta.steps.iter().all(|s| s.status == "pending"));

        // Duplicate creation is rejected.
        assert!(root.create_project("my-proj", "test-style").is_err());
        // Unknown style is rejected.
        assert!(root.create_project("other-proj", "no-such-style").is_err());

        let proj_dir = PathBuf::from(&meta.path);
        assert!(proj_dir.join("project.json").is_file());
        assert!(proj_dir.join("index.html").is_file());
        assert!(proj_dir.join("SKILL.md").is_file());

        // Read back through the inspected metadata and numbered reader.
        let inspected = root.inspect_project_dir(&proj_dir).expect("inspect");
        assert_eq!(inspected.name, "my-proj");
        let numbered = read_file_numbered(&proj_dir, "index.html", None, None)
            .expect("read numbered");
        assert!(numbered.contains("hello world"), "got: {numbered}");

        // Patch: unique snippet succeeds, missing/ambiguous snippets fail.
        patch_project_file(&proj_dir, "index.html", "hello world", "patched world")
            .expect("patch ok");
        let after = fs::read_to_string(proj_dir.join("index.html")).expect("reread");
        assert!(after.contains("patched world"));
        assert!(patch_project_file(&proj_dir, "index.html", "not present", "x").is_err());
        fs::write(proj_dir.join("dup.txt"), "same same\n").expect("dup fixture");
        assert!(patch_project_file(&proj_dir, "dup.txt", "same", "diff").is_err());
        // Path escape through the file APIs is rejected too.
        assert!(read_file_numbered(&proj_dir, "../secret.txt", None, None).is_err());
        assert!(write_project_file(&proj_dir, "../secret.txt", "x").is_err());

        // Step status updates persist to project.json.
        let updated = update_step_status(&proj_dir, "plan", "done").expect("step done");
        assert_eq!(
            updated.steps.iter().find(|s| s.id == "plan").expect("plan").status,
            "done"
        );
        let reread = root.inspect_project_dir(&proj_dir).expect("reinspect");
        assert_eq!(
            reread.steps.iter().find(|s| s.id == "plan").expect("plan").status,
            "done"
        );
        update_step_status(&proj_dir, "render", "in_progress").expect("step in progress");
        assert!(update_step_status(&proj_dir, "plan", "bogus").is_err());
        assert!(update_step_status(&proj_dir, "no-such-step", "done").is_err());

        let _ = fs::remove_dir_all(&root_dir);
    }

    #[test]
    fn edits_round_trip() {
        let dir = temp_root("edits");
        let mut edits = FpEdits::default();
        edits.colors.insert("#38bdf8".into(), "#ff0000".into());
        let mut layer = LayerEdit::default();
        layer.dx = 12.5;
        layer.dy = -4.0;
        layer.scale = 1.25;
        layer.opacity = 0.5;
        layer.hide = true;
        layer.colors.insert("bg".into(), "#112233".into());
        edits.layers.insert("headline".into(), layer);

        save_edits(&dir, &edits).expect("save edits");
        let loaded = read_edits(&dir).expect("read edits");
        assert_eq!(loaded.colors.get("#38bdf8").map(String::as_str), Some("#ff0000"));
        let loaded_layer = loaded.layers.get("headline").expect("layer");
        assert_eq!(loaded_layer.dx, 12.5);
        assert_eq!(loaded_layer.dy, -4.0);
        assert_eq!(loaded_layer.scale, 1.25);
        assert_eq!(loaded_layer.opacity, 0.5);
        assert!(loaded_layer.hide);
        assert_eq!(loaded_layer.colors.get("bg").map(String::as_str), Some("#112233"));

        // Missing file reads as defaults.
        let empty_dir = temp_root("edits-empty");
        let fresh = read_edits(&empty_dir).expect("read missing edits");
        assert!(fresh.layers.is_empty() && fresh.colors.is_empty());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&empty_dir);
    }

    #[test]
    fn layer_edit_default_preserves_visible_scale_and_opacity() {
        let d = LayerEdit::default();
        assert_eq!(d.scale, 1.0);
        assert_eq!(d.opacity, 1.0);
        assert_eq!(d.dx, 0.0);
        assert_eq!(d.dy, 0.0);
        assert!(!d.hide);
        assert!(d.colors.is_empty());

        // Partial JSON omitting scale/opacity must also default visibly.
        let partial: LayerEdit =
            serde_json::from_str(r#"{ "dx": 25.0 }"#).expect("partial layer edit");
        assert_eq!(partial.dx, 25.0);
        assert_eq!(partial.scale, 1.0);
        assert_eq!(partial.opacity, 1.0);
    }

    #[test]
    fn annotations_round_trip() {
        let dir = temp_root("annotations");
        assert!(read_annotations(&dir).expect("empty").is_empty());

        let first = add_annotation(&dir, 1.5, 0.25, 0.5, 0.1, "fix this".into(), Some("headline".into()))
            .expect("add first");
        let second = add_annotation(&dir, 4.2, 0.8, 0.9, 0.05, "note two".into(), None)
            .expect("add second");
        assert_ne!(first.id, second.id);
        assert!(!first.id.is_empty());

        let list = read_annotations(&dir).expect("read annotations");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].note, "fix this");
        assert_eq!(list[0].layer_hint.as_deref(), Some("headline"));
        assert_eq!(list[1].time_s, 4.2);
        assert!(!list[0].resolved);

        save_annotations(&dir, &[]).expect("clear annotations");
        assert!(read_annotations(&dir).expect("after clear").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_file_defaults_and_resolution() {
        // Missing field deserializes to None (backwards compatible).
        let without: ProjectMeta = serde_json::from_str(
            r#"{
              "name": "legacy", "path": "p", "style_id": "custom",
              "width": 1080, "height": 1920, "fps": 30, "duration_s": 10.0,
              "entry_html": "index.html", "steps": []
            }"#,
        )
        .expect("legacy meta");
        assert_eq!(without.audio_file, None);

        let dir = temp_root("audio");
        let mut meta = sample_meta(&dir);
        assert_eq!(resolve_audio_file(&dir, &meta), None);

        // Auto-detection finds audio/mix.wav, then mix.mp3.
        fs::create_dir_all(dir.join("audio")).expect("audio dir");
        fs::write(dir.join("audio/mix.mp3"), b"fake mp3").expect("mp3 fixture");
        assert_eq!(
            resolve_audio_file(&dir, &meta),
            Some(dir.join("audio/mix.mp3"))
        );
        fs::write(dir.join("audio/mix.wav"), b"fake wav").expect("wav fixture");
        assert_eq!(
            resolve_audio_file(&dir, &meta),
            Some(dir.join("audio/mix.wav"))
        );

        // An explicit existing audio_file wins over auto-detection.
        fs::write(dir.join("voice.wav"), b"voice").expect("voice fixture");
        meta.audio_file = Some("voice.wav".into());
        assert_eq!(
            resolve_audio_file(&dir, &meta),
            Some(dir.join("voice.wav"))
        );

        // An explicit-but-missing audio_file falls back to auto-detection.
        meta.audio_file = Some("missing.wav".into());
        assert_eq!(
            resolve_audio_file(&dir, &meta),
            Some(dir.join("audio/mix.wav"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ceil_1dp_and_set_project_duration() {
        assert_eq!(ceil_1dp(11.901), 12.0);
        assert_eq!(ceil_1dp(11.9), 11.9);
        assert_eq!(ceil_1dp(10.71), 10.8);
        assert_eq!(ceil_1dp(0.0), 0.0);
        assert_eq!(ceil_1dp(-2.5), 0.0);
        assert_eq!(ceil_1dp(f64::NAN), 0.0);

        let dir = temp_root("duration");
        let mut meta = sample_meta(&dir);
        meta.extra.insert(
            "custom_external_field".into(),
            serde_json::json!({ "keep": 7 }),
        );
        fs::write(
            dir.join("project.json"),
            serde_json::to_string_pretty(&meta).expect("write meta"),
        )
        .expect("write project.json");
        let updated = set_project_duration(&dir, ceil_1dp(11.901)).expect("set duration");
        assert_eq!(updated.duration_s, 12.0);
        let on_disk: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.join("project.json")).expect("reread"),
        )
        .expect("parse on-disk");
        assert_eq!(on_disk["duration_s"], serde_json::json!(12.0));
        assert_eq!(on_disk["custom_external_field"], serde_json::json!({ "keep": 7 }));
        assert!(!on_disk["path"].as_str().expect("path").contains(r"\\?\"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_initial_project_scaffolds_on_empty_workspace() {
        let root_dir = temp_root("ensure-initial");
        // Minimal kinetic-short fixture: a fresh root has styles/ but
        // zero projects, exactly like a first portable-bundle boot.
        let style_dir = root_dir.join("styles/kinetic-short/template");
        fs::create_dir_all(&style_dir).expect("style template dir");
        fs::write(
            root_dir.join("styles/kinetic-short/kit.json"),
            r#"{
              "id": "kinetic-short",
              "name": "Kinetic Short",
              "width": 1080,
              "height": 1920,
              "fps": 30,
              "duration_s": 10.0,
              "steps": [
                { "id": "plan", "label": "Plan it" }
              ]
            }"#,
        )
        .expect("kit.json");
        fs::write(style_dir.join("index.html"), "<html>starter</html>\n").expect("index");
        fs::write(
            root_dir.join("styles/kinetic-short/SKILL.md"),
            "# Starter guide\n",
        )
        .expect("skill");

        let root = StudioRoot::new(&root_dir).expect("studio root");
        assert!(
            root.list_projects().expect("list projects").is_empty(),
            "fresh workspace must start with zero projects"
        );

        // (a) Zero projects + a style available: auto-scaffold.
        let created = root
            .ensure_initial_project("demo-short")
            .expect("ensure_initial_project scaffolds");
        assert_eq!(
            created.file_name().and_then(|s| s.to_str()),
            Some("demo-short")
        );
        assert!(
            created.join("index.html").is_file(),
            "scaffolded project must contain index.html: {}",
            created.display()
        );
        assert!(
            created.join("project.json").is_file(),
            "scaffolded project must contain project.json: {}",
            created.display()
        );
        let meta = root.inspect_project_dir(&created).expect("inspect scaffolded");
        assert_eq!(meta.name, "demo-short");
        assert_eq!(meta.style_id, "kinetic-short");

        // (b) A project now exists: it is returned as-is, never
        // overwritten, and no second project is created.
        fs::write(created.join("index.html"), "<html>do not overwrite</html>\n")
            .expect("sentinel content");
        let again = root
            .ensure_initial_project("demo-short")
            .expect("ensure returns existing preferred project");
        assert_eq!(again, created);
        assert_eq!(
            fs::read_to_string(created.join("index.html")).expect("reread index"),
            "<html>do not overwrite</html>\n"
        );
        let other = root
            .ensure_initial_project("another-name")
            .expect("ensure returns first existing project");
        assert_eq!(other, created);
        assert!(
            !root.projects_dir.join("another-name").exists(),
            "existing project must win over a new preferred name"
        );

        // Zero styles either: fall back to the preferred path untouched.
        let bare_dir = temp_root("ensure-initial-bare");
        let bare = StudioRoot::new(&bare_dir).expect("bare studio root");
        let fallback = bare
            .ensure_initial_project("demo-short")
            .expect("fallback path");
        assert_eq!(fallback, bare.projects_dir.join("demo-short"));
        assert!(!fallback.exists());

        let _ = fs::remove_dir_all(&root_dir);
        let _ = fs::remove_dir_all(&bare_dir);
    }

    #[test]
    fn studio_key_persists_and_merge_preserves_existing_servers() {
        let dir = temp_root("studio-key");
        let k1 = ensure_studio_key(&dir);
        let k2 = ensure_studio_key(&dir);
        assert!(k1.starts_with("fxck_live_"));
        assert_eq!(k1, k2);

        let existing = r#"{
          "mcpServers": {
            "other-tool": { "command": "node", "args": ["server.js"] }
          },
          "theme": "dark"
        }"#;
        let args = vec!["--root".into(), "D:\\studio".into(), "serve".into()];
        let merged = merge_mcp_server_config(Some(existing), "fxckstudio.exe", &args)
            .expect("merge succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&merged).expect("valid json");
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["other-tool"]["command"], "node");
        assert_eq!(parsed["mcpServers"]["fxckstudio"]["command"], "fxckstudio.exe");

        // Fresh/empty config creates mcpServers cleanly.
        let fresh = merge_mcp_server_config(None, "fxckstudio.exe", &args).expect("fresh");
        let parsed_fresh: serde_json::Value = serde_json::from_str(&fresh).expect("valid");
        assert_eq!(parsed_fresh["mcpServers"]["fxckstudio"]["command"], "fxckstudio.exe");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_snapshots_and_annotation_edit_delete() {
        let dir = temp_root("undo-annos");
        fs::write(dir.join("scene.js"), "const v = 1;").expect("v1");
        record_undo_snapshot(&dir, "scene.js", "AI patch scene.js");
        fs::write(dir.join("scene.js"), "const v = 2;").expect("v2");
        assert_eq!(list_undo_snapshots(&dir).len(), 1);
        let (entry, rem) = pop_undo_snapshot(&dir).expect("pop").expect("entry");
        assert_eq!(entry.rel_path, "scene.js");
        assert_eq!(rem, 0);
        assert_eq!(fs::read_to_string(dir.join("scene.js")).unwrap(), "const v = 1;");

        let a = add_annotation(&dir, 1.0, 0.5, 0.5, 0.1, "initial".into(), None).expect("add");
        let upd = update_annotation(&dir, &a.id, Some("edited".into()), Some(true))
            .expect("upd")
            .expect("found");
        assert_eq!(upd.note, "edited");
        assert!(upd.resolved);
        assert!(delete_annotation(&dir, &a.id).expect("del"));
        assert!(read_annotations(&dir).expect("empty").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_project_clones_assets_and_skips_out_dir() {
        let root_dir = temp_root("dup-proj");
        let projects_dir = root_dir.join("projects");
        let styles_dir = root_dir.join("styles");
        fs::create_dir_all(&projects_dir).unwrap();
        fs::create_dir_all(&styles_dir).unwrap();

        let src = projects_dir.join("alpha");
        fs::create_dir_all(src.join("out")).unwrap();
        fs::create_dir_all(src.join("data")).unwrap();
        fs::write(
            src.join("project.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "name": "alpha",
                "path": clean_path_string(&src),
                "style_id": "demo",
                "width": 1080,
                "height": 1920,
                "fps": 30,
                "duration_s": 10.0,
                "entry_html": "index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(src.join("index.html"), "<h1>Alpha</h1>").unwrap();
        fs::write(src.join("data/words.json"), "[]").unwrap();
        fs::write(src.join("out/alpha.mp4"), "fake-mp4").unwrap();

        let root = StudioRoot::new(root_dir.clone()).unwrap();
        let cloned = root.duplicate_project("alpha", "Beta Cut!").unwrap();
        assert_eq!(cloned.name, "beta-cut");
        let dest = projects_dir.join("beta-cut");
        assert!(dest.join("index.html").is_file());
        assert!(dest.join("data/words.json").is_file());
        assert!(!dest.join("out/alpha.mp4").exists());
        assert!(root.duplicate_project("alpha", "Beta Cut!").is_err());

        let _ = fs::remove_dir_all(&root_dir);
    }
}

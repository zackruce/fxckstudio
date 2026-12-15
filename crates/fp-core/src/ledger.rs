//! Persistent production ledger (`.fxckstudio/runs.jsonl`).
//!
//! Records every render, QA audit, voice synthesis, audio mix, caption export,
//! and autonomous production run so both the Studio UI and external automation
//! can inspect historical performance, QA pass rates, and output artifacts.

use crate::CoreResult;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LEDGER_ENTRIES: usize = 500;

fn ledger_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// One recorded production event in the workspace ledger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunRecord {
    pub id: String,
    pub timestamp: String,
    pub kind: String,
    pub project: String,
    pub status: String,
    pub duration_ms: u64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    #[serde(default)]
    pub meta: Value,
}

/// Aggregated statistics across ledger runs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunSummary {
    pub total: usize,
    pub ok_count: usize,
    pub error_count: usize,
    pub render_count: usize,
    pub avg_render_ms: Option<u64>,
    pub qa_total: usize,
    pub qa_passed: usize,
    pub qa_pass_rate: Option<f64>,
    pub by_kind: BTreeMap<String, usize>,
}

impl RunRecord {
    /// Construct a new timestamped ledger record with a fresh UUID.
    pub fn new(
        kind: impl Into<String>,
        project: impl Into<String>,
        status: impl Into<String>,
        duration_ms: u64,
        summary: impl Into<String>,
        artifact_path: Option<String>,
        meta: Value,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: Utc::now().to_rfc3339(),
            kind: kind.into(),
            project: project.into(),
            status: status.into(),
            duration_ms,
            summary: summary.into(),
            artifact_path,
            meta,
        }
    }
}

/// Path to the workspace JSONL production ledger.
pub fn ledger_path(root_dir: &Path) -> PathBuf {
    root_dir.join(".fxckstudio").join("runs.jsonl")
}

fn read_all_runs(root_dir: &Path) -> Vec<RunRecord> {
    let path = ledger_path(root_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            serde_json::from_str::<RunRecord>(trimmed).ok()
        })
        .collect()
}

/// Append a production run to `.fxckstudio/runs.jsonl`, pruning older entries
/// beyond `MAX_LEDGER_ENTRIES` to keep the ledger bounded.
pub fn record_run(root_dir: &Path, entry: RunRecord) -> CoreResult<RunRecord> {
    let _guard = ledger_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = ledger_path(root_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut all = read_all_runs(root_dir);
    all.push(entry.clone());
    if all.len() > MAX_LEDGER_ENTRIES {
        let drop_n = all.len() - MAX_LEDGER_ENTRIES;
        all.drain(0..drop_n);
    }
    let mut out = String::new();
    for item in &all {
        if let Ok(line) = serde_json::to_string(item) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    let tmp = path.with_extension(format!("jsonl.{}.tmp", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, out)?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&path);
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    Ok(entry)
}

/// List recorded runs newest-first, with optional project/kind filters and limit.
pub fn list_runs(
    root_dir: &Path,
    project: Option<&str>,
    kind: Option<&str>,
    limit: usize,
) -> Vec<RunRecord> {
    let cap = limit.clamp(1, MAX_LEDGER_ENTRIES);
    let proj_filter = project.map(str::trim).filter(|s| !s.is_empty());
    let kind_filter = kind.map(str::trim).filter(|s| !s.is_empty());

    read_all_runs(root_dir)
        .into_iter()
        .rev()
        .filter(|r| {
            proj_filter
                .map(|p| r.project.eq_ignore_ascii_case(p))
                .unwrap_or(true)
        })
        .filter(|r| {
            kind_filter
                .map(|k| r.kind.eq_ignore_ascii_case(k))
                .unwrap_or(true)
        })
        .take(cap)
        .collect()
}

/// Compute aggregate performance and QA metrics over a slice of runs.
pub fn summarize_runs(runs: &[RunRecord]) -> RunSummary {
    let mut ok_count = 0usize;
    let mut error_count = 0usize;
    let mut render_count = 0usize;
    let mut render_ms_sum = 0u64;
    let mut qa_total = 0usize;
    let mut qa_passed = 0usize;
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();

    for r in runs {
        if r.status.eq_ignore_ascii_case("ok") {
            ok_count += 1;
        } else {
            error_count += 1;
        }
        *by_kind.entry(r.kind.clone()).or_insert(0) += 1;
        if r.kind == "render" && r.status == "ok" {
            render_count += 1;
            render_ms_sum = render_ms_sum.saturating_add(r.duration_ms);
        }
        if r.kind == "qa" {
            qa_total += 1;
            if r.meta.get("passed").and_then(|v| v.as_bool()).unwrap_or(false) {
                qa_passed += 1;
            }
        }
    }

    let avg_render_ms = if render_count > 0 {
        Some(render_ms_sum / render_count as u64)
    } else {
        None
    };
    let qa_pass_rate = if qa_total > 0 {
        Some((qa_passed as f64 / qa_total as f64) * 100.0)
    } else {
        None
    };

    RunSummary {
        total: runs.len(),
        ok_count,
        error_count,
        render_count,
        avg_render_ms,
        qa_total,
        qa_passed,
        qa_pass_rate,
        by_kind,
    }
}

/// Clear all recorded runs from the workspace ledger, returning the number removed.
pub fn clear_runs(root_dir: &Path) -> CoreResult<usize> {
    let _guard = ledger_lock().lock().unwrap_or_else(|e| e.into_inner());
    let count = read_all_runs(root_dir).len();
    let path = ledger_path(root_dir);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_ledger_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "fp-ledger-test-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn ledger_records_filters_summarizes_and_clears() {
        let root = temp_ledger_root("basic");

        record_run(
            &root,
            RunRecord::new(
                "render",
                "demo-short",
                "ok",
                2100,
                "Rendered 540x960 via h264_nvenc",
                Some("out/demo-short.mp4".into()),
                json!({ "encoder": "h264_nvenc" }),
            ),
        )
        .unwrap();
        record_run(
            &root,
            RunRecord::new(
                "qa",
                "demo-short",
                "ok",
                450,
                "QA passed (-15.0 LUFS)",
                Some("out/demo-short.mp4".into()),
                json!({ "passed": true, "lufs": -15.0 }),
            ),
        )
        .unwrap();
        record_run(
            &root,
            RunRecord::new(
                "render",
                "other-short",
                "ok",
                1900,
                "Rendered 540x960 via h264_nvenc",
                None,
                json!({}),
            ),
        )
        .unwrap();
        record_run(
            &root,
            RunRecord::new(
                "qa",
                "other-short",
                "error",
                300,
                "QA failed (black span)",
                None,
                json!({ "passed": false }),
            ),
        )
        .unwrap();

        let all = list_runs(&root, None, None, 50);
        assert_eq!(all.len(), 4);
        // Newest-first ordering
        assert_eq!(all[0].project, "other-short");
        assert_eq!(all[0].kind, "qa");
        assert_eq!(all[3].project, "demo-short");
        assert_eq!(all[3].kind, "render");

        // Project + kind filters
        let demo_only = list_runs(&root, Some("demo-short"), None, 50);
        assert_eq!(demo_only.len(), 2);
        let renders_only = list_runs(&root, None, Some("render"), 50);
        assert_eq!(renders_only.len(), 2);

        // Summary metrics
        let summary = summarize_runs(&all);
        assert_eq!(summary.total, 4);
        assert_eq!(summary.ok_count, 3);
        assert_eq!(summary.error_count, 1);
        assert_eq!(summary.render_count, 2);
        assert_eq!(summary.avg_render_ms, Some(2000));
        assert_eq!(summary.qa_total, 2);
        assert_eq!(summary.qa_passed, 1);
        assert_eq!(summary.qa_pass_rate, Some(50.0));

        // Clear
        let cleared = clear_runs(&root).unwrap();
        assert_eq!(cleared, 4);
        assert!(list_runs(&root, None, None, 50).is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}

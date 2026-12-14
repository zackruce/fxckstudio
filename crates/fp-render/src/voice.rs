//! Zero-API-key spoken narration: local Qwen3-TTS (`Aiden`) neural
//! voice with word-level alignment, or the Windows SAPI speech stack.
//!
//! [`generate_voice`] drives `System.Speech` from PowerShell, captures
//! a `SpeakProgress` event per spoken word, converts the raw SAPI WAV
//! to clean 48 kHz stereo `pcm_s16le` with FFmpeg, and writes exact
//! word-level timings (`[{word, start, end}, ...]`) — the schema
//! `styles/story-card/template/scene.js` consumes for synced captions.
//!
//! [`generate_voice_dispatch`] routes `backend: "qwen3"` to a warm
//! [`QwenTtsPool`] daemon (`tools/tts/qwen3_tts.py` in `.venv-tts`,
//! model hot in VRAM across calls, faster-whisper word alignment);
//! `backend: "auto"` prefers Qwen3 when the env exists and falls back
//! transparently to SAPI on portable installs without it.
//! Timing derivation ([`build_word_timings`], [`rescale_sapi_events`],
//! [`parse_sapi_result`], [`align_script_to_whisper`]) is pure so every
//! edge case is unit-tested without spawning a synthesizer.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::Mutex;
use super::{kill_process_tree, RenderError, RenderResult};

/// Everything [`generate_voice`] needs: the script plus already
/// resolved output paths (the MCP layer resolves project-relative
/// defaults such as `audio/voice.wav` and `data/words.json`).
#[derive(Debug, Clone)]
pub struct VoiceRequest {
    pub text: String,
    pub voice_name: Option<String>,
    /// SAPI rate, clamped to `-5..=5` (0 = normal speed).
    pub rate: i32,
    pub out_wav: PathBuf,
    /// Word-timings JSON target; `None` derives
    /// `<project>/data/words.json` from `out_wav`.
    pub out_words_json: Option<PathBuf>,
    /// `"auto"` (default) | `"qwen3"` | `"sapi"`. `"auto"` uses Qwen3
    /// when `<root>/.venv-tts` + `tools/tts/qwen3_tts.py` exist, else SAPI.
    pub backend: String,
    /// Qwen3 speaker (alias of `voice_name`); default `"Aiden"`.
    pub speaker: Option<String>,
    /// Qwen3 language; default `"English"`.
    pub language: String,
    /// Optional Qwen3 delivery instruction (e.g. shorts storyteller).
    pub instruct: Option<String>,
    /// Studio root for `.venv-tts` / `tools/tts` / `.cache/hf` lookup.
    pub studio_root: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceReport {
    pub output_path: String,
    pub words_path: Option<String>,
    pub duration_s: f64,
    pub word_count: usize,
    pub voice_used: String,
    pub backend: String,
    pub elapsed_ms: u128,
    /// Qwen3 model id actually used (`None` on the SAPI backend).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Synthesis device (`"cuda:0"` / `"cpu"`), Qwen3 backend only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Normalized Qwen3 speaker (e.g. `"Aiden"`), Qwen3 backend only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    /// Auto-generated sibling SubRip (`data/captions.srt`) path when captions were written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub srt_path: Option<String>,
}

/// One spoken word with contiguous `[start, end]` seconds — the exact
/// per-entry schema of `data/words.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WordTiming {
    pub word: String,
    pub start: f64,
    pub end: f64,
}

/// One raw SAPI `SpeakProgress` capture: word text, its
/// `AudioPosition.TotalSeconds`, and character offset in the script.
#[derive(Debug, Clone, PartialEq)]
pub struct SapiWordEvent {
    pub word: String,
    pub start_s: f64,
    pub char_pos: usize,
}

/// Parsed PowerShell/SAPI output: the installed voice actually used
/// plus every word event.
#[derive(Debug, Clone, PartialEq)]
pub struct SapiResult {
    pub voice_used: Option<String>,
    pub events: Vec<SapiWordEvent>,
}

/// Clamp a requested SAPI rate to the supported `-5..=5` range.
pub fn clamp_voice_rate(rate: i32) -> i32 {
    rate.clamp(-5, 5)
}

/// Whether the local Qwen3-TTS environment is installed under `root`:
/// both `.venv-tts/Scripts/python.exe` and `tools/tts/qwen3_tts.py`.
pub fn qwen3_available(studio_root: &Path) -> bool {
    studio_root.join(".venv-tts").join("Scripts").join("python.exe").is_file()
        && studio_root.join("tools").join("tts").join("qwen3_tts.py").is_file()
}

/// Resolve a requested voice backend to `"qwen3"` or `"sapi"`.
/// `"auto"` (and empty) prefers Qwen3 when [`qwen3_available`], else
/// falls back to SAPI so portable bundles work without `.venv-tts`.
/// Explicit `"qwen3"`/`"qwen"`/`"qwen3-tts"` resolve to Qwen3 (callers
/// error clearly when the env is missing); anything else is SAPI.
pub fn resolve_voice_backend(requested: &str, studio_root: &Path) -> &'static str {
    match requested.trim().to_ascii_lowercase().as_str() {
        "qwen3" | "qwen" | "qwen3-tts" | "qwen3_tts" => "qwen3",
        "sapi" | "windows-sapi" => "sapi",
        "" | "auto" => {
            if qwen3_available(studio_root) { "qwen3" } else { "sapi" }
        }
        _ => "sapi",
    }
}

/// Normalize the Qwen3 speaker: first non-empty of `speaker`,
/// `voice_name`; `"Aiden"` when missing/blank/`"default"` (any case),
/// with canonical `"Aiden"` casing for the `aiden` speaker.
pub fn normalize_qwen_speaker(speaker: Option<&str>, voice_name: Option<&str>) -> String {
    let raw = [speaker, voice_name]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty());
    match raw {
        None => "Aiden".to_string(),
        Some(s) if s.eq_ignore_ascii_case("default") => "Aiden".to_string(),
        Some(s) if s.eq_ignore_ascii_case("aiden") => "Aiden".to_string(),
        Some(s) => s.to_string(),
    }
}

/// Normalize the Qwen3 language: trimmed value or `"English"`.
pub fn normalize_qwen_language(language: Option<&str>) -> String {
    language
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "English".to_string())
}

/// Lowercase alphanumeric token used for script/whisper matching, so
/// punctuation and casing differences never break alignment.
fn normalize_token(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Align exact script words onto measured (whisper) word timings.
///
/// Lookahead match on normalized tokens anchors script words
/// to real spoken times; unmatched script words interpolate between
/// neighbouring anchors (edges use `0` / `duration_s`). The result is
/// contiguous `[{word, start, end}]` with words faithful to the script.
/// Empty whisper timings fall back to evenly spaced timings.
pub fn align_script_to_whisper(
    script: &str,
    whisper: &[WordTiming],
    duration_s: f64,
) -> Vec<WordTiming> {
    let script_words: Vec<&str> = script.split_whitespace().collect();
    if script_words.is_empty() {
        return Vec::new();
    }
    let whisper_words: Vec<WordTiming> = whisper
        .iter()
        .filter(|w| !normalize_token(&w.word).is_empty())
        .cloned()
        .collect();
    if whisper_words.is_empty() {
        return fallback_even_timings(script, duration_s);
    }
    let mut anchors: Vec<Option<f64>> = vec![None; script_words.len()];
    let mut j = 0usize;
    for (i, sw) in script_words.iter().enumerate() {
        let want = normalize_token(sw);
        // Look ahead up to 3 whisper words for this script word. A
        // script word missing from ASR must not consume the anchors
        // of later script words, so unmatched words do not advance j.
        let lookahead_end = (j + 3).min(whisper_words.len());
        if let Some(k) = (j..lookahead_end)
            .find(|&k| normalize_token(&whisper_words[k].word) == want)
        {
            anchors[i] = Some(whisper_words[k].start);
            j = k + 1;
        }
    }
    let dur = if duration_s.is_finite() && duration_s > 0.0 {
        duration_s
    } else {
        whisper_words.last().map(|w| w.end).unwrap_or(0.0)
    };
    let starts: Vec<f64> = (0..script_words.len())
        .map(|i| {
            if let Some(s) = anchors[i] {
                return s;
            }
            let prev = (0..i).rev().find_map(|k| anchors[k].map(|v| (k, v)));
            let next = (i + 1..script_words.len()).find_map(|k| anchors[k].map(|v| (k, v)));
            match (prev, next) {
                (Some((pi, ps)), Some((ni, ns))) => {
                    ps + (ns - ps) * ((i - pi) as f64 / (ni - pi) as f64)
                }
                (Some((pi, ps)), None) => {
                    let span = dur - ps;
                    if span > 0.0 && pi < script_words.len() - 1 {
                        ps + span * ((i - pi) as f64 / (script_words.len() - pi) as f64)
                    } else {
                        ps
                    }
                }
                (None, Some((ni, ns))) => {
                    if ni > 0 { ns * (i as f64 / ni as f64) } else { ns }
                }
                (None, None) => {
                    // No token matched at all: even spacing by index.
                    (i as f64) * dur / script_words.len().max(1) as f64
                }
            }
        })
        .collect();
    let events: Vec<SapiWordEvent> = script_words
        .iter()
        .zip(starts.iter())
        .map(|(w, s)| SapiWordEvent {
            word: (*w).to_string(),
            start_s: *s,
            char_pos: 0,
        })
        .collect();
    build_word_timings(&events, dur)
}

/// Parsed `/synthesize` response from the Qwen3-TTS daemon (or the
/// one-shot CLI's final stdout JSON line).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct QwenDaemonReport {
    #[serde(default)]
    pub output_path: String,
    #[serde(default)]
    pub words_path: String,
    #[serde(default)]
    pub duration_s: f64,
    #[serde(default)]
    pub word_count: usize,
    #[serde(default)]
    pub voice_used: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub elapsed_ms: u128,
}

/// Parse a Qwen3 daemon report, scanning trailing lines so incidental
/// log chatter around the JSON does not break parsing.
pub fn parse_qwen_report(text: &str) -> RenderResult<QwenDaemonReport> {
    let trimmed = text.trim();
    let mut candidates: Vec<&str> = vec![trimmed];
    for line in text.lines().rev() {
        let line = line.trim();
        if !line.is_empty() && line != trimmed {
            candidates.push(line);
        }
    }
    for candidate in candidates {
        if let Ok(value) = serde_json::from_str::<QwenDaemonReport>(candidate) {
            if !value.output_path.is_empty() || value.word_count > 0 {
                return Ok(value);
            }
        }
    }
    Err(RenderError::Ffmpeg(format!(
        "voice_generate: failed to parse Qwen3-TTS report: {}",
        trimmed.chars().take(300).collect::<String>()
    )))
}

/// Minimal HTTP/1.1 JSON client for the loopback Qwen3 daemon
/// (`Connection: close`, no external HTTP-client dependency).
async fn http_json_request(
    base_url: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
) -> RenderResult<serde_json::Value> {
    let authority = base_url
        .trim()
        .strip_prefix("http://")
        .unwrap_or(base_url.trim())
        .trim_end_matches('/');
    let mut stream = tokio::net::TcpStream::connect(authority).await.map_err(|e| {
        RenderError::Ffmpeg(format!("voice_generate: cannot reach Qwen3-TTS daemon at {base_url}: {e}"))
    })?;
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, resp_body) = match text.find("\r\n\r\n") {
        Some(idx) => (&text[..idx], &text[idx + 4..]),
        None => (text.as_str(), ""),
    };
    let status: u32 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(RenderError::Ffmpeg(format!(
            "voice_generate: Qwen3-TTS daemon {method} {path} -> HTTP {status}: {}",
            resp_body.chars().take(400).collect::<String>()
        )));
    }
    serde_json::from_str(resp_body).map_err(|e| {
        RenderError::Ffmpeg(format!("voice_generate: invalid daemon JSON for {method} {path}: {e}"))
    })
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Build contiguous word intervals from SAPI start times: each word
/// ends where the next begins, and the final word ends at
/// `duration_s`. Starts are clamped into `[0, duration_s]` and forced
/// monotonic (equal, overlapping, or regressing SAPI offsets collapse
/// to zero-length intervals instead of negative durations).
pub fn build_word_timings(events: &[SapiWordEvent], duration_s: f64) -> Vec<WordTiming> {
    let dur = if duration_s.is_finite() && duration_s > 0.0 {
        duration_s
    } else {
        0.0
    };
    let mut words: Vec<String> = Vec::new();
    let mut starts: Vec<f64> = Vec::new();
    for ev in events {
        let word = ev.word.trim();
        if word.is_empty() {
            continue;
        }
        let mut start = ev.start_s;
        if !start.is_finite() || start < 0.0 {
            start = 0.0;
        }
        if dur > 0.0 && start > dur {
            start = dur;
        }
        if let Some(prev) = starts.last() {
            if start < *prev {
                start = *prev;
            }
        }
        words.push(word.to_string());
        starts.push(start);
    }
    let mut timings = Vec::with_capacity(words.len());
    for (i, word) in words.into_iter().enumerate() {
        let start = starts[i];
        let mut end = if i + 1 < starts.len() { starts[i + 1] } else { dur };
        if end < start {
            end = start;
        }
        if dur > 0.0 && end > dur {
            end = dur;
        }
        timings.push(WordTiming {
            word,
            start: round3(start),
            end: round3(end),
        });
    }
    timings
}

/// Evenly spaced timings from plain script words (fallback when SAPI
/// fires no word events): word `i` of `n` spans `[i*dur/n, (i+1)*dur/n]`.
pub fn fallback_even_timings(text: &str, duration_s: f64) -> Vec<WordTiming> {
    let events: Vec<SapiWordEvent> = text
        .split_whitespace()
        .enumerate()
        .map(|(i, w)| SapiWordEvent {
            word: w.to_string(),
            start_s: if duration_s > 0.0 {
                (i as f64) * duration_s / (text.split_whitespace().count().max(1) as f64)
            } else {
                0.0
            },
            char_pos: 0,
        })
        .collect();
    build_word_timings(&events, duration_s)
}

/// Rescale SAPI `AudioPosition` starts onto the real WAV timeline.
///
/// Measured on Windows voices, `AudioPosition.TotalSeconds` advances
/// roughly 1.27x faster than the audio written to disk (at both rate
/// 0 and rate 1), so raw positions overrun the file: the last word of
/// an 11.9s WAV reports a 14.5s start. The overrun factor is uniform,
/// so estimating the prompt-stream end (`last start + last interval`)
/// and scaling every start by `duration / prompt_end` self-calibrates
/// on voices where positions are already exact (factor ~1) and fixes
/// voices where they are not. Positions are never stretched (factor
/// clamped to `<= 1.0`), and inputs with fewer than two events or a
/// non-positive duration pass through unchanged.
pub fn rescale_sapi_events(events: &[SapiWordEvent], duration_s: f64) -> Vec<SapiWordEvent> {
    if events.len() < 2 || !duration_s.is_finite() || duration_s <= 0.0 {
        return events.to_vec();
    }
    let last = &events[events.len() - 1];
    let prev = &events[events.len() - 2];
    let mut last_interval = last.start_s - prev.start_s;
    if !last_interval.is_finite() || last_interval <= 0.0 {
        // Fall back to the median positive interval.
        let mut intervals: Vec<f64> = events
            .windows(2)
            .map(|w| w[1].start_s - w[0].start_s)
            .filter(|d| d.is_finite() && *d > 0.0)
            .collect();
        if intervals.is_empty() {
            return events.to_vec();
        }
        intervals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        last_interval = intervals[intervals.len() / 2];
    }
    let prompt_end = last.start_s + last_interval;
    if !prompt_end.is_finite() || prompt_end <= duration_s || prompt_end <= 0.0 {
        return events.to_vec();
    }
    let factor = (duration_s / prompt_end).clamp(0.1, 1.0);
    events
        .iter()
        .map(|ev| SapiWordEvent {
            word: ev.word.clone(),
            start_s: ev.start_s * factor,
            char_pos: ev.char_pos,
        })
        .collect()
}

fn event_from_value(v: &serde_json::Value) -> Option<SapiWordEvent> {
    let obj = v.as_object()?;
    let pick_str = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(|x| x.as_str()))
            .map(|s| s.to_string())
    };
    let pick_f64 = |keys: &[&str]| -> Option<f64> {
        keys.iter().find_map(|k| {
            obj.get(*k).and_then(|x| match x {
                serde_json::Value::Number(n) => n.as_f64(),
                serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            })
        })
    };
    let word = pick_str(&["word", "Word", "text", "Text"])?.trim().to_string();
    if word.is_empty() {
        return None;
    }
    let start_s = pick_f64(&[
        "start_s",
        "startS",
        "start",
        "audio_position_s",
        "AudioPosition",
        "position_s",
    ])
    .unwrap_or(0.0);
    let char_pos = pick_f64(&["char_pos", "character_position", "CharacterPosition"])
        .map(|n| if n > 0.0 { n as usize } else { 0 })
        .unwrap_or(0);
    Some(SapiWordEvent { word, start_s, char_pos })
}

fn events_from_array(arr: &[serde_json::Value]) -> Vec<SapiWordEvent> {
    arr.iter().filter_map(event_from_value).collect()
}

/// Parse the wrapper/array JSON the PowerShell SAPI backend prints.
/// Accepts `{voice, events:[...]}`, a bare `[{...}, ...]` array, or a
/// single event object, scanning trailing lines so incidental
/// PowerShell chatter before the JSON does not break parsing.
pub fn parse_sapi_result(stdout: &str) -> RenderResult<SapiResult> {
    let trimmed = stdout.trim();
    let mut candidates: Vec<&str> = vec![trimmed];
    for line in stdout.lines().rev() {
        let line = line.trim();
        if !line.is_empty() && line != trimmed {
            candidates.push(line);
        }
    }
    for candidate in candidates {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate) else {
            continue;
        };
        match &value {
            serde_json::Value::Object(obj) => {
                if let Some(arr) = obj.get("events").and_then(|e| e.as_array()) {
                    let voice_used = ["voice", "voice_name", "Voice"]
                        .iter()
                        .find_map(|k| obj.get(*k).and_then(|x| x.as_str()))
                        .map(|s| s.to_string());
                    return Ok(SapiResult {
                        voice_used,
                        events: events_from_array(arr),
                    });
                }
                if let Some(ev) = event_from_value(&value) {
                    return Ok(SapiResult {
                        voice_used: None,
                        events: vec![ev],
                    });
                }
            }
            serde_json::Value::Array(arr) => {
                return Ok(SapiResult {
                    voice_used: None,
                    events: events_from_array(arr),
                });
            }
            _ => {}
        }
    }
    Err(RenderError::Ffmpeg(format!(
        "voice_generate: failed to parse SAPI word events from PowerShell output: {}",
        trimmed.chars().take(300).collect::<String>()
    )))
}

/// Parse just the word events out of SAPI backend output.
pub fn parse_sapi_events(stdout: &str) -> RenderResult<Vec<SapiWordEvent>> {
    Ok(parse_sapi_result(stdout)?.events)
}

/// Map SAPI prompt positions onto measured speech bounds: the first
/// prompt position anchors to `speech_start` and the estimated prompt
/// end (`last start + last interval`) anchors to `speech_end`, with a
/// uniform scale between. SAPI WAVs carry leading/trailing silence
/// padding (measured: speech 0.10s..11.12s inside an 11.90s file), so
/// anchoring to real speech — not the file edges — keeps every word
/// start on actual audio. Degenerate inputs pass through unchanged.
pub fn rescale_to_speech_bounds(
    events: &[SapiWordEvent],
    speech_start: f64,
    speech_end: f64,
) -> Vec<SapiWordEvent> {
    if events.len() < 2
        || !speech_start.is_finite()
        || !speech_end.is_finite()
        || speech_end <= speech_start
        || speech_start < 0.0
    {
        return events.to_vec();
    }
    let raw_start = |ev: &SapiWordEvent| {
        if ev.start_s.is_finite() && ev.start_s > 0.0 {
            ev.start_s
        } else {
            0.0
        }
    };
    let first = raw_start(&events[0]);
    let last = &events[events.len() - 1];
    let prev = &events[events.len() - 2];
    let mut last_interval = raw_start(last) - raw_start(prev);
    if !last_interval.is_finite() || last_interval <= 0.0 {
        let mut intervals: Vec<f64> = events
            .windows(2)
            .map(|w| raw_start(&w[1]) - raw_start(&w[0]))
            .filter(|d| *d > 0.0)
            .collect();
        if intervals.is_empty() {
            return events.to_vec();
        }
        intervals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        last_interval = intervals[intervals.len() / 2];
    }
    let prompt_span = raw_start(last) + last_interval - first;
    let speech_span = speech_end - speech_start;
    if prompt_span <= 0.0 || !prompt_span.is_finite() {
        return events.to_vec();
    }
    let factor = (speech_span / prompt_span).clamp(0.05, 3.0);
    events
        .iter()
        .map(|ev| SapiWordEvent {
            word: ev.word.clone(),
            start_s: (speech_start + (raw_start(ev) - first) * factor).max(0.0),
            char_pos: ev.char_pos,
        })
        .collect()
}

/// Parsed WAV geometry needed for duration / speech-bound scans.
struct WavShape {
    channels: usize,
    sample_rate: usize,
    bits: u32,
    data_offset: usize,
    data_len: usize,
}

fn parse_wav_shape(bytes: &[u8]) -> Option<WavShape> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let u16le = |off: usize| u16::from_le_bytes([bytes[off], bytes[off + 1]]) as usize;
    let u32le = |off: usize| {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    };
    let mut shape = WavShape {
        channels: 0,
        sample_rate: 0,
        bits: 0,
        data_offset: 0,
        data_len: 0,
    };
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32le(pos + 4) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            shape.channels = u16le(body + 2);
            shape.sample_rate = u32le(body + 4) as usize;
            shape.bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]) as u32;
        } else if id == b"data" {
            shape.data_offset = body;
            shape.data_len = size.min(bytes.len().saturating_sub(body));
            break;
        }
        pos = body + size + (size % 2);
    }
    if shape.channels > 0 && shape.sample_rate > 0 && shape.data_len > 0 {
        Some(shape)
    } else {
        None
    }
}

/// First/last speech timestamps in a PCM16 WAV, from 20ms RMS windows
/// (threshold 3% of peak window RMS). Leading/trailing digital
/// silence from the synthesizer is excluded. `None` for non-PCM16,
/// silent, or malformed input.
pub fn speech_bounds_from_wav(bytes: &[u8]) -> Option<(f64, f64)> {
    let shape = parse_wav_shape(bytes)?;
    if shape.bits != 16 || shape.channels == 0 {
        return None;
    }
    let data = &bytes[shape.data_offset..shape.data_offset + shape.data_len];
    let samples: Vec<i16> = data
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    let window_frames = (shape.sample_rate / 50).max(1);
    let window_samples = window_frames * shape.channels;
    if window_samples == 0 || samples.len() < window_samples {
        return None;
    }
    let mut rms_windows: Vec<f64> = Vec::new();
    for chunk in samples.chunks(window_samples) {
        if chunk.is_empty() {
            continue;
        }
        let mean_sq = chunk.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>()
            / chunk.len() as f64;
        rms_windows.push(mean_sq.sqrt());
    }
    let peak = rms_windows.iter().copied().fold(0.0f64, f64::max);
    if peak <= 0.0 {
        return None;
    }
    let threshold = peak * 0.03;
    let first = rms_windows.iter().position(|r| *r > threshold)?;
    let last = rms_windows.iter().rposition(|r| *r > threshold)?;
    let win_s = window_frames as f64 / shape.sample_rate as f64;
    Some((first as f64 * win_s, (last as f64 + 1.0) * win_s))
}

/// Duration (seconds) of a RIFF/WAVE byte buffer from its `fmt ` /
/// `data` chunks; `None` for non-WAV or degenerate headers.
pub fn wav_duration_s_from_bytes(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let u16le = |off: usize| -> u32 {
        u16::from_le_bytes([bytes[off], bytes[off + 1]]) as u32
    };
    let u32le = |off: usize| -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    };
    let mut pos = 12usize;
    let mut byte_rate: u32 = 0;
    let mut data_bytes: u32 = 0;
    let mut fallback: Option<f64> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32le(pos + 4) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            let channels = u16le(body + 2);
            let sample_rate = u32le(body + 4);
            byte_rate = u32le(body + 8);
            let bits = u16le(body + 14);
            let frame_bytes = channels * ((bits + 7) / 8);
            if sample_rate > 0 && frame_bytes > 0 {
                fallback = Some(sample_rate as f64 * frame_bytes as f64);
            }
        } else if id == b"data" {
            data_bytes = size as u32;
            break;
        }
        pos = body + size + (size % 2);
    }
    let rate = if byte_rate > 0 {
        byte_rate as f64
    } else {
        fallback?
    };
    if rate > 0.0 && data_bytes > 0 {
        Some(data_bytes as f64 / rate)
    } else {
        None
    }
}

/// Exact output duration via `ffprobe`, falling back to the WAV
/// header when ffprobe is unavailable or unparsable.
async fn probe_duration_s(path: &Path) -> RenderResult<f64> {
    let probed = tokio::process::Command::new(fp_core::resolve_tool_bin("ffprobe"))
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .await;
    if let Ok(out) = probed {
        if out.status.success() {
            if let Ok(d) = String::from_utf8_lossy(&out.stdout).trim().parse::<f64>() {
                if d.is_finite() && d > 0.0 {
                    return Ok(d);
                }
            }
        }
    }
    let bytes = std::fs::read(path)?;
    wav_duration_s_from_bytes(&bytes).ok_or_else(|| {
        RenderError::Ffmpeg(format!(
            "voice_generate: could not measure duration of {}",
            fp_core::clean_path_string(path)
        ))
    })
}

fn default_words_path_for(out_wav: &Path) -> PathBuf {
    match out_wav.parent().and_then(|p| p.parent()) {
        Some(project_dir) => project_dir.join("data").join("words.json"),
        None => PathBuf::from("data/words.json"),
    }
}

/// Derive the default sibling SubRip subtitle path (`captions.srt`) next to `words_path`.
pub fn default_srt_path_for(words_path: &Path) -> PathBuf {
    match words_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join("captions.srt"),
        _ => PathBuf::from("captions.srt"),
    }
}

/// A single grouped subtitle cue (typically 2-4 words for vertical short-form video).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptionCue {
    pub index: usize,
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Format a non-negative timestamp in seconds as `HH:MM:SS,mmm` (SubRip / SRT).
pub fn format_srt_timestamp(secs: f64) -> String {
    format_caption_timestamp(secs, ',')
}

/// Format a non-negative timestamp in seconds as `HH:MM:SS.mmm` (WebVTT).
pub fn format_vtt_timestamp(secs: f64) -> String {
    format_caption_timestamp(secs, '.')
}

fn format_caption_timestamp(secs: f64, decimal_sep: char) -> String {
    let clamped = if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.0
    };
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02}{decimal_sep}{ms:03}")
}

/// Group word-level timings into readable short-form caption cues.
/// Splits cues when hitting `max_words_per_cue`, `max_chars_per_cue`, a speech
/// gap exceeding `max_pause_s`, or sentence-ending punctuation (`.`, `!`, `?`).
pub fn group_word_timings_into_cues(
    timings: &[WordTiming],
    max_words_per_cue: usize,
    max_chars_per_cue: usize,
    max_pause_s: f64,
) -> Vec<CaptionCue> {
    let max_words = max_words_per_cue.clamp(1, 16);
    let max_chars = max_chars_per_cue.max(8);
    let pause_limit = if max_pause_s.is_finite() && max_pause_s > 0.0 {
        max_pause_s
    } else {
        0.45
    };
    let mut cues = Vec::new();
    let mut buf: Vec<&WordTiming> = Vec::new();
    let mut char_len = 0usize;

    let flush = |buf: &mut Vec<&WordTiming>, cues: &mut Vec<CaptionCue>| {
        if buf.is_empty() {
            return;
        }
        let start = buf.first().map(|w| w.start).unwrap_or(0.0).max(0.0);
        let raw_end = buf.last().map(|w| w.end).unwrap_or(start);
        let end = if raw_end > start {
            raw_end
        } else {
            start + 0.1
        };
        let text = buf
            .iter()
            .map(|w| w.word.trim())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            cues.push(CaptionCue {
                index: cues.len() + 1,
                start,
                end,
                text,
            });
        }
        buf.clear();
    };

    for w in timings {
        let trimmed = w.word.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(prev) = buf.last() {
            let gap = w.start - prev.end;
            let next_chars = char_len + 1 + trimmed.chars().count();
            if buf.len() >= max_words || next_chars > max_chars || gap > pause_limit {
                flush(&mut buf, &mut cues);
                char_len = 0;
            }
        }
        if buf.is_empty() {
            char_len = trimmed.chars().count();
        } else {
            char_len += 1 + trimmed.chars().count();
        }
        buf.push(w);
        if trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') {
            flush(&mut buf, &mut cues);
            char_len = 0;
        }
    }
    flush(&mut buf, &mut cues);
    cues
}

/// Render word-level timings as a valid UTF-8 SubRip (`.srt`) subtitle file.
pub fn word_timings_to_srt(timings: &[WordTiming], max_words_per_cue: usize) -> String {
    let cues = group_word_timings_into_cues(timings, max_words_per_cue, 32, 0.45);
    let mut out = String::new();
    for cue in cues {
        out.push_str(&format!(
            "{}
{} --> {}
{}

",
            cue.index,
            format_srt_timestamp(cue.start),
            format_srt_timestamp(cue.end),
            cue.text
        ));
    }
    out
}

/// Render word-level timings as a valid UTF-8 WebVTT (`.vtt`) subtitle file.
pub fn word_timings_to_vtt(timings: &[WordTiming], max_words_per_cue: usize) -> String {
    let cues = group_word_timings_into_cues(timings, max_words_per_cue, 32, 0.45);
    let mut out = String::from("WEBVTT

");
    for cue in cues {
        out.push_str(&format!(
            "{} --> {}
{}

",
            format_vtt_timestamp(cue.start),
            format_vtt_timestamp(cue.end),
            cue.text
        ));
    }
    out
}

/// PowerShell SAPI driver. Inputs arrive via environment variables
/// (`FP_VOICE_TEXT`, `FP_VOICE_NAME`, `FP_VOICE_RATE`, `FP_VOICE_OUT`)
/// so no script text is ever interpolated into the command line.
/// Prints one JSON wrapper line: `{voice, events:[{word,start_s,char_pos}]}`.
#[cfg(windows)]
const SAPI_PS_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
$events = New-Object System.Collections.ArrayList
$handler = {
  param($sender, $e)
  $null = $events.Add([pscustomobject]@{ word = $e.Text; start_s = $e.AudioPosition.TotalSeconds; char_pos = [int]$e.CharacterPosition })
}
$synth.add_SpeakProgress($handler)
$requestedVoice = $env:FP_VOICE_NAME
if ($requestedVoice) {
  $matched = $synth.GetInstalledVoices() | ForEach-Object { $_.VoiceInfo } | Where-Object { $_.Name -like "*$requestedVoice*" } | Select-Object -First 1
  if ($matched) { $synth.SelectVoice($matched.Name) }
}
$synth.Rate = [int]$env:FP_VOICE_RATE
$synth.SetOutputToWaveFile($env:FP_VOICE_OUT)
$synth.Speak($env:FP_VOICE_TEXT)
$voiceUsed = $synth.Voice.Name
$synth.Dispose()
$wrapper = [pscustomobject]@{ voice = $voiceUsed; events = @($events) }
$wrapper | ConvertTo-Json -Compress -Depth 4
"#;

#[cfg(windows)]
async fn run_sapi_backend(
    text: &str,
    voice_name: Option<&str>,
    rate: i32,
    raw_out: &Path,
) -> RenderResult<(String, Vec<SapiWordEvent>)> {
    let output = tokio::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SAPI_PS_SCRIPT])
        .env("FP_VOICE_TEXT", text)
        .env("FP_VOICE_NAME", voice_name.unwrap_or(""))
        .env("FP_VOICE_RATE", rate.to_string())
        .env("FP_VOICE_OUT", raw_out.as_os_str())
        .output()
        .await
        .map_err(|e| {
            RenderError::Ffmpeg(format!(
                "voice_generate: failed to start powershell.exe (Windows SAPI backend): {e}"
            ))
        })?;
    if !output.status.success() {
        return Err(RenderError::Ffmpeg(format!(
            "voice_generate: Windows SAPI synthesis failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let parsed = parse_sapi_result(&String::from_utf8_lossy(&output.stdout))?;
    let voice_used = parsed
        .voice_used
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());
    Ok((voice_used, parsed.events))
}

#[cfg(not(windows))]
async fn run_sapi_backend(
    _text: &str,
    _voice_name: Option<&str>,
    _rate: i32,
    _raw_out: &Path,
) -> RenderResult<(String, Vec<SapiWordEvent>)> {
    Err(RenderError::Ffmpeg(
        "voice_generate: the Windows SAPI backend requires Windows".into(),
    ))
}

/// One warm Qwen3-TTS daemon process (`qwen3_tts.py --serve-port 0`
/// in `.venv-tts`, model resident in VRAM). Killed on drop.
struct QwenDaemon {
    child: Child,
    base_url: String,
}

impl Drop for QwenDaemon {
    fn drop(&mut self) {
        // Kill the whole tree, not just the `uv` venv launcher stub:
        // `Scripts\python.exe` spawns a grandchild
        // `cpython-3.12\python.exe` that survives `start_kill()` and
        // would keep holding GPU VRAM. `taskkill /T /F` reaps both.
        if let Some(pid) = self.child.id() {
            kill_process_tree(pid);
        }
        let _ = self.child.start_kill();
    }
}

/// Warm pool for the local Qwen3-TTS daemon, mirroring `CdpPool`: the
/// daemon spawns lazily on the first Qwen3 request, stays hot in VRAM
/// across calls, auto-recovers (respawn) if the process exits, and is
/// killed cleanly when the pool is dropped. Owned by `StudioState`.
pub struct QwenTtsPool {
    daemon: Mutex<Option<QwenDaemon>>,
}

impl Default for QwenTtsPool {
    fn default() -> Self {
        Self { daemon: Mutex::new(None) }
    }
}

impl QwenTtsPool {
    pub fn new() -> Self {
        Self::default()
    }

    async fn spawn_daemon(studio_root: &Path) -> RenderResult<QwenDaemon> {
        let python = studio_root.join(".venv-tts").join("Scripts").join("python.exe");
        let script = studio_root.join("tools").join("tts").join("qwen3_tts.py");
        if !python.is_file() || !script.is_file() {
            return Err(RenderError::Ffmpeg(format!(
                "voice_generate: Qwen3-TTS environment missing under {} (need .venv-tts\\Scripts\\python.exe and tools\\tts\\qwen3_tts.py); install per SCOPE.md or use backend \"sapi\"",
                fp_core::clean_path_string(studio_root)
            )));
        }
        let mut cmd = tokio::process::Command::new(&python);
        cmd.arg(&script)
            .arg("--serve-port")
            .arg("0")
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .env("HF_HOME", studio_root.join(".cache").join("hf"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| {
            RenderError::Ffmpeg(format!("voice_generate: failed to spawn Qwen3-TTS daemon: {e}"))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            RenderError::Ffmpeg("voice_generate: Qwen3-TTS daemon stdout unavailable".into())
        })?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    eprintln!("[qwen3-tts] {line}");
                }
            });
        }
        let mut reader = BufReader::new(stdout).lines();
        let ready = tokio::time::timeout(Duration::from_secs(180), async {
            while let Ok(Some(line)) = reader.next_line().await {
                if let Some(url) = line.trim().strip_prefix("QWEN3_TTS_READY ") {
                    return Some(url.trim().trim_end_matches('/').to_string());
                }
            }
            None
        })
        .await;
        // Keep draining stdout so the daemon never blocks on a full pipe.
        tokio::spawn(async move {
            while let Ok(Some(line)) = reader.next_line().await {
                eprintln!("[qwen3-tts] {line}");
            }
        });
        let base_url = ready.ok().flatten().ok_or_else(|| {
            RenderError::Ffmpeg(
                "voice_generate: Qwen3-TTS daemon did not report QWEN3_TTS_READY within 180s".into(),
            )
        })?;
        Ok(QwenDaemon { child, base_url })
    }

    /// Explicit graceful shutdown: ask the daemon to shut down over
    /// HTTP (`POST /shutdown`, <= 1.5s — it releases CUDA memory and
    /// exits), then kill the whole process tree (launcher stub plus
    /// grandchild interpreter) and reap it, so **0 Python GPU daemons
    /// remain** and VRAM returns straight to baseline. Idempotent and
    /// safe on a never-spawned pool; the daemon-side parent watchdog
    /// and the Windows Job Object are the hard-kill backstops.
    pub async fn shutdown(&self) {
        let mut guard = self.daemon.lock().await;
        let Some(mut daemon) = guard.take() else {
            return;
        };
        let _ = tokio::time::timeout(
            Duration::from_millis(1500),
            http_json_request(&daemon.base_url, "POST", "/shutdown", None),
        )
        .await;
        if let Some(pid) = daemon.child.id() {
            kill_process_tree(pid);
        }
        let _ = daemon.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(3), daemon.child.wait()).await;
    }

    /// Synthesize via the warm daemon (serialized: one GPU synthesis at
    /// a time). Respawns the daemon once and retries on failure.
    pub async fn synthesize(
        &self,
        studio_root: &Path,
        text: &str,
        speaker: &str,
        language: &str,
        instruct: Option<&str>,
        out_wav: &Path,
        out_words_json: &Path,
    ) -> RenderResult<QwenDaemonReport> {
        let payload = serde_json::json!({
            "text": text,
            "speaker": speaker,
            "language": language,
            "instruct": instruct.unwrap_or(""),
            "out_wav": fp_core::clean_path_string(out_wav),
            "out_words_json": fp_core::clean_path_string(out_words_json),
        });
        let mut guard = self.daemon.lock().await;
        let mut last_err: Option<RenderError> = None;
        for _attempt in 0..2 {
            let exited = matches!(
                guard.as_mut().map(|d| d.child.try_wait()),
                Some(Ok(Some(_)))
            );
            if exited {
                *guard = None;
            }
            if guard.is_none() {
                match Self::spawn_daemon(studio_root).await {
                    Ok(d) => *guard = Some(d),
                    Err(e) => return Err(e),
                }
            }
            let base_url = guard.as_ref().expect("daemon just ensured").base_url.clone();
            // Warm-up / liveness probe (instant in lazy-load mode).
            let _ = http_json_request(&base_url, "GET", "/health", None).await;
            let call = http_json_request(&base_url, "POST", "/synthesize", Some(&payload));
            match tokio::time::timeout(Duration::from_secs(900), call).await {
                Ok(Ok(value)) => {
                    let raw = value.to_string();
                    match parse_qwen_report(&raw) {
                        Ok(report) => return Ok(report),
                        Err(e) => last_err = Some(e),
                    }
                }
                Ok(Err(e)) => last_err = Some(e),
                Err(_) => {
                    last_err = Some(RenderError::Ffmpeg(
                        "voice_generate: Qwen3-TTS synthesis timed out after 900s".into(),
                    ));
                }
            }
            // Auto-recovery: drop the wedged daemon and respawn once.
            *guard = None;
        }
        Err(last_err.unwrap_or_else(|| {
            RenderError::Ffmpeg("voice_generate: Qwen3-TTS synthesis failed".into())
        }))
    }
}

/// Synthesize `req.text` to a 48 kHz stereo WAV plus exact word
/// timings JSON. SAPI writes a raw temp WAV first; FFmpeg then
/// resamples/converts it cleanly to `pcm_s16le` at `req.out_wav` and
/// the exact duration is measured with ffprobe (WAV-header fallback)
/// before intervals are built and written.
pub async fn generate_voice(req: &VoiceRequest) -> RenderResult<VoiceReport> {
    let start = std::time::Instant::now();
    let text = req.text.trim();
    if text.is_empty() {
        return Err(RenderError::Ffmpeg(
            "voice_generate: text must not be empty".into(),
        ));
    }
    let rate = clamp_voice_rate(req.rate);
    if let Some(parent) = req.out_wav.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let words_path: PathBuf = req
        .out_words_json
        .clone()
        .unwrap_or_else(|| default_words_path_for(&req.out_wav));
    if let Some(parent) = words_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let raw_temp = std::env::temp_dir().join(format!(
        "fp-voice-{}-{nanos}.wav",
        std::process::id()
    ));
    let (voice_used, raw_events) =
        match run_sapi_backend(text, req.voice_name.as_deref(), rate, &raw_temp).await {
            Ok(pair) => pair,
            Err(e) => {
                let _ = std::fs::remove_file(&raw_temp);
                return Err(e);
            }
        };

    // Measure real speech bounds on the raw SAPI WAV (it carries
    // leading/trailing silence padding) before converting.
    let speech_bounds = std::fs::read(&raw_temp)
        .ok()
        .and_then(|bytes| speech_bounds_from_wav(&bytes));

    let converted = tokio::process::Command::new(fp_core::resolve_tool_bin("ffmpeg"))
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(&raw_temp)
        .args(["-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le"])
        .arg(&req.out_wav)
        .output()
        .await;
    let converted = match converted {
        Ok(out) => out,
        Err(e) => {
            let _ = std::fs::remove_file(&raw_temp);
            return Err(RenderError::Ffmpeg(format!(
                "voice_generate: failed to start ffmpeg for 48 kHz conversion: {e}"
            )));
        }
    };
    if !converted.status.success() {
        let _ = std::fs::remove_file(&raw_temp);
        return Err(RenderError::Ffmpeg(format!(
            "voice_generate: ffmpeg 48 kHz conversion failed ({}): {}",
            converted.status,
            String::from_utf8_lossy(&converted.stderr).trim()
        )));
    }
    let produced = std::fs::metadata(&req.out_wav).map(|m| m.len()).unwrap_or(0);
    if produced <= 44 {
        let _ = std::fs::remove_file(&raw_temp);
        return Err(RenderError::Ffmpeg(
            "voice_generate: ffmpeg produced no audio output".into(),
        ));
    }
    let _ = std::fs::remove_file(&raw_temp);

    let duration_s = probe_duration_s(&req.out_wav).await?;
    // Anchor word starts to measured speech when bounds are sane
    // (the builder still clamps the final end to the WAV duration);
    // otherwise fall back to duration rescaling.
    let events = match speech_bounds {
        Some((speech_start, speech_end))
            if speech_end > speech_start && speech_end <= duration_s + 0.1 =>
        {
            rescale_to_speech_bounds(&raw_events, speech_start, speech_end)
        }
        _ => rescale_sapi_events(&raw_events, duration_s),
    };
    let timings = if events.iter().any(|e| !e.word.trim().is_empty()) {
        build_word_timings(&events, duration_s)
    } else {
        fallback_even_timings(text, duration_s)
    };
    let words_json = serde_json::to_string_pretty(&timings)?;
    std::fs::write(&words_path, format!("{words_json}\n"))?;
    let srt_path = default_srt_path_for(&words_path);
    let srt_text = word_timings_to_srt(&timings, 4);
    let srt_written = if !srt_text.is_empty() && std::fs::write(&srt_path, &srt_text).is_ok() {
        Some(fp_core::clean_path_string(&srt_path))
    } else {
        None
    };

    Ok(VoiceReport {
        output_path: fp_core::clean_path_string(&req.out_wav),
        words_path: Some(fp_core::clean_path_string(&words_path)),
        duration_s,
        word_count: timings.len(),
        voice_used,
        backend: "windows-sapi".to_string(),
        elapsed_ms: start.elapsed().as_millis(),
        model_id: None,
        device: None,
        speaker: None,
        srt_path: srt_written,
    })
}

/// Backend-dispatching voice generation: `backend: "qwen3"` (or
/// `"auto"` with the env present) synthesizes through the warm
/// [`QwenTtsPool`] daemon and re-aligns daemon word timings onto the
/// exact script words; otherwise the Windows SAPI path runs unchanged.
pub async fn generate_voice_dispatch(
    req: &VoiceRequest,
    pool: Option<&Arc<QwenTtsPool>>,
) -> RenderResult<VoiceReport> {
    let start = std::time::Instant::now();
    let text = req.text.trim();
    if text.is_empty() {
        return Err(RenderError::Ffmpeg(
            "voice_generate: text must not be empty".into(),
        ));
    }
    let studio_root = req
        .studio_root
        .clone()
        .unwrap_or_else(|| PathBuf::from("."));
    if resolve_voice_backend(&req.backend, &studio_root) == "sapi" {
        return generate_voice(req).await;
    }
    let pool = pool.ok_or_else(|| {
        RenderError::Ffmpeg(
            "voice_generate: Qwen3-TTS requested but no QwenTtsPool is available".into(),
        )
    })?;
    if !qwen3_available(&studio_root) {
        return Err(RenderError::Ffmpeg(format!(
            "voice_generate: backend \"qwen3\" requested but the local Qwen3-TTS environment is missing under {} (.venv-tts\\Scripts\\python.exe + tools\\tts\\qwen3_tts.py); install per SCOPE.md or use backend \"auto\"/\"sapi\"",
            fp_core::clean_path_string(&studio_root)
        )));
    }
    let speaker = normalize_qwen_speaker(req.speaker.as_deref(), req.voice_name.as_deref());
    let language = normalize_qwen_language(Some(&req.language));
    if let Some(parent) = req.out_wav.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let words_path: PathBuf = req
        .out_words_json
        .clone()
        .unwrap_or_else(|| default_words_path_for(&req.out_wav));
    if let Some(parent) = words_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let report = pool
        .synthesize(
            &studio_root,
            text,
            &speaker,
            &language,
            req.instruct.as_deref(),
            &req.out_wav,
            &words_path,
        )
        .await?;
    let duration_s = if report.duration_s.is_finite() && report.duration_s > 0.0 {
        report.duration_s
    } else {
        probe_duration_s(&req.out_wav).await?
    };
    // Re-align daemon (whisper) timings onto the exact script words so
    // punctuation/spelling stays faithful while timing matches speech.
    let whisper_timings: Vec<WordTiming> = std::fs::read_to_string(&words_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<WordTiming>>(&raw).ok())
        .unwrap_or_default();
    let aligned = align_script_to_whisper(text, &whisper_timings, duration_s);
    let mut srt_written = None;
    if !aligned.is_empty() {
        std::fs::write(
            &words_path,
            format!("{}\n", serde_json::to_string_pretty(&aligned)?),
        )?;
        let srt_path = default_srt_path_for(&words_path);
        let srt_text = word_timings_to_srt(&aligned, 4);
        if !srt_text.is_empty() && std::fs::write(&srt_path, &srt_text).is_ok() {
            srt_written = Some(fp_core::clean_path_string(&srt_path));
        }
    }
    let voice_used = if report.voice_used.contains(&speaker) {
        report.voice_used.clone()
    } else if report.voice_used.trim().is_empty() {
        format!("{speaker} (Qwen3-TTS)")
    } else {
        format!("{} (Qwen3-TTS)", report.voice_used)
    };
    Ok(VoiceReport {
        output_path: fp_core::clean_path_string(&req.out_wav),
        words_path: Some(fp_core::clean_path_string(&words_path)),
        duration_s,
        word_count: aligned.len(),
        voice_used,
        backend: "qwen3-tts".to_string(),
        elapsed_ms: start.elapsed().as_millis(),
        model_id: Some(report.model_id.clone()).filter(|s| !s.is_empty()),
        device: Some(report.device.clone()).filter(|s| !s.is_empty()),
        speaker: Some(speaker),
        srt_path: srt_written,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(word: &str, start_s: f64) -> SapiWordEvent {
        SapiWordEvent {
            word: word.to_string(),
            start_s,
            char_pos: 0,
        }
    }

    #[test]
    fn rate_is_clamped_to_minus5_to_5() {
        assert_eq!(clamp_voice_rate(-99), -5);
        assert_eq!(clamp_voice_rate(-5), -5);
        assert_eq!(clamp_voice_rate(-1), -1);
        assert_eq!(clamp_voice_rate(0), 0);
        assert_eq!(clamp_voice_rate(3), 3);
        assert_eq!(clamp_voice_rate(5), 5);
        assert_eq!(clamp_voice_rate(99), 5);
    }

    #[test]
    fn build_word_timings_empty_and_single() {
        assert!(build_word_timings(&[], 10.0).is_empty());
        assert!(build_word_timings(&[ev("  ", 0.0)], 10.0).is_empty());

        let single = build_word_timings(&[ev("hello", 0.25)], 2.0);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].word, "hello");
        assert!((single[0].start - 0.25).abs() < 1e-9);
        assert!((single[0].end - 2.0).abs() < 1e-9, "final end clamps to duration");

        // Zero duration: the single word collapses to its (clamped) start.
        let zero = build_word_timings(&[ev("hello", 0.5)], 0.0);
        assert_eq!(zero.len(), 1);
        assert!(zero[0].end >= zero[0].start);
    }

    #[test]
    fn build_word_timings_contiguous_intervals() {
        let events = vec![ev("Every", 0.0), ev("great", 0.42), ev("story", 0.8)];
        let timings = build_word_timings(&events, 1.15);
        assert_eq!(timings.len(), 3);
        assert_eq!((timings[0].word.as_str(), timings[0].start, timings[0].end), ("Every", 0.0, 0.42));
        assert_eq!((timings[1].word.as_str(), timings[1].start, timings[1].end), ("great", 0.42, 0.8));
        assert_eq!((timings[2].word.as_str(), timings[2].start, timings[2].end), ("story", 0.8, 1.15));
        // Contiguity: every end is exactly the next start.
        for w in timings.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
    }

    #[test]
    fn build_word_timings_overlapping_equal_and_clamped() {
        // Equal offsets collapse to zero-length intervals; a regressing
        // offset is pulled up to the previous start (monotonic); a
        // start beyond the duration clamps to the final end.
        let events = vec![
            ev("a", 0.5),
            ev("b", 0.5),
            ev("c", 0.4),
            ev("d", 2.0),
            ev("e", 99.0),
        ];
        let timings = build_word_timings(&events, 3.0);
        let spans: Vec<(f64, f64)> = timings.iter().map(|t| (t.start, t.end)).collect();
        assert_eq!(spans, vec![(0.5, 0.5), (0.5, 0.5), (0.5, 2.0), (2.0, 3.0), (3.0, 3.0)]);
        for t in &timings {
            assert!(t.end >= t.start && t.start >= 0.0 && t.end <= 3.0, "{t:?}");
        }
        // Negative / NaN starts clamp to 0.
        let neg = build_word_timings(&[ev("x", -4.0), ev("y", f64::NAN)], 1.0);
        assert_eq!((neg[0].start, neg[0].end), (0.0, 0.0));
        assert_eq!((neg[1].start, neg[1].end), (0.0, 1.0));
    }

    #[test]
    fn rescale_maps_prompt_positions_onto_wav_duration() {
        // Positions overrun the file by a uniform factor (prompt end
        // 19.05s for a 10.0s WAV): starts scale proportionally and the
        // builder then lands the final end exactly on the duration.
        let events = vec![ev("a", 0.0), ev("b", 6.35), ev("c", 12.7)];
        let scaled = rescale_sapi_events(&events, 10.0);
        assert!((scaled[1].start_s - 10.0 / 3.0).abs() < 0.01, "b start {}", scaled[1].start_s);
        let timings = build_word_timings(&scaled, 10.0);
        assert!((timings[2].end - 10.0).abs() < 1e-9);
        assert!(timings[2].start < timings[2].end);

        // Already-exact positions (prompt end within duration) and
        // degenerate inputs pass through untouched.
        let exact = vec![ev("a", 0.0), ev("b", 0.5), ev("c", 1.0)];
        assert_eq!(rescale_sapi_events(&exact, 2.0), exact);
        assert_eq!(rescale_sapi_events(&exact[..1], 2.0), exact[..1]);
        assert_eq!(rescale_sapi_events(&exact, 0.0), exact);
    }

    #[test]
    fn parse_sapi_events_wrapper_array_and_noise() {
        let wrapper = r#"{"voice":"Microsoft Zira Desktop","events":[{"word":"Hello","start_s":0.1,"char_pos":0},{"word":"world","start_s":0.6,"char_pos":6}]}"#;
        let parsed = parse_sapi_result(wrapper).expect("wrapper parses");
        assert_eq!(parsed.voice_used.as_deref(), Some("Microsoft Zira Desktop"));
        assert_eq!(parsed.events.len(), 2);
        assert_eq!(parsed.events[1].word, "world");
        assert!((parsed.events[1].start_s - 0.6).abs() < 1e-9);
        assert_eq!(parsed.events[1].char_pos, 6);

        let bare = r#"[{"word":"One","start_s":0.0,"char_pos":0}]"#;
        let events = parse_sapi_events(bare).expect("bare array parses");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].word, "One");

        // Incidental chatter lines before the JSON are skipped.
        let noisy = format!("PowerShell banner noise\n{wrapper}\n");
        assert_eq!(parse_sapi_events(&noisy).expect("noisy parses").len(), 2);

        // Aliased field names (PascalCase / AudioPosition) also parse.
        let aliased = r#"[{"Text":"Hi","AudioPosition":1.25,"CharacterPosition":3}]"#;
        let aliased_events = parse_sapi_events(aliased).expect("aliased parses");
        assert_eq!(aliased_events[0].word, "Hi");
        assert!((aliased_events[0].start_s - 1.25).abs() < 1e-9);
        assert_eq!(aliased_events[0].char_pos, 3);

        assert!(parse_sapi_result("not json at all").is_err());
        assert!(parse_sapi_result("").is_err());
    }

    #[test]
    fn fallback_even_timings_spans_duration() {
        let timings = fallback_even_timings("one two three", 3.0);
        assert_eq!(timings.len(), 3);
        assert_eq!((timings[0].start, timings[0].end), (0.0, 1.0));
        assert_eq!((timings[2].start, timings[2].end), (2.0, 3.0));
        assert!(fallback_even_timings("   ", 3.0).is_empty());
    }

    #[test]
    fn wav_header_duration_parsing() {
        // Minimal PCM16 mono 8000 Hz WAV with exactly 8000 data bytes =
        // 4000 frames = 0.5s (byte_rate 16000).
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&u32::to_le_bytes(36 + 8000));
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&u32::to_le_bytes(16));
        bytes.extend_from_slice(&u16::to_le_bytes(1)); // PCM
        bytes.extend_from_slice(&u16::to_le_bytes(1)); // channels
        bytes.extend_from_slice(&u32::to_le_bytes(8000)); // sample rate
        bytes.extend_from_slice(&u32::to_le_bytes(16000)); // byte rate
        bytes.extend_from_slice(&u16::to_le_bytes(2)); // block align
        bytes.extend_from_slice(&u16::to_le_bytes(16)); // bits
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&u32::to_le_bytes(8000));
        bytes.resize(bytes.len() + 8000, 0);
        let dur = wav_duration_s_from_bytes(&bytes).expect("wav duration");
        assert!((dur - 0.5).abs() < 1e-9, "dur={dur}");
        assert_eq!(wav_duration_s_from_bytes(b"not a wav at all........"), None);
        assert_eq!(wav_duration_s_from_bytes(&[]), None);
    }

    fn synthetic_wav(sample_rate: u32, frames: &[(i16, u32)]) -> Vec<u8> {
        // frames: (constant sample value, frame count) runs, mono PCM16.
        let mut data: Vec<u8> = Vec::new();
        for (value, count) in frames {
            for _ in 0..*count {
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&u32::to_le_bytes(36 + data.len() as u32));
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&u32::to_le_bytes(16));
        bytes.extend_from_slice(&u16::to_le_bytes(1));
        bytes.extend_from_slice(&u16::to_le_bytes(1));
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&u16::to_le_bytes(2));
        bytes.extend_from_slice(&u16::to_le_bytes(16));
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&data);
        bytes
    }

    #[test]
    fn speech_bounds_skip_silence_padding() {
        // 8000 Hz: 0.25s silence, 0.5s tone, 0.25s silence.
        let bytes = synthetic_wav(8000, &[(0, 2000), (9000, 4000), (0, 2000)]);
        let (start, end) = speech_bounds_from_wav(&bytes).expect("bounds");
        assert!((start - 0.24).abs() < 0.05, "start={start}");
        assert!((end - 0.76).abs() < 0.05, "end={end}");
        // Pure silence has no speech.
        let silent = synthetic_wav(8000, &[(0, 8000)]);
        assert_eq!(speech_bounds_from_wav(&silent), None);
        assert_eq!(speech_bounds_from_wav(b"junk"), None);
    }

    #[test]
    fn rescale_to_speech_bounds_anchors_first_and_end() {
        // Prompt positions overrun: first at 1.0, last at 10.0 with a
        // 4.0 last interval (prompt end 14.0) mapped onto speech
        // 0.1..6.1 (span 6.0 over prompt span 13.0).
        let events = vec![ev("a", 1.0), ev("b", 6.0), ev("c", 10.0)];
        let scaled = rescale_to_speech_bounds(&events, 0.1, 6.1);
        assert!((scaled[0].start_s - 0.1).abs() < 1e-9, "first anchors to speech_start");
        let expected_b = 0.1 + 5.0 * (6.0 / 13.0);
        assert!((scaled[1].start_s - expected_b).abs() < 1e-9, "b={}", scaled[1].start_s);
        // Degenerate bounds pass through unchanged.
        assert_eq!(rescale_to_speech_bounds(&events, 2.0, 1.0), events);
        assert_eq!(rescale_to_speech_bounds(&events[..1], 0.0, 5.0), events[..1]);
    }

    fn wt(word: &str, start: f64, end: f64) -> WordTiming {
        WordTiming { word: word.to_string(), start, end }
    }

    #[test]
    fn backend_resolution_auto_prefers_qwen_only_when_env_present() {
        let root = std::env::temp_dir().join(format!(
            "fxck-voice-backend-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(resolve_voice_backend("auto", &root), "sapi");
        assert_eq!(resolve_voice_backend("", &root), "sapi");
        std::fs::create_dir_all(root.join(".venv-tts").join("Scripts")).expect("venv dir");
        std::fs::write(root.join(".venv-tts").join("Scripts").join("python.exe"), b"x")
            .expect("fake python");
        assert_eq!(resolve_voice_backend("auto", &root), "sapi", "script still missing");
        std::fs::create_dir_all(root.join("tools").join("tts")).expect("tts dir");
        std::fs::write(root.join("tools").join("tts").join("qwen3_tts.py"), b"# x\n")
            .expect("fake script");
        assert!(qwen3_available(&root));
        assert_eq!(resolve_voice_backend("auto", &root), "qwen3");
        assert_eq!(resolve_voice_backend(" AUTO ", &root), "qwen3");
        assert_eq!(resolve_voice_backend("sapi", &root), "sapi");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backend_resolution_explicit_and_unknown() {
        let root = Path::new("D:/no-such-fxck-root");
        assert_eq!(resolve_voice_backend("qwen3", root), "qwen3");
        assert_eq!(resolve_voice_backend("Qwen3-TTS", root), "qwen3");
        assert_eq!(resolve_voice_backend("windows-sapi", root), "sapi");
        assert_eq!(resolve_voice_backend("banana", root), "sapi");
    }

    #[test]
    fn speaker_normalization_defaults_to_aiden() {
        assert_eq!(normalize_qwen_speaker(None, None), "Aiden");
        assert_eq!(normalize_qwen_speaker(Some("  "), None), "Aiden");
        assert_eq!(normalize_qwen_speaker(Some("default"), None), "Aiden");
        assert_eq!(normalize_qwen_speaker(Some("DEFAULT"), None), "Aiden");
        assert_eq!(normalize_qwen_speaker(Some("aiden"), None), "Aiden");
        assert_eq!(normalize_qwen_speaker(Some(" Aiden "), None), "Aiden");
        assert_eq!(normalize_qwen_speaker(None, Some("aiden")), "Aiden");
        assert_eq!(normalize_qwen_speaker(None, Some("Vivian")), "Vivian");
        assert_eq!(normalize_qwen_speaker(Some("Vivian"), Some("Aiden")), "Vivian");
        assert_eq!(normalize_qwen_language(None), "English");
        assert_eq!(normalize_qwen_language(Some("  ")), "English");
        assert_eq!(normalize_qwen_language(Some("English")), "English");
    }

    #[test]
    fn align_script_to_whisper_exact_counts_keeps_times() {
        let whisper = vec![wt("hello", 0.1, 0.5), wt("world", 0.5, 1.0)];
        let aligned = align_script_to_whisper("Hello, world!", &whisper, 1.0);
        assert_eq!(aligned.len(), 2);
        assert_eq!(aligned[0].word, "Hello,");
        assert_eq!(aligned[1].word, "world!");
        assert!((aligned[0].start - 0.1).abs() < 1e-9);
        assert!((aligned[1].start - 0.5).abs() < 1e-9);
        assert!((aligned[1].end - 1.0).abs() < 1e-9);
        for w in aligned.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
    }

    #[test]
    fn align_script_to_whisper_mismatch_interpolates_and_stays_contiguous() {
        // Whisper missed "brave" and invented "uh": script words win,
        // the gap interpolates between anchors.
        let whisper = vec![
            wt("the", 0.0, 0.3),
            wt("uh", 0.3, 0.4),
            wt("new", 0.9, 1.2),
            wt("world", 1.2, 1.6),
        ];
        let aligned = align_script_to_whisper("The brave new world", &whisper, 1.6);
        let words: Vec<&str> = aligned.iter().map(|w| w.word.as_str()).collect();
        assert_eq!(words, vec!["The", "brave", "new", "world"]);
        assert!((aligned[0].start - 0.0).abs() < 1e-9);
        assert!(aligned[1].start > aligned[0].start && aligned[1].start < aligned[2].start,
            "interpolated brave start {:?}", aligned[1]);
        assert!((aligned[2].start - 0.9).abs() < 1e-9);
        assert!((aligned[3].end - 1.6).abs() < 1e-9);
        for w in aligned.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
        // Empty whisper falls back to even spacing.
        let even = align_script_to_whisper("one two three", &[], 3.0);
        assert_eq!(even.len(), 3);
        assert_eq!((even[0].start, even[0].end), (0.0, 1.0));
        assert_eq!((even[2].start, even[2].end), (2.0, 3.0));
        assert!(align_script_to_whisper("   ", &whisper, 1.0).is_empty());
    }

    #[test]
    fn parse_qwen_report_fields_and_noise() {
        let raw = "noise line\n{\"output_path\":\"audio/voice.wav\",\"words_path\":\"data/words.json\",\"duration_s\":4.2,\"word_count\":9,\"voice_used\":\"Aiden\",\"model_id\":\"Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice\",\"device\":\"cuda:0\",\"backend\":\"qwen3-tts\",\"elapsed_ms\":1234}\n";
        let report = parse_qwen_report(raw).expect("qwen report parses");
        assert_eq!(report.voice_used, "Aiden");
        assert_eq!(report.word_count, 9);
        assert!(report.model_id.contains("CustomVoice"));
        assert_eq!(report.device, "cuda:0");
        assert!(parse_qwen_report("not json").is_err());
        assert!(parse_qwen_report("{}").is_err());
    }

    #[test]
    fn default_words_path_derives_from_project_layout() {
        let p = default_words_path_for(Path::new("D:/proj/audio/voice.wav"));
        assert_eq!(p, Path::new("D:/proj/data/words.json"));
        let rel = default_words_path_for(Path::new("audio/voice.wav"));
        assert_eq!(rel, Path::new("data/words.json"));
        assert_eq!(
            default_srt_path_for(Path::new("D:/proj/data/words.json")),
            Path::new("D:/proj/data/captions.srt")
        );
    }

    #[test]
    fn caption_timestamp_formatting_and_rounding() {
        assert_eq!(format_srt_timestamp(0.0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(-2.5), "00:00:00,000");
        assert_eq!(format_srt_timestamp(1.234), "00:00:01,234");
        assert_eq!(format_srt_timestamp(59.9999), "00:01:00,000");
        assert_eq!(format_srt_timestamp(3661.05), "01:01:01,050");
        assert_eq!(format_vtt_timestamp(12.345), "00:00:12.345");
    }

    #[test]
    fn caption_grouping_splits_on_punctuation_pauses_and_limits() {
        let words = vec![
            WordTiming { word: "Wait.".into(), start: 0.0, end: 0.4 },
            WordTiming { word: "Stop".into(), start: 0.4, end: 0.7 },
            WordTiming { word: "scrolling".into(), start: 0.7, end: 1.1 },
            WordTiming { word: "right".into(), start: 1.8, end: 2.1 },
            WordTiming { word: "now".into(), start: 2.1, end: 2.4 },
            WordTiming { word: "and".into(), start: 2.4, end: 2.6 },
            WordTiming { word: "watch".into(), start: 2.6, end: 2.9 },
            WordTiming { word: "this".into(), start: 2.9, end: 3.2 },
        ];
        let cues = group_word_timings_into_cues(&words, 4, 32, 0.45);
        assert_eq!(cues.len(), 4);
        assert_eq!(cues[0].text, "Wait.");
        assert_eq!(cues[1].text, "Stop scrolling");
        assert_eq!(cues[2].text, "right now and watch");
        assert_eq!(cues[3].text, "this");

        let srt = word_timings_to_srt(&words, 4);
        assert!(srt.starts_with("1\n00:00:00,000 --> 00:00:00,400\nWait.\n\n"));
        assert!(srt.contains("3\n00:00:01,800 --> 00:00:02,900\nright now and watch"));

        let vtt = word_timings_to_vtt(&words, 4);
        assert!(vtt.starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:00.400\nWait."));
        assert!(group_word_timings_into_cues(&[], 4, 32, 0.45).is_empty());
    }
}

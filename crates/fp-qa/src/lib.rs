use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum QaError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("File not found: {0}")]
    NotFound(String),
    #[error("Tool failed: {0}")]
    Tool(String),
}

pub type QaResult<T> = Result<T, QaError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeSpan {
    pub start_s: f64,
    pub end_s: f64,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QaReport {
    pub video_path: String,
    pub passed: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_s: f64,
    pub has_audio: bool,
    pub video_codec: String,
    pub audio_codec: Option<String>,
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub black_spans: Vec<TimeSpan>,
    pub freeze_spans: Vec<TimeSpan>,
    pub issues: Vec<String>,
}

pub async fn audit_video(video_path: &Path) -> QaResult<QaReport> {
    if !video_path.is_file() {
        return Err(QaError::NotFound(video_path.display().to_string()));
    }
    let path_str = video_path.to_string_lossy().to_string();
    // Serialized paths must never leak the Windows verbatim prefix.
    let clean_path_str = fp_core::clean_path_string(video_path);

    // 1. Run ffprobe
    let probe = Command::new(fp_core::resolve_tool_bin("ffprobe"))
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
            &path_str,
        ])
        .output()
        .await?;

    if !probe.status.success() {
        return Err(QaError::Tool(
            String::from_utf8_lossy(&probe.stderr).to_string(),
        ));
    }

    let probe_json: serde_json::Value = serde_json::from_slice(&probe.stdout)?;
    let streams = probe_json["streams"].as_array().cloned().unwrap_or_default();

    let vstream = streams.iter().find(|s| s["codec_type"] == "video");
    let astream = streams.iter().find(|s| s["codec_type"] == "audio");

    let width = vstream
        .and_then(|s| s["width"].as_u64())
        .unwrap_or(0) as u32;
    let height = vstream
        .and_then(|s| s["height"].as_u64())
        .unwrap_or(0) as u32;
    let video_codec = vstream
        .and_then(|s| s["codec_name"].as_str())
        .unwrap_or("unknown")
        .to_string();
    let fps = vstream
        .and_then(|s| s["avg_frame_rate"].as_str())
        .map(parse_fraction)
        .unwrap_or(0.0);

    let duration_s = probe_json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    let has_audio = astream.is_some();
    let audio_codec = astream
        .and_then(|s| s["codec_name"].as_str())
        .map(|s| s.to_string());

    // 2. Run parallel blackdetect/freezedetect + ebur128 (if audio present)
    let ffmpeg_bin = fp_core::resolve_tool_bin("ffmpeg");
    let vf_fut = Command::new(&ffmpeg_bin)
        .args([
            "-hide_banner",
            "-i",
            &path_str,
            "-vf",
            "blackdetect=d=0.4:pix_th=0.10,freezedetect=n=0.002:d=2.0",
            "-an",
            "-f",
            "null",
            "-",
        ])
        .output();

    let af_fut = async {
        if has_audio {
            Some(
                Command::new(&ffmpeg_bin)
                    .args([
                        "-hide_banner",
                        "-i",
                        &path_str,
                        "-af",
                        "ebur128=peak=true",
                        "-vn",
                        "-f",
                        "null",
                        "-",
                    ])
                    .output()
                    .await,
            )
        } else {
            None
        }
    };

    let (vf_res, af_res) = tokio::join!(vf_fut, af_fut);
    let vf_out = vf_res?;
    let vf_err = String::from_utf8_lossy(&vf_out.stderr).to_string();

    let black_spans = parse_black_spans(&vf_err);
    let freeze_spans = parse_freeze_spans_with_duration(&vf_err, duration_s);

    let mut af_failed = false;
    let (integrated_lufs, true_peak_dbtp) = match af_res {
        Some(Ok(out)) => {
            if !out.status.success() {
                af_failed = true;
            }
            let err = String::from_utf8_lossy(&out.stderr);
            parse_ebur128(&err)
        }
        Some(Err(_)) => {
            af_failed = true;
            (None, None)
        }
        None => (None, None),
    };

    let mut issues = Vec::new();
    if !vf_out.status.success() {
        issues.push(format!("FFmpeg video QA scan failed ({})", vf_out.status));
    }
    if af_failed {
        issues.push("FFmpeg audio loudness scan failed".into());
    }
    if width == 0 || height == 0 {
        issues.push("Missing or invalid video dimensions".into());
    }
    if duration_s < 0.5 {
        issues.push(format!("Video duration too short ({duration_s:.2}s)"));
    }
    if !black_spans.is_empty() {
        issues.push(format!(
            "Detected {} black-frame span(s) >= 0.4s",
            black_spans.len()
        ));
    }
    if !freeze_spans.is_empty() {
        issues.push(format!(
            "Detected {} frozen segment(s) >= 2.0s",
            freeze_spans.len()
        ));
    }
    if let Some(tp) = true_peak_dbtp {
        if tp > -0.2 {
            issues.push(format!("Audio true peak clipping: {tp:.2} dBTP (> -0.2)"));
        }
    }
    if let Some(lufs) = integrated_lufs {
        if lufs < -24.0 || lufs > -9.0 {
            issues.push(format!(
                "Integrated loudness outside Shorts target (-24 to -9 LUFS): {lufs:.1} LUFS"
            ));
        }
    }

    let passed = issues.is_empty();
    Ok(QaReport {
        video_path: clean_path_str,
        passed,
        width,
        height,
        fps,
        duration_s,
        has_audio,
        video_codec,
        audio_codec,
        integrated_lufs,
        true_peak_dbtp,
        black_spans,
        freeze_spans,
        issues,
    })
}

fn parse_fraction(s: &str) -> f64 {
    if let Some((a, b)) = s.split_once('/') {
        let num = a.parse::<f64>().unwrap_or(0.0);
        let den = b.parse::<f64>().unwrap_or(1.0);
        if den > 0.0 {
            return num / den;
        }
    }
    s.parse::<f64>().unwrap_or(0.0)
}

fn parse_black_spans(stderr: &str) -> Vec<TimeSpan> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"black_start:([0-9.]+)\s+black_end:([0-9.]+)\s+black_duration:([0-9.]+)")
            .unwrap()
    });
    re.captures_iter(stderr)
        .filter_map(|c| {
            Some(TimeSpan {
                start_s: c[1].parse().ok()?,
                end_s: c[2].parse().ok()?,
                duration_s: c[3].parse().ok()?,
            })
        })
        .collect()
}

#[cfg(test)]
fn parse_freeze_spans(stderr: &str) -> Vec<TimeSpan> {
    parse_freeze_spans_with_duration(stderr, 0.0)
}

fn parse_freeze_spans_with_duration(stderr: &str, total_duration_s: f64) -> Vec<TimeSpan> {
    static START_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static END_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static DUR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let start_re = START_RE.get_or_init(|| Regex::new(r"freeze_start:\s*([0-9.]+)").unwrap());
    let end_re = END_RE.get_or_init(|| Regex::new(r"freeze_end:\s*([0-9.]+)").unwrap());
    let dur_re = DUR_RE.get_or_init(|| Regex::new(r"freeze_duration:\s*([0-9.]+)").unwrap());

    let starts: Vec<f64> = start_re
        .captures_iter(stderr)
        .filter_map(|c| c[1].parse().ok())
        .collect();
    let ends: Vec<f64> = end_re
        .captures_iter(stderr)
        .filter_map(|c| c[1].parse().ok())
        .collect();
    let durs: Vec<f64> = dur_re
        .captures_iter(stderr)
        .filter_map(|c| c[1].parse().ok())
        .collect();

    let mut spans: Vec<TimeSpan> = starts
        .iter()
        .copied()
        .zip(ends.iter().copied())
        .zip(durs.iter().copied())
        .map(|((start_s, end_s), duration_s)| TimeSpan {
            start_s,
            end_s,
            duration_s,
        })
        .collect();

    // Catch an unclosed freeze extending to EOF (ffmpeg emits freeze_start without freeze_end).
    let closed = ends.len().min(durs.len());
    if starts.len() > closed {
        let trailing_start = starts[closed];
        let end_s = if total_duration_s > trailing_start {
            total_duration_s
        } else {
            trailing_start
        };
        let dur = (end_s - trailing_start).max(0.0);
        spans.push(TimeSpan {
            start_s: trailing_start,
            end_s,
            duration_s: dur,
        });
    }
    spans
}

fn parse_ebur128(stderr: &str) -> (Option<f64>, Option<f64>) {
    static I_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static TP_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let i_re = I_RE.get_or_init(|| Regex::new(r"I:\s*(-?[0-9.]+)\s*LUFS").unwrap());
    let tp_re = TP_RE.get_or_init(|| Regex::new(r"Peak:\s*(-?[0-9.]+)\s*dBFS").unwrap());
    let lufs = i_re
        .captures_iter(stderr)
        .last()
        .and_then(|c| c[1].parse::<f64>().ok());
    let tp = tp_re
        .captures_iter(stderr)
        .last()
        .and_then(|c| c[1].parse::<f64>().ok());
    (lufs, tp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fraction_cases() {
        assert_eq!(parse_fraction("30/1"), 30.0);
        assert!((parse_fraction("30000/1001") - 29.97002997).abs() < 1e-6);
        assert_eq!(parse_fraction("25/1"), 25.0);
        assert_eq!(parse_fraction("24"), 24.0);
        assert_eq!(parse_fraction("23.976"), 23.976);
        assert_eq!(parse_fraction("0/0"), 0.0);
        assert_eq!(parse_fraction(""), 0.0);
        assert_eq!(parse_fraction("n/a"), 0.0);
    }

    #[test]
    fn parse_black_spans_cases() {
        let stderr = "\
[blackdetect @ 000001f2a3b4c0d0] black_start:0.000000 black_end:1.200000 black_duration:1.200000
frame=  360 fps= 30 q=-0.0 size=N/A time=00:00:12.00 bitrate=N/A speed=10x
[blackdetect @ 000001f2a3b4c0d0] black_start:6.400000 black_end:7.050000 black_duration:0.650000
";
        let spans = parse_black_spans(stderr);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start_s, 0.0);
        assert_eq!(spans[0].end_s, 1.2);
        assert_eq!(spans[0].duration_s, 1.2);
        assert_eq!(spans[1].start_s, 6.4);
        assert_eq!(spans[1].end_s, 7.05);
        assert_eq!(spans[1].duration_s, 0.65);

        assert!(parse_black_spans("").is_empty());
        assert!(parse_black_spans("no black frames here").is_empty());
    }

    #[test]
    fn parse_freeze_spans_cases() {
        // Real freezedetect emits start/end/duration lines per event.
        let stderr = "\
[freezedetect @ 0000021b9c8d40a0] freeze_start: 2.500000
[freezedetect @ 0000021b9c8d40a0] freeze_end: 4.100000
[freezedetect @ 0000021b9c8d40a0] freeze_duration: 1.600000
[freezedetect @ 0000021b9c8d40a0] freeze_start: 7.000000 freeze_end: 9.450000 freeze_duration: 2.450000
";
        let spans = parse_freeze_spans(stderr);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start_s, 2.5);
        assert_eq!(spans[0].end_s, 4.1);
        assert_eq!(spans[0].duration_s, 1.6);
        assert_eq!(spans[1].start_s, 7.0);
        assert_eq!(spans[1].end_s, 9.45);
        assert_eq!(spans[1].duration_s, 2.45);

        assert!(parse_freeze_spans("").is_empty());
        assert!(parse_freeze_spans("moving video, no freeze").is_empty());

        let trailing = parse_freeze_spans_with_duration(
            "[freezedetect @ 0x1] freeze_start: 3.000000\n",
            10.0,
        );
        assert_eq!(trailing.len(), 1);
        assert_eq!(trailing[0].start_s, 3.0);
        assert_eq!(trailing[0].end_s, 10.0);
        assert_eq!(trailing[0].duration_s, 7.0);
    }

    #[test]
    fn parse_ebur128_cases() {
        // Per-frame lines come first; the final summary must win.
        let stderr = "\
[Parsed_ebur128_0 @ 0000019d8e2a10] t: 0.100000 TARGET: -23 LUFS    M: -70.0 S: -70.0 I: -70.0 LUFS       Peak: -70.0 dBFS
[Parsed_ebur128_0 @ 0000019d8e2a10] t: 4.900000 TARGET: -23 LUFS    M: -31.2 S: -28.4 I: -29.1 LUFS       Peak: -4.2 dBFS
[Parsed_ebur128_0 @ 0000019d8e2a10]
  Integrated loudness:
    I:         -16.3 LUFS
    Threshold: -26.3 LUFS

  Loudness range:
    LRA:         5.1 LU
    Threshold: -36.3 LUFS

  True peak:
    Peak:       -1.8 dBFS
";
        let (lufs, peak) = parse_ebur128(stderr);
        assert_eq!(lufs, Some(-16.3));
        assert_eq!(peak, Some(-1.8));

        let quiet = "  I:         -23.5 LUFS\n    Peak:       -9.1 dBFS\n";
        assert_eq!(parse_ebur128(quiet), (Some(-23.5), Some(-9.1)));

        assert_eq!(parse_ebur128(""), (None, None));
        assert_eq!(parse_ebur128("no loudness measured"), (None, None));
    }
}

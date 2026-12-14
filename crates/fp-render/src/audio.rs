//! FFmpeg audio mixing for Shorts: voice + ducked music bed + timed SFX,
//! loudness-normalized to a target LUFS as 48 kHz stereo PCM WAV.
//!
//! The filter-graph assembly is a pure function
//! ([`build_filter_complex`]) so every stem combination (voice-only,
//! music-only, voice+music ducking, SFX delays) is unit-testable without
//! spawning FFmpeg; [`mix_audio`] only resolves files and runs the graph.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use super::{RenderError, RenderResult};

/// One timed sound-effect input: file, placement, and gain.
#[derive(Debug, Clone, PartialEq)]
pub struct SfxInput {
    pub path: PathBuf,
    pub at_s: f64,
    pub gain_db: f64,
}

/// Everything [`mix_audio`] needs: already-resolved absolute paths plus
/// the musical choices (music gain, ducking, loudness target).
#[derive(Debug, Clone)]
pub struct AudioMixRequest {
    pub voice_file: Option<PathBuf>,
    pub music_file: Option<PathBuf>,
    pub sfx: Vec<SfxInput>,
    /// Explicit music gain; `None` resolves to -14 dB with voice, -6 dB music-only.
    pub music_gain_db: Option<f64>,
    pub duck_music: bool,
    pub target_lufs: f64,
    pub out_file: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioMixReport {
    pub output_path: String,
    pub target_lufs: f64,
    pub music_gain_db: Option<f64>,
    pub duck_music: bool,
    pub has_voice: bool,
    pub has_music: bool,
    pub sfx_count: usize,
    pub elapsed_ms: u128,
    /// Pass 1 measured integrated loudness (`input_i`) of the pre-loudnorm
    /// stem mix, when two-pass measurement succeeded.
    pub measured_lufs: Option<f64>,
    /// True when the output used two-pass linear `loudnorm` (pass 2 fed
    /// with the pass 1 measurements); false on the single-pass fallback.
    pub two_pass: bool,
}

/// Metrics measured by a `loudnorm=...:print_format=json` pass-1 run,
/// parsed from the JSON block FFmpeg prints to stderr.
#[derive(Debug, Clone, PartialEq)]
pub struct LoudnormMeasurement {
    pub input_i: f64,
    pub input_tp: f64,
    pub input_lra: f64,
    pub input_thresh: f64,
    pub target_offset: f64,
}

/// Parse the last `loudnorm` JSON metrics block in FFmpeg stderr.
///
/// Returns `None` when no complete block parses, when a field is
/// missing/non-numeric, or when `input_i` is not finite (pure silence
/// measures `-inf`, which cannot drive a linear pass).
pub fn parse_loudnorm_measurement(stderr: &str) -> Option<LoudnormMeasurement> {
    fn value_f64(v: &serde_json::Value) -> Option<f64> {
        match v {
            serde_json::Value::Number(n) => n.as_f64(),
            serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }
    let mut found: Option<LoudnormMeasurement> = None;
    let mut rest = stderr;
    while let Some(open) = rest.find('{') {
        let Some(close_rel) = rest[open..].find('}') else {
            break;
        };
        let block = &rest[open..=open + close_rel];
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(block) {
            if v.get("input_i").is_some() {
                let parsed = (|| {
                    Some(LoudnormMeasurement {
                        input_i: value_f64(v.get("input_i")?)?,
                        input_tp: value_f64(v.get("input_tp")?)?,
                        input_lra: value_f64(v.get("input_lra")?)?,
                        input_thresh: value_f64(v.get("input_thresh")?)?,
                        target_offset: value_f64(v.get("target_offset")?)?,
                    })
                })();
                if let Some(m) = parsed {
                    if m.input_i.is_finite() {
                        found = Some(m);
                    } else {
                        // Silence (-inf): not usable for a linear pass.
                        found = None;
                    }
                }
            }
        }
        rest = &rest[open + close_rel + 1..];
    }
    found
}

/// Music bed gain: explicit value wins, otherwise duck-friendly defaults
/// (-14 dB under a voice, a louder -6 dB for a music-only bed).
pub fn resolve_music_gain(has_voice: bool, explicit: Option<f64>) -> f64 {
    explicit.unwrap_or(if has_voice { -14.0 } else { -6.0 })
}

fn fmt_gain(gain_db: f64) -> String {
    format!("{gain_db}")
}

fn fmt_measured(v: f64) -> String {
    format!("{v:.2}")
}

/// Assemble the FFmpeg `filter_complex` graph for a mix, ending in the
/// supplied `loudnorm` chain labelled `[aout]`.
///
/// `sfx` is `(delay_ms, gain_db)` per effect, in input order: voice (if
/// any) is input 0, music follows, then each SFX.
fn build_graph_with_loudnorm(
    has_voice: bool,
    has_music: bool,
    sfx: &[(u32, f64)],
    music_gain_db: f64,
    duck_music: bool,
    loudnorm: &str,
) -> String {
    let mut voice_idx: Option<usize> = None;
    let mut music_idx: Option<usize> = None;
    let mut next = 0usize;
    if has_voice {
        voice_idx = Some(next);
        next += 1;
    }
    if has_music {
        music_idx = Some(next);
        next += 1;
    }
    let sfx_start = next;

    let mut segments: Vec<String> = Vec::new();
    let mut mix_labels: Vec<String> = Vec::new();

    if has_voice && has_music && duck_music {
        let (v, m) = (voice_idx.unwrap(), music_idx.unwrap());
        segments.push(format!("[{m}:a]volume={}dB[music_g]", fmt_gain(music_gain_db)));
        segments.push(format!("[{v}:a]asplit=2[voice_main][voice_sc]"));
        segments.push(
            "[music_g][voice_sc]sidechaincompress=threshold=0.03:ratio=4:attack=200:release=1000[music_duck]"
                .to_string(),
        );
        mix_labels.push("voice_main".to_string());
        mix_labels.push("music_duck".to_string());
    } else {
        if let Some(v) = voice_idx {
            mix_labels.push(format!("{v}:a"));
        }
        if let Some(m) = music_idx {
            segments.push(format!("[{m}:a]volume={}dB[music_g]", fmt_gain(music_gain_db)));
            mix_labels.push("music_g".to_string());
        }
    }

    for (i, &(delay_ms, gain_db)) in sfx.iter().enumerate() {
        let idx = sfx_start + i;
        segments.push(format!(
            "[{idx}:a]adelay={delay_ms}|{delay_ms},volume={}dB[sfx{i}]",
            fmt_gain(gain_db)
        ));
        mix_labels.push(format!("sfx{i}"));
    }

    if mix_labels.len() == 1 {
        segments.push(format!("[{}]{loudnorm}[aout]", mix_labels[0]));
    } else if mix_labels.len() > 1 {
        let chain: String = mix_labels
            .iter()
            .map(|label| format!("[{label}]"))
            .collect::<Vec<_>>()
            .join("");
        segments.push(format!(
            "{chain}amix=inputs={}:duration=longest:dropout_transition=0,{loudnorm}[aout]",
            mix_labels.len()
        ));
    }
    segments.join(";")
}

/// Single-pass graph: the stem mix ending in a plain `loudnorm` at
/// `target_lufs` (true-peak ceiling -1.2 dB, LRA 7) labelled `[aout]`.
#[allow(clippy::too_many_arguments)]
pub fn build_filter_complex(
    has_voice: bool,
    has_music: bool,
    sfx: &[(u32, f64)],
    music_gain_db: f64,
    duck_music: bool,
    target_lufs: f64,
) -> String {
    let loudnorm = format!("loudnorm=I={target_lufs}:TP=-1.5:LRA=7,alimiter=limit=0.85:level=false");
    build_graph_with_loudnorm(has_voice, has_music, sfx, music_gain_db, duck_music, &loudnorm)
}

/// Pass-1 measurement graph: the exact pre-loudnorm stem mix ending in
/// `loudnorm=...:print_format=json` (run to `-f null -`, metrics parsed
/// from FFmpeg stderr by [`parse_loudnorm_measurement`]).
#[allow(clippy::too_many_arguments)]
pub fn build_pass1_filter_complex(
    has_voice: bool,
    has_music: bool,
    sfx: &[(u32, f64)],
    music_gain_db: f64,
    duck_music: bool,
    target_lufs: f64,
) -> String {
    let loudnorm = format!("loudnorm=I={target_lufs}:TP=-1.5:LRA=7:print_format=json");
    build_graph_with_loudnorm(has_voice, has_music, sfx, music_gain_db, duck_music, &loudnorm)
}

/// Pass-2 linear graph: the same stem mix ending in a linear
/// `loudnorm` fed with the pass-1 measurements, so the integrated
/// loudness lands tightly on `target_lufs`.
#[allow(clippy::too_many_arguments)]
pub fn build_pass2_filter_complex(
    has_voice: bool,
    has_music: bool,
    sfx: &[(u32, f64)],
    music_gain_db: f64,
    duck_music: bool,
    target_lufs: f64,
    measured: &LoudnormMeasurement,
) -> String {
    let loudnorm = format!(
        "loudnorm=I={target_lufs}:TP=-1.5:LRA=7:\
measured_I={}:measured_LRA={}:measured_TP={}:measured_thresh={}:offset={}:\
linear=true:print_format=summary,alimiter=limit=0.85:level=false",
        fmt_measured(measured.input_i),
        fmt_measured(measured.input_lra),
        fmt_measured(measured.input_tp),
        fmt_measured(measured.input_thresh),
        fmt_measured(measured.target_offset),
    );
    build_graph_with_loudnorm(has_voice, has_music, sfx, music_gain_db, duck_music, &loudnorm)
}

fn ffmpeg_args(inputs: &[&PathBuf], graph: &str, output_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = vec!["-y".into(), "-hide_banner".into()];
    for input in inputs {
        args.push("-i".into());
        args.push(input.to_string_lossy().to_string());
    }
    args.push("-filter_complex".into());
    args.push(graph.to_string());
    args.push("-map".into());
    args.push("[aout]".into());
    args.extend(output_args.iter().cloned());
    args
}

/// Mix the requested stems into `out_file` (48 kHz stereo PCM WAV)
/// through FFmpeg, loudness-normalized to the requested target.
pub async fn mix_audio(req: &AudioMixRequest) -> RenderResult<AudioMixReport> {
    let start = std::time::Instant::now();
    let has_voice = req.voice_file.is_some();
    let has_music = req.music_file.is_some();
    if !has_voice && !has_music && req.sfx.is_empty() {
        return Err(RenderError::Ffmpeg(
            "audio_mix needs at least one input (voice_file, music_file, or sfx)".into(),
        ));
    }
    let mut inputs: Vec<&PathBuf> = Vec::new();
    if let Some(p) = &req.voice_file {
        inputs.push(p);
    }
    if let Some(p) = &req.music_file {
        inputs.push(p);
    }
    for sfx in &req.sfx {
        inputs.push(&sfx.path);
    }
    for input in &inputs {
        if !input.is_file() {
            return Err(RenderError::Ffmpeg(format!(
                "audio_mix input not found: {}",
                fp_core::clean_path_string(input)
            )));
        }
    }
    if let Some(parent) = req.out_file.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let music_gain_db = resolve_music_gain(has_voice, req.music_gain_db);
    let sfx_delays: Vec<(u32, f64)> = req
        .sfx
        .iter()
        .map(|s| ((s.at_s.max(0.0) * 1000.0).round() as u32, s.gain_db))
        .collect();
    let duck = req.duck_music && has_voice && has_music;

    // Pass 1 (two-pass loudnorm): run the exact stem-mix graph ending in
    // `loudnorm=...:print_format=json` to the null muxer and parse the
    // metrics FFmpeg prints to stderr. No `-loglevel error` here: it
    // would suppress the JSON block. Silence (-inf) or any parse/run
    // failure falls back to the single-pass graph below.
    let pass1_graph = build_pass1_filter_complex(
        has_voice,
        has_music,
        &sfx_delays,
        music_gain_db,
        duck,
        req.target_lufs,
    );
    let pass1_args = ffmpeg_args(
        &inputs,
        &pass1_graph,
        &["-f".to_string(), "null".to_string(), "-".to_string()],
    );
    let ffmpeg_bin = fp_core::resolve_tool_bin("ffmpeg");
    let measured = match tokio::process::Command::new(&ffmpeg_bin)
        .args(&pass1_args)
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            parse_loudnorm_measurement(&String::from_utf8_lossy(&out.stderr))
        }
        _ => None,
    };

    // Pass 2 (or single-pass fallback): linear loudnorm fed with the
    // pass-1 measurements, else the plain single-pass graph.
    let (graph, two_pass, measured_lufs) = match &measured {
        Some(m) => (
            build_pass2_filter_complex(
                has_voice,
                has_music,
                &sfx_delays,
                music_gain_db,
                duck,
                req.target_lufs,
                m,
            ),
            true,
            Some(m.input_i),
        ),
        None => (
            build_filter_complex(
                has_voice,
                has_music,
                &sfx_delays,
                music_gain_db,
                duck,
                req.target_lufs,
            ),
            false,
            None,
        ),
    };

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    for input in &inputs {
        args.push("-i".into());
        args.push(input.to_string_lossy().to_string());
    }
    args.extend(
        [
            "-filter_complex",
            &graph,
            "-map",
            "[aout]",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-c:a",
            "pcm_s16le",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(req.out_file.to_string_lossy().to_string());

    let output = tokio::process::Command::new(&ffmpeg_bin)
        .args(&args)
        .output()
        .await
        .map_err(|e| RenderError::Ffmpeg(format!("failed to start ffmpeg for audio_mix: {e}")))?;
    if !output.status.success() {
        return Err(RenderError::Ffmpeg(format!(
            "ffmpeg audio_mix exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let produced = std::fs::metadata(&req.out_file).map(|m| m.len()).unwrap_or(0);
    if produced <= 44 {
        return Err(RenderError::Ffmpeg(
            "ffmpeg audio_mix produced no audio output".into(),
        ));
    }

    Ok(AudioMixReport {
        output_path: fp_core::clean_path_string(&req.out_file),
        target_lufs: req.target_lufs,
        music_gain_db: if has_music { Some(music_gain_db) } else { None },
        duck_music: req.duck_music && has_voice && has_music,
        has_voice,
        has_music,
        sfx_count: req.sfx.len(),
        elapsed_ms: start.elapsed().as_millis(),
        measured_lufs,
        two_pass,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_only_graph_is_loudnorm_only() {
        let graph = build_filter_complex(true, false, &[], -14.0, true, -15.0);
        assert_eq!(graph, "[0:a]loudnorm=I=-15:TP=-1.5:LRA=7,alimiter=limit=0.85:level=false[aout]");
        assert!(!graph.contains("sidechaincompress"));
        assert!(!graph.contains("amix"));
    }

    #[test]
    fn music_only_graph_uses_music_only_default_gain() {
        let gain = resolve_music_gain(false, None);
        assert_eq!(gain, -6.0);
        let graph = build_filter_complex(false, true, &[], gain, true, -15.0);
        assert!(graph.contains("[0:a]volume=-6dB[music_g]"), "{graph}");
        assert!(graph.contains("[music_g]loudnorm=I=-15:TP=-1.5:LRA=7,alimiter=limit=0.85:level=false[aout]"), "{graph}");
        assert!(!graph.contains("sidechaincompress"), "{graph}");
    }

    #[test]
    fn voice_and_music_ducking_graph() {
        let gain = resolve_music_gain(true, None);
        assert_eq!(gain, -14.0);
        let graph = build_filter_complex(true, true, &[], gain, true, -15.0);
        assert!(graph.contains("[1:a]volume=-14dB[music_g]"), "{graph}");
        assert!(graph.contains("[0:a]asplit=2[voice_main][voice_sc]"), "{graph}");
        assert!(graph.contains("sidechaincompress"), "{graph}");
        assert!(graph.contains("amix=inputs=2:duration=longest"), "{graph}");
        assert!(graph.contains("[voice_main][music_duck]amix"), "{graph}");
        assert!(graph.contains("loudnorm=I=-15:TP=-1.5:LRA=7,alimiter=limit=0.85:level=false"), "{graph}");
    }

    #[test]
    fn voice_and_music_without_ducking_uses_plain_amix() {
        let graph = build_filter_complex(true, true, &[], -14.0, false, -15.0);
        assert!(!graph.contains("sidechaincompress"), "{graph}");
        assert!(graph.contains("[0:a][music_g]amix=inputs=2"), "{graph}");
    }

    #[test]
    fn sfx_delays_and_gains_are_in_the_graph() {
        // voice + music + 2 SFX at 1.2s/-4dB and 3.0s/-6dB.
        let graph = build_filter_complex(
            true,
            true,
            &[(1200, -4.0), (3000, -6.0)],
            -14.0,
            true,
            -15.0,
        );
        assert!(graph.contains("[2:a]adelay=1200|1200,volume=-4dB[sfx0]"), "{graph}");
        assert!(graph.contains("[3:a]adelay=3000|3000,volume=-6dB[sfx1]"), "{graph}");
        assert!(graph.contains("amix=inputs=4:duration=longest"), "{graph}");

        // Voice + SFX only: SFX input index shifts down to 1.
        let graph = build_filter_complex(true, false, &[(500, 0.0)], -14.0, true, -14.0);
        assert!(graph.contains("[1:a]adelay=500|500,volume=0dB[sfx0]"), "{graph}");
        assert!(graph.contains("[0:a][sfx0]amix=inputs=2"), "{graph}");
        assert!(graph.contains("loudnorm=I=-14:TP=-1.5:LRA=7,alimiter=limit=0.85:level=false"), "{graph}");
    }

    #[test]
    fn explicit_music_gain_wins_over_defaults() {
        assert_eq!(resolve_music_gain(true, Some(-20.0)), -20.0);
        assert_eq!(resolve_music_gain(false, Some(-3.5)), -3.5);
        let graph = build_filter_complex(false, true, &[], resolve_music_gain(false, Some(-3.5)), true, -15.0);
        assert!(graph.contains("volume=-3.5dB"), "{graph}");
    }

    #[test]
    fn pass1_graph_ends_with_print_format_json() {
        let graph = build_pass1_filter_complex(true, true, &[(1200, -4.0)], -14.0, true, -15.0);
        assert!(graph.contains("sidechaincompress"), "{graph}");
        assert!(graph.contains("[2:a]adelay=1200|1200,volume=-4dB[sfx0]"), "{graph}");
        assert!(graph.contains("loudnorm=I=-15:TP=-1.5:LRA=7:print_format=json[aout]"), "{graph}");
        // The pre-loudnorm stem mix is identical to the single-pass graph.
        let single = build_filter_complex(true, true, &[(1200, -4.0)], -14.0, true, -15.0);
        let single_prefix = single.split("loudnorm=").next().unwrap();
        assert!(graph.starts_with(single_prefix), "{graph} vs {single}");
    }

    #[test]
    fn parse_loudnorm_json_from_realistic_stderr() {
        let stderr = "\
Input #0, wav, from 'mix.wav':
[Parsed_loudnorm_1 @ 00000162c56f7c40] \r
{\r
\t\"input_i\" : \"-19.59\",\r
\t\"input_tp\" : \"-11.38\",\r
\t\"input_lra\" : \"1.70\",\r
\t\"input_thresh\" : \"-29.59\",\r
\t\"output_i\" : \"-15.27\",\r
\t\"output_tp\" : \"-7.17\",\r
\t\"output_lra\" : \"1.20\",\r
\t\"output_thresh\" : \"-25.27\",\r
\t\"normalization_type\" : \"dynamic\",\r
\t\"target_offset\" : \"0.27\"\r
}\r
[out#0/null @ 00000162c565f9c0] size=N/A time=00:00:12.00\r
";
        let m = parse_loudnorm_measurement(stderr).expect("metrics block parses");
        assert!((m.input_i - -19.59).abs() < 1e-9, "{m:?}");
        assert!((m.input_tp - -11.38).abs() < 1e-9, "{m:?}");
        assert!((m.input_lra - 1.70).abs() < 1e-9, "{m:?}");
        assert!((m.input_thresh - -29.59).abs() < 1e-9, "{m:?}");
        assert!((m.target_offset - 0.27).abs() < 1e-9, "{m:?}");

        // The last complete block wins when stderr carries more than one.
        let twice = format!("{stderr}{stderr}");
        let m2 = parse_loudnorm_measurement(&twice).expect("last block parses");
        assert!((m2.input_i - -19.59).abs() < 1e-9, "{m2:?}");
    }

    #[test]
    fn parse_loudnorm_json_rejects_silence_and_garbage() {
        // Pure silence measures input_i = "-inf": unusable for linear pass.
        let silence = "{\n\t\"input_i\" : \"-inf\",\n\t\"input_tp\" : \"-inf\",\n\t\"input_lra\" : \"0.00\",\n\t\"input_thresh\" : \"-inf\",\n\t\"target_offset\" : \"0.00\"\n}\n";
        assert_eq!(parse_loudnorm_measurement(silence), None);
        assert_eq!(parse_loudnorm_measurement(""), None);
        assert_eq!(parse_loudnorm_measurement("no json here"), None);
        assert_eq!(parse_loudnorm_measurement("{\"input_i\": \"-19.59\""), None);
        assert_eq!(parse_loudnorm_measurement("{\"other\": 1}"), None);
    }

    #[test]
    fn pass2_graph_is_linear_with_measured_values() {
        let measured = LoudnormMeasurement {
            input_i: -19.59,
            input_tp: -11.38,
            input_lra: 1.70,
            input_thresh: -29.59,
            target_offset: 0.27,
        };
        let graph = build_pass2_filter_complex(true, true, &[], -14.0, true, -15.0, &measured);
        assert!(graph.contains("[1:a]volume=-14dB[music_g]"), "{graph}");
        assert!(graph.contains("sidechaincompress"), "{graph}");
        assert!(
            graph.contains(
                "loudnorm=I=-15:TP=-1.5:LRA=7:measured_I=-19.59:measured_LRA=1.70:\
measured_TP=-11.38:measured_thresh=-29.59:offset=0.27:linear=true:print_format=summary,alimiter=limit=0.85:level=false[aout]"
            ),
            "{graph}"
        );
        // Stem mix (pre-loudnorm) matches pass 1 exactly.
        let pass1 = build_pass1_filter_complex(true, true, &[], -14.0, true, -15.0);
        assert_eq!(
            graph.split("loudnorm=").next(),
            pass1.split("loudnorm=").next()
        );
    }
}

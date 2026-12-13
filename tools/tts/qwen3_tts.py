#!/usr/bin/env python3
"""FxckStudio local Qwen3-TTS (`Aiden`) neural voice worker.

100% local, zero API keys. Runs inside ``.venv-tts`` (PyTorch CUDA +
``qwen-tts`` + ``faster-whisper``). Two modes:

One-shot CLI::

    python tools/tts/qwen3_tts.py --text "..." --speaker Aiden \
        --language English --instruct "..." \
        --out audio/voice.wav --words data/words.json

Warm HTTP daemon (used by the Rust ``QwenTtsPool``)::

    python tools/tts/qwen3_tts.py --serve-port 0

Prints ``QWEN3_TTS_READY http://127.0.0.1:<port>`` immediately
(lazy model load on the first ``/synthesize`` call, so startup and
``GET /health`` are instant; the model then stays hot in VRAM).
``POST /synthesize`` accepts ``{text, speaker, language, instruct,
out_wav, out_words_json}`` and returns the same report JSON as the
one-shot CLI, whose final stdout line is that report.
``POST /shutdown`` replies ``{"status": "shutting_down"}``, releases
CUDA memory, and exits the HTTP server. With ``--parent-pid <pid>``
a watchdog thread exits the process within ~2s if the spawning
``fxckstudio.exe`` dies, so a GPU daemon can never leak.

Pipeline: Qwen3-TTS custom-voice synthesis -> 48 kHz stereo
``pcm_s16le`` WAV (ffmpeg) -> faster-whisper word timestamps ->
lookahead alignment back onto the exact script words, written as
contiguous ``[{word, start, end}]`` to the words JSON.

Model: ``Qwen/Qwen3-TTS-12Hz-1.7B-CustomVoice`` primary, clean
fallback to ``Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice`` on load failure
(override with ``FXCK_QWEN_MODEL``). ``HF_HOME`` is forced to
``<studio_root>/.cache/hf`` unless already set, and
``HF_HUB_CACHE`` (which takes precedence over
``HF_HOME``) is pinned to ``<studio_root>/.cache/hf/hub`` while any
inherited ``TRANSFORMERS_CACHE`` is popped (deprecated in
transformers v5), so every download stays inside the workspace.
"""

from __future__ import annotations

import argparse
import gc
import inspect
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from pathlib import Path

STUDIO_ROOT = Path(__file__).resolve().parents[2]
if not os.environ.get("HF_HOME"):
    os.environ["HF_HOME"] = str(STUDIO_ROOT / ".cache" / "hf")
# HF_HUB_CACHE takes precedence over HF_HOME in huggingface_hub, so a
# stray user-level value would silently move downloads outside the
# workspace. Pin it into the workspace hub cache unconditionally
# (containment beats inheritance). TRANSFORMERS_CACHE is deprecated
# in transformers v5 (FutureWarning) and also takes precedence, so
# pop any inherited value instead of pinning it: HF_HUB_CACHE alone
# keeps every download inside the workspace with no warning.
_HUB_CACHE = str(STUDIO_ROOT / ".cache" / "hf" / "hub")
os.environ["HF_HUB_CACHE"] = _HUB_CACHE
os.environ.pop("TRANSFORMERS_CACHE", None)

PRIMARY_MODEL = os.environ.get(
    "FXCK_QWEN_MODEL", "Qwen/Qwen3-TTS-12Hz-1.7B-CustomVoice"
)
FALLBACK_MODEL = os.environ.get("FXCK_QWEN_FALLBACK_MODEL", "").strip()
WHISPER_MODEL = os.environ.get("FXCK_WHISPER_MODEL", "small")


def log(*args: object) -> None:
    print(*args, file=sys.stderr, flush=True)


# ---------------------------------------------------------------------------
# Model loading (lazy, cached; clean 1.7B -> 0.6B fallback)
# ---------------------------------------------------------------------------

_MODEL = None
_MODEL_ID = None
_DEVICE = None
_WHISPER = None
_LOCK = threading.Lock()


def _device_and_dtype():
    import torch

    if torch.cuda.is_available():
        # bf16 on every CUDA GPU here: fp16 deterministically hits a
        # CUDA device-side assert (TensorCompare.cu `input[0] != 0`)
        # inside the code-predictor sampling loop on Turing-class CUDA GPUs /
        # torch 2.5.1+cu124 combo, while bf16 generates cleanly.
        return "cuda:0", torch.bfloat16
    return "cpu", torch.float32


def ensure_model():
    global _MODEL, _MODEL_ID, _DEVICE
    if _MODEL is not None:
        return _MODEL, _MODEL_ID, _DEVICE
    import torch
    from qwen_tts import Qwen3TTSModel

    device, dtype = _device_and_dtype()
    last_error: Exception | None = None
    candidates = [PRIMARY_MODEL] + ([FALLBACK_MODEL] if FALLBACK_MODEL and FALLBACK_MODEL != PRIMARY_MODEL else [])
    for model_id in candidates:
        try:
            log(f"loading Qwen3-TTS {model_id} on {device} dtype={dtype} ...")
            model = Qwen3TTSModel.from_pretrained(
                model_id, device_map=device, dtype=dtype
            )
            _MODEL, _MODEL_ID, _DEVICE = model, model_id, device
            try:
                speakers = model.get_supported_speakers()
                log(f"supported speakers: {speakers}")
            except Exception:
                pass  # synthesis smoke test is the authority
            log(f"Qwen3-TTS ready: {model_id} on {device}")
            return _MODEL, _MODEL_ID, _DEVICE
        except Exception as exc:  # OOM, unsupported op, download error...
            last_error = exc
            log(f"WARNING: failed to load {model_id}: {exc!r}")
            traceback.print_exc(file=sys.stderr)
            if torch.cuda.is_available():
                torch.cuda.empty_cache()
    raise RuntimeError(f"could not load any Qwen3-TTS model: {last_error!r}")


def ensure_whisper():
    global _WHISPER
    if _WHISPER is not None:
        return _WHISPER
    from faster_whisper import WhisperModel

    device = "cuda" if _device_is_cuda() else "cpu"
    compute = "float16" if device == "cuda" else "int8"
    log(f"loading faster-whisper {WHISPER_MODEL} on {device} ({compute}) ...")
    _WHISPER = WhisperModel(WHISPER_MODEL, device=device, compute_type=compute)
    return _WHISPER


def _device_is_cuda() -> bool:
    try:
        import torch

        return torch.cuda.is_available()
    except Exception:
        return False


# ---------------------------------------------------------------------------
# Synthesis + 48 kHz conversion + whisper alignment
# ---------------------------------------------------------------------------


def _as_mono_numpy(wav) -> "object":
    import numpy as np

    if hasattr(wav, "detach"):  # torch tensor
        wav = wav.detach().cpu().float().numpy()
    arr = np.asarray(wav, dtype=np.float32).reshape(-1)
    return arr


def _release_cuda_cache() -> None:
    """VRAM hygiene: drop Python-side references and hand freed CUDA
    blocks back to the driver so VRAM stays flat across unlimited
    back-to-back syntheses (no per-call creep)."""
    gc.collect()
    try:
        import torch

        if torch.cuda.is_available():
            torch.cuda.empty_cache()
    except Exception:
        pass


def _generate_wav(model, text: str, speaker: str, language: str, instruct: str):
    import torch

    kwargs = {"text": text, "language": language, "speaker": speaker}
    params = inspect.signature(model.generate_custom_voice).parameters
    if instruct and "instruct" in params:
        kwargs["instruct"] = instruct
    # inference_mode: no autograd graph is built or retained for the
    # generated waveform, so per-call GPU allocations are freed as
    # soon as the numpy copy below lands.
    with torch.inference_mode():
        wavs, sample_rate = model.generate_custom_voice(**kwargs)
        if isinstance(wavs, (list, tuple)):
            first = wavs[0] if wavs else None
        else:
            first = wavs
        if first is None:
            raise RuntimeError("Qwen3-TTS returned no audio")
        mono = _as_mono_numpy(first)
        # Own an independent CPU copy before dropping every GPU-side
        # reference to the generated tensors.
        mono = mono.copy()
    del wavs, first
    _release_cuda_cache()
    return mono, int(sample_rate)


def _resample_fallback(mono, src_sr: int, dst_path: Path) -> None:
    """Pure-numpy linear resample to 48 kHz stereo (ffmpeg fallback)."""
    import numpy as np
    import soundfile as sf

    if src_sr != 48000:
        n_out = int(round(len(mono) * 48000 / src_sr))
        mono = np.interp(
            np.linspace(0, len(mono) - 1, n_out), np.arange(len(mono)), mono
        ).astype(np.float32)
    stereo = np.column_stack([mono, mono])
    sf.write(str(dst_path), stereo, 48000, subtype="PCM_16")


def _convert_48k(raw_path: Path, out_path: Path, mono, src_sr: int) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    result = subprocess.run(
        [
            "ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
            "-i", str(raw_path),
            "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le",
            str(out_path),
        ],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0 or not out_path.is_file() or out_path.stat().st_size <= 44:
        log(f"ffmpeg conversion failed ({result.stderr.strip()[:200]}); numpy fallback")
        _resample_fallback(mono, src_sr, out_path)


def _normalize_token(word: str) -> str:
    return "".join(c.lower() for c in word if c.isascii() and c.isalnum())


def align_script_to_whisper(script: str, whisper_words: list, duration_s: float) -> list:
    """Map measured whisper timings onto the exact script words.

    Lookahead token matching (mirrors the Rust helper); unmatched
    script words interpolate between neighbouring anchors; empty ASR
    falls back to even spacing. Output is contiguous.
    """
    script_words = script.split()
    if not script_words:
        return []
    whisper_words = [w for w in whisper_words if _normalize_token(w["word"])]
    if not whisper_words:
        n = len(script_words)
        return [
            {
                "word": w,
                "start": round(i * duration_s / n, 3),
                "end": round((i + 1) * duration_s / n, 3),
            }
            for i, w in enumerate(script_words)
        ]
    anchors: list = [None] * len(script_words)
    j = 0
    for i, sw in enumerate(script_words):
        want = _normalize_token(sw)
        for k in range(j, min(j + 3, len(whisper_words))):
            if _normalize_token(whisper_words[k]["word"]) == want:
                anchors[i] = float(whisper_words[k]["start"])
                j = k + 1
                break
    dur = duration_s if duration_s > 0 else float(whisper_words[-1]["end"])
    starts = []
    for i in range(len(script_words)):
        if anchors[i] is not None:
            starts.append(anchors[i])
            continue
        prev = next(
            ((k, anchors[k]) for k in range(i - 1, -1, -1) if anchors[k] is not None), None
        )
        nxt = next(
            ((k, anchors[k]) for k in range(i + 1, len(script_words)) if anchors[k] is not None),
            None,
        )
        if prev and nxt:
            starts.append(prev[1] + (nxt[1] - prev[1]) * (i - prev[0]) / (nxt[0] - prev[0]))
        elif prev:
            span = dur - prev[1]
            starts.append(
                prev[1] + span * (i - prev[0]) / max(1, len(script_words) - prev[0])
                if span > 0
                else prev[1]
            )
        elif nxt:
            starts.append(nxt[1] * i / nxt[0] if nxt[0] > 0 else nxt[1])
        else:
            starts.append(i * dur / len(script_words))
    out = []
    for i, word in enumerate(script_words):
        start = min(max(starts[i], 0.0), dur) if dur > 0 else max(starts[i], 0.0)
        end = starts[i + 1] if i + 1 < len(starts) else dur
        end = min(max(end, start), dur) if dur > 0 else max(end, start)
        out.append({"word": word, "start": round(start, 3), "end": round(end, 3)})
    return out


def _wav_duration_s(path: Path) -> float:
    try:
        import soundfile as sf

        info = sf.info(str(path))
        if info.samplerate > 0 and info.frames > 0:
            return info.frames / float(info.samplerate)
    except Exception:
        pass
    try:
        result = subprocess.run(
            [
                "ffprobe", "-v", "error", "-show_entries", "format=duration",
                "-of", "default=noprint_wrappers=1:nokey=1", str(path),
            ],
            capture_output=True,
            text=True,
            timeout=30,
        )
        value = float(result.stdout.strip())
        if value > 0:
            return value
    except Exception:
        pass
    return 0.0


def synthesize(
    text: str,
    speaker: str = "Aiden",
    language: str = "English",
    instruct: str = "",
    out_wav: str | Path = "audio/voice.wav",
    out_words: str | Path = "data/words.json",
) -> dict:
    started = time.time()
    text = (text or "").strip()
    if not text:
        raise ValueError("text must not be empty")
    speaker = (speaker or "").strip() or "Aiden"
    if speaker.lower() == "default":
        speaker = "Aiden"
    language = (language or "").strip() or "English"
    out_path = Path(out_wav)
    words_path = Path(out_words)
    with _LOCK:
        model, model_id, device = ensure_model()
        mono, src_sr = _generate_wav(model, text, speaker, language, instruct or "")
        out_path.parent.mkdir(parents=True, exist_ok=True)
        words_path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="fxck-tts-") as tmp:
            raw_path = Path(tmp) / "raw.wav"
            import soundfile as sf

            sf.write(str(raw_path), mono, src_sr, subtype="PCM_16")
            _convert_48k(raw_path, out_path, mono, src_sr)
        duration_s = _wav_duration_s(out_path)
        whisper = ensure_whisper()
        asr_words = []
        try:
            # Resample the in-memory synthesis waveform directly to 16 kHz
            # mono ndarray (skips reading the 48 kHz WAV back from disk and
            # bypasses PyAV 19.x's `metadata_errors` kwarg incompatibility).
            import numpy as np

            mono16 = mono
            if src_sr != 16000:
                n_out = int(round(len(mono16) * 16000 / src_sr))
                mono16 = np.interp(
                    np.linspace(0, len(mono16) - 1, n_out),
                    np.arange(len(mono16)), mono16,
                ).astype(np.float32)
            segments, _info = whisper.transcribe(
                mono16,
                word_timestamps=True,
                vad_filter=False,
                language="en" if language.lower().startswith("english") else None,
            )
            for segment in segments:
                for word in segment.words or []:
                    asr_words.append(
                        {
                            "word": word.word.strip(),
                            "start": float(word.start),
                            "end": float(word.end),
                        }
                    )
        except Exception as exc:
            log(f"WARNING: faster-whisper alignment failed ({exc!r}); even fallback")
        aligned = align_script_to_whisper(text, asr_words, duration_s)
        words_path.write_text(json.dumps(aligned, indent=2) + "\n", encoding="utf-8")
    return {
        "output_path": str(out_path),
        "words_path": str(words_path),
        "duration_s": duration_s,
        "word_count": len(aligned),
        "voice_used": speaker,
        "model_id": model_id,
        "device": device,
        "backend": "qwen3-tts",
        "elapsed_ms": int((time.time() - started) * 1000),
    }


# ---------------------------------------------------------------------------
# Warm HTTP daemon + CLI
# ---------------------------------------------------------------------------


def _parent_alive(pid: int) -> bool:
    """True while `pid` exists and has not exited (single-probe)."""
    if pid <= 0:
        return True
    if os.name == "nt":
        import ctypes

        kernel32 = ctypes.windll.kernel32
        kernel32.OpenProcess.restype = ctypes.c_void_p
        kernel32.OpenProcess.argtypes = [ctypes.c_ulong, ctypes.c_bool, ctypes.c_ulong]
        kernel32.GetExitCodeProcess.restype = ctypes.c_bool
        kernel32.GetExitCodeProcess.argtypes = [
            ctypes.c_void_p,
            ctypes.POINTER(ctypes.c_ulong),
        ]
        kernel32.CloseHandle.restype = ctypes.c_bool
        kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
        # PROCESS_QUERY_LIMITED_INFORMATION (0x1000) needs no admin
        # rights and suffices for GetExitCodeProcess.
        handle = kernel32.OpenProcess(0x1000, False, pid)
        if not handle:
            return False
        try:
            code = ctypes.c_ulong(0)
            if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)):
                return False
            return code.value == 259  # STILL_ACTIVE
        finally:
            kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def _start_parent_watchdog(parent_pid: int) -> None:
    """Daemon watchdog: if the spawning `fxckstudio.exe` dies (even a
    hard kill the Job Object somehow missed), exit cleanly within ~2s
    instead of leaking a GPU daemon holding ~4.5 GB of VRAM forever.
    Stdout/stderr are pipes owned by the parent, so just die."""
    if not parent_pid or parent_pid <= 0:
        return

    def watch() -> None:
        while True:
            time.sleep(2)
            if not _parent_alive(parent_pid):
                log(f"parent pid {parent_pid} gone; watchdog exiting")
                os._exit(0)

    threading.Thread(target=watch, daemon=True, name="parent-watchdog").start()


def serve(port: int) -> int:
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    class Handler(BaseHTTPRequestHandler):
        def _send_json(self, status: int, payload: dict) -> None:
            body = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):  # noqa: N802 (stdlib naming)
            if self.path.rstrip("/") in ("/health", ""):
                self._send_json(
                    200,
                    {
                        "status": "ok",
                        "model_loaded": _MODEL is not None,
                        "model_id": _MODEL_ID or PRIMARY_MODEL,
                        "device": _DEVICE or "cuda:0",
                        "backend": "qwen3-tts",
                    },
                )
            else:
                self._send_json(404, {"error": f"not found: {self.path}"})

        def do_POST(self):  # noqa: N802 (stdlib naming)
            if self.path.rstrip("/") == "/shutdown":
                self._send_json(200, {"status": "shutting_down"})

                def _stop() -> None:
                    _release_cuda_cache()
                    self.server.shutdown()

                threading.Thread(target=_stop, daemon=True).start()
                return
            if self.path.rstrip("/") != "/synthesize":
                self._send_json(404, {"error": f"not found: {self.path}"})
                return
            try:
                length = int(self.headers.get("Content-Length") or 0)
                payload = json.loads(self.rfile.read(length) or b"{}")
                report = synthesize(
                    text=payload.get("text", ""),
                    speaker=payload.get("speaker") or payload.get("voice_name") or "Aiden",
                    language=payload.get("language") or "English",
                    instruct=payload.get("instruct") or "",
                    out_wav=payload.get("out_wav") or payload.get("out_file") or "audio/voice.wav",
                    out_words=payload.get("out_words_json")
                    or payload.get("words_file")
                    or "data/words.json",
                )
                self._send_json(200, report)
            except Exception as exc:
                traceback.print_exc(file=sys.stderr)
                self._send_json(500, {"error": str(exc)})

        def log_message(self, fmt, *args):  # keep daemon quiet
            log("http: " + (fmt % args))

    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    actual_port = server.server_address[1]
    ready = f"QWEN3_TTS_READY http://127.0.0.1:{actual_port}"
    print(ready, flush=True)
    print(ready, file=sys.stderr, flush=True)
    log(f"Qwen3-TTS daemon (lazy load) listening on {ready}")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    _release_cuda_cache()
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="FxckStudio Qwen3-TTS worker")
    parser.add_argument("--text", default="")
    parser.add_argument("--speaker", default="Aiden")
    parser.add_argument("--language", default="English")
    parser.add_argument("--instruct", default="")
    parser.add_argument("--out", default="audio/voice.wav")
    parser.add_argument("--words", default="data/words.json")
    parser.add_argument("--serve-port", type=int, default=None)
    parser.add_argument("--parent-pid", type=int, default=0,
                        help="spawning fxckstudio pid; watchdog exits when it dies")
    parser.add_argument("--model", default=None, help="override model id")
    args = parser.parse_args(argv)
    if args.model:
        global PRIMARY_MODEL
        PRIMARY_MODEL = args.model
    _start_parent_watchdog(args.parent_pid)
    if args.serve_port is not None:
        return serve(args.serve_port)
    if not args.text.strip():
        parser.error("--text is required (or use --serve-port)")
    report = synthesize(
        text=args.text,
        speaker=args.speaker,
        language=args.language,
        instruct=args.instruct,
        out_wav=args.out,
        out_words=args.words,
    )
    print(json.dumps(report), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

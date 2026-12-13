#!/usr/bin/env python3
"""Generate the FxckStudio built-in starter SFX pack (stdlib only).

Writes six crisp 48 kHz stereo PCM16 WAVs into ``assets/sfx/``:
whoosh, impact, pop, riser, ding, tick. Deterministic (fixed seeds),
no third-party dependencies -- ``math`` / ``wave`` / ``struct`` only.

Usage:  python scripts/generate_starter_sfx.py
"""
import math
import random
import struct
import wave
from pathlib import Path

SR = 48000
ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "assets" / "sfx"


def clamp(v: float) -> float:
    return max(-1.0, min(1.0, v))


def write_wav(path: Path, frames: list[tuple[float, float]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(SR)
        blob = bytearray()
        for left, right in frames:
            blob += struct.pack("<hh", int(clamp(left) * 32767), int(clamp(right) * 32767))
        w.writeframes(bytes(blob))
    print(f"wrote {path} ({len(frames) / SR:.2f}s, {path.stat().st_size} bytes)")


def normalize(frames, peak=0.89):
    top = max((max(abs(l), abs(r)) for l, r in frames), default=0.0)
    if top <= 0:
        return frames
    gain = peak / top
    return [(l * gain, r * gain) for l, r in frames]


def whoosh():
    dur = 0.45
    n = int(SR * dur)
    rng = random.Random(101)
    frames = []
    prev = 0.0
    for i in range(n):
        t = i / SR
        frac = i / max(1, n - 1)
        # Envelope: soft attack, peak mid-late, smooth release.
        env = math.sin(math.pi * (frac ** 1.15)) ** 1.5
        # One-pole lowpass whose cutoff sweeps up then down (airy sweep).
        alpha = 0.04 + 0.5 * math.sin(math.pi * frac) ** 2
        noise = rng.uniform(-1.0, 1.0)
        prev = prev + alpha * (noise - prev)
        pan = 0.75 + 0.25 * frac  # drifts right as it sweeps
        v = prev * env * 2.2
        frames.append((v * (2.0 - pan) * 0.85, v * pan * 0.85))
    return normalize(frames)


def impact():
    dur = 0.55
    n = int(SR * dur)
    rng = random.Random(202)
    frames = []
    phase = 0.0
    for i in range(n):
        t = i / SR
        frac = i / max(1, n - 1)
        pitch = 42.0 + 95.0 * math.exp(-t * 9.0)  # sub drop ~137 -> 42 Hz
        phase += 2.0 * math.pi * pitch / SR
        env = math.exp(-t * 7.5)
        body = math.sin(phase) * env
        # Transient snap: short noise burst at the hit.
        snap = rng.uniform(-1.0, 1.0) * math.exp(-t * 90.0) * 0.8
        # A little harmonic grit that dies with the body.
        grit = math.sin(phase * 2.0) * env * 0.18
        v = body + snap + grit
        frames.append((v, v))  # mono-centred impact
    return normalize(frames)


def pop():
    dur = 0.18
    n = int(SR * dur)
    rng = random.Random(303)
    frames = []
    phase = 0.0
    for i in range(n):
        t = i / SR
        pitch = 180.0 + 520.0 * math.exp(-t * 28.0)  # resonant blip down
        phase += 2.0 * math.pi * pitch / SR
        env = math.exp(-t * 22.0)
        click = rng.uniform(-1.0, 1.0) * math.exp(-t * 120.0) * 0.35
        v = math.sin(phase) * env + click
        frames.append((v, v * 0.96))
    return normalize(frames)


def riser():
    dur = 1.20
    n = int(SR * dur)
    rng = random.Random(404)
    frames = []
    phase = 0.0
    prev_noise = 0.0
    for i in range(n):
        t = i / SR
        frac = i / max(1, n - 1)
        pitch = 180.0 * (11.0 ** frac)  # 180 Hz -> ~1980 Hz exponential sweep
        phase += 2.0 * math.pi * pitch / SR
        env = frac ** 1.6
        tone = math.sin(phase) * env * 0.55
        alpha = 0.05 + 0.55 * frac
        prev_noise += alpha * (rng.uniform(-1.0, 1.0) - prev_noise)
        hiss = prev_noise * env * 0.7
        v_left = tone + hiss * 0.5
        v_right = tone * 0.92 + hiss * 0.75
        frames.append((v_left, v_right))
    return normalize(frames)


def ding():
    dur = 0.65
    n = int(SR * dur)
    frames = []
    f0 = 1046.5  # C6
    for i in range(n):
        t = i / SR
        env = math.exp(-t * 5.2)
        attack = min(1.0, t / 0.004)
        v = (
            math.sin(2.0 * math.pi * f0 * t) * 0.62
            + math.sin(2.0 * math.pi * f0 * 2.0 * t) * 0.26
            + math.sin(2.0 * math.pi * f0 * 2.76 * t) * 0.12
            + math.sin(2.0 * math.pi * f0 * 0.5 * t) * 0.10
        ) * env * attack
        frames.append((v, v * 0.97))
    return normalize(frames)


def tick():
    dur = 0.12
    n = int(SR * dur)
    rng = random.Random(606)
    frames = []
    prev = 0.0
    for i in range(n):
        t = i / SR
        env = math.exp(-t * 55.0)
        alpha = 0.55
        prev += alpha * (rng.uniform(-1.0, 1.0) - prev)
        tone = math.sin(2.0 * math.pi * 2100.0 * t) * env * 0.5
        v = prev * env * 0.9 + tone
        frames.append((v, v))
    return normalize(frames)


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for name, fn in [
        ("whoosh.wav", whoosh),
        ("impact.wav", impact),
        ("pop.wav", pop),
        ("riser.wav", riser),
        ("ding.wav", ding),
        ("tick.wav", tick),
    ]:
        write_wav(OUT_DIR / name, fn())
    print(f"starter SFX pack ready: {OUT_DIR}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

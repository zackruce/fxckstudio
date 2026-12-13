#!/usr/bin/env python3
"""Generate the synthetic story-demo audio stems (stdlib only).

Writes deterministic PCM WAVs into projects/story-demo/audio/stems/:
  voice.wav   -- word-cadence tone bursts timed to data/words.json
  music.wav   -- subtle ambient chord bed (12 s)
  chime1.wav  -- 880/1318 Hz transition bell
  chime2.wav  -- 659/988 Hz transition bell

Mix them into audio/mix.wav with the audio_mix MCP tool, e.g.
voice_file=audio/stems/voice.wav, music_file=audio/stems/music.wav,
sfx=[chime1 @3.0s, chime2 @9.0s], target -15 LUFS.

Usage:  python scripts/generate_story_demo_audio.py
"""

import json
import math
import struct
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROJECT = ROOT / "projects" / "story-demo"
STEMS = PROJECT / "audio" / "stems"
WORDS = PROJECT / "data" / "words.json"
SR = 48000
DURATION = 12.0


def write_wav(path, samples):
    """samples: list of (left, right) floats in [-1, 1]."""
    path.parent.mkdir(parents=True, exist_ok=True)
    frames = bytearray()
    for left, right in samples:
        frames += struct.pack(
            "<hh",
            max(-32767, min(32767, int(left * 32767))),
            max(-32767, min(32767, int(right * 32767))),
        )
    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(2)
        wav.setsampwidth(2)
        wav.setframerate(SR)
        wav.writeframes(bytes(frames))
    print(f"wrote {path} ({len(samples)} frames, {path.stat().st_size} bytes)")


def envelope(t, start, end, attack=0.03):
    if t < start or t > end:
        return 0.0
    fade_in = min(1.0, (t - start) / attack) if attack else 1.0
    fade_out = min(1.0, (end - t) / attack) if attack else 1.0
    return max(0.0, min(fade_in, fade_out))


def voice_stem(words):
    total = int(DURATION * SR)
    samples = [(0.0, 0.0)] * total
    for i, w in enumerate(words):
        start, end = w["start"] + 0.03, w["end"] - 0.03
        if end <= start:
            continue
        freq = 170.0 + (i * 37) % 70  # deterministic speech-like pitch walk
        amp = 0.5
        s0, s1 = int(start * SR), int(end * SR)
        for n in range(s0, min(s1, total)):
            t = n / SR
            env = envelope(t, start, end)
            phase = 2 * math.pi * freq * (t - start)
            val = amp * env * (math.sin(phase) + 0.25 * math.sin(2 * phase))
            val = max(-0.85, min(0.85, val))
            samples[n] = (val, val)
    return samples


def music_stem():
    total = int(DURATION * SR)
    freqs = [220.0, 277.18, 329.63]  # A3 C#4 E4 pad
    samples = []
    for n in range(total):
        t = n / SR
        tremolo = 0.75 + 0.25 * math.sin(2 * math.pi * 0.25 * t)
        fade = min(1.0, t / 0.5, (DURATION - t) / 0.5)
        left = 0.0
        right = 0.0
        for f in freqs:
            left += math.sin(2 * math.pi * f * t)
            right += math.sin(2 * math.pi * f * 1.003 * t)
        val_l = 0.09 * tremolo * fade * (left / len(freqs)) * 3.0
        val_r = 0.09 * tremolo * fade * (right / len(freqs)) * 3.0
        samples.append((val_l, val_r))
    return samples


def chime(freqs, seconds=1.2):
    total = int(seconds * SR)
    samples = []
    for n in range(total):
        t = n / SR
        decay = math.exp(-3.0 * t)
        val = 0.45 * decay * sum(math.sin(2 * math.pi * f * t) for f in freqs) / len(freqs)
        val *= min(1.0, t / 0.01)  # click-free attack
        samples.append((val, val))
    return samples


def main():
    words = json.loads(WORDS.read_text(encoding="utf-8"))
    write_wav(STEMS / "voice.wav", voice_stem(words))
    write_wav(STEMS / "music.wav", music_stem())
    write_wav(STEMS / "chime1.wav", chime([880.0, 1318.5]))
    write_wav(STEMS / "chime2.wav", chime([659.25, 987.77]))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""FxckStudio v2.0 end-to-end verification (28 MCP tools).

Drives the release binary (``target/release/fxckstudio.exe``) over BOTH
stdio and HTTP ``POST /mcp``, exercises the live Studio HTTP/WS surface,
and runs full pipelines per project:

- config CLI (claude|cursor|muse|http)
- asset_list / asset_import (base64 + source_path + escape rejection)
- demo-short render + QA, forced NVENC->libx264 fallback
- story-demo contact sheet + render + QA
- voice-demo Windows SAPI regression (voice + mix + render + QA)
- diorama-demo inspect/seek/contact-sheet + render + QA
- fxckstudio-showcase: Qwen3-TTS ``Aiden`` voice (warm VRAM daemon,
  faster-whisper word alignment) + ducked music + ``@sfx/`` mix at
  -15 LUFS + NVENC render + QA PASS + contact sheet
- docu-demo (``docu-broll``): 3 imported PNG plates + warm 2nd
  Qwen3-TTS ``Aiden`` call + ``@sfx/riser``/``impact`` mix + contact
  sheet + NVENC render + QA PASS
- Direct Layer Editor endpoints (``GET/POST /api/edits``) and Open
  Folder (``POST /api/projects/open-path``)
- live WebSocket probe (step/audio/qa/render_progress events, zero
  spurious idle reloads, reader thread alive at end of run)

Stdlib only. Exit 0 iff every check passes.
"""

import base64
import http.client
import json
import os
import queue
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import wave
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = ROOT / "target" / "release" / "fxckstudio.exe"
EXPECTED_TOOLS = [
    "studio_list_styles", "studio_list_projects", "studio_open_project",
    "studio_create_project", "studio_get_step_guide", "studio_update_step",
    "project_tree", "project_read", "project_write", "project_patch",
    "preview_seek", "preview_contact_sheet", "preview_inspect_scene",
    "preview_get_annotations", "preview_apply_edit", "studio_render",
    "studio_qa_audit", "audio_mix", "voice_generate", "asset_list",
    "asset_import",
    "studio_start_short", "studio_list_skills", "studio_get_skill",
    "memory_read", "memory_add_rule", "script_list_archetypes",
    "style_clone_from_video",
    "studio_produce_short", "studio_run_agent", "studio_fix_annotations",
    "studio_provider_status",
]
SFX_EXPECTED = {
    "@sfx/whoosh.wav": 0.45, "@sfx/impact.wav": 0.55, "@sfx/pop.wav": 0.18,
    "@sfx/riser.wav": 1.20, "@sfx/ding.wav": 0.65, "@sfx/tick.wav": 0.12,
}
SHOWCASE_SCRIPT = (
    "Welcome to FxckStudio. Aiden narrates your short while tiny worlds "
    "orbit, pillars rise into light, and every spoken word lands "
    "perfectly in sync."
)
DOCU_SCRIPT = (
    "Every documentary starts with one honest frame. The camera leans "
    "in, the detail becomes the story, and a slow pan turns still "
    "evidence into pure momentum."
)
CHECKS = 0
FAILURES = []

# Temporary probe files created during the asset_import /
# project_write smoke checks; removed inline on the happy path and
# again in the outer finally so no run can leak them into demo-short.
PROBE_FILES = [
    ROOT / "projects" / "demo-short" / "assets" / "probe-dot.png",
    ROOT / "projects" / "demo-short" / "assets" / "probe-pop.wav",
    ROOT / "projects" / "demo-short" / "qa" / "verify-note.txt",
]


def check(name, ok, detail=""):
    global CHECKS
    CHECKS += 1
    if ok:
        print(f"[PASS] {name} — {detail}", flush=True)
    else:
        print(f"[FAIL] {name} — {detail}", flush=True)
        FAILURES.append(f"{name}: {detail}")
    return ok


def require(name, ok, detail=""):
    if not check(name, ok, detail):
        raise RuntimeError(f"check failed: {name} ({detail})")


def read_png(data: bytes):
    """Minimal PNG decoder (8-bit gray/rgb/rgba). Returns (w, h, rgb)."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a png"
    pos = 8
    idat = bytearray()
    w = h = None
    bit_depth = color_type = None
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos:pos + 4])
        ctype = data[pos + 4:pos + 8]
        chunk = data[pos + 8:pos + 8 + length]
        if ctype == b"IHDR":
            w, h, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
        elif ctype == b"IDAT":
            idat += chunk
        elif ctype == b"IEND":
            break
        pos += 12 + length
    assert bit_depth == 8, f"bit depth {bit_depth}"
    channels = {0: 1, 2: 3, 6: 4, 4: 2}[color_type]
    raw = zlib.decompress(bytes(idat))
    stride = w * channels
    out = bytearray()
    prev = bytearray(stride)
    p = 0
    for _y in range(h):
        filt = raw[p]
        p += 1
        line = bytearray(raw[p:p + stride])
        p += stride
        if filt == 1:
            for i in range(channels, stride):
                line[i] = (line[i] + line[i - channels]) & 0xFF
        elif filt == 2:
            for i in range(stride):
                line[i] = (line[i] + prev[i]) & 0xFF
        elif filt == 3:
            for i in range(stride):
                a = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + ((a + prev[i]) // 2)) & 0xFF
        elif filt == 4:
            for i in range(stride):
                a = line[i - channels] if i >= channels else 0
                b = prev[i]
                c = prev[i - channels] if i >= channels else 0
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                line[i] = (line[i] + pr) & 0xFF
        out += line
        prev = line
    if channels == 3:
        return w, h, bytes(out)
    rgb = bytearray(w * h * 3)
    for i in range(w * h):
        rgb[i * 3:(i + 1) * 3] = out[i * channels:i * channels + 3]
    return w, h, bytes(rgb)


def nonblack_fraction(rgb: bytes) -> float:
    if not rgb:
        return 0.0
    n = 0
    total = len(rgb) // 3
    step = max(1, total // 20000)
    sampled = 0
    for i in range(0, total, step):
        sampled += 1
        if rgb[i * 3] > 12 or rgb[i * 3 + 1] > 12 or rgb[i * 3 + 2] > 12:
            n += 1
    return n / max(1, sampled)


def wav_params(path: Path):
    with wave.open(str(path), "rb") as wf:
        return {
            "channels": wf.getnchannels(), "rate": wf.getframerate(),
            "sampwidth": wf.getsampwidth(), "frames": wf.getnframes(),
        }


def check_words_file(path: Path, script: str, duration_s=None):
    words = json.loads(path.read_text(encoding="utf-8"))
    expected = script.split()
    actual = [w["word"] for w in words]
    ok = actual == expected
    detail = f"words={len(words)} expected={len(expected)}"
    if not ok:
        return check("words match script exactly", False, detail + f" actual={actual[:8]}")
    contiguous = True
    for i, w in enumerate(words):
        if w["start"] < 0 or w["end"] < w["start"]:
            contiguous = False
        if i and abs(w["start"] - words[i - 1]["end"]) > 0.02:
            contiguous = False
    if duration_s is not None and words:
        contiguous = contiguous and words[-1]["end"] <= duration_s + 0.15
    return check("words contiguous timings", contiguous,
                 f"first={words[0] if words else None} last={words[-1] if words else None}")


def integrated_lufs(path: Path) -> float:
    r = subprocess.run(
        ["ffmpeg", "-hide_banner", "-i", str(path), "-vn",
         "-af", "loudnorm=print_format=json", "-f", "null", "-"],
        capture_output=True, text=True, timeout=180)
    matches = re.findall(r'"input_i"\s*:\s*"?(-?[\d.]+)"?', r.stderr)
    if not matches:
        raise RuntimeError(f"loudnorm parse failed for {path}: {r.stderr[-400:]}")
    return float(matches[-1])


class StdioServer:
    """fxckstudio.exe serve over stdio; HTTP studio rides the same port."""

    def __init__(self, project="demo-short", env_extra=None):
        env = dict(os.environ)
        env["FXCK_HEADLESS"] = "1"
        if env_extra:
            env.update(env_extra)
        self.proc = subprocess.Popen(
            [str(EXE), "serve", "--project", project, "--port", "0"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, bufsize=1, env=env, cwd=str(ROOT))
        self._lines = queue.Queue()
        self._stderr_lines = []
        self._next_id = 1
        threading.Thread(target=self._drain_stdout, daemon=True).start()
        threading.Thread(target=self._drain_stderr, daemon=True).start()
        self.port = self._wait_port()
        self.base = f"http://127.0.0.1:{self.port}"

    def _drain_stdout(self):
        for line in self.proc.stdout:
            self._lines.put(line)

    def _drain_stderr(self):
        for line in self.proc.stderr:
            self._stderr_lines.append(line.rstrip())

    def _wait_port(self, timeout=30):
        deadline = time.time() + timeout
        while time.time() < deadline:
            for line in self._stderr_lines:
                m = re.search(r"127\.0\.0\.1:(\d+)", line)
                if m:
                    return int(m.group(1))
            if self.proc.poll() is not None:
                raise RuntimeError(f"server exited early: {self._stderr_lines[-5:]}")
            time.sleep(0.1)
        raise RuntimeError(f"no bound port in stderr: {self._stderr_lines[-5:]}")

    def rpc(self, method, params=None, timeout=180):
        rid = self._next_id
        self._next_id += 1
        req = {"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}}
        self.proc.stdin.write(json.dumps(req) + "\n")
        self.proc.stdin.flush()
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                line = self._lines.get(timeout=max(0.1, deadline - time.time()))
            except queue.Empty:
                break
            try:
                resp = json.loads(line)
            except ValueError:
                continue
            if resp.get("id") == rid:
                return resp
        raise TimeoutError(f"stdio rpc {method} timed out after {timeout}s")

    def notify(self, method):
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method}) + "\n")
        self.proc.stdin.flush()

    def tool(self, name, arguments=None, timeout=180):
        resp = self.rpc("tools/call", {"name": name, "arguments": arguments or {}}, timeout)
        return resp["result"]

    def close(self):
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.wait(timeout=20)
        except Exception:
            self.proc.kill()
            try:
                self.proc.wait(timeout=10)
            except Exception:
                pass


def tool_payload(result):
    """Parse an MCP tools/call result; returns (ok, payload_or_text)."""
    if result.get("isError"):
        text = "".join(c.get("text", "") for c in result.get("content", []))
        return False, text
    for c in result.get("content", []):
        if c.get("type") == "text":
            try:
                return True, json.loads(c["text"])
            except ValueError:
                return True, c["text"]
    return True, {}


def http_json(base, method, path, body=None, timeout=60):
    url = base + path
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method,
                                 headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            raw = r.read().decode("utf-8", "replace")
            return r.status, (json.loads(raw) if raw.strip() else {})
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", "replace")
        try:
            return e.code, json.loads(raw)
        except ValueError:
            return e.code, {"raw": raw}


def http_mcp(base, method, params=None, timeout=900):
    status, body = http_json(base, "POST", "/mcp", {
        "jsonrpc": "2.0", "id": 7, "method": method, "params": params or {}}, timeout)
    return status, body


class WsProbe:
    """Minimal stdlib WebSocket client for GET /ws event assertions."""

    def __init__(self, port):
        self.events = []
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=15)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (f"GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
               "Upgrade: websocket\r\nConnection: Upgrade\r\n"
               f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n")
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("ws handshake closed")
            buf += chunk
        head, _, rest = buf.partition(b"\r\n\r\n")
        assert b"101" in head.split(b"\r\n")[0], head[:200]
        # Handshake done: drop the 15s connect timeout so idle windows
        # longer than 15s (forced-fallback subprocess, Qwen3-TTS
        # synthesis) never kill the reader thread with socket.timeout.
        self.sock.settimeout(None)
        self._buf = bytearray(rest)
        self._thread = threading.Thread(target=self._read_loop, daemon=True)
        self._thread.start()

    def _recv_exact(self, n):
        while len(self._buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("ws closed")
            self._buf += chunk
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _read_loop(self):
        frag = bytearray()
        while not self._stop.is_set():
            try:
                b0, b1 = self._recv_exact(2)
                opcode = b0 & 0x0F
                length = b1 & 0x7F
                if length == 126:
                    (length,) = struct.unpack(">H", self._recv_exact(2))
                elif length == 127:
                    (length,) = struct.unpack(">Q", self._recv_exact(8))
                payload = self._recv_exact(length) if length else b""
            except Exception:
                return
            if opcode == 9:  # ping -> pong
                mask = os.urandom(4)
                masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
                hdr = bytes([0x8A, 0x80 | len(masked)])
                try:
                    self.sock.sendall(hdr + mask + masked)
                except Exception:
                    return
                continue
            if opcode == 8:
                return
            frag += payload
            if b0 & 0x80:
                text = bytes(frag).decode("utf-8", "replace")
                frag = bytearray()
                try:
                    ev = json.loads(text)
                except ValueError:
                    continue
                with self._lock:
                    self.events.append((time.time(), ev))

    def snapshot(self):
        with self._lock:
            return list(self.events)

    def count(self, etype, since=None, reason_contains=None):
        n = 0
        for ts, ev in self.snapshot():
            if since is not None and ts < since:
                continue
            if ev.get("type") != etype:
                continue
            if reason_contains and reason_contains not in str(ev.get("reason", "")):
                continue
            n += 1
        return n

    def close(self):
        self._stop.set()
        try:
            self.sock.close()
        except Exception:
            pass


def open_project(server, name):
    ok, payload = tool_payload(server.tool("studio_open_project", {"project": name}))
    require(f"studio_open_project {name}", ok, str(payload)[:300])
    return payload


def image_from_result(result):
    text_meta = {}
    png = None
    for c in result.get("content", []):
        if c.get("type") == "text":
            try:
                text_meta = json.loads(c["text"])
            except ValueError:
                text_meta = {"raw": c["text"]}
        elif c.get("type") == "image":
            png = base64.b64decode(c["data"])
    return text_meta, png


def save_contact_sheet(server, project, slug, cols=3, rows=2):
    result = server.tool("preview_contact_sheet",
                         {"cols": cols, "rows": rows, "cell_width": 270}, timeout=300)
    ok, _ = tool_payload(result)
    require(f"preview_contact_sheet {project} {cols}x{rows}", ok and not result.get("isError"),
            str(result)[:300])
    meta, png = image_from_result(result)
    require(f"contact sheet image {project}", png is not None, str(meta)[:200])
    qa_dir = ROOT / "projects" / project / "qa"
    qa_dir.mkdir(parents=True, exist_ok=True)
    out = qa_dir / "contact_sheet.png"
    out.write_bytes(png)
    w, h, rgb = read_png(png)
    check(f"preview_contact_sheet {project} saved + nonblank grid",
          w == meta.get("width") and h == meta.get("height")
          and nonblack_fraction(rgb) > 0.5,
          f"sheet={w}x{h} meta={meta} saved={out} bytes={out.stat().st_size}")
    return out


def render_and_qa(server, project, width=540, height=960, workers=3,
                  capture="png", encoder="h264_nvenc", out_file=None, timeout=900):
    args = {"width": width, "height": height, "fps": 30, "workers": workers,
            "capture_format": capture, "encoder": encoder}
    if out_file:
        args["out_file"] = out_file
    t0 = time.time()
    ok, rep = tool_payload(server.tool("studio_render", args, timeout=timeout))
    wall = time.time() - t0
    require(f"studio_render {project} report", ok and isinstance(rep, dict), str(rep)[:400])
    mp4 = Path(rep["output_path"])
    check(f"studio_render {project} encoder/workers/frames",
          rep.get("encoder") == encoder and rep.get("workers") == workers
          and rep.get("width") == width and rep.get("height") == height
          and mp4.is_file() and mp4.stat().st_size > 10000,
          f"encoder={rep.get('encoder')} frames={rep.get('frames')} "
          f"workers={rep.get('workers')} size={mp4.stat().st_size if mp4.exists() else 0} "
          f"wall={wall:.1f}s")
    print(f"BENCH {project} render wall={wall:.1f}s encoder={rep.get('encoder')}", flush=True)
    ok_qa, qa = tool_payload(server.tool("studio_qa_audit", {"video_path": str(mp4)}, timeout=300))
    require(f"studio_qa_audit {project} ran", ok_qa and isinstance(qa, dict), str(qa)[:400])
    print(f"studio_qa_audit {project} JSON:\n{json.dumps(qa, indent=2, sort_keys=True)}", flush=True)
    check(f"studio_qa_audit {project} passed", qa.get("passed") is True,
          f"issues={qa.get('issues')}")
    check(f"studio_qa_audit {project} has_audio + zero spans + dims",
          qa.get("has_audio") is True and qa.get("black_spans") == []
          and qa.get("freeze_spans") == [] and qa.get("width") == width
          and qa.get("height") == height,
          f"has_audio={qa.get('has_audio')} black={qa.get('black_spans')} "
          f"freeze={qa.get('freeze_spans')} {qa.get('width')}x{qa.get('height')} "
          f"lufs={qa.get('integrated_lufs')}")
    return rep, qa, wall


def make_plate_png(width, height, top_rgb, bottom_rgb, band_rgb):
    """Deterministic gradient plate PNG (stdlib zlib) for docu-demo."""
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    rows = []
    for y in range(height):
        f = y / max(1, height - 1)
        r = int(top_rgb[0] + (bottom_rgb[0] - top_rgb[0]) * f)
        g = int(top_rgb[1] + (bottom_rgb[1] - top_rgb[1]) * f)
        b = int(top_rgb[2] + (bottom_rgb[2] - top_rgb[2]) * f)
        row = bytearray(b"\x00")
        for x in range(width):
            d = ((x * 31 + y * 17) % 64) - 32
            if height // 3 <= y < height // 3 + height // 6:
                base = band_rgb
            else:
                base = (r, g, b)
            row += bytes((
                max(0, min(255, base[0] + d)),
                max(0, min(255, base[1] + d)),
                max(0, min(255, base[2] + d)),
            ))
        rows.append(bytes(row))
    raw = b"".join(rows)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 6))
            + chunk(b"IEND", b""))


def tiny_png_bytes():
    raw = b"".join(b"\x00\xff\x00\x00" for _ in range(4))
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 4, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw))
            + chunk(b"IEND", b""))


def main():
    t_start = time.time()
    print(f"VERIFY_MCP FxckStudio v2.0 — exe={EXE}", flush=True)
    require("release exe exists", EXE.is_file(), str(EXE))
    r = subprocess.run([str(EXE), "--version"], capture_output=True, text=True, timeout=30)
    require("fxckstudio --version == 1.0.0", r.returncode == 0 and "fxckstudio 1.0.0" in r.stdout,
            r.stdout.strip())
    for client in ("claude", "cursor", "muse", "codex", "opencode", "antigravity"):
        r = subprocess.run([str(EXE), "config", "--client", client],
                           capture_output=True, text=True, timeout=30)
        try:
            cfg = json.loads(r.stdout)
            srv = cfg["mcpServers"]["fxckstudio"]
            ok = ("fxckstudio.exe" in srv["command"] and "serve" in srv["args"]
                  and "\\\\?\\" not in r.stdout)
            detail = f"command={srv['command']}"
        except Exception as e:
            ok, detail = False, f"{e}: {r.stdout[:200]} {r.stderr[:200]}"
        check(f"config --client {client} fxckstudio clean paths", ok, detail)
    r = subprocess.run([str(EXE), "config", "--client", "openai"],
                       capture_output=True, text=True, timeout=30)
    check("config --client openai endpoint text",
          r.returncode == 0 and "http://127.0.0.1:4173/v1" in r.stdout
          and "fxckstudio-agent" in r.stdout, r.stdout.strip().splitlines()[0] if r.stdout else "")
    r = subprocess.run([str(EXE), "config", "--client", "http"],
                       capture_output=True, text=True, timeout=30)
    check("config --client http endpoint text",
          r.returncode == 0 and "http://127.0.0.1:4173/mcp" in r.stdout
          and "fxckstudio.exe" in r.stdout, r.stdout.strip().splitlines()[0] if r.stdout else "")

    server = StdioServer("demo-short")
    ws = None
    try:
        base = server.base
        init = server.rpc("initialize", {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "verify_mcp", "version": "1.0"}})
        si = init["result"]["serverInfo"]
        check("stdio initialize serverInfo fxckstudio/1.0.0",
              si.get("name") == "fxckstudio" and si.get("version") == "1.0.0", str(si))
        init_instructions = str(init["result"].get("instructions", ""))
        check("initialize instructions steer style-first workflow",
              "studio_start_short" in init_instructions
              and "memory_read" in init_instructions
              and "preview_get_annotations" in init_instructions,
              init_instructions[:160])
        server.notify("notifications/initialized")
        tools = server.rpc("tools/list")["result"]["tools"]
        names = [t["name"] for t in tools]
        check("stdio tools/list == 32 tools", names == EXPECTED_TOOLS,
              f"count={len(names)} {names}")
        st, body = http_mcp(base, "initialize", {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "verify_mcp_http", "version": "1.0"}})
        si2 = body.get("result", {}).get("serverInfo", {})
        check("HTTP POST /mcp initialize fxckstudio/1.0.0",
              st == 200 and si2.get("name") == "fxckstudio" and si2.get("version") == "1.0.0",
              f"status={st} {si2}")
        st, body = http_mcp(base, "tools/list")
        names2 = [t["name"] for t in body.get("result", {}).get("tools", [])]
        check("HTTP POST /mcp tools/list == 32 tools", st == 200 and names2 == EXPECTED_TOOLS,
              f"status={st} count={len(names2)}")
        ok, pstat = tool_payload(server.tool("studio_provider_status"))
        provs = pstat.get("providers", []) if isinstance(pstat, dict) else []
        pids = {p.get("id") for p in provs if isinstance(p, dict)}
        check("studio_provider_status exposes 8 providers",
              ok and {"codex", "claude", "opencode", "antigravity", "openai", "openai-compatible", "gemini", "ollama"}.issubset(pids),
              f"ids={sorted(pids)}")
        with urllib.request.urlopen(f"{base}/api/providers", timeout=10) as resp:
            ap = json.loads(resp.read().decode("utf-8"))
        check("GET /api/providers returns providers array",
              isinstance(ap.get("providers"), list) and len(ap["providers"]) >= 8,
              f"count={len(ap.get('providers', []))}")
        with urllib.request.urlopen(f"{base}/v1/models", timeout=10) as resp:
            vm = json.loads(resp.read().decode("utf-8"))
        mids = {m.get("id") for m in vm.get("data", []) if isinstance(m, dict)}
        check("GET /v1/models exposes fxckstudio-agent + fxckstudio-tts + providers",
              vm.get("object") == "list" and {"fxckstudio-agent", "fxckstudio-tts", "codex", "claude", "opencode", "antigravity"}.issubset(mids),
              f"models={sorted(mids)}")
        req_resp = urllib.request.Request(
            f"{base}/v1/responses",
            data=json.dumps({"model": "fxckstudio-agent", "input": ""}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        try:
            urllib.request.urlopen(req_resp, timeout=10)
            resp_400 = False
        except urllib.error.HTTPError as e:
            body_err = json.loads(e.read().decode("utf-8"))
            resp_400 = e.code == 400 and "error" in body_err
        check("POST /v1/responses validates empty input with 400 OpenAI error", resp_400)
        req_tts = urllib.request.Request(
            f"{base}/v1/audio/speech",
            data=json.dumps({"model": "sapi", "voice": "alloy", "input": "FxckStudio ready.", "response_format": "wav"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req_tts, timeout=30) as tts_r:
            wav_bytes = tts_r.read()
            ct = tts_r.headers.get("Content-Type", "")
            check("POST /v1/audio/speech synthesizes valid WAV audio",
                  tts_r.status == 200 and "audio/wav" in ct and wav_bytes[:4] == b"RIFF" and len(wav_bytes) > 1000,
                  f"status={tts_r.status} ct={ct} bytes={len(wav_bytes)}")
        # ---- FxckStudio 2.0: prompts / resources / skills / memory / picker ----
        pl = server.rpc("prompts/list")["result"]["prompts"]
        pnames = [p["name"] for p in pl]
        check("prompts/list exposes 6 built-in skills",
              all(n in pnames for n in ("viral-short-workflow", "style-director",
                                        "script-writer", "circle-note-fixer",
                                        "carousel-builder", "style-cloner")),
              str(pnames))
        pg = server.rpc("prompts/get", {"name": "style-director"})["result"]
        ptext = pg["messages"][0]["content"]["text"]
        check("prompts/get style-director returns skill text",
              "48" in ptext and len(ptext) > 200, ptext[:100])
        rl = server.rpc("resources/list")["result"]["resources"]
        ruris = [r["uri"] for r in rl]
        check("resources/list exposes skills + memory rules",
              "fxckstudio://memory/rules.json" in ruris
              and any(u.startswith("fxckstudio://skills/") for u in ruris),
              str(ruris))
        rr = server.rpc("resources/read", {"uri": "fxckstudio://memory/rules.json"})["result"]["contents"][0]["text"]
        check("resources/read memory rules.json parses",
              isinstance(json.loads(rr).get("rules"), list), rr[:100])
        ok, payload = tool_payload(server.tool("studio_list_skills"))
        check("studio_list_skills lists 6 skills",
              ok and len(payload.get("skills", [])) >= 6, str(payload)[:200])
        ok, payload = tool_payload(server.tool("studio_get_skill", {"name": "style-director"}))
        check("studio_get_skill style-director",
              ok and "48" in str(payload.get("content", "")), str(payload)[:120])
        ok, payload = tool_payload(server.tool("memory_read"))
        check("memory_read returns rules list",
              ok and isinstance(payload.get("rules"), list), str(payload)[:200])
        verify_rule = "verify-temp rule: captions stay in the safe zone"
        ok, payload = tool_payload(server.tool("memory_add_rule", {"rule": verify_rule}))
        check("memory_add_rule persists rule",
              ok and verify_rule in payload.get("rules", []), str(payload)[:200])
        # Clean the probe rule back out of the user's real memory file.
        rules_path = ROOT / "memory" / "rules.json"
        try:
            rules_data = json.loads(rules_path.read_text(encoding="utf-8"))
            rules_data["rules"] = [r for r in rules_data.get("rules", []) if r != verify_rule]
            rules_path.write_text(json.dumps(rules_data, indent=2) + "\n", encoding="utf-8")
        except Exception as exc:  # noqa: BLE001
            print(f"[WARN] memory cleanup: {exc}", flush=True)
        ok, payload = tool_payload(server.tool("script_list_archetypes"))
        bids = [a["id"] for a in payload.get("builtin", [])]
        check("script_list_archetypes builtins",
              ok and bids == ["explainer", "story-arc", "blunt-take", "tier-list",
                              "docu-mystery", "long-format"], str(bids))
        ok, payload = tool_payload(server.tool("studio_start_short",
            {"idea": "verify carousel picker flow", "category": "carousel"}))
        check("studio_start_short without style returns picker candidates",
              ok and payload.get("needs_style") is True
              and len(payload.get("styles", [])) == 12
              and all(s.get("category") == "carousel" for s in payload["styles"]),
              str(payload)[:300])
        ok, payload = tool_payload(server.tool("studio_start_short",
            {"idea": "verify carousel picker flow", "category": "carousel",
             "preferred_style": "carousel-clean-swipe", "name": "verify-carousel-start"}))
        check("studio_start_short with style scaffolds fresh project",
              ok and payload.get("project", {}).get("name") == "verify-carousel-start"
              and "skill_md" in payload and "next_steps" in payload,
              str(payload)[:300])
        check("verify-carousel-start exists on disk (never stuck on demo-short)",
              (ROOT / "projects" / "verify-carousel-start" / "project.json").is_file(),
              "projects/verify-carousel-start/project.json")
        shutil.rmtree(ROOT / "projects" / "verify-carousel-start", ignore_errors=True)
        open_project(server, "demo-short")
        with urllib.request.urlopen(base + "/", timeout=30) as resp:
            home = resp.read().decode("utf-8", "replace")
        check("GET / studio UI FxckStudio v2.0",
              "FxckStudio" in home and "v2.0" in home
              and "FxckStudio — AI Video Studio" in home, "title+brand+badge")
        st, styles_body = http_json(base, "GET", "/api/styles")
        style_ids = sorted(s["id"] for s in styles_body.get("styles", []))
        style_cats = {}
        for s in styles_body.get("styles", []):
            cat = s.get("category") or "faceless"
            style_cats[cat] = style_cats.get(cat, 0) + 1
        check("GET /api/styles lists all 48 styles (30 faceless / 12 carousel / 6 ai-editor)",
              st == 200 and len(style_ids) == 48
              and style_cats == {"faceless": 30, "carousel": 12, "ai-editor": 6}
              and all(s in style_ids for s in ("diorama-3d", "docu-broll", "kinetic-short",
                                                "story-card", "carousel-clean-swipe",
                                                "editor-clean-subs", "noir-comic")),
              f"status={st} count={len(style_ids)} cats={style_cats}")
        st, mc = http_json(base, "GET", "/api/mcp-config")
        ok_mc = (st == 200 and "fxckstudio" in mc.get("claude", {}).get("mcpServers", {})
                 and mc.get("http", {}).get("endpoint", "").endswith("/mcp")
                 and str(mc.get("studio_key", "")).startswith("fxck_live_")
                 and "\\\\?\\" not in json.dumps(mc) and "fxckstudio.exe" in mc.get("exe", ""))
        check("GET /api/mcp-config fxckstudio + studio_key + http clean paths", ok_mc,
              f"status={st} exe={mc.get('exe')} key_prefix={str(mc.get('studio_key',''))[:14]}")
        st, pf = http_json(base, "GET", "/api/preflight")
        check("GET /api/preflight browser + ffmpeg + voice + key",
              st == 200 and pf.get("ok") is True and bool(pf.get("browser", {}).get("ok"))
              and bool(pf.get("ffmpeg", {}).get("ok"))
              and str(pf.get("studio_key", "")).startswith("fxck_live_"),
              f"status={st} browser={pf.get('browser',{}).get('name')} nvenc={pf.get('ffmpeg',{}).get('nvenc')} voice={pf.get('voice',{}).get('active_engine')}")
        st, ca = http_json(base, "POST", "/api/setup/connect-ai", {"client": "claude", "dry_run": True})
        check("POST /api/setup/connect-ai dry_run merges safely",
              st == 200 and ca.get("connected") is True and ca.get("dry_run") is True,
              f"status={st} path={ca.get('config_path')}")
        st, ab = http_json(base, "GET", "/api/assets")
        check("GET /api/assets exposes 6 built-in SFX for soundboard",
              st == 200 and len(ab.get("sfx", [])) == 6,
              f"status={st} sfx_count={len(ab.get('sfx', []))}")
        st, wb = http_json(base, "GET", "/api/words")
        check("GET /api/words returns word array",
              st == 200 and isinstance(wb.get("words"), list),
              f"status={st} count={len(wb.get('words', []))}")
        for marker in ("btn-new-project", "new-project-modal", "btn-mcp-config", "mcp-config-modal",
                       "btn-open-path", "open-path-modal", "open-path-input",
                       "edit-layer-select", "btn-apply-edit", "btn-reset-edits"):
            check(f"studio UI marker {marker}", marker in home, "present in GET /")
        ws = WsProbe(server.port)
        t_idle = time.time()
        time.sleep(3.0)
        idle_reloads = ws.count("reload", since=t_idle)
        check("WsProbe zero spurious reloads during idle", idle_reloads == 0,
              f"idle_reloads={idle_reloads} total_events={len(ws.snapshot())}")

        ok, payload = tool_payload(server.tool("studio_list_styles"))
        ids = sorted(s["id"] for s in payload.get("styles", [])) if ok else []
        check("studio_list_styles lists all 48 styles",
              ok and len(ids) == 48
              and all(s in ids for s in ("diorama-3d", "docu-broll", "kinetic-short", "story-card",
                                         "carousel-clean-swipe", "editor-clean-subs")),
              f"count={len(ids)} styles={ids[:6]}...")
        st, body = http_mcp(base, "tools/call", {"name": "studio_list_styles", "arguments": {}})
        ok_h, payload_h = tool_payload(body["result"]) if st == 200 else (False, body)
        ids_h = sorted(s["id"] for s in payload_h.get("styles", [])) if isinstance(payload_h, dict) else []
        check("POST /mcp tools/call studio_list_styles over HTTP", ok_h and ids_h == ids,
              f"status={st} styles={ids_h}")
        ok, projs = tool_payload(server.tool("studio_list_projects"))
        names_listed = [p.get("name") for p in projs.get("projects", [])] if isinstance(projs, dict) else []
        check("studio_list_projects lists demo-short",
              ok and "demo-short" in names_listed, f"projects={names_listed}")

        # ---- asset_list / asset_import (active project: demo-short) ----
        open_project(server, "demo-short")
        ok, al = tool_payload(server.tool("asset_list"))
        lib = {e.get("ref"): e for e in al.get("library", [])} if ok and isinstance(al, dict) else {}
        sfx_ok = all(ref in lib and lib[ref].get("ext") == "wav"
                     and lib[ref].get("size", 0) > 10000
                     and abs(lib[ref].get("duration_s", -9) - dur) < 0.02
                     for ref, dur in SFX_EXPECTED.items())
        check("asset_list lists all 6 @sfx/*.wav built-ins with durations", ok and sfx_ok,
              f"library_refs={sorted(lib)} durations="
              f"{ {r: lib[r].get('duration_s') for r in SFX_EXPECTED if r in lib} }")
        png = tiny_png_bytes()
        ok, imp = tool_payload(server.tool("asset_import", {
            "dest_rel": "probe-dot.png", "base64_data": base64.b64encode(png).decode()}))
        imp_path = ROOT / "projects" / "demo-short" / "assets" / "probe-dot.png"
        check("asset_import base64_data writes file + preview url",
              ok and imp.get("asset_path") == "assets/probe-dot.png"
              and imp.get("preview_url") == "/project/assets/probe-dot.png"
              and imp.get("bytes") == len(png) and imp_path.is_file(),
              f"imp={imp}")
        pop_src = ROOT / "assets" / "sfx" / "pop.wav"
        ok, imp2 = tool_payload(server.tool("asset_import", {
            "dest_rel": "probe-pop.wav", "source_path": str(pop_src)}))
        imp2_path = ROOT / "projects" / "demo-short" / "assets" / "probe-pop.wav"
        check("asset_import source_path copies file + probes media",
              ok and imp2.get("bytes") == pop_src.stat().st_size and imp2_path.is_file()
              and isinstance(imp2.get("media"), dict), f"imp={imp2}")
        ok, esc = tool_payload(server.tool("asset_import", {
            "dest_rel": "../evil.png", "base64_data": base64.b64encode(png).decode()}))
        check("asset_import path escape rejected", not ok, str(esc)[:160])
        ok, bad_ext = tool_payload(server.tool("asset_import", {
            "dest_rel": "evil.txt", "base64_data": base64.b64encode(png).decode()}))
        check("asset_import disallowed extension rejected", not ok, str(bad_ext)[:160])
        for p in (imp_path, imp2_path):
            try:
                p.unlink()
            except OSError:
                pass

        # ---- project_write / read / patch smoke (temp file, cleaned up) ----
        note_rel = "qa/verify-note.txt"
        ok, wr = tool_payload(server.tool("project_write", {
            "rel_path": note_rel, "content": "hello fxckstudio\nline two\n"}))
        check("project_write temp note", ok, str(wr)[:160])
        ok, rd = tool_payload(server.tool("project_read", {"rel_path": note_rel}))
        check("project_read temp note", ok and "hello fxckstudio" in str(rd), str(rd)[:120])
        ok, pa = tool_payload(server.tool("project_patch", {
            "rel_path": note_rel, "old_text": "line two", "new_text": "line 2"}))
        check("project_patch temp note", ok, str(pa)[:160])
        note_path = ROOT / "projects" / "demo-short" / note_rel
        try:
            note_path.unlink()
        except OSError:
            pass
        ok, guide = tool_payload(server.tool("studio_get_step_guide"))
        check("studio_get_step_guide returns text", ok and len(str(guide)) > 50,
              f"chars={len(str(guide))}")

        # ---- Direct Layer Editor endpoints (GET/POST /api/edits) ----
        st_e, _r = http_json(base, "POST", "/api/edits/reset", {})
        st, edits0 = http_json(base, "GET", "/api/edits")
        check("GET /api/edits empty after reset",
              st_e == 200 and st == 200 and edits0.get("layers") == {}
              and edits0.get("colors") == {},
              f"reset={st_e} get={st} edits={edits0}")
        st, eapplied = http_json(base, "POST", "/api/edits",
                                 {"layer_id": "headline", "dx": 25.0, "dy": -10.0, "scale": 1.1})
        disk_edits = json.loads(
            (ROOT / "projects" / "demo-short" / "data" / "fp-edits.json").read_text(encoding="utf-8"))
        st_s, state_body = http_json(base, "GET", "/api/state")
        applied_headline = (eapplied.get("edits") or {}).get("layers", {}).get("headline", {})
        disk_headline = disk_edits.get("layers", {}).get("headline", {})
        check("POST /api/edits applies + persists + /api/state count",
              st == 200 and eapplied.get("updated_layer") == "headline"
              and eapplied.get("edits_layer_count") == 1
              and disk_headline.get("dx") == 25
              and state_body.get("edits_layer_count") == 1,
              f"status={st} applied={eapplied} disk={disk_edits} state_count={state_body.get('edits_layer_count')}")
        # Regression (Task 08): partial POST omitting opacity must keep the
        # visible default 1.0, never 0.0 (which hides the layer).
        check("POST /api/edits partial edit keeps opacity==1.0 when omitted",
              applied_headline.get("scale") == 1.1
              and applied_headline.get("opacity") == 1.0
              and disk_headline.get("scale") == 1.1
              and disk_headline.get("opacity") == 1.0,
              f"applied_headline={applied_headline} disk_headline={disk_headline}")
        # Regression (Task 08): MCP preview_apply_edit omitting BOTH scale
        # and opacity on a fresh layer must keep scale==1.0 / opacity==1.0.
        http_json(base, "POST", "/api/edits/reset", {})
        ok_mcp, mcp_applied = tool_payload(server.tool(
            "preview_apply_edit", {"layer_id": "headline", "dx": 25.0}))
        mcp_headline = ((mcp_applied.get("edits") or {}).get("layers", {})
                        .get("headline", {}) if isinstance(mcp_applied, dict) else {})
        disk_mcp = json.loads(
            (ROOT / "projects" / "demo-short" / "data" / "fp-edits.json").read_text(encoding="utf-8"))
        disk_mcp_headline = disk_mcp.get("layers", {}).get("headline", {})
        check("preview_apply_edit partial edit keeps scale==1.0 opacity==1.0 when omitted",
              ok_mcp and mcp_applied.get("updated_layer") == "headline"
              and mcp_headline.get("dx") == 25.0
              and mcp_headline.get("scale") == 1.0
              and mcp_headline.get("opacity") == 1.0
              and disk_mcp_headline.get("scale") == 1.0
              and disk_mcp_headline.get("opacity") == 1.0,
              f"ok={ok_mcp} mcp_headline={mcp_headline} disk_headline={disk_mcp_headline} payload={str(mcp_applied)[:300]}")
        st, ebad = http_json(base, "POST", "/api/edits", {"dx": 5})
        check("POST /api/edits missing layer_id -> 400", st == 400 and "error" in ebad,
              f"status={st} body={ebad}")
        st, ereset = http_json(base, "POST", "/api/edits/reset", {})
        check("POST /api/edits/reset clears edits",
              st == 200 and ereset.get("edits_layer_count") == 0,
              f"status={st} body={ereset}")

        # ---- Open external folder (POST /api/projects/open-path) ----
        demo_dir = ROOT / "projects" / "demo-short"
        st, opened = http_json(base, "POST", "/api/projects/open-path",
                               {"path": str(demo_dir)})
        check("POST /api/projects/open-path valid dir -> 200",
              st == 200 and opened.get("opened", "").endswith("demo-short")
              and (opened.get("project") or {}).get("name") == "demo-short"
              and "/project/index.html" in str(opened.get("preview_url", "")),
              f"status={st} opened={opened.get('opened')} project={(opened.get('project') or {}).get('name')}")
        st, missing = http_json(base, "POST", "/api/projects/open-path",
                                {"path": str(ROOT / "projects" / "does-not-exist-xyz")})
        check("POST /api/projects/open-path missing dir -> 404",
              st == 404 and "error" in missing, f"status={st} body={missing}")
        st, emptyp = http_json(base, "POST", "/api/projects/open-path", {"path": ""})
        check("POST /api/projects/open-path empty path -> 400",
              st == 400 and "error" in emptyp, f"status={st} body={emptyp}")

        # ---- demo-short pipeline + forced NVENC fallback ----
        open_project(server, "demo-short")
        result = server.tool("preview_seek", {"time_s": 2.0, "width": 432}, timeout=300)
        meta_seek, seek_png = image_from_result(result)
        frac = 0.0
        if seek_png:
            _w, _h, rgb = read_png(seek_png)
            frac = nonblack_fraction(rgb)
        check("preview_seek demo-short non-black frame @2.0s",
              seek_png is not None and frac > 0.5, f"meta={meta_seek} nonblack_frac={frac:.3f}")
        demo_rep, _demo_qa, demo_wall = render_and_qa(server, "demo-short")
        check("studio_render demo-short frames == duration*30",
              demo_rep.get("frames") == 300, f"frames={demo_rep.get('frames')}")
        fb = StdioServer("demo-short", env_extra={"FP_FORCE_NVENC_FAIL": "1"})
        try:
            fb.rpc("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                  "clientInfo": {"name": "verify_fb", "version": "1.0"}})
            fb.notify("notifications/initialized")
            ok, rep_fb = tool_payload(fb.tool("studio_render", {
                "width": 540, "height": 960, "fps": 30, "workers": 3,
                "capture_format": "jpeg", "encoder": "h264_nvenc",
                "out_file": "out/demo-short-fallback.mp4"}, timeout=600))
            check("forced NVENC failure falls back to libx264",
                  ok and rep_fb.get("encoder") == "libx264", f"rep={rep_fb}")
        finally:
            fb.close()

        # ---- story-demo pipeline ----
        open_project(server, "story-demo")
        ok, tree = tool_payload(server.tool("project_tree"))
        check("project_tree story-demo lists files",
              ok and any("scene.js" in str(f.get("path", "")) for f in tree.get("files", [])),
              f"files={len(tree.get('files', [])) if isinstance(tree, dict) else tree}")
        save_contact_sheet(server, "story-demo", "story")
        ok, ann = tool_payload(server.tool("preview_get_annotations"))
        check("preview_get_annotations story-demo", ok and isinstance(ann, dict)
              and "annotations" in ann, str(ann)[:160])
        story_rep, _sq, story_wall = render_and_qa(server, "story-demo")
        check("studio_render story-demo frames == duration*30",
              story_rep.get("frames") in (360, 359, 361), f"frames={story_rep.get('frames')}")

        # ---- voice-demo: Windows SAPI regression (backend sapi) ----
        open_project(server, "voice-demo")
        vd_words_path = ROOT / "projects" / "voice-demo" / "data" / "words.json"
        vd_script = " ".join(w["word"] for w in json.loads(vd_words_path.read_text(encoding="utf-8")))
        ok, vrep = tool_payload(server.tool("voice_generate", {
            "text": vd_script, "backend": "sapi", "update_duration": True}, timeout=300))
        print(f"voice_generate voice-demo JSON:\n{json.dumps(vrep, indent=2, sort_keys=True) if isinstance(vrep, dict) else vrep}", flush=True)
        check("voice_generate voice-demo backend windows-sapi",
              ok and vrep.get("backend") == "windows-sapi" and vrep.get("word_count") == len(vd_script.split()),
              str(vrep)[:300])
        vwav = ROOT / "projects" / "voice-demo" / "audio" / "voice.wav"
        params = wav_params(vwav) if vwav.is_file() else {}
        check("voice-demo sapi WAV 48 kHz stereo pcm16",
              params.get("rate") == 48000 and params.get("channels") == 2
              and params.get("sampwidth") == 2, f"params={params} size={vwav.stat().st_size if vwav.exists() else 0}")
        check_words_file(vd_words_path, vd_script, duration_s=vrep.get("duration_s") if isinstance(vrep, dict) else None)
        ok, mixrep = tool_payload(server.tool("audio_mix", {
            "voice_file": "audio/voice.wav", "music_file": "audio/stems/music.wav",
            "duck_music": True, "target_lufs": -15.0,
            "sfx": [{"file": "audio/stems/chime1.wav", "at_s": 1.0, "gain_db": -10.0},
                    {"file": "audio/stems/chime2.wav", "at_s": 5.0, "gain_db": -10.0}]}, timeout=300))
        check("audio_mix voice-demo ducked music + 2 SFX two-pass",
              ok and mixrep.get("two_pass") is True and mixrep.get("has_music") is True
              and mixrep.get("sfx_count") == 2, str(mixrep)[:300])
        mix_wav = ROOT / "projects" / "voice-demo" / "audio" / "mix.wav"
        lufs_vd = integrated_lufs(mix_wav) if mix_wav.is_file() else -99.0
        check("audio_mix voice-demo loudness within [-15.6, -14.4] LUFS",
              -15.6 <= lufs_vd <= -14.4, f"mix_lufs={lufs_vd}")
        render_and_qa(server, "voice-demo")

        # ---- diorama-demo regression ----
        open_project(server, "diorama-demo")
        ok, insp = tool_payload(server.tool("preview_inspect_scene", {"time_s": 5.0}, timeout=300))
        scene = insp.get("scene", {}) if isinstance(insp, dict) else {}
        layers = scene.get("layers") or scene.get("visible_layers") or []
        check("preview_inspect_scene diorama-demo 3D layers",
              ok and "stage_3d" in layers, f"scene_keys={sorted(scene)[:12]} layers={layers} text={str(insp)[:200]}")
        result = server.tool("preview_seek", {"time_s": 5.0, "width": 540}, timeout=300)
        _m, seek_png = image_from_result(result)
        frac = 0.0
        seek_out = ROOT / "projects" / "diorama-demo" / "qa" / "seek_5_0s.png"
        if seek_png:
            _w, _h, rgb = read_png(seek_png)
            frac = nonblack_fraction(rgb)
            seek_out.parent.mkdir(parents=True, exist_ok=True)
            seek_out.write_bytes(seek_png)
        check("preview_seek diorama-demo non-black 3D frame @5.0s saved",
              seek_png is not None and frac > 0.5 and seek_out.is_file(),
              f"nonblack_frac={frac:.3f} saved={seek_out} bytes={seek_out.stat().st_size if seek_out.exists() else 0}")
        save_contact_sheet(server, "diorama-demo", "diorama")
        render_and_qa(server, "diorama-demo")

        # ---- Style Cloner (2.0): reverse-engineer the demo render ----
        clone_src = ROOT / "projects" / "demo-short" / "out" / "demo-short.mp4"
        require("style clone source render exists", clone_src.is_file(), str(clone_src))
        ok, payload = tool_payload(server.tool("style_clone_from_video",
            {"name": "Verify Clone Look", "video_paths": [str(clone_src)]}, timeout=300))
        check("style_clone_from_video measures pacing + palette",
              ok and str(payload.get("style_id", "")).startswith("custom-verify-clone-look")
              and "avg_shot_s" in payload and "palette" in payload,
              str(payload)[:400])
        clone_dir = ROOT / "styles" / str(payload.get("style_id", ""))
        check("cloned style pack on disk with kit.json + template",
              (clone_dir / "kit.json").is_file()
              and (clone_dir / "template" / "index.html").is_file(),
              str(clone_dir))
        ok2, listed = tool_payload(server.tool("studio_list_styles"))
        check("cloned style appears in studio_list_styles",
              ok2 and any(s["id"] == payload.get("style_id") for s in listed.get("styles", [])),
              f"count={len(listed.get('styles', []))}")
        shutil.rmtree(clone_dir, ignore_errors=True)

        # ---- fxckstudio-showcase: Qwen3-TTS Aiden + @sfx mix + render ----
        st, created = http_json(base, "POST", "/api/projects/create",
                                {"name": "fxckstudio-showcase", "style_id": "diorama-3d"})
        if st == 409:
            open_project(server, "fxckstudio-showcase")
            created_flag = False
        else:
            created_flag = (st == 200)
            if created_flag:
                check("POST /api/projects/create fxckstudio-showcase from diorama-3d",
                      created.get("created", {}).get("style_id") == "diorama-3d",
                      f"status={st} created={str(created)[:200]}")
        showcase_dir = ROOT / "projects" / "fxckstudio-showcase"
        check("fxckstudio-showcase scaffolded from diorama-3d (idempotent)",
              showcase_dir.is_dir() and (showcase_dir / "project.json").is_file(),
              f"created={created_flag} dir={showcase_dir}")
        open_project(server, "fxckstudio-showcase")
        # Exercise step_update in a quiet window (render bursts can lag
        # the 512-slot broadcast ring); bounded-wait for WS delivery.
        ok, step0 = tool_payload(server.tool("studio_update_step", {
            "step_id": "plan", "status": "in_progress"}))
        check("studio_update_step showcase plan=in_progress", ok, str(step0)[:200])
        t_deadline = time.time() + 15
        while time.time() < t_deadline and ws.count("step_update") < 1:
            time.sleep(0.2)
        check("WS received live step_update events (quiet window)",
              ws.count("step_update") >= 1, f"step_updates={ws.count('step_update')}")
        # Ducked-music fixture: reuse the voice-demo music stem inside the
        # showcase project (project-relative paths only, by design).
        music_src = ROOT / "projects" / "voice-demo" / "audio" / "stems" / "music.wav"
        music_dst = showcase_dir / "audio" / "stems" / "music.wav"
        music_dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(music_src, music_dst)
        print(f"showcase music fixture: {music_src} -> {music_dst} ({music_dst.stat().st_size} bytes)", flush=True)

        ok, esc_sfx = tool_payload(server.tool("audio_mix", {
            "voice_file": "audio/voice.wav",
            "sfx": [{"file": "@sfx/../secret.wav", "at_s": 0.0}]}))
        check("audio_mix @sfx/../secret.wav escape rejected", not ok, str(esc_sfx)[:200])

        print("voice_generate fxckstudio-showcase (Qwen3-TTS Aiden, warm daemon)...", flush=True)
        t0 = time.time()
        ok, qrep = tool_payload(server.tool("voice_generate", {
            "text": SHOWCASE_SCRIPT, "backend": "qwen3", "speaker": "Aiden",
            "language": "English",
            "instruct": "Energetic, crisp YouTube Shorts storyteller",
            "update_duration": True}, timeout=900))
        qwall = time.time() - t0
        print(f"voice_generate fxckstudio-showcase JSON (wall={qwall:.1f}s):\n"
              f"{json.dumps(qrep, indent=2, sort_keys=True) if isinstance(qrep, dict) else qrep}", flush=True)
        check("voice_generate showcase backend qwen3-tts + Aiden voice",
              ok and qrep.get("backend") == "qwen3-tts" and "Aiden" in str(qrep.get("voice_used", ""))
              and str(qrep.get("model_id", "")).startswith("Qwen/Qwen3-TTS")
              and qrep.get("word_count") == len(SHOWCASE_SCRIPT.split()),
              f"backend={qrep.get('backend') if isinstance(qrep, dict) else qrep} "
              f"voice={qrep.get('voice_used') if isinstance(qrep, dict) else ''} "
              f"model={qrep.get('model_id') if isinstance(qrep, dict) else ''} "
              f"device={qrep.get('device') if isinstance(qrep, dict) else ''}")
        qwav = showcase_dir / "audio" / "voice.wav"
        qparams = wav_params(qwav) if qwav.is_file() else {}
        check("voice_generate showcase wrote 48 kHz stereo pcm16 WAV",
              qparams.get("rate") == 48000 and qparams.get("channels") == 2
              and qparams.get("sampwidth") == 2,
              f"params={qparams} size={qwav.stat().st_size if qwav.exists() else 0}")
        qdur = qrep.get("duration_s") if isinstance(qrep, dict) else None
        check_words_file(showcase_dir / "data" / "words.json", SHOWCASE_SCRIPT, duration_s=qdur)

        ok, qmix = tool_payload(server.tool("audio_mix", {
            "voice_file": "audio/voice.wav", "music_file": "audio/stems/music.wav",
            "duck_music": True, "target_lufs": -15.0,
            "sfx": [{"file": "@sfx/whoosh.wav", "at_s": 0.5, "gain_db": -6.0},
                    {"file": "@sfx/impact.wav", "at_s": 3.0, "gain_db": -4.0}]}, timeout=300))
        print(f"audio_mix fxckstudio-showcase JSON:\n{json.dumps(qmix, indent=2, sort_keys=True) if isinstance(qmix, dict) else qmix}", flush=True)
        check("audio_mix showcase voice + ducked music + @sfx whoosh/impact two-pass",
              ok and qmix.get("two_pass") is True and qmix.get("has_music") is True
              and qmix.get("has_voice") is True and qmix.get("sfx_count") == 2,
              str(qmix)[:400])
        qmix_wav = showcase_dir / "audio" / "mix.wav"
        lufs_show = integrated_lufs(qmix_wav) if qmix_wav.is_file() else -99.0
        check("audio_mix showcase loudness within [-15.6, -14.4] LUFS",
              -15.6 <= lufs_show <= -14.4, f"mix_lufs={lufs_show} target=-15.0")

        ok, insp = tool_payload(server.tool("preview_inspect_scene", {"time_s": 2.0}, timeout=300))
        scene = insp.get("scene", {}) if isinstance(insp, dict) else {}
        layers = scene.get("layers") or scene.get("visible_layers") or []
        check("preview_inspect_scene fxckstudio-showcase 3D layers",
              ok and "stage_3d" in layers, f"layers={layers} text={str(insp)[:200]}")
        save_contact_sheet(server, "fxckstudio-showcase", "showcase")
        sc_rep, sc_qa, sc_wall = render_and_qa(server, "fxckstudio-showcase")
        sc_mp4 = showcase_dir / "out" / "fxckstudio-showcase.mp4"
        check("studio_render fxckstudio-showcase wrote out/fxckstudio-showcase.mp4",
              sc_mp4.is_file() and str(sc_rep.get("output_path", "")).endswith("fxckstudio-showcase.mp4"),
              f"rep={sc_rep}")
        check("fxckstudio-showcase contact_sheet.png saved 3x2",
              (showcase_dir / "qa" / "contact_sheet.png").is_file(),
              f"bytes={(showcase_dir / 'qa' / 'contact_sheet.png').stat().st_size if (showcase_dir / 'qa' / 'contact_sheet.png').exists() else 0}")

        ok, step = tool_payload(server.tool("studio_update_step", {
            "step_id": "build", "status": "done"}))
        check("studio_update_step showcase build=done", ok, str(step)[:200])

        # ---- docu-demo: docu-broll pipeline (plates + warm Qwen3 + mix + render + QA) ----
        st, created_d = http_json(base, "POST", "/api/projects/create",
                                  {"name": "docu-demo", "style_id": "docu-broll"})
        if st == 409:
            created_d_flag = False
        else:
            created_d_flag = (st == 200)
            if created_d_flag:
                check("POST /api/projects/create docu-demo from docu-broll",
                      created_d.get("created", {}).get("style_id") == "docu-broll",
                      f"status={st} created={str(created_d)[:200]}")
        docu_dir = ROOT / "projects" / "docu-demo"
        check("docu-demo scaffolded from docu-broll (idempotent)",
              docu_dir.is_dir() and (docu_dir / "project.json").is_file()
              and (docu_dir / "data" / "manifest.json").is_file(),
              f"created={created_d_flag} dir={docu_dir}")
        open_project(server, "docu-demo")
        plate_specs = [
            ("plate1.png", (56, 189, 248), (12, 40, 90), (245, 158, 11)),
            ("plate2.png", (245, 158, 11), (90, 45, 8), (56, 189, 248)),
            ("plate3.png", (52, 211, 153), (10, 70, 55), (251, 113, 133)),
        ]
        for plate_name, top_c, bot_c, band_c in plate_specs:
            plate_bytes = make_plate_png(540, 960, top_c, bot_c, band_c)
            ok, impd = tool_payload(server.tool("asset_import", {
                "dest_rel": plate_name,
                "base64_data": base64.b64encode(plate_bytes).decode()}))
            plate_path = docu_dir / "assets" / plate_name
            check(f"asset_import docu-demo {plate_name} (540x960 plate)",
                  ok and impd.get("asset_path") == f"assets/{plate_name}"
                  and impd.get("bytes") == len(plate_bytes) and plate_path.is_file(),
                  f"imp={impd}")
        # Ducked-music fixture inside docu-demo (project-relative only).
        dmusic_src = ROOT / "projects" / "voice-demo" / "audio" / "stems" / "music.wav"
        dmusic_dst = docu_dir / "audio" / "stems" / "music.wav"
        dmusic_dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(dmusic_src, dmusic_dst)
        print(f"docu-demo music fixture: {dmusic_src} -> {dmusic_dst} ({dmusic_dst.stat().st_size} bytes)", flush=True)

        print("voice_generate docu-demo (Qwen3-TTS Aiden, warm daemon 2nd call)...", flush=True)
        t0d = time.time()
        ok, drep = tool_payload(server.tool("voice_generate", {
            "text": DOCU_SCRIPT, "backend": "qwen3", "speaker": "Aiden",
            "language": "English",
            "instruct": "Warm documentary narrator, calm and precise",
            "update_duration": True}, timeout=900))
        dwall = time.time() - t0d
        print(f"voice_generate docu-demo JSON (wall={dwall:.1f}s, warm 2nd call; "
              f"showcase 1st call wall={qwall:.1f}s):\n"
              f"{json.dumps(drep, indent=2, sort_keys=True) if isinstance(drep, dict) else drep}", flush=True)
        check("voice_generate docu-demo backend qwen3-tts + Aiden (warm daemon)",
              ok and drep.get("backend") == "qwen3-tts" and "Aiden" in str(drep.get("voice_used", ""))
              and drep.get("word_count") == len(DOCU_SCRIPT.split()),
              f"backend={drep.get('backend') if isinstance(drep, dict) else drep} "
              f"voice={drep.get('voice_used') if isinstance(drep, dict) else ''} "
              f"wall={dwall:.1f}s vs showcase_first={qwall:.1f}s")
        check_words_file(docu_dir / "data" / "words.json", DOCU_SCRIPT,
                         duration_s=drep.get("duration_s") if isinstance(drep, dict) else None)

        ok, dmix = tool_payload(server.tool("audio_mix", {
            "voice_file": "audio/voice.wav", "music_file": "audio/stems/music.wav",
            "duck_music": True, "target_lufs": -15.0,
            "sfx": [{"file": "@sfx/riser.wav", "at_s": 0.2, "gain_db": -8.0},
                    {"file": "@sfx/impact.wav", "at_s": 2.5, "gain_db": -6.0}]}, timeout=300))
        print(f"audio_mix docu-demo JSON:\n{json.dumps(dmix, indent=2, sort_keys=True) if isinstance(dmix, dict) else dmix}", flush=True)
        check("audio_mix docu-demo voice + ducked music + @sfx riser/impact two-pass",
              ok and dmix.get("two_pass") is True and dmix.get("has_music") is True
              and dmix.get("has_voice") is True and dmix.get("sfx_count") == 2,
              str(dmix)[:400])
        save_contact_sheet(server, "docu-demo", "docu")
        check("docu-demo contact_sheet.png saved 3x2",
              (docu_dir / "qa" / "contact_sheet.png").is_file(),
              f"bytes={(docu_dir / 'qa' / 'contact_sheet.png').stat().st_size if (docu_dir / 'qa' / 'contact_sheet.png').exists() else 0}")
        docu_rep, docu_qa, docu_wall = render_and_qa(server, "docu-demo")
        docu_mp4 = docu_dir / "out" / "docu-demo.mp4"
        check("studio_render docu-demo wrote out/docu-demo.mp4",
              docu_mp4.is_file() and str(docu_rep.get("output_path", "")).endswith("docu-demo.mp4"),
              f"rep={docu_rep}")

        # ---- live WebSocket assertions ----
        time.sleep(1.0)
        types = sorted({ev.get("type", "?") for _ts, ev in ws.snapshot()})
        check("WS received live step_update events", ws.count("step_update") >= 1,
              f"total={len(ws.snapshot())} types={types}")
        check("WS received live audio_update events", ws.count("audio_update") >= 1,
              f"audio_updates={ws.count('audio_update')}")
        rp100 = sum(1 for _ts, ev in ws.snapshot()
                    if ev.get("type") == "render_progress"
                    and (ev.get("percent") == 100 or ev.get("done") == ev.get("total")))
        check("WS received render_progress reaching 100%", rp100 >= 1,
              f"render_progress={ws.count('render_progress')} at_100={rp100}")
        check("WS received live qa_update events", ws.count("qa_update") >= 1,
              f"qa_updates={ws.count('qa_update')}")
        check("WS received live activity events", ws.count("activity") >= 1,
              f"activity={ws.count('activity')}")
        t_idle2 = time.time()
        time.sleep(3.0)
        spurious = ws.count("reload", since=t_idle2, reason_contains="file saved")
        idle_any = ws.count("reload", since=t_idle2)
        check("WsProbe zero spurious reloads (final idle window)",
              spurious == 0 and idle_any == 0,
              f"file_saved_reloads={spurious} idle_reloads={idle_any}")
        check("WsProbe reader thread alive at end of run",
              ws._thread.is_alive() is True,
              f"alive={ws._thread.is_alive()} total_events={len(ws.snapshot())}")
    finally:
        if ws is not None:
            ws.close()
        server.close()
        # Zero-leakage probe cleanup: remove this run's temporary
        # test-probe files even when a require() aborted mid-run, so
        # demo projects stay clean (happy paths unlink inline too).
        for probe in PROBE_FILES:
            try:
                probe.unlink()
            except OSError:
                pass

    probe_leftovers = [str(p) for p in PROBE_FILES if p.exists()]
    check("cleanup: 0 leftover probe files", not probe_leftovers,
          f"leftovers={probe_leftovers}")

    elapsed = time.time() - t_start
    if FAILURES:
        print(f"VERIFY_MCP: {len(FAILURES)} FAILURES out of {CHECKS} checks in {elapsed:.1f}s", flush=True)
        for f in FAILURES:
            print(f"  FAIL {f}", flush=True)
        return 1
    print(f"VERIFY_MCP: ALL {CHECKS} CHECKS PASSED in {elapsed:.1f}s "
          f"(encoder=h264_nvenc, demo_wall={demo_wall:.1f}s, story_wall={story_wall:.1f}s, "
          f"showcase_wall={sc_wall:.1f}s, docu_wall={docu_wall:.1f}s)", flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(f"VERIFY_MCP: ABORTED: {exc!r}", flush=True)
        sys.exit(2)






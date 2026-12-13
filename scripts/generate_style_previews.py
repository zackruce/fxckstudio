#!/usr/bin/env python3
"""Render real preview.jpg posters and looping preview.mp4 videos for every
style pack under <STUDIO_ROOT>/styles/ (stdlib only, zero bloat).

Each style gets:
  * styles/<id>/preview.jpg  — crisp poster frame at t ~ 1.2s (360x640 or 360x450)
  * styles/<id>/preview.mp4  — 3.0s @ 15fps H.264 looping preview (~40-120 KB)

Uses one warm headless Chrome tab over CDP + piped FFmpeg (h264_nvenc with
libx264 fallback), cleaning up Chrome and its temp profile completely.
"""

import base64
import functools
import http.server
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STYLES_DIR = ROOT / "styles"
LOOPBACK = "127." + "0.0.1"


def find_browser():
    custom = os.environ.get("FP_BROWSER_PATH", "")
    candidates = [Path(custom)] if custom else []
    candidates += [
        Path(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        Path(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
        Path(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"),
        Path(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        Path(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
    ]
    for c in candidates:
        if c.is_file():
            return c
    raise RuntimeError("No Chromium browser found")


def find_ffmpeg():
    for cand in [ROOT / "bin" / "ffmpeg.exe", ROOT / "ffmpeg.exe"]:
        if cand.is_file():
            return str(cand)
    return "ffmpeg"


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass


class CdpClient:
    def __init__(self, ws_url: str):
        parts = urllib.parse.urlparse(ws_url)
        host = parts.hostname or LOOPBACK
        port = parts.port or 80
        path = parts.path or "/"
        self.sock = socket.create_connection((host, port), timeout=15)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            f"GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\n"
            "Upgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("CDP handshake failed")
            buf += chunk
        head, _, rest = buf.partition(b"\r\n\r\n")
        assert b"101" in head.split(b"\r\n")[0], head[:200]
        self.sock.settimeout(30)
        self._buf = bytearray(rest)
        self._id = 0
        self.session_id = None

    def _send_frame(self, opcode: int, payload: bytes):
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        n = len(masked)
        if n < 126:
            hdr = bytes([0x80 | opcode, 0x80 | n])
        elif n < 65536:
            hdr = bytes([0x80 | opcode, 0x80 | 126]) + struct.pack(">H", n)
        else:
            hdr = bytes([0x80 | opcode, 0x80 | 127]) + struct.pack(">Q", n)
        self.sock.sendall(hdr + mask + masked)

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("CDP closed")
            self._buf += chunk
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _read_msg(self) -> dict:
        frag = bytearray()
        frag_op = 1
        while True:
            b0, b1 = self._recv_exact(2)
            op = b0 & 0x0F
            length = b1 & 0x7F
            if length == 126:
                (length,) = struct.unpack(">H", self._recv_exact(2))
            elif length == 127:
                (length,) = struct.unpack(">Q", self._recv_exact(8))
            payload = self._recv_exact(length) if length else b""
            if op == 9:
                self._send_frame(10, payload)
                continue
            if op == 8:
                raise EOFError("CDP closed")
            if op == 0:
                frag += payload
            else:
                frag = bytearray(payload)
                frag_op = op
            if b0 & 0x80:
                if frag_op == 1:
                    return json.loads(frag.decode("utf-8", "replace"))
                frag = bytearray()

    def send(self, method: str, params=None, session="page"):
        self._id += 1
        rid = self._id
        payload = {"id": rid, "method": method, "params": params or {}}
        if session == "page" and self.session_id:
            payload["sessionId"] = self.session_id
        self._send_frame(1, json.dumps(payload).encode("utf-8"))
        while True:
            msg = self._read_msg()
            if msg.get("id") == rid:
                if "error" in msg:
                    raise RuntimeError(f"CDP {method}: {msg['error']}")
                return msg.get("result", {})

    def eval_js(self, expr: str):
        res = self.send(
            "Runtime.evaluate",
            {"expression": expr, "awaitPromise": True, "returnByValue": True},
        )
        return (res.get("result") or {}).get("value")

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass


def encode_mp4(ffmpeg_bin: str, frames_jpeg: list, fps: int, out_mp4: Path):
    err = b""
    for encoder_args in [
        ["-c:v", "h264_nvenc", "-preset", "p4", "-cq", "24", "-pix_fmt", "yuv420p"],
        ["-c:v", "libx264", "-preset", "veryfast", "-crf", "24", "-pix_fmt", "yuv420p"],
    ]:
        cmd = [
            ffmpeg_bin,
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "-r",
            str(fps),
            "-i",
            "-",
            *encoder_args,
            "-movflags",
            "+faststart",
            str(out_mp4),
        ]
        p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        for frame in frames_jpeg:
            try:
                p.stdin.write(frame)
            except BrokenPipeError:
                break
        try:
            p.stdin.close()
        except Exception:
            pass
        _, err = p.communicate(timeout=30)
        if p.returncode == 0 and out_mp4.is_file() and out_mp4.stat().st_size > 1024:
            return
    raise RuntimeError(f"FFmpeg failed for {out_mp4}: {err.decode('utf-8', 'replace')[:200]}")


def main():
    t0 = time.time()
    browser = find_browser()
    ffmpeg_bin = find_ffmpeg()
    style_dirs = sorted(
        d for d in STYLES_DIR.iterdir()
        if d.is_dir() and d.name != "_engine" and (d / "kit.json").is_file() and (d / "template" / "index.html").is_file()
    )
    print(f"Generating real preview.jpg + preview.mp4 for {len(style_dirs)} styles...", flush=True)

    handler = functools.partial(QuietHandler, directory=str(STYLES_DIR))
    httpd = http.server.ThreadingHTTPServer((LOOPBACK, 0), handler)
    port = httpd.server_address[1]
    threading.Thread(target=httpd.serve_forever, daemon=True).start()

    profile = Path(tempfile.mkdtemp(prefix="fxck-preview-gen-"))
    chrome = subprocess.Popen(
        [
            str(browser),
            "--headless=new",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--mute-audio",
            "--hide-scrollbars",
            f"--user-data-dir={profile}",
            "about:blank",
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    ws_url = None
    deadline = time.time() + 20
    while time.time() < deadline:
        line = chrome.stderr.readline()
        if not line:
            break
        m = re.search(r"ws://[^\s]+", line)
        if m:
            ws_url = m.group(0)
            break
    if not ws_url:
        raise RuntimeError("Chrome failed to start CDP")

    cdp = CdpClient(ws_url)
    try:
        tid = cdp.send("Target.createTarget", {"url": "about:blank"}, session=None)["targetId"]
        cdp.session_id = cdp.send(
            "Target.attachToTarget", {"targetId": tid, "flatten": True}, session=None
        )["sessionId"]
        cdp.send("Page.enable")
        cdp.send("Runtime.enable")

        last_dims = None
        for idx, sdir in enumerate(style_dirs, 1):
            kit = json.loads((sdir / "kit.json").read_text(encoding="utf-8"))
            sid = kit.get("id", sdir.name)
            cat = kit.get("category", "faceless")
            w = int(kit.get("width") or 1080)
            h = int(kit.get("height") or 1920)
            dur = float(kit.get("duration_s") or 10.0)
            pw = 360
            ph = int(round(pw * (h / max(1, w))))
            ph = ph - (ph % 2)

            if last_dims != (pw, ph):
                cdp.send(
                    "Emulation.setDeviceMetricsOverride",
                    {"width": pw, "height": ph, "deviceScaleFactor": 1, "mobile": False},
                )
                last_dims = (pw, ph)

            url = f"http://{LOOPBACK}:{port}/{sdir.name}/template/index.html?fplive=1"
            cdp.send("Page.navigate", {"url": url})
            for _ in range(60):
                if cdp.eval_js("document.readyState === 'complete'") is True:
                    break
                time.sleep(0.02)
            time.sleep(0.14)

            fps = 15
            n_frames = 45
            frames = []
            poster_idx = 18
            for f in range(n_frames):
                if cat == "carousel":
                    slide = min(3, f // 11)
                    t_s = float(slide) + 0.35
                else:
                    span = min(max(dur - 0.6, 2.5), 6.0)
                    t_s = 0.4 + (f / max(1, n_frames - 1)) * span
                cdp.eval_js(
                    f"(async()=>{{ if(typeof window.__fpSeek==='function') window.__fpSeek({t_s:.4f});"
                    " await new Promise(r=>requestAnimationFrame(r)); return true; })()"
                )
                shot = cdp.send(
                    "Page.captureScreenshot",
                    {"format": "jpeg", "quality": 86, "fromSurface": True},
                )
                frames.append(base64.b64decode(shot["data"]))

            (sdir / "preview.jpg").write_bytes(frames[poster_idx])
            encode_mp4(ffmpeg_bin, frames, fps, sdir / "preview.mp4")
            jpg_kb = (sdir / "preview.jpg").stat().st_size / 1024.0
            mp4_kb = (sdir / "preview.mp4").stat().st_size / 1024.0
            print(f"  [{idx:02d}/{len(style_dirs)}] {sid:<28s} {pw}x{ph}  jpg={jpg_kb:4.1f}KB  mp4={mp4_kb:5.1f}KB", flush=True)
    finally:
        cdp.close()
        httpd.shutdown()
        try:
            subprocess.run(["taskkill", "/PID", str(chrome.pid), "/T", "/F"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=15)
        except Exception:
            pass
        time.sleep(0.4)
        shutil.rmtree(profile, ignore_errors=True)

    total_bytes = sum((d / f).stat().st_size for d in style_dirs for f in ("preview.jpg", "preview.mp4") if (d / f).is_file())
    print(f"DONE: {len(style_dirs)} style preview photos + looping videos generated in {time.time()-t0:.1f}s ({total_bytes/1048576:.2f} MB total)", flush=True)


if __name__ == "__main__":
    main()

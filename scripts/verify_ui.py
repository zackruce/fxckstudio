#!/usr/bin/env python3
"""FxckStudio headless-Chrome UI click-through audit (stdlib only).

Spawns ``target/release/fxckstudio.exe preview --project demo-short
--port 0``, opens the Studio UI in headless Chrome/Brave/Edge over raw
CDP WebSocket (no Playwright/Selenium), enables Runtime/Log/Page, and
drives real DOM clicks + assertions at 1440x900:

1. Title / WS-live badge / project badge.
2. + New modal lists all 4 styles, then closes.
3. MCP Config modal (stdio "fxckstudio" + HTTP /mcp tab), then closes.
4. Open Folder modal opens and closes.
5. Transport: Play/Pause toggle and Mute toggle.
6. Direct Layer Editor: apply a headline edit, reset all edits.
7. Project switcher to fxckstudio-showcase (badge + 0.00s reset).
8. Zero uncaught JS exceptions and zero console errors throughout.

Exit 0 iff every check passes.
"""

import base64
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = ROOT / "target" / "release" / "fxckstudio.exe"

# Button labels carry glyphs (❚❚ Pause) that cp1252 consoles cannot
# encode; force UTF-8 output so PASS lines never crash the audit.
try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass
CHECKS = 0
FAILURES = []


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


def find_browser():
    custom = os.environ.get("FP_BROWSER_PATH", "")
    candidates = []
    if custom:
        candidates.append(Path(custom))
    candidates += [
        Path(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        Path(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
        Path(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"),
        Path(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        Path(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
    ]
    local = os.environ.get("LOCALAPPDATA", "")
    if local:
        candidates.append(Path(local) / "Google" / "Chrome" / "Application" / "chrome.exe")
        candidates.append(Path(local) / "BraveSoftware" / "Brave-Browser" / "Application" / "brave.exe")
    for c in candidates:
        if c.is_file():
            return c
    return None


class CdpWs:
    """Minimal masked WebSocket client for Chrome DevTools Protocol."""

    def __init__(self, url):
        parts = urllib.parse.urlparse(url)
        host = parts.hostname or "127.0.0.1"
        port = parts.port or 80
        path = parts.path or "/"
        if parts.query:
            path += "?" + parts.query
        self.sock = socket.create_connection((host, port), timeout=15)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (f"GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\n"
               "Upgrade: websocket\r\nConnection: Upgrade\r\n"
               f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n")
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("CDP handshake closed")
            buf += chunk
        head, _, rest = buf.partition(b"\r\n\r\n")
        assert b"101" in head.split(b"\r\n")[0], head[:200]
        self.sock.settimeout(None)
        self._buf = bytearray(rest)
        self._send_lock = threading.Lock()
        self._stop = threading.Event()
        self.on_message = None
        self._thread = threading.Thread(target=self._read_loop, daemon=True)
        self._thread.start()

    def _send_frame(self, opcode, payload: bytes):
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        n = len(masked)
        if n < 126:
            hdr = bytes([0x80 | opcode, 0x80 | n])
        elif n < 65536:
            hdr = bytes([0x80 | opcode, 0x80 | 126]) + struct.pack(">H", n)
        else:
            hdr = bytes([0x80 | opcode, 0x80 | 127]) + struct.pack(">Q", n)
        with self._send_lock:
            self.sock.sendall(hdr + mask + masked)

    def send_text(self, text: str):
        self._send_frame(1, text.encode("utf-8"))

    def _recv_exact(self, n):
        while len(self._buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("CDP socket closed")
            self._buf += chunk
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _read_loop(self):
        frag = bytearray()
        frag_opcode = 1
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
                try:
                    self._send_frame(10, payload)
                except Exception:
                    return
                continue
            if opcode == 8:
                return
            if opcode == 0:
                frag += payload
            else:
                frag = bytearray(payload)
                frag_opcode = opcode
            if b0 & 0x80:
                data = bytes(frag)
                op = frag_opcode
                frag = bytearray()
                if op == 1 and self.on_message is not None:
                    try:
                        self.on_message(data.decode("utf-8", "replace"))
                    except Exception:
                        pass

    def close(self):
        self._stop.set()
        try:
            self.sock.close()
        except Exception:
            pass


class CdpSession:
    """Flattened CDP session over the browser WebSocket."""

    def __init__(self, ws: CdpWs):
        self.ws = ws
        self._next_id = 1
        self._pending = {}
        self._lock = threading.Lock()
        self.session_id = None
        self.exceptions = []
        self.console_errors = []
        ws.on_message = self._on_message

    def _on_message(self, text):
        try:
            msg = json.loads(text)
        except ValueError:
            return
        method = msg.get("method", "")
        params = msg.get("params", {}) or {}
        if method == "Runtime.exceptionThrown":
            exc = params.get("exceptionDetails", {})
            desc = (exc.get("exception") or {}).get("description") or exc.get("text", "")
            with self._lock:
                self.exceptions.append(str(desc)[:400])
        elif method == "Runtime.consoleAPICalled" and params.get("type") == "error":
            args = params.get("args", []) or []
            text_val = " ".join(str(a.get("value", a.get("description", ""))) for a in args)
            with self._lock:
                self.console_errors.append(f"console.error: {text_val[:300]}")
        elif method == "Log.entryAdded":
            entry = params.get("entry", {}) or {}
            if entry.get("level") == "error":
                with self._lock:
                    self.console_errors.append(
                        f"log error: {entry.get('text', '')[:300]} ({entry.get('url', '')})")
        rid = msg.get("id")
        if rid is not None:
            with self._lock:
                slot = self._pending.pop(rid, None)
            if slot is not None:
                slot["msg"] = msg
                slot["event"].set()

    def send(self, method, params=None, session_id="page", timeout=30):
        rid = self._next_id
        self._next_id += 1
        slot = {"event": threading.Event(), "msg": None}
        with self._lock:
            self._pending[rid] = slot
        payload = {"id": rid, "method": method, "params": params or {}}
        if session_id == "page" and self.session_id:
            payload["sessionId"] = self.session_id
        elif session_id:
            payload["sessionId"] = session_id
        self.ws.send_text(json.dumps(payload))
        if not slot["event"].wait(timeout):
            with self._lock:
                self._pending.pop(rid, None)
            raise TimeoutError(f"CDP {method} timed out after {timeout}s")
        msg = slot["msg"]
        if "error" in msg:
            raise RuntimeError(f"CDP {method} error: {msg['error']}")
        return msg.get("result", {})

    def evaluate(self, expression, timeout=30):
        result = self.send("Runtime.evaluate", {
            "expression": expression,
            "returnByValue": True,
            "awaitPromise": True,
        }, timeout=timeout)
        if result.get("exceptionDetails"):
            exc = result["exceptionDetails"]
            desc = (exc.get("exception") or {}).get("description") or exc.get("text", "")
            raise RuntimeError(f"evaluate failed: {str(desc)[:400]} :: {expression[:120]}")
        return (result.get("result") or {}).get("value")

    def wait_for(self, name, expression, timeout=25):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            try:
                val = self.evaluate(expression, timeout=10)
            except Exception as e:
                last = e
                val = None
            if val:
                return val
            time.sleep(0.25)
        raise RuntimeError(f"timed out waiting for {name} ({expression[:100]}); last={last!r}")

    def click(self, selector):
        self.evaluate(f"document.querySelector({json.dumps(selector)}).click()")

    def counts(self):
        with self._lock:
            return list(self.exceptions), list(self.console_errors)


def spawn_studio():
    env = dict(os.environ)
    env["FXCK_HEADLESS"] = "1"
    proc = subprocess.Popen(
        [str(EXE), "preview", "--project", "demo-short", "--port", "0", "--headless"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, cwd=str(ROOT), env=env)
    lines = []
    lock = threading.Lock()

    def drain(stream):
        for line in stream:
            with lock:
                lines.append(line.rstrip())

    threading.Thread(target=drain, args=(proc.stderr,), daemon=True).start()
    threading.Thread(target=drain, args=(proc.stdout,), daemon=True).start()
    deadline = time.time() + 30
    while time.time() < deadline:
        with lock:
            snapshot = list(lines)
        for line in snapshot:
            m = re.search(r"http://127\.0\.0\.1:(\d+)", line)
            if m:
                return proc, f"http://127.0.0.1:{m.group(1)}"
        if proc.poll() is not None:
            raise RuntimeError(f"studio exited early ({proc.returncode}): {snapshot[-5:]}")
        time.sleep(0.15)
    raise RuntimeError(f"studio did not report a port in 30s: {snapshot[-5:] if 'snapshot' in dir() else lines[-5:]}")


def launch_browser(studio_url):
    browser = find_browser()
    if browser is None:
        raise RuntimeError("no Chrome/Brave/Edge found (checked FP_BROWSER_PATH + Program Files)")
    profile = ROOT / ".cache" / f"verify-ui-chrome-{os.getpid()}"
    profile.mkdir(parents=True, exist_ok=True)
    proc = subprocess.Popen([
        str(browser),
        "--headless=new",
        "--remote-debugging-port=0",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-timer-throttling",
        "--disable-renderer-backgrounding",
        "--disable-backgrounding-occluded-windows",
        "--mute-audio",
        "--hide-scrollbars",
        f"--user-data-dir={profile}",
        "about:blank",
    ], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    found = {}

    def reader():
        for line in proc.stderr:
            m = re.search(r"ws://[^\s]+", line)
            if m:
                found["ws_url"] = m.group(0)
                return

    threading.Thread(target=reader, daemon=True).start()
    deadline = time.time() + 30
    while time.time() < deadline and "ws_url" not in found:
        if proc.poll() is not None:
            raise RuntimeError(f"browser exited early ({proc.returncode})")
        time.sleep(0.1)
    if "ws_url" not in found:
        proc.kill()
        raise RuntimeError("browser did not report a DevTools WebSocket URL in 30s")
    print(f"browser={browser} devtools={found['ws_url']}", flush=True)
    ws = CdpWs(found["ws_url"])
    cdp = CdpSession(ws)
    created = cdp.send("Target.createTarget", {"url": "about:blank"}, session_id=None)
    target_id = created["targetId"]
    attached = cdp.send("Target.attachToTarget",
                        {"targetId": target_id, "flatten": True}, session_id=None)
    cdp.session_id = attached["sessionId"]
    cdp.send("Page.enable", {})
    cdp.send("Runtime.enable", {})
    cdp.send("Log.enable", {})
    cdp.send("Emulation.setDeviceMetricsOverride", {
        "width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": False})
    cdp.send("Page.navigate", {"url": studio_url})
    return proc, ws, cdp, profile


def kill_process_tree(pid):
    """taskkill /T /F the tree rooted at pid (Windows); silent."""
    if not pid:
        return
    try:
        subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       timeout=30)
    except Exception:
        pass


def remove_tree_retries(path, attempts=6):
    """shutil.rmtree with brief retries so Windows lock release (the
    just-killed Chrome tree unwinding) never leaves a stray
    verify-ui-chrome-* profile dir behind."""
    for attempt in range(attempts):
        if not path.exists():
            return True
        shutil.rmtree(path, ignore_errors=True)
        if not path.exists():
            return True
        time.sleep(0.35)
    return not path.exists()


def text_of(cdp, selector):
    return cdp.evaluate(f"(document.querySelector({json.dumps(selector)})||{{}}).textContent || ''") or ""


def main():
    t_start = time.time()
    print(f"VERIFY_UI FxckStudio headless Chrome click-through — exe={EXE}", flush=True)
    require("release exe exists", EXE.is_file(), str(EXE))
    studio_proc, studio_url = spawn_studio()
    print(f"studio={studio_url} (pid {studio_proc.pid})", flush=True)
    browser_proc = None
    ws = None
    profile = None
    try:
        browser_proc, ws, cdp, profile = launch_browser(studio_url)
        cdp.wait_for("page loaded",
                     "document.readyState === 'complete' && document.title.length > 0",
                     timeout=30)

        # 1. Title / WS badge / project badge.
        title = cdp.evaluate("document.title") or ""
        check("page title contains FxckStudio", "FxckStudio" in title, f"title={title!r}")
        cdp.wait_for("WS live badge",
                     "(document.getElementById('ws-badge')||{}).textContent === 'WS live'",
                     timeout=25)
        ws_text = text_of(cdp, "#ws-badge")
        check("#ws-badge transitions to WS live", ws_text.strip() == "WS live", f"ws-badge={ws_text!r}")
        cdp.wait_for("project badge demo-short",
                     "(document.getElementById('project-badge')||{}).textContent.includes('demo-short')",
                     timeout=25)
        badge = text_of(cdp, "#project-badge")
        check("#project-badge shows demo-short", "demo-short" in badge, f"badge={badge!r}")

        # 1b. Calm Dark Mode default + Theme toggle + AI Mode checks.
        starts_dark = cdp.evaluate("document.documentElement.getAttribute('data-theme') === 'dark'")
        check("studio boots in calm Dark Mode", starts_dark is True, f"theme_dark={starts_dark}")
        cdp.click("#btn-theme")
        is_light = cdp.evaluate("document.documentElement.getAttribute('data-theme') === 'light'")
        check("#btn-theme toggles Light Mode", is_light is True, f"theme_light={is_light}")
        cdp.click("#btn-theme")
        back_dark = cdp.evaluate("document.documentElement.getAttribute('data-theme') === 'dark'")
        check("#btn-theme restores Dark Mode", back_dark is True, f"theme_dark={back_dark}")
        starts_ai = cdp.evaluate("document.getElementById('lq-root').classList.contains('mode-ai')")
        check("studio boots in beginner-friendly AI Mode", starts_ai is True, f"mode_ai={starts_ai}")
        circle_on = cdp.evaluate("document.getElementById('anno-overlay').classList.contains('drawing')")
        check("AI Mode enables Circle-to-Correct by default", circle_on is True, f"drawing={circle_on}")

        # 1c. FxckStudio 2.0: Home lands first, then navigate into the Editor
        #     (the classic editor checks below run with the Editor visible).
        cdp.wait_for("home page active on boot",
                     "document.getElementById('page-home').classList.contains('active')")
        check("studio boots on Home page with prompt composer",
              cdp.evaluate("!!document.getElementById('home-prompt')") is True
              and cdp.evaluate("!!document.getElementById('home-send')") is True)
        cdp.click("#rail-editor")
        cdp.wait_for("editor page active",
                     "document.getElementById('lq-root').classList.contains('active')")
        check("#rail-editor opens the Editor page", True)

        # 2. New Project modal lists all 48 styles + full-bleed SVG thumbnails.
        cdp.click("#btn-new-project")
        cdp.wait_for("new-project modal open",
                     "document.getElementById('new-project-modal').classList.contains('open')")
        cdp.wait_for("style options loaded",
                     "[...document.getElementById('new-proj-style').options].length >= 48",
                     timeout=20)
        style_ids = cdp.evaluate(
            "[...document.getElementById('new-proj-style').options].map(o => o.value)") or []
        check("#new-proj-style contains all 48 styles",
              len(style_ids) >= 48
              and all(s in style_ids for s in ("diorama-3d", "docu-broll", "kinetic-short", "story-card",
                                                "carousel-clean-swipe", "editor-clean-subs")),
              f"count={len(style_ids)} styles={style_ids[:8]}")
        thumb_dims = cdp.evaluate(
            "(()=>{const s=document.querySelector('#style-gallery .style-thumb img, #style-gallery .style-thumb svg');"
            "if(!s)return [0,0]; const r=s.getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height)];})()") or [0, 0]
        check("Style Gallery thumbnails render full-bleed (no 14px shrink)",
              thumb_dims[0] >= 40 and thumb_dims[1] >= 70, f"thumb_rect={thumb_dims}")
        cdp.click("#new-proj-cancel")
        cdp.wait_for("new-project modal closed",
                     "!document.getElementById('new-project-modal').classList.contains('open')")
        modal_open = cdp.evaluate(
            "document.getElementById('new-project-modal').classList.contains('open')")
        check("#new-proj-cancel closes modal", modal_open is False, f"open={modal_open}")

        # 3. MCP Config modal + HTTP tab.
        cdp.click("#btn-mcp-config")
        cdp.wait_for("mcp-config modal open",
                     "document.getElementById('mcp-config-modal').classList.contains('open')")
        cdp.wait_for("mcp config text fxckstudio",
                     "(document.getElementById('mcp-config-text').textContent||'').includes('\"fxckstudio\"')",
                     timeout=20)
        mc_text = text_of(cdp, "#mcp-config-text")
        check('#mcp-config-text contains "fxckstudio"', '"fxckstudio"' in mc_text,
              f"text[:120]={mc_text[:120]!r}")
        key_text = text_of(cdp, "#studio-key-display").strip()
        check("#studio-key-display shows fxck_live_ key", key_text.startswith("fxck_live_"),
              f"key_prefix={key_text[:14]!r}")
        cdp.click('.mcp-tab[data-cfg="http"]')
        http_text = text_of(cdp, "#mcp-config-text")
        check("HTTP tab shows /mcp endpoint", "/mcp" in http_text, f"text={http_text!r}")
        cdp.click("#mcp-config-close")
        cdp.wait_for("mcp-config modal closed",
                     "!document.getElementById('mcp-config-modal').classList.contains('open')")
        check("#mcp-config-close closes modal",
              cdp.evaluate("document.getElementById('mcp-config-modal').classList.contains('open')") is False,
              "closed")

        # 3b. System Health modal + Safe Zone overlay + Creator Inspector tabs.
        cdp.click("#btn-setup-health")
        cdp.wait_for("setup modal open",
                     "document.getElementById('setup-modal').classList.contains('open')")
        cdp.wait_for("preflight rows rendered",
                     "document.querySelectorAll('#preflight-rows .health-row').length >= 5",
                     timeout=20)
        row_count = cdp.evaluate("document.querySelectorAll('#preflight-rows .health-row').length")
        check("System Health modal renders 5 preflight diagnostics", True, f"rows={row_count}")
        cdp.click("#setup-modal-done")
        cdp.wait_for("setup modal closed",
                     "!document.getElementById('setup-modal').classList.contains('open')")

        cdp.click("#btn-safezone")
        check("Safe Zone overlay toggles on",
              cdp.evaluate("document.getElementById('safezone-overlay').classList.contains('open')") is True,
              "open")
        cdp.click("#btn-safezone")
        check("Safe Zone overlay toggles off",
              cdp.evaluate("document.getElementById('safezone-overlay').classList.contains('open')") is False,
              "closed")

        # Switch to Pro Mode to verify all Pro Inspector tabs & controls
        cdp.click("#btn-mode-pro")
        check("Pro Mode activates via #btn-mode-pro",
              cdp.evaluate("document.getElementById('lq-root').classList.contains('mode-pro')") is True,
              "mode-pro")

        cdp.click('[data-right-tab="voice"]')
        check("Voice tab activates",
              cdp.evaluate("document.getElementById('right-pane-voice').classList.contains('active')") is True,
              "active")
        cdp.click('[data-right-tab="media"]')
        cdp.wait_for("SFX soundboard loaded",
                     "document.querySelectorAll('#sfx-board .sfx-btn').length === 6",
                     timeout=20)
        check("Media tab loads all 6 built-in SFX soundboard buttons", True, "sfx_buttons=6")
        cdp.click('[data-right-tab="export"]')
        check("Export tab activates",
              cdp.evaluate("document.getElementById('right-pane-export').classList.contains('active')") is True,
              "active")
        cdp.click('[data-right-tab="design"]')

        # 4. Open Folder modal.
        cdp.click("#btn-open-path")
        cdp.wait_for("open-path modal open",
                     "document.getElementById('open-path-modal').classList.contains('open')")
        check("#open-path-modal.open visible on #btn-open-path click", True, "open class present")
        cdp.click("#open-path-cancel")
        cdp.wait_for("open-path modal closed",
                     "!document.getElementById('open-path-modal').classList.contains('open')")
        check("#open-path-cancel closes modal",
              cdp.evaluate("document.getElementById('open-path-modal').classList.contains('open')") is False,
              "closed")

        # 5. Transport toggles.
        cdp.click("#btn-play")
        cdp.wait_for("play becomes Pause",
                     "(document.getElementById('btn-play').textContent||'').includes('Pause')",
                     timeout=10)
        play_text = text_of(cdp, "#btn-play")
        check("click #btn-play changes text to Pause", "Pause" in play_text, f"text={play_text!r}")
        cdp.click("#btn-play")
        cdp.wait_for("pause restores Play",
                     "(document.getElementById('btn-play').textContent||'').includes('Play')",
                     timeout=10)
        check("click #btn-play again pauses", "Play" in text_of(cdp, "#btn-play"),
              f"text={text_of(cdp, '#btn-play')!r}")
        cdp.click("#btn-mute")
        cdp.wait_for("mute becomes Muted",
                     "(document.getElementById('btn-mute').textContent||'').includes('Muted')",
                     timeout=10)
        check("click #btn-mute toggles Muted", "Muted" in text_of(cdp, "#btn-mute"),
              f"text={text_of(cdp, '#btn-mute')!r}")
        cdp.click("#btn-mute")
        cdp.wait_for("unmute restores Sound on",
                     "(document.getElementById('btn-mute').textContent||'').includes('Sound on')",
                     timeout=10)
        check("click #btn-mute again unmutes", "Sound on" in text_of(cdp, "#btn-mute"),
              f"text={text_of(cdp, '#btn-mute')!r}")

        # 6. Direct Layer Editor (reset first for a deterministic count).
        cdp.click("#btn-reset-edits")
        cdp.wait_for("edits reset to 0",
                     "(document.getElementById('edits-info').textContent||'').includes('0 active layers')",
                     timeout=20)
        has_headline = cdp.evaluate(
            "[...document.getElementById('edit-layer-select').options].some(o => o.value === 'headline')")
        check("#edit-layer-select has headline option", has_headline is True,
              f"options={cdp.evaluate('[...document.getElementById(\'edit-layer-select\').options].map(o => o.value)')}")
        cdp.evaluate(
            "(()=>{const s=document.getElementById('edit-layer-select'); s.value='headline';"
            " s.dispatchEvent(new Event('change')); document.getElementById('edit-dx').value='25';})()")
        dx_val = cdp.evaluate("document.getElementById('edit-dx').value")
        check("#edit-dx set to 25", dx_val == "25", f"dx={dx_val!r}")
        cdp.click("#btn-apply-edit")
        cdp.wait_for("edits-info reports 1 active layer",
                     "(document.getElementById('edits-info').textContent||'').includes('1 active layer')",
                     timeout=25)
        check("Apply Edit updates #edits-info to 1 active layer", True,
              f"edits-info={text_of(cdp, '#edits-info')!r}")
        cdp.wait_for("Undo button enabled after edit",
                     "!document.getElementById('btn-undo').disabled",
                     timeout=15)
        check("Undo button enables after edit", True, "btn-undo enabled")
        cdp.click("#btn-undo")
        cdp.wait_for("Undo restores 0 active layers",
                     "(document.getElementById('edits-info').textContent||'').includes('0 active layers')",
                     timeout=25)
        check("Undo AI Edit restores previous state cleanly", True,
              f"edits-info={text_of(cdp, '#edits-info')!r}")
        cdp.click("#btn-reset-edits")
        cdp.wait_for("edits-info back to 0 active layers",
                     "(document.getElementById('edits-info').textContent||'').includes('0 active layers')",
                     timeout=25)
        check("Reset Edits returns #edits-info to 0 active layers", True,
              f"edits-info={text_of(cdp, '#edits-info')!r}")

        # Switch back to AI Mode cleanly
        cdp.click("#btn-mode-ai")
        check("AI Mode restores cleanly via #btn-mode-ai",
              cdp.evaluate("document.getElementById('lq-root').classList.contains('mode-ai')") is True,
              "mode-ai")

        # 7. Project switch to fxckstudio-showcase at 0.00s.
        cdp.wait_for("showcase option exists",
                     "[...document.getElementById('project-switcher').options].some(o => o.value === 'fxckstudio-showcase')",
                     timeout=20)
        cdp.evaluate(
            "(()=>{const s=document.getElementById('project-switcher'); s.value='fxckstudio-showcase';"
            " s.dispatchEvent(new Event('change',{bubbles:true}));})()")
        cdp.wait_for("project badge showcase",
                     "(document.getElementById('project-badge').textContent||'').includes('fxckstudio-showcase')",
                     timeout=30)
        badge2 = text_of(cdp, "#project-badge")
        check("switch updates #project-badge to fxckstudio-showcase",
              "fxckstudio-showcase" in badge2, f"badge={badge2!r}")
        cdp.wait_for("timecode reset",
                     "((document.getElementById('timecode').textContent||'').match(/^0\\.00s/) !== null)",
                     timeout=30)
        tc = text_of(cdp, "#timecode")
        check("#timecode reset to 00.00s after switch", tc.strip().startswith("0.00s"), f"timecode={tc!r}")

        # Cleanup: switch back to demo-short so later gates start clean.
        cdp.evaluate(
            "(()=>{const s=document.getElementById('project-switcher'); s.value='demo-short';"
            " s.dispatchEvent(new Event('change',{bubbles:true}));})()")
        cdp.wait_for("project badge back to demo-short",
                     "(document.getElementById('project-badge').textContent||'').includes('demo-short')",
                     timeout=30)
        check("cleanup switch back to demo-short", True, f"badge={text_of(cdp, '#project-badge')!r}")

        # 6b. FxckStudio 2.0 multi-page studio + strict AI-Only vs Pro modes.
        cdp.click("#rail-projects")
        cdp.wait_for("projects grid loaded",
                     "document.querySelectorAll('#pg-projects-grid .proj-card').length >= 1",
                     timeout=20)
        proj_count = cdp.evaluate("document.querySelectorAll('#pg-projects-grid .proj-card').length") or 0
        check("Projects page lists project cards", proj_count >= 1, f"cards={proj_count}")

        cdp.click("#rail-styles")
        cdp.wait_for("styles grid loaded 48",
                     "document.querySelectorAll('#pg-styles-grid .style-card').length >= 48",
                     timeout=20)
        check("Styles page shows all 48 style cards",
              (cdp.evaluate("document.querySelectorAll('#pg-styles-grid .style-card').length") or 0) >= 48)
        cdp.click("#style-tab-carousel")
        cdp.wait_for("carousel tab shows 12",
                     "document.querySelectorAll('#pg-styles-grid .style-card').length === 12",
                     timeout=20)
        check("Carousel tab filters to 12 styles", True)
        cdp.click("#style-tab-ai-editor")
        cdp.wait_for("ai-editor tab shows 6",
                     "document.querySelectorAll('#pg-styles-grid .style-card').length === 6",
                     timeout=20)
        check("AI Editor tab filters to 6 styles", True)
        cdp.click("#style-tab-faceless")
        cdp.wait_for("faceless tab shows 30",
                     "document.querySelectorAll('#pg-styles-grid .style-card').length === 30",
                     timeout=20)
        check("Faceless tab filters to 30 styles", True)
        cdp.click("#style-tab-all")
        check("Clone-a-Style panel present on Styles page",
              cdp.evaluate("!!document.getElementById('clone-run') && !!document.getElementById('clone-paths')") is True)

        cdp.click("#rail-scripts")
        cdp.wait_for("archetype cards loaded",
                     "document.querySelectorAll('#pg-archetypes .arch-card').length >= 6",
                     timeout=20)
        check("Scripts page lists 6 built-in archetypes",
              (cdp.evaluate("document.querySelectorAll('#pg-archetypes .arch-card').length") or 0) >= 6)

        cdp.click("#rail-voice")
        cdp.wait_for("voice lab sfx board loaded",
                     "document.querySelectorAll('#voice2-sfx-board .sfx-btn2').length === 6",
                     timeout=20)
        check("Voice Lab shows 6-clip @sfx soundboard", True)

        cdp.click("#rail-memory")
        cdp.wait_for("memory rules loaded",
                     "document.querySelectorAll('#pg-rules-list .rule-row').length >= 1",
                     timeout=20)
        rules_before = cdp.evaluate("document.querySelectorAll('#pg-rules-list .rule-row').length") or 0
        cdp.evaluate("(()=>{const i=document.getElementById('pg-rule-input'); i.value='verify-ui temp rule';})()")
        cdp.click("#pg-rule-add")
        cdp.wait_for("memory rule added",
                     f"document.querySelectorAll('#pg-rules-list .rule-row').length === {rules_before + 1}",
                     timeout=20)
        check("Memory rule add works end to end", True, f"before={rules_before}")
        cdp.click("#pg-rules-list .rule-row:last-child [data-del-rule]")
        cdp.wait_for("memory rule deleted",
                     f"document.querySelectorAll('#pg-rules-list .rule-row').length === {rules_before}",
                     timeout=20)
        check("Memory rule delete works end to end", True)
        cdp.wait_for("skills grid loaded",
                     "document.querySelectorAll('#pg-skills-list .skill-item').length >= 6",
                     timeout=20)
        cdp.click("#pg-skills-list .skill-item")
        cdp.wait_for("skill content shown",
                     "(document.getElementById('pg-skill-view').textContent||'').length > 100",
                     timeout=20)
        check("Memory & Skills page shows 6 MCP skills with content", True)

        cdp.click("#rail-editor")
        cdp.wait_for("editor visible again",
                     "document.getElementById('lq-root').classList.contains('active')")
        api_hidden_ai = cdp.evaluate(
            "getComputedStyle(document.getElementById('api-settings-block')).display === 'none'")
        check("AI-Only Mode hides Pro API settings (Circle-to-Correct only)",
              api_hidden_ai is True, f"hidden={api_hidden_ai}")
        cdp.click("#btn-mode-pro")
        cdp.wait_for("pro API block visible",
                     "getComputedStyle(document.getElementById('api-settings-block')).display !== 'none'",
                     timeout=20)
        check("Pro Mode reveals API settings + agent runner",
              cdp.evaluate("!!document.getElementById('api-provider')") is True
              and cdp.evaluate("!!document.getElementById('agent-run-btn')") is True
              and cdp.evaluate("!!document.getElementById('btn-carousel-export')") is True
              and cdp.evaluate("!!document.getElementById('btn-captions-srt')") is True
              and cdp.evaluate("!!document.getElementById('btn-captions-vtt')") is True)
        cap_json = cdp.evaluate(
            "fetch('/api/captions?format=json&max_words=4').then(r=>r.json())"
            ".then(d=>typeof d.cue_count==='number'&&typeof d.srt==='string'&&typeof d.vtt==='string'&&d.vtt.startsWith('WEBVTT'))")
        check("GET /api/captions?format=json returns cues, SRT, and WebVTT",
              cap_json is True, f"ok={cap_json}")
        runs_ok = cdp.evaluate(
            "!!document.getElementById('run-history-card') && fetch('/api/runs?limit=10').then(r=>r.json())"
            ".then(d=>Array.isArray(d.runs)&&typeof d.summary==='object'&&typeof d.summary.total==='number')")
        check("Run History card + GET /api/runs ledger endpoint work",
              runs_ok is True, f"ok={runs_ok}")
        cdp.click("#btn-shortcuts")
        cdp.wait_for("shortcuts modal open",
                     "document.getElementById('shortcuts-modal').classList.contains('open')")
        check("Keyboard Shortcuts modal opens via #btn-shortcuts", True)
        cdp.click("#shortcuts-close")
        cdp.wait_for("shortcuts modal closed",
                     "!document.getElementById('shortcuts-modal').classList.contains('open')")
        check("Keyboard Shortcuts modal closes via #shortcuts-close", True)
        qol_dom = cdp.evaluate(
            "!!document.getElementById('voice2-wpm-meter') && !!document.getElementById('voice2-copy-srt') "
            "&& !!document.getElementById('voice2-copy-vtt')")
        dup_status = None
        try:
            req = urllib.request.Request(
                f"{studio_url}/api/projects/duplicate",
                data=b"{}",
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            urllib.request.urlopen(req, timeout=5)
        except urllib.error.HTTPError as e:
            dup_status = e.code
        qol_ok = (qol_dom is True) and (dup_status == 400)
        check("Voice Lab WPM/captions QoL controls + POST /api/projects/duplicate validation",
              qol_ok is True, f"ok={qol_ok}")
        agent_needs_key = cdp.evaluate(
            "fetch('/api/agent/run',{method:'POST',headers:{'Content-Type':'application/json'},"
            "body:JSON.stringify({prompt:'verify ui probe'})}).then(r=>r.json())"
            ".then(d=>d.needs_key===true||!!d.error||d.ok===false)")
        check("POST /api/agent/run without a usable key returns guided JSON",
              agent_needs_key is True, f"guided={agent_needs_key}")
        cdp.click("#btn-mode-ai")
        # Interactive style picker sheet (MCP studio_start_short surface).
        cdp.evaluate("FX.openStylePicker('carousel','verify picker')")
        cdp.wait_for("style picker sheet open",
                     "!document.getElementById('style-picker-sheet').hidden "
                     "&& document.querySelectorAll('#sp-grid [data-pick-style]').length >= 12",
                     timeout=20)
        check("Pick-a-Style sheet opens over the stage with carousel candidates", True)
        cdp.click("#sp-close")
        cdp.wait_for("style picker sheet closed",
                     "document.getElementById('style-picker-sheet').hidden === true")
        check("#sp-close dismisses the style picker", True)

        # 7b. Visual style previews, zero Editor horizontal overflow, Home visual picker & live MCP Connected badge.
        editor_overflow = cdp.evaluate("document.documentElement.scrollWidth - window.innerWidth")
        check("Editor has zero horizontal overflow (no right-side clipping)",
              isinstance(editor_overflow, (int, float)) and editor_overflow <= 1,
              f"overflow_px={editor_overflow}")

        cdp.click("#rail-styles")
        cdp.wait_for("styles visual media cards loaded",
                     "document.querySelectorAll('#pg-styles-grid .media-card img').length >= 48 "
                     "&& document.querySelectorAll('#pg-styles-grid .media-card video[data-src]').length >= 48",
                     timeout=20)
        media_counts = cdp.evaluate(
            "[document.querySelectorAll('#pg-styles-grid .media-card img').length,"
            " document.querySelectorAll('#pg-styles-grid .media-card video[data-src]').length]") or [0, 0]
        check("All 48 style cards render real preview photos + hover videos",
              media_counts[0] >= 48 and media_counts[1] >= 48,
              f"imgs={media_counts[0]} vids={media_counts[1]}")

        cdp.click("#rail-home")
        cdp.wait_for("home visual featured grid loaded",
                     "document.querySelectorAll('#home-featured-grid .hsp-tile img').length >= 6",
                     timeout=20)
        cdp.click("#home-style-trigger")
        cdp.wait_for("home visual style popover open",
                     "document.getElementById('home-style-popover').classList.contains('open') "
                     "&& document.querySelectorAll('#hsp-grid .hsp-tile img').length >= 48",
                     timeout=20)
        check("Home visual Liquid Glass style popover opens with 48 thumbnails", True)
        cdp.click("#home-style-trigger")

        # Simulate an AI connecting over MCP and assert the global topbar badge lights up live!
        cdp.evaluate(
            "fetch('/mcp',{method:'POST',headers:{'Content-Type':'application/json'},"
            "body:JSON.stringify({jsonrpc:'2.0',id:99,method:'initialize',"
            "params:{protocolVersion:'2024-11-05',capabilities:{},clientInfo:{name:'Claude Desktop',version:'1.0'}}})})"
        )
        cdp.wait_for("global MCP Connected pill lights up live",
                     "document.getElementById('global-mcp-pill').classList.contains('connected') "
                     "&& (document.getElementById('global-mcp-text').textContent||'').includes('Claude Desktop')",
                     timeout=15)
        check("Global topbar lights up 'MCP Connected · Claude Desktop' live on AI connect",
              True, f"badge={text_of(cdp, '#global-mcp-text')!r}")

        # 8. Zero JS exceptions / console errors across the click-through.
        time.sleep(1.0)
        exceptions, console_errors = cdp.counts()
        check("0 uncaught JS exceptions", len(exceptions) == 0,
              f"count={len(exceptions)} {exceptions[:3]}")
        check("0 console errors", len(console_errors) == 0,
              f"count={len(console_errors)} {console_errors[:3]}")
    finally:
        if ws is not None:
            ws.close()
        if browser_proc is not None and browser_proc.poll() is None:
            # Kill the whole Chrome tree (taskkill /T), not just the
            # launcher: renderer/GPU children would otherwise linger
            # and keep the profile dir locked.
            kill_process_tree(browser_proc.pid)
            try:
                browser_proc.wait(timeout=10)
            except Exception:
                kill_process_tree(browser_proc.pid)
                try:
                    browser_proc.wait(timeout=5)
                except Exception:
                    pass
        if profile is not None:
            remove_tree_retries(profile)
        if studio_proc.poll() is None:
            studio_proc.terminate()
            try:
                studio_proc.wait(timeout=10)
            except Exception:
                kill_process_tree(studio_proc.pid)
                try:
                    studio_proc.wait(timeout=5)
                except Exception:
                    pass

    # Zero-leakage assertion: the finally block above must have
    # removed this run's Chrome profile dir completely.
    check("finally cleanup removed Chrome profile dir (0 leftovers)",
          profile is None or not profile.exists(),
          f"profile={profile}")

    elapsed = time.time() - t_start
    if FAILURES:
        print(f"VERIFY_UI: {len(FAILURES)} FAILURES out of {CHECKS} checks in {elapsed:.1f}s", flush=True)
        for f in FAILURES:
            print(f"  FAIL {f}", flush=True)
        return 1
    print(f"VERIFY_UI: ALL {CHECKS} CHECKS PASSED in {elapsed:.1f}s", flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(f"VERIFY_UI: ABORTED: {exc!r}", flush=True)
        sys.exit(2)

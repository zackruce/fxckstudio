#!/usr/bin/env python3
"""FxckStudio zero-leakage + speed verification (stdlib only).

Records a baseline (orphan Chrome/Qwen/fxckstudio process counts,
``%TEMP%`` ``fxck-cdp-*``/``fp-mcp-cdp-*`` dirs, GPU VRAM via
``nvidia-smi``), then proves:

Test A — full pipeline lifecycle:
  * 5 consecutive ``preview_seek`` calls on demo-short; cold first
    seek vs warm cached-revision seeks 2-5 latencies printed, warm
    median asserted < 150ms (revision-aware instant preview_seek).
  * ``studio_render`` demo-short 540x960@30 workers=3 PNG and full-HD
    1080x1920@30 workers=3 PNG; exact ``elapsed_ms`` + capture fps
    printed for both.
  * fxckstudio-showcase: 2 consecutive Qwen3 ``voice_generate`` calls
    (speaker Aiden); GPU VRAM measured after each, creep < 300 MiB
    asserted (inference_mode + per-call cache release).
  * Clean stdin EOF shutdown, then asserted: exit code 0, 0 orphan
    Chrome (fxck-cdp/fp-mcp-cdp), 0 orphan qwen3_tts.py daemons,
    0 new temp profile dirs, VRAM back within 300 MiB of baseline.

Test B — hard-kill crash safety:
  * Fresh server, one ``preview_seek`` (spawns headless Chrome),
    then ``proc.kill()`` (TerminateProcess). After 3s, 0 orphan
    Chrome processes must remain — the Windows Job Object with
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE reaps the tree in the kernel
    even though no shutdown code ran. The killed test's temp profile
    dir is removed afterwards.

Exit 0 iff every check passes.
"""

import json
import os
import queue
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = ROOT / "target" / "release" / "fxckstudio.exe"
TEMP = Path(tempfile.gettempdir())
VOICE_TEXT = (
    "Welcome to FxckStudio. Aiden narrates your short while tiny "
    "worlds orbit, pillars rise into light, and every spoken word "
    "lands perfectly in sync."
)

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

CHECKS = 0
FAILURES = []
BENCH = {}
# Pre-existing interactive fxckstudio sessions (recorded at baseline in main);
# leak deltas only count pids spawned by this gate beyond this set.
BASELINE_FXCK_PIDS = set()


def fxck_new_pids(snap):
    return sorted(set(snap.get("fxckstudio", [])) - BASELINE_FXCK_PIDS)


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


# ---------------------------------------------------------------------------
# Baseline probes
# ---------------------------------------------------------------------------

def gpu_vram_used_mib():
    """Total GPU memory used in MiB via nvidia-smi, or None."""
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.used",
             "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=30)
        if out.returncode == 0:
            return int(out.stdout.strip().splitlines()[0].strip())
    except Exception:
        pass
    return None


PS_SNAPSHOT = r"""
$ErrorActionPreference = 'SilentlyContinue'
$me = $PID
$all = Get-CimInstance Win32_Process | Where-Object {
    $_.ProcessId -ne $me -and $_.Name -ne 'powershell.exe' -and $_.Name -ne 'pwsh.exe'
}
$out = foreach ($p in $all) {
    $cmd = [string]$p.CommandLine
    $kind = $null
    if ($p.Name -eq 'chrome.exe' -and ($cmd -match 'fxck-cdp' -or $cmd -match 'fp-mcp-cdp')) {
        $kind = 'chrome'
    } elseif ($cmd -match 'qwen3_tts\.py') {
        $kind = 'qwen'
    } elseif ($p.Name -eq 'fxckstudio.exe') {
        $kind = 'fxckstudio'
    }
    if ($kind) {
        [pscustomobject]@{ pid = $p.ProcessId; name = $p.Name; kind = $kind }
    }
}
@($out) | ConvertTo-Json -Compress
"""


def process_snapshot():
    """{'chrome': [...], 'qwen': [...], 'fxckstudio': [...]} pid lists
    for orphan Chrome (fxck-cdp/fp-mcp-cdp profiles), qwen3_tts.py
    daemons, and fxckstudio.exe processes (self excluded)."""
    snap = {"chrome": [], "qwen": [], "fxckstudio": []}
    try:
        out = subprocess.run(
            ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", PS_SNAPSHOT],
            capture_output=True, text=True, timeout=90)
        text = (out.stdout or "").strip()
        if text:
            data = json.loads(text)
            if isinstance(data, dict):
                data = [data]
            for entry in data:
                kind = entry.get("kind")
                if kind in snap:
                    snap[kind].append(int(entry["pid"]))
    except Exception as exc:
        print(f"[WARN] process snapshot failed: {exc!r}", flush=True)
    return snap


def temp_profile_dirs():
    """Set of leaked-profile dir names currently in %TEMP%."""
    names = set()
    try:
        for p in TEMP.iterdir():
            if p.is_dir() and (p.name.startswith("fxck-cdp-")
                               or p.name.startswith("fp-mcp-cdp-")):
                names.add(p.name)
    except OSError:
        pass
    return names


def kill_process_tree(pid):
    if not pid:
        return
    try:
        subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       timeout=30)
    except Exception:
        pass


def remove_tree_retries(path, attempts=6):
    for _ in range(attempts):
        if not path.exists():
            return True
        shutil.rmtree(path, ignore_errors=True)
        if not path.exists():
            return True
        time.sleep(0.35)
    return not path.exists()


def wait_processes_zero(timeout_s=10.0):
    """Poll process_snapshot until every orphan class is empty."""
    deadline = time.time() + timeout_s
    snap = process_snapshot()
    while time.time() < deadline and any(snap.values()):
        time.sleep(0.5)
        snap = process_snapshot()
    return snap


# ---------------------------------------------------------------------------
# stdio MCP server driver (same shape as scripts/verify_mcp.py)
# ---------------------------------------------------------------------------

class StdioServer:
    def __init__(self, project="demo-short"):
        env = dict(os.environ)
        env["FXCK_HEADLESS"] = "1"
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

    def tool(self, name, arguments=None, timeout=180):
        t0 = time.time()
        resp = self.rpc("tools/call", {"name": name, "arguments": arguments or {}}, timeout)
        return resp["result"], (time.time() - t0) * 1000.0


def tool_payload(result):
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


def bench_render(server, label, width, height, timeout):
    result, wall_ms = server.tool("studio_render", {
        "width": width, "height": height, "fps": 30,
        "workers": 3, "capture_format": "png", "encoder": "h264_nvenc",
    }, timeout=timeout)
    ok, rep = tool_payload(result)
    require(f"studio_render {label} report", ok and isinstance(rep, dict),
            str(rep)[:300])
    elapsed_ms = int(rep.get("elapsed_ms") or 0)
    frames = int(rep.get("frames") or 0)
    fps_cap = (frames * 1000.0 / elapsed_ms) if elapsed_ms else 0.0
    BENCH[f"render_{label}_elapsed_ms"] = elapsed_ms
    BENCH[f"render_{label}_capture_fps"] = round(fps_cap, 2)
    BENCH[f"render_{label}_wall_ms"] = round(wall_ms)
    print(f"BENCH render {label}: elapsed_ms={elapsed_ms} frames={frames} "
          f"capture_fps={fps_cap:.2f} wall_ms={wall_ms:.0f} "
          f"encoder={rep.get('encoder')} workers={rep.get('workers')}", flush=True)
    check(f"studio_render {label}  {width}x{height} workers=3 frames>0",
          rep.get("workers") == 3 and rep.get("width") == width
          and rep.get("height") == height and frames > 0
          and elapsed_ms > 0,
          f"rep={ {k: rep.get(k) for k in ('frames','fps','encoder','workers','elapsed_ms')} }")
    return rep


# ---------------------------------------------------------------------------
# Test A — full pipeline lifecycle + VRAM creep
# ---------------------------------------------------------------------------

def test_a(baseline_vram, baseline_temp):
    server = StdioServer("demo-short")
    print(f"[INFO] Test A server pid={server.proc.pid} port={server.port}", flush=True)
    try:
        server.rpc("initialize", {"protocolVersion": "2024-11-05",
                                  "capabilities": {},
                                  "clientInfo": {"name": "verify_leaks", "version": "1.0"}})

        # -- 5 consecutive preview_seek calls (cold vs warm rev) --
        seek_ms = []
        for t in (0.5, 2.0, 4.0, 6.0, 8.0):
            result, wall_ms = server.tool("preview_seek", {"time_s": t}, timeout=300)
            ok, payload = tool_payload(result)
            require(f"preview_seek {t}s", ok and not result.get("isError"),
                    str(payload)[:200])
            seek_ms.append(wall_ms)
            print(f"BENCH preview_seek t={t}s wall_ms={wall_ms:.1f}", flush=True)
        cold_ms, warm_ms = seek_ms[0], seek_ms[1:]
        warm_median = statistics.median(warm_ms)
        BENCH["seek_cold_ms"] = round(cold_ms, 1)
        BENCH["seek_warm_ms"] = [round(x, 1) for x in warm_ms]
        BENCH["seek_warm_median_ms"] = round(warm_median, 1)
        print(f"BENCH preview_seek cold_ms={cold_ms:.1f} warm_ms="
              f"{[round(x, 1) for x in warm_ms]} warm_median_ms={warm_median:.1f}",
              flush=True)
        check("preview_seek warm median < 150ms (revision-cached)",
              warm_median < 150.0,
              f"cold={cold_ms:.1f}ms warm={[round(x, 1) for x in warm_ms]} "
              f"median={warm_median:.1f}ms")

        # -- renders: 540x960 then full-HD 1080x1920 --
        bench_render(server, "540p", 540, 960, timeout=900)
        bench_render(server, "1080p", 1080, 1920, timeout=1800)

        # -- Qwen3 voice x2 on showcase: VRAM creep check --
        result, _ = server.tool("studio_open_project",
                                {"project": "fxckstudio-showcase"}, timeout=120)
        ok, _payload = tool_payload(result)
        require("studio_open_project fxckstudio-showcase", ok, str(_payload)[:200])
        vram_after = []
        for i in (1, 2):
            result, wall_ms = server.tool("voice_generate", {
                "text": VOICE_TEXT, "backend": "qwen3", "speaker": "Aiden",
            }, timeout=900)
            ok, rep = tool_payload(result)
            require(f"voice_generate qwen3 Aiden call #{i}",
                    ok and isinstance(rep, dict) and rep.get("backend") == "qwen3-tts",
                    str(rep)[:300])
            vram = gpu_vram_used_mib()
            vram_after.append(vram)
            print(f"BENCH voice_generate #{i}: wall_ms={wall_ms:.0f} "
                  f"duration_s={rep.get('duration_s')} words={rep.get('word_count')} "
                  f"vram_mib={vram}", flush=True)
        BENCH["vram_after_voice1"] = vram_after[0]
        BENCH["vram_after_voice2"] = vram_after[1]
        if vram_after[0] is not None and vram_after[1] is not None:
            creep = vram_after[1] - vram_after[0]
            BENCH["vram_creep_mib"] = creep
            check("Qwen3 VRAM creep call#1->call#2 < 300 MiB (flat VRAM)",
                  creep < 300, f"after1={vram_after[0]} after2={vram_after[1]} creep={creep} MiB")
        else:
            check("Qwen3 VRAM creep call#1->call#2 < 300 MiB (flat VRAM)",
                  True, "nvidia-smi unavailable; creep check skipped")

        # -- clean EOF shutdown --
        try:
            server.proc.stdin.close()
        except Exception:
            pass
        try:
            code = server.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            code = None
        BENCH["test_a_exit_code"] = code
        check("Test A fxckstudio exits cleanly on EOF (code 0)",
              code == 0, f"exit_code={code}")
    finally:
        if server.proc.poll() is None:
            kill_process_tree(server.proc.pid)
            try:
                server.proc.wait(timeout=10)
            except Exception:
                pass

    # -- post-exit leakage assertions --
    snap = wait_processes_zero(timeout_s=10.0)
    BENCH["test_a_orphans"] = {k: len(v) for k, v in snap.items()}
    check("Test A 0 orphan chrome.exe (fxck-cdp/fp-mcp-cdp)",
          snap["chrome"] == [], f"pids={snap['chrome']}")
    check("Test A 0 orphan qwen3_tts.py daemons",
          snap["qwen"] == [], f"pids={snap['qwen']}")
    check("Test A 0 orphan fxckstudio.exe processes (beyond baseline user sessions)",
          fxck_new_pids(snap) == [],
          f"new_pids={fxck_new_pids(snap)} all={snap['fxckstudio']} baseline={sorted(BASELINE_FXCK_PIDS)}")

    final_temp = temp_profile_dirs()
    new_dirs = final_temp - baseline_temp
    BENCH["test_a_temp_new"] = sorted(new_dirs)
    check("Test A 0 new temp profile dirs leaked in %TEMP%",
          not new_dirs,
          f"baseline={len(baseline_temp)} final={len(final_temp)} new={sorted(new_dirs)}")

    final_vram = gpu_vram_used_mib()
    BENCH["vram_baseline"] = baseline_vram
    BENCH["vram_final"] = final_vram
    if baseline_vram is not None and final_vram is not None:
        delta = final_vram - baseline_vram
        BENCH["vram_return_delta_mib"] = delta
        check("Test A GPU VRAM returned within <= 300 MiB of baseline",
              delta <= 300,
              f"baseline={baseline_vram} final={final_vram} delta={delta} MiB")
    else:
        check("Test A GPU VRAM returned within <= 300 MiB of baseline",
              True, "nvidia-smi unavailable; VRAM check skipped")


# ---------------------------------------------------------------------------
# Test B — hard-kill (proc.kill) Job Object crash safety
# ---------------------------------------------------------------------------

def test_b():
    before_temp = temp_profile_dirs()
    server = StdioServer("demo-short")
    print(f"[INFO] Test B server pid={server.proc.pid} port={server.port}", flush=True)
    killed_temp_new = set()
    try:
        server.rpc("initialize", {"protocolVersion": "2024-11-05",
                                  "capabilities": {},
                                  "clientInfo": {"name": "verify_leaks", "version": "1.0"}})
        result, wall_ms = server.tool("preview_seek", {"time_s": 0.5}, timeout=300)
        ok, payload = tool_payload(result)
        require("Test B preview_seek spawns headless Chrome",
                ok and not result.get("isError"), str(payload)[:200])
        print(f"BENCH Test B preview_seek wall_ms={wall_ms:.1f}", flush=True)
        killed_temp_new = temp_profile_dirs() - before_temp
        print(f"[INFO] Test B temp profiles created: {sorted(killed_temp_new)}", flush=True)
        # Hard kill: TerminateProcess — no Drop/shutdown code can run.
        server.proc.kill()
        code = server.proc.wait(timeout=15)
        print(f"[INFO] Test B fxckstudio hard-killed, exit code={code}", flush=True)
    finally:
        if server.proc.poll() is None:
            kill_process_tree(server.proc.pid)
            try:
                server.proc.wait(timeout=10)
            except Exception:
                pass

    time.sleep(3.0)
    snap = wait_processes_zero(timeout_s=10.0)
    BENCH["test_b_orphans"] = {k: len(v) for k, v in snap.items()}
    check("Test B 0 orphan headless Chrome after proc.kill() (Job Object)",
          snap["chrome"] == [], f"pids={snap['chrome']}")
    check("Test B 0 orphan qwen3_tts.py after proc.kill()",
          snap["qwen"] == [], f"pids={snap['qwen']}")
    check("Test B 0 orphan fxckstudio.exe after proc.kill() (beyond baseline user sessions)",
          fxck_new_pids(snap) == [],
          f"new_pids={fxck_new_pids(snap)} all={snap['fxckstudio']} baseline={sorted(BASELINE_FXCK_PIDS)}")

    # The hard-killed run never got its graceful shutdown(): remove
    # its leftover temp profile dir(s) explicitly, with retries.
    removed = []
    for name in sorted(killed_temp_new):
        path = TEMP / name
        if remove_tree_retries(path):
            removed.append(name)
    remaining = temp_profile_dirs() - before_temp
    BENCH["test_b_temp_removed"] = removed
    BENCH["test_b_temp_remaining"] = sorted(remaining)
    check("Test B hard-kill temp profile dir(s) cleaned up",
          not remaining,
          f"created={sorted(killed_temp_new)} removed={removed} remaining={sorted(remaining)}")


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main():
    t_start = time.time()
    print(f"VERIFY_LEAKS FxckStudio zero-leakage + speed — exe={EXE}", flush=True)
    if not EXE.is_file():
        print(f"VERIFY_LEAKS: ABORTED: release exe missing: {EXE}", flush=True)
        return 2

    baseline_snap = process_snapshot()
    BENCH["baseline_processes"] = {k: len(v) for k, v in baseline_snap.items()}
    # A pre-existing interactive fxckstudio session (e.g. the user's live MCP
    # studio on port 4173) is NOT a leak and must never be killed by this gate.
    # Leak assertions therefore measure NEW fxckstudio pids beyond baseline.
    BASELINE_FXCK_PIDS.update(baseline_snap["fxckstudio"])
    check("baseline 0 orphan chrome.exe (fxck-cdp/fp-mcp-cdp)",
          baseline_snap["chrome"] == [], f"pids={baseline_snap['chrome']}")
    check("baseline 0 orphan qwen3_tts.py processes",
          baseline_snap["qwen"] == [], f"pids={baseline_snap['qwen']}")
    check("baseline fxckstudio.exe inventory recorded (user sessions excluded from deltas)",
          True,
          f"baseline_pids={baseline_snap['fxckstudio']}")

    baseline_temp = temp_profile_dirs()
    BENCH["baseline_temp_dirs"] = len(baseline_temp)
    print(f"[INFO] baseline temp profile dirs: {len(baseline_temp)} {sorted(baseline_temp)}",
          flush=True)

    baseline_vram = gpu_vram_used_mib()
    BENCH["vram_baseline"] = baseline_vram
    print(f"[INFO] baseline GPU VRAM used: {baseline_vram} MiB", flush=True)

    test_a(baseline_vram, baseline_temp)
    test_b()

    elapsed = time.time() - t_start
    print("BENCH_SUMMARY " + json.dumps(BENCH, sort_keys=True), flush=True)
    if FAILURES:
        print(f"VERIFY_LEAKS: {len(FAILURES)} FAILURES out of {CHECKS} checks "
              f"in {elapsed:.1f}s", flush=True)
        for f in FAILURES:
            print(f"  FAIL {f}", flush=True)
        return 1
    print(f"VERIFY_LEAKS: ALL {CHECKS} CHECKS PASSED in {elapsed:.1f}s", flush=True)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except RuntimeError as exc:
        print(f"VERIFY_LEAKS: ABORTED: {exc!r}", flush=True)
        sys.exit(2)
    except Exception as exc:
        print(f"VERIFY_LEAKS: ABORTED: {exc!r}", flush=True)
        sys.exit(2)

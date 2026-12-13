# Build, verify, and package a portable FxckStudio v1.0 release bundle.
#
# Runs `cargo test` and `cargo build --release` (0 warnings required),
# then assembles dist\FxckStudio\ containing fxckstudio.exe, the
# styles\ tree (all 4 styles), the built-in starter SFX pack
# (assets\sfx\, all 6 WAVs), tools\tts\qwen3_tts.py (the Qwen3-TTS
# worker script; the GPU venv itself is NOT bundled - `backend: auto`
# falls back to Windows SAPI when .venv-tts is absent), SCOPE.md,
# MCP-DEMO-GUIDE.md, and start-fxckstudio.cmd.
# Packages dist\FxckStudio.zip (Compress-Archive), prints the exact
# folder and .zip sizes in MB, confirms the bundled exe answers
# `--version` cleanly, and finally runs a clean-room portable
# cold-boot smoke test: the bundle is copied to a fresh dir under
# .cache\ with NO projects\ yet, `preview --project demo-short
# --port 0` must auto-scaffold the starter project (no 404), and
# /, /project/, /api/projects and POST /mcp (21 tools) are asserted
# over HTTP, plus a clean SAPI fallback voice_generate.
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1

$ErrorActionPreference = 'Continue'
$RootDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $RootDir
# Automated gates/smoke must never pop the native desktop window.
$env:FXCK_HEADLESS = '1'

function Invoke-Cargo {
    param(
        [string[]]$CargoArgs,
        [string]$Step
    )
    Write-Host "=== $Step : cargo $($CargoArgs -join ' ') ==="
    $raw = & cargo @CargoArgs 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $text = ($raw -join "`n")
    Write-Host $text
    if ($code -ne 0) {
        throw "cargo $($CargoArgs -join ' ') failed with exit code $code"
    }
    if ($text -match '(?m)^warning') {
        throw "warnings detected during $Step (0 warnings required)"
    }
    if ($text -match 'generated \d+ warning') {
        throw "warnings detected during $Step (0 warnings required)"
    }
    return $text
}

Invoke-Cargo -CargoArgs @('test') -Step 'Run unit tests'
Invoke-Cargo -CargoArgs @('build', '--release') -Step 'Build release binary'
Write-Host 'WARNINGS: 0 (cargo test + cargo build --release)'

$ExeSrc = Join-Path $RootDir 'target\release\fxckstudio.exe'
if (-not (Test-Path $ExeSrc)) {
    throw "release exe not found: $ExeSrc"
}
$SfxSrc = Join-Path $RootDir 'assets\sfx'
if (-not (Test-Path $SfxSrc)) {
    throw "starter SFX pack not found: $SfxSrc (run scripts\generate_starter_sfx.py)"
}
$TtsScript = Join-Path $RootDir 'tools\tts\qwen3_tts.py'
if (-not (Test-Path $TtsScript)) {
    throw "Qwen3-TTS worker script not found: $TtsScript"
}

function Remove-WorkspacePath {
    param([string]$Path)
    if (Test-Path $Path) {
        $resolved = (Resolve-Path $Path).Path
        if (-not $resolved.StartsWith($RootDir)) {
            throw "refusing to delete outside workspace: $resolved"
        }
        Remove-Item -Recurse -Force $resolved
    }
}

$Dist = Join-Path $RootDir 'dist\FxckStudio'
Remove-WorkspacePath $Dist
# Stale pre-rebrand bundle names (inside dist\ of this workspace only).
Remove-WorkspacePath (Join-Path $RootDir 'dist\fp-mcp-lite')
Remove-WorkspacePath (Join-Path $RootDir 'dist\fp-mcp-lite.zip')
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

Copy-Item -Path $ExeSrc -Destination (Join-Path $Dist 'fxckstudio.exe') -Force
Copy-Item -Path (Join-Path $RootDir 'styles') -Destination (Join-Path $Dist 'styles') -Recurse -Force
Copy-Item -Path (Join-Path $RootDir 'skills') -Destination (Join-Path $Dist 'skills') -Recurse -Force
Copy-Item -Path (Join-Path $RootDir 'memory') -Destination (Join-Path $Dist 'memory') -Recurse -Force
Copy-Item -Path (Join-Path $RootDir 'assets\sfx') -Destination (Join-Path $Dist 'assets\sfx') -Recurse -Force
New-Item -ItemType Directory -Force -Path (Join-Path $Dist 'tools\tts') | Out-Null
Copy-Item -Path $TtsScript -Destination (Join-Path $Dist 'tools\tts\qwen3_tts.py') -Force
Copy-Item -Path (Join-Path $RootDir 'SCOPE.md') -Destination (Join-Path $Dist 'SCOPE.md') -Force
Copy-Item -Path (Join-Path $RootDir 'MCP-DEMO-GUIDE.md') -Destination (Join-Path $Dist 'MCP-DEMO-GUIDE.md') -Force

$cmdContent = @'
@echo off
cd /d "%~dp0"
fxckstudio.exe
'@
Set-Content -Path (Join-Path $Dist 'start-fxckstudio.cmd') -Value $cmdContent -Encoding Ascii

$vbsContent = @'
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
dir = fso.GetParentFolderName(WScript.ScriptFullName)
sh.CurrentDirectory = dir
sh.Run """" & dir & "\fxckstudio.exe""", 0, False
'@
Set-Content -Path (Join-Path $Dist 'Launch FxckStudio.vbs') -Value $vbsContent -Encoding Ascii

Write-Host '=== Portable bundle contents ==='
Get-ChildItem -Path $Dist -Recurse | ForEach-Object {
    $_.FullName.Substring($Dist.Length + 1)
}
$sfxCount = (Get-ChildItem -Path (Join-Path $Dist 'assets\sfx') -Filter '*.wav' -File).Count
if ($sfxCount -ne 6) {
    throw "portable bundle: expected 6 built-in SFX WAVs under assets\sfx\, got $sfxCount"
}
Write-Host "STARTER SFX PACK: 6 WAVs bundled under assets\sfx\"

Write-Host '=== Verifying bundled style packs ==='
$expectedStyles = @('kinetic-short', 'story-card', 'diorama-3d', 'docu-broll')
foreach ($styleId in $expectedStyles) {
    $kitPath = Join-Path $Dist "styles\$styleId\kit.json"
    if (-not (Test-Path $kitPath)) {
        throw "portable bundle: missing style pack kit.json for $styleId ($kitPath)"
    }
    $kitJson = Get-Content $kitPath -Raw | ConvertFrom-Json
    if ($kitJson.id -ne $styleId) {
        throw "portable bundle: style $styleId kit.json id mismatch (got $($kitJson.id))"
    }
}
$styleDirs = Get-ChildItem -Path (Join-Path $Dist 'styles') -Directory | Where-Object { Test-Path (Join-Path $_.FullName 'kit.json') }
$styleCount = $styleDirs.Count
if ($styleCount -ne 48) {
    throw "portable bundle: expected 48 style packs under styles\, got $styleCount"
}
$enginePath = Join-Path $Dist 'styles\_engine\runtime.js'
if (-not (Test-Path $enginePath)) {
    throw "portable bundle: missing shared style engine styles\_engine\runtime.js"
}
$skillsCount = (Get-ChildItem -Path (Join-Path $Dist 'skills') -Directory).Count
if ($skillsCount -lt 6) {
    throw "portable bundle: expected 6+ MCP skill packs under skills\, got $skillsCount"
}
if (-not (Test-Path (Join-Path $Dist 'memory\rules.json'))) {
    throw "portable bundle: missing memory\defaults (memory\rules.json)"
}
Write-Host "STYLE PACKS: 48 bundled under styles\ (30 faceless / 12 carousel / 6 ai-editor) + _engine, 6 skills, memory defaults"

$totalBytes = (Get-ChildItem -Path $Dist -Recurse -File | Measure-Object -Property Length -Sum).Sum
$totalMB = [math]::Round($totalBytes / 1MB, 2)
Write-Host "PORTABLE BUNDLE: $Dist"
Write-Host "TOTAL SIZE: $totalMB MB ($totalBytes bytes)"
Write-Host "FOLDER SIZE: $totalMB MB ($totalBytes bytes)"

Write-Host '=== Packaging portable zip ==='
$ZipPath = Join-Path $RootDir 'dist\FxckStudio.zip'
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path (Join-Path $Dist '*') -DestinationPath $ZipPath -Force
$zipBytes = (Get-Item -Path $ZipPath).Length
$zipMB = [math]::Round($zipBytes / 1MB, 2)
Write-Host "ZIP: $ZipPath"
Write-Host "ZIP SIZE: $zipMB MB ($zipBytes bytes)"

Write-Host '=== Verifying bundled exe ==='
$versionOut = & (Join-Path $Dist 'fxckstudio.exe') --version 2>&1 | ForEach-Object { "$_" }
$versionCode = $LASTEXITCODE
Write-Host "VERSION OUTPUT: $versionOut"
if ($versionCode -ne 0) {
    throw "bundled exe --version exited with code $versionCode"
}
$exeHash = (Get-FileHash (Join-Path $Dist 'fxckstudio.exe')).Hash
Write-Host "BUNDLED EXE SHA256: $exeHash"

Write-Host '=== Clean-Room Portable Cold-Boot Smoke Test ==='

function Read-SmokeText {
    param([string]$Path)
    if (-not (Test-Path $Path)) { return '' }
    try {
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $reader = New-Object System.IO.StreamReader($stream)
            try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
        } finally { $stream.Dispose() }
    } catch {
        return ''
    }
}

# Smoke dir stays inside the workspace (.cache\) per the folder-boundary rule.
$SmokeDir = Join-Path $RootDir (".cache\fxckstudio-portable-smoke-" + $PID)
$smokeProc = $null
try {
    Remove-WorkspacePath $SmokeDir
    New-Item -ItemType Directory -Force -Path $SmokeDir | Out-Null
    Copy-Item -Path (Join-Path $Dist '*') -Destination $SmokeDir -Recurse -Force

    if (Test-Path (Join-Path $SmokeDir 'projects')) {
        throw "clean-room smoke: projects\ already exists in temp copy (expected a fresh bundle with no projects\ yet): $SmokeDir"
    }
    if (Test-Path (Join-Path $SmokeDir '.venv-tts')) {
        throw "clean-room smoke: .venv-tts\ must NOT be bundled (portable fallback check): $SmokeDir"
    }
    Write-Host "CLEAN-ROOM: fresh temp copy with no projects\ yet: $SmokeDir"

    $smokeExe = Join-Path $SmokeDir 'fxckstudio.exe'
    $smokeOut = Join-Path $SmokeDir '.smoke-stdout.txt'
    $smokeErr = Join-Path $SmokeDir '.smoke-stderr.txt'
    $smokeProc = Start-Process -FilePath $smokeExe -ArgumentList @('preview', '--project', 'demo-short', '--port', '0', '--headless') -WorkingDirectory $SmokeDir -RedirectStandardOutput $smokeOut -RedirectStandardError $smokeErr -PassThru -NoNewWindow

    $base = $null
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        if ($smokeProc.HasExited) {
            throw "clean-room smoke: fxckstudio.exe preview exited early (code $($smokeProc.ExitCode)); stderr: $(Read-SmokeText $smokeErr)"
        }
        $errText = Read-SmokeText $smokeErr
        $urlMatch = [regex]::Match($errText, 'http://127\.0\.0\.1:(\d+)/')
        if ($urlMatch.Success) {
            $base = "http://127.0.0.1:$($urlMatch.Groups[1].Value)"
            break
        }
        Start-Sleep -Milliseconds 200
    }
    if (-not $base) {
        throw "clean-room smoke: server did not report a bound http://127.0.0.1:<port>/ URL within 30s; stderr tail: $(Read-SmokeText $smokeErr)"
    }
    Write-Host "CLEAN-ROOM: temp server bound at $base (pid $($smokeProc.Id), cwd $SmokeDir)"

    $rootResp = Invoke-WebRequest -Uri "$base/" -UseBasicParsing -TimeoutSec 15
    if ($rootResp.StatusCode -ne 200 -or $rootResp.Content -notmatch 'FxckStudio') {
        throw "clean-room smoke: GET / expected HTTP 200 containing 'FxckStudio', got $($rootResp.StatusCode)"
    }
    Write-Host 'CLEAN-ROOM PASS 1/5: GET / -> HTTP 200 containing FxckStudio'

    $projResp = Invoke-WebRequest -Uri "$base/project/index.html" -UseBasicParsing -TimeoutSec 15
    if ($projResp.StatusCode -ne 200) {
        throw "clean-room smoke: GET /project/index.html expected HTTP 200 (auto-scaffold), got $($projResp.StatusCode)"
    }
    if (-not (Test-Path (Join-Path $SmokeDir 'projects\demo-short\index.html'))) {
        throw "clean-room smoke: auto-scaffold did not create projects\demo-short\index.html under $SmokeDir"
    }
    if (-not (Test-Path (Join-Path $SmokeDir 'projects\demo-short\project.json'))) {
        throw "clean-room smoke: auto-scaffold did not create projects\demo-short\project.json under $SmokeDir"
    }
    Write-Host 'CLEAN-ROOM PASS 2/5: GET /project/index.html -> HTTP 200 (auto-scaffold created projects\demo-short, no 404)'

    $apiResp = Invoke-WebRequest -Uri "$base/api/projects" -UseBasicParsing -TimeoutSec 15
    if ($apiResp.StatusCode -ne 200 -or $apiResp.Content -notmatch 'demo-short') {
        throw "clean-room smoke: GET /api/projects expected HTTP 200 listing demo-short, got $($apiResp.StatusCode): $($apiResp.Content)"
    }
    Write-Host 'CLEAN-ROOM PASS 3/5: GET /api/projects -> HTTP 200 with demo-short listed'

    $stylesResp = Invoke-WebRequest -Uri "$base/api/styles" -UseBasicParsing -TimeoutSec 15
    if ($stylesResp.StatusCode -ne 200) {
        throw "clean-room smoke: GET /api/styles expected HTTP 200, got $($stylesResp.StatusCode)"
    }
    $stylesJson = $stylesResp.Content | ConvertFrom-Json
    $styleIds = @($stylesJson.styles | ForEach-Object { $_.id })
    foreach ($expectedStyle in @('kinetic-short', 'story-card', 'diorama-3d', 'docu-broll', 'carousel-clean-swipe', 'editor-clean-subs')) {
        if ($styleIds -notcontains $expectedStyle) {
            throw "clean-room smoke: GET /api/styles expected flagship+carousel+editor styles including $expectedStyle, got $($styleIds -join ',')"
        }
    }
    if ($styleIds.Count -ne 48) {
        throw "clean-room smoke: GET /api/styles expected exactly 48 styles, got $($styleIds.Count): $($styleIds -join ',')"
    }
    Write-Host "CLEAN-ROOM STYLES: GET /api/styles -> HTTP 200 with 48 styles"

    $initBody = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"fxckstudio-portable-smoke","version":"1.0"}}}'
    $initResp = Invoke-WebRequest -Uri "$base/mcp" -Method Post -ContentType 'application/json' -Body $initBody -UseBasicParsing -TimeoutSec 15
    if ($initResp.StatusCode -ne 200 -or $initResp.Content -notmatch '"fxckstudio"') {
        throw "clean-room smoke: POST /mcp initialize expected HTTP 200 with serverInfo fxckstudio, got $($initResp.StatusCode): $($initResp.Content)"
    }
    $toolsBody = '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
    $toolsResp = Invoke-WebRequest -Uri "$base/mcp" -Method Post -ContentType 'application/json' -Body $toolsBody -UseBasicParsing -TimeoutSec 15
    if ($toolsResp.StatusCode -ne 200) {
        throw "clean-room smoke: POST /mcp tools/list expected HTTP 200, got $($toolsResp.StatusCode)"
    }
    $toolsJson = $toolsResp.Content | ConvertFrom-Json
    $toolNames = @($toolsJson.result.tools | ForEach-Object { $_.name })
    if ($toolNames.Count -ne 28) {
        throw "clean-room smoke: POST /mcp tools/list expected 28 tools over HTTP, got $($toolNames.Count): $($toolNames -join ',')"
    }
    Write-Host "CLEAN-ROOM PASS 4/5: POST /mcp initialize + tools/list -> HTTP 200 with 28 tools ($($toolNames -join ', '))"

    # Portable fallback: no .venv-tts in the bundle, so backend "auto"
    # must transparently resolve to Windows SAPI.
    $voiceBody = '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"voice_generate","arguments":{"text":"FxckStudio portable smoke test.","backend":"auto"}}}'
    $voiceResp = Invoke-WebRequest -Uri "$base/mcp" -Method Post -ContentType 'application/json' -Body $voiceBody -UseBasicParsing -TimeoutSec 180
    if ($voiceResp.StatusCode -ne 200 -or $voiceResp.Content -notmatch 'windows-sapi') {
        throw "clean-room smoke: voice_generate backend auto expected clean SAPI fallback (windows-sapi) without .venv-tts, got $($voiceResp.StatusCode): $($voiceResp.Content)"
    }
    Write-Host 'CLEAN-ROOM PASS 5/5: POST /mcp voice_generate backend=auto -> windows-sapi fallback (no .venv-tts bundled)'
} finally {
    if ($null -ne $smokeProc -and -not $smokeProc.HasExited) {
        try { $smokeProc.Kill() } catch { }
        try { $smokeProc.WaitForExit(5000) | Out-Null } catch { }
    }
    try { Remove-WorkspacePath $SmokeDir } catch { }
    Write-Host "CLEAN-ROOM: temp server stopped, temp directory deleted: $SmokeDir"
}

Write-Host "BUILD_RELEASE: OK ($totalMB MB folder, $zipMB MB zip dist\FxckStudio.zip, 48 styles + _engine + 6 skills + memory bundled, dist\FxckStudio\fxckstudio.exe --version clean, clean-room portable cold-boot smoke test passed (5/5), 0 warnings)"

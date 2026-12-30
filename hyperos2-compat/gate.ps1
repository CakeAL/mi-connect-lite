# MiConnectLite gate: main workspace + GPUI shell.
#
# Usage: powershell -ExecutionPolicy Bypass -File gate.ps1
#
# Runs every check from AGENTS.md section 5, plus the GPUI shell
# (its own workspace, with its own fmt/clippy/test).
$ErrorActionPreference = "Continue"
$fail = 0

function Step($name, $script) {
    Write-Host ("==> " + $name) -ForegroundColor Cyan
    & $script
    if ($LASTEXITCODE -ne 0) {
        Write-Host ("    FAIL: " + $name) -ForegroundColor Red
        $script:fail++
    } else {
        Write-Host ("    ok") -ForegroundColor Green
    }
}

# --- Main workspace ---
Set-Location $PSScriptRoot  # gate.ps1 lives at the repo root

Step "main: cargo fmt --all --check" { cargo fmt --all --check }
Step "main: cargo clippy -D warnings" {
    cargo clippy --locked --workspace --all-targets -- -D warnings
}
Step "main: cargo test" { cargo test --locked --workspace }

# --- GPUI shell (own workspace, artifacts in C:\mcl-windows-target) ---
$shell = Join-Path $PSScriptRoot "apps\desktop-gpui"
$env:CARGO_TARGET_DIR = "C:\mcl-windows-target"
Set-Location $shell

Step "shell: cargo fmt --all --check" { cargo fmt --all --check }
Step "shell: cargo clippy -D warnings" {
    cargo clippy --locked --workspace --all-targets --features headless-tests -- -D warnings
}
Step "shell: cargo test (headless)" { cargo test --locked --features headless-tests }

Set-Location $PSScriptRoot
if ($fail -gt 0) {
    Write-Host ("GATE FAILED: {0} check(s)" -f $fail) -ForegroundColor Red
    exit 1
}
Write-Host "ALL GATES PASSED" -ForegroundColor Green
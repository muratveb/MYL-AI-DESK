param(
    [string]$Profile = ""
)

$ErrorActionPreference = "Stop"
$exe = "$env:LOCALAPPDATA\myl-ai-desk-target\release\myl-ai-desk.exe"

if (-not (Test-Path $exe)) {
    Write-Host "Release executable not found, building MYL AI DESK..." -ForegroundColor Cyan
    $cargoBin = "$env:USERPROFILE\.cargo\bin"
    $mingwBin = "$env:LOCALAPPDATA\myl-ai-desk-toolchain\mingw\bin"
    $env:PATH = "$mingwBin;$cargoBin;$env:PATH"
    $env:CC = "gcc"
    $env:AR = "ar"
    $root = Split-Path -Parent $PSScriptRoot
    Push-Location $root
    try {
        npm --prefix ui run build
        if ($LASTEXITCODE -ne 0) { throw "UI build failed" }
        cargo build --release --manifest-path src-tauri/Cargo.toml
        if ($LASTEXITCODE -ne 0) { throw "Rust release build failed" }
    } finally {
        Pop-Location
    }
}

$argsList = @()
if ($Profile -ne "") {
    $dataDir = Join-Path $env:TEMP "myl-ai-desk-$Profile"
    Write-Host "Starting MYL AI DESK with profile '$Profile' ($dataDir)..." -ForegroundColor Green
    $argsList = @("--data-dir", $dataDir)
} else {
    Write-Host "Starting MYL AI DESK..." -ForegroundColor Green
}

Start-Process -FilePath $exe -ArgumentList $argsList

param(
    [string]$Profile = "",
    [switch]$WithServer
)

$ErrorActionPreference = "Stop"
$exe = "$env:LOCALAPPDATA\myl-ai-desk-target\release\myl-ai-desk.exe"
$srv = "$env:LOCALAPPDATA\myl-ai-desk-target\release\myl-desk-server.exe"
$root = Split-Path -Parent $PSScriptRoot

if ($WithServer -and (Test-Path $srv)) {
    $running = Get-Process -Name "myl-desk-server" -ErrorAction SilentlyContinue
    if (-not $running) {
        Write-Host "Starting local MYL AI DESK Server & Admin Panel at http://127.0.0.1:8787 ..." -ForegroundColor Cyan
        Start-Process -FilePath $srv -WorkingDirectory $root
        Start-Sleep -Seconds 1
    }
}

if (-not (Test-Path $exe)) {
    Write-Host "Release executable not found, building MYL AI DESK..." -ForegroundColor Cyan
    $cargoBin = "$env:USERPROFILE\.cargo\bin"
    $mingwBin = "$env:LOCALAPPDATA\myl-ai-desk-toolchain\mingw\bin"
    $env:PATH = "$mingwBin;$cargoBin;$env:PATH"
    $env:CC = "gcc"
    $env:AR = "ar"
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

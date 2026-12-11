# Build the Windows release: target\release\COMBoardDiff.exe (Rust + Tauri 2 + Svelte 5)
# and the release bundle (release\COMBoardDiff\ and release\COMBoardDiff.zip).
$ErrorActionPreference = "Stop"
Set-Location -Path $PSScriptRoot

foreach ($tool in @("cargo", "node", "npm")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "$tool was not found on PATH. Install the Rust stable toolchain (rustup) and Node.js LTS."
    }
}

if (-not (Test-Path "ui\node_modules")) {
    Write-Host "Installing UI dependencies (npm ci)..."
    npm --prefix ui ci
    if ($LASTEXITCODE -ne 0) { throw "npm ci failed (exit code $LASTEXITCODE)" }
}

$tauri = "ui\node_modules\.bin\tauri.cmd"
if (-not (Test-Path $tauri)) {
    throw "Tauri CLI not found at $tauri. Delete ui\node_modules and re-run."
}

Write-Host "Building target\release\COMBoardDiff.exe..."
& $tauri build
if ($LASTEXITCODE -ne 0) { throw "tauri build failed (exit code $LASTEXITCODE)" }

$exe = Get-Item "target\release\COMBoardDiff.exe"
$sizeMb = [math]::Round($exe.Length / 1MB, 2)
Write-Host "Build complete: $($exe.FullName) ($sizeMb MB)"

$releaseDir = "release\COMBoardDiff"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
Copy-Item -Path $exe.FullName -Destination "$releaseDir\COMBoardDiff.exe" -Force
Copy-Item -Path "docs\scripting-guide.html" -Destination "$releaseDir\Scripting Guide.html" -Force
if (-not (Test-Path "$releaseDir\HOW_TO_USE.txt")) { throw "$releaseDir\HOW_TO_USE.txt is missing" }
Compress-Archive -Path $releaseDir -DestinationPath "release\COMBoardDiff.zip" -Force

$zip = Get-Item "release\COMBoardDiff.zip"
$zipMb = [math]::Round($zip.Length / 1MB, 2)
Write-Host "Release bundle ready: $releaseDir and $($zip.FullName) ($zipMb MB)"

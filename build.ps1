# Build the Windows release: target\release\COMBoardDiff.exe (Rust + Tauri 2 + Svelte 5)
# and the release bundle (release\COMBoardDiff\ and release\COMBoardDiff.zip).
$ErrorActionPreference = "Stop"
Set-Location -Path $PSScriptRoot

foreach ($tool in @("cargo", "node", "npm")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "$tool was not found on PATH. Install the Rust stable toolchain (rustup) and Node.js LTS."
    }
}

# Always install exactly what ui/package-lock.json pins, so a hand-edited node_modules
# never ships.
Write-Host "Installing UI dependencies (npm ci)..."
npm --prefix ui ci
if ($LASTEXITCODE -ne 0) { throw "npm ci failed (exit code $LASTEXITCODE)" }

$tauri = "ui\node_modules\.bin\tauri.cmd"
if (-not (Test-Path $tauri)) {
    throw "Tauri CLI not found at $tauri. Delete ui\node_modules and re-run."
}

# Panic locations embed absolute source paths of dependency crates; remap the cargo
# and rustup homes so the shipped exe does not carry the builder's user profile path.
# Set only for this process: a changed RUSTFLAGS forces a full rebuild.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
$env:RUSTFLAGS = "--remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$rustupHome=rustup"

Write-Host "Building target\release\COMBoardDiff.exe..."
# --locked: fail instead of silently re-resolving if Cargo.lock is out of date.
& $tauri build -- --locked
if ($LASTEXITCODE -ne 0) { throw "tauri build failed (exit code $LASTEXITCODE)" }

$exe = Get-Item "target\release\COMBoardDiff.exe"
$sizeMb = [math]::Round($exe.Length / 1MB, 2)
Write-Host "Build complete: $($exe.FullName) ($sizeMb MB)"

$releaseDir = "release\COMBoardDiff"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
Copy-Item -Path $exe.FullName -Destination "$releaseDir\COMBoardDiff.exe" -Force
Copy-Item -Path "docs\scripting-guide.html" -Destination "$releaseDir\Scripting Guide.html" -Force
if (-not (Test-Path "$releaseDir\HOW_TO_USE.txt")) { throw "$releaseDir\HOW_TO_USE.txt is missing" }
# Zip an explicit file list (staged in a clean folder) so a stray file a tester left in
# release\COMBoardDiff never ships.
$stage = Join-Path ([System.IO.Path]::GetTempPath()) ("COMBoardDiff-zip-" + [guid]::NewGuid())
$stageDir = Join-Path $stage "COMBoardDiff"
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
try {
    foreach ($f in @("COMBoardDiff.exe", "HOW_TO_USE.txt", "Scripting Guide.html")) {
        Copy-Item -LiteralPath (Join-Path $releaseDir $f) -Destination $stageDir -Force
    }
    Compress-Archive -Path $stageDir -DestinationPath "release\COMBoardDiff.zip" -Force
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}

$zip = Get-Item "release\COMBoardDiff.zip"
$zipMb = [math]::Round($zip.Length / 1MB, 2)
Write-Host "Release bundle ready: $releaseDir and $($zip.FullName) ($zipMb MB)"

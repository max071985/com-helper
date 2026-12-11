# Build a standalone single-file Windows executable (dist\COMBoardDiff.exe)
$ErrorActionPreference = "Stop"

python -m PyInstaller --version *> $null
if ($LASTEXITCODE -ne 0) {
    Write-Error "PyInstaller is not installed. Run: python -m pip install pyinstaller"
    exit 1
}

if (-not (Test-Path "assets\app.ico")) {
    Write-Host "Generating assets\app.ico..."
    python scripts\make_icon.py
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "Building dist\COMBoardDiff.exe..."
python -m PyInstaller `
    --noconfirm `
    --clean `
    --onefile `
    --windowed `
    --name COMBoardDiff `
    --icon assets\app.ico `
    --add-data "assets\app.ico;assets" `
    --add-data "docs\scripting-guide.html;docs" `
    --collect-data certifi `
    --hidden-import serial.tools.list_ports_windows `
    --hidden-import serial.win32 `
    app.py

if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$exe = Get-Item "dist\COMBoardDiff.exe"
$sizeMb = [math]::Round($exe.Length / 1MB, 2)
Write-Host "Build complete: $($exe.FullName) ($sizeMb MB)"

$releaseDir = "release\COMBoardDiff"
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
Copy-Item -Path $exe.FullName -Destination "$releaseDir\COMBoardDiff.exe" -Force
Copy-Item -Path "docs\scripting-guide.html" -Destination "$releaseDir\Scripting Guide.html" -Force
Compress-Archive -Path $releaseDir -DestinationPath "release\COMBoardDiff.zip" -Force

$zip = Get-Item "release\COMBoardDiff.zip"
$zipMb = [math]::Round($zip.Length / 1MB, 2)
Write-Host "Release bundle ready: $releaseDir and $($zip.FullName) ($zipMb MB)"

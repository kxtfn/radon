# Builds radon.exe (release) and the installer: target\installer\Radon-Setup-<version>.exe
# Needs Inno Setup 6 (winget install JRSoftware.InnoSetup).
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }

Push-Location $root
try {
    cargo build --release -p radon-app
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
} finally { Pop-Location }

$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
$exe = Join-Path $target 'release\radon.exe'
$ico = Get-ChildItem (Join-Path $target 'release\build') -Recurse -Filter radon.ico |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1

$iscc = @(
    (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source,
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 not found: winget install JRSoftware.InnoSetup' }

$defs = @("/DAppVersion=$version", "/DExeFile=$exe", "/O$(Join-Path $target 'installer')")
if ($ico) { $defs += "/DIconFile=$($ico.FullName)" }
& $iscc @defs (Join-Path $PSScriptRoot 'radon.iss')
if ($LASTEXITCODE -ne 0) { throw 'ISCC failed' }

# Build the Windows installer: dist\windows\Glasses-Setup-<version>.exe
#   $env:WIN_SIGN_CMD   optional signtool command line with $f as the file placeholder (no certificate yet: unsigned)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")
cargo build --release -p glasses-compositor -p glassesd -p glassesctl -p glasses-sim
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches.Groups[1].Value
python packaging\windows\make-ico.py packaging\windows\glasses.ico
$iscc = @("$env:ProgramFiles (x86)\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found (choco install innosetup)" }
$args = @("/DVersion=$version", "/DSrc=..\..\target\release")
if ($env:WIN_SIGN_CMD) { $args += @("/DSign=1", "/Ssigntool=$env:WIN_SIGN_CMD") }
& $iscc @args packaging\windows\glasses.iss
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
Get-ChildItem dist\windows

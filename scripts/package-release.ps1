param(
    [switch]$Install
)

$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

Write-Host "=== Compilando ZLive v0.1.0 (Release) ==="
cargo build --release --bin zlive
if ($LASTEXITCODE -ne 0) {
    throw "cargo build --release falló con código $LASTEXITCODE"
}

$StageDir = Join-Path $RepoRoot 'dist\ZLive-v0.1.0-win64'
$ZipPath = Join-Path $RepoRoot 'dist\ZLive-v0.1.0-win64-portable.zip'

if (Test-Path $StageDir) {
    Remove-Item $StageDir -Recurse -Force
}
if (Test-Path $ZipPath) {
    Remove-Item $ZipPath -Force
}

New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
Copy-Item -Path (Join-Path $RepoRoot 'target\release\zlive.exe') -Destination (Join-Path $StageDir 'zlive.exe') -Force
Copy-Item -Path (Join-Path $RepoRoot 'README.md') -Destination (Join-Path $StageDir 'README.md') -Force
Copy-Item -Path (Join-Path $RepoRoot 'scripts\install-local.ps1') -Destination (Join-Path $StageDir 'install-local.ps1') -Force

Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipPath -Force

$exeSize = [Math]::Round((Get-Item (Join-Path $StageDir 'zlive.exe')).Length / 1MB, 2)
$zipSize = [Math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
Write-Host "Binario Release: $StageDir\zlive.exe ($exeSize MB)"
Write-Host "Paquete Portable: $ZipPath ($zipSize MB)"

if ($Install) {
    & (Join-Path $RepoRoot 'scripts\install-local.ps1')
}

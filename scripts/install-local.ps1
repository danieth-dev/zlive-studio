param(
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'

$InstallDir = Join-Path $env:LOCALAPPDATA 'ZLive'
$InstallExe = Join-Path $InstallDir 'zlive.exe'
$StartMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$ShortcutPath = Join-Path $StartMenuDir 'ZLive Studio.lnk'

if ($Uninstall) {
    if (Test-Path $ShortcutPath) {
        Remove-Item $ShortcutPath -Force
        Write-Host "Acceso directo eliminado: $ShortcutPath"
    }
    if (Test-Path $InstallDir) {
        Remove-Item $InstallDir -Recurse -Force
        Write-Host "Carpeta de instalación eliminada: $InstallDir"
    }
    Write-Host "ZLive Studio desinstalado correctamente."
    exit 0
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Candidates = @(
    (Join-Path $PSScriptRoot 'zlive.exe'),
    (Join-Path $RepoRoot 'dist\ZLive-v0.1.0-win64\zlive.exe'),
    (Join-Path $RepoRoot 'target\release\zlive.exe')
)

$SourceExe = $null
foreach ($c in $Candidates) {
    if (Test-Path $c) {
        $SourceExe = $c
        break
    }
}

if (-not $SourceExe) {
    throw "No se encontró zlive.exe. Ejecuta primero scripts\package-release.ps1 o cargo build --release."
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Path $SourceExe -Destination $InstallExe -Force

$WshShell = New-Object -ComObject WScript.Shell
$Shortcut = $WshShell.CreateShortcut($ShortcutPath)
$Shortcut.TargetPath = $InstallExe
$Shortcut.WorkingDirectory = $InstallDir
$Shortcut.IconLocation = "$InstallExe,0"
$Shortcut.Description = 'ZLive Studio - Dual-Canvas Broadcast & Recording Suite'
$Shortcut.Save()

Write-Host "ZLive Studio instalado en: $InstallExe"
Write-Host "Acceso directo creado en: $ShortcutPath"

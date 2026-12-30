param(
    [switch]$SkipBuild,
    [switch]$AddToStartup
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

if (-not $SkipBuild) {
    Push-Location $root
    try {
        cargo build --release
        if ($LASTEXITCODE) { throw "cargo build --release failed with exit code $LASTEXITCODE." }
    } finally {
        Pop-Location
    }
}

$srcExe = Join-Path $root 'target\release\flowlocal.exe'
if (-not (Test-Path $srcExe)) {
    throw "Release binary not found at $srcExe. Run without -SkipBuild first."
}

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\FlowLocal'
$destExe = Join-Path $installDir 'flowlocal.exe'

# Stop any running FlowLocal instance cleanly before replacing the binary
Get-Process -Name flowlocal -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

New-Item -ItemType Directory -Force -Path $installDir | Out-Null
Copy-Item $srcExe $destExe -Force

$wsh = New-Object -ComObject WScript.Shell

function New-Shortcut([string]$lnkPath, [string]$target, [string]$argsStr, [string]$desc) {
    $dir = Split-Path -Parent $lnkPath
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    $sc = $wsh.CreateShortcut($lnkPath)
    $sc.TargetPath = $target
    $sc.Arguments = $argsStr
    $sc.WorkingDirectory = Split-Path -Parent $target
    $sc.IconLocation = "$target,0"
    $sc.Description = $desc
    $sc.Save()
}

$desktopLnk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'FlowLocal.lnk'
$startMenuLnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'FlowLocal.lnk'

New-Shortcut $desktopLnk $destExe '' 'FlowLocal — Local CPU dictation & neural speech cleanup'
New-Shortcut $startMenuLnk $destExe '' 'FlowLocal — Local CPU dictation & neural speech cleanup'

if ($AddToStartup) {
    $startupLnk = Join-Path ([Environment]::GetFolderPath('Startup')) 'FlowLocal.lnk'
    New-Shortcut $startupLnk $destExe '' 'Start FlowLocal automatically at sign-in'
    Write-Host "Startup shortcut : $startupLnk"
}

Write-Host "Installed binary : $destExe"
Write-Host "Desktop shortcut : $desktopLnk"
Write-Host "Start Menu app   : $startMenuLnk"

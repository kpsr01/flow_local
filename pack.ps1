param(
    [string]$Version = '2.1.0',
    [switch]$PortableOnly,
    [string]$ReleaseDownloadUrl = 'https://github.com/kpsr01/flow_local/releases/download/v{0}/FlowLocal-{0}-win-x64-setup.exe'
)

$ErrorActionPreference = 'Stop'
$parsedVersion = $null
if (-not [Version]::TryParse($Version, [ref]$parsedVersion)) {
    throw "'$Version' is not a valid release version."
}

$root = $PSScriptRoot
$publish = Join-Path $root 'artifacts\publish\win-x64'
$installer = Join-Path $root 'installer\FlowLocal.iss'
$isccCommand = Get-Command ISCC.exe -ErrorAction SilentlyContinue
$iscc = if ($isccCommand) { $isccCommand.Source } else { $null }
if (-not $iscc) {
    $iscc = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
}
if (-not $iscc -or -not (Test-Path $iscc)) {
    $perUser = Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'
    if (Test-Path $perUser) { $iscc = $perUser }
}
if (-not $PortableOnly -and (-not $iscc -or -not (Test-Path $iscc))) {
    throw 'Inno Setup 6 is required to build the installer (ISCC.exe was not found). Use -PortableOnly for the portable artifact.'
}

Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE) { throw "cargo build --release failed with exit code $LASTEXITCODE." }
} finally {
    Pop-Location
}

Remove-Item $publish -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $publish | Out-Null

$releaseDir = Join-Path $root 'target\release'
Copy-Item (Join-Path $releaseDir 'flowlocal.exe') $publish -Force
Get-ChildItem $releaseDir -Filter '*.dll' | ForEach-Object {
    Copy-Item $_.FullName $publish -Force
}

if ($PortableOnly) {
    Write-Host "Portable artifact published to $publish; installer build skipped."
    return
}

& $iscc "/DAppVersion=$Version" $installer
if ($LASTEXITCODE) { throw "ISCC failed with exit code $LASTEXITCODE." }
$setup = Join-Path $root "artifacts\installer\FlowLocal-$Version-win-x64-setup.exe"
$sha256 = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLowerInvariant()
$manifest = @{ version = $Version; url = ($ReleaseDownloadUrl -f $Version); sha256 = $sha256 } | ConvertTo-Json
[System.IO.File]::WriteAllText((Join-Path $root 'artifacts\installer\latest.json'), $manifest)
Write-Host "Update manifest: artifacts\installer\latest.json (sha256 $sha256)"

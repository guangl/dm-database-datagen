#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$BinaryPath,
    [Alias('Target')]
    [ValidateSet('x64', 'x86', 'arm64', 'x86_64-pc-windows-msvc', 'i686-pc-windows-msvc', 'aarch64-pc-windows-msvc')]
    [string]$Architecture
)

$ErrorActionPreference = 'Stop'
$binary = (Get-Item -LiteralPath $BinaryPath).FullName
$installer = Join-Path $PSScriptRoot '..\..\docs\install.ps1'
$native = [Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITECTURE', 'Machine')
$nativeArch = @{ AMD64 = 'x64'; x86 = 'x86'; ARM64 = 'arm64' }["$native"]
if (-not $Architecture) { $Architecture = $nativeArch }
$targets = @{ x64 = 'x86_64-pc-windows-msvc'; x86 = 'i686-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }
foreach ($arch in $targets.Keys) {
    if ($Architecture -eq $targets[$arch]) { $Architecture = $arch; break }
}
$assetName = 'datagen-' + $targets[$Architecture] + '.exe'
$expectedHash = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
$reportedVersion = & $binary --version
if ($LASTEXITCODE -ne 0 -or $reportedVersion -notmatch '^datagen (.+)$') { throw 'Expected a working datagen binary' }
$tag = 'v' + $Matches[1]

$stage = Join-Path ([IO.Path]::GetTempPath()) ('datagen-ps-test-' + [Guid]::NewGuid().ToString('N'))
$release = Join-Path $stage 'release assets'
$binDir = Join-Path $stage 'installed tools'
$installed = Join-Path $binDir 'datagen.exe'
$releaseAsset = Join-Path $release $assetName
$otherArch = if ($Architecture -eq 'arm64') { 'x64' } else { 'arm64' }
$otherAsset = 'datagen-' + $targets[$otherArch] + '.exe'
$mislabeled = Join-Path $release $otherAsset
$manifest = Join-Path $release 'SHA256SUMS'
$baseUrl = 'https://github.com/guangl/dm-database-datagen/releases'
$requests = New-Object 'System.Collections.Generic.List[string]'

# Only the two URLs for the selected release can return a local fixture.
function Invoke-WebRequest {
    param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing, [int]$TimeoutSec)
    if ($Uri -ceq "$releaseUrl/$assetName") { $inputFile = $releaseAsset }
    elseif ($Uri -ceq "$releaseUrl/SHA256SUMS") { $inputFile = $manifest }
    else { throw "Unexpected HTTP request: $Uri" }
    $requests.Add($Uri)
    [IO.File]::Copy($inputFile, $OutFile)
}

function Assert-Installed {
    if ((Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash -ne $expectedHash) {
        throw 'The installed binary differs from the release fixture'
    }
    if ((& $installed --version) -cne $reportedVersion -or $LASTEXITCODE -ne 0) {
        throw 'The installed executable failed its version probe'
    }
    if (@(Get-ChildItem -LiteralPath $binDir -Force).Count -ne 1) { throw 'Unexpected staging files remain' }
}

try {
    [void][IO.Directory]::CreateDirectory($release)
    Copy-Item -LiteralPath $binary -Destination $releaseAsset
    [IO.File]::WriteAllText($manifest, "$expectedHash  $assetName`n" + ('0' * 64) + "  datagen-x86_64-unknown-linux-gnu`n")

    $releaseUrl = "$baseUrl/latest/download"
    $select = @{}
    if ($Architecture -ne $nativeArch) { $select.Architecture = $Architecture }
    & $installer @select -BinDir $binDir
    Assert-Installed
    if ($requests.Count -ne 2) { throw 'Expected the latest release checksum and binary downloads' }

    [IO.File]::WriteAllText($installed, 'previous installation')
    $releaseUrl = "$baseUrl/download/$tag"
    & $installer -Architecture $Architecture -Version $tag -BinDir $binDir
    Assert-Installed
    if ($requests.Count -ne 4) { throw 'Expected the pinned release checksum and binary downloads' }

    $releaseUrl = 'offline'
    (Get-Item -LiteralPath $releaseAsset).IsReadOnly = $true
    & $installer -Architecture $Architecture -ReleaseDir $release -Version $tag -BinDir $binDir
    Assert-Installed
    try {
        & $installer -Architecture $Architecture -ReleaseDir $release -Version 'v0.0.0-wrong-fixture' -BinDir $binDir
        throw 'The installer accepted the wrong release version'
    } catch {
        if ($_.Exception.Message -notlike 'Expected v0.0.0-wrong-fixture,*') { throw }
    }
    Assert-Installed
    (Get-Item -LiteralPath $releaseAsset).IsReadOnly = $false
    Copy-Item -LiteralPath $releaseAsset -Destination $mislabeled
    [IO.File]::AppendAllText($manifest, "$expectedHash *$otherAsset`n")
    try {
        & $installer -Architecture $otherArch -ReleaseDir $release -BinDir $binDir
        throw 'The installer accepted a binary built for a different architecture'
    } catch {
        if ($_.Exception.Message -notlike "Expected a Windows $otherArch executable*") { throw }
    }
    Assert-Installed
    [IO.File]::AppendAllText($releaseAsset, 'corrupt download')
    try {
        & $installer -Architecture $Architecture -ReleaseDir $release -BinDir $binDir
        throw 'The installer accepted a corrupt download'
    } catch {
        if ($_.Exception.Message -notlike 'Checksum verification failed*') { throw }
    }
    Assert-Installed
    if ($requests.Count -ne 4) { throw 'Offline installation attempted a download' }
    Write-Output "Verified the $Architecture installer with PowerShell $($PSVersionTable.PSVersion)"
} finally {
    foreach ($file in @($installed, $releaseAsset, $mislabeled, $manifest)) {
        if ([IO.File]::Exists($file)) { Remove-Item -LiteralPath $file -Force }
    }
    foreach ($dir in @($binDir, $release, $stage)) {
        if ([IO.Directory]::Exists($dir)) { [IO.Directory]::Delete($dir) }
    }
}

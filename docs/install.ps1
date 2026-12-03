#requires -Version 5.1
<#
.SYNOPSIS
Installs the Windows datagen release for the current user.
.PARAMETER Version
Optional release tag, for example v0.1.0. The default is the latest release.
.PARAMETER BinDir
Installation directory. Defaults to %LOCALAPPDATA%\Programs\datagen\bin.
.PARAMETER ReleaseDir
Directory with SHA256SUMS and the selected Windows asset for an offline install.
.PARAMETER Architecture
Select x64, x86 or arm64, for example to match the architecture of an ODBC driver.
The default is the native Windows OS architecture.
#>
[CmdletBinding()]
param(
    [ValidatePattern('^v[0-9][a-zA-Z0-9.+-]*$')]
    [string]$Version,
    [ValidateNotNullOrEmpty()]
    [string]$BinDir,
    [ValidateNotNullOrEmpty()]
    [string]$ReleaseDir,
    [ValidateSet('x64', 'x86', 'arm64')]
    [string]$Architecture
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ([Environment]::OSVersion.Platform -ne 'Win32NT') { throw 'This installer requires Windows.' }
if (-not $Architecture) {
    $native = [Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITECTURE', 'Machine')
    if (-not $native) { $native = $env:PROCESSOR_ARCHITEW6432 }
    if (-not $native) { $native = $env:PROCESSOR_ARCHITECTURE }
    $Architecture = switch ($native) {
        'AMD64' { 'x64' }
        'x86'   { 'x86' }
        'ARM64' { 'arm64' }
        default { throw "Unsupported Windows architecture: $native" }
    }
}
$target = @{ x64 = 'x86_64'; x86 = 'i686'; arm64 = 'aarch64' }[$Architecture]
$expectedMachine = @{ x64 = 0x8664; x86 = 0x14c; arm64 = 0xaa64 }[$Architecture]
$asset = "datagen-$target-pc-windows-msvc.exe"
if (-not $BinDir) { $BinDir = Join-Path $env:LOCALAPPDATA 'Programs\datagen\bin' }
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BinDir)
$installed = Join-Path $destination 'datagen.exe'
if ([IO.Directory]::Exists($installed)) { throw "Destination is a directory: $installed" }

$stage = Join-Path $destination ('.datagen-install-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($stage)
$downloaded = Join-Path $stage $asset
$checksums = Join-Path $stage 'SHA256SUMS'
$backup = Join-Path $stage 'previous.exe'
try {
    if ($ReleaseDir) {
        Copy-Item -LiteralPath (Join-Path $ReleaseDir 'SHA256SUMS') -Destination $checksums
        Copy-Item -LiteralPath (Join-Path $ReleaseDir $asset) -Destination $downloaded
        (Get-Item -LiteralPath $downloaded).IsReadOnly = $false
    } else {
        $baseUrl = 'https://github.com/guangl/dm-database-datagen/releases'
        $endpoint = if ($Version) { "download/$Version" } else { 'latest/download' }
        $originalProtocol = [Net.ServicePointManager]::SecurityProtocol
        try {
            if ($PSVersionTable.PSVersion.Major -eq 5) {
                [Net.ServicePointManager]::SecurityProtocol = $originalProtocol -bor [Net.SecurityProtocolType]::Tls12
            }
            Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/$endpoint/SHA256SUMS" -OutFile $checksums -TimeoutSec 300
            Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/$endpoint/$asset" -OutFile $downloaded -TimeoutSec 300
        } finally {
            if ($PSVersionTable.PSVersion.Major -eq 5) { [Net.ServicePointManager]::SecurityProtocol = $originalProtocol }
        }
    }

    $pattern = '^([0-9A-Fa-f]{64}) [ *]' + [regex]::Escape($asset) + '$'
    $hashes = @(foreach ($line in Get-Content -LiteralPath $checksums) {
        if ($line -cmatch $pattern) { $Matches[1] }
    })
    if ($hashes.Count -ne 1) { throw "Expected exactly one SHA-256 checksum for $asset" }
    if ((Get-FileHash -LiteralPath $downloaded -Algorithm SHA256).Hash -ne $hashes[0]) {
        throw "Checksum verification failed for $asset"
    }
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($downloaded))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Invalid Windows executable: $asset" }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne $expectedMachine) {
            throw "Expected a Windows $Architecture executable in $asset"
        }
    } finally {
        $reader.Dispose()
    }
    $reported = & $downloaded --version
    if ($LASTEXITCODE -ne 0 -or "$reported" -notmatch '^datagen [0-9][^\s]*$') {
        throw "The release executable could not report its version on this host: $downloaded"
    }
    if ($Version -and "$reported" -cne ('datagen ' + $Version.Substring(1))) {
        throw "Expected $Version, but the executable reports $reported"
    }

    if ([IO.File]::Exists($installed)) {
        [IO.File]::Replace($downloaded, $installed, $backup)
    } else {
        [IO.File]::Move($downloaded, $installed)
    }
    Write-Output "Installed $reported at $installed"
} finally {
    foreach ($file in @($checksums, $downloaded, $backup)) {
        if ([IO.File]::Exists($file)) { Remove-Item -LiteralPath $file -Force }
    }
    [IO.Directory]::Delete($stage)
}

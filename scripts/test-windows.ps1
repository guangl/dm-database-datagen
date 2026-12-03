#requires -Version 5.1
[CmdletBinding()]
param([Parameter(Mandatory)][string]$BinaryPath)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$binary = (Get-Item -LiteralPath $BinaryPath).FullName
$snapshot = Join-Path $PSScriptRoot '..\tests\fixtures\orders.snapshot.json'
$referenceJar = Join-Path $PSScriptRoot '..\jdbc\datagen-jdbc.jar'
$utf8 = [Text.UTF8Encoding]::new($false, $true)
$stage = Join-Path ([IO.Path]::GetTempPath()) ('datagen ' + [char]0x6D4B + ' ' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($stage)
$oldPath = $env:Path
$oldEncoding = [Console]::OutputEncoding
$expected = @(
    'INSERT INTO "APP"."DEMO" (ID, NAME) VALUES (1, ''row_1'');'
    'INSERT INTO "APP"."DEMO" (ID, NAME) VALUES (2, ''row_2'');'
)

Push-Location -LiteralPath $stage
try {
    $env:Path = (Split-Path -LiteralPath $binary) + ';' + $oldPath
    [Console]::OutputEncoding = $utf8
    $rows = @(& $binary generate --table app.demo --rows 2 | ForEach-Object { $_ })
    if ($LASTEXITCODE -ne 0 -or ($rows -join "`n") -cne ($expected -join "`n")) { throw 'PowerShell SQL pipeline failed' }

    & $env:ComSpec /d /c 'datagen.exe generate --table app.demo --rows 2 > rows.sql'
    $rowsFile = Join-Path $stage 'rows.sql'
    if ($LASTEXITCODE -ne 0 -or ([IO.File]::ReadAllLines($rowsFile, $utf8) -join "`n") -cne ($expected -join "`n")) {
        throw 'cmd.exe redirection failed'
    }
    [IO.File]::WriteAllBytes((Join-Path $stage 'invalid.sql'), [byte[]](0xff, 0xfe, 0x41))
    & $env:ComSpec /d /c 'datagen.exe from-sql --sql-file - < invalid.sql > stdout.txt 2> stderr.txt'
    if ($LASTEXITCODE -eq 0 -or (Get-Item -LiteralPath stdout.txt).Length -ne 0 -or
        [IO.File]::ReadAllText((Join-Path $stage 'stderr.txt'), $utf8) -notmatch 'UTF-16') {
        throw 'Expected a diagnostic on stderr for truncated UTF-16 on stdin'
    }

    $report = Join-Path $stage 'snapshot report.json'
    & $binary from-sql --snapshot $snapshot --scale 0.5 --output $report
    if ($LASTEXITCODE -ne 0) { throw 'Offline snapshot preview failed' }
    $preview = [IO.File]::ReadAllText($report, $utf8) | ConvertFrom-Json
    if ($preview.mode -ne 'preview' -or $preview.planned_rows.Count -ne 2) { throw 'Unexpected preview JSON' }
    $jar = Join-Path $stage 'JDBC helper.jar'
    & $binary jdbc-jar -o $jar
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $jar).Hash -ne (Get-FileHash -LiteralPath $referenceJar).Hash) {
        throw 'The exported JDBC JAR differs from the embedded source'
    }
    $completionScript = (& $binary completions powershell) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw 'Could not generate PowerShell completions' }
    . ([scriptblock]::Create($completionScript))
    $line = 'datagen gene'
    $matches = (TabExpansion2 $line $line.Length).CompletionMatches
    if ($matches.CompletionText -notcontains 'generate') { throw 'PowerShell did not complete the generate command' }
    Write-Output "Verified cmd.exe and PowerShell $($PSVersionTable.PSVersion) with $binary"
} finally {
    Pop-Location
    $env:Path = $oldPath
    [Console]::OutputEncoding = $oldEncoding
    foreach ($name in 'rows.sql', 'invalid.sql', 'stdout.txt', 'stderr.txt', 'snapshot report.json', 'JDBC helper.jar') {
        [IO.File]::Delete((Join-Path $stage $name))
    }
    [IO.Directory]::Delete($stage)
}

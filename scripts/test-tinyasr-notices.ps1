#requires -Version 5.1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$recipe = Join-Path $PSScriptRoot 'build-tinyasr.ps1'
$inputs = Join-Path $root 'distribution/components-src/tinyasr'

function git { throw 'Unexpected Git invocation during notice verification' }
function rustc { throw 'Unexpected rustc invocation during notice verification' }
function cargo { throw 'Unexpected Cargo invocation during notice verification' }

$expected = [ordered]@{
    'TinyASR-Apache-2.0.txt' = @('Apache-2.0',11358,'cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30')
    'Silero-VAD-MIT.txt' = @('MIT',1075,'2e63e9a38b6e8fc0c7bc37ce174caca1862870856c6daf5697cfb785e925520b')
}
$receipt = & $recipe -CheckNotices | ConvertFrom-Json
if (($receipt.notices.file -join ',') -cne ($expected.Keys -join ',')) { throw 'Wrong notice set' }
foreach ($notice in $receipt.notices) {
    $path = Join-Path $inputs "licenses/$($notice.file)"
    $license, $size, $digest = $expected[$notice.file]
    if ($notice.license -cne $license -or $notice.bytes -ne $size -or $notice.sha256 -cne $digest -or
        (Get-Item -LiteralPath $path).Length -ne $size -or (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $digest) {
        throw "Unexpected notice: $path"
    }
}

function Assert-NoticeFailure([scriptblock]$Action, [string]$Reason) {
    try { & $Action }
    catch {
        if (!$_.Exception.Message.Contains($Reason)) { throw }
        return
    }
    throw "Expected refusal: $Reason"
}

# Exercise the unmodified recipe in a disposable source archive, without .git.
$fixture = Join-Path $PSScriptRoot ([IO.Path]::GetRandomFileName())
[void](New-Item -ItemType Directory -Path $fixture)
try {
    $copy = Join-Path $fixture 'scripts/build-tinyasr.ps1'
    $data = Join-Path $fixture 'distribution/components-src/tinyasr'
    $licenses = Join-Path $data 'licenses'
    $target = Join-Path $fixture 'must-not-exist'
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent $copy))
    [void][IO.Directory]::CreateDirectory($licenses)
    [IO.File]::Copy($recipe,$copy)
    [IO.File]::Copy((Join-Path $inputs 'pins.json'),(Join-Path $data 'pins.json'))
    foreach ($name in $expected.Keys) {
        [IO.File]::Copy((Join-Path $inputs "licenses/$name"),(Join-Path $licenses $name))
    }
    if ((& $copy -CheckNotices) -join '' -cne ((& $recipe -CheckNotices) -join '')) { throw 'Archive receipt changed' }
    foreach ($name in $expected.Keys) {
        $path = Join-Path $licenses $name
        $bytes = [IO.File]::ReadAllBytes($path)
        [IO.File]::Move($path, "$path.original")
        Assert-NoticeFailure { & $copy -CheckNotices } "Missing or invalid TinyASR notice: $name"
        Assert-NoticeFailure { & $copy -Checkout $data -TargetDir $target } "Missing or invalid TinyASR notice: $name"
        $bytes[0] = $bytes[0] -bxor 1
        [IO.File]::WriteAllBytes($path,$bytes)
        Assert-NoticeFailure { & $copy -CheckNotices } "Invalid TinyASR notice digest: $name"
        Assert-NoticeFailure { & $copy -Checkout $data -TargetDir $target } "Invalid TinyASR notice digest: $name"
        $lf = [IO.File]::ReadAllText("$path.original")
        [IO.File]::WriteAllText($path,$lf.Replace("`n","`r`n"))
        Assert-NoticeFailure { & $copy -CheckNotices } "Missing or invalid TinyASR notice: $name"
        [IO.File]::Copy("$path.original",$path,$true)
        if (Test-Path -LiteralPath $target) { throw 'Failed preflight created a target' }
    }
    Write-Output 'TinyASR notices: 2 exact originals, archive and 10 refusals OK'
} finally {
    $resolved = [IO.Path]::GetFullPath($fixture)
    if ([IO.Path]::GetDirectoryName($resolved) -cne $PSScriptRoot) { throw 'Invalid notice fixture directory' }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}

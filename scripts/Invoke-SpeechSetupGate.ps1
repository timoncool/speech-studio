[CmdletBinding()]
param(
    [Parameter(Mandatory, ParameterSetName = 'Runtime')][string]$Directory,
    [Parameter(Mandatory, ParameterSetName = 'Runtime')][System.Collections.IDictionary]$Expected,
    [Parameter(Mandatory, ParameterSetName = 'List')][string]$ListTest,
    [Parameter(Mandatory, ParameterSetName = 'Gate')][ValidateSet('Release', 'Dll')][string]$Gate,
    [Parameter(Mandatory, ParameterSetName = 'Gate')][string]$StagingRoot
)
$ErrorActionPreference = 'Stop'

function Assert-SpeechRuntime {
    param([string]$Directory, [System.Collections.IDictionary]$Expected)

    foreach ($name in $Expected.Keys) {
        $path = Join-Path $Directory $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Missing runtime file: $path (expected models\higgs-engine under -ModelsSource or staging)"
        }
        $file = Get-Item -Force -LiteralPath $path
        if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Linked runtime file: $path" }
        if ($file.Length -eq 0) { throw "Empty runtime file: $path" }
        $pin = $Expected[$name]
        if ($file.Length -ne $pin.Size) {
            throw "Wrong size for $path (expected $($pin.Size) bytes, got $($file.Length))"
        }
        $stream = [IO.File]::OpenRead($file.FullName)
        try {
            $sha = [Security.Cryptography.SHA256]::Create()
            try {
                $digest = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '')
            }
            finally { $sha.Dispose() }
        }
        finally { $stream.Dispose() }
        if ($digest -ne $pin.Sha256) {
            throw "SHA-256 mismatch for $path (expected VC145 x64 14.52.37029.0, $($pin.Sha256); got $digest)"
        }
    }
}

function Invoke-SpeechSetupTest {
    param([string]$TestName, [switch]$ListOnly, [switch]$NoCapture)

    $cargoArgs = @('test', '--locked', '-p', 'speech-setup', '--lib', '--', '--ignored', '--exact')
    if ($ListOnly) { $cargoArgs += '--list' }
    $cargoArgs += $TestName
    if ($NoCapture) { $cargoArgs += '--nocapture' }

    # Keep Cargo progress and --nocapture diagnostics on stderr, outside the libtest transcript.
    $preference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $lines = @(cargo @cargoArgs)
        $exitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $preference
    }
    if ($exitCode -ne 0) { throw "cargo $cargoArgs failed (exit $exitCode)`n$($lines -join "`n")" }
    $lines | Out-Host

    if ($ListOnly) {
        $entries = @($lines -cmatch ': (test|benchmark)$')
        if ($entries.Count -ne 1 -or $entries[0] -cne "${TestName}: test") {
            throw "Expected exactly one ignored test in --list: $TestName"
        }
        return
    }

    $runs = @($lines -cmatch '^running ')
    $results = @($lines -cmatch '^test .+ \.\.\.')
    $summaries = @($lines -cmatch '^test result:')
    if ($runs.Count -ne 1 -or $runs[0] -cne 'running 1 test' -or
        $results.Count -ne 1 -or $results[0] -cne "test $TestName ... ok" -or
        $summaries.Count -ne 1 -or $summaries[0] -cnotmatch '^test result: ok\. 1 passed; 0 failed; 0 ignored;') {
        throw "Expected exactly one passed test: $TestName"
    }
}

if ($PSCmdlet.ParameterSetName -eq 'Runtime') {
    Assert-SpeechRuntime $Directory $Expected
    return
}

$previousRelease = $env:SPEECH_RELEASE_STAGING
$previousDll = $env:SPEECH_DLL_STAGING
if ($Gate) { $root = (Resolve-Path -LiteralPath $StagingRoot).Path }
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    if ($ListTest) {
        Invoke-SpeechSetupTest -TestName $ListTest -ListOnly
        return
    }
    if ($Gate -eq 'Release') {
        $env:SPEECH_RELEASE_STAGING = $root
        $testName = 'tests::the_release_staging_carries_every_bundled_file'
    }
    else {
        $env:SPEECH_DLL_STAGING = $root
        $testName = 'dll_imports::tests::downloaded_runtime_can_be_loaded'
    }
    Invoke-SpeechSetupTest -TestName $testName -ListOnly
    Invoke-SpeechSetupTest -TestName $testName -NoCapture:($Gate -eq 'Dll')
}
finally {
    $env:SPEECH_RELEASE_STAGING = $previousRelease
    $env:SPEECH_DLL_STAGING = $previousDll
    Pop-Location
}

param([Parameter(Mandatory)][string]$TargetDir)
$ErrorActionPreference = 'Stop'

foreach ($script in 'build-release.ps1', 'check-dll-imports.ps1', 'Invoke-SpeechSetupGate.ps1', 'test-setup-gate.ps1') {
    $path = Join-Path $PSScriptRoot $script
    $tokens = $errors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$errors)
    if ($errors.Count) { throw "$script syntax errors: $errors" }
    if ([BitConverter]::ToString([IO.File]::ReadAllBytes($path), 0, 3) -ne 'EF-BB-BF') {
        throw "$script must be UTF-8 with BOM"
    }
}
Write-Host '[OK] PowerShell syntax and UTF-8 BOM'
$setupGate = Join-Path $PSScriptRoot 'Invoke-SpeechSetupGate.ps1'

$repoRoot = Split-Path -Parent $PSScriptRoot
$dllScript = Join-Path $PSScriptRoot 'check-dll-imports.ps1'
$releaseTest = 'tests::the_release_staging_carries_every_bundled_file'
$dllTest = 'dll_imports::tests::downloaded_runtime_can_be_loaded'
$cargoPrefix = 'test --locked -p speech-setup --lib -- --ignored --exact'
$TargetDir = (Resolve-Path -LiteralPath $TargetDir).Path

function Assert-Rejected {
    param([scriptblock]$Action, [string[]]$Reasons)
    try { & $Action }
    catch {
        foreach ($reason in $Reasons) {
            if (-not $_.Exception.Message.Contains($reason)) { throw }
        }
        Write-Host "[OK] rejected: $($Reasons -join ', ')"
        return
    }
    throw "Expected rejection: $Reasons"
}

function Assert-GateState {
    param($Location, $Release, $Dll)
    if ((Get-Location).Path -cne $Location -or $env:SPEECH_RELEASE_STAGING -cne $Release -or
        $env:SPEECH_DLL_STAGING -cne $Dll) {
        throw 'Gate did not restore the caller location and staging variables'
    }
}

# Only the staging test may run. Cargo offline does not restrict networking by the test binary.
function cargo {
    $command = $args -join ' '
    if ($command -cne "$cargoPrefix $releaseTest" -and
        -not $command.StartsWith("$cargoPrefix --list ", [StringComparison]::Ordinal)) {
        throw "Unsafe or unexpected Cargo invocation: $command"
    }
    $offlineArgs = @('test', '--offline', '--target-dir', $TargetDir) + $args[1..($args.Count - 1)]
    cargo.exe @offlineArgs
    $global:LASTEXITCODE = $LASTEXITCODE
}

function Test-DllGateDouble {
    param([string]$Case, [string]$Rejection, [int]$CallCount)
    $calls = [System.Collections.Generic.List[string]]::new()
    $expectedDllRoot = Join-Path $tempRoot 'empty dll root'
    $expectedCommands = @("$cargoPrefix --list $dllTest", "$cargoPrefix $dllTest --nocapture")
    function cargo {
        $calls.Add($args -join ' ')
        if ((Get-Location).Path -cne $repoRoot -or $env:SPEECH_DLL_STAGING -cne $expectedDllRoot) {
            throw 'Wrong repository or SPEECH_DLL_STAGING'
        }
        $global:LASTEXITCODE = 0
        if ($calls.Count -eq 1) {
            if ($Case -eq 'empty list') { '0 tests, 0 benchmarks'; return }
            if ($Case -eq 'mention') { "prefix ${dllTest}: test"; return }
            if ($Case -eq 'duplicate list') { "${dllTest}: test" }
            if ($Case -eq 'list exit') { $global:LASTEXITCODE = 7 }
            "${dllTest}: test"
            '1 test, 0 benchmarks'
            return
        }
        if ($Case -eq 'zero') {
            'running 0 tests'
            'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out'
            return
        }
        'running 1 test'
        if ($Case -eq 'wrong name') { 'test other ... ok' }
        else { "test $dllTest ... ok" }
        if ($Case -eq 'two') { "test $dllTest ... ok" }
        if ($Case -eq 'ignored') { 'test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out' }
        else { 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out' }
        if ($Case -eq 'run exit') { $global:LASTEXITCODE = 9 }
    }

    $savedRelease = $env:SPEECH_RELEASE_STAGING
    $savedDll = $env:SPEECH_DLL_STAGING
    $action = { & $dllScript -StagingRoot $expectedDllRoot }
    if ($Rejection) { Assert-Rejected $action $Rejection }
    else { & $action }
    Assert-GateState $tempRoot $savedRelease $savedDll
    if ($calls.Count -ne $CallCount) { throw "Unexpected call count for $Case : $calls" }
    for ($i = 0; $i -lt $CallCount; $i++) {
        if ($calls[$i] -cne $expectedCommands[$i]) { throw "Unexpected Cargo arguments: $($calls[$i])" }
    }
}

$originalRelease = $env:SPEECH_RELEASE_STAGING
$originalDll = $env:SPEECH_DLL_STAGING
$tempRoot = (New-Item -ItemType Directory -Path (Join-Path $TargetDir "setup-gate-$([guid]::NewGuid())")).FullName
try {
    & $setupGate -ListTest $releaseTest
    & $setupGate -ListTest $dllTest
    Assert-Rejected { & $setupGate -ListTest 'tests::missing_setup_gate' } 'one ignored test'

    Push-Location -LiteralPath $tempRoot
    try {
        $env:SPEECH_RELEASE_STAGING = $null
        $env:SPEECH_DLL_STAGING = 'previous dll root'
        $sourceDir = (New-Item -ItemType Directory -Path 'source\models\higgs-engine').FullName
        $staging = (New-Item -ItemType Directory -Path 'staging').FullName
        $copyDir = (New-Item -ItemType Directory -Path 'staging\models\higgs-engine').FullName
        $atomic = 'MSVCP140_ATOMIC_WAIT.dll'
        $names = 'CONCRT140.dll','MSVCP140.dll', 'MSVCP140_1.dll', 'VCOMP140.DLL', 'VCRUNTIME140.dll', 'VCRUNTIME140_1.dll', $atomic
        $pins = [ordered]@{}
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            foreach ($name in $names) {
                $bytes = [byte[]]@(1, $pins.Count)
                $pins[$name] = @{ Size = 2; Sha256 = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '') }
                $sourceFile = Join-Path $sourceDir $name
                [IO.File]::WriteAllBytes($sourceFile, $bytes)
                if ($name -ne $atomic) { Copy-Item -LiteralPath $sourceFile -Destination $copyDir }
            }
        }
        finally { $sha.Dispose() }
        & $setupGate -Directory $sourceDir -Expected $pins
        Assert-Rejected { & $setupGate -Directory $copyDir -Expected $pins } @('Missing', $atomic)
        Assert-Rejected { & $setupGate -Gate Release -StagingRoot $staging } @('exit 101', $atomic)
        Assert-GateState $tempRoot $null 'previous dll root'
        Copy-Item -LiteralPath (Join-Path $sourceDir $atomic) -Destination $copyDir
        & $setupGate -Directory $copyDir -Expected $pins
        $env:SPEECH_RELEASE_STAGING = 'previous release root'
        & $setupGate -Gate Release -StagingRoot $staging
        Assert-GateState $tempRoot 'previous release root' 'previous dll root'

        $openMp = Join-Path $sourceDir 'VCOMP140.DLL'
        [IO.File]::WriteAllBytes($openMp, [byte[]]@())
        Assert-Rejected { & $setupGate -Directory $sourceDir -Expected $pins } @('Empty', 'VCOMP140.DLL')
        [IO.File]::WriteAllBytes($openMp, [byte[]]@(2, 2))
        Assert-Rejected { & $setupGate -Directory $sourceDir -Expected $pins } @('SHA-256', 'VCOMP140.DLL')
        foreach ($name in $names) {
            $copy = Join-Path $copyDir $name
            $original = [IO.File]::ReadAllBytes($copy)
            [IO.File]::WriteAllBytes($copy, [byte[]]@(1, 255))
            Assert-Rejected { & $setupGate -Directory $copyDir -Expected $pins } @('SHA-256', $name)
            [IO.File]::WriteAllBytes($copy, $original)
        }
        & $setupGate -Directory $copyDir -Expected $pins
        Copy-Item -LiteralPath (Join-Path $sourceDir $names[0]) -Destination (Join-Path $copyDir $names[1]) -Force
        Copy-Item -LiteralPath (Join-Path $sourceDir $names[1]) -Destination (Join-Path $copyDir $names[0]) -Force
        Assert-Rejected { & $setupGate -Directory $copyDir -Expected $pins } @('SHA-256', $names[0])

        Test-DllGateDouble 'success' '' 2
        Test-DllGateDouble 'empty list' 'one ignored test' 1
        Test-DllGateDouble 'mention' 'one ignored test' 1
        Test-DllGateDouble 'duplicate list' 'one ignored test' 1
        Test-DllGateDouble 'list exit' 'exit 7' 1
        Test-DllGateDouble 'zero' 'one passed test' 2
        Test-DllGateDouble 'wrong name' 'one passed test' 2
        Test-DllGateDouble 'two' 'one passed test' 2
        Test-DllGateDouble 'ignored' 'one passed test' 2
        Test-DllGateDouble 'run exit' 'exit 9' 2
        $env:SPEECH_DLL_STAGING = $null
        $env:SPEECH_RELEASE_STAGING = $null
        Test-DllGateDouble 'success' '' 2
        Test-DllGateDouble 'run exit' 'exit 9' 2
        $sentinel = New-Item -ItemType File -Path 'empty dll root\keep.txt'
        Test-DllGateDouble 'not empty' 'isolated empty directory' 0
        if (-not (Test-Path -LiteralPath $sentinel.FullName)) { throw 'Staging contents removed' }
    }
    finally { Pop-Location }
}
finally {
    $env:SPEECH_RELEASE_STAGING = $originalRelease
    $env:SPEECH_DLL_STAGING = $originalDll
    Remove-Item -LiteralPath $tempRoot -Recurse -Force
}
Write-Host '[OK] speech-setup gates passed'

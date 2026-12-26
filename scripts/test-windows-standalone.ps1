$ErrorActionPreference = 'Stop'
$checker = Join-Path $PSScriptRoot 'check-windows-standalone.ps1'
$builder = Join-Path $PSScriptRoot 'build-release.ps1'
$label = "standalone [проверка] $([guid]::NewGuid())"
$root = Join-Path $PSScriptRoot $label
$inputRoot = Join-Path $root 'checked staging'
$outputRoot = Join-Path $root 'test target'
$local = Join-Path $outputRoot 'standalone'
$compiled = Join-Path $local 'cargo\x86_64-pc-windows-msvc\release\speech-studio-desktop.exe'
$final = Join-Path $local 'Speech-Studio-1.2.3-standalone-windows-x64.exe'
$previousEnv = $env:SPEECH_STANDALONE_STAGING
$utf8 = [Text.UTF8Encoding]::new($false)
$pins = [ordered]@{}
$parameters = @{
    StagingRoot = $inputRoot; TargetRoot = $outputRoot
    Version = '1.2.3'; ShellVersion = '1.2.3'; Expected = $pins
}
$calls = [Collections.Generic.List[string]]::new()
$cases = 0

$runner = {
    param($Start)
    if ($Start.UseShellExecute) { throw 'Unexpected shell execution' }
    if ($Start.FileName -ceq 'cargo.exe') {
        $calls.Add('build')
        if ($Start.Arguments -notmatch '^build --locked --offline --release --bin speech-studio-desktop --target x86_64-pc-windows-msvc ' -or
            !$Start.Arguments.EndsWith('--target-dir "' + (Join-Path $local 'cargo') + '"') -or
            $Start.EnvironmentVariables['SPEECH_STANDALONE_STAGING'] -cne $inputRoot -or
            $Start.EnvironmentVariables.ContainsKey('TAURI_SIGNING_PRIVATE_KEY') -or
            $Start.EnvironmentVariables.ContainsKey('TAURI_SIGNING_PRIVATE_KEY_PASSWORD')) {
            throw 'Unexpected build invocation'
        }
        if ($scenario -eq 'cancel') { throw 'Simulated cancellation' }
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($compiled))
        [IO.File]::WriteAllText($compiled, "candidate-$scenario")
        return [pscustomobject]@{ Code = $(if ($scenario -eq 'build-error') { -7 } else { 0 }) }
    }
    $calls.Add('check')
    if ($Start.Arguments -cne '--check-standalone-resources' -or !$Start.CreateNoWindow -or
        !$Start.RedirectStandardOutput -or $Start.EnvironmentVariables.ContainsKey('SPEECH_STANDALONE_STAGING') -or
        [IO.Path]::GetDirectoryName($Start.FileName) -cne $local -or $Start.FileName -eq $final -or
        [IO.File]::ReadAllText($Start.FileName) -cne "candidate-$scenario") {
        throw 'Unexpected standalone check invocation'
    }
    $response = @{ version = '1.2.3'; id = $expectedId; count = 8 }
    switch ($scenario) {
        'wrong-version' { $response.version = '1.2.2' }
        'wrong-count' { $response.count = 7 }
        'partial' { $response.Remove('id') }
        'wrong-id' { $response.id = 'f' * 64 }
    }
    [pscustomobject]@{
        Code = $(if ($scenario -eq 'check-error') { -2 } else { 0 })
        Output = $(if ($scenario -eq 'empty') { '' } else { $response | ConvertTo-Json -Compress })
    }
}

function Invoke-Case([string]$Scenario, [string]$Failure, [string]$Steps = 'build,check') {
    $calls.Clear()
    $before = if ([IO.File]::Exists($final)) { [IO.File]::ReadAllText($final) }
    $errorText = ''
    try { & $checker @parameters -Execute $runner }
    catch { $errorText = $_.Exception.Message }
    if (($calls -join ',') -cne $Steps -or ($Failure -and !$errorText.Contains($Failure)) -or (!$Failure -and $errorText)) {
        throw "$Scenario ($calls): expected '$Failure', got '$errorText'"
    }
    $want = if ($Failure) { $before } else { "candidate-$Scenario" }
    if ([IO.File]::ReadAllText($final) -cne $want) { throw "$Scenario changed the final file unexpectedly" }
    if ($previousEnv -cne $env:SPEECH_STANDALONE_STAGING) { throw 'Staging escaped the child process' }
    if (@([IO.Directory]::GetFiles($local)).Count -ne 1) { throw 'Unexpected output beside standalone' }
    $script:cases++
}

$folder = [IO.Directory]::CreateDirectory($root)
try {
    $files = [ordered]@{
        'frontend/dist/assets/main-aB012_34.js' = 'run()'
        'frontend/dist/index.html' = '<div id="root"></div><script src="./assets/main-aB012_34.js"></script>'
    }
    foreach ($name in 'MSVCP140.dll','MSVCP140_1.dll','MSVCP140_ATOMIC_WAIT.dll','VCOMP140.DLL','VCRUNTIME140.dll','VCRUNTIME140_1.dll') {
        $files.Add("models/higgs-engine/$name", 'abc')
        $pins.Add($name, @{ Size = 3; Sha256 = 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad' })
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $fixture = "1.2.3`n"
        foreach ($path in $files.Keys) {
            $full = Join-Path $inputRoot $path
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($full))
            $bytes = $utf8.GetBytes($files[$path])
            [IO.File]::WriteAllBytes($full, $bytes)
            $digest = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '').ToLowerInvariant()
            $fixture += "$path`t$($bytes.Length)`t$digest`n"
        }
        $expectedId = [BitConverter]::ToString($sha.ComputeHash($utf8.GetBytes("$fixture`n"))).Replace('-', '').ToLowerInvariant()
    }
    finally { $sha.Dispose() }

    & $builder -Standalone -StandaloneStaging $inputRoot -DryRun
    & $checker @parameters -DryRun -Execute $runner
    if ($calls.Count -or [IO.Directory]::Exists($outputRoot)) { throw 'Dry run built something' }
    Invoke-Case 'first'
    Invoke-Case 'repeat'
    Invoke-Case 'cancel' 'Simulated cancellation' 'build'
    Invoke-Case 'build-error' 'build failed: -7' 'build'
    Invoke-Case 'check-error' 'check failed: -2'
    Invoke-Case 'empty' 'Invalid standalone response'
    foreach ($case in 'partial','wrong-version','wrong-count','wrong-id') {
        Invoke-Case $case 'Standalone identity mismatch'
    }
    $parameters.Version = '1.2.4'
    Invoke-Case 'version' 'Wrong standalone version' ''
    $parameters.Version = '1.2.3'
    $parameters.StagingRoot = 'relative'
    Invoke-Case 'relative' 'absolute local path' ''
    $parameters.StagingRoot = $local
    Invoke-Case 'overlap' 'separate staging and output' ''
    $parameters.StagingRoot = $inputRoot
    $js = Join-Path $inputRoot 'frontend/dist/assets/main-aB012_34.js'
    [IO.File]::WriteAllText($js, 'fun()')
    Invoke-Case 'changed-ui' 'Standalone identity mismatch'
    [IO.File]::WriteAllText($js, 'run()')
    $dll = Join-Path $inputRoot 'models/higgs-engine/VCOMP140.DLL'
    [IO.File]::WriteAllText($dll, 'abd')
    Invoke-Case 'changed-runtime' 'SHA-256 mismatch' ''
    [IO.File]::Delete($dll)
    Invoke-Case 'missing-runtime' 'Missing runtime file' ''
    [IO.File]::WriteAllText($dll, 'abc')
    [IO.File]::Delete((Join-Path $inputRoot 'frontend/dist/index.html'))
    Invoke-Case 'missing-ui' 'Missing index.html' ''
    [IO.File]::WriteAllText((Join-Path $inputRoot 'models/higgs-engine/model.bin'), 'excluded')
    Invoke-Case 'unexpected-model' 'Unexpected runtime' ''
    Write-Host "[OK] $cases offline standalone cases passed"
}
finally {
    if (!$folder.FullName.Equals($root) -or !$folder.Name.Equals($label) -or !$folder.Parent.FullName.Equals($PSScriptRoot)) {
        throw "Unexpected test directory: $folder"
    }
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force
}

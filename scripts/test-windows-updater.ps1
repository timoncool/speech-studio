$ErrorActionPreference = 'Stop'

# Load only the release step, never the build or signing-key setup.
$build = Join-Path $PSScriptRoot 'build-release.ps1'
$errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($build, [ref]$null, [ref]$errors)
if ($errors.Count) { throw $errors[0] }
$step = $ast.Find({
    param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Copy-VerifiedWindowsUpdater'
}, $false).Body.GetScriptBlock()

$folderName = "updater [test] $([guid]::NewGuid())"
$root = Join-Path $PSScriptRoot $folderName
$bundle = Join-Path $root 'bundle'
$nsis = Join-Path $bundle 'nsis'
$release = Join-Path $root 'previous release'
$previous = Join-Path $release 'previous.txt'
$exe = Join-Path $nsis 'Speech Studio_1.2.3_x64-setup.exe'
$sig = "$exe.sig"
$parameters = @{ BundleRoot = $bundle; ReleaseDir = $release; Version = '1.2.3' }
$calls = 0

function cargo {
    $script:calls++
    $expected = 'run', '--locked', '--offline', '--quiet', '-p', 'speech-server', '--example', 'verify_windows_updater', '--', $exe
    if ($args.Count -ne $expected.Count) { throw 'Unexpected verifier argument count' }
    for ($i = 0; $i -lt $expected.Count; $i++) {
        if ($args[$i] -cne $expected[$i]) { throw "Unexpected verifier argument $i" }
    }
    if ([IO.File]::ReadAllText($previous) -cne 'previous') { throw 'Release changed before verification' }
    foreach ($file in $exe, $sig) {
        try {
            $writer = [IO.File]::OpenWrite($file)
            $writer.Dispose()
            throw 'Updater input is writable during verification'
        }
        catch [IO.IOException] {
            if (($_.Exception.HResult -band 0xffff) -ne 32) { throw }
        }
    }
    $global:LASTEXITCODE = if ([IO.File]::ReadAllText($args[-1]) -cne 'abc') { 7 }
        elseif ([IO.File]::ReadAllText("$($args[-1]).sig") -cne "test-signature`n") { 8 }
        else { 0 }
}

function Assert-UpdaterRejected([string]$Case, [string]$Reason, [int]$ExpectedCalls) {
    $before = $script:calls
    try {
        & $step @parameters
        throw 'Unexpected success'
    }
    catch {
        if (-not $_.Exception.Message.Contains($Reason)) { throw }
    }
    if ($script:calls -ne $before + $ExpectedCalls) { throw "${Case}: wrong number of verifier calls" }
    if ([IO.Directory]::GetFileSystemEntries($release).Length -ne 1 -or [IO.File]::ReadAllText($previous) -cne 'previous') {
        throw "${Case}: previous release was modified"
    }
    Write-Host "[OK] $Case"
}

$folder = [IO.Directory]::CreateDirectory($root)
try {
    [void][IO.Directory]::CreateDirectory($nsis)
    [void][IO.Directory]::CreateDirectory($release)
    [IO.File]::WriteAllText($previous, 'previous')
    [IO.File]::WriteAllText((Join-Path $nsis 'Speech Studio_1.2.2_x64-setup.exe'), 'abc')
    [IO.File]::WriteAllText((Join-Path $nsis 'Speech Studio_1.2.3_arm64-setup.exe'), 'abc')
    Assert-UpdaterRejected 'missing x64 installer for this version' 'found 0' 0
    [IO.File]::WriteAllText($exe, 'abc')
    [IO.File]::WriteAllText([IO.Path]::ChangeExtension($exe, 'sig'), "test-signature`n")
    Assert-UpdaterRejected 'missing adjacent .exe.sig' 'Missing NSIS updater signature' 0
    [IO.File]::WriteAllText($sig, '')
    Assert-UpdaterRejected 'empty signature' 'Empty NSIS' 0
    [IO.File]::WriteAllText($sig, 'foreign-signature')
    Assert-UpdaterRejected 'foreign signature' 'verification failed with exit code 8' 1
    [IO.File]::WriteAllText($sig, "test-signature`n")
    [IO.File]::WriteAllText($exe, 'abd')
    Assert-UpdaterRejected 'same-size replacement' 'verification failed with exit code 7' 1
    [IO.File]::WriteAllText($exe, 'abc')
    $result = & $step @parameters
    $copied = Join-Path $release 'Speech.Studio_1.2.3_x64-setup.exe'
    if ($calls -ne 3 -or $result.Name -cne [IO.Path]::GetFileName($copied) -or $result.Signature -cne 'test-signature' -or
        [IO.File]::ReadAllText($copied) -cne 'abc' -or [IO.File]::ReadAllText("$copied.sig") -cne "test-signature`n" -or
        [IO.File]::Exists($previous)) {
        throw 'Verified updater pair not copied as expected'
    }
    Write-Host '[OK] verified pair copied from literal paths with spaces and brackets'
}
finally {
    if ($folder.FullName -ne $root -or $folder.Name -ne $folderName -or $folder.Parent.FullName -ne $PSScriptRoot) {
        throw 'Unexpected updater test directory'
    }
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force
}

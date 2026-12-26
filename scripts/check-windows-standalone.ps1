[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$StagingRoot,
    [Parameter(Mandatory)][string]$TargetRoot,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$ShellVersion,
    [Parameter(Mandatory)][Collections.IDictionary]$Expected,
    [switch]$DryRun,
    [scriptblock]$Execute = {
        param([Diagnostics.ProcessStartInfo]$Start)
        $process = [Diagnostics.Process]::Start($Start)
        try {
            $output = if ($Start.RedirectStandardOutput) { $process.StandardOutput.ReadToEnd() }
            $process.WaitForExit()
            [pscustomobject]@{ Code = $process.ExitCode; Output = $output }
        }
        finally { $process.Dispose() }
    }
)

$ErrorActionPreference = 'Stop'
$tauri = Join-Path (Split-Path -Parent $PSScriptRoot) 'desktop\src-tauri'

function Assert-LocalPath([string]$Path) {
    if ($Path -notmatch '^[a-z]:\\' -or $Path.Substring(2) -match '[:*?"<>|/]|(?:^|\\)\.{1,2}(?:\\|$)|[. ](?:\\|$)' -or
        -not [IO.Path]::GetFullPath($Path).Equals($Path)) {
        throw "Expected an absolute local path: $Path"
    }
    $item = [IO.DirectoryInfo]::new($Path)
    while ($item) {
        if ($item.Attributes -ne -1 -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Redirected path: $item"
        }
        $item = $item.Parent
    }
}

function Read-Stage([IO.DirectoryInfo]$Directory, [string]$Prefix) {
    foreach ($entry in $Directory.GetFileSystemInfos()) {
        $relative = $Prefix + $entry.Name
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Linked resource: $relative" }
        if ($entry -is [IO.DirectoryInfo]) {
            if ($relative -cnotin 'frontend','frontend/dist','frontend/dist/assets','models','models/higgs-engine') {
                throw "Unexpected directory: $relative"
            }
            Read-Stage $entry "$relative/"
            continue
        }
        if ($relative.StartsWith('models/higgs-engine/')) {
            if ($entry.Name -cnotin $Expected.Keys) { throw "Unexpected runtime: $relative" }
        }
        elseif ($relative -cnotin 'frontend/dist/index.html','frontend/dist/favicon.svg' -and
                $relative -cnotmatch '\Afrontend/dist/assets/[^./][^/]*-[A-Za-z0-9_-]{8}\.(js|css|svg|png|jpg|webp|woff2|woff|wasm)\z') {
            throw "Unexpected UI file: $relative"
        }
        if (!$entry.Length -or !$names.Add($relative)) { throw "Empty or duplicate file: $relative" }
        $stream = $entry.OpenRead()
        try {
            $hash = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant()
            $key = [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($relative))
            $rows.Add($key, "$relative`t$($stream.Length)`t$hash`n")
        }
        finally { $stream.Dispose() }
    }
}

if ($Version -cne $ShellVersion -or $Version -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?\z') {
    throw "Wrong standalone version: $Version (expected $ShellVersion)"
}
$StagingRoot = $StagingRoot.Replace('/', '\')
$TargetRoot = $TargetRoot.Replace('/', '\')
Assert-LocalPath $StagingRoot
Assert-LocalPath $TargetRoot
$folder = Join-Path $TargetRoot 'standalone'
$cargoRoot = Join-Path $folder 'cargo'
$built = Join-Path $cargoRoot 'x86_64-pc-windows-msvc\release\speech-studio-desktop.exe'
$destination = Join-Path $folder "Speech-Studio-$Version-standalone-windows-x64.exe"
Assert-LocalPath $built
Assert-LocalPath $destination
$stage = [IO.DirectoryInfo]::new($StagingRoot)
if (!$stage.Exists -or !$stage.Parent -or
    ($folder + '\').StartsWith(($stage.FullName.TrimEnd('\') + '\'), [StringComparison]::OrdinalIgnoreCase) -or
    ($stage.FullName + '\').StartsWith(($folder + '\'), [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Expected separate staging and output roots'
}
$manifest = Join-Path $tauri 'Cargo.toml'
$arguments = 'build --locked --offline --release --bin speech-studio-desktop --target x86_64-pc-windows-msvc ' +
    "--manifest-path `"$manifest`" --target-dir `"$cargoRoot`""
if ($DryRun) {
    Write-Host "[PLAN] check VC145 and UI in $StagingRoot; cargo $arguments"
    Write-Host "[PLAN] --check-standalone-resources; local only: $destination"
    return
}

# Bytewise UTF-8 order and LF, exactly as in payload::pack.
$names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$rows = [Collections.Generic.SortedDictionary[string,string]]::new([StringComparer]::Ordinal)
$sha = [Security.Cryptography.SHA256]::Create()
try {
    Read-Stage $stage ''
    if (!$names.Contains('frontend/dist/index.html')) { throw 'Missing index.html' }
    $runtime = Join-Path $StagingRoot 'models\higgs-engine'
    & (Join-Path $PSScriptRoot 'Invoke-SpeechSetupGate.ps1') -Directory $runtime -Expected $Expected
    $inventory = "$Version`n" + ($rows.Values -join '') + "`n"
    $id = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($inventory))).Replace('-', '').ToLowerInvariant()
}
finally { $sha.Dispose() }

$build = [Diagnostics.ProcessStartInfo]::new('cargo.exe', $arguments)
$build.UseShellExecute = $false
$build.WorkingDirectory = $tauri
$build.EnvironmentVariables['SPEECH_STANDALONE_STAGING'] = $stage.FullName
foreach ($key in 'TAURI_SIGNING_PRIVATE_KEY','TAURI_SIGNING_PRIVATE_KEY_PASSWORD','TAURI_CONFIG') {
    $build.EnvironmentVariables.Remove($key)
}
$result = & $Execute $build
if ($result.Code -isnot [int] -or $result.Code -ne 0) { throw "Standalone build failed: $($result.Code)" }
Assert-LocalPath $built
$source = Get-Item -LiteralPath $built -Force
if ($source -isnot [IO.FileInfo] -or !$source.Length) { throw "Missing or empty executable: $built" }
$candidate = Join-Path $folder "$([guid]::NewGuid()).exe"
[IO.File]::Copy($built, $candidate, $false)
try {
    $lock = [IO.File]::OpenRead($candidate)
    try {
        $check = [Diagnostics.ProcessStartInfo]::new($candidate, '--check-standalone-resources')
        $check.UseShellExecute = $false
        $check.CreateNoWindow = $true
        $check.RedirectStandardOutput = $true
        $check.WorkingDirectory = $folder
        $check.EnvironmentVariables.Remove('SPEECH_STANDALONE_STAGING')
        $result = & $Execute $check
        if ($result.Code -isnot [int] -or $result.Code -ne 0) { throw "Standalone check failed: $($result.Code)" }
        if ($result.Output -isnot [string] -or $result.Output.Trim() -cnotmatch '\A\{[^{}\r\n]+\}\z') {
            throw 'Invalid standalone response'
        }
        $report = ConvertFrom-Json -InputObject $result.Output
        if (@($report.PSObject.Properties).Count -ne 3 -or $report.version -isnot [string] -or
            !$Version.Equals($report.version) -or $report.id -isnot [string] -or !$id.Equals($report.id) -or
            ($report.count -isnot [int] -and $report.count -isnot [long]) -or $report.count -ne $rows.Count) {
            throw "Standalone identity mismatch: expected $Version $id $($rows.Count)"
        }
    }
    finally { $lock.Dispose() }

    Assert-LocalPath $destination
    if ([IO.File]::Exists($destination)) {
        # Framework MoveFile uses MoveFileEx on Windows; File.Replace also needs WRITE_DAC.
        Add-Type -AssemblyName Microsoft.VisualBasic
        [Microsoft.VisualBasic.FileIO.FileSystem]::MoveFile($candidate, $destination, $true)
    }
    else { [IO.File]::Move($candidate, $destination) }
}
finally { [IO.File]::Delete($candidate) }
Write-Host "[OK] standalone $Version $id $($rows.Count) resources: $destination"

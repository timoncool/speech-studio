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
$editorPath = 'frontend/dist/assets/acting-editor.js'
$assetPattern = '\Afrontend/dist/assets/[^./][^/]*-[A-Za-z0-9_-]{8}\.(js|css|svg|png|jpg|webp|woff2|woff|wasm)\z'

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
        elseif (!$editorPath.Equals($relative) -and $relative -cnotin 'frontend/dist/index.html','frontend/dist/favicon.svg' -and
                $relative -cnotmatch $assetPattern) {
            throw "Unexpected UI file: $relative"
        }
        if (!$entry.Length -or !$names.Add($relative)) { throw "Empty or duplicate file: $relative" }
        $stream = $entry.OpenRead()
        try {
            $hash = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant()
            $key = [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($relative))
            $rows.Add($key, "$relative`t$($stream.Length)`t$hash`n")
            if ($relative.StartsWith('frontend/dist/')) {
                $text = if ($relative -cmatch '\.(html|js|css)$') {
                    $stream.Position = 0
                    $reader = [IO.StreamReader]::new($stream, [Text.UTF8Encoding]::new($false, $true), $false)
                    try { $reader.ReadToEnd() } finally { $reader.Dispose() }
                }
                $ui.Add($relative, $text)
            }
        }
        finally { $stream.Dispose() }
    }
}

function Assert-UiTree {
    $index = 'frontend/dist/index.html'
    if (!$ui.ContainsKey($index)) { throw 'Missing index.html' }
    $html = $ui[$index]
    $pending = [Collections.Generic.Stack[string]]::new()
    $visited = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    [void]$visited.Add($index)
    if ($ui.ContainsKey($editorPath)) { $pending.Push($editorPath) }
    $entry = $false
    foreach ($attribute in [regex]::Matches($html, '(src|href)="([^"]*)"')) {
        $url = $attribute.Groups[2].Value
        if ($attribute.Groups[1].Value -ceq 'href' -and $url.StartsWith('https://')) { continue }
        $path = 'frontend/dist/' + ($url -creplace '^\.?/', '')
        if (($editorPath.Equals($path) -and $attribute.Groups[1].Value -ceq 'src') -or !$ui.ContainsKey($path)) {
            throw "Missing UI resource: $url"
        }
        if ($attribute.Groups[1].Value -ceq 'src' -and $path.EndsWith('.js') -and
            $html.Substring(0, $attribute.Index) -cmatch '<script [^<>]*\z') { $entry = $true }
        $pending.Push($path)
    }
    if (!$html.Contains('id="root"') -or !$entry) { throw 'Invalid Speech Studio index.html' }

    $literal = '(?:(?<import>import(?:\s*\()?|from)\s*)?(?<quote>["''`])(?=(?<url>[^"''`()\r\n]+)\k<quote>)|url\((?<url>[^"''`()\r\n]+)\)'
    while ($pending.Count) {
        $path = $pending.Pop()
        if (!$visited.Add($path) -or $path -cnotmatch '\.(js|css)$') { continue }
        foreach ($reference in [regex]::Matches($ui[$path], $literal)) {
            $url = $reference.Groups['url'].Value
            if (!$url.Contains('.') -or $url.Contains('${')) { continue }
            $isImport = $reference.Groups['import'].Success
            $target = if ($url.StartsWith('/')) {
                "frontend/dist$url"
            } elseif (!$isImport -and ($url.StartsWith('assets/') -or $url -ceq 'favicon.svg')) {
                "frontend/dist/$url"
            } else { 'frontend/dist/assets/' + ($url -creplace '^\./', '') }
            if (!$isImport -and $target -cnotmatch $assetPattern -and
                $target -cnotin $editorPath,'frontend/dist/favicon.svg' -and $url -cnotmatch '^\.\.?/.*\.(js|css)$') { continue }
            if (!$ui.ContainsKey($target)) { throw "Missing UI resource: $url in $path" }
            $pending.Push($target)
        }
    }
    foreach ($path in $ui.Keys) {
        if (!$visited.Contains($path)) { throw "Unreferenced UI file: $path" }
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
$ui = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
$rows = [Collections.Generic.SortedDictionary[string,string]]::new([StringComparer]::Ordinal)
$sha = [Security.Cryptography.SHA256]::Create()
try {
    Read-Stage $stage ''
    Assert-UiTree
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

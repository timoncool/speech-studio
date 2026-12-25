$ErrorActionPreference = 'Stop'
$checker = Join-Path $PSScriptRoot 'check-release-sums.ps1'
$tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$folderName = "release [суммы] $([guid]::NewGuid())"
$directory = Join-Path $tempRoot $folderName
$manifest = Join-Path $directory 'SHA256SUMS.txt'
$response = Join-Path $directory 'ответ [REST].json'
$utf8 = [Text.UTF8Encoding]::new($false)
$cases = 0

function Invoke-SumsCase {
    param(
        [string]$Case,
        [string]$ExpectedError,
        [switch]$Write,
        [switch]$WithJson,
        [string]$Version = '0.6.0'
    )
    $options = @()
    if ($Write) { $options += '-Write' }
    if ($WithJson) { $options += '-ReleaseJson', $response }
    $preserve = (-not $Write -or $ExpectedError) -and [IO.File]::Exists($manifest)
    if ($preserve) {
        $before = [Convert]::ToBase64String([IO.File]::ReadAllBytes($manifest))
        $modified = [IO.File]::GetLastWriteTimeUtc($manifest)
    }

    # Windows PowerShell maps redirected native stderr to ErrorRecords even for expected failures.
    $ErrorActionPreference = 'Continue'
    $messages = & "$PSHOME\powershell.exe" -NoProfile -NonInteractive -File $checker -ReleaseDir $directory -Version $Version @options 2>&1
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $output = ($messages -join ' ') -replace '\s+', ' '
    if ($ExpectedError) {
        if ($code -eq 0 -or -not $output.Contains($ExpectedError)) {
            throw "${Case}: expected nonzero exit and '$ExpectedError', got $code : $output"
        }
    }
    elseif ($code -ne 0 -or -not $output.Contains('[OK]')) {
        throw "${Case}: expected success, got $code : $output"
    }
    if ($output.Contains('PRIVATE_RESPONSE_MARKER')) { throw "${Case}: leaked REST response" }
    if ($preserve -and ($modified -ne [IO.File]::GetLastWriteTimeUtc($manifest) -or
            $before -cne [Convert]::ToBase64String([IO.File]::ReadAllBytes($manifest)))) {
        throw "${Case}: changed SHA256SUMS.txt"
    }
    $script:cases++
    Write-Host "[OK] $Case (exit $code)"
}

function Assert-ManifestBytes {
    $actual = [Convert]::ToBase64String([IO.File]::ReadAllBytes($manifest))
    if ($actual -cne [Convert]::ToBase64String($utf8.GetBytes($expected))) {
        throw 'Unexpected SHA256SUMS.txt bytes, hashes or order'
    }
}

function Save-Response {
    [IO.File]::WriteAllText($response, ($release | ConvertTo-Json -Depth 5), $utf8)
}

$names = @(
    'Speech.Studio_0.6.0_x64-setup.exe'
    'Speech-Studio-0.6.0-portable-windows-x64.zip'
    'Speech-Studio-0.6.0-linux-amd64-experimental.deb'
    'Speech-Studio-0.6.0-linux-x86_64-experimental.AppImage'
    'Speech-Studio-0.6.0-macos-arm64.dmg'
)
$contents = 'abc', 'portable', 'debian', 'appimage', 'disk image'
$paths = foreach ($name in $names) { Join-Path $directory $name }
$folder = [IO.Directory]::CreateDirectory($directory)
try {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $assets = for ($i = 0; $i -lt $names.Count; $i++) {
            $bytes = $utf8.GetBytes($contents[$i])
            [IO.File]::WriteAllBytes($paths[$i], $bytes)
            $hex = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '').ToLowerInvariant()
            @{ name = $names[$i]; size = $bytes.Length; digest = "sha256:$hex" }
        }
    }
    finally {
        $sha.Dispose()
    }
    $assets[0].digest = 'sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
    $lines = foreach ($asset in $assets) { "$($asset.digest.Substring(7)) *$($asset.name)`n" }
    $expected = $lines -join ''
    $service = @('latest.json', "$($names[0]).sig", 'SHA256SUMS.txt')
    foreach ($name in $service[0..1]) {
        [IO.File]::WriteAllText((Join-Path $directory $name), 'not a package', $utf8)
    }
    $release = @{
        tag_name = 'v0.6.0'
        body = 'PRIVATE_RESPONSE_MARKER'
        assets = $assets + @(foreach ($name in $service) { @{ name = $name } })
    }
    Save-Response
    Invoke-SumsCase 'missing manifest' 'Missing SHA256SUMS.txt'
    if ([IO.File]::Exists($manifest)) { throw 'Verification created a manifest' }
    [IO.File]::WriteAllText($manifest, ($lines[0] + $lines[1]), $utf8)
    Invoke-SumsCase 'Windows-only manifest' 'missing entry'
    Invoke-SumsCase 'replace Windows sums with five packages' -Write
    Assert-ManifestBytes
    Invoke-SumsCase 'repeat write with REST checks' -Write -WithJson
    Assert-ManifestBytes
    [IO.File]::SetLastWriteTimeUtc($manifest, [datetime]'2020-01-01')
    Invoke-SumsCase 'read-only local verification'
    Invoke-SumsCase 'read-only REST verification with service assets' -WithJson

    $badAppImage = "82a2594266888462951580fbe1956fbc39060b571f9dd0c93996b969b25aaf0 *Speech-Studio-0.6.0-linux-x86_64-experimental.AppImage`n"
    $hash = $assets[0].digest.Substring(7)
    $badManifests = @(
        @('v0.6.0 AppImage 63 digits', $expected.Replace($lines[3], $badAppImage), 'expected 64 lowercase hex'),
        @('65 digits', "0$expected", 'expected 64 lowercase hex'),
        @('non-hex', $expected.Replace($hash, ('g' * 64)), 'expected 64 lowercase hex'),
        @('wrong SHA256', $expected.Replace($hash, ('0' * 64)), 'SHA256 mismatch'),
        @('duplicate entry', $expected.Replace($lines[1], $lines[0]), 'expected exact name'),
        @('extra entry', ($expected + $lines[0]), 'exactly five'),
        @('relative path', $expected.Replace($names[0], "../$($names[0])"), 'expected exact name'),
        @('absolute path', $expected.Replace($names[0], $paths[0]), 'expected exact name'),
        @('other version', $expected.Replace('0.6.0', '0.6.1'), 'expected exact name'),
        @('case mismatch', $expected.Replace('AppImage', 'appimage'), 'expected exact name')
    )
    foreach ($bad in $badManifests) {
        [IO.File]::WriteAllText($manifest, $bad[1], $utf8)
        Invoke-SumsCase $bad[0] $bad[2]
    }
    [IO.File]::WriteAllText($manifest, $expected, $utf8)
    Invoke-SumsCase 'invalid version argument' 'Invalid release version' -Version '0.6.0\..'
    [IO.File]::WriteAllText($paths[0], 'abd', $utf8)
    Invoke-SumsCase 'single-byte change' 'SHA256 mismatch'
    Invoke-SumsCase 'refuse changed bytes on write' 'incorrect digest' -Write -WithJson
    [IO.File]::WriteAllText($paths[0], $contents[0], $utf8)
    [IO.File]::WriteAllText($paths[2], '', $utf8)
    Invoke-SumsCase 'empty deb' 'Empty release package' -Write
    [IO.File]::WriteAllText($paths[2], $contents[2], $utf8)
    $otherVersion = $paths[4].Replace('0.6.0', '0.6.1')
    [IO.File]::Move($paths[4], $otherVersion)
    Invoke-SumsCase 'missing dmg beside another version' 'Missing release package' -Write
    [void][IO.Directory]::CreateDirectory($paths[4])
    Invoke-SumsCase 'directory instead of dmg' 'Not a regular file'
    [IO.Directory]::Delete($paths[4])
    [IO.File]::Move($otherVersion, $paths[4])

    $release.tag_name = 'v0.6.1'
    Save-Response
    Invoke-SumsCase 'wrong tag' 'expected tag_name' -WithJson
    $release.tag_name = 'v0.6.0'
    $size = $assets[1].size
    foreach ($invalidSize in @(($size + 1), "$size", ($size + 0.5))) {
        $assets[1].size = $invalidSize
        Save-Response
        Invoke-SumsCase "invalid size $invalidSize" 'size mismatch' -WithJson
    }
    $assets[1].size = $size
    $digest = $assets[3].digest
    foreach ($invalidDigest in @("sha256:$hash", $digest.ToUpperInvariant(), '', $null)) {
        $assets[3].digest = $invalidDigest
        Save-Response
        Invoke-SumsCase 'invalid or empty digest' 'incorrect digest' -WithJson
    }
    $assets[3].Remove('digest')
    Save-Response
    Invoke-SumsCase 'missing digest' 'incorrect digest' -WithJson
    $assets[3].digest = $digest
    $release.assets = $assets[0..3]
    Save-Response
    Invoke-SumsCase 'missing dmg asset' 'exactly one asset' -WithJson
    $release.assets = $assets + $assets[0]
    Save-Response
    Invoke-SumsCase 'duplicate asset' 'exactly one asset' -WithJson -Write
    [IO.File]::WriteAllText($response, '{PRIVATE_RESPONSE_MARKER', $utf8)
    Invoke-SumsCase 'malformed JSON' 'Invalid release JSON' -WithJson -Write
    Assert-ManifestBytes
    $entryCount = $folder.GetFileSystemInfos().Count
    $lock = [IO.File]::OpenRead($manifest)
    try {
        Invoke-SumsCase 'locked manifest' 'Cannot replace' -Write
    }
    finally {
        $lock.Dispose()
    }
    if ($folder.GetFileSystemInfos().Count -ne $entryCount) { throw 'Temporary file left after replacement failure' }
    [IO.File]::Delete($manifest)
    Invoke-SumsCase 'create new manifest' -Write
    Assert-ManifestBytes
    for ($i = 0; $i -lt $paths.Count; $i++) {
        if ([IO.File]::ReadAllText($paths[$i]) -cne $contents[$i]) { throw "Package changed: $($names[$i])" }
    }
    Write-Host "[OK] $cases offline release checksum cases passed"
}
finally {
    if ($folder.FullName -ne $directory -or $folder.Name -ne $folderName -or $folder.Parent.FullName -ne $tempRoot.TrimEnd('\')) {
        throw "Unexpected test directory: $folder"
    }
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force
}

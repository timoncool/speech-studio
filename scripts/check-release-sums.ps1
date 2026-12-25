<#
.SYNOPSIS
Checks the five local release packages and SHA256SUMS.txt without downloading anything.
.EXAMPLE
# Before publication, after collecting the Windows, Linux and macOS packages together:
.\scripts\check-release-sums.ps1 -ReleaseDir '.\release\0.6.0' -Version 0.6.0 -Write
.EXAMPLE
# Check the completed directory without changing it:
.\scripts\check-release-sums.ps1 -ReleaseDir '.\release\0.6.0' -Version 0.6.0
.EXAMPLE
# After publication, check against a saved REST releases/tags/v0.6.0 response:
.\scripts\check-release-sums.ps1 -ReleaseDir '.\release\0.6.0' -Version 0.6.0 -ReleaseJson '.\release [REST].json'
# With -Write, the REST checks must also pass before replacement.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDir,
    [Parameter(Mandatory)][string]$Version,
    [switch]$Write,
    [ValidateNotNullOrEmpty()][string]$ReleaseJson
)

$ErrorActionPreference = 'Stop'

function Assert-ReleaseSums([string]$Path, [array]$Packages) {
    # Decode the bytes directly: ReadAllText would silently strip a BOM.
    $text = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($Path))
    $lines = $text.Split([char]"`n")
    for ($i = 0; $i -lt $Packages.Count; $i++) {
        $package = $Packages[$i]
        if ([string]::IsNullOrEmpty($lines[$i])) {
            throw "SHA256SUMS.txt: missing entry for $($package.Name)"
        }
        if ($lines[$i] -cnotmatch '\A([0-9a-f]{64}) \*(.+)\z') {
            throw "SHA256SUMS.txt: expected 64 lowercase hex digits and ' *$($package.Name)' on line $($i + 1)"
        }
        if (-not $package.Name.Equals($Matches[2])) {
            throw "SHA256SUMS.txt: expected exact name $($package.Name) on line $($i + 1)"
        }
        if (-not $package.Hash.Equals($Matches[1])) {
            throw "SHA256SUMS.txt: SHA256 mismatch for $($package.Name)"
        }
    }
    if ($lines.Count -ne $Packages.Count + 1 -or $lines[-1] -ne '') {
        throw 'SHA256SUMS.txt: expected exactly five LF-terminated lines'
    }
}

function Assert-ReleaseAssets([string]$Path, [string]$Tag, [array]$Packages) {
    $json = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    try {
        $release = ConvertFrom-Json -InputObject $json
    }
    catch {
        # ConvertFrom-Json errors can include the entire response.
        throw "Invalid release JSON: $Path"
    }
    if ($json -notmatch '\A\s*\{' -or $release.tag_name -isnot [string] -or -not $Tag.Equals($release.tag_name)) {
        throw "Release JSON: expected tag_name $Tag"
    }
    if ($release.assets -isnot [array]) { throw 'Release JSON: expected an assets array' }
    foreach ($package in $Packages) {
        $assets = @($release.assets | Where-Object {
            $_.name -is [string] -and $package.Name.Equals($_.name)
        })
        if ($assets.Count -ne 1) {
            throw "Release JSON: expected exactly one asset for $($package.Name), found $($assets.Count)"
        }
        $asset = $assets[0]
        if (($asset.size -isnot [int] -and $asset.size -isnot [long]) -or $asset.size -ne $package.Size) {
            throw "Release JSON: size mismatch for $($package.Name), expected $($package.Size) bytes (integer)"
        }
        $digest = "sha256:$($package.Hash)"
        if ($asset.digest -isnot [string] -or -not $digest.Equals($asset.digest)) {
            throw "Release JSON: missing or incorrect digest for $($package.Name)"
        }
    }
}

if ($Version -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?\z') {
    throw "Invalid release version: $Version"
}
$directory = Get-Item -LiteralPath $ReleaseDir -Force
if ($directory -isnot [IO.DirectoryInfo]) { throw "Not a release directory: $ReleaseDir" }
$names = @(
    "Speech.Studio_${Version}_x64-setup.exe"
    "Speech-Studio-$Version-portable-windows-x64.zip"
    "Speech-Studio-$Version-linux-amd64-experimental.deb"
    "Speech-Studio-$Version-linux-x86_64-experimental.AppImage"
    "Speech-Studio-$Version-macos-arm64.dmg"
)

# Windows can resolve a path even when the on-disk spelling differs from the release name.
$entries = $directory.GetFileSystemInfos()
$packages = foreach ($name in $names) {
    $file = $entries | Where-Object { $_.Name.Equals($name) }
    if (-not $file) { throw "Missing release package: $name" }
    if ($file -isnot [IO.FileInfo] -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Not a regular file: $name"
    }
    if ($file.Length -eq 0) { throw "Empty release package: $name" }
    $hash = Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256
    [pscustomobject]@{ Name = $name; Size = $file.Length; Hash = $hash.Hash.ToLowerInvariant() }
}
if ($PSBoundParameters.ContainsKey('ReleaseJson')) {
    Assert-ReleaseAssets -Path $ReleaseJson -Tag "v$Version" -Packages $packages
}

$manifest = Join-Path $directory.FullName 'SHA256SUMS.txt'
$existing = $entries | Where-Object { $_.Name -ieq 'SHA256SUMS.txt' }
if ($existing -and ($existing -isnot [IO.FileInfo] -or -not $existing.Name.Equals('SHA256SUMS.txt') -or
        ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
    throw 'Expected a regular file named SHA256SUMS.txt'
}
if ($Write) {
    $lines = foreach ($package in $packages) { "$($package.Hash) *$($package.Name)" }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($lines -join "`n") + "`n")
    $temporary = Join-Path $directory.FullName ([IO.Path]::GetRandomFileName())
    $stream = [IO.File]::Open($temporary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try {
        try {
            $stream.Write($bytes, 0, $bytes.Length)
        }
        finally {
            $stream.Dispose()
        }
        Assert-ReleaseSums -Path $temporary -Packages $packages
        if ($existing) {
            # File.Replace requests WRITE_DAC to merge ACLs. A same-directory rename needs no ACL merge.
            if (-not ('ReleaseSums.NativeMethods' -as [type])) {
                Add-Type -Namespace ReleaseSums -Name NativeMethods -MemberDefinition @'
    [System.Runtime.InteropServices.DllImport("kernel32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode, SetLastError = true)]
    private static extern bool MoveFileEx(string source, string destination, uint flags);

    public static void Replace(string source, string destination) {
        const uint MOVEFILE_REPLACE_EXISTING = 1;
        if (!MoveFileEx(source, destination, MOVEFILE_REPLACE_EXISTING)) {
            var error = new System.ComponentModel.Win32Exception(System.Runtime.InteropServices.Marshal.GetLastWin32Error());
            throw new System.IO.IOException("Cannot replace SHA256SUMS.txt: " + error.Message, error);
        }
    }
'@
            }
            [ReleaseSums.NativeMethods]::Replace($temporary, $manifest)
        }
        else {
            [IO.File]::Move($temporary, $manifest)
        }
    }
    finally {
        [IO.File]::Delete($temporary)
    }
}
else {
    if (-not $existing) { throw "Missing SHA256SUMS.txt in $ReleaseDir" }
    Assert-ReleaseSums -Path $manifest -Packages $packages
}
Write-Host "[OK] SHA256SUMS.txt matches all five packages for v$Version"

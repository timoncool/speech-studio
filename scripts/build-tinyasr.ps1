#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Checkout,
    [Parameter(Mandatory)][string]$TargetDir
)
$ErrorActionPreference = 'Stop'
$revision = '39021c5372df3d311c9968583c60331e03ab097b'
$source = (Get-Item -LiteralPath $Checkout).FullName
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
if ((Test-Path -LiteralPath $target) -or
    $target.StartsWith(($source + [IO.Path]::DirectorySeparatorChar), [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Expected a new target outside checkout'
}
function Assert-TinySource {
    $head = git -C $source rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $head -cne $revision) { throw 'Wrong TinyASR revision' }
    $status = git -C $source status --porcelain --untracked-files=all --ignored
    if ($LASTEXITCODE -ne 0 -or $status) { throw 'Dirty TinyASR checkout' }
}
Assert-TinySource
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS -or $env:RUSTC_WRAPPER -or
    $env:RUSTC_WORKSPACE_WRAPPER -or (Get-ChildItem Env: | Where-Object Name -Match '^CARGO_(TARGET_.*_RUSTFLAGS|BUILD_RUSTFLAGS|PROFILE_RELEASE_)')) {
    throw 'Unexpected build overrides'
}
$compiler = rustc -vV
if ($LASTEXITCODE -ne 0) { throw 'rustc failed' }
$cargoVersion = cargo --version
if ($LASTEXITCODE -ne 0) { throw 'cargo failed' }
$hosts = @($compiler -match '^host: ')
if ($hosts.Count -ne 1) { throw 'Missing CPU host' }
$triple = $hosts[0].Substring(6)
$library = switch -CaseSensitive ($triple) {
    'x86_64-pc-windows-msvc' { 'tinyasr.dll' }
    'x86_64-unknown-linux-gnu' { 'libtinyasr.so' }
    'aarch64-apple-darwin' { 'libtinyasr.dylib' }
    default { throw 'Unsupported CPU host' }
}
$copy = Join-Path $target 'source'
[void][IO.Directory]::CreateDirectory($copy)
$tree = git -C $source --no-replace-objects ls-tree -r $revision -- Cargo.toml src include LICENSE README.md
if ($LASTEXITCODE -ne 0 -or !$tree) { throw 'Cannot read pinned TinyASR tree' }
foreach ($entry in $tree) {
    if ($entry -cnotmatch '^100(?:644|755) blob ([0-9a-f]{40})\t((?:src/|include/)?[a-zA-Z0-9_./-]+)$') {
        throw 'Unexpected TinyASR tree entry'
    }
    $expected = $Matches[1]
    $relative = $Matches[2]
    $destination = Join-Path $copy $relative
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($destination))
    [IO.File]::Copy((Join-Path $source $relative), $destination)
    $actual = git -C $source --no-replace-objects hash-object --no-filters -- $destination
    if ($LASTEXITCODE -ne 0 -or $actual -cne $expected) { throw "TinyASR source mismatch: $relative" }
}
$manifest = Get-Content -Raw -LiteralPath (Join-Path $copy 'Cargo.toml')
foreach ($line in 'name = "tinyasr"','version = "0.1.0"','edition = "2024"','license = "GPL-3.0-or-later"',
    'license-file = "LICENSE"','crate-type = ["rlib", "staticlib"]','default = ["std"]','std = []','c-api = []') {
    if (($manifest -split '\r?\n') -cnotcontains $line) { throw "Unexpected Cargo.toml: $line" }
}
$license = Get-Content -Raw -LiteralPath (Join-Path $copy 'LICENSE')
if (!$license -or $license -cnotmatch 'GNU GENERAL PUBLIC LICENSE\s+Version 3\b') { throw 'Expected GPLv3' }
$header = Get-Content -Raw -LiteralPath (Join-Path $copy 'include/tinyasr.h')
foreach ($symbol in 'version','load','free','session_new','session_push','session_finish','session_free') {
    if (!$header -or $header -cnotmatch "\btinyasr_$symbol\s*\(") { throw "Missing header declaration: $symbol" }
}
$flags = @('rustc','--lib','--release','--offline','--features','c-api','--crate-type','cdylib',
    '--target',$triple,'--target-dir',$target)
Push-Location -LiteralPath $copy
try {
    cargo @flags | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'TinyASR cdylib build failed' }
} finally { Pop-Location }
Assert-TinySource
$binary = Get-Item -LiteralPath (Join-Path $target "$triple/release/$library")
if ($binary.PSIsContainer -or !$binary.Length) { throw 'Empty TinyASR cdylib' }
[ordered]@{
    source = "dkaraush/tinyasr@$revision"
    compiler = $compiler
    cargo = $cargoVersion
    arguments = $flags
    library = $library
    bytes = $binary.Length
    sha256 = (Get-FileHash -LiteralPath $binary.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
} | ConvertTo-Json -Depth 4

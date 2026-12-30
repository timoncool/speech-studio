#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Checkout,
    [Parameter(Mandatory)][string]$TargetDir
)
$ErrorActionPreference = 'Stop'
$revision = 'c2e03f26442ab2e4b9e14c3919a85eede2f86d84'
$pinsFile = Join-Path (Split-Path -Parent $PSScriptRoot) 'distribution/components-src/tinyasr/pins.json'
$pins = Get-Content -Encoding UTF8 -Raw -LiteralPath $pinsFile | ConvertFrom-Json
$exports = @(
    'tinyasr_version', 'tinyasr_load', 'tinyasr_free', 'tinyasr_lang_count', 'tinyasr_lang', 'tinyasr_set_threads',
    'tinyasr_file_new', 'tinyasr_file_push', 'tinyasr_file_next', 'tinyasr_file_position', 'tinyasr_file_finish',
    'tinyasr_file_free', 'tinyasr_session_new', 'tinyasr_session_push', 'tinyasr_session_finish', 'tinyasr_session_free'
)
if ($pins.commit -cne $revision -or $pins.repository -cne 'https://github.com/dkaraush/tinyasr' -or
    $pins.api -ne 10 -or $pins.licenses.code_and_models -cne 'Apache-2.0' -or
    $pins.licenses.silero_vad -cne 'MIT' -or ($pins.exports -join ',') -cne ($exports -join ',')) {
    throw 'Incompatible TinyASR build metadata'
}
$source = (Get-Item -LiteralPath $Checkout).FullName
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
if ((Test-Path -LiteralPath $target) -or
    $target.StartsWith(($source + [IO.Path]::DirectorySeparatorChar), [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Expected a new target outside checkout'
}
function Assert-TinySource {
    $head = git -C $source --no-replace-objects rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $head -cne $revision) { throw 'Wrong TinyASR revision' }
    $status = git -C $source --no-replace-objects status --porcelain --untracked-files=all --ignored
    if ($LASTEXITCODE -ne 0 -or $status) { throw 'Dirty TinyASR checkout' }
}
Assert-TinySource
# Check the pinned Git tree, not the directory listing or a mutable branch.
# This is a library build: models never enter the Cargo source copy.
$modelTree = git -C $source --no-replace-objects ls-tree -r $revision -- models
if ($LASTEXITCODE -ne 0 -or !$modelTree) { throw 'Cannot read pinned model tree' }
$models = @{}
foreach ($line in $modelTree) {
    if ($line -cmatch '^100644 blob ([0-9a-f]{40})\t(models/(?:[a-z-]+\.tzf|silero_vad\.onnx)\.gz)$') {
        $models.Add($Matches[2], $Matches[1])
    }
}
if ($models.Count -ne 39 -or $pins.files.Count -ne 39) { throw 'Incomplete TinyASR inputs' }
foreach ($file in $pins.files) {
    if (!$models.ContainsKey($file.path) -or $models[$file.path] -cne $file.blob -or
        $file.url -cne "https://raw.githubusercontent.com/dkaraush/tinyasr/$revision/$($file.path)") {
        throw "Unexpected TinyASR blob: $($file.path)"
    }
    $models.Remove($file.path)
}
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS -or $env:RUSTC -or $env:RUSTC_WRAPPER -or
    $env:RUSTC_WORKSPACE_WRAPPER -or (Get-ChildItem Env: | Where-Object Name -Match '^CARGO_(TARGET_.*_RUSTFLAGS|BUILD_RUST(C|FLAGS)|PROFILE_RELEASE_)')) {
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
foreach ($file in 'src/lib.rs','include/tinyasr.h','Cargo.toml','README.md','LICENSE') {
    if (!(Test-Path -LiteralPath (Join-Path $copy $file) -PathType Leaf)) { throw "Incomplete TinyASR source: $file" }
}
$manifest = Get-Content -Encoding UTF8 -LiteralPath (Join-Path $copy 'Cargo.toml')
$required = @{
    '[package]' = @('name = "tinyasr"','version = "0.1.0"','edition = "2024"','license = "Apache-2.0"')
    '[lib]' = @('crate-type = ["rlib", "staticlib"]')
    '[features]' = @('default = ["std"]','std = []','c-api = []')
    '[profile.release]' = @('opt-level = 3','lto = "thin"','codegen-units = 1','panic = "abort"')
}
foreach ($section in $required.Keys) {
    $table = ''
    $entries = foreach ($line in $manifest) {
        if ($line.Trim().StartsWith('[')) { $table = $line.Trim() }
        elseif ($table -ceq $section) { $line.Trim() }
    }
    foreach ($entry in $required[$section]) {
        if ($entries -cnotcontains $entry) { throw "Unexpected Cargo.toml: $section $entry" }
    }
}
$license = Get-Content -Raw -LiteralPath (Join-Path $copy 'LICENSE')
if (!$license -or $license -cnotmatch 'Apache License\s+Version 2\.0, January 2004') { throw 'Expected Apache-2.0' }
$licenseHash = (Get-FileHash -LiteralPath (Join-Path $copy 'LICENSE') -Algorithm SHA256).Hash.ToLowerInvariant()
$headerHash = (Get-FileHash -LiteralPath (Join-Path $copy 'include/tinyasr.h') -Algorithm SHA256).Hash.ToLowerInvariant()
if ($licenseHash -cne $pins.licenses.license_sha256 -or $headerHash -cne $pins.header_sha256) {
    throw 'TinyASR license or API header does not match the receipt inputs'
}
$header = Get-Content -Raw -LiteralPath (Join-Path $copy 'include/tinyasr.h')
$ffi = Get-Content -Encoding UTF8 -Raw -LiteralPath (Join-Path $copy 'src/ffi.rs')
$lib = Get-Content -Encoding UTF8 -Raw -LiteralPath (Join-Path $copy 'src/lib.rs')
if ($lib -cnotmatch 'pub fn version\(\) -> u32\s*\{\s*10\s*\}' -or
    $ffi -cnotmatch 'fn tinyasr_version\(\) -> u32\s*\{\s*crate::version\(\)\s*\}') { throw 'Expected API 10' }
foreach ($symbol in $exports) {
    if ($header -cnotmatch "(?m)^[a-z0-9_ *]+\b$symbol\s*\(" -or
        $ffi -cnotmatch ('(?m)^pub (?:unsafe )?extern "C" fn ' + $symbol + '\(')) {
        throw "Missing API declaration: $symbol"
    }
}
$flags = @('rustc','--lib','--release','--offline','--features','c-api','--crate-type','cdylib',
    '--target',$triple,'--target-dir',$target)
Push-Location -LiteralPath $copy
$baseline = if ($triple -ceq 'aarch64-apple-darwin') { 'generic' } else { 'x86-64' }
try {
    $env:CARGO_ENCODED_RUSTFLAGS = "-Ctarget-cpu=$baseline"
    cargo @flags | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'TinyASR cdylib build failed' }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $null
    Pop-Location
}
Assert-TinySource
$binary = Get-Item -LiteralPath (Join-Path $target "$triple/release/$library")
if ($binary.PSIsContainer -or !$binary.Length -or ($binary.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Invalid TinyASR cdylib'
}
# Read the export table without loading or executing the library.
$prefix = ''
switch -CaseSensitive ($triple) {
    'x86_64-pc-windows-msvc' {
        $symbols = & dumpbin.exe /NOLOGO /EXPORTS $binary.FullName
    }
    'x86_64-unknown-linux-gnu' {
        $symbols = & nm -D --defined-only --extern-only $binary.FullName
    }
    'aarch64-apple-darwin' {
        $symbols = & nm -gU $binary.FullName
        $prefix = '_'
    }
}
if ($LASTEXITCODE -ne 0 -or !$symbols) { throw 'Cannot inspect TinyASR exports' }
foreach ($symbol in $exports) {
    if (!($symbols -cmatch "\s$prefix$symbol\s*$")) { throw "Missing binary export: $symbol" }
}
[ordered]@{
    source = "dkaraush/tinyasr@$revision"
    compiler = $compiler
    cargo = $cargoVersion
    target = $triple
    encoded_rustflags = "-Ctarget-cpu=$baseline"
    api = $pins.api
    required_exports = $exports
    license = $pins.licenses.code_and_models
    license_sha256 = $licenseHash
    header_sha256 = $headerHash
    pins_sha256 = (Get-FileHash -LiteralPath $pinsFile -Algorithm SHA256).Hash.ToLowerInvariant()
    arguments = $flags
    library = $library
    bytes = $binary.Length
    sha256 = (Get-FileHash -LiteralPath $binary.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
} | ConvertTo-Json -Depth 4

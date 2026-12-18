# Checks that every DLL the engines import is shipped, provided by Windows, or installed by First Run:
# downloads the pinned archives with the app's own downloader into an empty root, then walks the import
# tables through setup/dll_imports.rs and platform/dll_imports.rs. Run after changing an engine/CUDA pin in setup.rs.
param(
    [Parameter(Mandatory = $true)][string]$StagingRoot
)
$ErrorActionPreference = 'Stop'
$test = 'dll_imports::tests::downloaded_runtime_can_be_loaded'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $listed = cargo test --locked -p speech-setup --lib $test -- --ignored --exact --list
    if ($LASTEXITCODE -ne 0) { throw "DLL import test listing failed (exit $LASTEXITCODE)" }
    $matches = @($listed | Where-Object { $_ -ceq "$($test): test" })
    if ($matches.Count -ne 1) {
        throw "Expected exactly one ignored DLL import test '$test'; found $($matches.Count)."
    }
    if (!(Test-Path -LiteralPath $StagingRoot -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $StagingRoot | Out-Null
    }
    $env:SPEECH_DLL_STAGING = (Resolve-Path -LiteralPath $StagingRoot).Path
    cargo test --locked -p speech-setup --lib $test -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw "DLL import check failed (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}

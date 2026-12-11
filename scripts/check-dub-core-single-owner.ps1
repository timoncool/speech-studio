$ErrorActionPreference = "Stop"

$tree = cargo tree -p speech-server --locked --prefix none --format "{p}"
if ($LASTEXITCODE -ne 0) {
    throw "cargo tree failed with exit code $LASTEXITCODE"
}
$corePackages = @($tree | Where-Object { $_ -match '^dub-core v' } | ForEach-Object { $_ -replace '\s+\(\*\)$', '' } | Sort-Object -Unique)
if ($corePackages.Count -ne 1) {
    throw "speech-server resolves $($corePackages.Count) dub-core packages ($($corePackages -join ', ')); runtime consumers must share one ONNX environment owner"
}
Write-Host "speech-server resolves exactly one dub-core package: $($corePackages[0])"
# Downloads the pinned archives into an empty root and checks their DLL imports in speech-setup.
param(
    [Parameter(Mandatory = $true)][string]$StagingRoot
)
$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $StagingRoot)) {
    New-Item -ItemType Directory -Path $StagingRoot -Force | Out-Null
}
$directory = Get-Item -LiteralPath $StagingRoot -Force
if (-not $directory.PSIsContainer -or $directory.PSProvider.Name -ne 'FileSystem' -or
    ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    (Get-ChildItem -LiteralPath $StagingRoot -Force | Select-Object -First 1)) {
    throw "DLL staging requires an isolated empty directory: $StagingRoot"
}
& (Join-Path $PSScriptRoot 'Invoke-SpeechSetupGate.ps1') -Gate Dll -StagingRoot $StagingRoot

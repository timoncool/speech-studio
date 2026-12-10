<#
Publish the signed component catalogue of Speech Studio.

  scripts/publish-components.ps1            # increment revision, sign and verify
  scripts/publish-components.ps1 -Revision 4  # publish with an explicit higher revision

The signer is the Speech Studio updater key: %USERPROFILE%\.tauri\speech-studio-updater.key and
.password beside it, or TAURI_SIGNING_PRIVATE_KEY(_PASSWORD). The secret is only passed to the
Tauri signer through its environment variables and is never printed.
#>
param([Nullable[long]]$Revision)
$ErrorActionPreference = 'Stop'

function Invoke-Native([string]$Failure, [scriptblock]$Command) {
    $ErrorActionPreference = 'Continue'
    & $Command 2>&1 | ForEach-Object { Write-Host "$_" }
    if ($LASTEXITCODE -ne 0) { throw "[ERROR] $Failure" }
}

function Test-FilePin([string]$Component, [string]$File, $Entry) {
    foreach ($name in 'url', 'sha256') {
        if ([string]::IsNullOrWhiteSpace([string]$Entry.$name)) { throw "[ERROR] ${Component}/${File}: $name is empty" }
    }
    if (-not ([string]$Entry.url).StartsWith('https://')) { throw "[ERROR] ${Component}/${File}: url is not HTTPS" }
    if (([string]$Entry.sha256) -notmatch '^[0-9a-fA-F]{64}$') { throw "[ERROR] ${Component}/${File}: SHA-256 is not 64 hex digits" }
    if ($null -eq $Entry.size -or [long]$Entry.size -lt 0) { throw "[ERROR] ${Component}/${File}: size is not a non-negative integer" }
    if ($null -ne $Entry.mirrors) {
        foreach ($mirror in @($Entry.mirrors)) {
            if (-not ([string]$mirror).StartsWith('https://')) { throw "[ERROR] ${Component}/${File}: mirror is not HTTPS" }
        }
    }
}

$root = Split-Path -Parent $PSScriptRoot
$relative = 'docs/components/1/components.json'
$catalogue = Join-Path $root $relative
$directory = Split-Path -Parent $catalogue
$keyFile = Join-Path $env:USERPROFILE '.tauri\speech-studio-updater.key'
if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY) -and (Test-Path $keyFile)) {
    $env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content -Raw $keyFile).Trim()
}
if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD) -and (Test-Path "$keyFile.password")) {
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = (Get-Content -Raw "$keyFile.password").Trim()
}
foreach ($name in 'TAURI_SIGNING_PRIVATE_KEY', 'TAURI_SIGNING_PRIVATE_KEY_PASSWORD') {
    if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($name))) { throw "[ERROR] $name is empty" }
}

$data = Get-Content -Raw -Encoding utf8 $catalogue | ConvertFrom-Json
if ([int]$data.schema -ne 1) { throw '[ERROR] components.json schema is not 1' }
if ($data.product -cne 'speech-studio') { throw '[ERROR] components.json product is not speech-studio' }
if ([long]$data.revision -lt 1) { throw '[ERROR] components.json revision is not positive' }
foreach ($property in $data.components.PSObject.Properties) {
    $entry = $property.Value
    if ($entry.url) {
        Test-FilePin $property.Name $property.Name $entry
    } elseif ($entry.files) {
        foreach ($file in $entry.files.PSObject.Properties) { Test-FilePin $property.Name $file.Name $file.Value }
    } else {
        throw "[ERROR] $($property.Name): neither a file pin nor a files table"
    }
}

$nextRevision = if ($null -ne $Revision) { [long]$Revision } else { [long]$data.revision + 1 }
if ($nextRevision -le [long]$data.revision) { throw "[ERROR] revision $nextRevision does not advance the embedded revision $($data.revision)" }
foreach ($url in @(
    'https://timoncool.github.io/speech-studio/components/1/components.json',
    "https://raw.githubusercontent.com/timoncool/speech-studio/main/$relative"
)) {
    try {
        $live = ConvertFrom-Json -InputObject (Invoke-WebRequest -Uri $url -Headers @{ 'Cache-Control' = 'no-cache' } -TimeoutSec 15 -UseBasicParsing).Content
        if ([long]$live.revision -ge $nextRevision) { throw "[ERROR] live catalogue at $url is already at revision $($live.revision)" }
    } catch {
        $status = $_.Exception.Response.StatusCode
        if ($null -eq $status -or [int]$status -ne 404) { throw }
    }
}

$work = Join-Path $directory ('.publish-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $next = Join-Path $work 'components.json'
    $data.revision = $nextRevision
    $data.updated_at = (Get-Date).ToString('yyyy-MM-dd')
    [IO.File]::WriteAllText($next, (($data | ConvertTo-Json -Depth 20) -replace "`r`n", "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
    Push-Location (Join-Path $root 'desktop')
    try { Invoke-Native 'signing failed' { npx tauri signer sign $next } } finally { Pop-Location }
    if (-not (Test-Path "$next.sig")) { throw '[ERROR] no signature was written' }
    Copy-Item $next $catalogue -Force
    Copy-Item "$next.sig" "$catalogue.sig" -Force
    Push-Location (Join-Path $root 'crates\speech-server')
    try { Invoke-Native 'the signed catalogue does not verify' { cargo test --lib components --quiet } }
    finally { Pop-Location }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Output "[OK] components.json revision $nextRevision signed; commit docs/components, and it is live once on main"

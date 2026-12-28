<#
Local release preparation: pass -InventoryPath, -InventorySha256, -TrustedSources
(a hashtable of reviewed provider filenames to SHA-256), and -Archives (local
files named by lowercase SHA-256). -Revision defaults to signed local revision + 1.
No upload. -DryRun validates the local sources and ZIPs only, without signing
or checking the channel. Supply an explicit revision for this offline check.
#>
param(
    [Nullable[uint64]]$Revision,
    [string]$InventoryPath,
    [string]$InventorySha256,
    [hashtable]$TrustedSources,
    [string]$Archives,
    [switch]$DryRun
)
if ($MyInvocation.InvocationName -eq '.' -or $ExecutionContext.SessionState.Module) { return }
$ErrorActionPreference = 'Stop'
if (!$InventoryPath -or $InventorySha256 -notmatch '^[a-f0-9]{64}\z' -or !$TrustedSources.Count -or !$Archives) {
    throw 'missing_reviewed_inputs'
}
. (Join-Path $PSScriptRoot 'component-publication.ps1')
$root = Split-Path -Parent $PSScriptRoot
$inputs = @{
    InventoryPath=$InventoryPath; InventorySha256=$InventorySha256; TrustedSources=$TrustedSources
    SourcesDirectory=(Join-Path $root 'distribution/components-src')
    TempRoot=[IO.Path]::GetTempPath()
    Archives=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Archives)
}
if ($DryRun) {
    if (!$Revision) { throw 'dry_run_requires_revision' }
    $null = New-PublicationDraft $inputs $Revision
    Write-Output '[OK] local sources and ZIPs checked; no client verification or signing'
    return
}
$operations = @{
    Fetch = {
        param($Index,$Path)
        $url = @(
            'https://timoncool.github.io/speech-studio/components/1/components.json'
            'https://raw.githubusercontent.com/timoncool/speech-studio/main/docs/components/1/components.json'
        )[$Index]
        try {
            foreach ($suffix in '','.sig') {
                Invoke-WebRequest -Uri "$url$suffix" -OutFile "$Path$suffix" -UseBasicParsing -MaximumRedirection 0 -TimeoutSec 15 -Headers @{'Cache-Control'='no-cache'}
            }
        } catch { throw 'channel_unavailable' }
    }
    Verify = {
        param($Phase,$Path,$Archives)
        Push-Location $root
        try {
            $env:SPEECH_PUBLICATION_PHASE = $Phase
            $env:SPEECH_PUBLICATION_PATH = $Path
            $env:SPEECH_PUBLICATION_ARCHIVES = $Archives
            $lines = cargo test --locked --offline -q -p speech-server --lib -- --exact components::publication::staged_pair --nocapture 2>$null
            if ($LASTEXITCODE -ne 0) { throw 'client_rejected_pair' }
            $lines | Where-Object { $_ -cmatch '^verified:' }
        } finally {
            $env:SPEECH_PUBLICATION_PATH = $null
            $env:SPEECH_PUBLICATION_PHASE = $null
            $env:SPEECH_PUBLICATION_ARCHIVES = $null
            Pop-Location
        }
    }
    Sign = {
        param($Path)
        $key = $env:TAURI_SIGNING_PRIVATE_KEY
        $password = $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD
        Push-Location (Join-Path $root 'desktop')
        try {
            $keyFile = Join-Path $env:USERPROFILE '.tauri\speech-studio-updater.key'
            if ([string]::IsNullOrWhiteSpace($key)) {
                $env:TAURI_SIGNING_PRIVATE_KEY = [IO.File]::ReadAllText($keyFile).Trim()
            }
            if ([string]::IsNullOrWhiteSpace($password)) {
                $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = [IO.File]::ReadAllText("$keyFile.password").Trim()
            }
            if (!$env:TAURI_SIGNING_PRIVATE_KEY -or !$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD) { throw 'empty_key' }
            npx --no-install tauri signer sign $Path *> $null
            if ($LASTEXITCODE -ne 0) { throw 'signer_failed' }
        } catch { throw 'signing_failed' }
        finally {
            $env:TAURI_SIGNING_PRIVATE_KEY = $key
            $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $password
            Pop-Location
        }
    }
}
$published = Invoke-ComponentPublication (Join-Path $root 'docs/components/1') $inputs $operations $Revision
Write-Output "[OK] components.json revision $published signed and verified locally"

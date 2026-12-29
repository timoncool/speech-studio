#requires -Version 5.1
param([string]$TargetDir = 'F:/AI/hf-work/speech-targets/jobs')

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repo = Split-Path -Parent $PSScriptRoot

function Read-UpgradeDocument([string]$Relative) {
    $path = Join-Path $repo $Relative
    if (![IO.File]::Exists($path)) { throw "unavailable: missing $Relative" }
    return ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($path))
}

if ($env:OS -ne 'Windows_NT' -or ![Environment]::Is64BitProcess) {
    throw 'unavailable: installed and portable checks require Windows x64'
}
$desktop = Read-UpgradeDocument 'desktop/src-tauri/tauri.conf.json'
$frontend = Read-UpgradeDocument 'frontend/package.json'
$seed = Read-UpgradeDocument 'docs/components/1/components.json'
$draft = Read-UpgradeDocument 'crates/speech-server/tests/fixtures/components/source-roundtrip.json'
foreach ($document in $seed,$draft) {
    if ($document.schema -ne 1 -or $document.product -cne 'speech-studio' -or $document.revision -lt 1) {
        throw 'invalid v1 catalogue'
    }
}
if (!$desktop.version -or !$frontend.version -or $draft.packages.format -ne 1) {
    throw 'unavailable: window versions or package schema'
}
foreach ($family in 'audio','tts','runtime','analysis','tools') {
    $source = Read-UpgradeDocument "distribution/components-src/$family.json"
    if ($source.format -ne 1 -or !$source.files.Count -or !$source.bindings.Count -or
        $family -cnotin $source.units.family) { throw "unavailable: $family registry" }
    $proofs = @{}
    foreach ($proof in $source.proofs) { $proofs.Add($proof.file_id, $proof) }
    foreach ($file in $source.files) {
        $proof = $proofs[$file.file_id]
        if (!$proof -or $file.bytes -le 0 -or $file.sha256 -cnotmatch '^[0-9a-f]{64}$' -or
            $proof.bytes -ne $file.bytes -or $proof.sha256 -cne $file.sha256 -or $proof.url -cne $file.url) {
            throw "invalid $family package proof"
        }
    }
    Write-Output "$family registry: $($source.files.Count) pins"
}
$voices = Join-Path $repo 'crates/speech-server/src/voices/voice_pack.tsv'
if (![IO.File]::Exists($voices) -or 'official-voices' -cnotin $draft.packages.units.unit_id) {
    throw 'unavailable: official voice manifest or fixture'
}
$pairs = @{}
foreach ($line in [IO.File]::ReadAllLines($voices)) {
    if ($line -cnotmatch '^([^\t/\\]+)\.(wav|lab|mp3|MP3|txt)\t[1-9][0-9]*\t[0-9a-f]{64}$') {
        throw 'invalid official voice pin'
    }
    if (!$pairs.ContainsKey($Matches[1])) { $pairs[$Matches[1]] = @{} }
    $pairs[$Matches[1]].Add(($Matches[2] -in 'wav','mp3'), $true)
}
if ($pairs.Count -ne 50 -or @($pairs.Values | Where-Object { $_.Count -ne 2 }).Count) {
    throw 'incomplete official voice pairs'
}
Write-Output "voices: $($pairs.Count) pairs; desktop $($desktop.version), frontend package $($frontend.version)"
$required = @(
    'installed_and_portable_offline_upgrade_matrix'
    'replay_real_publication_journal_before_between_and_after_replacements'
    'legacy_queue_and_partial_files_survive_both_profiles_and_second_open'
    'diagnostic_failure_never_copies_queue_or_channel_details'
    'legacy_v1_reads_the_same_windows_pins_without_package_support'
    'offline_reopen_and_signed_rollback_do_not_fetch_or_rewrite_the_program'
    'three_talkers_share_one_codec_per_quant'
    'fifo_drains_before_shared_codec_and_resumed_attempt'
    'legacy_and_unmanaged_pairs_are_not_spliced'
    'original_layout_and_unmanaged_server_keep_the_selected_backend'
    'only_missing_pairs_are_supplied_and_external_links_are_not_written'
    'oversized_pinned_repair_is_refused_before_spawn'
    'pause_cannot_win_after_final_verification'
    'one_changed_byte_breaks_the_signature'
)
$originalTemp = $env:TEMP
$originalTmp = $env:TMP
$sandbox = Join-Path $PSScriptRoot ("upgrade-" + [IO.Path]::GetRandomFileName())
[IO.Directory]::CreateDirectory($sandbox) | Out-Null
Push-Location -LiteralPath $repo
try {
    $env:TEMP = $sandbox
    $env:TMP = $sandbox
    $passed = @{}
    & cargo test --locked --offline --target-dir $TargetDir -p speech-server --lib -- components:: app::component_sessions:: app::downloads:: | ForEach-Object {
        if ($_ -cmatch '^test (?:[a-zA-Z_0-9]+::)+([a-zA-Z_0-9]+) \.\.\. ok$') {
            $passed[$Matches[1]] = $true
        } else {
            Write-Output $_
        }
    }
    if ($LASTEXITCODE -ne 0) { throw "upgrade suite failed: cargo exit $LASTEXITCODE" }
    foreach ($test in $required) {
        if (!$passed.ContainsKey($test)) { throw "unavailable: missing result for $test" }
    }
    Write-Output 'PASS: installed and portable offline fixtures only; no installer or live consumer run'
} finally {
    Pop-Location
    $env:TEMP = $originalTemp
    $env:TMP = $originalTmp
    $resolved = (Resolve-Path -LiteralPath $sandbox).ProviderPath
    if ((Split-Path -Parent $resolved) -ne $PSScriptRoot -or
        ((Get-Item -LiteralPath $resolved).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'unsafe sandbox path'
    }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}

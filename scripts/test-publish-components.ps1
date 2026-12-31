#requires -Version 5.1
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'component-publication.ps1')
Add-Type -AssemblyName System.IO.Compression
$tempRoot = [IO.Path]::GetTempPath()
$sandbox = Join-Path $tempRoot ([guid]::NewGuid().ToString())
$destination = Join-Path $sandbox 'channel'
$providersDir = Join-Path $sandbox 'providers'
$artifacts = Join-Path $sandbox 'archives'
$auditPath = Join-Path $sandbox 'audit.json'
$active = Join-Path $destination 'components.json'
$journal = Join-Path $destination '.publication-pending'
$fixture = Join-Path $PSScriptRoot '../crates/speech-server/tests/fixtures/components/source-roundtrip.json'
$settings = @{
    InventoryPath=$auditPath; SourcesDirectory=$providersDir; Archives=$artifacts; TrustedSources=@{}; TempRoot=$tempRoot
}
function Get-TestHash($Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Test-PublicationArchive($Mode, [string[]]$Declared, [string[]]$Names, $Reason='', $Fault='') {
    $path = Join-Path $sandbox 'source.zip'
    $stream = [IO.File]::Create($path)
    $zip = [IO.Compression.ZipArchive]::new($stream,'Create')
    try {
        foreach ($name in $Names) {
            $entry = $zip.CreateEntry($name)
            if ($name -eq 'LICENSE' -and $Fault -eq 'link') { $entry.ExternalAttributes = -1610612736 }
            if ($name -eq 'LICENSE' -and $Fault -eq 'reparse') { $entry.ExternalAttributes = 1024 }
            if ($name.EndsWith('/')) { continue }
            $payload = [Text.Encoding]::UTF8.GetBytes($name.Replace('\','/').Split('/')[-1])
            $part = $entry.Open()
            try { $part.Write($payload,0,$payload.Length) } finally { $part.Dispose() }
        }
    } finally { $zip.Dispose(); $stream.Dispose() }
    $file = @{extract=$Mode;bytes=[IO.FileInfo]::new($path).Length;sha256=Get-TestHash $path;contents=@()}
    foreach ($member in $Declared) {
        $payload = [Text.Encoding]::UTF8.GetBytes($member.Split('/')[-1])
        $file.contents += @{path=$member;bytes=$payload.Length;sha256=Get-PublicationHash ([IO.MemoryStream]::new($payload))}
    }
    if ($Fault -eq 'archive') { $file.sha256 = '0'*64 }
    if ($Fault -eq 'member') { $file.contents[0].sha256 = '0'*64 }
    if ($Fault -eq 'size') { $file.contents[0].bytes++ }
    try { Assert-PublicationZip $file $path }
    catch {
        if (!$Reason -or $_.Exception.Message -cne $Reason) { throw }
        return
    }
    if ($Reason) { throw "accepted $Mode archive: expected $Reason" }
}

function Set-TestInputs([string]$Scenario, $Legacy) {
    $sample = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($fixture))
    $audit = @{
        format='speech-studio-audit-v1-not-installable'; date='2026-12-01'; speech_commit=('a'*40)
        source='test'; catalogue=@{}; dub=@{}; schema_notes=@(); selective_tests=@(); non_filespec=@(); rows=@()
        counts=@{rows=2;bindings=2;common_rows=0;total_markers=2;platforms=@{
            windows=@{rows=2;files=2};linux=@{rows=0;files=0};macos=@{rows=0;files=0}
        }}
    }
    foreach ($unit in $sample.packages.units) {
        $id = $unit.unit_id
        $file = $sample.packages.files | Where-Object file_id -CEQ $id
        $release = $unit.releases[0]
        $build = $release.builds[0]
        $source = @{format=1;files=@($file);units=@($unit);bindings=@();proofs=@()}
        if ($file.extract -ceq 'none') {
            $source.extensions = @($id)
            if ($id -eq 'new-asr') {
                $file.url = 'https://example.org/Cohere-Transcribe-2-GGUF/model.gguf'
                if ($Scenario -eq 'unit') {
                    $unit.unit_id = $Legacy.id
                    $source.extensions = @($Legacy.id)
                    $file.path = $file.path.Replace($id,$Legacy.id)
                    $file.marker = $file.path
                }
            }
            if ($Scenario -eq 'cycle' -and $id -eq 'new-asr') {
                $build.needs = @(@{unit_id=$id;release_id=$release.release_id;abi=$release.abi})
            }
        } else {
            $temp = Join-Path $sandbox 'archive.zip'
            $stream = [IO.File]::Create($temp)
            $zip = [IO.Compression.ZipArchive]::new($stream,'Create')
            try {
                foreach ($member in $file.contents) {
                    $payload = [Text.Encoding]::UTF8.GetBytes($member.role)
                    $member.bytes = $payload.Length
                    $member.sha256 = Get-PublicationHash ([IO.MemoryStream]::new($payload))
                    if ($Scenario -eq 'missing' -and $member.role -eq 'ffprobe') { continue }
                    if ($Scenario -eq 'changed' -and $member.role -eq 'library') { $payload[0]++ }
                    $entry = $zip.CreateEntry($member.path)
                    if ($Scenario -eq 'link' -and $member.role -eq 'library') { $entry.ExternalAttributes = -1610612736 }
                    $part = $entry.Open()
                    try { $part.Write($payload,0,$payload.Length) } finally { $part.Dispose() }
                }
            } finally { $zip.Dispose(); $stream.Dispose() }
            $file.bytes = [IO.FileInfo]::new($temp).Length
            $file.sha256 = Get-TestHash $temp
            [IO.File]::Copy($temp,(Join-Path $artifacts $file.sha256),$true)
            if ($file.extract -eq 'tree' -and $Legacy) {
                switch ($Scenario) {
                    'alias' { $id = $Legacy.id }
                    'url' { $file.url = $Legacy.url }
                    'mirror' { $file | Add-Member -Force NoteProperty mirrors @($Legacy.url) }
                    'pin' { $file.sha256 = $Legacy.sha256; $file.bytes = $Legacy.size }
                }
            }
            $prefix = if ($file.root -eq 'runtime') { 'models/runtime' } else { 'tools' }
            $dest = "$prefix/$($file.path)"
            $audit.rows += @{
                id=$id;platform='windows';kind=$unit.kind;arch='x86_64';backend='cpu';line=1
                markers=@(@{rel="$prefix/$($file.marker)";expect=0});requirement='optional';family=$unit.family
                runtime_ids=@();static_schema1=$null;selection=@{};catalogue_policy=$null;env=@()
                dependency_hints=@();test='test';blockers=@();files_bytes=$file.bytes
                files=@(@{line=1;url=$file.url;dest_rel=$dest;size=$file.bytes;sha256=$file.sha256
                    extract=[Globalization.CultureInfo]::InvariantCulture.TextInfo.ToTitleCase($file.extract)
                    version='1';unit=$id;effective_schema1=$null;match='exact'})
            }
            $source.bindings = @(@{platform='windows';id=$id;dest_rel=$dest;alias="$id@windows";file_id=$file.file_id
                unit_id=$unit.unit_id;release_id=$release.release_id;variant=$build.variant})
        }
        if ($Scenario -ne 'blocked' -or $id -ne 'new-asr') {
            $source.proofs = @(@{file_id=$file.file_id;bytes=$file.bytes;sha256=$file.sha256;url=$file.url
                contents=$file.contents;marker=$file.marker})
        }
        $name = "$($unit.family).json"
        $providerPath = Join-Path $providersDir $name
        [IO.File]::WriteAllText($providerPath,(ConvertTo-Json $source -Depth 40))
        $settings.TrustedSources[$name] = Get-TestHash $providerPath
    }
    [IO.File]::WriteAllText($auditPath,(ConvertTo-Json $audit -Depth 40))
    $settings.InventorySha256 = Get-TestHash $auditPath
}

$state = @{fault='';signs=0;checks=0;trusted=@{}}
function Set-TestPair($Path,$Number,$Components=@{}) {
    [IO.File]::WriteAllText($Path,(ConvertTo-Json @{revision=$Number;components=$Components} -Depth 5))
    $state.trusted[(Get-TestHash $Path)] = "fixture-$Number"
    [IO.File]::WriteAllText("$Path.sig","fixture-$Number")
}
$mock = @{
    Fetch = {
        param($Index,$Path)
        if ($Index -eq 1 -and $state.fault -eq 'offline') { throw 'unavailable' }
        if ($Index -eq 1 -and $state.fault -eq 'stale') { Set-TestPair $Path 10 }
        else { Set-TestPair $Path 1 }
        if ($Index -eq 0 -and $state.fault -eq 'unsigned') { [IO.File]::WriteAllText("$Path.sig",'foreign') }
    }
    Sign = {
        param($Path)
        $state.signs++
        if ($state.fault -eq 'signer') { throw 'signer_failed' }
        $state.trusted[(Get-TestHash $Path)] = 'trusted'
        $token = if ($state.fault -eq 'foreign') { 'other' } else { 'trusted' }
        [IO.File]::WriteAllText("$Path.sig",$token)
    }
    Verify = {
        param($Phase,$Path)
        $data = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($Path))
        $hash = Get-TestHash $Path
        $sig = Get-PublicationHash ([IO.MemoryStream]::new())
        if ($Phase -ne 'draft') {
            if ($state.trusted[$hash] -cne [IO.File]::ReadAllText("$Path.sig")) { throw 'bad_signature' }
            $sig = Get-TestHash "$Path.sig"
        }
        if ($Phase -eq 'signed') {
            $state.checks++
            if ($state.fault -eq 'verifier') { throw 'verifier_failed' }
            if ($state.fault -eq 'tamper') { [IO.File]::AppendAllText($Path,' ') }
            if ($state.fault -eq 'tamper_sig') { [IO.File]::AppendAllText("$Path.sig",' ') }
        }
        "verified:$($data.revision):$($hash):$sig"
    }
    AfterJson = {
        if ($state.fault -eq 'between') { throw 'between_replacements' }
    }
}
function Assert-Refusal($Fault,$Reason,[uint64]$Number=9) {
    $state.fault = $Fault
    $before = (Get-TestHash $active) + (Get-TestHash "$active.sig")
    $count = $state.signs
    try { Invoke-ComponentPublication $destination $settings $mock $Number }
    catch {
        if (!$_.Exception.Message.Contains($Reason)) { throw }
        if ($before -cne ((Get-TestHash $active) + (Get-TestHash "$active.sig"))) { throw 'pair changed' }
        if ($Fault -notin 'signer','foreign','verifier','tamper','tamper_sig','between' -and $state.signs -ne $count) {
            throw 'unexpected signer'
        }
        Write-Output "[OK] $Fault rejected: $Reason"
        return
    } finally { $state.fault = '' }
    throw "accepted $Fault"
}
[void][IO.Directory]::CreateDirectory($sandbox)
try {
    foreach ($folder in $destination,$providersDir,$artifacts) { [void][IO.Directory]::CreateDirectory($folder) }
    $dll = 'cudart64_13.dll'
    $wheel = @('nvidia/',"nvidia/cu13/bin/x86_64/$dll",'LICENSE','include/cuda.h','cuda.dist-info/RECORD',"lib/STUBS/$dll")
    Test-PublicationArchive libs $dll $wheel
    Test-PublicationArchive libs "nvidia/cu13/bin/x86_64/$dll" $wheel
    Test-PublicationArchive libs "nvidia/cu13/bin/x86_64/$dll" "other/$dll" unexpected_member
    Test-PublicationArchive libs 'cufft64_12.dll' 'libcufft-windows-x86_64-12.4.0.43-archive\bin\x64\cufft64_12.dll'
    $linux = 'nvidia/cu13/lib/libcurand.so.10'
    Test-PublicationArchive libs 'libcurand.so.10' @($linux,'lib/stubs/other.so','README')
    Test-PublicationArchive libs 'libcurand.so.10' @($linux,'lib/other.so') unexpected_member
    Test-PublicationArchive libs $dll "stubs/$dll" missing_member
    Test-PublicationArchive libs $dll ($wheel + 'extra.DLL') unexpected_member
    Test-PublicationArchive libs $dll ($wheel + "other/$dll") unexpected_member
    Test-PublicationArchive libs $dll ($wheel + 'license') duplicate_entry
    Test-PublicationArchive libs $dll ($wheel + 'include\cuda.h') duplicate_entry
    Test-PublicationArchive libs $dll ($wheel + 'include') path_conflict
    Test-PublicationArchive libs $dll ($wheel + 'LICENSE/file') path_conflict
    foreach ($unsafe in '../note','lib\..\note','/note','C:\note','note:stream','lib//note','NUL.txt') {
        Test-PublicationArchive libs $dll ($wheel + $unsafe) unsafe_entry
    }
    Test-PublicationArchive libs $dll $wheel unexpected_member link
    Test-PublicationArchive libs $dll $wheel unsafe_entry reparse
    Test-PublicationArchive libs $dll $wheel archive_pin_mismatch archive
    Test-PublicationArchive libs $dll $wheel member_mismatch member
    Test-PublicationArchive libs $dll $wheel member_mismatch size
    Test-PublicationArchive flat @('server.exe','core.dll') @('release/server.exe','release/core.dll')
    Test-PublicationArchive flat 'release/server.exe' 'release/server.exe'
    Test-PublicationArchive flat 'release/server.exe' 'other/server.exe' unexpected_member
    Test-PublicationArchive flat 'server.exe' @('release/server.exe','README') unexpected_member
    Test-PublicationArchive flat 'server.exe' @('a/server.exe','b/server.exe') unexpected_member
    Test-PublicationArchive tree 'lib/core.dll' @('lib/','lib/core.dll')
    Test-PublicationArchive tree 'lib/core.dll' 'other/core.dll' unexpected_member
    $tools = @('video/ffmpeg.exe','probe/ffprobe.exe')
    Test-PublicationArchive pick $tools ($tools + 'bin/ffplay.exe')
    Test-PublicationArchive pick $tools ($tools + 'bin/ffmpeg.exe') unexpected_member
    Write-Output '[OK] local Libs, Flat, Tree and Pick archives'
    $oldComponents = @{}
    $legacyArchives = @(
        @{id='transcribe-engine';backend='cuda13';size=131057853;sha256='82d5a570f3413ab6621aa4fa71662095ec0d0724630a67bf7a7ed01b7e291121'}
        @{id='transcribe-engine-cpu';backend='cpu';size=4632963;sha256='ca1588e239fde0d7159d9f24e08187591c42d570ed72f753fc64640631145e5f'}
        @{id='transcribe-engine-vulkan';backend='vulkan';size=18821488;sha256='80dbf642c1912959e3bde8f22d2d9f4ef5ef866727627f6fc84d4344376fdf2c'}
    )
    foreach ($legacy in $legacyArchives) {
        $legacy.url = "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.2.1/transcribe-windows-$($legacy.backend)-x64.zip"
        $oldComponents["$($legacy.id)@windows"] = @{url=$legacy.url;size=$legacy.size;sha256=$legacy.sha256;mirrors=@()}
    }
    Set-TestPair $active 1 $oldComponents
    foreach ($legacy in $legacyArchives) {
        foreach ($case in 'unit','alias','url','mirror','pin') {
            Set-TestInputs $case $legacy
            $reason = switch ($case) { 'mirror' { 'url' } 'pin' { 'file' } default { $case } }
            Assert-Refusal "$($legacy.backend)-$case" "retired_transcribe_$reason" 7
        }
    }
    Set-TestInputs 'valid'
    if ((Invoke-ComponentPublication $destination $settings $mock 7) -ne 7 -or
        (Invoke-ComponentPublication $destination $settings $mock) -ne 8 -or $state.checks -ne 2) { throw 'repeat failed' }
    $result = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($active))
    if ($result.revision -ne 8 -or $result.packages.units.Count -ne 4) { throw 'wrong candidate' }
    Write-Output '[OK] strict Tree + Pick + extensions; revisions 7, 8'
    Assert-Refusal local revision_not_newer 8
    Assert-Refusal stale revision_not_newer
    Assert-Refusal offline unavailable
    Assert-Refusal unsigned bad_signature
    Assert-Refusal signer signer_failed
    Assert-Refusal foreign bad_signature
    Assert-Refusal verifier verifier_failed
    Assert-Refusal tamper bytes_changed
    Assert-Refusal tamper_sig bytes_changed
    Assert-Refusal between between_replacements
    $lock = [IO.File]::Open((Join-Path $destination '.publication-lock'),'OpenOrCreate','ReadWrite','None')
    try { Assert-Refusal busy '.publication-lock' } finally { $lock.Dispose() }
    $settings.TrustedSources['analysis.json'] = '0'*64
    Assert-Refusal untrusted untrusted_sources
    foreach ($case in @(@('missing','missing_member'),@('changed','member_mismatch'),@('cycle','dependency_cycle'),
        @('blocked','strict_blockers'),@('link','unexpected_member'))) {
        Set-TestInputs $case[0]
        Assert-Refusal $case[0] $case[1]
    }
    $saved = Get-TestHash $active
    [void][IO.Directory]::CreateDirectory($journal)
    [IO.File]::Copy($active,(Join-Path $journal 'components.json'))
    [IO.File]::Copy("$active.sig",(Join-Path $journal 'components.json.sig'))
    [IO.File]::WriteAllText($active,'interrupted')
    $held = [IO.File]::OpenRead($active)
    try { Assert-Refusal recovery_locked 'Replace' } finally { $held.Dispose() }
    if (![IO.Directory]::Exists($journal)) { throw 'backup lost' }
    try { Invoke-ComponentPublication $destination $settings $mock 8; throw 'accepted stale' }
    catch { if ($_.Exception.Message -ne 'revision_not_newer') { throw } }
    if ((Get-TestHash $active) -ne $saved -or [IO.Directory]::Exists($journal)) { throw 'recovery failed' }
    Assert-Refusal recovered revision_not_newer 8
    [IO.File]::Delete("$active.sig")
    try { Invoke-ComponentPublication $destination $settings $mock 9; throw 'accepted partial' }
    catch { if ($_.Exception.Message -ne 'invalid_publication_file') { throw } }
    Write-Output '[OK] crash recovery, repeat and incomplete previous pair'
} finally {
    if ([IO.Path]::GetDirectoryName($sandbox) -ne $tempRoot.TrimEnd('\','/')) { throw 'unsafe cleanup' }
    [IO.Directory]::Delete($sandbox,$true)
}

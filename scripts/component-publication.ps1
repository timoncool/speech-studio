#requires -Version 5.1

function Get-PublicationHash([IO.Stream]$Stream, [Nullable[uint64]]$ExpectedSize) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        if ($null -eq $ExpectedSize) { $hash = $sha.ComputeHash($Stream) }
        else {
            $buffer = [byte[]]::new(65536)
            $total = 0L
            while (($count = $Stream.Read($buffer,0,$buffer.Length)) -gt 0) {
                $total += $count
                if ($total -gt $ExpectedSize) { throw 'member_size' }
                [void]$sha.TransformBlock($buffer,0,$count,$buffer,0)
            }
            if ($total -ne $ExpectedSize) { throw 'member_size' }
            [void]$sha.TransformFinalBlock($buffer,0,0)
            $hash = $sha.Hash
        }
        return [BitConverter]::ToString($hash).Replace('-','').ToLowerInvariant()
    }
    finally { $sha.Dispose() }
}

function Read-PublicationFile([string]$Path) {
    $info = [IO.FileInfo]::new($Path)
    if (!$info.Exists -or !$info.Length -or $info.Length -gt 4194304 -or
        ($info.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'invalid_publication_file' }
    return ,([IO.File]::ReadAllBytes($Path))
}

function Write-PublicationFile([string]$Path, [byte[]]$Bytes) {
    $stream = [IO.File]::Open($Path,'CreateNew','Write','None')
    try {
        $stream.Write($Bytes,0,$Bytes.Length)
        $stream.Flush($true)
    } finally { $stream.Dispose() }
}

function Assert-PublicationZip($File, [string]$Path) {
    Add-Type -AssemblyName System.IO.Compression
    $expected = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
    foreach ($member in $File.contents) { $expected.Add($member.path,$member) }
    $stream = [IO.File]::OpenRead($Path)
    try {
        if ($stream.Length -ne $File.bytes -or (Get-PublicationHash $stream) -cne $File.sha256) {
            throw 'archive_pin_mismatch'
        }
        $stream.Position = 0
        $zip = [IO.Compression.ZipArchive]::new($stream,[IO.Compression.ZipArchiveMode]::Read)
        try {
            foreach ($entry in $zip.Entries) {
                $type = ($entry.ExternalAttributes -shr 16) -band 0xf000
                if ($null -eq $entry.ExternalAttributes -or ($entry.ExternalAttributes -band 1024)) { throw 'unsafe_entry' }
                if ($entry.FullName.EndsWith('/')) {
                    if ($type -notin 0,0x4000 -or $entry.Length -or
                        !($File.contents | Where-Object { $_.path.StartsWith($entry.FullName,[StringComparison]::Ordinal) })) {
                        throw 'unexpected_directory'
                    }
                    continue
                }
                if ($type -notin 0,0x8000 -or !$expected.ContainsKey($entry.FullName)) { throw 'unexpected_member' }
                $member = $expected[$entry.FullName]
                [void]$expected.Remove($entry.FullName)
                $part = $entry.Open()
                try {
                    if ($entry.Length -ne $member.bytes -or (Get-PublicationHash $part $member.bytes) -cne $member.sha256) {
                        throw 'member_mismatch'
                    }
                } finally { $part.Dispose() }
            }
            if ($expected.Count) { throw 'missing_member' }
        } finally { $zip.Dispose() }
    } finally { $stream.Dispose() }
}

function New-PublicationDraft($Inputs, [uint64]$Number) {
    $output = Join-Path $Inputs.TempRoot ([guid]::NewGuid().ToString())
    $options = @{
        InventoryPath=$Inputs.InventoryPath; InventorySha256=$Inputs.InventorySha256
        SourcesDirectory=$Inputs.SourcesDirectory; OutputDirectory=$output
        Revision=$Number; UpdatedAt=[datetime]::UtcNow.ToString('yyyy-MM-dd',[Globalization.CultureInfo]::InvariantCulture)
        Strict=$true
    }
    [void][IO.Directory]::CreateDirectory($output)
    try {
        . (Join-Path $PSScriptRoot 'component-sources.ps1') @options | Out-Null
        $providers = $report.provenance.sources
        if (!$providers.Count -or $providers.Count -ne $Inputs.TrustedSources.Count) { throw 'untrusted_sources' }
        foreach ($name in $providers.Keys) {
            if ($providers[$name] -cne $Inputs.TrustedSources[$name]) { throw 'untrusted_sources' }
        }
        $draft = $documents['components.draft.json']
        if (!$draft.packages.units.Count -or !$draft.packages.files.Count -or $report.blocked -or $report.issues.Count) {
            throw 'incomplete_catalogue'
        }
        $bytes = Read-PublicationFile (Join-Path $output 'components.draft.json')
        $expected = (ConvertTo-Json -InputObject $draft -Depth 64 -WarningAction Stop).Replace("`r`n","`n") + "`n"
        if (!([Text.UTF8Encoding]::new($false,$true).GetString($bytes)).Equals($expected)) { throw 'draft_changed' }
        foreach ($file in $draft.packages.files) {
            if ($file.extract -ceq 'none') { continue }
            $archive = Get-LocalPath ([IO.Path]::Combine($Inputs.Archives,$file.sha256))
            if (![IO.File]::Exists($archive)) { throw 'missing_archive' }
            if ($file.path.EndsWith('.zip') -or $file.path.EndsWith('.whl')) {
                Assert-PublicationZip $file $archive
            }
        }
        return ,$bytes
    } finally { [IO.Directory]::Delete($output,$true) }
}

function Get-PublicationReceipt($Operations, $Phase, $Path, $Archives) {
    $bytes = Read-PublicationFile $Path
    $signature = [byte[]]@()
    if ($Phase -ne 'draft') { $signature = Read-PublicationFile "$Path.sig" }
    $jsonHash = Get-PublicationHash ([IO.MemoryStream]::new($bytes))
    $sigHash = Get-PublicationHash ([IO.MemoryStream]::new($signature))
    $receipt = @(& $Operations.Verify $Phase $Path $Archives)
    if ($receipt.Count -ne 1 -or $receipt[0] -cnotmatch "^verified:([1-9][0-9]*):$($jsonHash):$sigHash\z") {
        throw 'client_verification_failed'
    }
    return @{ Revision=[uint64]$Matches[1]; Json=$bytes; Signature=$signature }
}

function Assert-PublicationBytes($Path, [byte[]]$Expected) {
    if (![Linq.Enumerable]::SequenceEqual([byte[]](Read-PublicationFile $Path),$Expected)) { throw 'bytes_changed' }
}

function Set-PublicationPart($Path, $Bytes, $Work) {
    $temp = Join-Path $Work ([guid]::NewGuid().ToString())
    Write-PublicationFile $temp $Bytes
    if ([IO.File]::Exists($Path)) { [IO.File]::Replace($temp,$Path,"$temp.old",$true) }
    else { [IO.File]::Move($temp,$Path) }
}

function Restore-Publication($Pending, $Target, $Work, $Operations, $Archives) {
    if (![IO.Directory]::Exists($Pending)) { return }
    if ([IO.File]::GetAttributes($Pending) -band [IO.FileAttributes]::ReparsePoint) { throw 'linked_journal' }
    $backup = Get-PublicationReceipt $Operations previous (Join-Path $Pending 'components.json') $Archives
    Set-PublicationPart $Target $backup.Json $Work
    Set-PublicationPart "$Target.sig" $backup.Signature $Work
    Assert-PublicationBytes $Target $backup.Json
    Assert-PublicationBytes "$Target.sig" $backup.Signature
    [IO.Directory]::Move($Pending,(Join-Path $Work 'restored'))
}

function Invoke-ComponentPublication($Directory, $Inputs, $Operations, [Nullable[uint64]]$Revision) {
    $ErrorActionPreference = 'Stop'
    $target = Join-Path $Directory 'components.json'
    $pending = Join-Path $Directory '.publication-pending'
    $work = Join-Path $Directory ('.publish-' + [guid]::NewGuid())
    $writer = [IO.FileStream]::new((Join-Path $Directory '.publication-lock'),[IO.FileMode]::OpenOrCreate,
        [IO.FileAccess]::ReadWrite,[IO.FileShare]::None,1,[IO.FileOptions]::DeleteOnClose)
    try {
        [void][IO.Directory]::CreateDirectory($work)
        try {
            Restore-Publication $pending $target $work $Operations $Inputs.Archives
            $previous = Get-PublicationReceipt $Operations previous $target $Inputs.Archives
            if ($null -eq $Revision) { $Revision = [uint64]([decimal]$previous.Revision + 1) }
            if ($Revision -le $previous.Revision) { throw 'revision_not_newer' }
            foreach ($index in 0,1) {
                $remote = Join-Path $work "remote$index.json"
                & $Operations.Fetch $index $remote | Out-Null
                $live = Get-PublicationReceipt $Operations previous $remote $Inputs.Archives
                if ($Revision -le $live.Revision) { throw 'revision_not_newer' }
            }
            $next = Join-Path $work 'components.json'
            $bytes = New-PublicationDraft $Inputs $Revision
            Write-PublicationFile $next $bytes
            $draft = Get-PublicationReceipt $Operations draft $next $Inputs.Archives
            if ($draft.Revision -ne $Revision) { throw 'draft_revision' }
            Assert-PublicationBytes $next $bytes
            & $Operations.Sign $next | Out-Null
            $signed = Get-PublicationReceipt $Operations signed $next $Inputs.Archives
            if ($signed.Revision -ne $Revision -or ![Linq.Enumerable]::SequenceEqual($bytes,$signed.Json)) {
                throw 'signed_draft_changed'
            }
            $backup = Join-Path $work 'backup'
            [void][IO.Directory]::CreateDirectory($backup)
            Write-PublicationFile (Join-Path $backup 'components.json') $previous.Json
            Write-PublicationFile (Join-Path $backup 'components.json.sig') $previous.Signature
            Assert-PublicationBytes $target $previous.Json
            Assert-PublicationBytes "$target.sig" $previous.Signature
            Assert-PublicationBytes $next $signed.Json
            Assert-PublicationBytes "$next.sig" $signed.Signature
            # Only this directory rename arms rollback. Never consume its files during recovery.
            [IO.Directory]::Move($backup,$pending)
            try {
                Set-PublicationPart $target $signed.Json $work
                if ($Operations.AfterJson) { & $Operations.AfterJson }
                Set-PublicationPart "$target.sig" $signed.Signature $work
                Assert-PublicationBytes $target $signed.Json
                Assert-PublicationBytes "$target.sig" $signed.Signature
                [IO.Directory]::Move($pending,(Join-Path $work 'committed'))
            } catch {
                Restore-Publication $pending $target $work $Operations $Inputs.Archives
                throw
            }
            return $Revision
        } finally { [IO.Directory]::Delete($work,$true) }
    } finally { $writer.Dispose() }
}

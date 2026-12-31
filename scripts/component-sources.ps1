#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$InventoryPath,
    [Parameter(Mandatory)][string]$InventorySha256,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [Parameter(Mandatory)][uint64]$Revision,
    [Parameter(Mandatory)][string]$UpdatedAt,
    [string]$SourcesDirectory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'distribution/components-src'),
    [switch]$Strict
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.Serialization
$platforms = 'windows','linux','macos'
$tinyAsrInitial = @{
    'tinyasr-ar' = @{bytes=52739904; sha256='f3b8db32a5f046f25a0fd754f1e303b42ca83bff40f8661c6e823fdb74c17b49'}
    'tinyasr-en-es-it-pt' = @{bytes=41330560; sha256='8542dcf93d0c1624d62c5489fe24d39032d8e7bc4675177db93003bd9cf607f8'}
    'tinyasr-en-fa' = @{bytes=38902272; sha256='b34547b93fa0729f698903958c410b41998d947e6802d1789e52036c8b2072a0'}
    'tinyasr-en-km' = @{bytes=38901408; sha256='55c39f65a9bcc55ebf64559169bb92c9b383f755a841052d84c2ace4dd301ff8'}
    'tinyasr-en-ru-uk' = @{bytes=42735040; sha256='fa6d7c140a25c94cab5e18c03753485dd247c9e77c0331978b0a4a6e646ae3ae'}
    'tinyasr-fr-de' = @{bytes=41426176; sha256='531bbff59b48f747bf30f3771423a16185d7aa09894966d718e95b6b51aa4efc'}
    'tinyasr-hi-mr-ur' = @{bytes=47654208; sha256='eaef8e1b6789168ac1a7a1386e279f655171438afe8d6eef29d13e1f0b882702'}
    'tinyasr-id-ms' = @{bytes=41434144; sha256='92f10269287fd6865509cabdaedeb6cbe336b3406f8a9a8a9c1d881c4bc42c30'}
    'tinyasr-pl-cs-sk' = @{bytes=44258432; sha256='dfd66eded3eb4d62a2a9ea92a26bad637c7dddc5e76f7b69ea75756ba0d9425f'}
    'tinyasr-tr-az' = @{bytes=41433760; sha256='d08f2d4c7c0fca0d816406f7fb4496f8bee32df1119bf405334b7c1e4b2d2079'}
    'tinyasr-uz' = @{bytes=43682912; sha256='db1e2ab23bf50f22837b8acb0e3c2ea97d41a10f71ec868f00b2465deff0ccd0'}
    'tinyasr-zh' = @{bytes=54968032; sha256='454eea47ce2dbbc803755cb979039c7aabccea8b41b76838354320cc6c434f7d'}
}
$sourceNames = 'analysis.json','audio.json','runtime.json','tools.json','tts.json','voices.json'
$roots = @{models='models'; tools='tools'; runtime='models/runtime'; voice='models/voices'; training='models/training'}

function Get-LocalPath([string]$Path) {
    if ($Path -match '^[\\/]{2}|(^|[\\/])\.\.([\\/]|$)|[^\\/]\.[\\/]| [\\/]|[ .]\z|~[0-9]' -or
        ($Path -replace '^[a-zA-Z]:[\\/]', '') -match ':') { throw 'unsafe_local_path' }
    $full = [IO.DirectoryInfo]::new([IO.Path]::Combine($PWD.ProviderPath, $Path)).FullName
    if ($full.Length -gt [IO.Path]::GetPathRoot($full).Length) { $full = $full.TrimEnd([char[]]'\/') }
    if ($full -match '^[\\/]{2}' -or [IO.DriveInfo]::new([IO.Path]::GetPathRoot($full)).DriveType -eq 'Network') {
        throw 'nonlocal_path'
    }
    for ($item = [IO.DirectoryInfo]::new($full); $null -ne $item; $item = $item.Parent) {
        if ($null -ne $item.LinkTarget -or
            ($item.Attributes -ne -1 -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
            throw 'linked_path'
        }
    }
    return $full
}

function Test-InDirectory([string]$Child, [string]$Parent) {
    $prefix = $Parent
    if (!$prefix.EndsWith([string][IO.Path]::DirectorySeparatorChar)) { $prefix += [IO.Path]::DirectorySeparatorChar }
    return $Child.Equals($Parent, [StringComparison]::OrdinalIgnoreCase) -or
        $Child.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)
}

function Assert-OutputDirectory([string]$Directory, [string]$InputFile, [string]$Sources) {
    $docs = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../docs/components'))
    if ((Test-InDirectory $Directory ([IO.Path]::GetDirectoryName($InputFile))) -or
        (Test-InDirectory $Directory $Sources) -or (Test-InDirectory $Directory $docs) -or
        (Test-InDirectory $InputFile $Directory) -or (Test-InDirectory $Sources $Directory) -or
        $Directory -match '(^|[\\/])(docs[\\/]components|models|tools|runtime|voice|training)([\\/]|$)' -or
        [IO.File]::Exists($Sources)) {
        throw 'output_not_separate'
    }
    for ($parent = [IO.DirectoryInfo]::new($Directory); $null -ne $parent; $parent = $parent.Parent) {
        foreach ($marker in 'models/active.json','speech-studio.exe','speech-server.exe','speech-studio','speech-server') {
            if ([IO.File]::Exists([IO.Path]::Combine($parent.FullName, $marker))) { throw 'installation_directory' }
        }
    }
}

function Write-Results([string]$Directory, $Documents) {
    [void][IO.Directory]::CreateDirectory($Directory)
    $pending = [Collections.Generic.List[object]]::new()
    $completed = $false
    try {
        foreach ($name in $Documents.Keys) {
            $target = Get-LocalPath ([IO.Path]::Combine($Directory, $name))
            if (Test-Path -LiteralPath $target) {
                $item = Get-Item -LiteralPath $target -Force
                if ($item.PSIsContainer -or $item.IsReadOnly) { throw 'output_not_writable' }
            }
            $stage = [IO.Path]::Combine($Directory, [IO.Path]::GetRandomFileName())
            $stream = [IO.File]::Open($stage, 'CreateNew', 'Write', 'None')
            $pending.Add(@{ stage=$stage; target=$target; backup=$null; installed=$false })
            try {
                $json = ConvertTo-Json -InputObject $Documents[$name] -Depth 64 -WarningAction Stop
                $bytes = [Text.Encoding]::UTF8.GetBytes(($json.Replace("`r`n","`n") + "`n"))
                $stream.Write($bytes, 0, $bytes.Length)
            } finally { $stream.Dispose() }
        }
        foreach ($entry in $pending) {
            if ([IO.File]::Exists($entry.target)) {
                $backup = $entry.stage + '.previous'
                [IO.File]::Move($entry.target, $backup)
                $entry.backup = $backup
            }
            [IO.File]::Move($entry.stage, $entry.target)
            $entry.installed = $true
        }
        $completed = $true
    } finally {
        foreach ($entry in $pending) {
            if (!$completed -and $entry.installed) { [IO.File]::Delete($entry.target) }
            if ($entry.backup) {
                if ($completed) { [IO.File]::Delete($entry.backup) }
                else { [IO.File]::Move($entry.backup, $entry.target) }
            }
            if (!$entry.installed) { [IO.File]::Delete($entry.stage) }
        }
    }
}

function Get-Digest([byte[]]$Bytes) {
    $algorithm = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($algorithm.ComputeHash($Bytes)).Replace('-','').ToLowerInvariant() }
    finally { $algorithm.Dispose() }
}

function New-Index {
    return [Collections.Generic.SortedDictionary[string,object]]::new([StringComparer]::Ordinal)
}

function New-ReasonSet {
    return ,([Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal))
}

function Convert-JsonElement([Xml.XmlElement]$Element) {
    switch ($Element.GetAttribute('type')) {
        Object {
            if ($Element.HasAttribute('__type')) { throw 'unknown_field' }
            $map = [Collections.Specialized.OrderedDictionary]::new([StringComparer]::Ordinal)
            foreach ($field in $Element.psbase.ChildNodes) {
                $name = if ($field.HasAttribute('item')) { $field.GetAttribute('item') } else { $field.psbase.LocalName }
                if ($map.Contains($name)) { throw 'duplicate_json_field' }
                $map.Add($name, (Convert-JsonElement $field))
            }
            return $map
        }
        Array { return ,@(foreach ($part in $Element.psbase.ChildNodes) { Convert-JsonElement $part }) }
        Number {
            [uint64]$number = 0
            if ($Element.InnerText -cmatch '^[0-9]+$' -and [uint64]::TryParse($Element.InnerText,[ref]$number)) { return $number }
            return [double]::Parse($Element.InnerText,[Globalization.CultureInfo]::InvariantCulture)
        }
        String { return $Element.InnerText }
        Boolean { return [bool]::Parse($Element.InnerText) }
        Null { return $null }
    }
}

function Read-Document([string]$Path, [string]$Digest) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    if ($Digest -and (Get-Digest $bytes) -cne $Digest) { throw 'inventory_digest_mismatch' }
    return Convert-Document $bytes
}

function Convert-Document([byte[]]$Bytes) {
    try {
        $quota = [Xml.XmlDictionaryReaderQuotas]::new()
        $quota.MaxDepth = 64
        $reader = [Runtime.Serialization.Json.JsonReaderWriterFactory]::CreateJsonReader($Bytes,$quota)
        try {
            $doc = [Xml.XmlDocument]::new()
            $doc.PreserveWhitespace = $true
            $doc.Load($reader)
            return Convert-JsonElement $doc.DocumentElement
        } finally { $reader.Close() }
    } catch { throw 'invalid_json_or_duplicate_field' }
}

function Assert-Fields($Object, [string]$Required, [string]$Optional = '', [switch]$Open) {
    if ($Object -isnot [Collections.IDictionary]) { throw 'expected_object' }
    $names = $Required.Split(' ')
    foreach ($name in $names) {
        if (!$Object.Contains($name)) { throw "missing_field:$name" }
    }
    if (!$Open) {
        $allowed = $names + $Optional.Split(' ')
        foreach ($name in $Object.psbase.Keys) {
            if (!$name -or $name -cnotin $allowed) { throw 'unknown_field' }
        }
    }
}

function Assert-Arrays($Object, [string]$Names) {
    foreach ($name in $Names.Split(' ')) {
        if ($Object[$name] -isnot [array]) { throw "expected_array:$name" }
    }
}

function Assert-Id($Value) {
    if ($Value -isnot [string] -or $Value -cnotmatch '^[a-z0-9][a-z0-9._-]{0,95}\z' -or
        $Value.EndsWith('.') -or $Value.Contains('..')) { throw 'bad_id' }
}

function Assert-Text($Value) {
    if ($Value -isnot [string] -or !$Value.Length -or $Value.Trim() -cne $Value -or
        $Value -match '\p{Cc}') { throw 'bad_text' }
}

function Assert-Relative($Value, [switch]$InventoryFile, [switch]$VoiceMember) {
    if ($Value -isnot [string]) { throw 'bad_path' }
    $segments = $Value.Split('/')
    for ($index = 0; $index -lt $segments.Length; $index++) {
        $piece = $segments[$index]
        if ($InventoryFile -and $index -eq $segments.Length - 1 -and $piece.Equals('.gitattributes')) { continue }
        if ($piece -match '^[. ]|[. ]\z' -or
            $piece -match '^(con|prn|aux|nul|com[0-9]|lpt[0-9]) *(\.|$)') { throw 'bad_path' }
        if ($VoiceMember -and $piece -cmatch '^[\p{L}\p{M}0-9._ +()-]{1,255}\z') { continue }
        if ($piece -cnotmatch '^[A-Za-z0-9._ +()-]{1,255}\z') { throw 'bad_path' }
    }
}

function Add-Destination($Index, $Path, [switch]$InventoryFile, [switch]$Installed) {
    Assert-Relative $Path -InventoryFile:$InventoryFile
    if ($Installed -and $Path -match '^models/active\.json(/|$)|\.(part(\.done)?|json\.tmp)(/|$)') { throw 'bad_path' }
    $key = $Path.ToLowerInvariant()
    for ($pos = $key.IndexOf('/'); $pos -ge 0; $pos = $key.IndexOf('/', $pos+1)) {
        $parent = $key.Substring(0,$pos)
        if ($Index[$parent] -eq 'file') { throw 'destination_conflict' }
        $Index[$parent] = 'directory'
    }
    if ($Index.ContainsKey($key)) { throw 'destination_conflict' }
    $Index[$key] = 'file'
}

function Test-Hash($Value) {
    return $Value -is [string] -and $Value -cmatch '^[a-f0-9]{64}\z'
}

function Test-Address($Value) {
    if ($Value -isnot [string] -or $Value -cnotmatch '^https://[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+(:[0-9]+)?/.+' -or
        $Value -match '[\\@?#\s\p{Cc}]') { return $false }
    $uri = $null
    return [uri]::TryCreate($Value, [UriKind]::Absolute, [ref]$uri) -and
        $uri.HostNameType -eq 'Dns' -and $uri.Host -notmatch '\.(localhost|local|[0-9]+|0x[0-9a-f]+)$' -and
        !$uri.AbsolutePath.EndsWith('/')
}

function Get-PublicTag($Value) {
    if ($Value -is [string] -and $Value -cmatch '^[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,95}\z') { return $Value }
}

function Assert-Count($Value, $Actual) {
    if ($Value -isnot [uint64] -or $Value -ne $Actual) { throw 'counts_mismatch' }
}

function Read-Inventory($Document) {
    Assert-Fields $Document 'format date speech_commit source catalogue dub schema_notes counts selective_tests rows non_filespec'
    if ($Document.format -isnot [string] -or $Document.format -cne 'speech-studio-audit-v1-not-installable') {
        throw 'bad_inventory_format'
    }
    Assert-Arrays $Document 'rows non_filespec'
    Assert-Text $Document.date
    Assert-Text $Document.speech_commit
    $rows = New-Index
    $adjacent = New-Index
    $counts = [ordered]@{ rows=0; bindings=0; common_rows=0; total_markers=0; platforms=(New-Index) }
    foreach ($os in $platforms) { $counts.platforms[$os] = [ordered]@{rows=0; files=0} }
    foreach ($row in $Document.rows) {
        Assert-Fields $row 'id platform line files markers requirement family kind arch backend runtime_ids static_schema1 selection catalogue_policy env dependency_hints test blockers files_bytes' 'alternative_requirement declared_bytes'
        Assert-Arrays $row 'files markers runtime_ids env dependency_hints blockers'
        Assert-Relative $row.id
        if ($row.id.Contains('/') -or $row.platform -isnot [string] -or $row.platform -cnotin ($platforms + 'all') -or
            $row.kind -isnot [string] -or $row.kind -cnotin 'model','engine','runtime','mixed','tool' -or
            $row.arch -isnot [string] -or $row.arch -cnotin 'any','x86_64','aarch64' -or
            $row.backend -isnot [string] -or $row.backend -cnotmatch '^[a-zA-Z0-9_+.-]+(/[a-zA-Z0-9_+-]+)?\z' -or
            $row.selection -isnot [Collections.IDictionary] -or $row.line -isnot [uint64] -or
            !$row.files.Count) { throw 'bad_row' }
        foreach ($field in 'static_schema1','catalogue_policy') {
            if ($null -ne $row[$field] -and $row[$field] -isnot [string]) { throw 'bad_schema_reference' }
        }
        $key = "$($row.platform):$($row.id)"
        $files = New-Index
        $markers = New-Index
        $aliases = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($alias in $row.runtime_ids) {
            Assert-Id $alias
            if (!$aliases.Add($alias)) { throw 'duplicate_runtime' }
        }
        $size = 0d
        $paths = @{}
        foreach ($file in $row.files) {
            Assert-Fields $file 'line url dest_rel size sha256 extract version unit effective_schema1 match' 'dub override_sha256'
            if ($file.line -isnot [uint64] -or $file.size -isnot [uint64] -or
                $file.url -isnot [string] -or $file.sha256 -isnot [string] -or
                ($null -ne $file.effective_schema1 -and $file.effective_schema1 -isnot [string]) -or
                $file.extract -isnot [string] -or $file.extract -cnotin 'None','Flat','Libs','Tree','Pick' -or
                $file.match -isnot [string] -or $file.match -cnotin 'exact','absent','wrong') { throw 'bad_file' }
            Add-Destination $paths $file.dest_rel -InventoryFile
            $size += [decimal]$file.size
            $files.Add($file.dest_rel, $file)
        }
        Assert-Count $row.files_bytes $size
        foreach ($marker in $row.markers) {
            Assert-Fields $marker 'rel expect'
            Assert-Relative $marker.rel -InventoryFile
            if ($marker.expect -isnot [uint64]) { throw 'bad_marker_size' }
            $markers.Add($marker.rel,$marker.expect)
        }
        $rows.Add($key, @{ data=$row; files=$files; markers=$markers; errors=(New-ReasonSet) })
        $counts.rows++
        $counts.bindings += $files.Count
        $counts.total_markers += $markers.Count
        if ($row.platform -ceq 'all') { $counts.common_rows++ }
        foreach ($os in $platforms) {
            if ($row.platform -cin 'all',$os) {
                $counts.platforms[$os].rows++
                $counts.platforms[$os].files += $files.Count
            }
        }
    }
    foreach ($name in 'rows','bindings','common_rows','total_markers') {
        Assert-Count $Document.counts[$name] $counts[$name]
    }
    foreach ($os in $platforms) {
        foreach ($name in 'rows','files') {
            Assert-Count $Document.counts.platforms[$os][$name] $counts.platforms[$os][$name]
        }
    }
    $known = 'catalogue','vcruntime','nvidia-driver','os.windows','os.linux','os.macos','ffmpeg-path',
        'yt-dlp-update','voice-pack','russia_voices','desktop','frontend','speech-backend','trainers','user-data'
    foreach ($entry in $Document.non_filespec) {
        Assert-Fields $entry 'id kind platform delivery' -Open
        Assert-Id $entry.id
        Assert-Text $entry.kind
        Assert-Text $entry.delivery
        $targets = New-ReasonSet
        foreach ($os in $entry.platform) {
            if ($os -isnot [string] -or $os -cnotin ($platforms + 'all') -or !$targets.Add($os)) { throw 'bad_platform' }
        }
        if (!$targets.Count) { throw 'missing_platform' }
        $errors = New-ReasonSet
        if ($entry.id -cnotin $known) { [void]$errors.Add('unknown_non_filespec') }
        $members = New-Index
        if ($entry.id -ceq 'voice-pack') {
            Assert-Arrays $entry 'members'
            if (!$entry.members.Count) { [void]$errors.Add('missing_contents') }
            # The voice installer flattens archive paths into one library.
            $voiceNames = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
            foreach ($part in $entry.members) {
                Assert-Fields $part 'member size sha256' -Open
                Assert-Relative $part.member -VoiceMember
                if (!$voiceNames.Add($part.member.Split('/')[-1])) { throw 'destination_conflict' }
                if ($part.size -isnot [uint64]) { throw 'bad_member_size' }
                $hash = $null
                if (Test-Hash $part.sha256) { $hash = $part.sha256 }
                else { [void]$errors.Add('bad_member_sha256') }
                if (!$part.size) { [void]$errors.Add('zero_bytes') }
                $members.Add($part.member, [ordered]@{member=$part.member; size=$part.size; sha256=$hash})
            }
        }
        $key = ($targets -join ',') + ':' + $entry.id
        $adjacent.Add($key, [ordered]@{
            key=$key; id=$entry.id; platforms=@($targets); kind=(Get-PublicTag $entry.kind)
            delivery=(Get-PublicTag $entry.delivery); members=@($members.Values); reasons=@($errors)
        })
    }
    return @{ rows=$rows; adjacent=$adjacent; counts=$counts; reserved=$known }
}

function Get-Members($Members, $Errors, $Runner) {
    $index = New-Index
    $roles = New-ReasonSet
    $paths = @{}
    $total = 0d
    foreach ($member in $Members) {
        Assert-Fields $member 'path role' 'bytes sha256'
        Assert-Relative $member.path
        Assert-Id $member.role
        if (!$roles.Add($member.role) -and !$Runner) { [void]$Errors.Add('bad_roles') }
        Add-Destination $paths $member.path
        if ($member.bytes -isnot [uint64] -or !$member.bytes) { [void]$Errors.Add('bad_member_bytes') }
        else { $total += [decimal]$member.bytes }
        if (!(Test-Hash $member.sha256)) { [void]$Errors.Add('bad_member_sha256') }
        $index.Add($member.path,[ordered]@{
            path=$member.path; role=$member.role; bytes=$member.bytes; sha256=$member.sha256
        })
    }
    if ($total -gt [uint64]::MaxValue) { throw 'size_overflow' }
    return ,@($index.Values)
}

function Read-SourceFile($File, $Proof, $Pins) {
    $places = @{}
    Assert-Fields $File 'file_id role root path url extract' 'bytes sha256 mirrors marker contents'
    Assert-Id $File.file_id
    Assert-Id $File.role
    if ($File.root -isnot [string] -or $File.root -cnotin 'models','tools','runtime','voice','training' -or
        $File.extract -isnot [string] -or $File.extract -cnotin 'none','flat','libs','tree','pick') { throw 'unsupported_layout' }
    Assert-Relative $File.path
    if (!(Test-Address $File.url)) { throw 'bad_url' }
    $mirrors = New-ReasonSet
    if ($File.Contains('mirrors')) {
        Assert-Arrays $File 'mirrors'
        foreach ($url in $File.mirrors) {
            if (!(Test-Address $url) -or $url -ceq $File.url -or !$mirrors.Add($url)) { throw 'bad_mirror' }
        }
    }
    $errors = New-ReasonSet
    if ($File.bytes -isnot [uint64] -or !$File.bytes) { [void]$errors.Add('bad_bytes') }
    if (!(Test-Hash $File.sha256)) { [void]$errors.Add('bad_sha256') }
    if ($File.Contains('contents')) { Assert-Arrays $File 'contents' }
    $runner = $File.root -ceq 'tools' -and $File.role -ceq 'bundle' -and $File.extract -ceq 'flat' -and
        $File.path.StartsWith('voxcpm-runner/',[StringComparison]::Ordinal)
    $contents = Get-Members $File.contents $errors $runner
    $targets = New-Index
    $root = $roots[$File.root]
    $path = "$root/$($File.path)"
    Add-Destination $Places $path -Installed
    if ($File.extract -ceq 'none') {
        if ($contents.Count) { throw 'direct_contents' }
        $targets.Add($path, $File.bytes)
    } else {
        if (!$contents.Count) { [void]$errors.Add('missing_contents') }
        Add-Destination $Places "$path.json" -Installed
        if ($File.extract -cin 'tree','pick' -and !$File.marker) { [void]$errors.Add('missing_marker') }
        foreach ($member in $contents) {
            $name = if ($File.extract -ceq 'tree') { $member.path } else { $member.path.Split('/')[-1] }
            $target = $path.Substring(0,$path.LastIndexOf('/')+1) + $name
            Add-Destination $Places $target -Installed
            $targets.Add($target, $member.bytes)
        }
    }
    if ($null -ne $File.marker) {
        Assert-Relative $File.marker
        if (!$targets.ContainsKey("$root/$($File.marker)")) { [void]$errors.Add('bad_marker') }
    }
    $layout = ConvertTo-Json -InputObject $contents -Compress -Depth 8
    if (!$Proof) { [void]$errors.Add('missing_proof') }
    else {
        Assert-Fields $Proof 'file_id url' 'bytes sha256 marker contents'
        if ($Proof.Contains('contents')) { Assert-Arrays $Proof 'contents' }
        elseif ($File.extract -cne 'none') { [void]$errors.Add('missing_contents') }
        if (!(Test-Address $Proof.url)) { throw 'bad_proof_url' }
        if ($null -ne $Proof.marker) { Assert-Relative $Proof.marker }
        if ($Proof.bytes -isnot [uint64] -or $Proof.bytes -ne $File.bytes -or !(Test-Hash $Proof.sha256) -or
            $Proof.sha256 -cne $File.sha256 -or !$Proof.url.Equals($File.url)) { [void]$errors.Add('pin_mismatch') }
        if (![object]::Equals($Proof.marker,$File.marker)) { [void]$errors.Add('marker_mismatch') }
        $actual = Get-Members $Proof.contents $errors $runner
        if ($layout -cne (ConvertTo-Json -InputObject $actual -Compress -Depth 8)) { [void]$errors.Add('contents_mismatch') }
    }
    if (Test-Hash $File.sha256) {
        $signature = "$($File.bytes):$($File.extract):$layout"
        if ($Pins.ContainsKey($File.sha256) -and $Pins[$File.sha256] -cne $signature) { throw 'pin_conflict' }
        $Pins[$File.sha256] = $signature
    }
    $data = [ordered]@{
        file_id=$File.file_id; role=$File.role; root=$File.root; path=$File.path; url=$File.url
        mirrors=@($mirrors); bytes=$File.bytes; sha256=$File.sha256; extract=$File.extract
        contents=$contents; marker=$File.marker
    }
    return @{ data=$data; path=$path; targets=$targets; errors=$errors; platforms=(New-ReasonSet)
        destinations=@(foreach ($key in $places.Keys) { if ($places[$key] -eq 'file') { $key } }) }
}

function Get-UniqueIds($Values) {
    $ids = New-ReasonSet
    foreach ($value in $Values) {
        Assert-Id $value
        if (!$ids.Add($value)) { throw 'duplicate_id' }
    }
    return ,@($ids)
}

function Get-Requirements($Build, $Kind) {
    $result = [ordered]@{features=@()}
    $req = $Build.requirements
    if ($Build.Contains('requirements')) {
        if ($req -isnot [Collections.IDictionary]) { throw 'bad_requirements' }
        foreach ($name in $req.psbase.Keys) {
            if ($name -cnotin 'features','min_driver','min_libc','training') { throw 'unknown_requirement' }
        }
        if ($req.Contains('features')) {
            Assert-Arrays $req 'features'
            $result.features = Get-UniqueIds $req.features
        }
        foreach ($name in 'min_driver','min_libc') {
            if ($null -eq $req[$name]) { continue }
            Assert-Arrays $req $name
            if (!$req[$name].Count) { throw 'bad_minimum' }
            foreach ($number in $req[$name]) {
                if ($number -isnot [uint64] -or $number -gt [uint32]::MaxValue) { throw 'bad_minimum' }
            }
            $result[$name] = $req[$name]
        }
    }
    $training = $req.training
    if (($Kind -ceq 'trainer') -ne ($null -ne $training)) { throw 'bad_training' }
    if ($null -ne $training) {
        Assert-Fields $training 'base_revision quant resume_schema outputs'
        Assert-Arrays $training 'outputs'
        Assert-Id $training.base_revision
        Assert-Id $training.quant
        if (!$training.outputs.Count -or $training.resume_schema -isnot [uint64] -or
            !$training.resume_schema -or $training.resume_schema -gt [uint32]::MaxValue) { throw 'bad_training' }
        $result.training = [ordered]@{
            base_revision=$training.base_revision; quant=$training.quant
            resume_schema=$training.resume_schema; outputs=(Get-UniqueIds $training.outputs)
        }
    }
    return $result
}

# Parsed once. This is a local host contract, NOT an allow-list provided by a feed.
# The same bytes are compiled into speech-setup; updates can change content pins,
# not the DLLs the process would load or their relative paths.
function Test-RuntimeLayout($Unit, $Release, $Build, $File) {
    if (!$script:runtimeLayouts) {
        $path = Join-Path (Split-Path -Parent $PSScriptRoot) 'crates/speech-setup/src/runtime-layouts.json'
        $script:runtimeLayouts = Read-Document (Get-LocalPath $path) ''
    }
    $key = "$($Unit.unit_id):$($Build.os):$($Build.arch):$($Build.backend)"
    $entry = $script:runtimeLayouts[$key]
    $kind = if ($entry -and $entry.protocol -ceq 'bsroformer-cli') { 'engine' } else { 'runtime' }
    if (!$entry -or $Unit.kind -cne $kind -or $Unit.family -cne 'runtime' -or
        $Build.needs.Count -or $Build.variant -cne $entry.variant -or
        $Release.protocol -cne $entry.protocol -or $Release.abi -cne $entry.abi -or
        $Build.roles.Count -ne $entry.roles.psbase.Count) { return $false }
    $role = $entry.roles[$File.role]
    if (!$role -or $File.root -cne $role.root -or $File.extract -cne $role.extract -or
        $File.path -cne $role.path -or $File.marker -cne $role.marker -or
        $File.contents.Count -ne $role.members.psbase.Count) { return $false }
    foreach ($item in $File.contents) {
        if ($item.role -cne $role.members[$item.path]) { return $false }
    }
    return $true
}

# The December baseline contains no rows for these later FileSpec and profile
# consumers. They are extensions with host-owned roles, not invented audit rows.
function Test-ModelExtension($Unit, $Release, $Build, $File) {
    if ($Unit.kind -cne 'model' -or $File.root -cne 'models' -or $File.extract -cne 'none' -or
        $File.contents.Count -or $File.marker -cne $File.path) { return $false }
    $id = $Unit.unit_id
    $contract = "$($Unit.family):$($Release.protocol):$($Release.abi):$($Build.variant)"
    $hostKey = "$($Build.os):$($Build.arch):$($Build.backend)"
    if ($id -ceq 'voxcpm2-training-q8') {
        return $hostKey -ceq 'windows:x86_64:cpu' -and $contract -ceq 'tts:voxr-voxcpm2:gguf:q8_0' -and
            $Build.roles.Count -eq 1 -and !$Build.needs.Count -and $File.role -ceq 'weights' -and
            $File.path -ceq 'voxcpm2-training-q8/VoxCPM2-Q8_0.gguf'
    }
    if ($hostKey -cne 'any:any:any') { return $false }
    if ($id -cin 'index_tts2_q8_0','voxcpm2','fish-audio') {
        if ($Build.roles.Count -ne 1 -or $Build.needs.Count -or $File.role -cne 'weights' -or
            $File.mirrors.Count -or $Release.builds.Count -ne 1) { return $false }
        $prefix = 'https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/'
        if ($id -ceq 'index_tts2_q8_0') {
            $path = 'IndexTTS2-GGUF/index-tts2-q8_0.gguf'
            return $contract -ceq 'audio:index_tts2:gguf:q8_0' -and $File.path -ceq $path -and
                $Release.release_id -ceq '0dc9c9307387635eb7731ae879671026c6994824' -and
                $File.url -ceq "$prefix$($Release.release_id)/$path" -and $File.bytes -eq 3633895968 -and
                $File.sha256 -ceq 'a56e09f49fd39a894dfe1b065ab94884e9ed3515a92f75aff06fb6e6714b6b2c'
        }
        if ($contract -cne "audio:${id}:gguf:q8_0" -or $Release.order -le 1) { return $false }
        if ($id -ceq 'voxcpm2') {
            $original = '445cb2157d72040b54cff1809424bd072fa9707b'
            $source = 'VoxCPM2-GGUF/voxcpm2-q8_0.gguf'
            $bytes = 2955007488
            $sha = '8df1faf274e1bdeedef1fd9ddd6aba6632536f66f2e080991d2352af35ceef72'
        } else {
            $original = '6f45df32f8fb283e4cfce3d3e1cb7688986fcbe6'
            $source = 'Fish-Audio-S2-Pro-GGUF/fish-audio-s2-pro-q8_0.gguf'
            $bytes = 6317915552
            $sha = '4f051347079cfb61f9ef2996f67057229e486fefce31374721b5690940dfc34a'
        }
        $path = "$id/$($source.Split('/')[-1])"
        if ($Release.release_id -eq $original -or $Release.version -in $original,$original.Substring(0,12)) { return $false }
        if ($File.url -ceq "$prefix$original/$source") {
            return $File.path -ceq $path -and $File.bytes -eq $bytes -and $File.sha256 -ceq $sha
        }
        # Each new signed weight revision needs its own physical path; the runtime
        # projects it into the existing logical location in that generation.
        return $File.path -ceq "modules/$id/$($Release.release_id)/$path" -and
            $File.url -cmatch ('^'+[regex]::Escape($prefix)+'(?!0{40}/)[0-9a-f]{40}/'+[regex]::Escape($source)+'\z') -and
            $File.bytes -gt 0 -and (Test-Hash $File.sha256)
    }
    if ($id -ceq 'mat-tts-v3') {
        $parts = @{config='config.json'; weights='weights/int8.safetensors'; vocos='weights/vocos_ru.safetensors'; prior='weights/voice_prior_gmm.npz'}
        return $contract -ceq 'tts:mat-tts-v3:safetensors:int8' -and !$Build.needs.Count -and
            $Build.roles.Count -eq 4 -and $File.role -cin $parts.Keys -and $File.path -ceq "mat-tts-v3/$($parts[$File.role])"
    }
    if ($Build.roles.Count -ne 1) { return $false }
    if ($id -ceq 'mat-tts-v3-campplus') {
        return $contract -ceq 'tts:wespeaker-campplus-lm:onnx:campplus' -and !$Build.needs.Count -and
            $File.role -ceq 'campplus' -and $File.path -ceq 'mat-tts-v3-campplus/voxceleb_CAM++_LM.onnx'
    }
    if ($id -clike 'ruaccent2-*') {
        $variant = $id.Substring('ruaccent2-'.Length)
        if ($contract -cne "tts:ruaccent2:onnx:$variant") { return $false }
        $needs = @()
        $target = switch -Regex -CaseSensitive ($variant) {
            '^dictionary$' { 'accents:dictionary/accents.json.gz' }
            '^patch$' { 'stress-patch:stress_patch.json.gz' }
            '^stress-(big|small)-meta$' { "meta:stress_$($Matches[1])/meta.json" }
            '^stress-(big|small)$' {
                $needs = @("$id-meta")
                "model:stress_$($Matches[1])/model.onnx"
            }
            '^(large|medium|small)(-(.+))?$' {
                $size = $Matches[1]
                $part = $Matches[3]
                $parts = @{
                    cands='cands.json'; majority='majority.json'; meta='meta.json'; 'morph-pick'='morph_pick.json.gz'
                    morphdict='morphdict.json.gz'; 'tokenizer-config'='tokenizer/tokenizer_config.json'
                    tokenizer='tokenizer/tokenizer.json'; 'var-table'='var_table.npy'; variants='variants.json'
                }
                if (!$part) {
                    $needs = @(foreach ($name in $parts.Keys) { "$id-$name" })
                    $needs += 'ruaccent2-patch'
                    $needs += if ($size -ceq 'large') { 'ruaccent2-stress-big' } else { 'ruaccent2-stress-small' }
                    "ctx-multi:homograph_$size/ctx_multi.onnx"
                } elseif ($part -cin $parts.Keys) {
                    "$($part):homograph_$size/$($parts[$part])"
                }
            }
        }
        if (!$target -or "$($File.role):$($File.path)" -cne ($target -creplace ':',':ruaccent2/') -or
            $needs.Count -ne $Build.needs.Count) { return $false }
        foreach ($need in $Build.needs) {
            if ($need.unit_id -cnotin $needs -or $need.optional -or $need.abi -cne 'onnx' -or
                $need.release_id -cne $Release.release_id) { return $false }
        }
        return $true
    }
    if ($Build.needs.Count -or $File.role -cne 'weights') { return $false }
    switch -CaseSensitive ($id) {
        'nemotron_3_diar_q8_0' {
            return $contract -ceq 'analysis:nemotron_3_diar:gguf:q8_0' -and
                $File.path -ceq 'Nemotron-3-Diarization-GGUF/nemotron-3-diarization-q8_0.gguf'
        }
        'haru' { return $contract -ceq 'audio:haru:gguf:q8_0' -and $File.path -ceq 'Haru-4B-GGUF/Haru-4B-Q8_0.gguf' }
        'tcpp_sava' { return $contract -ceq 'audio:sava:gguf:f16' -and $File.path -ceq 'sava/sava-F16.gguf' }
        'nemotron-labs-unified-asr-0.6b' {
            return $contract -ceq "audio:$($id):gguf:q8_0" -and $File.path -ceq "$id/$id-Q8_0.gguf"
        }
        default {
            return $id -cin 'cohere-transcribe-2.0','cohere-transcribe-2.0-nano' -and
                $contract -ceq "audio:$($id):gguf:q8_0" -and $File.path -ceq "Cohere-Transcribe-2-GGUF/$id-q8_0.gguf"
        }
    }
}

function Test-QwenLayout($Unit, $Release, $Build, $File) {
    if (!$script:qwenLayouts) {
        $path = Join-Path (Split-Path -Parent $PSScriptRoot) 'crates/speech-server/src/components/families/tts/qwen_native/layout.json'
        $script:qwenLayouts = Read-Document (Get-LocalPath $path) ''
    }
    $layout = $script:qwenLayouts[$Build.os]
    $backend = $Build.backend
    if (!$layout -or $Unit.family -cne 'tts' -or $Unit.kind -cne 'engine' -or $File.root -cne 'models' -or
        $Build.roles.Count -ne 1 -or $Build.variant -cne "bundle-$backend") { return $false }
    if ($Build.os -ceq 'macos') {
        if ($Build.arch -cne 'aarch64' -or $backend -cne 'metal') { return $false }
    } elseif ($Build.arch -cne 'x86_64' -or $backend -cnotin 'cpu','cuda12','cuda13','vulkan') { return $false }
    if ($Unit.unit_id -ceq 'qwen3-tts-engine') {
        if ($Release.protocol -cne 'qwentts-native' -or $Release.abi -cne '7' -or $Build.needs.Count -or
            $File.role -cne 'engine' -or $File.extract -cne 'flat' -or $File.path -cne $layout.archive -or
            $File.marker -cne "qwen3-tts/$($layout.native)" -or $File.contents.Count -ne (1 + $layout.libraries.Count)) { return $false }
        $native = $false
        foreach ($member in $File.contents) {
            if ($member.path -ceq $layout.native -and $member.role -ceq 'native') { $native = $true }
            elseif ($member.path -cnotin $layout.libraries -or $member.role -cne $member.path) { return $false }
        }
        return $native
    }
    if ($backend -cnotin 'cuda12','cuda13','vulkan' -or $Unit.unit_id -cne "qwen3-tts-$backend" -or
        $Release.protocol -cne 'qwen3-tts' -or $Release.abi -cne 'ggml' -or
        $File.role -cne 'module' -or $File.extract -cne 'none' -or $File.contents.Count -or
        $Build.needs.Count -ne 1) { return $false }
    $need = $Build.needs[0]
    if ($need.optional -or $need.unit_id -cne 'qwen3-tts-engine' -or $need.abi -cne '7' -or
        $need.release_id -cne $Release.release_id) { return $false }
    $api = if ($backend -ceq 'vulkan') { 'vulkan' } else { 'cuda' }
    $leaf = if ($Build.os -ceq 'windows') { "ggml-$api.dll" } else { "libggml-$api.so" }
    $path = if ($api -ceq 'vulkan') { "qwen3-tts/$leaf" } else { "qwen3-tts/$backend/$leaf" }
    return $File.path -ceq $path -and $File.marker -ceq $path
}

function Test-HostLayout($Unit, $Release, $Build, $File, $Provider) {
    if ($Provider -cne "$($Unit.family).json") { return $false }
    if ($Release.protocol -ceq 'tinyasr' -or $Unit.unit_id -clike 'tinyasr-*') {
        $initial = $tinyAsrInitial[$Unit.unit_id]
        $revision = $Release.release_id
        $name = "$($Unit.unit_id)-q4_0.gguf"
        if (!$initial -or !$Unit.kind.Equals('model') -or $Unit.family -cne 'audio' -or
            $Release.protocol -cne 'tinyasr' -or $Release.abi -cne 'gguf' -or
            $revision -cnotmatch '^[0-9a-f]{40}\z' -or $Release.builds.Count -ne 1 -or
            $Build.variant -cne 'q4_0' -or "$($Build.os):$($Build.arch):$($Build.backend)" -cne 'any:any:any' -or
            $Build.requirements.features.Count -or $Build.requirements.min_driver.Count -or
            $Build.requirements.min_libc.Count -or
            $Build.needs.Count -or $Build.roles.Count -ne 1 -or $File.role -cne 'weights' -or
            !$File.root.Equals('models') -or !$File.extract.Equals('none') -or $File.contents.Count -or
            $File.path -cne "TinyASR-GGUF/$name" -or $File.marker -cne $File.path -or $File.mirrors.Count -or
            !$File.url.Equals("https://huggingface.co/amx-community/TinyASR-GGUF/resolve/$revision/$name")) {
            return $false
        }
        return $revision -cne '56a6230b4e486b5cd00caff028644a8051bc3992' -or
            ($File.bytes -eq $initial.bytes -and $File.sha256 -ceq $initial.sha256)
    }
    if ($Unit.unit_id -cin 'qwen3-tts-engine','qwen3-tts-cuda12','qwen3-tts-cuda13','qwen3-tts-vulkan' -or
        $Release.protocol -ceq 'qwentts-native') { return Test-QwenLayout $Unit $Release $Build $File }
    $contract = "$($Unit.kind):$($Unit.family):$($Release.protocol):$($Release.abi):$($Build.variant)"
    $layout = "$($File.role):$($File.root):$($File.path):$($File.extract)"
    $members = @(foreach ($member in $File.contents) { "$($member.role):$($member.path)" }) -join ','
    $hostKey = "$($Build.os):$($Build.arch):$($Build.backend)"
    if ($contract -ceq 'tool:tools:ffmpeg:cli:pair' -and $hostKey -ceq 'macos:aarch64:cpu') {
        return $Unit.unit_id -ceq 'ffmpeg' -and !$Build.needs.Count -and $Build.roles.Count -eq 2 -and
            'video' -cin $Build.roles.role -and 'probe' -cin $Build.roles.role -and
            (($layout -ceq 'video:tools:ffmpeg/_ffmpeg.zip:pick' -and $members -ceq 'ffmpeg:ffmpeg') -or
             ($layout -ceq 'probe:tools:ffmpeg/_ffprobe.zip:pick' -and $members -ceq 'ffprobe:ffprobe'))
    }
    if ($Unit.unit_id -clike 'bsroformer-engine*' -or $Release.protocol -ceq 'bsroformer-cli' -or
        $Unit.unit_id -cin 'cuda-runtime','cuda12-runtime','cudnn','onnxruntime-gpu' -or
        ($Unit.unit_id -ceq 'onnxruntime' -and $File.contents.Count -gt 1)) {
        return Test-RuntimeLayout $Unit $Release $Build $File
    }
    if ($Unit.kind -ceq 'model' -and ($Unit.unit_id -clike 'ruaccent2-*' -or $Unit.unit_id -cin
        'index_tts2_q8_0','voxcpm2','fish-audio',
        'mat-tts-v3','mat-tts-v3-campplus','voxcpm2-training-q8','nemotron_3_diar_q8_0','haru','tcpp_sava',
        'cohere-transcribe-2.0','cohere-transcribe-2.0-nano','nemotron-labs-unified-asr-0.6b')) {
        return Test-ModelExtension $Unit $Release $Build $File
    }
    if ($Build.roles.Count -ne 1) { return $false }
    if ($Unit.unit_id -ceq 'voxcpm-runner' -or $File.path -match '^voxcpm-runner/') {
        $training = $Build.requirements.training
        $base = "voxcpm-runner/$($File.sha256)"
        $archive = "voxcpm-runner-0.14.0-6e48c3f1b66ce9106e6e885810d1b57304dd23e4-windows-x64-msvc-cuda13-sm89.zip"
        if ($Unit.unit_id -cne 'voxcpm-runner' -or
            $contract -cne 'trainer:tools:voxr-voxcpm2:windows-x64-msvc-cuda13-sm89:cuda13-sm89' -or
            $hostKey -cne 'windows:x86_64:cuda13' -or $Build.needs.Count -or
            $Release.version -cnotmatch '^0\.14\.0(-r[1-9][0-9]*)?\z' -or !$Build.requirements.min_driver.Count -or
            $training.base_revision -cne 'c4e9349121809f40e16d9d1a7e254eff5aa7b2b5' -or
            $training.quant -cne 'q8_0' -or $training.resume_schema -ne 1 -or
            $training.outputs.Count -ne 1 -or $training.outputs[0] -cne 'lora-ab-qv-v1' -or
            $File.file_id -cne "voxcpm-$($File.sha256)" -or $layout -cne "bundle:tools:$base/$archive`:flat" -or
            $File.marker -cne "$base/voxcpm_finetune.exe") { return $false }
        $required = 'program:voxcpm_finetune.exe','program:voxcpm_clone.exe','notice:NOTICE.txt',
            'license:THIRD-PARTY-LICENSES.txt','license:voxr-license.txt'
        if ('library' -cin $File.contents.role) { $required += 'license:CUDA-LICENSE.txt' }
        $seen = New-ReasonSet
        $programs = New-ReasonSet
        foreach ($member in $File.contents) {
            $pair = "$($member.role):$($member.path)"
            if ($member.role -ceq 'library') {
                if ($member.path.ToLowerInvariant() -cnotin 'cudart64_13.dll','curand64_10.dll','cusolver64_12.dll',
                    'cusparse64_12.dll','nvjitlink_130_0.dll','nvrtc64_130_0.dll','nvrtc-builtins64_133.dll') { return $false }
            } elseif ($pair -cnotin $required -and $pair -cne 'notice:voxr-notice.txt') { return $false }
            if ($member.role -ceq 'program') { [void]$programs.Add($member.sha256) }
            [void]$seen.Add($pair)
        }
        return $programs.Count -eq 2 -and $seen.IsSupersetOf([string[]]$required)
    }
    $llama = $Unit.family -ceq 'analysis' -and $Release.protocol -ceq 'llama-server'
    if ($llama -or ($Unit.family -ceq 'audio' -and $Release.protocol -cin 'audio8','audiocpp')) {
        if ($Build.needs.Count -or $Unit.unit_id -cin 'deno','ytdlp','dpdfnet','silero-vad','smart-turn',
            'voice-gate','wespeaker','sortformer','wake-word','langid','parakeet','qwen3-tts-cuda',
            'qwen3-tts-cuda12','qwen3-tts-cuda13','official-voices','ffmpeg','onnxruntime','higgs-engine',
            'voxcpm2-training-q8') { return $false }
        $base = "modules/$($Unit.unit_id)/$($Release.release_id)"
        $slot = $Unit.unit_id -cmatch '^audiocpp-(cpu|cuda12|cuda13|metal|vulkan)\z'
        if ($contract -ceq 'model:audio:audio8:gguf:portable-q8_0') {
            $weights = "$base/audio8/Audio8-TTS-Realistic-Air-Q8_0.gguf"
            return !$slot -and $hostKey -ceq 'any:any:any' -and $File.marker -ceq $weights -and
                $layout -ceq "weights:models:$weights`:none" -and !$members
        }
        $folder = if ($Build.backend -ceq 'cuda13') { 'audiocpp' } else { "audiocpp-$($Build.backend)" }
        $expected = "engine:audio:audiocpp:v1:bundle-$($Build.backend)"
        $bin = 'audiocpp_server'
        $llamaSlot = $Unit.unit_id -cmatch '^llama(-cpu|-vulkan|-cuda12|-cuda13|-metal)?\z'
        if ($llama) {
            $expected = "engine:analysis:llama-server:openai-v1:bundle-$($Build.backend)"
            $folder = switch ($Build.backend) {
                'cuda13' { 'llama' }
                'metal' { 'llama-cpu' }
                default { "llama-$($Build.backend)" }
            }
            $bin = 'llama-server'
            if ($Unit.unit_id -clike 'audiocpp-*' -or ($llamaSlot -and $Unit.unit_id -cne $folder)) { return $false }
        } elseif ($llamaSlot) { return $false }
        if ($contract -cne $expected -or $Unit.unit_id -ceq 'audio8' -or
            ($slot -and $Unit.unit_id -cne "audiocpp-$($Build.backend)") -or
            $hostKey -cnotmatch '^((windows|linux):x86_64:(cpu|cuda12|cuda13|vulkan)|macos:aarch64:metal)\z') { return $false }
        $directory = "$base/$($Build.os)-$($Build.arch)/$folder"
        $archive = if ($Build.os -ceq 'windows') { '_server.zip' } else { '_server.tar.gz' }
        $program = if ($Build.os -ceq 'windows') { "$bin.exe" } else { $bin }
        if ($layout -cne "server:tools:$directory/$archive`:flat" -or $File.marker -cne "$directory/$program" -or
            $program -cnotin $File.contents.path) { return $false }
        $matDocs = 'mat-server.txt','LICENSE-onnxruntime','ThirdPartyNotices.txt'
        if (!$llama -and ($File.contents.path | Where-Object { $_ -cin $matDocs })) {
            $runtime = @{windows='onnxruntime.dll';linux='libonnxruntime.so';macos='libonnxruntime.dylib'}[$Build.os]
            foreach ($requiredFile in ($matDocs + $runtime)) {
                if ($requiredFile -cnotin $File.contents.path) { return $false }
            }
        }
        foreach ($member in $File.contents) {
            if ($member.path -ceq $program) {
                if ($member.role -cne 'program') { return $false }
                continue
            }
            $leaf = $member.path.ToLowerInvariant()
            if ($leaf.Contains('/') -or $member.role -cne $leaf) { return $false }
            if ($member.path -ceq 'LICENSE') { continue }
            if (!$llama -and $member.path -cin $matDocs) {
                if ($member.bytes -gt 16MB -or ($leaf -ceq 'mat-server.txt' -and $member.bytes -ge 128)) { return $false }
                continue
            }
            if ($llama) {
                if ($member.path -ceq 'LICENSE-LLVM-OpenMP') { continue }
                $tool = if ($Build.os -ceq 'windows') {
                    if ($leaf.EndsWith('.exe')) { $member.path.Substring(0,$leaf.Length - 4) }
                } else { $member.path }
                if ($tool -cmatch '^(llama(-(batched-bench|bench|cli|completion|connect|cvector-generator|export-lora|fit-params|gemma3-cli|gguf-split|imatrix|llava-cli|minicpmv-cli|mtmd-cli|mtmd-debug|perplexity|quantize|qwen2vl-cli|results|tokenize|tts))?|ggml-(rpc-server|metal-tuning|vulkan-test-shaderc))\z') { continue }
            }
            if (!(($Build.os -ceq 'windows' -and $leaf.EndsWith('.dll')) -or
                  ($Build.os -ceq 'macos' -and $leaf.EndsWith('.dylib')) -or
                  ($Build.os -ceq 'linux' -and ($leaf.EndsWith('.so') -or
                      ($leaf -csplit '\.so\.',2)[1] -cmatch '^[0-9]+(\.[0-9]+)*\z')))) {
                return $false
            }
        }
        return $true
    }
    switch -CaseSensitive ($contract) {
        'tool:tools:deno:cli:cpu' {
            return $Unit.unit_id -ceq 'deno' -and $layout -ceq 'archive:tools:yt-dlp/_deno.zip:flat' -and
                (($hostKey -ceq 'windows:x86_64:cpu' -and $members -ceq 'deno:deno.exe') -or
                 ($hostKey -cin 'linux:x86_64:cpu','macos:aarch64:cpu' -and $members -ceq 'deno:deno'))
        }
        'tool:tools:yt-dlp:cli:cpu' {
            return $Unit.unit_id -ceq 'ytdlp' -and
                (($hostKey -ceq 'windows:x86_64:cpu' -and $layout -ceq 'executable:tools:yt-dlp/yt-dlp.exe:none') -or
                 ($hostKey -cin 'linux:x86_64:cpu','macos:aarch64:cpu' -and $layout -ceq 'executable:tools:yt-dlp/yt-dlp:none'))
        }
        'runtime:runtime:onnxruntime:1.31.1:cpu' {
            if ($Unit.unit_id -cne 'onnxruntime') { return $false }
            switch -CaseSensitive ($hostKey) {
                'windows:x86_64:cpu' {
                    return $layout -ceq 'runtime:runtime:_ort.zip:tree' -and
                        $members -ceq 'library:onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll'
                }
                'linux:x86_64:cpu' {
                    return $layout -ceq 'runtime:runtime:_ort.tgz:tree' -and
                        $members -ceq 'library:onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1'
                }
                'macos:aarch64:cpu' {
                    return $layout -ceq 'runtime:runtime:_ort.tgz:tree' -and
                        $members -ceq 'library:onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib'
                }
            }
        }
        'tool:tools:ffmpeg:cli:pair' {
            if ($Unit.unit_id -cne 'ffmpeg' -or $Build.roles.Count -ne 1 -or $Build.needs.Count) { return $false }
            if ($hostKey -ceq 'windows:x86_64:cpu') {
                return $layout -ceq 'archive:tools:ffmpeg/_ffmpeg.zip:pick' -and (
                    $members -cin 'ffmpeg:bin/ffmpeg.exe,ffprobe:bin/ffprobe.exe','ffprobe:probe/ffprobe.exe,ffmpeg:video/ffmpeg.exe' -or
                    $members -cmatch '^ffmpeg:(ffmpeg-N-[0-9]+-g[0-9a-f]{7,40}-win64-gpl/bin/)ffmpeg\.exe,ffprobe:\1ffprobe\.exe$')
            }
            if ($hostKey -ceq 'linux:x86_64:cpu') {
                return $layout -ceq 'archive:tools:ffmpeg/_ffmpeg.tar.xz:pick' -and (
                    $members -cin 'ffmpeg:bin/ffmpeg,ffprobe:bin/ffprobe','ffprobe:probe/ffprobe,ffmpeg:video/ffmpeg' -or
                    $members -cmatch '^ffmpeg:(ffmpeg-N-[0-9]+-g[0-9a-f]{7,40}-linux64-gpl/bin/)ffmpeg,ffprobe:\1ffprobe$')
            }
        }
        'data:voices:voices.json:v1:official' {
            return $Unit.unit_id -ceq 'official-voices' -and $hostKey -ceq 'any:any:any' -and
                $layout -ceq 'voices:voice:voices.json:none' -and !$Build.needs.Count
        }
        'model:analysis:parakeet-tdt-v3:gguf:q8_0' {
            return $Unit.unit_id -cnotin 'deno','ytdlp','dpdfnet','silero-vad','smart-turn','voice-gate','wespeaker',
                'sortformer','wake-word','langid','parakeet','qwen3-tts-cuda','qwen3-tts-cuda12','qwen3-tts-cuda13',
                'official-voices','ffmpeg','onnxruntime','higgs-engine','audiocpp-cpu','audiocpp-vulkan',
                'audiocpp-metal','audiocpp-cuda12','audiocpp-cuda13' -and
                $hostKey -ceq 'any:any:any' -and
                $layout -ceq "weights:models:asr/$($Unit.unit_id)/$($Release.release_id)/model.gguf:none"
        }
    }
    return $false
}

function Read-Unit($Unit, $Catalogue, $Provider, $Extension) {
    Assert-Fields $Unit 'unit_id kind family label releases'
    Assert-Id $Unit.unit_id
    Assert-Id $Unit.family
    if ($Unit.kind -isnot [string] -or $Unit.kind -cnotin 'model','engine','runtime','tool','trainer','adapter','recipe','data') {
        throw 'bad_kind'
    }
    Assert-Fields $Unit.label 'en ru zh es pt fr'
    $label = [ordered]@{}
    foreach ($lang in 'en','ru','zh','es','pt','fr') {
        Assert-Text $Unit.label[$lang]
        $label[$lang] = $Unit.label[$lang]
    }
    Assert-Arrays $Unit 'releases'
    if (!$Unit.releases.Count) { throw 'missing_release' }
    $unitData = [ordered]@{unit_id=$Unit.unit_id; kind=$Unit.kind; family=$Unit.family; label=$label; releases=@()}
    $Catalogue.units.Add($Unit.unit_id,$unitData)
    $versions = New-ReasonSet
    $orders = @{}
    foreach ($release in $Unit.releases) {
        Assert-Fields $release 'release_id version order builds' 'protocol abi withdrawn reason'
        Assert-Id $release.release_id
        Assert-Text $release.version
        Assert-Arrays $release 'builds'
        if ($release.order -isnot [uint64] -or $orders.ContainsKey($release.order) -or
            !$versions.Add($release.version.ToLowerInvariant())) { throw 'release_conflict' }
        $orders.Add($release.order,$true)
        if ($release.Contains('withdrawn') -and $release.withdrawn -isnot [bool]) { throw 'bad_withdrawn' }
        if ($null -ne $release.reason) { Assert-Text $release.reason }
        if (!$release.withdrawn -and !$release.builds.Count) { throw 'empty_builds' }
        $errors = New-ReasonSet
        if ($release.withdrawn) { [void]$errors.Add('withdrawn') }
        foreach ($name in 'protocol','abi') {
            if (!$release[$name]) { [void]$errors.Add("missing_$name") }
            else { Assert-Id $release[$name] }
        }
        $builds = New-Index
        $neutral = @{}
        foreach ($build in $release.builds) {
            Assert-Fields $build 'variant os arch backend roles' 'requirements needs'
            foreach ($name in 'variant','os','arch','backend') { Assert-Id $build[$name] }
            $any = $build.os -ceq 'any'
            if ($any -ne ($build.arch -ceq 'any') -or $any -ne ($build.backend -ceq 'any') -or
                ($any -and $Unit.kind -cnotin 'model','data','adapter','recipe') -or
                ($neutral.ContainsKey($build.variant) -and $neutral[$build.variant] -ne $any)) { throw 'bad_platform' }
            $neutral[$build.variant] = $any
            Assert-Arrays $build 'roles'
            $roles = New-Index
            foreach ($role in $build.roles) {
                Assert-Fields $role 'role file_id'
                Assert-Id $role.file_id
                Assert-Id $role.role
                if (!$Catalogue.files.ContainsKey($role.file_id)) { throw 'unknown_file' }
                $file = $Catalogue.files[$role.file_id]
                if ($file.data.role -cne $role.role) { throw 'role_mismatch' }
                $pin = $file.data
                if ($pin.extract -ceq 'libs') {
                    foreach ($member in $pin.contents) {
                        if ($member.path -match '(^|/)stubs(/|$)' -or
                            !(($build.os -ceq 'windows' -and $member.path -match '\.dll$') -or
                              ($build.os -cin 'linux','macos' -and $member.path.Split('/')[-1] -match '\.so(\.|$)'))) {
                            [void]$errors.Add('bad_library')
                        }
                    }
                }
                if ($Unit.unit_id -ceq 'voxcpm2-training-q8') {
                    $modelUrl = 'https://huggingface.co/ml-rust/VoxCPM2-Q8_0-GGUF/resolve/c4e9349121809f40e16d9d1a7e254eff5aa7b2b5/VoxCPM2-Q8_0.gguf'
                    if ($Provider -cne 'tts.json' -or $file.provider -cne $Provider -or
                        $Unit.kind -cne 'model' -or $Unit.family -cne 'tts' -or $build.roles.Count -ne 1 -or
                        $build.needs.Count -or $pin.root -cnotin 'models','training' -or $pin.extract -cne 'none' -or
                        $pin.path.Split('/')[-1] -cne 'VoxCPM2-Q8_0.gguf' -or $pin.marker -cne $pin.path -or
                        !$pin.url.Equals($modelUrl) -or $pin.bytes -ne 2814248320 -or
                        $pin.sha256 -cne '73c9c5c8a079f77fdda474b865b81b15f450b72a2dfd37a4c1dffc99dfcd9b68') {
                        [void]$errors.Add('layout_denied')
                    }
                }
                if ($Extension -or $Unit.unit_id -ceq 'voxcpm-runner' -or $pin.path -match '^voxcpm-runner/' -or
                    $Unit.unit_id -cin 'qwen3-tts-engine','qwen3-tts-cuda12','qwen3-tts-cuda13','qwen3-tts-vulkan' -or
                    $release.protocol -ceq 'qwentts-native' -or
                    ($Unit.family -ceq 'audio' -and ($build.variant -ceq 'portable-q8_0' -or $build.variant -clike 'bundle-*')) -or
                $Unit.unit_id -clike 'bsroformer-engine*' -or $release.protocol -cin 'bsroformer-cli','llama-server' -or
                ($Unit.family -ceq 'runtime' -and $release.protocol -cin 'cuda','cudnn') -or
                $Unit.unit_id -cin 'cuda-runtime','cuda12-runtime','cudnn','onnxruntime-gpu' -or
                    $Unit.unit_id -clike 'tinyasr-*' -or $release.protocol -ceq 'tinyasr' -or
                    $pin.extract -cin 'tree','pick' -or $pin.root -ceq 'voice' -or
                    $Provider -cin 'voices.json','tools.json' -or $Unit.family -cin 'voices','tools' -or
                    $Unit.unit_id -cin 'ffmpeg','onnxruntime','official-voices','deno','ytdlp' -or
                    $file.path -match '^models/voices(/|$)') {
                    if ($file.provider -cne $Provider -or !(Test-HostLayout $Unit $release $build $pin $Provider)) {
                        [void]$errors.Add('layout_denied')
                    }
                    if ($Unit.family -cin 'tools','voices' -and !$pin.marker) { [void]$errors.Add('missing_marker') }
                }
                if ($Extension) {
                    if (!$pin.marker) { [void]$errors.Add('missing_marker') }
                    $file.extension = $true
                }
                [void]$file.platforms.Add($build.os)
                $roles.Add($role.role,[ordered]@{role=$role.role; file_id=$role.file_id})
            }
            if (!$roles.Count) { throw 'empty_roles' }
            $needs = New-Index
            if ($build.Contains('needs')) { Assert-Arrays $build 'needs' }
            foreach ($need in $build.needs) {
                Assert-Fields $need 'unit_id release_id abi' 'optional'
                foreach ($name in 'unit_id','release_id','abi') { Assert-Id $need[$name] }
                if ($need.Contains('optional') -and $need.optional -isnot [bool]) { throw 'bad_need' }
                $needs.Add($need.unit_id,[ordered]@{
                    unit_id=$need.unit_id; release_id=$need.release_id; abi=$need.abi; optional=[bool]$need.optional
                })
            }
            $target = "$($build.variant):$($build.os):$($build.arch):$($build.backend)"
            $builds.Add($target,[ordered]@{
                variant=$build.variant; os=$build.os; arch=$build.arch; backend=$build.backend
                requirements=(Get-Requirements $build $Unit.kind); roles=@($roles.Values); needs=@($needs.Values)
            })
        }
        $key = "$($Unit.unit_id):$($release.release_id)"
        $data = [ordered]@{
            release_id=$release.release_id; version=$release.version; order=$release.order
            protocol=$release.protocol; abi=$release.abi; withdrawn=[bool]$release.withdrawn
            reason=$release.reason; builds=@($builds.Values)
        }
        $Catalogue.releases.Add($key,@{
            key=$key; unit=$unitData; data=$data; builds=$builds; errors=$errors; consumers=@{}; rows=@{}
            extension=$Extension; provider=$Provider
        })
    }
}

function Get-LegacyAlias($Id, $Platform, $Backend) {
    $alias = $Id
    if ($Id -ceq 'higgs-engine') {
        if ($Backend -cnotin 'cpu','vulkan','cuda12','cuda13','metal') { throw 'ambiguous_alias' }
        $alias = "audiocpp-$Backend"
    } elseif ($Id -ceq 'llama-cuda13') {
        if ($Backend -cne 'cuda13' -or $Platform -cnotin 'windows','linux') { throw 'alias_backend_mismatch' }
        $alias = 'llama'
    } elseif ($Id -ceq 'llama-cpu' -and $Platform -ceq 'macos') {
        if ($Backend -cne 'metal') { throw 'alias_backend_mismatch' }
        $alias = 'llama-metal'
    } elseif ($Id -ceq 'llama') {
        if ($Backend -cin 'cpu','vulkan','cuda12') { $alias = "llama-$Backend" }
        elseif ($Backend -cnotin 'cuda13','metal') { throw 'ambiguous_alias' }
    } elseif ($Id -ceq 'qwen3-tts-cuda') {
        if ($Backend -cnotin 'cuda12','cuda13') { throw 'ambiguous_alias' }
        $alias = "qwen3-tts-$Backend"
    } elseif ($Id -cmatch '^(audiocpp|llama|qwen3-tts)-(cuda12|cuda13|cpu|vulkan|metal)$' -and $Matches[2] -cne $Backend) {
        throw 'alias_backend_mismatch'
    }
    if ($Platform -cne 'all') { $alias += "@$Platform" }
    return $alias
}

function Get-ProfileSources([string]$Directory) {
    if (![IO.Directory]::Exists($Directory)) { return }
    foreach ($root in [IO.DirectoryInfo]::new($Directory).GetFileSystemInfos()) {
        if ($root.Name -ine 'profiles') { continue }
        if (!$root.Name.Equals('profiles') -or $root -isnot [IO.DirectoryInfo]) { throw 'profile_directory' }
        $null = Get-LocalPath $root.FullName
        $slots = New-Index
        $table = Join-Path $PSScriptRoot '../crates/speech-server/src/engines/profiles/slot_names.tsv'
        foreach ($line in [IO.File]::ReadAllLines($table)) {
            $slug,$family,$stages = $line.Split("`t")
            $slots.Add($slug,@{family=$family; stages=$stages.Split(',')})
        }
        foreach ($folder in $root.GetFileSystemInfos()) {
            $null = Get-LocalPath $folder.FullName
            if ($folder -isnot [IO.DirectoryInfo] -or $folder.Name -cnotmatch '^(audio|analysis|tts)\z') {
                throw 'profile_directory'
            }
            foreach ($entry in $folder.GetFileSystemInfos()) {
                $path = Get-LocalPath $entry.FullName
                if ($entry -isnot [IO.FileInfo] -or $entry.Name -cnotmatch '^([a-z0-9_]+)\.json\z') {
                    throw 'profile_filename'
                }
                $slot = $slots[$Matches[1]]
                if (!$slot) { throw 'unknown_profile' }
                if ($slot.family -cne $folder.Name) { throw 'profile_owner' }
                $key = "profiles/$($folder.Name)/$($entry.Name)"
                if (!(Test-InDirectory $path $Directory)) { throw 'profile_directory' }
                @{key=$key; path=$path; slot=$slot}
            }
        }
    }
}

function Read-Sources([string]$Directory) {
    $catalogue = @{
        files=(New-Index); units=(New-Index); releases=(New-Index); bindings=(New-Index); providers=(New-Index)
        withdrawals=(New-Index); upgrades=$null
    }
    $ledger = Get-LocalPath ([IO.Path]::Combine($Directory,'engine-upgrades.json'))
    if (Test-Path -LiteralPath $ledger) {
        $bytes = [IO.File]::ReadAllBytes($ledger)
        $catalogue.providers.Add('engine-upgrades.json',(Get-Digest $bytes))
        $catalogue.upgrades = Convert-Document $bytes
    }
    $pendingUnits = [Collections.Generic.List[object]]::new()
    $pins = @{}
    $aliases = @{}
    $inputs = New-Index
    foreach ($name in $sourceNames) {
        $path = Get-LocalPath ([IO.Path]::Combine($Directory,$name))
        if (!(Test-Path -LiteralPath $path)) { continue }
        $inputs.Add($name,@{path=$path})
    }
    foreach ($profile in Get-ProfileSources $Directory) { $inputs.Add($profile.key,$profile) }
    foreach ($name in $inputs.Keys) {
        $slot = $inputs[$name].slot
        $owner = if ($slot) { "$($slot.family).json" } else { $name }
        $bytes = [IO.File]::ReadAllBytes((Get-LocalPath $inputs[$name].path))
        $catalogue.providers.Add($name,(Get-Digest $bytes))
        $source = Convert-Document $bytes
        $optional = if ($slot) { 'extensions stages' } else { 'extensions' }
        Assert-Fields $source 'format files units proofs bindings' $optional
        if ($source.Contains('extensions')) { Assert-Arrays $source 'extensions' }
        $extensions = Get-UniqueIds $source.extensions
        foreach ($id in $extensions) {
            if ($id -cnotin $source.units.unit_id) { throw 'unknown_extension' }
        }
        Assert-Arrays $source 'files units proofs bindings'
        if ($slot) {
            if (!$source.units.Count) { throw 'empty_profile' }
            if ($source.Contains('stages')) {
                Assert-Arrays $source 'stages'
                if (!$source.stages.Count) { throw 'profile_stage' }
                foreach ($stage in (Get-UniqueIds $source.stages)) {
                    if ($stage -cnotin $slot.stages) { throw 'profile_stage' }
                }
            }
            foreach ($unit in $source.units) {
                if ($unit.family -cne $slot.family -or $unit.kind -cne 'model') { throw 'profile_owner' }
            }
            foreach ($file in $source.files) {
                if ($file.root -cne 'models') { throw 'profile_root' }
            }
        }
        if ($source.format -isnot [uint64] -or $source.format -ne 1) { throw 'bad_source_format' }
        $proofs = New-Index
        foreach ($proof in $source.proofs) {
            Assert-Id $proof.file_id
            $proofs.Add($proof.file_id,$proof)
        }
        foreach ($file in $source.files) {
            Assert-Id $file.file_id
            if ($catalogue.files.ContainsKey($file.file_id)) { throw 'duplicate_file' }
            $node = Read-SourceFile $file $proofs[$file.file_id] $pins
            $node.provider = $owner
            $node.source = $name
            $catalogue.files.Add($file.file_id,$node)
            [void]$proofs.Remove($file.file_id)
        }
        if ($proofs.Count) { throw 'orphan_proof' }
        foreach ($binding in $source.bindings) {
            Assert-Fields $binding 'platform id dest_rel alias unit_id release_id variant file_id' 'replaces'
            foreach ($field in 'unit_id','release_id','variant','file_id','id') { Assert-Id $binding[$field] }
            Assert-Relative $binding.dest_rel
            if ($binding.platform -isnot [string] -or $binding.platform -cnotin ($platforms + 'all') -or
                $binding.alias -isnot [string]) { throw 'bad_binding' }
            if ($binding.Contains('replaces') -and !(Test-Hash $binding.replaces)) { throw 'bad_replacement' }
            $rowKey = "$($binding.platform):$($binding.id)"
            if ($aliases.ContainsKey($binding.alias)) {
                $prior = $aliases[$binding.alias]
                if ($prior.row -cne $rowKey -or ($prior.source -cne $name -and
                    ($slot -or $prior.source.StartsWith('profiles/')))) { throw 'alias_collision' }
            } else { $aliases.Add($binding.alias,@{row=$rowKey; source=$name}) }
            $bindingKey = "$rowKey/$($binding.dest_rel)"
            if ($catalogue.bindings.ContainsKey($bindingKey)) { throw 'destination_conflict' }
            $catalogue.bindings.Add($bindingKey,@{ data=$binding; provider=$name })
        }
        foreach ($unit in $source.units) {
            $pendingUnits.Add(@{unit=$unit; provider=$owner; source=$name; extension=($unit.unit_id -cin $extensions)})
        }
    }
    foreach ($item in $pendingUnits) {
        if ($item.unit.unit_id -is [string] -and $catalogue.units.ContainsKey($item.unit.unit_id)) {
            throw 'duplicate_unit'
        }
        Read-Unit $item.unit $catalogue $item.provider $item.extension
        foreach ($release in $item.unit.releases) {
            $node = $catalogue.releases["$($item.unit.unit_id):$($release.release_id)"]
            $node.source = $item.source
            foreach ($role in $node.data.builds.roles) {
                $origin = $catalogue.files[$role.file_id].source
                if ($origin -cne $item.source -and ($origin.StartsWith('profiles/') -or
                    $item.source.StartsWith('profiles/'))) { throw 'profile_file_owner' }
            }
        }
    }
    $owners = @{}
    $places = @{}
    foreach ($file in $catalogue.files.Values) {
        foreach ($path in $file.destinations) {
            if (!$owners.ContainsKey($path)) {
                Add-Destination $places $path
                $owners[$path] = @()
            }
            foreach ($other in $owners[$path]) {
                if (!$file.platforms.Count -or !$other.platforms.Count -or $file.platforms.Contains('any') -or
                    $other.platforms.Contains('any') -or $file.platforms.Overlaps($other.platforms)) {
                    throw 'destination_conflict'
                }
                # Distinct OS sets cannot be installed in a single host plan.
                # Same-OS, wildcard and unreferenced pins still collide above.
            }
            $owners[$path] += $file
        }
    }
    foreach ($release in $catalogue.releases.Values) {
        foreach ($role in $release.data.builds.roles) {
            $release.errors.UnionWith($catalogue.files[$role.file_id].errors)
        }
    }
    return $catalogue
}

function Connect-Bindings($Catalogue) {
    foreach ($link in $Catalogue.bindings.Values) {
        $binding = $link.data
        $release = $Catalogue.releases["$($binding.unit_id):$($binding.release_id)"]
        $file = $Catalogue.files[$binding.file_id]
        if (!$release -or !$file) { throw 'unknown_consumer' }
        if ($link.provider -cne $release.source -and ($link.provider.StartsWith('profiles/') -or
            $release.source.StartsWith('profiles/'))) { throw 'profile_binding_owner' }
        if ($release.extension -or $file.extension -or $file.data.root -ceq 'voice') { throw 'extension_binding' }
        if ($file.path -cne $binding.dest_rel) { throw 'binding_path_mismatch' }
        $os = if ($binding.platform -ceq 'all') { 'any' } else { $binding.platform }
        foreach ($target in $release.builds.Keys) {
            $build = $release.builds[$target]
            if ($build.variant -cne $binding.variant -or $build.os -cne $os -or
                $binding.file_id -cnotin $build.roles.file_id) { continue }
            if ($link.build) { throw 'ambiguous_consumer' }
            $link.build = $build
            $release.consumers["$target/$($binding.file_id)"] = $true
        }
        if (!$link.build) { throw 'binding_role_or_platform_mismatch' }
        # One native engine archive serves all backends of this OS. The
        # codec and the optional backend modules have their own bindings.
        if ($binding.id -ceq 'qwen3-tts-engine' -and $binding.unit_id -ceq $binding.id -and
            $file.data.role -ceq 'engine' -and $link.build.backend -cin 'cpu','metal') {
            foreach ($target in $release.builds.Keys) {
                $other = $release.builds[$target]
                if ($other.os -ceq $os -and $other.arch -ceq $link.build.arch -and
                    $other.variant -ceq "bundle-$($other.backend)" -and $binding.file_id -cin $other.roles.file_id) {
                    $release.consumers["$target/$($binding.file_id)"] = $true
                }
            }
        }
        $expected = Get-LegacyAlias $binding.id $binding.platform $link.build.backend
        if ($expected -cne $binding.alias) { throw 'alias_mismatch' }
        $link.file = $file
        $link.release = $release
        $release.rows["$($binding.platform):$($binding.id)"] = $true
    }
    foreach ($file in $Catalogue.files.Values) {
        if (!$file.platforms.Count) { [void]$file.errors.Add('missing_consumer') }
    }
    foreach ($release in $Catalogue.releases.Values) {
        if ($release.extension) { continue }
        foreach ($target in $release.builds.Keys) {
            foreach ($role in $release.builds[$target].roles) {
                if (!$release.consumers.ContainsKey("$target/$($role.file_id)")) {
                    [void]$release.errors.Add('missing_binding')
                }
            }
        }
    }
}

function Test-DependencyGraph($Catalogue) {
    foreach ($root in $Catalogue.releases.Values) {
        foreach ($build in $root.data.builds) {
            $stack = [Collections.Generic.Stack[object]]::new()
            $stack.Push(@{release=$root; build=$build})
            $selected = @{}
            $active = @{}
            while ($stack.Count) {
                $step = $stack.Pop()
                $release = $step.release
                $id = $release.unit.unit_id
                if ($step.leave) { $active.Remove($id); continue }
                if ($active.ContainsKey($id)) { throw 'dependency_cycle' }
                if ($selected.ContainsKey($id)) {
                    if ($selected[$id] -cne $release.key) { throw 'version_conflict' }
                    continue
                }
                $active[$id] = $true
                $selected[$id] = $release.key
                $stack.Push(@{release=$release; leave=$true})
                foreach ($need in $step.build.needs) {
                    $dependency = $Catalogue.releases["$($need.unit_id):$($need.release_id)"]
                    if ($need.optional) { continue }
                    if (!$dependency) { [void]$root.errors.Add('missing_dependency'); continue }
                    if ($dependency.data.abi -cne $need.abi) { [void]$root.errors.Add('dependency_abi'); continue }
                    if ($dependency.data.withdrawn) { [void]$root.errors.Add('dependency_withdrawn'); continue }
                    $matchesHost = @(
                        foreach ($candidate in $dependency.data.builds) {
                            if ($candidate.os -ceq 'any' -or ($build.os -ceq 'any' -and !$root.extension) -or
                                ($candidate.os -ceq $build.os -and $candidate.arch -ceq $build.arch -and
                                 $candidate.backend -ceq $build.backend)) { $candidate }
                        }
                    )
                    if (!$matchesHost.Count) { [void]$root.errors.Add('dependency_platform'); continue }
                    if ($matchesHost.Count -eq 1) {
                        $stack.Push(@{release=$dependency; build=$matchesHost[0]})
                    } elseif ($root.extension) {
                        [void]$root.errors.Add('ambiguous_dependency')
                    }
                }
            }
        }
    }
}

function Get-SourceFindings($File) {
    if (!(Test-Hash $File.sha256)) { 'invalid_inventory_sha256' }
    if (!$File.size) { 'zero_inventory_bytes' }
    if (!(Test-Address $File.url)) { 'invalid_inventory_url' }
    if ($File.match -ceq 'wrong' -or
        ($File.Contains('override_sha256') -and $File.override_sha256 -cne $File.sha256)) { 'inventory_delta' }
}

# Changes of installation layout are not schema-1 overrides. The signed
# packages use the host's module slots; an old client must never receive a
# replacement binary under a path belonging to a different installation.
function Connect-UpgradeLedger($Audit, $Catalogue, $Digest, $InventoryLinks) {
    if (!$Catalogue.providers.ContainsKey('engine-upgrades.json')) { return }
    $ledger = $Catalogue.upgrades
    Assert-Fields $ledger 'format inventory_sha256 moves withdrawals'
    Assert-Arrays $ledger 'moves withdrawals'
    if ($ledger.format -isnot [uint64] -or $ledger.format -ne 1 -or
        $ledger.inventory_sha256 -isnot [string] -or $ledger.inventory_sha256 -cne $Digest -or
        $Digest -cne '6ffead3a7b96051beff287ae4c99c7453338cc8253b24041445027b9e3bfab15') {
        throw 'upgrade_inventory_mismatch'
    }
    if ($ledger.moves.Count -ne 25) { throw 'incomplete_upgrade_ledger' }
    # Only explicit, non-installable tombstones can be carried into the
    # signed document. Keep the node blocked, including for dependency checks.
    foreach ($entry in $ledger.withdrawals) {
        Assert-Fields $entry 'unit_id release_id reason_sha256'
        Assert-Id $entry.unit_id
        Assert-Id $entry.release_id
        $key = "$($entry.unit_id):$($entry.release_id)"
        $release = $Catalogue.releases[$key]
        if (!(Test-Hash $entry.reason_sha256) -or !$release -or
            $release.source -cne 'audio.json' -or $release.unit.kind -cne 'model' -or
            !$release.data.withdrawn -or !$release.data.reason -or $release.data.builds.Count -or
            $release.rows.Count -or $release.consumers.Count -or
            ($release.extension -and $entry.unit_id -cnotin 'voxcpm2','fish-audio') -or
            $release.errors.Count -ne 1 -or !$release.errors.Contains('withdrawn') -or
            (Get-Digest ([Text.Encoding]::UTF8.GetBytes($release.data.reason))) -cne $entry.reason_sha256) {
            throw 'unsafe_withdrawal'
        }
        $Catalogue.withdrawals.Add($key,$entry.reason_sha256)
    }

    $legacy = New-Index
    foreach ($key in $Audit.rows.Keys) {
        $row = $Audit.rows[$key]
        if ($row.data.kind -cne 'engine' -or $row.files.Count -ne 1) { continue }
        $original = $row.data.files[0]
        if (!(Test-Hash $original.sha256)) { continue }
        $legacy.Add("$($row.data.platform):$($original.sha256)",$key)
    }
    $retired = New-ReasonSet
    $servers = New-Index
    $migrations = New-Index
    foreach ($move in $ledger.moves) {
        Assert-Fields $move 'action platform backend from_sha256 unit_id release_id'
        foreach ($field in 'action','platform','backend','unit_id','release_id') { Assert-Id $move[$field] }
        if (!(Test-Hash $move.from_sha256)) { throw 'bad_upgrade_hash' }
        $key = $legacy["$($move.platform):$($move.from_sha256)"]
        if (!$key) { throw 'unknown_upgrade_source' }
        $row = $Audit.rows[$key]
        $path = $row.data.files[0].dest_rel
        $os = $row.data.platform
        $arch = $row.data.arch
        $backend = $row.data.backend
        if ($os -ceq 'macos' -and $backend -ceq 'metal/cpu-slot') { $backend = 'metal' }
        if ($row.migration -or $InventoryLinks.ContainsKey("$key/$path") -or $row.errors.Count -or
            $move.backend -cne $backend) { throw 'upgrade_source_conflict' }
        $llama = $row.data.family -ceq 'llama.cpp'
        $slot = if ($llama) {
            switch ($backend) { 'metal' { 'llama-cpu' } 'cuda13' { 'llama' } default { "llama-$backend" } }
        } elseif ($backend -ceq 'cuda13') { 'audiocpp' } else { "audiocpp-$backend" }
        $exe = if ($llama) { 'llama-server' } else { 'audiocpp_server' }
        if ($os -ceq 'windows') { $exe += '.exe' }
        if ($move.action -ceq 'retire-asr') {
            if ($migrations.ContainsKey("$os/$backend") -or !$retired.Add($move.from_sha256)) {
                throw 'unexpected_retirement'
            }
            $migrations.Add("$os/$backend","$($move.unit_id):$($move.release_id)")
        } elseif ($move.action -ceq 'relocate') {
            $identity = if ($llama) { if ($backend -ceq 'metal') { 'llama-cpu' } else { "llama-$backend" } }
                        else { "audiocpp-$backend" }
            $stem = if ($llama) { '_llama' } else { '_server' }
            $suffix = if ($os -ceq 'windows') { '.zip' } else { '.tar.gz' }
            $lookup = if ($llama) { 'llama' } else { 'higgs-engine' }
            if ((!$llama -and $row.data.family -cne 'audio.cpp') -or $row.data.id -cne $identity -or
                $lookup -cnotin $row.data.runtime_ids -or $path -cne "tools/$slot/$stem$suffix" -or
                $row.markers.Count -ne 1 -or !$row.markers.ContainsKey("tools/$slot/$exe")) {
                throw 'upgrade_slot_mismatch'
            }
            if (!$llama) { $servers.Add("$os/$backend","$($move.unit_id):$($move.release_id)") }
        } else { throw 'bad_upgrade_action' }

        $release = $Catalogue.releases["$($move.unit_id):$($move.release_id)"]
        $contract = if ($llama) { 'analysis.json:analysis:llama-server:openai-v1' } else { 'audio.json:audio:audiocpp:v1' }
        if (!$release -or !$release.extension -or $release.unit.kind -cne 'engine' -or
            "$($release.source):$($release.unit.family):$($release.data.protocol):$($release.data.abi)" -cne $contract -or
            $release.errors.Count -or $release.data.withdrawn) { throw 'invalid_upgrade_release' }
        $build = $release.builds["bundle-$backend" + ":$os" + ":$arch" + ":$backend"]
        if (!$build -or $build.needs.Count -or $build.roles.Count -ne 1 -or
            $build.roles[0].role -cne 'server') { throw 'missing_upgrade_build' }
        $file = $Catalogue.files[$build.roles[0].file_id]
        $base = "modules/$($move.unit_id)/$($move.release_id)/$os-$arch/$slot"
        if (!$file -or $file.source -cne $release.source -or $file.errors.Count -or
            $file.data.marker -cne "$base/$exe" -or $file.data.root -cne 'tools' -or
            $file.data.extract -cne 'flat' -or $file.data.role -cne 'server') { throw 'invalid_upgrade_file' }
        $row.migration = [ordered]@{
            action=$move.action; from_sha256=$move.from_sha256; source=$release.source
            unit_id=$move.unit_id; release_id=$move.release_id; variant=$build.variant
            file_id=$file.data.file_id; marker=$file.data.marker; artifact_sha256=$file.data.sha256
        }
        $release.rows.Add($key,$true)
    }
    # SPE-ENG-REMOVE: all seven retired native ASR hashes in the original
    # inventory, sorted ordinally and joined with LF. No other retirements.
    if ($retired.Count -ne 7 -or $servers.Count -ne 9 -or (Get-Digest ([Text.Encoding]::UTF8.GetBytes((@($retired) -join [char]10)))) -cne
        'ed05bd6ba17591ec4a574b4b4997e21b9850ed673bda9e91eb72d9f21d2c529c') {
        throw 'unexpected_retirement'
    }
    foreach ($target in $migrations.Keys) {
        if ($servers[$target] -cne $migrations[$target]) { throw 'different_asr_server' }
    }
    # A replacement engine alone is not an ASR migration. Preserve the
    # independently installed recognition, language and VAD model bindings.
    foreach ($model in 'parakeet','parakeet-ultra','asr-gguf-gigaam-v4','asr-gguf-gigaam-multilingual',
        'asr-gguf-nemotron','crisperwhisper-turbo','langid','silero-vad') {
        $weights = $Audit.rows["all:$model"]
        if (!$weights -or !$weights.files.Count) { throw 'missing_asr_weights' }
        foreach ($path in $weights.files.Keys) {
            $link = $InventoryLinks["all:$model/$path"]
            if (!$link -or $link.release.unit.kind -cne 'model' -or
                $link.release.unit.unit_id -cne $model -or $link.release.errors.Count -or
                $link.release.data.withdrawn -or $link.file.errors.Count) { throw 'missing_asr_weights' }
        }
    }
}

function Compare-Inventory($Audit, $Catalogue, $Digest) {
    foreach ($release in $Catalogue.releases.Values) {
        if ($release.unit.unit_id -cin $Audit.reserved -or $release.unit.unit_id -cin $Audit.adjacent.Values.id) {
            throw 'non_filespec_unit'
        }
        if (!$release.extension -or $Catalogue.withdrawals.ContainsKey($release.key)) { continue }
        foreach ($row in $Audit.rows.Values) {
            if ($row.data.id -ceq $release.unit.unit_id -or ($release.unit.family -ceq 'audio' -and
                $release.data.protocol -cin 'audio8','audiocpp' -and $release.unit.unit_id -cin $row.data.runtime_ids)) {
                throw 'extension_overlaps_inventory'
            }
            foreach ($role in $release.data.builds.roles) {
                $file = $Catalogue.files[$role.file_id]
                if ($file.path -in $row.data.files.dest_rel -or $file.path -in $row.data.markers.rel) {
                    throw 'extension_overlaps_inventory'
                }
                foreach ($target in $file.targets.Keys) {
                    if ($target -in $row.data.files.dest_rel -or $target -in $row.data.markers.rel) {
                        throw 'extension_overlaps_inventory'
                    }
                }
            }
        }
    }
    $inventoryLinks = New-Index
    foreach ($link in $Catalogue.bindings.Values) {
        $binding = $link.data
        $rowKey = "$($binding.platform):$($binding.id)"
        $row = $Audit.rows[$rowKey]
        $path = $binding.dest_rel
        $pin = $link.file.data
        # The old installer reserves one CUDA basename for either major.
        # Validate the new disjoint source before mapping that one legacy row.
        if ($binding.id -cin 'qwen3-tts-cuda12','qwen3-tts-cuda13') {
            $backend = $binding.id.Substring('qwen3-tts-'.Length)
            $leaf = if ($binding.platform -ceq 'windows') { 'ggml-cuda.dll' } else { 'libggml-cuda.so' }
            if ($binding.unit_id -cne $binding.id -or $binding.platform -cnotin 'windows','linux' -or
                $link.provider -cne 'tts.json' -or $link.file.provider -cne 'tts.json' -or
                $pin.root -cne 'models' -or $pin.role -cne 'module' -or $pin.extract -cne 'none' -or
                $pin.marker -cne $pin.path -or $binding.variant -cne "bundle-$backend" -or
                $path -cne "models/qwen3-tts/$backend/$leaf") { throw 'binding_path_mismatch' }
            $path = "models/qwen3-tts/$leaf"
        }
        # The package parser canonicalizes this transport path before reserving destinations.
        if ($pin.file_id -ceq 'drama3-gitattributes' -and $pin.role -ceq 'gitattributes' -and
            $pin.root -ceq 'models' -and $pin.extract -ceq 'none' -and $pin.path.Equals('drama3/gitattributes')) {
            if ($link.provider -cne 'tts.json' -or $link.file.provider -cne 'tts.json' -or
                $binding.id -cne 'drama3' -or $binding.unit_id -cne 'drama3' -or
                $binding.platform -cnotin 'windows','linux' -or !$path.Equals('models/drama3/gitattributes')) {
                throw 'binding_path_mismatch'
            }
            if ($row -and $path -in $row.files.Keys) { throw 'destination_conflict' }
            $path = 'models/drama3/.gitattributes'
        }
        if (!$row -or !$row.files.ContainsKey($path)) { throw 'unknown_inventory_binding' }
        if ('voxcpm2-training-q8' -cin $binding.id,$binding.unit_id -and
            ($binding.id -cne $binding.unit_id -or $link.provider -cne 'tts.json' -or $row.files.Count -ne 1)) {
            throw 'binding_path_mismatch'
        }
        $inventoryLinks.Add("$rowKey/$path",$link)
    }
    Connect-UpgradeLedger $Audit $Catalogue $Digest $inventoryLinks
    foreach ($key in $Audit.rows.Keys) {
        $row = $Audit.rows[$key]
        $inputRow = $row.data
        $row.links = New-Index
        $targets = New-Index
        $destinations = @{}
        foreach ($path in $row.files.Keys) {
            $original = $row.files[$path]
            $link = $inventoryLinks["$key/$path"]
            $findings = @(Get-SourceFindings $original)
            if ($inputRow.blockers.Count) { $findings += 'audit_blocker' }
            if ($null -ne $inputRow.declared_bytes -and $inputRow.declared_bytes -ne $inputRow.files_bytes) {
                $findings += 'declared_size_mismatch'
            }
            $errors = New-ReasonSet
            $row.links.Add($path,@{ source=$link; findings=$findings; errors=$errors })
            if ($row.migration) { continue }
            if (!$link) {
                if ($path.Split('/')[-1].Equals('.gitattributes')) { [void]$errors.Add('unsupported_path') }
                [void]$errors.Add('missing_source')
                if ($original.extract -cne 'None') { [void]$errors.Add('missing_contents') }
                foreach ($reason in $findings) { [void]$errors.Add($reason) }
                continue
            }
            $binding = $link.data
            $file = $link.file.data
            $build = $link.build
            $backend = switch -CaseSensitive ($inputRow.backend) {
                'cpu+modules' { 'cpu' }
                'metal/cpu-slot' { 'metal' }
                'native' {
                    if ($inputRow.id -cin 'ytdlp','ffmpeg' -and $inputRow.kind -ceq 'tool') { 'cpu' }
                    else { $inputRow.backend }
                }
                default { $inputRow.backend }
            }
            if ($build.arch -cne $inputRow.arch -or $build.backend -cne $backend -or
                ($inputRow.kind -cne 'mixed' -and $link.release.unit.kind -cne $inputRow.kind)) {
                throw 'inventory_variant_mismatch'
            }
            $macLlamaSlot = $inputRow.platform -ceq 'macos' -and $inputRow.id -ceq 'llama-cpu'
            if ($macLlamaSlot -and $inputRow.backend -cne 'metal/cpu-slot') {
                throw 'inventory_variant_mismatch'
            }
            if (($macLlamaSlot -or $inputRow.id -ceq 'llama-cuda13') -and 'llama' -cnotin $inputRow.runtime_ids) {
                throw 'alias_mismatch'
            }
            if ($row.alias -and $row.alias -cne $binding.alias) { throw 'alias_conflict' }
            $row.alias = $binding.alias
            if ($file.extract -cne $original.extract.ToLowerInvariant()) { [void]$errors.Add('extract_mismatch') }
            $changed = $file.bytes -ne $original.size -or $file.sha256 -cne $original.sha256 -or
                !$file.url.Equals($original.url)
            if ($binding.replaces -and $binding.replaces -cne $Digest) { [void]$errors.Add('wrong_replacement_digest') }
            if (($changed -or $findings.Count) -and !$binding.replaces) {
                foreach ($reason in $findings) { [void]$errors.Add($reason) }
                [void]$errors.Add('unconfirmed_delta')
            }
            foreach ($reason in $link.file.errors) { [void]$errors.Add($reason) }
            $hasMarker = $false
            $mapped = $path -cne $binding.dest_rel
            foreach ($sourceTarget in $link.file.targets.Keys) {
                $target = if ($mapped) { $path } else { $sourceTarget }
                Add-Destination $destinations $target -InventoryFile:$mapped
                $targets.Add($target,$link.file.targets[$sourceTarget])
                if ($row.markers.ContainsKey($target)) { $hasMarker = $true }
            }
            if ($hasMarker -and $null -eq $file.marker) { [void]$errors.Add('missing_marker') }
            if ($null -ne $file.marker -and !$row.markers.ContainsKey("$($roots[$file.root])/$($file.marker)") -and
                !($mapped -and $hasMarker -and $file.marker -ceq $file.path -and
                    $binding.id -cin 'qwen3-tts-cuda12','qwen3-tts-cuda13')) {
                [void]$errors.Add('undeclared_marker')
            }
        }
        if ($row.migration) { continue }
        foreach ($name in $row.markers.Keys) {
            if (!$targets.ContainsKey($name)) { [void]$row.errors.Add('missing_marker') }
            elseif ($row.markers[$name] -and $row.markers[$name] -ne $targets[$name]) {
                # A direct schema-1 override replaces its own size marker (components::apply).
                # Archive member sizes and unrelated markers must never inherit this exemption.
                $match = $row.links[$name]
                $before = $row.files[$name]
                if (!$match -or !$match.source -or $match.source.data.replaces -cne $Digest -or
                    $before.extract -cne 'None' -or $before.size -ne $row.markers[$name] -or
                    $match.source.file.data.extract -cne 'none' -or $match.source.file.data.bytes -ne $targets[$name] -or
                    $match.errors.Count) {
                    [void]$row.errors.Add('marker_size_mismatch')
                }
            }
        }
        foreach ($item in $row.links.Values) {
            if ($item.errors.Count) { [void]$row.errors.Add('incomplete_row') }
        }
    }

    # A legacy group and a package release are indivisible, including across mixed rows.
    do {
        $changed = $false
        foreach ($release in $Catalogue.releases.Values) {
            foreach ($key in $release.rows.Keys) {
                $row = $Audit.rows[$key]
                if ($row.errors.Count -and !$release.errors.Count) {
                    $changed = $release.errors.Add('blocked_row')
                }
                if ($release.errors.Count -and !$row.errors.Count) {
                    $changed = $row.errors.Add('blocked_release')
                }
            }
            if ($release.errors.Count) { continue }
            foreach ($build in $release.data.builds) {
                foreach ($need in $build.needs) {
                    if (!$need.optional -and $Catalogue.releases["$($need.unit_id):$($need.release_id)"].errors.Count) {
                        if ($release.errors.Add('blocked_dependency')) { $changed = $true }
                    }
                }
            }
        }
    } while ($changed)
}

function New-DraftDocuments($Audit, $Catalogue, $Digest, $Number, $Date) {
    $components = New-Index
    $draft = [ordered]@{
        schema=1; product='speech-studio'; revision=$Number; updated_at=$Date; components=$components
    }
    $approved = New-Index
    $issues = New-Index
    foreach ($key in $Catalogue.releases.Keys) {
        $release = $Catalogue.releases[$key]
        if ($Catalogue.withdrawals.ContainsKey($key)) {
            # No files, no installation. Retain the signed denial for exact-pin clients.
            $release.unit.releases += $release.data
            continue
        }
        if ($release.errors.Count) { $issues.Add("release:$key",@($release.errors)); continue }
        $release.unit.releases += $release.data
        foreach ($build in $release.data.builds) {
            foreach ($role in $build.roles) { $approved[$role.file_id] = $Catalogue.files[$role.file_id].data }
        }
    }
    foreach ($id in $Catalogue.files.Keys) {
        $file = $Catalogue.files[$id]
        if ($file.errors.Count) { $issues.Add("file:$id",@($file.errors)) }
    }
    $units = @(
        foreach ($unit in $Catalogue.units.Values) {
            if ($unit.releases.Count) {
                $unit.releases = @($unit.releases | Sort-Object -Property order -Descending)
                $unit
            }
        }
    )
    if ($units.Count) { $draft.packages = [ordered]@{format=1; files=@($approved.Values); units=$units} }
    $provenance = [ordered]@{inventory_sha256=$Digest; revision=$Number; sources=$Catalogue.providers}
    $inventory = [ordered]@{
        provenance=$provenance; rows=@(); non_filespec=@($Audit.adjacent.Values)
    }
    $coverage = [ordered]@{
        provenance=$provenance; counts=$Audit.counts; confirmed=0; blocked=0
        relocated=0; retired=0; withdrawals=$Catalogue.withdrawals
        accounted=0; artifacts=$approved.Count; bindings=@(); non_filespec=@(); extensions=@(); issues=$issues
    }
    foreach ($release in $Catalogue.releases.Values) {
        if (!$release.extension -or $Catalogue.withdrawals.ContainsKey($release.key)) { continue }
        $coverage.extensions += [ordered]@{
            key=$release.key; source=$release.source; source_sha256=$Catalogue.providers[$release.source]
            status=$(if ($release.errors.Count) { 'blocked' } else { 'confirmed' })
            reasons=@($release.errors); builds=$release.data.builds
        }
    }
    foreach ($key in $Audit.rows.Keys) {
        $row = $Audit.rows[$key]
        $normalized = [ordered]@{
            id=$row.data.id; platform=$row.data.platform; kind=$row.data.kind
            family=(Get-PublicTag $row.data.family); requirement=(Get-PublicTag $row.data.requirement)
            audit_blockers=$row.data.blockers.Count
            arch=$row.data.arch; backend=$row.data.backend; runtime_ids=$row.data.runtime_ids
            files_bytes=$row.data.files_bytes; markers=$row.markers; files=@()
        }
        $group = New-Index
        foreach ($path in $row.files.Keys) {
            $file = $row.files[$path]
            $item = $row.links[$path]
            $link = $item.source
            $hash = $null
            if (Test-Hash $file.sha256) { $hash = $file.sha256 }
            $normalized.files += [ordered]@{
                dest_rel=$path; size=$file.size; sha256=$hash; extract=$file.extract; match=$file.match
                version=(Get-PublicTag $file.version); unit=(Get-PublicTag $file.unit)
                url_sha256=(Get-Digest ([Text.Encoding]::UTF8.GetBytes($file.url))); findings=$item.findings
            }
            $errors = $item.errors
            $errors.UnionWith($row.errors)
            $record = [ordered]@{key="$key/$path"; status='blocked'; reasons=@()}
            if ($link) {
                $errors.UnionWith($link.release.errors)
                $binding = $link.data
                $record.source = $link.provider
                $record.file_id = $binding.file_id
                $record.unit_id = $binding.unit_id
                $record.release_id = $binding.release_id
                $record.variant = $binding.variant
                $record.alias = $binding.alias
                $record.replacement = [bool]$binding.replaces
            }
            if ($row.migration -and !$errors.Count) {
                $record.status = if ($row.migration.action -ceq 'retire-asr') { 'retired' } else { 'relocated' }
                $record.migration = $row.migration
                $coverage[$record.status]++
            } elseif ($errors.Count) {
                $coverage.blocked++
                $record.reasons = @($errors)
            } else {
                $coverage.confirmed++
                $record.status = 'confirmed'
                $pin = $link.file.data
                $group.Add($path,[ordered]@{url=$pin.url; size=$pin.bytes; sha256=$pin.sha256; mirrors=$pin.mirrors})
            }
            $coverage.bindings += $record
        }
        if ($group.Count) { $components.Add($row.alias,[ordered]@{files=$group}) }
        $inventory.rows += $normalized
    }
    foreach ($entry in $Audit.adjacent.Values) {
        $status = 'accounted'
        if ($entry.reasons.Count) { $status = 'blocked'; $coverage.blocked++ }
        else { $coverage.accounted++ }
        $coverage.non_filespec += [ordered]@{key=$entry.key; status=$status; standalone=$false; reasons=$entry.reasons}
    }
    $coverage.counts.non_filespec = $Audit.adjacent.Count
    if ($coverage.bindings.Count -ne $Audit.counts.bindings -or
        ($coverage.confirmed + $coverage.relocated + $coverage.retired + $coverage.blocked + $coverage.accounted) -ne
            ($Audit.counts.bindings + $Audit.adjacent.Count)) { throw 'incomplete_coverage' }
    return [ordered]@{
        'inventory.json'=$inventory; 'coverage.json'=$coverage; 'components.draft.json'=$draft
    }
}

if ($InventorySha256 -cnotmatch '^[0-9a-fA-F]{64}\z') { throw 'bad_inventory_digest' }
if (!$Revision) { throw 'bad_revision' }
[datetime]$parsedDate = [datetime]::MinValue
if (![datetime]::TryParseExact($UpdatedAt,'yyyy-MM-dd',[Globalization.CultureInfo]::InvariantCulture,
    [Globalization.DateTimeStyles]::None,[ref]$parsedDate)) { throw 'bad_date' }

$inputPath = Get-LocalPath $InventoryPath
$outputPath = Get-LocalPath $OutputDirectory
$providersPath = Get-LocalPath $SourcesDirectory
Assert-OutputDirectory $outputPath $inputPath $providersPath
$digest = $InventorySha256.ToLowerInvariant()
$audit = Read-Inventory (Read-Document $inputPath $digest)
$catalogue = Read-Sources $providersPath
Connect-Bindings $catalogue
Test-DependencyGraph $catalogue
Compare-Inventory $audit $catalogue $digest
$documents = New-DraftDocuments $audit $catalogue $digest $Revision $UpdatedAt
$report = $documents['coverage.json']
if ($Strict -and ($report.blocked -or $report.issues.Count)) { throw 'strict_blockers' }
Write-Results $outputPath $documents
Write-Output "bindings=$($report.bindings.Count) confirmed=$($report.confirmed) relocated=$($report.relocated) retired=$($report.retired) blocked=$($report.blocked) issues=$($report.issues.Count)"

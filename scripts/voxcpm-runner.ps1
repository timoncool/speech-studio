#requires -Version 7.2
<#
.SYNOPSIS
Offline VoxCPM2 supplier. Default: check the clean checkout and print the plan only.
.EXAMPLE
./scripts/voxcpm-runner.ps1 -SourceRoot D:/voxr -OutputRoot D:/work/build1 -Build
# In an x64 MSVC 14.44 shell with CUDA_PATH pointing at 13.3 and stable MSVC cached.
# Keep build1/target for inspection. Review build1/pair/provenance.json independently.
.EXAMPLE
./scripts/voxcpm-runner.ps1 -SourceRoot D:/voxr -OutputRoot D:/work/candidate1 -BuildRoot D:/work/build1/pair -ProvenanceSha256 $buildDigest -InventoryPath D:/audit/report.json -InventorySha256 $reportDigest
.DESCRIPTION
Use fresh local output paths, one writer. Build and packaging are separate so the
environment report can be taken on the exact pair before packaging. A prebuilt
pair needs the same provenance.json (plan plus programs, compact UTF8, LF).
Both lowercase SHA256s must come from independent review, not the input folders.

Report schema (UTF8 JSON); runs cover BOTH GPU paths, including observed dynamic
loads and independently confirmed build SM, not an enumeration of PATH:
  { "format":"voxcpm-environment-v1", "provenance_sha256":"...",
    "runs":[{"path":"voxcpm_clone.exe","sha256":"...","sm":"89",
             "complete":true,"dynamic":["nvcuda.dll"]}, ...],
    "files":[{"path":"cublas64_13.dll","bytes":123,"sha256":"...",
              "provider":"cuda-runtime","pin":"..."}, ...] }
Beside report.json put files/ containing exactly the listed files. For shared
cuda-runtime and vcruntime, pin is the reviewed Speech provider SHA256 (archive
or bundle manifest); supply the actual pinned members for inspection only.
For redistributable (reviewed CUDA redistribution rights) and legal omit pin.
Supply legal NOTICE.txt and THIRD-PARTY-LICENSES.txt covering linked code, plus
CUDA-LICENSE.txt for redistribution. The checkout's LICENSE and any NOTICE are
included separately. Unknown dependencies block packaging. No signing or install.
#>
[CmdletBinding(DefaultParameterSetName='Plan')]
param(
    [Parameter(Mandatory)][string]$SourceRoot,
    [Parameter(Mandatory)][string]$OutputRoot,
    [Parameter(Mandatory,ParameterSetName='Build')][switch]$Build,
    [Parameter(Mandatory,ParameterSetName='Package')][string]$BuildRoot,
    [Parameter(Mandatory,ParameterSetName='Package')][string]$ProvenanceSha256,
    [Parameter(Mandatory,ParameterSetName='Package')][string]$InventoryPath,
    [Parameter(Mandatory,ParameterSetName='Package')][string]$InventorySha256
)
$ErrorActionPreference = 'Stop'
$voxCommit = '6e48c3f1b66ce9106e6e885810d1b57304dd23e4'
$voxPrograms = 'voxcpm_clone.exe','voxcpm_finetune.exe'

function Get-VoxPath([string]$Path) {
    if (!$Path -or $Path -match '^[\\/]{2}|(^|[\\/])\.\.([\\/]|$)|[^\\/]\.[\\/]| [\\/]|[ .]\z|~[0-9]' -or
        ($Path -replace '^[a-zA-Z]:[\\/]', '') -match ':') { throw 'unsafe_path' }
    $full = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Path,$PWD.ProviderPath))
    if ($full -match '^[\\/]{2}' -or [IO.DriveInfo]::new([IO.Path]::GetPathRoot($full)).DriveType -eq 'Network') {
        throw 'nonlocal_path'
    }
    for ($item = [IO.DirectoryInfo]::new($full); $null -ne $item; $item = $item.Parent) {
        if ($null -ne $item.LinkTarget -or ($item.Attributes -ne -1 -and
            ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) { throw 'linked_path' }
    }
    return $full
}

function Assert-VoxDestination($Destination, $Inputs) {
    $separator = [IO.Path]::DirectorySeparatorChar
    foreach ($directory in $Inputs) {
        $left = $Destination.TrimEnd($separator) + $separator
        $right = $directory.TrimEnd($separator) + $separator
        if ($left.StartsWith($right,[StringComparison]::OrdinalIgnoreCase) -or
            $right.StartsWith($left,[StringComparison]::OrdinalIgnoreCase)) { throw 'output_not_separate' }
    }
    if ($Destination -match '(^|[\\/])(docs[\\/]components|release|releases|publish|models|tools|runtime|voice|training|staging|\.git)([\\/]|$)') {
        throw 'protected_destination'
    }
    if (Test-Path -LiteralPath $Destination) { throw 'destination_exists' }
    for ($parent = [IO.Directory]::GetParent($Destination); $parent; $parent = $parent.Parent) {
        foreach ($marker in 'models/active.json','speech-studio.exe','speech-server.exe','portable.flag','SHA256SUMS.txt','latest.json','components.json') {
            if ([IO.File]::Exists([IO.Path]::Combine($parent.FullName,$marker))) { throw 'protected_destination' }
        }
    }
}

function Assert-VoxDirectory($Directory, $Names) {
    $entries = [IO.DirectoryInfo]::new((Get-VoxPath $Directory)).GetFileSystemInfos()
    if ($entries.Count -ne $Names.Count) { throw 'unexpected_directory_contents' }
    foreach ($item in $entries) {
        if ($item.Name -cnotin $Names -or $item -isnot [IO.FileInfo] -or
            ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'unexpected_directory_contents' }
    }
}

function Get-VoxHash([IO.Stream]$Stream) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [Convert]::ToHexString($sha.ComputeHash($Stream)).ToLowerInvariant() }
    finally { $sha.Dispose() }
}

function Get-VoxFile($Directory, $Name, $Role) {
    $path = Get-VoxPath ([IO.Path]::Combine($Directory,$Name))
    $stream = [IO.File]::OpenRead($path)
    try {
        if (!$stream.Length) { throw "empty_file:$Name" }
        return [ordered]@{path=$Name; role=$Role; bytes=$stream.Length; sha256=(Get-VoxHash $stream)}
    } finally { $stream.Dispose() }
}

function ConvertTo-VoxJson($Value) {
    return (ConvertTo-Json -InputObject $Value -Depth 16 -Compress -WarningAction Stop) + "`n"
}

function Write-VoxJson($Path, $Value) {
    $bytes = [Text.Encoding]::UTF8.GetBytes((ConvertTo-VoxJson $Value))
    $stream = [IO.File]::Open($Path,'CreateNew','Write','None')
    try { $stream.Write($bytes,0,$bytes.Length) } finally { $stream.Dispose() }
    if (![Convert]::ToBase64String($bytes).Equals([Convert]::ToBase64String([IO.File]::ReadAllBytes($Path)))) {
        throw 'written_json_mismatch'
    }
}

function Read-VoxEvidence($Path, $Digest) {
    $bytes = [IO.File]::ReadAllBytes((Get-VoxPath $Path))
    $actual = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
    if (!$actual.Equals($Digest)) { throw 'evidence_digest_mismatch' }
    return [Text.UTF8Encoding]::new($false,$true).GetString($bytes)
}

function Invoke-VoxProcess($Program, $Arguments, $Directory, $Variables) {
    $start = [Diagnostics.ProcessStartInfo]::new($Program)
    $start.WorkingDirectory = $Directory
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    foreach ($key in @($start.Environment.Keys)) {
        if ($key -match '^GIT_') { [void]$start.Environment.Remove($key) }
    }
    $start.Environment['GIT_NO_LAZY_FETCH'] = '1'
    $start.Environment['GIT_ALLOW_PROTOCOL'] = ''
    foreach ($key in $Variables.Keys) { $start.Environment[$key] = $Variables[$key] }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $output = $process.StandardOutput.ReadToEnd()
        $process.WaitForExit()
        if ($process.ExitCode) { throw "$Program failed: $($process.ExitCode)" }
        return $output.TrimEnd("`r","`n")
    } finally { $process.Dispose() }
}

function Get-VoxGitState($Directory) {
    $options = '--no-optional-locks','--no-replace-objects','-c','core.fsmonitor=false'
    $state = @{}
    foreach ($query in @{
        prefix=@('rev-parse','--show-prefix')
        head=@('rev-parse','--verify','HEAD')
        status=@('status','--porcelain=v1','--untracked-files=all','--ignored','--ignore-submodules=none')
        tracked=@('ls-files','-v','--error-unmatch','Cargo.lock','crates/voxr/Cargo.toml')
    }.GetEnumerator()) {
        $state[$query.Key] = Invoke-VoxProcess 'git.exe' ($options + $query.Value) $Directory @{}
    }
    return $state
}

function New-VoxPlan($Directory, $GitState) {
    if (!$voxCommit.Equals($GitState.head) -or $GitState.prefix) { throw 'wrong_source_pin' }
    if ($GitState.status -or $GitState.tracked -cnotmatch '\AH Cargo\.lock\r?\nH crates/voxr/Cargo\.toml\z') {
        throw 'dirty_or_untracked_source'
    }
    $manifest = [IO.File]::ReadAllText((Get-VoxPath (Join-Path $Directory 'crates/voxr/Cargo.toml')))
    if ($manifest -cnotmatch '(?m)^\[package\]\s+name = "voxr"\s+version = "0\.14\.0"\s') { throw 'wrong_voxr_version' }
    $lock = [IO.File]::ReadAllText((Get-VoxPath (Join-Path $Directory 'Cargo.lock')))
    foreach ($dependency in 'boostr','numr','voxr') {
        $versions = [regex]::Matches($lock,"(?m)^\[\[package\]\]\s+name = `"$dependency`"\s+version = `"([^`"]+)`"")
        $expected = @{boostr='0.15.0'; numr='1.2.0'; voxr='0.14.0'}
        if ($versions.Count -ne 1 -or $versions[0].Groups[1].Value -cne $expected[$dependency]) { throw "wrong_lock:$dependency" }
    }
    return [ordered]@{
        format='voxcpm-build-v1'; repository='ml-rust/voxr'; commit=$voxCommit
        version='0.14.0'; boostr='0.15.0'; numr='1.2.0'
        lock_sha256=(Get-VoxFile $Directory 'Cargo.lock' 'lock').sha256
        target='x86_64-pc-windows-msvc'; rust='stable'; msvc='14.44'; cuda='13.3'; sm='89'
        command=@('cargo','build','--locked','--release','-p','voxr','--features','voxcpm,cuda',
            '--example','voxcpm_finetune','--example','voxcpm_clone')
        offline=$true
    }
}

function Get-VoxImports($Path, [bool]$IsDll) {
    $file = [IO.File]::OpenRead((Get-VoxPath $Path))
    try {
        $reader = [Reflection.PortableExecutable.PEReader]::new($file)
        try {
            $headers = $reader.PEHeaders
            $pe = $headers.PEHeader
            if ($headers.CoffHeader.Machine -ne 'Amd64' -or $pe.Magic -ne 'PE32Plus' -or
                !$headers.IsExe -and !$headers.IsDll -or $headers.IsDll -ne $IsDll -or
                $headers.CorHeader -or !$headers.SectionHeaders.Length) { throw 'expected_native_x64' }
            $result = [ordered]@{}
            foreach ($kind in 'imports','delay') {
                $table = $pe.ImportTableDirectory
                $width = 20
                $nameOffset = 12
                if ($kind -eq 'delay') {
                    $table = $pe.DelayImportTableDirectory
                    $width = 32
                    $nameOffset = 4
                }
                $names = [Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
                if ($table.RelativeVirtualAddress -or $table.Size) {
                    if ($table.RelativeVirtualAddress -le 0 -or $table.Size -lt $width) { throw 'bad_import_table' }
                    $block = $reader.GetSectionData($table.RelativeVirtualAddress)
                    $terminated = $false
                    for ($offset = 0; $offset + $width -le $table.Size; $offset += $width) {
                        $descriptor = [byte[]]$block.GetContent($offset,$width)
                        if (![Array]::Exists($descriptor,[Predicate[byte]]{param($b) $b -ne 0})) {
                            $terminated = $true
                            break
                        }
                        if ($kind -eq 'delay' -and [BitConverter]::ToUInt32($descriptor,0) -ne 1) { throw 'bad_delay_import' }
                        $rva = [BitConverter]::ToInt32($descriptor,$nameOffset)
                        if ($rva -le 0) { throw 'bad_import_name' }
                        $data = $reader.GetSectionData($rva)
                        $bytes = [byte[]]$data.GetContent(0,[Math]::Min(256,$data.Length))
                        $end = [Array]::IndexOf($bytes,[byte]0)
                        if ($end -lt 1) { throw 'bad_import_name' }
                        $name = [Text.Encoding]::ASCII.GetString($bytes,0,$end).ToLowerInvariant()
                        if ($name -cnotmatch '^[a-z0-9][a-z0-9_.-]*\.dll\z') { throw 'bad_import_name' }
                        [void]$names.Add($name)
                    }
                    if (!$terminated) { throw 'unterminated_import_table' }
                }
                $result[$kind] = @($names)
            }
            if (!$IsDll -and !$result.imports.Count) { throw 'missing_pe_imports' }
            return $result
        } finally { $reader.Dispose() }
    } finally { $file.Dispose() }
}

function New-VoxProvenance($Plan, $Pair) {
    $proof = [ordered]@{} + $Plan
    $proof.programs = @(
        foreach ($name in $voxPrograms) {
            $member = Get-VoxFile $Pair $name 'program'
            $imports = Get-VoxImports (Join-Path $Pair $name) $false
            $member + $imports
        }
    )
    if ($proof.programs[0].sha256 -ceq $proof.programs[1].sha256) { throw 'identical_programs' }
    return $proof
}

function Invoke-VoxBuild($Source, $Destination, $Plan) {
    if (!$IsWindows -or $env:VCToolsVersion -notmatch '^14\.44\.' -or $env:VSCMD_ARG_TGT_ARCH -ne 'x64') {
        throw 'expected_windows_msvc_14.44_x64'
    }
    $cuda = Get-VoxPath $env:CUDA_PATH
    $version = Get-Content -LiteralPath (Join-Path $cuda 'version.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $bin = Get-VoxPath (Join-Path $cuda 'bin/x64')
    if ($version.cuda.version -notmatch '^13\.3(\.|$)' -or ![IO.Directory]::Exists($bin)) { throw 'expected_cuda_13.3' }
    $target = Join-Path $Destination 'target'
    $variables = @{
        RUSTUP_TOOLCHAIN="stable-$($Plan.target)"; RUSTUP_AUTO_INSTALL='0'
        CARGO_TARGET_DIR=$target; CARGO_BUILD_BUILD_DIR=$target; CARGO_BUILD_TARGET=$Plan.target
        CARGO_NET_OFFLINE='true'; NUMR_CUDA_ARCH=$Plan.sm; PATH="$bin;$env:PATH"
    }
    [void][IO.Directory]::CreateDirectory($Destination)
    $command = $Plan.command
    [void](Invoke-VoxProcess "$($command[0]).exe" $command[1..($command.Count-1)] $Source $variables)
    $after = New-VoxPlan $Source (Get-VoxGitState $Source)
    if ((ConvertTo-VoxJson $after) -cne (ConvertTo-VoxJson $Plan)) { throw 'source_changed' }
    $examples = Get-VoxPath (Join-Path $target "$($Plan.target)/release/examples")
    $pair = Join-Path $Destination 'pair'
    [void][IO.Directory]::CreateDirectory($pair)
    foreach ($name in $voxPrograms) {
        [IO.File]::Copy((Get-VoxPath (Join-Path $examples $name)),(Join-Path $pair $name))
    }
    $proof = New-VoxProvenance $Plan $pair
    Write-VoxJson (Join-Path $pair 'provenance.json') $proof
    Write-Output (Get-VoxFile $pair 'provenance.json' 'provenance')
}

function Read-VoxFields([Text.Json.JsonElement]$Element, [string]$Fields) {
    $names = $Fields.Split(' ')
    $map = @{}
    foreach ($field in $Element.EnumerateObject()) {
        if ($field.Name -cnotin $names -or $map.ContainsKey($field.Name)) { throw 'unexpected_or_duplicate_field' }
        $map.Add($field.Name,$field.Value)
    }
    if ($map.Count -ne $names.Count) { throw 'incomplete_report' }
    return $map
}

function Get-VoxProvider([string]$Name) {
    switch -Regex ($Name) {
        '^(kernel32|kernelbase|ntdll|user32|gdi32|gdi32full|advapi32|shell32|shlwapi|ole32|oleaut32|combase|comdlg32|comctl32|imm32|version|winmm|ws2_32|mswsock|iphlpapi|dnsapi|bcrypt|bcryptprimitives|crypt32|cryptbase|ncrypt|secur32|userenv|psapi|rpcrt4|dbghelp|imagehlp|msvcrt|ucrtbase|setupapi|cfgmgr32|powrprof|wintrust|winhttp|wininet|wtsapi32|shcore|normaliz|dwmapi|dxgi|d3d12|opengl32|hid|winspool)\.dll\z' { return 'system' }
        '^api-ms-win-(core|crt|security|eventing|service|shell|ntuser|downlevel)-[a-z0-9-]+-l[0-9]+-[0-9]+-[0-9]+\.dll\z' { return 'system' }
        '^(apphelp|cryptnet|cryptsp|devobj|drvstore|dxcore|gpapi|kernel\.appcore|msasn1|msvcp_win|profapi|rsaenh|sechost|win32u|windows\.storage|wldp)\.dll\z' { return 'system' }
        '^(nvcuda|nvcuda64|nvml|nvapi64|nvapi64_impl|nvmessagebus|nvdiagclt64|nvdxgdmal64|nvobjectloader64)\.dll\z' { return 'driver' }
        '^(cublas64_13|cublaslt64_13|cufft64_12)\.dll\z' { return 'cuda-runtime' }
        '^(msvcp140|msvcp140_1|msvcp140_atomic_wait|vcomp140|vcruntime140|vcruntime140_1)\.dll\z' { return 'vcruntime' }
        '^(cudart64_13|curand64_10|cusolver64_12|cusparse64_12|nvjitlink_130_0|nvrtc64_130_0|nvrtc-builtins64_133)\.dll\z' { return 'redistributable' }
        '^(NOTICE|THIRD-PARTY-LICENSES|CUDA-LICENSE)\.txt\z' { return 'legal' }
        default { throw "unapproved_dependency:$Name" }
    }
}

function Read-VoxReport($Json, $Proof, $ProofDigest, $Files) {
    $document = [Text.Json.JsonDocument]::Parse([string]$Json)
    try {
        $root = Read-VoxFields $document.RootElement 'format provenance_sha256 runs files'
        if (!$root.format.ValueEquals('voxcpm-environment-v1') -or !$root.provenance_sha256.ValueEquals($ProofDigest)) {
            throw 'wrong_environment_proof'
        }
        $runs = @{}
        foreach ($entry in $root.runs.EnumerateArray()) {
            $run = Read-VoxFields $entry 'path sha256 sm complete dynamic'
            $name = $run.path.GetString()
            $program = $Proof.programs | Where-Object { $_.path.Equals($name) }
            if (!$program -or $runs.ContainsKey($name) -or !$run.sha256.ValueEquals($program.sha256) -or
                !$run.complete.GetBoolean() -or !$run.sm.ValueEquals($Proof.sm)) { throw 'bad_run_evidence' }
            $dynamic = [Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
            foreach ($library in $run.dynamic.EnumerateArray()) {
                $dll = $library.GetString()
                if ($dll -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*\.[Dd][Ll][Ll]\z' -or
                    !$dynamic.Add($dll.ToLowerInvariant())) { throw 'bad_dynamic_import' }
            }
            $runs[$name] = @($dynamic)
        }
        if ($runs.Count -ne $voxPrograms.Count) { throw 'missing_run' }

        $verified = @{}
        $pins = [Collections.Generic.SortedDictionary[string,string]]::new([StringComparer]::Ordinal)
        foreach ($entry in $root.files.EnumerateArray()) {
            $provider = $entry.GetProperty('provider').GetString()
            $fields = 'path bytes sha256 provider'
            if ($provider -cin 'vcruntime','cuda-runtime') {
                $fields += ' pin'
                $pin = $entry.GetProperty('pin').GetString()
                if ($pin -cnotmatch '^[a-f0-9]{64}\z' -or ($pins.ContainsKey($provider) -and $pins[$provider] -cne $pin)) {
                    throw 'invalid_provider_pin'
                }
                $pins[$provider] = $pin
            }
            $file = Read-VoxFields $entry $fields
            $name = $file.path.GetString()
            if ($name -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}\z' -or $name.Contains('..')) { throw 'bad_member_path' }
            if ($verified.ContainsKey($name)) { throw 'duplicate_member' }
            if ($provider -cnotin 'vcruntime','cuda-runtime','redistributable','legal' -or
                (Get-VoxProvider $name) -cne $provider) { throw 'forbidden_provider' }
            $role = 'library'
            if ($provider -ceq 'legal') {
                if ($name -cnotin 'NOTICE.txt','THIRD-PARTY-LICENSES.txt','CUDA-LICENSE.txt') { throw 'bad_legal_name' }
                $role = if ($name -ceq 'NOTICE.txt') { 'notice' } else { 'license' }
            }
            $member = Get-VoxFile $Files $name $role
            if ($file.bytes.GetInt64() -ne $member.bytes -or !$file.sha256.ValueEquals($member.sha256)) {
                throw "bad_file_pin:$name"
            }
            $verified[$name] = $member
        }
        Assert-VoxDirectory $Files @($verified.Keys)
        return @{runs=$runs; files=$verified; pins=$pins}
    } finally { $document.Dispose() }
}

function Resolve-VoxDependencies($Proof, $Report, $Files) {
    $libraries = [Collections.Generic.SortedDictionary[string,object]]::new([StringComparer]::Ordinal)
    $programs = foreach ($program in $Proof.programs) {
        $dynamic = $Report.runs[$program.path]
        $pending = [Collections.Generic.Stack[string]]::new()
        foreach ($dll in $program.imports + $program.delay + $dynamic) { $pending.Push($dll) }
        $seen = [Collections.Generic.HashSet[string]]::new()
        while ($pending.Count) {
            $name = $pending.Pop()
            if (!$seen.Add($name)) { continue }
            if (!$libraries.ContainsKey($name)) {
                $provider = Get-VoxProvider $name
                $node = [ordered]@{name=$name; provider=$provider}
                if ($provider -notin 'system','driver') {
                    $file = $Report.files[$name]
                    if (!$file) { throw "missing_import:$name" }
                    $node.file = $file
                    $node += Get-VoxImports (Join-Path $Files $file.path) $true
                }
                $libraries.Add($name,$node)
            }
            $node = $libraries[$name]
            if ($node.file) {
                foreach ($child in $node.imports + $node.delay) { $pending.Push($child) }
            }
        }
        if (!$seen.Contains('nvcuda.dll')) { throw 'no_cuda_driver_evidence' }
        [ordered]@{path=$program.path; imports=$program.imports; delay=$program.delay; dynamic=$dynamic}
    }
    foreach ($file in $Report.files.Values) {
        if ($file.role -eq 'library' -and !$libraries.ContainsKey($file.path.ToLowerInvariant())) {
            throw 'unused_library'
        }
    }
    return [ordered]@{programs=@($programs); libraries=@($libraries.Values); provider_pins=$Report.pins}
}

function New-VoxCandidate($Source, $Plan, $Pair, $ProofDigest, $Inventory, $InventoryDigest) {
    Assert-VoxDirectory $Pair ($voxPrograms + 'provenance.json')
    $raw = Read-VoxEvidence (Join-Path $Pair 'provenance.json') $ProofDigest
    $proof = New-VoxProvenance $Plan $Pair
    if (!$raw.Equals((ConvertTo-VoxJson $proof))) { throw 'provenance_mismatch' }
    $files = Get-VoxPath (Join-Path ([IO.Path]::GetDirectoryName($Inventory)) 'files')
    $report = Read-VoxReport (Read-VoxEvidence $Inventory $InventoryDigest) $proof $ProofDigest $files
    $dependencies = Resolve-VoxDependencies $proof $report $files
    $members = [Collections.Generic.SortedDictionary[string,object]]::new([StringComparer]::Ordinal)
    $paths = @{}
    foreach ($program in $proof.programs) {
        $name = $program.path
        $members.Add($name,[ordered]@{path=$name; role='program'; bytes=$program.bytes; sha256=$program.sha256})
        $paths[$name] = Join-Path $Pair $name
    }
    $legal = @('NOTICE.txt','THIRD-PARTY-LICENSES.txt')
    foreach ($library in $dependencies.libraries) {
        if ($library.provider -eq 'redistributable') {
            $name = $library.file.path
            $members.Add($name,$library.file)
            $paths[$name] = Join-Path $files $name
            if ('CUDA-LICENSE.txt' -notin $legal) { $legal += 'CUDA-LICENSE.txt' }
        }
    }
    foreach ($name in $legal) {
        if (!$report.files[$name]) { throw "missing_legal:$name" }
        $members.Add($name,$report.files[$name])
        $paths[$name] = Join-Path $files $name
    }
    foreach ($sourceFile in [IO.DirectoryInfo]::new($Source).GetFileSystemInfos()) {
        if ($sourceFile.Name -notmatch '^(LICENSE|NOTICE)(\.txt|\.md)?\z') { continue }
        $role = if ($sourceFile.Name -match '^LICENSE') { 'license' } else { 'notice' }
        $name = "voxr-$role.txt"
        $member = Get-VoxFile $Source $sourceFile.Name $role
        $member.path = $name
        $members.Add($name,$member)
        $paths[$name] = $sourceFile.FullName
    }
    if (!$members.ContainsKey('voxr-license.txt')) { throw 'missing_voxr_license' }
    $review = [ordered]@{
        format='voxcpm-candidate-v1'; signed=$false; component='voxcpm-runner'; build=$Plan
        provenance_sha256=$ProofDigest; inventory_sha256=$InventoryDigest
        abi="windows-x64-msvc-cuda13-sm$($Plan.sm)"; compatibility="sm_$($Plan.sm) only; no other GPU validated"
        rollback='select previous verified pin; preserve its directory'; dependencies=$dependencies
    }
    return @{paths=$paths; contents=@($members.Values); review=$review}
}

function Assert-VoxArchive($Path, $Contents) {
    $archive = [IO.Compression.ZipFile]::OpenRead((Get-VoxPath $Path))
    try {
        if ($archive.Entries.Count -ne $Contents.Count) { throw 'wrong_archive_count' }
        for ($i = 0; $i -lt $Contents.Count; $i++) {
            $member = $Contents[$i]
            $entry = $archive.Entries[$i]
            if (!$entry.FullName.Equals($member.path) -or $entry.Length -ne $member.bytes) { throw 'wrong_archive_member' }
            $stream = $entry.Open()
            try {
                if ((Get-VoxHash $stream) -cne $member.sha256) { throw 'wrong_archive_hash' }
            } finally { $stream.Dispose() }
        }
    } finally { $archive.Dispose() }
}

function Write-VoxCandidate($Destination, $Candidate) {
    $review = $Candidate.review
    $name = "voxcpm-runner-$($review.build.version)-$($review.build.commit)-$($review.abi).zip"
    $parent = [IO.Path]::GetDirectoryName($Destination)
    $stage = Get-VoxPath (Join-Path $parent ([IO.Path]::GetRandomFileName()))
    if (Test-Path -LiteralPath $stage) { throw 'stage_exists' }
    [void][IO.Directory]::CreateDirectory($stage)
    $path = Join-Path $stage $name
    $index = Join-Path $stage 'review.json'
    $completed = $false
    try {
        $zip = [IO.Compression.ZipFile]::Open($path,'Create')
        try {
            foreach ($member in $Candidate.contents) {
                $entry = $zip.CreateEntry($member.path,[IO.Compression.CompressionLevel]::NoCompression)
                $entry.LastWriteTime = [DateTimeOffset]::new(2000,1,1,0,0,0,[TimeSpan]::Zero)
                $entry.ExternalAttributes = 0
                $stream = $entry.Open()
                try {
                    $source = [IO.File]::OpenRead((Get-VoxPath $Candidate.paths[$member.path]))
                    try { $source.CopyTo($stream) } finally { $source.Dispose() }
                } finally { $stream.Dispose() }
            }
        } finally { $zip.Dispose() }
        $archive = Get-VoxFile $stage $name 'bundle'
        Assert-VoxArchive $path $Candidate.contents
        $pin = $archive.sha256
        $base = "voxcpm-runner/$pin"
        $review.pin = $pin
        $review.install = "tools/$base/"
        $review.archive = [ordered]@{
            file_id="voxcpm-$pin"; role='bundle'; root='tools'; path="$base/$name"
            extract='flat'; marker="$base/voxcpm_finetune.exe"; contents=$Candidate.contents
            bytes=$archive.bytes; sha256=$pin
        }
        Write-VoxJson $index $review
        Assert-VoxDirectory $stage @($name,'review.json')
        if ((Get-VoxFile $stage $name 'bundle').sha256 -cne $pin) { throw 'changed_archive' }
        [IO.Directory]::Move($stage,$Destination)
        $completed = $true
        Write-Output "[OK] candidate bytes=$($archive.bytes) sha256=$pin"
    } finally {
        if (!$completed) {
            [IO.File]::Delete($index)
            [IO.File]::Delete($path)
            [IO.Directory]::Delete($stage)
        }
    }
}

function Invoke-VoxRunner($Options) {
    $source = Get-VoxPath $Options.SourceRoot
    $destination = Get-VoxPath $Options.OutputRoot
    $inputs = @($source)
    if ($Options.BuildRoot) {
        $pair = Get-VoxPath $Options.BuildRoot
        $inventory = Get-VoxPath $Options.InventoryPath
        $inputs += $pair,[IO.Path]::GetDirectoryName($inventory)
    }
    Assert-VoxDestination $destination $inputs
    $plan = New-VoxPlan $source (Get-VoxGitState $source)
    if ($Options.Build) {
        Invoke-VoxBuild $source $destination $plan
    } elseif ($Options.BuildRoot) {
        $candidate = New-VoxCandidate $source $plan $pair $Options.ProvenanceSha256 $inventory $Options.InventorySha256
        Write-VoxCandidate $destination $candidate
    } else {
        Write-Output (ConvertTo-VoxJson $plan)
    }
}

if ($MyInvocation.InvocationName -ne '.') { Invoke-VoxRunner $PSBoundParameters }

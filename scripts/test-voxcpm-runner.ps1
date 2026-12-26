#requires -Version 7.2
$ErrorActionPreference = 'Stop'
$tempRoot = [IO.Path]::TrimEndingDirectorySeparator($PWD.ProviderPath)
$sandbox = Join-Path $tempRoot ".tmp-vox [тест] $([guid]::NewGuid())"
$checkout = Join-Path $sandbox 'source'
$binaryDir = Join-Path $sandbox 'pair'
$auditDir = Join-Path $sandbox 'audit'
$fixtureFiles = Join-Path $auditDir 'files'
$environmentFile = Join-Path $auditDir 'report.json'
$proofFile = Join-Path $binaryDir 'provenance.json'
$previous = Join-Path $sandbox 'previous'
$next = Join-Path $sandbox 'next'
. (Join-Path $PSScriptRoot 'voxcpm-runner.ps1') -SourceRoot $checkout -OutputRoot $previous
$positive = 0
$negative = 0

function Assert-Case($Condition, $Label) {
    if (!$Condition) { throw "FAIL: $Label" }
    $script:positive++
    Write-Output "[OK] $Label"
}

function Assert-Rejected($Reason, [scriptblock]$Action) {
    try { & $Action | Out-Null }
    catch {
        if (!$_.Exception.Message.Contains($Reason)) { throw }
        if (Test-Path -LiteralPath $next) { throw "installed after $Reason" }
        if ((Get-FixtureHash $previousZip) -cne $zipHash -or (Get-FixtureHash $previousReview) -cne $reviewHash) {
            throw "previous candidate changed after $Reason"
        }
        $script:negative++
        Write-Output "[OK] rejected $Reason"
        return
    }
    throw "FAIL: expected $Reason"
}

function Get-FixtureHash($Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-VoxGitState($Directory) {
    if ($Directory -cne $checkout) { throw 'unexpected source directory' }
    return $gitFixture
}

function Write-FixtureImage($Path, [string[]]$Imports, [string[]]$Delayed=@(), [int]$Machine=0x8664) {
    $bytes = [byte[]]::new(2048)
    function Set-ImageWord($Offset, [uint16]$Number) { [BitConverter]::GetBytes($Number).CopyTo($bytes,$Offset) }
    function Set-ImageDword($Offset, [int]$Number) { [BitConverter]::GetBytes($Number).CopyTo($bytes,$Offset) }
    Set-ImageWord 0 0x5a4d
    Set-ImageDword 60 128
    Set-ImageDword 128 0x4550
    Set-ImageWord 132 $Machine
    Set-ImageWord 134 1
    Set-ImageWord 148 240
    $flags = if ($Path.EndsWith('.dll')) { 0x2022 } else { 0x22 }
    Set-ImageWord 150 $flags
    Set-ImageWord 152 0x20b
    Set-ImageDword 184 4096
    Set-ImageDword 188 512
    Set-ImageDword 208 8192
    Set-ImageDword 212 512
    Set-ImageDword 260 16
    [Text.Encoding]::ASCII.GetBytes('.rdata').CopyTo($bytes,392)
    Set-ImageDword 400 1536
    Set-ImageDword 404 4096
    Set-ImageDword 408 1536
    Set-ImageDword 412 512
    $namePosition = 1024
    foreach ($table in @(
        @{index=1; start=512; width=20; offset=12; names=$Imports}
        @{index=13; start=768; width=32; offset=4; names=$Delayed}
    )) {
        if (!$table.names.Count) { continue }
        $position = $table.start
        Set-ImageDword (264 + 8 * $table.index) ($position + 3584)
        Set-ImageDword (268 + 8 * $table.index) (($table.names.Count + 1) * $table.width)
        foreach ($name in $table.names) {
            if ($table.index -eq 13) { Set-ImageDword $position 1 }
            Set-ImageDword ($position + $table.offset) ($namePosition + 3584)
            [Text.Encoding]::ASCII.GetBytes($name).CopyTo($bytes,$namePosition)
            $namePosition += $name.Length + 1
            $position += $table.width
        }
    }
    [IO.File]::WriteAllBytes($Path,$bytes)
}

function Save-FixtureReport($Data) {
    [IO.File]::WriteAllText($environmentFile,($Data | ConvertTo-Json -Depth 12 -Compress))
    $options.InventorySha256 = Get-FixtureHash $environmentFile
}

function New-FixtureFile($Name, $Provider) {
    $path = Join-Path $fixtureFiles $Name
    $row = [ordered]@{
        path=$Name; bytes=[IO.FileInfo]::new($path).Length
        sha256=(Get-FixtureHash $path); provider=$Provider
    }
    if ($Provider -in 'cuda-runtime','vcruntime') { $row.pin = 'a' * 64 }
    return $row
}

$gitFixture = @{
    head='6e48c3f1b66ce9106e6e885810d1b57304dd23e4'; prefix=''; status=''
    tracked="H Cargo.lock`nH crates/voxr/Cargo.toml"
}
$clone = Join-Path $binaryDir 'voxcpm_clone.exe'
$trainer = Join-Path $binaryDir 'voxcpm_finetune.exe'
$shared = Join-Path $fixtureFiles 'cublas64_13.dll'
$local = Join-Path $fixtureFiles 'cudart64_13.dll'
$lockPath = Join-Path $checkout 'Cargo.lock'
$options = @{SourceRoot=$checkout; OutputRoot=$previous}
[void][IO.Directory]::CreateDirectory($sandbox)
try {
    foreach ($directory in (Join-Path $checkout 'crates/voxr'),$binaryDir,$fixtureFiles) {
        [void][IO.Directory]::CreateDirectory($directory)
    }
    [IO.File]::WriteAllText((Join-Path $checkout 'crates/voxr/Cargo.toml'),@'
[package]
name = "voxr"
version = "0.14.0"
license = "Apache-2.0"
'@)
    $lockText = @'
[[package]]
name = "voxr"
version = "0.14.0"
[[package]]
name = "numr"
version = "1.2.0"
[[package]]
name = "boostr"
version = "0.15.0"
'@
    [IO.File]::WriteAllText($lockPath,$lockText)
    [IO.File]::WriteAllText((Join-Path $checkout 'LICENSE'),'Apache-2.0 fixture')
    [IO.File]::WriteAllText((Join-Path $checkout 'NOTICE'),'source attribution')
    [IO.File]::WriteAllText((Join-Path $auditDir 'secret.key'),'PRIVATE_VALUE')
    $planJson = Invoke-VoxRunner $options
    $fixturePlan = $planJson | ConvertFrom-Json -AsHashtable
    Assert-Case (($fixturePlan.command -join ' ') -ceq 'cargo build --locked --release -p voxr --features voxcpm,cuda --example voxcpm_finetune --example voxcpm_clone' -and
        $fixturePlan.offline -and $fixturePlan.sm -ceq '89' -and $fixturePlan.target -ceq 'x86_64-pc-windows-msvc' -and
        $fixturePlan.lock_sha256 -ceq (Get-FixtureHash $lockPath) -and !(Test-Path -LiteralPath $previous)) 'plan'
    Write-FixtureImage $clone @('KERNEL32.dll','cublas64_13.dll') @('cudart64_13.dll')
    Write-FixtureImage $trainer @('user32.dll','cudart64_13.dll')
    Write-FixtureImage $local @('kernel32.dll')
    Write-FixtureImage $shared @('cublasLt64_13.dll')
    Write-FixtureImage (Join-Path $fixtureFiles 'cublasLt64_13.dll') @('kernel32.dll')
    $proof = New-VoxProvenance (New-VoxPlan $checkout $gitFixture) $binaryDir
    Write-VoxJson $proofFile $proof
    $options.BuildRoot = $binaryDir
    $options.ProvenanceSha256 = Get-FixtureHash $proofFile
    $options.InventoryPath = $environmentFile
    $reportData = [ordered]@{
        format='voxcpm-environment-v1'; provenance_sha256=$options.ProvenanceSha256
        runs=@(
            @{path='voxcpm_clone.exe'; sha256=(Get-FixtureHash $clone); sm='89'; complete=$true; dynamic=@('nvcuda.dll')}
            @{path='voxcpm_finetune.exe'; sha256=(Get-FixtureHash $trainer); sm='89'; complete=$true; dynamic=@('nvcuda.dll','cublas64_13.dll')}
        )
        files=@(
            New-FixtureFile 'cublas64_13.dll' 'cuda-runtime'
            New-FixtureFile 'cudart64_13.dll' 'redistributable'
            New-FixtureFile 'cublasLt64_13.dll' 'cuda-runtime'
            foreach ($name in 'NOTICE.txt','THIRD-PARTY-LICENSES.txt','CUDA-LICENSE.txt') {
                [IO.File]::WriteAllText((Join-Path $fixtureFiles $name),"fixture $name")
                New-FixtureFile $name 'legal'
            }
        )
    }
    Save-FixtureReport $reportData
    Invoke-VoxRunner $options
    $previousReview = Join-Path $previous 'review.json'
    $reviewText = [IO.File]::ReadAllText($previousReview)
    $result = $reviewText | ConvertFrom-Json -AsHashtable
    $archiveName = [IO.Path]::GetFileName($result.archive.path)
    $previousZip = Join-Path $previous $archiveName
    $zipHash = Get-FixtureHash $previousZip
    $reviewHash = Get-FixtureHash $previousReview
    Assert-Case ($result.pin -ceq $zipHash -and $result.archive.sha256 -ceq $zipHash -and
        $result.archive.bytes -eq [IO.FileInfo]::new($previousZip).Length -and
        $result.install -ceq "tools/voxcpm-runner/$zipHash/" -and !$result.signed -and
        $result.inventory_sha256 -ceq $options.InventorySha256 -and $result.build.commit -ceq $gitFixture.head -and
        !$reviewText.Contains($sandbox) -and !$reviewText.Contains('PRIVATE_VALUE')) 'review'
    $deps = $result.dependencies
    Assert-Case (($deps.programs[0].imports -join ',') -ceq 'cublas64_13.dll,kernel32.dll' -and
        $deps.programs[0].delay[0] -ceq 'cudart64_13.dll' -and $deps.programs[1].dynamic[0] -ceq 'cublas64_13.dll' -and
        ($deps.libraries.provider -join ',') -ceq 'cuda-runtime,cuda-runtime,redistributable,system,driver,system' -and
        $deps.libraries[0].imports[0] -ceq 'cublaslt64_13.dll' -and $deps.provider_pins.'cuda-runtime' -ceq ('a'*64)) 'imports'
    $expected = [ordered]@{
        'CUDA-LICENSE.txt'=(Join-Path $fixtureFiles 'CUDA-LICENSE.txt')
        'NOTICE.txt'=(Join-Path $fixtureFiles 'NOTICE.txt')
        'THIRD-PARTY-LICENSES.txt'=(Join-Path $fixtureFiles 'THIRD-PARTY-LICENSES.txt')
        'cudart64_13.dll'=$local
        'voxcpm_clone.exe'=$clone
        'voxcpm_finetune.exe'=$trainer
        'voxr-license.txt'=(Join-Path $checkout 'LICENSE')
        'voxr-notice.txt'=(Join-Path $checkout 'NOTICE')
    }
    $zip = [IO.Compression.ZipFile]::OpenRead($previousZip)
    try {
        if (($zip.Entries.FullName -join ',') -cne ($expected.Keys -join ',') -or
            ($result.archive.contents.role -join ',') -cne 'license,notice,license,library,program,program,license,notice') {
            throw 'unexpected archive layout'
        }
        foreach ($entry in $zip.Entries) {
            $stream = $entry.Open()
            try { $hash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash.ToLowerInvariant() }
            finally { $stream.Dispose() }
            $record = $result.archive.contents | Where-Object path -CEQ $entry.FullName
            if ($hash -cne (Get-FixtureHash $expected[$entry.FullName]) -or $record.sha256 -cne $hash -or
                $record.bytes -ne $entry.Length) { throw "bad member: $($entry.FullName)" }
        }
    } finally { $zip.Dispose() }
    Assert-Case ($result.archive.contents.Count -eq 8) 'archive'
    $options.OutputRoot = Join-Path $sandbox 'repeat'
    [IO.File]::SetLastWriteTimeUtc($clone,[datetime]'2020-01-01')
    Invoke-VoxRunner $options
    Assert-Case ((Get-FixtureHash (Join-Path $options.OutputRoot $archiveName)) -ceq $zipHash -and
        (Get-FixtureHash (Join-Path $options.OutputRoot 'review.json')) -ceq $reviewHash) 'repeat'

    $options.OutputRoot = $previous
    Assert-Rejected 'destination_exists' { Invoke-VoxRunner $options }
    $options.OutputRoot = Join-Path $checkout 'out'
    Assert-Rejected 'output_not_separate' { Invoke-VoxRunner $options }
    $options.OutputRoot = Join-Path $sandbox 'docs/components/new'
    Assert-Rejected 'protected_destination' { Invoke-VoxRunner $options }
    $options.OutputRoot = $next
    $gitFixture.status = ' M Cargo.lock'
    Assert-Rejected 'dirty_or_untracked_source' { Invoke-VoxRunner $options }
    $gitFixture.status = ''
    $gitFixture.head = '0'*40
    Assert-Rejected 'wrong_source_pin' { Invoke-VoxRunner $options }
    $gitFixture.head = $proof.commit
    [IO.File]::WriteAllText($lockPath,$lockText.Replace('1.2.0','1.2.1'))
    Assert-Rejected 'wrong_lock:numr' { Invoke-VoxRunner $options }
    [IO.File]::WriteAllText($lockPath,$lockText)
    $options.ProvenanceSha256 = 'b'*64
    Assert-Rejected 'evidence_digest_mismatch' { Invoke-VoxRunner $options }
    $options.ProvenanceSha256 = Get-FixtureHash $proofFile
    [IO.File]::Move($trainer,(Join-Path $sandbox 'saved'))
    Assert-Rejected 'unexpected_directory_contents' { Invoke-VoxRunner $options }
    Write-FixtureImage $trainer @('user32.dll') -Machine 0xaa64
    Assert-Rejected 'expected_native_x64' { Invoke-VoxRunner $options }
    Write-FixtureImage $trainer @('user32.dll')
    Assert-Rejected 'provenance_mismatch' { Invoke-VoxRunner $options }
    [IO.File]::Move((Join-Path $sandbox 'saved'),$trainer,$true)
    [IO.File]::Copy($trainer,(Join-Path $binaryDir 'extra.exe'))
    Assert-Rejected 'unexpected_directory_contents' { Invoke-VoxRunner $options }
    [IO.File]::Delete((Join-Path $binaryDir 'extra.exe'))
    $options.InventorySha256 = '0'*64
    Assert-Rejected 'evidence_digest_mismatch' { Invoke-VoxRunner $options }
    foreach ($case in @(
        @{change={ $bad.runs[1].sm='86' }; reason='bad_run_evidence'}
        @{change={ $bad.runs[1].complete=$false }; reason='bad_run_evidence'}
        @{change={ $bad.runs[0].sha256=$bad.runs[1].sha256 }; reason='bad_run_evidence'}
        @{change={ $bad.runs=@($bad.runs[1]) }; reason='missing_run'}
        @{change={ $bad.provenance_sha256='f'*64 }; reason='wrong_environment_proof'}
        @{change={ $bad.runs[0].dynamic=@() }; reason='no_cuda_driver_evidence'}
        @{change={ $bad.runs[1].dynamic+='foreign.dll' }; reason='unapproved_dependency'}
        @{change={ $bad.runs[0].dynamic+='curand64_10.dll' }; reason='missing_import'}
        @{change={ $bad.files[1].provider='system' }; reason='forbidden_provider'}
        @{change={ $bad.files[2].pin='b'*64 }; reason='invalid_provider_pin'}
        @{change={ $bad.files[1].bytes++ }; reason='bad_file_pin'}
        @{change={ $bad.files[0].sha256='0'*64 }; reason='bad_file_pin'}
        @{change={ $bad.files[1].path='../cudart64_13.dll' }; reason='bad_member_path'}
        @{change={ $bad.files[2].path='CUBLAS64_13.DLL' }; reason='duplicate_member'}
    )) {
        $bad = $reportData | ConvertTo-Json -Depth 10 | ConvertFrom-Json -AsHashtable
        & $case.change
        Save-FixtureReport $bad
        Assert-Rejected $case.reason { Invoke-VoxRunner $options }
    }
    Save-FixtureReport $reportData
    $candidate = New-VoxCandidate $checkout (New-VoxPlan $checkout $gitFixture) $binaryDir $options.ProvenanceSha256 $environmentFile $options.InventorySha256
    $count = [IO.Directory]::GetFileSystemEntries($sandbox).Count
    Write-FixtureImage $local @('kernel33.dll')
    Assert-Rejected 'wrong_archive_hash' { Write-VoxCandidate $next $candidate }
    Assert-Case ([IO.Directory]::GetFileSystemEntries($sandbox).Count -eq $count) 'cleanup'

    $imports = 'ADVAPI32.dll','bcrypt.dll','bcryptprimitives.dll','KERNEL32.dll','ntdll.dll',
        'ole32.dll','shell32.dll','userenv.dll','VCRUNTIME140.dll','WS2_32.dll','api-ms-win-crt-runtime-l1-1-0.dll'
    Write-FixtureImage $clone $imports
    [array]::Reverse($imports)
    Write-FixtureImage $trainer $imports
    [IO.File]::Delete($proofFile)
    Write-VoxJson $proofFile (New-VoxProvenance (New-VoxPlan $checkout $gitFixture) $binaryDir)
    $options.ProvenanceSha256 = Get-FixtureHash $proofFile
    $auditDir = Join-Path $sandbox 'driver-audit'
    $fixtureFiles = Join-Path $auditDir 'files'
    [void][IO.Directory]::CreateDirectory($fixtureFiles)
    $environmentFile = Join-Path $auditDir 'report.json'
    $options.InventoryPath = $environmentFile
    $runtime = Join-Path $fixtureFiles 'vcruntime140.dll'
    Write-FixtureImage $runtime @('KERNEL32.dll')
    $drivers = 'nvcuda.dll','nvcuda64.dll','NvMessageBus.dll','nvapi64_impl.dll','nvdiagclt64.dll',
        'nvdxgdmal64.dll','nvobjectloader64.dll','nvapi64.dll'
    $system = 'cryptnet.dll','cryptsp.dll','devobj.dll','drvstore.dll','dxcore.dll','gpapi.dll',
        'kernel.appcore.dll','msasn1.dll','msvcp_win.dll','profapi.dll','rsaenh.dll','sechost.dll',
        'win32u.dll','windows.storage.dll','wldp.dll'
    $reportData.provenance_sha256 = $options.ProvenanceSha256
    foreach ($run in $reportData.runs) {
        $run.sha256 = Get-FixtureHash (Join-Path $binaryDir $run.path)
        $run.dynamic = $drivers + $system
    }
    $reportData.files = @(
        New-FixtureFile 'vcruntime140.dll' 'vcruntime'
        foreach ($name in 'NOTICE.txt','THIRD-PARTY-LICENSES.txt') {
            [IO.File]::Copy($expected[$name],(Join-Path $fixtureFiles $name))
            New-FixtureFile $name 'legal'
        }
    )
    Save-FixtureReport $reportData
    $options.OutputRoot = Join-Path $sandbox 'driver-only'
    Invoke-VoxRunner $options
    $review = [IO.File]::ReadAllText((Join-Path $options.OutputRoot 'review.json')) | ConvertFrom-Json -AsHashtable
    $deps = $review.dependencies
    foreach ($program in $deps.programs) {
        if ($program.imports.Count -ne 11 -or $program.delay.Count -or 'vcruntime140.dll' -cnotin $program.imports -or
            'nvcuda.dll' -cnotin $program.dynamic -or 'nvcuda64.dll' -cnotin $program.dynamic) { throw 'wrong driver report' }
    }
    foreach ($dll in $drivers + $system) {
        $provider = if ($dll -in $drivers) { 'driver' } else { 'system' }
        $module = $deps.libraries | Where-Object name -CEQ $dll.ToLowerInvariant()
        if ($module.provider -cne $provider -or $module.file) { throw "wrong provider: $dll" }
    }
    $vc = $deps.libraries | Where-Object name -CEQ 'vcruntime140.dll'
    Assert-Case ($deps.programs.Count -eq 2 -and $vc.provider -ceq 'vcruntime' -and
        $deps.provider_pins.vcruntime -ceq ('a'*64) -and $vc.file.sha256 -ceq (Get-FixtureHash $runtime)) 'driver-report'
    $zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $options.OutputRoot ([IO.Path]::GetFileName($review.archive.path))))
    try {
        $wanted = 'NOTICE.txt,THIRD-PARTY-LICENSES.txt,voxcpm_clone.exe,voxcpm_finetune.exe,voxr-license.txt,voxr-notice.txt'
        Assert-Case (($zip.Entries.FullName -join ',') -ceq $wanted -and
            ($review.archive.contents.path -join ',') -ceq $wanted) 'no-bundled-dll'
    } finally { $zip.Dispose() }

    $options.OutputRoot = $next
    foreach ($name in 'nvcuda64_extra.dll','nvapi64Ximpl.dll','kernelXappcore.dll','windowsXstorage.dll') {
        $reportData.runs[1].dynamic = $drivers + $system + $name
        Save-FixtureReport $reportData
        Assert-Rejected "unapproved_dependency:$($name.ToLowerInvariant())" { Invoke-VoxRunner $options }
    }
    $reportData.runs[1].dynamic = $drivers[1..7] + $system
    Save-FixtureReport $reportData
    Assert-Rejected 'no_cuda_driver_evidence' { Invoke-VoxRunner $options }
    $reportData.runs[1].dynamic = $drivers + $system
    $reportData.files[0].sha256 = '0'*64
    Save-FixtureReport $reportData
    Assert-Rejected 'bad_file_pin:vcruntime140.dll' { Invoke-VoxRunner $options }
    $reportData.files[0].sha256 = Get-FixtureHash $runtime
    Write-FixtureImage (Join-Path $fixtureFiles 'nvcuda64.dll') @('kernel32.dll')
    $reportData.files += New-FixtureFile 'nvcuda64.dll' 'redistributable'
    Save-FixtureReport $reportData
    Assert-Rejected 'forbidden_provider' { Invoke-VoxRunner $options }
    Write-Output "[OK] positive=$positive negative=$negative"
} finally {
    if ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($sandbox)) -cne $tempRoot) { throw 'unsafe test cleanup' }
    Remove-Item -LiteralPath $sandbox -Recurse -Force
}

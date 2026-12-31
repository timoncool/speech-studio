#requires -Version 5.1
$ErrorActionPreference = 'Stop'
$importer = Join-Path $PSScriptRoot 'component-sources.ps1'
$publishedSources = Join-Path (Split-Path -Parent $PSScriptRoot) 'distribution/components-src'
$sandbox = Join-Path $PSScriptRoot ([IO.Path]::GetRandomFileName())
$inputDir = Join-Path $sandbox 'input'
$sourceDir = Join-Path $sandbox 'sources'
$resultDir = Join-Path $sandbox 'result'
$inventoryFile = Join-Path $inputDir 'audit[1].json'
$sourceFile = Join-Path $sourceDir 'audio.json'
$resultNames = 'inventory.json','coverage.json','components.draft.json'

$assertions = 0
function Assert-Condition($Condition, [string]$Message) {
    if (!$Condition) { throw "FAIL: $Message" }
    $script:assertions++
}

function Write-Fixture($Path, $Value) {
    [IO.File]::WriteAllText($Path,(ConvertTo-Json -InputObject $Value -Depth 40 -Compress))
}

function Convert-FixtureValue($Value) {
    if ($Value -is [array]) { return ,@(foreach ($part in $Value) { Convert-FixtureValue $part }) }
    if ($Value -is [pscustomobject]) {
        $map = [ordered]@{}
        foreach ($field in $Value.PSObject.Properties) { $map[$field.Name] = Convert-FixtureValue $field.Value }
        return $map
    }
    return $Value
}

function Get-Fixture($Path) {
    return Convert-FixtureValue (ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($Path)))
}

function Get-FixtureDigest($Path) {
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Invoke-Importer([switch]$CheckStrict, [switch]$CheckProviders, [string]$Hash, [string]$Destination=$resultDir) {
    if (!$Hash) { $Hash = Get-FixtureDigest $inventoryFile }
    $arguments = @{
        InventoryPath=$inventoryFile; InventorySha256=$Hash; OutputDirectory=$Destination
        Revision=7; UpdatedAt='2026-12-01'; SourcesDirectory=$sourceDir; Strict=$CheckStrict
    }
    . $importer @arguments | Out-Null
    if ($CheckProviders) {
        $real = Read-Sources (Get-LocalPath $publishedSources)
        Connect-Bindings $real
        Test-DependencyGraph $real
        foreach ($node in $real.files.Values) {
            Assert-Condition (!$node.errors.Count) "provider file blocked: $($node.path): $($node.errors -join ', ')"
        }
        foreach ($node in $real.releases.Values) {
            # A withdrawn declaration with no builds is a tombstone, not a
            # publishable release. It must be blocked for exactly that reason.
            if ($node.data.withdrawn -and !$node.data.builds.Count) {
                Assert-Condition ($node.errors.Count -eq 1 -and $node.errors.Contains('withdrawn')) "invalid withdrawal: $($node.key): $($node.errors -join ', ')"
                continue
            }
            Assert-Condition (!$node.errors.Count) "provider release blocked: $($node.key): $($node.errors -join ', ')"
        }
        Write-Output "Provider declarations checked: $($real.providers.Count)"
    }
}

function Assert-Rejected([scriptblock]$Action, [string]$Reason) {
    try { & $Action }
    catch {
        if (!$_.Exception.Message.Contains($Reason)) { throw }
        $script:assertions++
        return
    }
    throw "FAIL: expected $Reason"
}

function Get-ResultHashes {
    foreach ($name in $resultNames) { Get-FixtureDigest (Join-Path $resultDir $name) }
}

function Assert-Blocked([string]$Cause, [string]$Excluded) {
    Invoke-Importer
    $report = Get-Fixture (Join-Path $resultDir 'coverage.json')
    $draft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    Assert-Condition ($report.blocked -gt 0 -and $Cause -cin $report.bindings.reasons) "missing blocker $Cause"
    Assert-Condition (!$draft.components.Contains($Excluded)) "legacy leak $Excluded"
    foreach ($bad in $report.bindings) {
        if ($bad.status -ceq 'blocked' -and $bad.file_id) {
            Assert-Condition ($bad.file_id -cnotin $draft.packages.files.file_id) 'blocked package leak'
        }
    }
    Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
}

function New-FixtureUnit($Id, $Kind, $Platform, $Arch, $Backend, $FileId, $Role) {
    return [ordered]@{
        unit_id=$Id; family=$Id; kind=$Kind
        label=@{en='Sample'; ru='Пример'; zh='示例'; es='Ejemplo'; pt='Exemplo'; fr='Exemple'}
        releases=@(@{
            release_id='v1'; version='1.0'; order=1; protocol='format1'; abi='abi1'
            builds=@(@{
                variant='standard'; os=$Platform; arch=$Arch; backend=$Backend
                roles=@(@{role=$Role; file_id=$FileId}); needs=@()
            })
        })
    }
}

function Add-FixtureRow($Id, $Platform, $Kind, $Arch, $Backend) {
    $row = [ordered]@{
        id=$Id; platform=$Platform; kind=$Kind; arch=$Arch; backend=$Backend
        line=10; files=@(); markers=@(); requirement='optional'; family='demo'
        runtime_ids=@(); static_schema1=$null; selection=@{}; catalogue_policy=$null
        env=@('PRIVATE_TEST_VALUE'); dependency_hints=@(); test='audit'; blockers=@(); files_bytes=0
    }
    $matrix.rows += $row
    return $row
}

function Add-FixtureFile($Row, $UnitId, $FileId, $Role, $Path, $Digit, $Extract='None', $Members=@(), $Release='v1') {
    $url = "https://example.org/$FileId"
    $hash = $Digit * 64
    $parts = $Path.Split('/',2)
    if ($Path.StartsWith('models/runtime/')) { $parts = $Path.Substring(7).Split('/',2) }
    $marker = $Path
    if ($Members.Count) { $marker = $Path.Substring(0,$Path.LastIndexOf('/')+1) + $Members[0].path.Split('/')[-1] }
    if ($Extract -ceq 'Tree') { $marker = $Path.Substring(0,$Path.LastIndexOf('/')+1) + $Members[0].path }
    $Row.files += @{
        line=15; url=$url; dest_rel=$Path; size=20; sha256=$hash; extract=$Extract
        version='1'; unit=$UnitId; effective_schema1=$null; match='absent'
    }
    $Row.markers += @{rel=$marker; expect=0}
    $Row.files_bytes += 20
    $pin = @{
        file_id=$FileId; url=$url; bytes=20; sha256=$hash
        marker=$marker.Substring($Path.Length-$parts[1].Length); contents=$Members
    }
    if ($FileId -cnotin $declarations.files.file_id) {
        $declarations.proofs += $pin
        $declarations.files += $pin + @{role=$Role; root=$parts[0]; path=$parts[1]; extract=$Extract.ToLowerInvariant()}
    }
    $alias = $Row.id
    if ($Row.platform -cne 'all') { $alias += "@$($Row.platform)" }
    $declarations.bindings += @{
        platform=$Row.platform; id=$Row.id; dest_rel=$Path; alias=$alias; file_id=$FileId
        unit_id=$UnitId; release_id=$Release; variant='standard'
    }
}

$matrix = [ordered]@{
    format='speech-studio-audit-v1-not-installable'; date='2026-12-01'; speech_commit=('a' * 40)
    source='PRIVATE_TEST_VALUE'; catalogue=@{}; dub=@{}; schema_notes=@(); selective_tests=@()
    rows=@(); non_filespec=@()
    counts=@{
        rows=6; bindings=9; common_rows=2; total_markers=9
        platforms=@{windows=@{rows=4;files=7}; linux=@{rows=3;files=5}; macos=@{rows=3;files=5}}
    }
}
$declarations = [ordered]@{format=1; files=@(); proofs=@(); units=@(); bindings=@()}
$voice = New-FixtureUnit 'voice' 'model' 'any' 'any' 'any' 'voice1' 'weights'
$voice.releases[0].builds[0].roles += @{role='codec';file_id='codec'}
$next = (New-FixtureUnit 'voice' 'model' 'any' 'any' 'any' 'voice2' 'weights').releases[0]
$next.release_id='v2'
$next.version='2.0'
$next.order=2
$next.builds[0].roles += @{role='codec';file_id='codec'}
$voice.releases += $next
$declarations.units += $voice
foreach ($version in 1,2) {
    $row = Add-FixtureRow "voice$version" 'all' 'model' 'any' 'any'
    Add-FixtureFile $row 'voice' "voice$version" 'weights' "models/voice/v$version.bin" "$version" -Release "v$version"
    Add-FixtureFile $row 'voice' 'codec' 'codec' 'models/voice/codec.bin' '3' -Release "v$version"
}
$row = Add-FixtureRow 'higgs-engine' 'windows' 'mixed' 'x86_64' 'cuda12'
$row.runtime_ids=@('higgs-engine','audiocpp-cuda12')
$members = @(
    @{path='bin/app.exe'; role='server'; bytes=4; sha256=('a'*64)}
    @{path='bin/core.dll'; role='library'; bytes=7; sha256=('b'*64)}
)
Add-FixtureFile $row 'engine' 'server' 'bundle' 'tools/demo/app.zip' '4' 'Flat' $members
Add-FixtureFile $row 'helper' 'helper' 'tool' 'tools/demo/helper.exe' '5'
$declarations.bindings[-1].alias='audiocpp-cuda12@windows'
$declarations.bindings[-2].alias='audiocpp-cuda12@windows'
$engine = New-FixtureUnit 'engine' 'engine' 'windows' 'x86_64' 'cuda12' 'server' 'bundle'
$engine.releases[0].builds[0].needs=@(@{unit_id='rt';release_id='v1';abi='abi1'})
$engine.releases[0].builds[0].requirements=@{features=@('avx2'); min_driver=@(12,1)}
$declarations.units += $engine
$declarations.units += New-FixtureUnit 'helper' 'tool' 'windows' 'x86_64' 'cuda12' 'helper' 'tool'
$row = Add-FixtureRow 'rt' 'windows' 'runtime' 'x86_64' 'cuda12'
Add-FixtureFile $row 'rt' 'rt' 'libs' 'models/runtime/demo/rt.zip' '6' 'Libs' @(@{
    path='lib/rt.dll'; role='runtime'; bytes=10; sha256=('c'*64)
})
$declarations.units += New-FixtureUnit 'rt' 'runtime' 'windows' 'x86_64' 'cuda12' 'rt' 'libs'
$row = Add-FixtureRow 'cli' 'linux' 'engine' 'x86_64' 'cpu+modules'
Add-FixtureFile $row 'linux' 'cli' 'binary' 'tools/linux/cli' '7'
$declarations.units += New-FixtureUnit 'linux' 'engine' 'linux' 'x86_64' 'cpu' 'cli' 'binary'
$row = Add-FixtureRow 'deno' 'macos' 'tool' 'aarch64' 'metal/cpu-slot'
Add-FixtureFile $row 'mac' 'deno' 'binary' 'tools/mac/deno' '8'
$declarations.units += New-FixtureUnit 'mac' 'tool' 'macos' 'aarch64' 'metal' 'deno' 'binary'
foreach ($name in 'catalogue','vcruntime','nvidia-driver','os.windows','os.linux','os.macos','ffmpeg-path',
    'yt-dlp-update','voice-pack','russia_voices','desktop','frontend','speech-backend','trainers','user-data') {
    $extra = @{id=$name; kind='adjacent'; delivery='external'; platform='all'; probe='PRIVATE_TEST_VALUE'}
    if ($name -ceq 'voice-pack') {
        $extra.platform=@('linux','windows','macos')
        $extra.members=@(
            @{member='voice.wav';size=10;sha256=('d'*64)}
            @{member='names/Голос.wav';size=11;sha256=('e'*64)}
            @{member='names/Écho.wav';size=12;sha256=('f'*64)}
        )
    }
    $matrix.non_filespec += $extra
}

[void][IO.Directory]::CreateDirectory($inputDir)
try {
    $testTinyAsr = {
        # Keep real hashing, both notices and the production recipe. Only the
        # synthetic API header needs a different digest.
        $recipe = Join-Path $sandbox 'scripts/build-tinyasr.ps1'
        $fixturePins = Join-Path $sandbox 'distribution/components-src/tinyasr/pins.json'
        foreach ($path in $recipe,$fixturePins) {
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
        }
        [IO.File]::Copy((Join-Path $PSScriptRoot 'build-tinyasr.ps1'),$recipe)
        $fixtureNotices = Join-Path (Split-Path -Parent $fixturePins) 'licenses'
        [void][IO.Directory]::CreateDirectory($fixtureNotices)
        $noticeNames = 'TinyASR-Apache-2.0.txt','Silero-VAD-MIT.txt'
        foreach ($name in $noticeNames) {
            [IO.File]::Copy((Join-Path $publishedSources "tinyasr/licenses/$name"),(Join-Path $fixtureNotices $name))
        }
        $metadata = Get-Fixture (Join-Path $publishedSources 'tinyasr/pins.json')
        $revisionFixture = 'c2e03f26442ab2e4b9e14c3919a85eede2f86d84'
        $symbols = @($metadata.exports)
        Assert-Condition ($metadata.commit -ceq $revisionFixture -and $symbols.Count -eq 16 -and
            ($symbols | Sort-Object -Unique).Count -eq 16) 'TinyASR pinned exports'
        $checkout = Join-Path $sandbox 'tiny'
        foreach ($dir in 'src','include') { [void][IO.Directory]::CreateDirectory((Join-Path $checkout $dir)) }
        [IO.File]::Copy((Join-Path $fixtureNotices 'TinyASR-Apache-2.0.txt'),(Join-Path $checkout 'LICENSE'))
        [IO.File]::WriteAllText((Join-Path $checkout 'README.md'), 'fixture')
        [IO.File]::WriteAllText((Join-Path $checkout 'src/lib.rs'), 'pub fn version() -> u32 { 10 }')
        [IO.File]::WriteAllLines((Join-Path $checkout 'Cargo.toml'), [string[]]@(
            '[package]','name = "tinyasr"','version = "0.1.0"','edition = "2024"','license = "Apache-2.0"',
            '[lib]','crate-type = ["rlib", "staticlib"]','[features]',
            'default = ["std"]','std = []','c-api = []','[profile.release]',
            'opt-level = 3','lto = "thin"','codegen-units = 1','panic = "abort"'))
        $headerPath = Join-Path $checkout 'include/tinyasr.h'
        [IO.File]::WriteAllLines($headerPath, [string[]]($symbols | ForEach-Object { "uint32_t $_();" }))
        [IO.File]::WriteAllLines((Join-Path $checkout 'src/ffi.rs'), [string[]]($symbols | ForEach-Object {
            if ($_ -ceq 'tinyasr_version') { 'pub extern "C" fn tinyasr_version() -> u32 { crate::version() }' }
            else { 'pub unsafe extern "C" fn ' + $_ + '() {}' }
        }))
        $metadata.header_sha256 = Get-FixtureDigest $headerPath
        Write-Fixture $fixturePins $metadata
        $LASTEXITCODE = 0
        $tampered = $false
        $changedModel = $false
        $missingExport = ''
        $skipSource = $false
        $emptyLibrary = $false
        function git {
            Assert-Condition (($args[0..2] -join ' ') -ceq "-C $checkout --no-replace-objects") 'TinyASR git checkout'
            if ($args[3] -eq 'rev-parse') { $revisionFixture }
            elseif ($args[3] -eq 'ls-tree') {
                # PowerShell consumes the standalone -- for function calls.
                Assert-Condition (($args[4..5] -join ' ') -ceq "-r $revisionFixture") 'TinyASR pinned tree'
                if ($args[-1] -ceq 'models') {
                    foreach ($model in $metadata.files) {
                        $blob = if ($changedModel -and $model.unit -ceq 'tinyasr-uz') { '0'*40 } else { $model.blob }
                        "100644 blob $blob`t$($model.path)"
                    }
                    return
                }
                if (!$skipSource) { "100644 blob $('a'*40)`tsrc/lib.rs" }
                foreach ($file in 'Cargo.toml','include/tinyasr.h','src/ffi.rs','LICENSE','README.md') {
                    "100644 blob $('a'*40)`t$file"
                }
            }
            elseif ($args[3] -eq 'hash-object') {
                if ($tampered) { 'b'*40 } else { 'a'*40 }
            }
            elseif ($args[3] -eq 'status') { if ($dirty) { 'M Cargo.toml' } }
            else { throw 'Unexpected TinyASR git command' }
        }
        function dumpbin.exe {
            Assert-Condition ($cpuTarget -like '*windows*' -and ($args[0..1] -join ' ') -ceq '/NOLOGO /EXPORTS' -and
                $args[2] -ceq (Join-Path $outDir "$cpuTarget/release/$expectedLibrary")) 'TinyASR dumpbin arguments'
            foreach ($name in $symbols) {
                if ($name -cne $missingExport) { "    1  0 00001000 $name" }
            }
        }
        function nm {
            $prefix = if ($cpuTarget -like '*apple*') { '_' } else { '' }
            $options = if ($prefix) { '-gU' } else { '-D --defined-only --extern-only' }
            $binaryPath = Join-Path $outDir "$cpuTarget/release/$expectedLibrary"
            Assert-Condition ($cpuTarget -notlike '*windows*' -and ($args -join ' ') -ceq "$options $binaryPath") 'TinyASR nm arguments'
            foreach ($name in $symbols) {
                if ($name -cne $missingExport) { "0000000000001000 T $prefix$name" }
            }
        }
        function rustc { 'rustc fixture'; "host: $cpuTarget" }
        function cargo {
            if ($args[0] -eq '--version') { return 'cargo fixture' }
            $cpu = if ($cpuTarget -like 'aarch64-*') { 'generic' } else { 'x86-64' }
            Assert-Condition ($env:CARGO_ENCODED_RUSTFLAGS -ceq "-Ctarget-cpu=$cpu") 'TinyASR baseline CPU'
            Assert-Condition (($args -join ' ') -ceq "rustc --lib --release --offline --features c-api --crate-type cdylib --target $cpuTarget --target-dir $outDir") 'TinyASR flags'
            $folder = Join-Path $outDir "$cpuTarget/release"
            [void][IO.Directory]::CreateDirectory($folder)
            $content = if ($emptyLibrary) { '' } else { 'test' }
            [IO.File]::WriteAllText((Join-Path $folder $expectedLibrary), $content)
        }
        $dirty = $false
        foreach ($cpuTarget in 'x86_64-pc-windows-msvc','x86_64-unknown-linux-gnu','aarch64-apple-darwin') {
            $outDir = Join-Path $sandbox $cpuTarget
            $expectedLibrary = switch -Wildcard ($cpuTarget) {
                '*windows*' { 'tinyasr.dll' }
                '*linux*' { 'libtinyasr.so' }
                '*apple*' { 'libtinyasr.dylib' }
            }
            $receipt = & $recipe $checkout $outDir | ConvertFrom-Json
            Assert-Condition ($receipt.library -ceq $expectedLibrary -and $receipt.bytes -eq 4 -and $receipt.sha256.Length -eq 64) 'TinyASR receipt'
            Assert-Condition (($receipt.notices.file -join ',') -ceq ($noticeNames -join ',')) 'TinyASR notice set'
            foreach ($notice in $receipt.notices) {
                $output = Join-Path $outDir "$cpuTarget/release/$($notice.file)"
                Assert-Condition ((Get-Item -LiteralPath $output).Length -eq $notice.bytes -and
                    (Get-FixtureDigest $output) -ceq $notice.sha256 -and
                    (Get-FixtureDigest (Join-Path $fixtureNotices $notice.file)) -ceq $notice.sha256) 'TinyASR delivered notice'
            }
            Assert-Condition ($receipt.api -eq 10 -and $receipt.license -ceq 'Apache-2.0' -and
                $receipt.source -ceq "dkaraush/tinyasr@$revisionFixture" -and
                ($receipt.required_exports -join ',') -ceq ($symbols -join ',') -and
                $receipt.pins_sha256 -ceq (Get-FixtureDigest $fixturePins)) 'TinyASR API 10 receipt inputs'
            Assert-Condition (!$env:CARGO_ENCODED_RUSTFLAGS -and $receipt.target -ceq $cpuTarget -and
                $receipt.license_sha256 -ceq (Get-FixtureDigest (Join-Path $checkout 'LICENSE')) -and
                $receipt.header_sha256 -ceq (Get-FixtureDigest (Join-Path $checkout 'include/tinyasr.h'))) 'TinyASR provenance'
        }
        Assert-Rejected { & $recipe $checkout $outDir } 'new target'
        $outDir = Join-Path $sandbox 'blocked'
        try {
            $env:RUSTFLAGS = '-Ctarget-cpu=native'
            Assert-Rejected { & $recipe $checkout $outDir } 'Unexpected build overrides'
        } finally {
            $env:RUSTFLAGS = $null
        }
        $cpuTarget = 'unsupported'
        Assert-Rejected { & $recipe $checkout $outDir } 'Unsupported CPU'
        $dirty = $true
        Assert-Rejected { & $recipe $checkout $outDir } 'Dirty TinyASR'
        $dirty = $false
        $tampered = $true
        $cpuTarget = 'x86_64-pc-windows-msvc'
        Assert-Rejected { & $recipe $checkout $outDir } 'TinyASR source mismatch'
        $tampered = $false
        $outDir = Join-Path $sandbox 'wrong-revision'
        $revisionFixture = $revisionFixture.Substring(0,8)
        Assert-Rejected { & $recipe $checkout $outDir } 'Wrong TinyASR revision'
        $revisionFixture = $metadata.commit
        $changedModel = $true
        Assert-Rejected { & $recipe $checkout $outDir } 'Unexpected TinyASR blob: models/uz.tzf.gz'
        $changedModel = $false
        $skipSource = $true
        Assert-Rejected { & $recipe $checkout $outDir } 'Incomplete TinyASR source'
        $skipSource = $false
        $expectedLibrary = 'tinyasr.dll'
        $emptyLibrary = $true
        $outDir = Join-Path $sandbox 'empty'
        Assert-Rejected { & $recipe $checkout $outDir } 'Invalid TinyASR cdylib'
        $emptyLibrary = $false
        $outDir = Join-Path $sandbox 'missing-export'
        $missingExport = 'tinyasr_file_position'
        Assert-Rejected { & $recipe $checkout $outDir } 'Missing binary export: tinyasr_file_position'
        $missingExport = ''
        foreach ($case in @(
            @('LICENSE','Version 2.0','Version 1.0','Expected Apache-2.0'),
            @('LICENSE','Apache License',' Apache License','license or API header does not match'),
            @('include/tinyasr.h','uint32_t','int','license or API header does not match'),
            @('src/lib.rs','{ 10 }','{ 9 }','Expected API 10'),
            @('src/ffi.rs','crate::version()','9','Expected API 10'),
            @('src/ffi.rs','tinyasr_lang_count','other','Missing API declaration: tinyasr_lang_count'),
            @('Cargo.toml','Apache-2.0','MIT','Unexpected Cargo.toml'),
            @('Cargo.toml','staticlib','cdylib','Unexpected Cargo.toml'),
            @('Cargo.toml','c-api','other','Unexpected Cargo.toml'),
            @('Cargo.toml','thin','fat','Unexpected Cargo.toml')
        )) {
            $outDir = Join-Path $sandbox ([IO.Path]::GetRandomFileName())
            $path = Join-Path $checkout $case[0]
            $original = [IO.File]::ReadAllText($path)
            [IO.File]::WriteAllText($path,$original.Replace($case[1],$case[2]))
            Assert-Rejected { & $recipe $checkout $outDir } $case[3]
            [IO.File]::WriteAllText($path,$original)
        }
        # Reach the declaration check even with a matching fixture header hash.
        $outDir = Join-Path $sandbox 'missing-declaration'
        [IO.File]::WriteAllText($headerPath, [IO.File]::ReadAllText($headerPath).Replace('tinyasr_load','other'))
        $metadata.header_sha256 = Get-FixtureDigest $headerPath
        Write-Fixture $fixturePins $metadata
        Assert-Rejected { & $recipe $checkout $outDir } 'Missing API declaration: tinyasr_load'
        Write-Output 'TinyASR: 3 mocked builds and 21 refusals OK'
    }
    # Local Cargo wrappers/flags must not influence the mocked toolchain.
    $buildOverrides = @(Get-ChildItem Env: | Where-Object Name -Match '^(RUSTFLAGS$|RUSTC(_WRAPPER|_WORKSPACE_WRAPPER)?$|CARGO_(ENCODED_RUSTFLAGS$|TARGET_.*_RUSTFLAGS|BUILD_RUST(C|FLAGS)|PROFILE_RELEASE_))')
    try {
        foreach ($item in $buildOverrides) { Remove-Item -LiteralPath "Env:$($item.Name)" }
        & $testTinyAsr
    } finally {
        foreach ($item in $buildOverrides) { [Environment]::SetEnvironmentVariable($item.Name, $item.Value, 'Process') }
    }
    [void][IO.Directory]::CreateDirectory($sourceDir)
    [void][IO.Directory]::CreateDirectory($resultDir)
    $unrelated = Join-Path $resultDir 'keep.txt'
    [IO.File]::WriteAllText($unrelated,'preserve')
    [IO.File]::WriteAllText((Join-Path $sourceDir 'ignored.json'),'not JSON')
    Write-Fixture $inventoryFile $matrix
    $originalHash = Get-FixtureDigest $inventoryFile
    $auditOnly = Get-Fixture $inventoryFile
    foreach ($index in 0,1) {
        $path = "models/demo$index/.gitattributes"
        $auditOnly.rows[$index].files[0].dest_rel = $path
        $auditOnly.rows[$index].markers[0].rel = $path
    }
    Write-Fixture $inventoryFile $auditOnly
    Invoke-Importer
    $auditOutput = Get-Fixture (Join-Path $resultDir 'inventory.json')
    $auditCoverage = Get-Fixture (Join-Path $resultDir 'coverage.json')
    $auditDraft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    $names = ($auditOutput.non_filespec | Where-Object id -CEQ 'voice-pack').members.member
    Assert-Condition ('names/Голос.wav' -cin $names -and 'names/Écho.wav' -cin $names) 'Unicode names lost'
    foreach ($index in 0,1) {
        $path = "models/demo$index/.gitattributes"
        $entry = $auditCoverage.bindings | Where-Object key -CEQ "all:voice$($index+1)/$path"
        Assert-Condition ($path -cin $auditOutput.rows.files.dest_rel -and $entry.status -ceq 'blocked' -and
            'unsupported_path' -cin $entry.reasons) 'inventory-only path lost'
    }
    Assert-Condition (!$auditDraft.Contains('packages') -and !$auditDraft.components.Count) 'audit-only path installed'
    foreach ($entry in $auditCoverage.bindings) {
        $archive = $entry.key -cin 'windows:higgs-engine/tools/demo/app.zip','windows:rt/models/runtime/demo/rt.zip'
        Assert-Condition (('missing_contents' -cin $entry.reasons) -eq $archive -and
            'missing_source' -cin $entry.reasons) 'missing TOC must be distinct from missing source'
    }
    Write-Fixture $inventoryFile $matrix
    Assert-Blocked 'missing_source' 'voice1'
    $emptyDraft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    Assert-Condition (!$emptyDraft.Contains('packages') -and !$emptyDraft.components.Count) 'audit must not supply pins'
    $ttsFile = Join-Path $sourceDir 'tts.json'
    $tts = Get-Fixture (Join-Path $publishedSources 'tts.json')
    $fileId = 'drama3-gitattributes'
    $installed = 'models/drama3/.gitattributes'
    $transport = 'models/drama3/gitattributes'
    $drama = @{
        format=1; files=@($tts.files | Where-Object file_id -CEQ $fileId)
        proofs=@($tts.proofs | Where-Object file_id -CEQ $fileId)
        bindings=@($tts.bindings | Where-Object file_id -CEQ $fileId)
        units=@($tts.units | Where-Object unit_id -CEQ 'drama3')
    }
    # This synthetic inventory has a different digest from the legacy release.
    foreach ($link in $drama.bindings) { [void]$link.Remove('replaces') }
    $pin = $drama.files[0]
    $auditDrama = Get-Fixture $inventoryFile
    $auditDrama.rows = @($auditDrama.rows[0],$auditDrama.rows[1])
    $auditDrama.counts = @{
        rows=2; bindings=2; common_rows=0; total_markers=0
        platforms=@{windows=@{rows=1;files=1}; linux=@{rows=1;files=1}; macos=@{rows=0;files=0}}
    }
    foreach ($build in $drama.units[0].releases[0].builds) {
        $build.roles = @($build.roles | Where-Object file_id -CEQ $fileId)
        $build.needs = @()
        $row = $auditDrama.rows[[int]($build.os -ceq 'linux')]
        $row.id='drama3'
        $row.platform=$build.os
        $row.arch=$build.arch
        $row.backend=$build.backend
        $row.markers=@()
        $row.files_bytes=$pin.bytes
        $row.files=@(@{line=15; url=$pin.url; dest_rel=$installed; size=$pin.bytes; sha256=$pin.sha256
            extract='None'; version='1'; unit='drama3'; effective_schema1=$null; match='exact'})
    }
    Write-Fixture $ttsFile $drama
    Write-Fixture $inventoryFile $auditDrama
    $dramaDigest = Get-FixtureDigest $inventoryFile
    Invoke-Importer -CheckStrict
    $report = Get-Fixture (Join-Path $resultDir 'coverage.json')
    $draft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    Assert-Condition ($report.confirmed -eq 2 -and $report.artifacts -eq 1 -and
        $report.provenance.inventory_sha256 -ceq $dramaDigest -and (Get-FixtureDigest $inventoryFile) -ceq $dramaDigest -and
        $draft.packages.files[0].path -ceq 'drama3/gitattributes') 'Drama transport or audit changed'
    foreach ($os in 'windows','linux') {
        $group = $draft.components["drama3@$os"].files
        Assert-Condition ("${os}:drama3/$installed" -cin $report.bindings.key -and
            $group[$installed].sha256 -ceq $pin.sha256 -and !$group.Contains($transport)) 'Drama legacy path'
    }
    foreach ($mutation in @(
        @{change={ $bad.rows[0].blockers=@('blocked') }; cause='audit_blocker'}
        @{change={ $bad.rows[1].files[0].sha256='a'*64 }; cause='unconfirmed_delta'}
        @{change={ $provider.proofs[0].bytes++ }; cause='pin_mismatch'}
        @{change={ $provider.proofs=@() }; cause='missing_proof'}
        @{change={ $provider.bindings += $provider.bindings[0] }; reject='destination_conflict'}
        @{change={
            $binding = $provider.bindings | Where-Object platform -CEQ 'linux'
            $binding.platform='macos'
            $binding.alias='drama3@macos'
            $build = $provider.units[0].releases[0].builds | Where-Object os -CEQ 'linux'
            $build.os='macos'
            $bad.rows[1].platform='macos'
            $bad.counts.platforms.macos=@{rows=1;files=1}
            $bad.counts.platforms.linux=@{rows=0;files=0}
        }; reject='binding_path_mismatch'}
        @{change={ $provider.bindings[0].id='other'; $provider.bindings[0].alias="other@$($provider.bindings[0].platform)" }; reject='binding_path_mismatch'}
        @{change={
            $provider.units[0].unit_id='other'
            foreach ($binding in $provider.bindings) { $binding.unit_id='other' }
        }; reject='binding_path_mismatch'}
        @{change={
            $provider.files[0].role='other'
            foreach ($build in $provider.units[0].releases[0].builds) { $build.roles[0].role='other' }
        }; reject='unknown_inventory_binding'}
        @{change={
            $provider.files[0].file_id=$provider.proofs[0].file_id='other'
            foreach ($binding in $provider.bindings) { $binding.file_id='other' }
            foreach ($build in $provider.units[0].releases[0].builds) { $build.roles[0].file_id='other' }
        }; reject='unknown_inventory_binding'}
        @{change={ $provider.files[0].extract='flat' }; reject='unknown_inventory_binding'}
        @{change={
            $provider.files[0].root='tools'
            foreach ($binding in $provider.bindings) { $binding.dest_rel='tools/drama3/gitattributes' }
        }; reject='unknown_inventory_binding'}
        @{change={
            $provider.files[0].path='drama3/Gitattributes'
            foreach ($binding in $provider.bindings) { $binding.dest_rel='models/drama3/Gitattributes' }
        }; reject='unknown_inventory_binding'}
        @{change={ $provider.bindings[0].dest_rel=$installed }; reject='bad_path'}
        @{change={ $bad.rows[0].files[0].dest_rel='models/drama3/.other' }; reject='bad_path'}
        @{change={
            $extra = $bad.rows[0].files[0] + @{}
            $extra.dest_rel=$transport
            $bad.rows[0].files += $extra
            $bad.rows[0].files_bytes += $extra.size
            $bad.counts.bindings++
            $bad.counts.platforms.windows.files++
        }; reject='destination_conflict'}
        @{change={
            $extra = $provider.files[0] + @{}
            $extra.file_id='other'
            $extra.path='drama3/Gitattributes'
            $provider.files += $extra
        }; reject='destination_conflict'}
    )) {
        $bad = Get-Fixture $inventoryFile
        $provider = Get-Fixture $ttsFile
        & $mutation.change
        Write-Fixture $inventoryFile $bad
        Write-Fixture $ttsFile $provider
        if ($mutation.reject) { Assert-Rejected { Invoke-Importer } $mutation.reject }
        else { Assert-Blocked $mutation.cause 'drama3@windows' }
        Write-Fixture $inventoryFile $auditDrama
        Write-Fixture $ttsFile $drama
    }
    Write-Output 'Drama Windows/Linux transport, proofs, audit blockers and path conflicts OK'
    Write-Fixture $ttsFile @{format=1;files=@();proofs=@();bindings=@();units=@()}
    Write-Fixture $sourceFile $drama
    Assert-Rejected { Invoke-Importer } 'binding_path_mismatch'
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $sourceFile $declarations
    $originalSource = Get-FixtureDigest $sourceFile
    Invoke-Importer -CheckStrict -CheckProviders
    $baseline = @(Get-ResultHashes)
    $inventoryOut = Join-Path $resultDir 'inventory.json'
    $baselineRows = Get-Fixture $inventoryOut
    $aliases = ($baselineRows.rows | Where-Object id -CEQ 'higgs-engine').runtime_ids
    Assert-Condition (($aliases -join ',') -ceq 'higgs-engine,audiocpp-cuda12') 'lookup order lost'
    $baselineRows.Remove('provenance')
    $coverageFile = Join-Path $resultDir 'coverage.json'
    $coverage = Get-Fixture $coverageFile
    $draft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    $needs = ($draft.packages.units | Where-Object unit_id -CEQ 'engine').releases[0].builds[0].needs
    Assert-Condition ($needs.Count -eq 1 -and $needs[0].unit_id -ceq 'rt' -and
        $needs[0].abi -ceq 'abi1') 'lookup aliases changed dependencies'
    Assert-Condition ($coverage.confirmed -eq 9 -and $coverage.artifacts -eq 8 -and
        $coverage.non_filespec.Count -eq 15 -and $coverage.blocked -eq 0) 'coverage counts'
    Assert-Condition ($draft.components.Count -eq 6 -and $draft.packages.files.Count -eq 8 -and
        $draft.packages.units.Count -eq 6 -and $draft.packages.format -eq 1) 'complete draft'
    foreach ($binding in $declarations.bindings) {
        $key = "$($binding.platform):$($binding.id)/$($binding.dest_rel)"
        $mapped = @($coverage.bindings | Where-Object key -CEQ $key)
        $file = @($draft.packages.files | Where-Object file_id -CEQ $binding.file_id)
        $legacy = $draft.components[$binding.alias].files[$binding.dest_rel]
        Assert-Condition ($mapped.Count -eq 1 -and $mapped[0].file_id -ceq $binding.file_id -and
            $file.Count -eq 1 -and $file[0].sha256 -ceq $legacy.sha256) 'binding not reversible'
    }
    foreach ($name in $resultNames) {
        $bytes = [IO.File]::ReadAllBytes((Join-Path $resultDir $name))
        Assert-Condition ($bytes[0] -eq 123 -and 13 -notin $bytes -and
            ![Text.Encoding]::UTF8.GetString($bytes).Contains('PRIVATE_TEST_VALUE')) 'encoding or disclosure'
    }
    Invoke-Importer
    Assert-Condition ((@(Get-ResultHashes) -join ',') -ceq ($baseline -join ',')) 'unstable output'
    Assert-Condition ((Get-FixtureDigest $inventoryFile) -ceq $originalHash -and
        (Get-FixtureDigest $sourceFile) -ceq $originalSource) 'input changed'
    Assert-Rejected { Invoke-Importer -Hash ('0'*64) } 'inventory_digest_mismatch'
    Assert-Rejected { Invoke-Importer -Destination $inputDir } 'output_not_separate'
    Assert-Rejected { Invoke-Importer -Destination $sourceDir } 'output_not_separate'
    $locked = Join-Path $resultDir 'components.draft.json'
    [IO.File]::SetAttributes($locked,[IO.FileAttributes]::ReadOnly)
    try { Assert-Rejected { Invoke-Importer } 'output_not_writable' }
    finally { [IO.File]::SetAttributes($locked,[IO.FileAttributes]::Normal) }
    foreach ($mutation in @(
        @{change={ $bad.counts.platforms.linux.files++ }; reason='counts_mismatch'}
        @{change={ $bad.counts.bindings++ }; reason='counts_mismatch'}
        @{change={ $bad.rows[0].Remove('selection') }; reason='missing_field:selection'}
        @{change={ $bad.rows[0].files[0].dest_rel='../hidden' }; reason='bad_path'}
        @{change={ $bad.rows[0].files[0].dest_rel='models/.gitattributes/file' }; reason='bad_path'}
        @{change={ $bad.non_filespec[8].members[1].member='../Голос.wav' }; reason='bad_path'}
        @{change={ $bad.non_filespec[8].members[1].member='VOICE.wav' }; reason='destination_conflict'}
        @{change={ $bad.non_filespec[8].members[2].member='other/голос.wav' }; reason='destination_conflict'}
    )) {
        $bad = Get-Fixture $inventoryFile
        & $mutation.change
        Write-Fixture $inventoryFile $bad
        Assert-Rejected { Invoke-Importer } $mutation.reason
        Write-Fixture $inventoryFile $matrix
    }
    Assert-Condition ((@(Get-ResultHashes) -join ',') -ceq ($baseline -join ',')) 'rejection replaced draft'
    $changed = Get-Fixture $inventoryFile
    $changed.rows[-1].files[0].match='wrong'
    Write-Fixture $inventoryFile $changed
    Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
    Assert-Condition ((@(Get-ResultHashes) -join ',') -ceq ($baseline -join ',')) 'strict replaced draft'
    Write-Fixture $inventoryFile $matrix
    $permutation = Get-Fixture $inventoryFile
    [array]::Reverse($permutation.rows)
    [array]::Reverse($permutation.non_filespec)
    [array]::Reverse($permutation.rows[-1].files)
    Write-Fixture $inventoryFile $permutation
    $shuffled = Get-Fixture $sourceFile
    [array]::Reverse($shuffled.files)
    [array]::Reverse($shuffled.units)
    [array]::Reverse($shuffled.bindings)
    Write-Fixture $sourceFile $shuffled
    Invoke-Importer -CheckStrict
    $permuted = @(Get-ResultHashes)
    $permutedRows = Get-Fixture $inventoryOut
    $permutedRows.Remove('provenance')
    Assert-Condition ((ConvertTo-Json $baselineRows -Depth 40) -ceq
        (ConvertTo-Json $permutedRows -Depth 40)) 'unstable normalized rows'
    Assert-Condition ($baseline[2] -ceq $permuted[2] -and $baseline[0] -cne $permuted[0] -and
        (Get-Fixture $coverageFile).provenance.inventory_sha256 -ceq (Get-FixtureDigest $inventoryFile)) 'permutation'
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $sourceFile $declarations
    Write-Output 'Coverage OK: 9 bindings, 8 artifacts, 15 adjacent roles, 3 platforms; deterministic and isolated'

    foreach ($mutation in @(
        @{change={ $bad.files[0].path='voice/CODEC.bin' }; reason='destination_conflict'}
        @{change={ $bad.files[0].path='voice/.gitattributes' }; reason='bad_path'}
        @{change={ $bad.files[3].contents[1].path='bin/Голос.wav' }; reason='bad_path'}
        @{change={ $bad.files[0].url='https://example.org/x?secret=x' }; reason='bad_url'}
        @{change={ $bad.files[3].contents[1].path='other/APP.exe' }; reason='destination_conflict'}
        @{change={ $bad.bindings[4].platform='linux' }; reason='alias_collision'}
        @{change={ $bad.bindings[4].alias='higgs-engine@windows' }; reason='alias_mismatch'}
        @{change={ $bad.units[0].label.Remove('pt') }; reason='missing_field:pt'}
        @{change={ $bad.units[0].releases[1].version='1.0' }; reason='release_conflict'}
        @{change={ $bad.units[0].releases[0].builds[0].roles[0].role='other' }; reason='role_mismatch'}
        @{change={ $bad.units[1].releases[0].builds[0].requirements.run='x' }; reason='unknown_requirement'}
        @{change={ $bad.units[1].releases[0].builds[0].needs[0].unit_id='engine' }; reason='dependency_cycle'}
    )) {
        $bad = Get-Fixture $sourceFile
        & $mutation.change
        Write-Fixture $sourceFile $bad
        Assert-Rejected { Invoke-Importer } $mutation.reason
        Write-Fixture $sourceFile $declarations
    }
    foreach ($mutation in @(
        @{change={ $bad.files[5].sha256='bad' }; cause='bad_sha256'}
        @{change={ $bad.files[5].sha256='f'*64 }; cause='pin_mismatch'}
        @{change={ $bad.files[3].contents[0].sha256='e'*64 }; cause='contents_mismatch'}
        @{change={ $bad.files[3].contents[0].Remove('sha256') }; cause='bad_member_sha256'}
        @{change={ $bad.files[3].contents=@() }; cause='missing_contents'}
        @{change={ $bad.files[3].marker='demo/other.exe' }; cause='bad_marker'}
        @{change={ $bad.units[1].releases[0].Remove('protocol') }; cause='missing_protocol'}
        @{change={ $bad.units[1].releases[0].Remove('abi') }; cause='missing_abi'}
        @{change={ $bad.units[1].releases[0].builds[0].needs[0].release_id='absent' }; cause='missing_dependency'}
        @{change={ $bad.units[1].releases[0].builds[0].needs[0].abi='other' }; cause='dependency_abi'}
    )) {
        $bad = Get-Fixture $sourceFile
        & $mutation.change
        Write-Fixture $sourceFile $bad
        Assert-Blocked $mutation.cause 'audiocpp-cuda12@windows'
        Write-Fixture $sourceFile $declarations
    }
    $bad = Get-Fixture $inventoryFile
    $bad.non_filespec += @{id='unknown';kind='opaque';delivery='external';platform='windows';command='PRIVATE_TEST_VALUE'}
    Write-Fixture $inventoryFile $bad
    Invoke-Importer
    $unknown = Get-Fixture $coverageFile
    Assert-Condition ($unknown.blocked -eq 1 -and 'unknown_non_filespec' -cin $unknown.non_filespec.reasons) 'unknown role lost'
    Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
    Write-Fixture $inventoryFile $matrix
    $bad = Get-Fixture $inventoryFile
    $bad.rows[3].markers[0].expect=12
    Write-Fixture $inventoryFile $bad
    Assert-Blocked 'marker_size_mismatch' 'audiocpp-cuda12@windows'
    Write-Fixture $inventoryFile $matrix
    foreach ($mode in 'Tree','Pick') {
        $bad = Get-Fixture $inventoryFile
        $bad.rows[-1].files[0].extract=$mode
        Write-Fixture $inventoryFile $bad
        Assert-Blocked 'extract_mismatch' 'deno@macos'
    }
    $bad = Get-Fixture $inventoryFile
    $bad.rows[-1].files[0].extract='None'
    $bad.rows[-1].files[0].sha256='invalid'
    Write-Fixture $inventoryFile $bad
    Assert-Blocked 'invalid_inventory_sha256' 'deno@macos'
    $replacement = Get-Fixture $sourceFile
    $replacement.bindings[-1].replaces=Get-FixtureDigest $inventoryFile
    Write-Fixture $sourceFile $replacement
    Invoke-Importer -CheckStrict
    $normalized = Get-Fixture (Join-Path $resultDir 'inventory.json')
    Assert-Condition ('invalid_inventory_sha256' -cin $normalized.rows.files.findings) 'lost original finding'
    foreach ($backend in 'cuda13','cuda12') {
        $id = "llama-$backend"
        $row = Add-FixtureRow $id 'windows' 'engine' 'x86_64' $backend
        $row.runtime_ids = @('llama')
        if ($backend -ceq 'cuda13') {
            Add-FixtureFile $row $id $id 'binary' 'tools/llama/app.exe' '9'
            $declarations.bindings[-1].alias = 'llama@windows'
        } else {
            $row.runtime_ids = @($id,'llama')
            Add-FixtureFile $row $id $id 'binary' 'tools/llama-cuda12/app.exe' 'a'
        }
        $declarations.units += New-FixtureUnit $id 'engine' 'windows' 'x86_64' $backend $id 'binary'
        $matrix.counts.rows++
        $matrix.counts.bindings++
        $matrix.counts.total_markers++
        $matrix.counts.platforms.windows.rows++
        $matrix.counts.platforms.windows.files++
    }
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $sourceFile $declarations
    Invoke-Importer -CheckStrict
    $draft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    Assert-Condition ($draft.components['llama@windows'].files['tools/llama/app.exe'].sha256 -ceq ('9'*64) -and
        $draft.components['llama-cuda12@windows'].files['tools/llama-cuda12/app.exe'].sha256 -ceq ('a'*64) -and
        !$draft.components.Contains('llama-cuda13@windows')) 'legacy llama variants mixed'
    $matrix.rows[-2].runtime_ids=@('llama-cuda12')
    Write-Fixture $inventoryFile $matrix
    Assert-Rejected { Invoke-Importer } 'alias_mismatch'
    $matrix.rows[-2].runtime_ids=@('llama')
    Write-Fixture $inventoryFile $matrix
    $declarations.bindings[-2].alias='llama-cuda13@windows'
    Write-Fixture $sourceFile $declarations
    Assert-Rejected { Invoke-Importer } 'alias_mismatch'
    Write-Output 'Audit-only paths, Unicode members, missing TOC, ordered lookups and isolated llama aliases OK'
    $declarations.bindings[-2].alias='llama@windows'
    $row = Add-FixtureRow 'llama-cpu' 'macos' 'engine' 'aarch64' 'metal/cpu-slot'
    $row.runtime_ids = @('llama')
    Add-FixtureFile $row 'mac-engine' 'mac-server' 'binary' 'tools/llama-cpu/server' 'b'
    $declarations.bindings[-1].alias = 'llama-metal@macos'
    $declarations.units += New-FixtureUnit 'mac-engine' 'engine' 'macos' 'aarch64' 'metal' 'mac-server' 'binary'
    $matrix.counts.rows++
    $matrix.counts.bindings++
    $matrix.counts.total_markers++
    $matrix.counts.platforms.macos.rows++
    $matrix.counts.platforms.macos.files++
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $sourceFile $declarations
    Invoke-Importer -CheckStrict
    $draft = Get-Fixture (Join-Path $resultDir 'components.draft.json')
    $mac = $draft.packages.units | Where-Object unit_id -CEQ 'mac-engine'
    Assert-Condition ($mac.releases[0].builds[0].backend -ceq 'metal' -and
        $draft.components['llama-metal@macos'].files['tools/llama-cpu/server'].sha256 -ceq ('b'*64) -and
        !$draft.components.Contains('llama-cpu@macos') -and !$draft.components.Contains('llama@macos')) 'wrong Metal alias'
    foreach ($mutation in @(
        @{change={ $bad.rows[-1].runtime_ids=@('llama-cpu') }; reason='alias_mismatch'}
        @{change={ $bad.rows[-1].backend='metal' }; reason='inventory_variant_mismatch'}
        @{change={ $provider.bindings[-1].alias='llama-cpu@macos' }; reason='alias_mismatch'}
        @{change={ $provider.units[-1].releases[0].builds[0].backend='cpu' }; reason='alias_backend_mismatch'}
        @{change={
            $bad.rows[-1].platform='linux'
            $bad.counts.platforms.macos.rows--
            $bad.counts.platforms.macos.files--
            $bad.counts.platforms.linux.rows++
            $bad.counts.platforms.linux.files++
            $provider.bindings[-1].platform='linux'
            $provider.bindings[-1].alias='llama-metal@linux'
            $provider.units[-1].releases[0].builds[0].os='linux'
        }; reason='alias_backend_mismatch'}
    )) {
        $bad = Get-Fixture $inventoryFile
        $provider = Get-Fixture $sourceFile
        & $mutation.change
        Write-Fixture $inventoryFile $bad
        Write-Fixture $sourceFile $provider
        Assert-Rejected { Invoke-Importer -CheckStrict } $mutation.reason
        Write-Fixture $inventoryFile $matrix
        Write-Fixture $sourceFile $declarations
    }
    Write-Output 'Strict macOS llama-cpu -> llama-metal@macos OK; wrong platform, backend, slot, lookup and alias rejected'
    Assert-Condition ([IO.File]::ReadAllText($unrelated) -ceq 'preserve') 'unrelated file modified'
    Write-Output 'Negative checks OK: digest, schema, aliases, pins, members, markers, dependencies, strict refusal and replacement'
    $matrix.rows = @()
    $matrix.counts = @{
        rows=2; bindings=2; common_rows=0; total_markers=2
        platforms=@{windows=@{rows=2;files=2}; linux=@{rows=0;files=0}; macos=@{rows=0;files=0}}
    }
    Write-Fixture $sourceFile @{format=1; files=@(); proofs=@(); units=@(); bindings=@()}
    [IO.File]::WriteAllText((Join-Path $sourceDir 'training.json'),'not JSON')
    $providers = @{}
    foreach ($spec in @(
        @('ffmpeg','tool','tools','ffmpeg','cli','pair','archive','tools/ffmpeg/_ffmpeg.zip','1','Pick',@(
            @{path='bin/ffmpeg.exe';role='ffmpeg';bytes=9;sha256='a'*64}
            @{path='bin/ffprobe.exe';role='ffprobe';bytes=9;sha256='b'*64}
        )),
        @('onnxruntime','runtime','runtime','onnxruntime','1.31.1','cpu','runtime','models/runtime/_ort.zip','4','Tree',@(
            @{path='onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll';role='library';bytes=9;sha256='c'*64}
        )),
        @('new-asr','model','analysis','parakeet-tdt-v3','gguf','q8_0','weights','models/asr/new-asr/v1/model.gguf','2','None',@()),
        @('official-voices','data','voices','voices.json','v1','official','voices','voice/voices.json','3','None',@())
    )) {
        $id,$kind,$family,$protocol,$abi,$variant,$role,$path,$digit,$mode,$members = $spec
        $declarations = @{format=1; files=@(); proofs=@(); units=@(); bindings=@()}
        if ($mode -ceq 'None') {
            $unit = New-FixtureUnit $id $kind 'any' 'any' 'any' $id $role
            $declarations.extensions = @($id)
            $pin = @{file_id=$id;url="https://example.org/$id";bytes=20;sha256=$digit*64;marker=$path.Split('/',2)[1]}
            $declarations.proofs += $pin
            $declarations.files += $pin + @{role=$role;root=$path.Split('/')[0];path=$pin.marker;extract='none'}
        } else {
            $unit = New-FixtureUnit $id $kind 'windows' 'x86_64' 'cpu' $id $role
            $row = Add-FixtureRow $id 'windows' $kind 'x86_64' 'cpu'
            Add-FixtureFile $row $id $id $role $path $digit $mode $members
            $declarations.bindings[0].variant = $variant
        }
        $unit.family = $family
        $unit.releases[0].protocol = $protocol
        $unit.releases[0].abi = $abi
        $unit.releases[0].builds[0].variant = $variant
        $declarations.units += $unit
        $providers[$family] = $declarations
        Write-Fixture (Join-Path $sourceDir "$family.json") $declarations
    }
    Write-Fixture $inventoryFile $matrix
    Invoke-Importer -CheckStrict -CheckProviders
    $reference = Join-Path $PSScriptRoot '../crates/speech-server/tests/fixtures/components/source-roundtrip.json'
    $expected = (ConvertTo-Json -InputObject (Get-Fixture $reference) -Depth 40).Replace("`r`n","`n") + "`n"
    Assert-Condition ([IO.File]::ReadAllText($locked).Equals($expected)) 'source roundtrip drift'
    $coverage = Get-Fixture $coverageFile
    Assert-Condition ($coverage.confirmed -eq 2 -and $coverage.counts.bindings -eq 2 -and
        $coverage.accounted -eq 15 -and $coverage.extensions.Count -eq 2 -and
        $coverage.artifacts -eq 4 -and $coverage.extensions.status -cnotcontains 'blocked') 'extension accounting'
    $audio = Get-Fixture $sourceFile
    $audio.extensions = @('other-server','other-weights')
    $server = New-FixtureUnit 'other-server' 'engine' 'windows' 'x86_64' 'cpu' 'server-win' 'server'
    $server.family = 'audio'
    $server.releases[0].protocol = 'audiocpp'
    $server.releases[0].abi = 'v1'
    $server.releases[0].builds = @()
    foreach ($spec in @(
        @('windows','x86_64','cpu','audiocpp-cpu','_server.zip','audiocpp_server.exe','Test.dll','5'),
        @('linux','x86_64','cuda13','audiocpp','_server.tar.gz','audiocpp_server','libtest.so.1.2','6'),
        @('macos','aarch64','metal','audiocpp-metal','_server.tar.gz','audiocpp_server','test.dylib','7')
    )) {
        $os,$arch,$backend,$folder,$archive,$exe,$dll,$digit = $spec
        $directory = "modules/other-server/v1/$os-$arch/$folder"
        $pin = @{file_id="server-$os";url="https://example.org/$os";bytes=100;sha256=$digit*64
            marker="$directory/$exe";contents=@(
                @{role='program';path=$exe;bytes=30;sha256='a'*64}
                @{role=$dll.ToLowerInvariant();path=$dll;bytes=15;sha256='b'*64}
                @{role='license';path='LICENSE';bytes=10;sha256='c'*64}
            )}
        $audio.proofs += $pin
        $audio.files += $pin + @{role='server';root='tools';path="$directory/$archive";extract='flat'}
        $server.releases[0].builds += @{variant="bundle-$backend";os=$os;arch=$arch;backend=$backend
            roles=@(@{role='server';file_id=$pin.file_id});needs=@()}
    }
    $weights = New-FixtureUnit 'other-weights' 'model' 'any' 'any' 'any' 'portable' 'weights'
    $weights.family = 'audio'
    $weights.releases[0].protocol = 'audio8'
    $weights.releases[0].abi = 'gguf'
    $weights.releases[0].builds[0].variant = 'portable-q8_0'
    $audio.units = @($server,$weights)
    $pin = @{file_id='portable';url='https://example.org/model';bytes=200;sha256='8'*64
        marker='modules/other-weights/v1/audio8/Audio8-TTS-Realistic-Air-Q8_0.gguf'}
    $audio.proofs += $pin
    $audio.files += $pin + @{role='weights';root='models';path=$pin.marker;extract='none'}
    Write-Fixture $sourceFile $audio
    $toolsFile = Join-Path $sourceDir 'tools.json'
    $tools = Get-Fixture $toolsFile
    $tools.extensions = @('voxcpm-runner')
    $digest = '9'*64
    $trainer = New-FixtureUnit 'voxcpm-runner' 'trainer' 'windows' 'x86_64' 'cuda13' "voxcpm-$digest" 'bundle'
    $trainer.family = 'tools'
    $release = $trainer.releases[0]
    $release.protocol = 'voxr-voxcpm2'
    $release.version = '0.14.0-r1'
    $release.abi = 'windows-x64-msvc-cuda13-sm89'
    $release.builds[0].variant = 'cuda13-sm89'
    $release.builds[0].requirements = @{min_driver=@(580);training=@{
        base_revision='c4e9349121809f40e16d9d1a7e254eff5aa7b2b5';quant='q8_0';resume_schema=1;outputs=@('lora-ab-qv-v1')
    }}
    $tools.units += $trainer
    $pin = @{file_id="voxcpm-$digest";url='https://example.org/pair.zip';bytes=500;sha256=$digest
        marker="voxcpm-runner/$digest/voxcpm_finetune.exe";contents=@(
            @{role='program';path='voxcpm_clone.exe';bytes=50;sha256='a'*64}
            @{role='program';path='voxcpm_finetune.exe';bytes=60;sha256='b'*64}
            @{role='notice';path='NOTICE.txt';bytes=10;sha256='c'*64}
            @{role='license';path='THIRD-PARTY-LICENSES.txt';bytes=10;sha256='d'*64}
            @{role='license';path='voxr-license.txt';bytes=10;sha256='e'*64}
        )}
    $tools.proofs += $pin
    $tools.files += $pin + @{role='bundle';root='tools';extract='flat'
        path="voxcpm-runner/$digest/voxcpm-runner-0.14.0-6e48c3f1b66ce9106e6e885810d1b57304dd23e4-windows-x64-msvc-cuda13-sm89.zip"}
    Write-Fixture $toolsFile $tools
    Invoke-Importer -CheckStrict
    $draft = Get-Fixture $locked
    Assert-Condition ($draft.packages.units.Count -eq 7 -and $draft.packages.files.Count -eq 9 -and
        (Get-Fixture $coverageFile).extensions.Count -eq 5) 'independent extension draft'
    $tools.files[1].contents = $tools.proofs[1].contents = $pin.contents + @(
        @{role='library';path='CuDart64_13.DLL';bytes=20;sha256='f'*64}
        @{role='license';path='CUDA-LICENSE.txt';bytes=10;sha256='0'*64}
    )
    Write-Fixture $toolsFile $tools
    Invoke-Importer -CheckStrict
    $bundle = (Get-Fixture $locked).packages.files | Where-Object { $_.role -ceq 'bundle' }
    Assert-Condition ($bundle.contents.Count -eq 7 -and $bundle.marker -ceq $pin.marker) 'complete runner draft'
    foreach ($change in @(
        { $file.contents = $proof.contents = $file.contents[1..6] }
        { $file.contents[0].path = $proof.contents[0].path = 'wrong.exe' }
        { $file.contents[0].sha256 = $proof.contents[0].sha256 = 'b'*64 }
        { $file.contents[1].role = $proof.contents[1].role = 'clone' }
        { $file.contents[5].path = $proof.contents[5].path = 'nvcuda.dll' }
        { $file.contents = $proof.contents = $file.contents[0..5] }
        { $file.contents = $proof.contents = $file.contents[0,1,2,3,4,6] }
        { $file.contents = $proof.contents = $file.contents[0,1,2,4,5,6] }
        { $file.marker = $proof.marker = "voxcpm-runner/$digest/voxcpm_clone.exe" }
        { $file.path = $file.path.Replace('0.14.0','0.14.1') }
        { $file.extract = 'pick' }
        { $proof.contents[1].Remove('bytes') }
        { $proof.contents[0].Remove('sha256') }
        { $release.abi = 'windows-x64-msvc-cuda13-sm90' }
        { $release.version = '0.14.0-r0' }
        { $build.requirements.training.outputs += 'extra' }
        { $build.requirements.training.base_revision = 'other' }
        { $build.requirements.Remove('min_driver') }
        { $build.backend = 'cpu' }
        { $build.needs = @(@{unit_id='ffmpeg';release_id='v1';abi='cli';optional=$true}) }
    )) {
        Write-Fixture $toolsFile $tools
        $bad = Get-Fixture $toolsFile
        $file = $bad.files[1]
        $proof = $bad.proofs[1]
        $release = $bad.units[1].releases[0]
        $build = $release.builds[0]
        & $change
        Write-Fixture $toolsFile $bad
        Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
    }
    Invoke-Importer
    Assert-Condition ('voxcpm-runner' -cnotin (Get-Fixture $locked).packages.units.unit_id) 'blocked runner leaked'
    Write-Fixture $toolsFile $providers.tools
    & {
        $matrix = Get-Fixture $inventoryFile
        $id = 'voxcpm2-training-q8'
        $unit = New-FixtureUnit $id 'model' 'any' 'any' 'any' $id 'weights'
        $unit.family = 'tts'
        $declarations = @{format=1; files=@(); proofs=@(); units=@($unit); bindings=@()}
        $row = Add-FixtureRow $id 'all' 'model' 'any' 'any'
        Add-FixtureFile $row $id $id 'weights' 'models/training/VoxCPM2-Q8_0.gguf' 'a'
        $row.files_bytes = $row.files[0].size = 2814248320
        $pin = $declarations.files[0]
        $proof = $declarations.proofs[0]
        $pin.bytes = $proof.bytes = $row.files_bytes
        $pin.sha256 = $proof.sha256 = $row.files[0].sha256 = '73c9c5c8a079f77fdda474b865b81b15f450b72a2dfd37a4c1dffc99dfcd9b68'
        $pin.url = $proof.url = $row.files[0].url = 'https://huggingface.co/ml-rust/VoxCPM2-Q8_0-GGUF/resolve/c4e9349121809f40e16d9d1a7e254eff5aa7b2b5/VoxCPM2-Q8_0.gguf'
        $matrix.counts.rows++
        $matrix.counts.bindings++
        $matrix.counts.common_rows++
        $matrix.counts.total_markers++
        foreach ($platform in $matrix.counts.platforms.Values) { $platform.rows++; $platform.files++ }
        Write-Fixture $inventoryFile $matrix
        $ttsFile = Join-Path $sourceDir 'tts.json'
        Write-Fixture $ttsFile $declarations
        Invoke-Importer -CheckStrict
        $pin.sha256 = $proof.sha256 = 'a'*64
        $declarations.bindings[0].replaces = Get-FixtureDigest $inventoryFile
        Write-Fixture $ttsFile $declarations
        Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
        [IO.File]::Delete($ttsFile)
    }
    Write-Fixture $inventoryFile $matrix
    foreach ($change in @(
        { $bad.files[0].contents[0].role = $bad.proofs[0].contents[0].role = 'server' }
        { $bad.units[0].unit_id = $bad.extensions[0] = 'audiocpp-metal'
          foreach ($entry in $bad.files + $bad.proofs) {
              $entry.marker = $entry.marker.Replace('other-server','audiocpp-metal')
              if ($entry.path) { $entry.path = $entry.path.Replace('other-server','audiocpp-metal') }
          } }
        { $bad.files[1].contents[1].path = $bad.proofs[1].contents[1].path = 'lib.so.x'
          $bad.files[1].contents[1].role = $bad.proofs[1].contents[1].role = 'lib.so.x' }
        { $bad.proofs[2].contents = @($bad.proofs[2].contents[0]) }
        { $bad.files[0].marker = $bad.proofs[0].marker = 'modules/other-server/v1/windows-x86_64/audiocpp-cpu/LICENSE' }
        { $bad.units[0].releases[0].builds[0].arch = 'aarch64' }
        { $bad.units[0].releases[0].abi = 'v2' }
        { $bad.units[1].releases[0].builds[0].variant = 'q8_0' }
        { $bad.units[1].releases[0].builds[0].roles += @{role='server';file_id='server-windows'} }
    )) {
        Write-Fixture $sourceFile $audio
        $bad = Get-Fixture $sourceFile
        & $change
        Write-Fixture $sourceFile $bad
        Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
    }
    Write-Fixture $sourceFile @{format=1; files=@(); proofs=@(); units=@(); bindings=@()}
    Write-Output 'audio.cpp and voxr extension drafts and refusals OK'
    $tiny = Get-Fixture $sourceFile
    $tiny.extensions = @()
    foreach ($part in @(
        @('tinyasr-engine','engine','library','v1/tinyasr.dll','a'),
        @('tinyasr-silero','data','vad','silero_vad.onnx.gz','b'),
        @('tinyasr-en-ru-uk','model','int4','en-ru-uk.tzf.gz','c')
    )) {
        $id,$kind,$role,$name,$digit = $part
        $unit = New-FixtureUnit $id $kind 'windows' 'x86_64' 'cpu' $id $role
        $unit.family = 'audio'
        $unit.releases[0].protocol = 'tinyasr'
        $unit.releases[0].abi = '10'
        $unit.releases[0].builds[0].variant = 'cpu'
        if ($kind -eq 'model') {
            $unit.releases[0].builds[0].needs = @(
                @{unit_id='tinyasr-engine';release_id='v1';abi='10'},
                @{unit_id='tinyasr-silero';release_id='v1';abi='10'})
        }
        $tiny.extensions += $id
        $tiny.units += $unit
        $pin = @{file_id=$id;url="https://example.org/$id";bytes=20;sha256=$digit*64;marker="tinyasr/$name"}
        $tiny.proofs += $pin
        $tiny.files += $pin + @{role=$role;root='models';path=$pin.marker;extract='none'}
    }
    Write-Fixture $sourceFile $tiny
    Invoke-Importer -CheckStrict
    Assert-Condition ((Get-Fixture $coverageFile).extensions.Count -eq 5) 'TinyASR extension closure'
    $tiny.units[2].releases[0].builds[0].needs[1].optional = $true
    Write-Fixture $sourceFile $tiny
    Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
    $tiny.units[2].releases[0].builds[0].needs[1].optional = $false
    $tiny.units[0].releases[0].abi = '9'
    Write-Fixture $sourceFile $tiny
    Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers'
    Write-Fixture $sourceFile @{format=1; files=@(); proofs=@(); units=@(); bindings=@()}
    Invoke-Importer -CheckStrict
    foreach ($mutation in @(
        @{family='tools';change={ $bad.files[0].contents=$bad.proofs[0].contents=@($bad.files[0].contents[0]) };cause='layout_denied'}
        @{family='tools';change={ $bad.files[0].contents[1].path=$bad.proofs[0].contents[1].path='bin/ffprobe.EXE' };cause='layout_denied'}
        @{family='tools';change={ $bad.files[0].contents[1].role='ffmpeg' };cause='bad_roles'}
        @{family='tools';change={ $bad.files[0].contents[1].path='other/ffmpeg.exe' };reject='destination_conflict'}
        @{family='runtime';change={ $bad.files[0].marker='onnxruntime.dll' };cause='bad_marker'}
        @{family='runtime';change={ $bad.proofs[0].contents[0].Remove('sha256') };cause='bad_member_sha256'}
        @{family='runtime';change={ $bad.units[0].releases[0].abi='1.31.2' };cause='layout_denied'}
        @{family='runtime';change={ $bad.files[0].contents[0].path='../lib.dll' };reject='bad_path'}
        @{family='voices';change={ $bad.files[0].path='user/voices.json' };cause='layout_denied'}
        @{family='voices';change={ $bad.files[0].marker=$bad.proofs[0].marker=$null };cause='missing_marker'}
        @{family='voices';change={ $bad.units[0].releases[0].abi='v2' };cause='layout_denied'}
        @{family='voices';change={
            $bad.files[0].path='foreign.zip'
            $bad.files[0].extract='flat'
            $bad.files[0].contents=$bad.proofs[0].contents=@(
                @{path='voices.json';role='voices';bytes=9;sha256='a'*64}
            )
        };cause='layout_denied'}
        @{family='voices';change={ $bad.proofs[0].sha256='b'*64 };cause='pin_mismatch'}
        @{family='analysis';change={ $bad.proofs=@() };cause='missing_proof'}
        @{family='analysis';change={ $bad.units[0].releases[0].builds[0].needs=@(@{unit_id='missing';release_id='v1';abi='v1'}) };cause='missing_dependency'}
        @{family='analysis';change={
            $bad.files += $bad.files[0] + @{}
            $bad.files[1].file_id='second'
            $bad.units[0].releases += @{release_id='v2';version='2';order=2;protocol='parakeet-tdt-v3';abi='gguf'
                builds=@(@{variant='q8_0';os='any';arch='any';backend='any';roles=@(@{role='weights';file_id='second'})})}
        };reject='destination_conflict'}
    )) {
        $source = Join-Path $sourceDir "$($mutation.family).json"
        $bad = Get-Fixture $source
        & $mutation.change
        Write-Fixture $source $bad
        $before = @(Get-ResultHashes)
        if ($mutation.reject) { Assert-Rejected { Invoke-Importer -CheckStrict } $mutation.reject }
        else { Assert-Rejected { Invoke-Importer -CheckStrict } 'strict_blockers' }
        Assert-Condition ((@(Get-ResultHashes) -join ',') -ceq ($before -join ',')) 'strict changed result'
        if ($mutation.cause) {
            Invoke-Importer
            $coverage = Get-Fixture $coverageFile
            Assert-Condition ($mutation.cause -cin ($coverage.issues.Values | ForEach-Object { $_ })) "missing $($mutation.cause)"
            Assert-Condition ($bad.files[0].file_id -cnotin (Get-Fixture $locked).packages.files.file_id) 'blocked file leaked'
        }
        Write-Fixture $source $providers[$mutation.family]
    }
    Write-Output 'Tree, Pick, official voices, new ASR: shared draft and strict negative checks OK'
    $toolsFile = Join-Path $sourceDir 'tools.json'
    $declarations = $providers.tools
    $deno = New-FixtureUnit 'deno' 'tool' 'windows' 'x86_64' 'cpu' 'deno-win' 'archive'
    $deno.family = 'tools'
    $release = $deno.releases[0]
    $release.protocol = 'deno'
    $release.abi = 'cli'
    $release.builds[0].variant = 'cpu'
    $declarations.units += $deno
    $row = Add-FixtureRow 'deno' 'windows' 'tool' 'x86_64' 'cpu'
    Add-FixtureFile $row 'deno' 'deno-win' 'archive' 'tools/yt-dlp/_deno.zip' '5' 'Flat' @(
        @{path='deno.exe';role='deno';bytes=8;sha256='d'*64}
    )
    $declarations.bindings[-1].variant = 'cpu'
    $matrix.counts.rows++
    $matrix.counts.bindings++
    $matrix.counts.total_markers++
    $matrix.counts.platforms.windows.rows++
    $matrix.counts.platforms.windows.files++
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $toolsFile $declarations
    Invoke-Importer -CheckStrict
    $bad = Get-Fixture $toolsFile
    $bad.files[-1].contents[0].path = $bad.proofs[-1].contents[0].path = 'bin/deno.exe'
    Write-Fixture $toolsFile $bad
    Assert-Blocked 'layout_denied' 'deno@windows'
    $release.builds += @{variant='cpu';os='linux';arch='x86_64';backend='cpu';roles=@(@{role='archive';file_id='deno-linux'})}
    $row = Add-FixtureRow 'deno' 'linux' 'tool' 'x86_64' 'cpu'
    Add-FixtureFile $row 'deno' 'deno-linux' 'archive' 'tools/yt-dlp/_deno.zip' '6' 'Flat' @(
        @{path='deno';role='deno';bytes=8;sha256='e'*64}
    )
    $declarations.bindings[-1].variant = 'cpu'
    $matrix.counts.rows++
    $matrix.counts.bindings++
    $matrix.counts.total_markers++
    $matrix.counts.platforms.linux = @{rows=1;files=1}
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $toolsFile $declarations
    Invoke-Importer -CheckStrict
    $coverage = Get-Fixture $coverageFile
    Assert-Condition ($coverage.confirmed -eq 4 -and $coverage.blocked -eq 0 -and
        $coverage.bindings.Count -eq 4) 'two Deno archives should coexist on disjoint platforms'
    $bad = Get-Fixture $toolsFile
    $bad.units[-1].releases[0].builds[-1].os = 'windows'
    $bad.units[-1].releases[0].builds[-1].variant = 'other'
    Write-Fixture $toolsFile $bad
    Assert-Rejected { Invoke-Importer } 'destination_conflict'
    Write-Fixture $toolsFile $declarations


    $row = Add-FixtureRow 'ffmpeg' 'macos' 'tool' 'aarch64' 'cpu'
    $build = @{variant='pair';os='macos';arch='aarch64';backend='cpu';roles=@()}
    $declarations.units[0].releases[0].builds += $build
    foreach ($name in 'ffmpeg','ffprobe') {
        $role = if ($name -ceq 'ffmpeg') { 'video' } else { 'probe' }
        $digit = if ($name -ceq 'ffmpeg') { '7' } else { '8' }
        Add-FixtureFile $row 'ffmpeg' "mac-$name" $role "tools/ffmpeg/_$name.zip" $digit 'Pick' @(
            @{path=$name;role=$name;bytes=9;sha256='f'*64}
        )
        $declarations.bindings[-1].variant = 'pair'
        $build.roles += @{role=$role;file_id="mac-$name"}
    }
    $matrix.counts.rows++
    $matrix.counts.bindings += 2
    $matrix.counts.total_markers += 2
    $matrix.counts.platforms.macos = @{rows=1;files=2}
    Write-Fixture $inventoryFile $matrix
    Write-Fixture $toolsFile $declarations
    Invoke-Importer -CheckStrict
    $coverage = Get-Fixture $coverageFile
    Assert-Condition ($coverage.confirmed -eq 6 -and $coverage.blocked -eq 0 -and
        $coverage.extensions.Count -eq 2 -and $coverage.accounted -eq 15) 'split Pick coverage'
    $bad = Get-Fixture $toolsFile
    $bad.files[-1].contents[0].role = $bad.proofs[-1].contents[0].role = 'ffmpeg'
    Write-Fixture $toolsFile $bad
    Assert-Blocked 'layout_denied' 'ffmpeg@macos'
    Write-Fixture $toolsFile $declarations
    Write-Output 'Deno, cross-platform conflicts and complete macOS split Pick: OK'

    $sourceDir = Join-Path $sandbox 'profile-input'
    [void][IO.Directory]::CreateDirectory($sourceDir)
    $matrix.rows = @()
    $matrix.counts = @{
        rows=1; bindings=1; common_rows=1; total_markers=1
        platforms=@{windows=@{rows=1;files=1}; linux=@{rows=1;files=1}; macos=@{rows=1;files=1}}
    }
    $codec = 'qwen3-tts-codec'
    $row = Add-FixtureRow $codec 'all' 'model' 'any' 'any'
    $unit = New-FixtureUnit $codec 'model' 'any' 'any' 'any' $codec 'codec'
    $unit.family = 'tts'
    $unit.releases[0].protocol = 'qwen-12hz'
    $unit.releases[0].abi = 'gguf'
    $unit.releases[0].builds[0].variant = 'codec'
    $declarations = @{format=1; files=@(); units=@($unit); proofs=@(); bindings=@()}
    Add-FixtureFile $row $codec $codec 'codec' 'models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf' '6'
    $declarations.bindings[0].variant = 'codec'
    $rootFile = Join-Path $sourceDir 'tts.json'
    Write-Fixture $rootFile $declarations
    Write-Fixture $inventoryFile $matrix
    Invoke-Importer -CheckStrict
    $baseline = (Get-ResultHashes) -join ':'
    $fragmentDir = Join-Path $sourceDir 'profiles/analysis'
    [void][IO.Directory]::CreateDirectory($fragmentDir)
    foreach ($id in 'spk','giga_vad') {
        $fragment = Convert-FixtureValue (ConvertFrom-Json (ConvertTo-Json $providers.analysis -Depth 40))
        $fragment.extensions = @($id)
        $fragment.units[0].unit_id = $id
        $build = $fragment.units[0].releases[0].builds[0]
        $build.roles[0].file_id = $id
        $build.needs = @(@{unit_id=$codec; release_id='v1'; abi='gguf'})
        foreach ($pin in $fragment.files[0],$fragment.proofs[0]) {
            $pin.file_id = $id
            $pin.marker = "asr/$id/v1/model.gguf"
            $pin.sha256 = if ($id -ceq 'spk') { '8'*64 } else { '7'*64 }
            $pin.url = "https://example.org/$id"
        }
        $fragment.files[0].path = $fragment.files[0].marker
        Write-Fixture (Join-Path $fragmentDir "$id.json") $fragment
    }
    Invoke-Importer -CheckStrict
    $reference = Join-Path $PSScriptRoot '../crates/speech-server/tests/fixtures/components/profiles-roundtrip.json'
    $expected = (ConvertTo-Json -InputObject (Get-Fixture $reference) -Depth 40).Replace("`r`n","`n") + "`n"
    Assert-Condition ([IO.File]::ReadAllText($locked).Equals($expected)) 'profile roundtrip drift'
    $coverage = Get-Fixture $coverageFile
    $spk = Join-Path $fragmentDir 'spk.json'
    Assert-Condition ($coverage.artifacts -eq 3 -and $coverage.counts.bindings -eq 1 -and
        $coverage.provenance.sources['tts.json'] -ceq (Get-FixtureDigest $rootFile) -and
        $coverage.provenance.sources['profiles/analysis/spk.json'] -ceq (Get-FixtureDigest $spk)) 'profile provenance'
    $good = (Get-ResultHashes) -join ':'
    $original = [IO.File]::ReadAllText($spk)
    foreach ($case in @(
        @{change={ $bad.proofs[0].sha256='1'*64 }; reason='strict_blockers'}
        @{change={ $bad.proofs=@() }; reason='strict_blockers'}
        @{change={ $bad.units[0].family='audio' }; reason='profile_owner'}
        @{change={ $bad.files[0].role='codec' }; reason='role_mismatch'}
        @{change={ $bad.files[0].path='../escape' }; reason='bad_path'}
        @{change={ $bad.files += $bad.files[0] }; reason='duplicate_file'}
        @{change={ $bad.units += $bad.units[0] }; reason='duplicate_unit'}
        @{change={ $bad.units[0].releases[0].builds[0].roles[0].file_id='giga_vad' }; reason='profile_file_owner'}
        @{change={ $bad.stages=@('asr','asr') }; reason='duplicate_id'}
        @{change={ $bad.files[0].root='training' }; reason='profile_root'}
    )) {
        $bad = Get-Fixture $spk
        & $case.change
        Write-Fixture $spk $bad
        Assert-Rejected { Invoke-Importer -CheckStrict } $case.reason
        Assert-Condition (((Get-ResultHashes) -join ':') -ceq $good) 'profile strict changed output'
        if ($case.reason -ceq 'strict_blockers') {
            Invoke-Importer -Destination (Join-Path $sandbox 'partial')
            $partial = Get-Fixture (Join-Path $sandbox 'partial/components.draft.json')
            Assert-Condition (($partial.packages.units.unit_id -join ',') -ceq 'giga_vad,qwen3-tts-codec') 'unconfirmed profile'
        }
        [IO.File]::WriteAllText($spk,$original)
    }
    [IO.File]::WriteAllText($spk,'{"format":1,"format":1}')
    Assert-Rejected { Invoke-Importer } 'invalid_json_or_duplicate_field'
    [IO.File]::WriteAllText($spk,$original)
    $other = Join-Path $sandbox 'reverse'
    $reverse = Join-Path $other 'profiles/analysis'
    [void][IO.Directory]::CreateDirectory($reverse)
    [IO.File]::Copy($rootFile,(Join-Path $other 'tts.json'))
    $sourceDir = $other
    Invoke-Importer -CheckStrict
    Assert-Condition (((Get-ResultHashes) -join ':') -ceq $baseline) 'profile rollback'
    [IO.File]::Copy((Join-Path $fragmentDir 'giga_vad.json'),(Join-Path $reverse 'giga_vad.json'))
    Invoke-Importer -CheckStrict
    Assert-Condition ((Get-Fixture $coverageFile).artifacts -eq 2) 'removed fragment'
    [IO.File]::Copy($spk,(Join-Path $reverse 'spk.json'))
    Invoke-Importer -CheckStrict
    Assert-Condition (((Get-ResultHashes) -join ':') -ceq $good) 'profile order'
    Write-Output 'Profile roundtrip, proof, conflicts, order and rollback OK'

    $unit = New-FixtureUnit 'haru' 'model' 'any' 'any' 'any' 'haru' 'weights'
    $unit.family = 'audio'
    $declarations = @{format=1; files=@(); proofs=@(); units=@($unit); bindings=@(); stages=@('duplex')}
    $row = Add-FixtureRow 'haru' 'all' 'model' 'any' 'any'
    Add-FixtureFile $row 'haru' 'haru' 'weights' 'models/demo/haru.bin' '9'
    foreach ($key in 'rows','bindings','common_rows','total_markers') { $matrix.counts[$key]++ }
    foreach ($platform in $matrix.counts.platforms.Values) { $platform.rows++; $platform.files++ }
    Write-Fixture $inventoryFile $matrix
    foreach ($case in @(
        @('audio/haru.json','duplex',''),
        @('audio/haru.json','live','profile_stage'),
        @('tts/haru.json','duplex','profile_owner'),
        @('audio/unknown.json','duplex','unknown_profile'),
        @('audio/tinyasr.json','duplex','profile_owner'),
        @('audio/Haru.json','duplex','profile_filename'),
        @('Audio/haru.json','duplex','profile_directory'),
        @('audio/deep/haru.json','duplex','profile_filename')
    )) {
        $sourceDir = Join-Path $sandbox ([IO.Path]::GetRandomFileName())
        $target = Join-Path $sourceDir "profiles/$($case[0])"
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
        [IO.File]::Copy($rootFile,(Join-Path $sourceDir 'tts.json'))
        $declarations.stages = @($case[1])
        Write-Fixture $target $declarations
        if ($case[2]) { Assert-Rejected { Invoke-Importer } $case[2] }
        else {
            Invoke-Importer -CheckStrict
            Assert-Condition ('haru' -cin (Get-Fixture $locked).packages.units.unit_id) 'missing Haru'
        }
    }
    Write-Output 'Haru duplex and profile path policy: 8 cases OK'
    Write-Output "Assertions passed: $assertions"
} finally {
    $resolved = [IO.Path]::GetFullPath($sandbox)
    if ([IO.Path]::GetDirectoryName($resolved) -cne $PSScriptRoot) {
        throw 'unsafe test cleanup'
    }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}

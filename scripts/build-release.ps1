[CmdletBinding()]
param(
    # Free-text release notes for latest.json (shown by the updater).
    [string]$ReleaseNotes = "",
    # Folder whose models\ holds the bundled VC++ runtime (models\higgs-engine). It is gitignored, so a
    # fresh checkout has none: point this at a folder that does, for example the installed application.
    [string]$ModelsSource = "",
    # Check the inputs (version, key, bundled files, tools) and print the plan; build nothing.
    [switch]$DryRun,
    # Run the test gate, build the frontend and stage the bundle, then stop before `tauri build`.
    [switch]$StopAfterStaging,
    [switch]$Standalone,
    [string]$StandaloneStaging,
    [string]$StandaloneVersion
)

$ErrorActionPreference = 'Stop'
$setupGate = Join-Path $PSScriptRoot 'Invoke-SpeechSetupGate.ps1'

$repoRoot = Split-Path -Parent $PSScriptRoot
$desktopRoot = Join-Path $repoRoot 'desktop'
$tauriRoot = Join-Path $desktopRoot 'src-tauri'
$frontendRoot = Join-Path $repoRoot 'frontend'
$stagingRoot = Join-Path $tauriRoot 'staging'
$bundleConfigPath = Join-Path $tauriRoot 'tauri.bundle.conf.json'

$whereTheKeyIs = @'
The updater signing key is read from the environment:
  TAURI_SIGNING_PRIVATE_KEY           the key itself (or its path)
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD  its password
When they are not set, %USERPROFILE%\.tauri\speech-studio-updater.key and, beside it,
speech-studio-updater.key.password are used; SPEECH_STUDIO_KEY_FILE overrides that path.
The public half must match plugins.updater.pubkey in desktop/src-tauri/tauri.conf.json,
or every update is rejected. The key and its password never go into the repository.
'@

function Fail([string]$message) { throw $message }

function Invoke-Step([string]$name, [scriptblock]$command) {
    Write-Host "[STEP] $name"
    # Native tools write progress to stderr; under Stop that would abort a healthy build.
    # The exit code is the verdict.
    $ErrorActionPreference = 'Continue'
    & $command
    if ($LASTEXITCODE -ne 0) { Fail "$name failed with exit code $LASTEXITCODE" }
}

function Copy-Required([string]$from, [string]$to) {
    if (-not (Test-Path -LiteralPath $from)) { Fail "bundled file is missing: $from" }
    Copy-Item -LiteralPath $from -Destination $to -Force
}

function Copy-VerifiedWindowsUpdater {
    param([string]$BundleRoot, [string]$ReleaseDir, [string]$Version)

    # A bundle folder keeps installers of earlier builds.
    $installers = @(Get-ChildItem -LiteralPath (Join-Path $BundleRoot 'nsis') -Recurse -File -Filter "*_${Version}_x64-setup.exe")
    if ($installers.Count -ne 1) { throw "Expected one NSIS installer for $Version, found $($installers.Count)" }
    $nsisInstaller = $installers[0]
    $signaturePath = "$($nsisInstaller.FullName).sig"
    if (-not (Test-Path -LiteralPath $signaturePath -PathType Leaf)) { throw 'Missing NSIS updater signature' }

    # Neither file may be replaced between verification and copying the bytes into the release.
    $installerLock = [IO.File]::OpenRead($nsisInstaller.FullName)
    $signatureLock = $null
    try {
        $signatureLock = [IO.File]::OpenRead($signaturePath)
        if ($installerLock.Length -eq 0 -or $signatureLock.Length -eq 0) { throw 'Empty NSIS installer or signature' }
        Write-Host '[STEP] verify NSIS updater signature'
        cargo run --locked --offline --quiet -p speech-server --example verify_windows_updater '--' $nsisInstaller.FullName | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "NSIS updater verification failed with exit code $LASTEXITCODE" }

        # GitHub replaces spaces in asset names with dots.
        $installerName = $nsisInstaller.Name -replace ' ', '.'
        $installerSignature = [IO.File]::ReadAllText($signaturePath).Trim()
        if (Test-Path -LiteralPath $ReleaseDir) { Get-ChildItem -LiteralPath $ReleaseDir -File | Remove-Item -Force }
        [void][IO.Directory]::CreateDirectory($ReleaseDir)
        Copy-Item -LiteralPath $nsisInstaller.FullName -Destination (Join-Path $ReleaseDir $installerName) -Force
        Copy-Item -LiteralPath $signaturePath -Destination (Join-Path $ReleaseDir "$installerName.sig") -Force
        [pscustomobject]@{ Name = $installerName; Signature = $installerSignature }
    }
    finally {
        if ($signatureLock) { $signatureLock.Dispose() }
        $installerLock.Dispose()
    }
}

$tauriConf = Get-Content -Raw -Encoding UTF8 (Join-Path $tauriRoot 'tauri.conf.json') | ConvertFrom-Json
$Version = $tauriConf.version
if ($Version -notmatch '^\d+\.\d+\.\d+([\-+][0-9A-Za-z.-]+)?$') { Fail "version in tauri.conf.json is not semver: '$Version'" }
$cargoToml = Get-Content -Raw -Encoding UTF8 (Join-Path $tauriRoot 'Cargo.toml')
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { Fail 'desktop/src-tauri/Cargo.toml has no package version' }
if ($Matches[1] -ne $Version) { Fail "desktop/src-tauri/Cargo.toml says $($Matches[1]) but tauri.conf.json says $Version; bump both" }
$binaryName = $tauriConf.mainBinaryName
if ([string]::IsNullOrWhiteSpace($binaryName)) { Fail 'mainBinaryName is missing in tauri.conf.json' }
$pubkey = $tauriConf.plugins.updater.pubkey
$endpoint = @($tauriConf.plugins.updater.endpoints)[0]
if ($endpoint -notmatch '/releases/latest/download/latest\.json$') { Fail "unexpected updater endpoint: $endpoint" }
$downloadBase = $endpoint -replace '/latest/download/latest\.json$', "/download/v$Version"

if (-not (Test-Path $bundleConfigPath)) { Fail "missing $bundleConfigPath" }

$releaseDir = Join-Path $repoRoot "release\$Version"
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $tauriRoot 'target' }
$bundleRoot = Join-Path $targetRoot 'release\bundle'

# Update the VC145 x64 CRT and OpenMP pins together with vcruntime.size in speech-setup.
$bundledRuntime = [ordered]@{
    'CONCRT140.dll'            = @{ Size = 368064; Sha256 = '8efda0374a4b4df975feeefbea3d86cafdd36802a0144c3d261295bd268071c7' }
    'MSVCP140.dll'             = @{ Size = 652136; Sha256 = '59d325227321d52b9a523ea401ce6787a5d59f78229a0ff3a6f124e5d3445685' }
    'MSVCP140_1.dll'           = @{ Size = 35696;  Sha256 = '1c6522f4d005539109aa040f063659704bfda94a224142f50942573cfbcf7ec9' }
    'MSVCP140_ATOMIC_WAIT.dll' = @{ Size = 58736;  Sha256 = '8b10c6bd4c3c427ce7c8be96ef0fef0f8187bc236962be62a03caef834b37dcd' }
    'VCOMP140.DLL'             = @{ Size = 213864; Sha256 = '294397f642d824a97de354aa625f993a97f34d729eca1bde56d5a897ae574888' }
    'VCRUNTIME140.dll'         = @{ Size = 176488; Sha256 = 'eb1ee979bf02324712346e5bdbfc59c785388bc50d18cc2688aae4b0734915a0' }
    'VCRUNTIME140_1.dll'       = @{ Size = 50544;  Sha256 = 'a14b4a42a2c6df04d6d53a8340816023d953406f7f3d94996c7cab30c414ff63' }
}

if ($Standalone) {
    if ($StopAfterStaging -or $ModelsSource -or $ReleaseNotes) {
        Fail 'Standalone consumes existing staging only; do not combine with release or staging options.'
    }
    if (-not $PSBoundParameters.ContainsKey('StandaloneStaging')) { $StandaloneStaging = $stagingRoot }
    if (-not $PSBoundParameters.ContainsKey('StandaloneVersion')) { $StandaloneVersion = $Version }
    & (Join-Path $PSScriptRoot 'check-windows-standalone.ps1') -StagingRoot $StandaloneStaging `
        -TargetRoot $targetRoot -Version $StandaloneVersion -ShellVersion $Version -Expected $bundledRuntime -DryRun:$DryRun
    return
}
if ($PSBoundParameters.ContainsKey('StandaloneStaging') -or $PSBoundParameters.ContainsKey('StandaloneVersion')) {
    Fail 'Specify -Standalone to build the local executable.'
}
if (Test-Path Env:SPEECH_STANDALONE_STAGING) {
    Fail 'Unset SPEECH_STANDALONE_STAGING for an ordinary release.'
}

if ([string]::IsNullOrWhiteSpace($ModelsSource)) { $ModelsSource = $repoRoot }
$sourceHiggs = Join-Path $ModelsSource 'models\higgs-engine'
& $setupGate -Directory $sourceHiggs -Expected $bundledRuntime
$sourceHiggs = (Resolve-Path -LiteralPath $sourceHiggs).Path

# Key: environment first, then the key file beside the user's Tauri settings.
$keyFile = if ($env:SPEECH_STUDIO_KEY_FILE) { $env:SPEECH_STUDIO_KEY_FILE } else { Join-Path $env:USERPROFILE '.tauri\speech-studio-updater.key' }
if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY) -and (Test-Path $keyFile)) {
    $env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content -Raw $keyFile).Trim()
}
if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD) -and (Test-Path "$keyFile.password")) {
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = (Get-Content -Raw "$keyFile.password").Trim()
}
if (Test-Path "$keyFile.pub") {
    if ((Get-Content -Raw "$keyFile.pub").Trim() -ne $pubkey) {
        Fail "$keyFile.pub does not match plugins.updater.pubkey in tauri.conf.json: updates signed with this key would be rejected."
    }
}
$keyProblem = $null
if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY)) {
    $keyProblem = 'TAURI_SIGNING_PRIVATE_KEY is empty.'
}
else {
    # Without a password an encrypted key does not fail, it hangs: Tauri asks on stdin and the
    # build sits in silence after the installers are already on disk.
    $decodedKey = try { [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($env:TAURI_SIGNING_PRIVATE_KEY)) } catch { $env:TAURI_SIGNING_PRIVATE_KEY }
    if ($decodedKey -match 'encrypted secret key' -and [string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD)) {
        $keyProblem = 'the signing key is encrypted and TAURI_SIGNING_PRIVATE_KEY_PASSWORD is empty.'
    }
}

Write-Host "[INFO] version $Version, binary $binaryName.exe, release dir $releaseDir"
Write-Host "[INFO] bundled VC145 x64 runtime from $sourceHiggs"
if ($keyProblem) {
    if ($DryRun) { Write-Host "[WARN] $keyProblem`n$whereTheKeyIs" }
    else { Fail "$keyProblem`n`n$whereTheKeyIs" }
}
else {
    Write-Host '[OK] signing key is available'
}

$frontendScripts = (Get-Content -Raw -Encoding UTF8 (Join-Path $frontendRoot 'package.json') | ConvertFrom-Json).scripts
$frontendHasTests = $null -ne $frontendScripts.PSObject.Properties['test']

if ($DryRun) {
    Write-Host ('[PLAN] frontend: npm ci (if node_modules is missing)' + $(if ($frontendHasTests) { ', npm run test' } else { ' (no test script)' }) + ', npm run build')
    Write-Host '[PLAN] cargo test --workspace'
    Write-Host '[PLAN] cargo test --manifest-path desktop/src-tauri/Cargo.toml'
    Write-Host "[PLAN] stage into $stagingRoot"
    Write-Host '[PLAN] verify staged VC145 files and run the exact speech-setup staging test'
    Write-Host "[PLAN] tauri build --config $bundleConfigPath (NSIS, signed)"
    Write-Host '[PLAN] verify NSIS updater signature offline before replacing release files'
    Write-Host "[PLAN] release\${Version}: setup.exe (+.sig), portable zip, latest.json, SHA256SUMS.txt"
    Write-Host '[OK] dry run finished, nothing was built'
    return
}

foreach ($name in $binaryName, 'speech-studio-desktop') {
    $running = Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($targetRoot, [StringComparison]::OrdinalIgnoreCase) }
    if ($running) { Fail "$name.exe is running from $targetRoot and would keep the linker from replacing it; close it first." }
}

Push-Location $repoRoot
try {
    # The frontend comes first: the desktop shell embeds frontend/dist at compile time (tauri-codegen
    # refuses to build without it), and dist is not in git.
    if (-not (Test-Path (Join-Path $frontendRoot 'node_modules'))) {
        Invoke-Step 'frontend npm ci' { npm --prefix $frontendRoot ci }
    }
    if ($frontendHasTests) {
        Invoke-Step 'frontend tests' { npm --prefix $frontendRoot run test }
    }
    Invoke-Step 'frontend build' { npm --prefix $frontendRoot run build }
    Invoke-Step 'cargo test --workspace' { cargo test --workspace }
    Invoke-Step 'cargo test (desktop shell)' { cargo test --manifest-path (Join-Path $tauriRoot 'Cargo.toml') }

    if (Test-Path $stagingRoot) { Remove-Item -LiteralPath $stagingRoot -Recurse -Force }
    $stagedHiggs = Join-Path $stagingRoot 'models\higgs-engine'
    New-Item -ItemType Directory -Force -Path $stagedHiggs | Out-Null
    # The server is compiled into the desktop executable: no speech-server.exe goes into the bundle.
    Copy-Item -LiteralPath (Join-Path $frontendRoot 'dist') -Destination (Join-Path $stagingRoot 'frontend\dist') -Recurse
    foreach ($file in $bundledRuntime.Keys) { Copy-Required (Join-Path $sourceHiggs $file) $stagedHiggs }
    & $setupGate -Directory $stagedHiggs -Expected $bundledRuntime
    Invoke-Step 'stage TinyASR' { node (Join-Path $PSScriptRoot 'stage-tinyasr.mjs') $stagingRoot }
    & $setupGate -Gate Release -StagingRoot $stagingRoot
    Write-Host "[OK] bundle staged in $stagingRoot"

    if ($StopAfterStaging) {
        Write-Host '[OK] stopped after staging'
        return
    }

    if (-not (Test-Path (Join-Path $desktopRoot 'node_modules'))) {
        Invoke-Step 'desktop npm ci' { npm --prefix $desktopRoot ci }
    }
    Push-Location $desktopRoot
    try {
        Invoke-Step 'tauri build' { npm exec tauri build -- --config $bundleConfigPath }
    }
    finally {
        Pop-Location
    }

    $updater = Copy-VerifiedWindowsUpdater -BundleRoot $bundleRoot -ReleaseDir $releaseDir -Version $Version
    $installerName = $updater.Name
    $installerSignature = $updater.Signature

    # Portable: the executable, the bundle beside it, and the marker that makes the copy portable.
    $builtExe = Join-Path $targetRoot "release\$binaryName.exe"
    if (-not (Test-Path $builtExe)) { Fail "the built executable is missing: $builtExe" }
    $portableRoot = Join-Path $releaseDir "Speech-Studio-$Version-portable"
    if (Test-Path $portableRoot) { Remove-Item -LiteralPath $portableRoot -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $portableRoot | Out-Null
    Copy-Item $builtExe (Join-Path $portableRoot "$binaryName.exe") -Force
    Get-ChildItem -LiteralPath $stagingRoot | Copy-Item -Destination $portableRoot -Recurse -Force
    New-Item -ItemType File -Path (Join-Path $portableRoot 'portable.flag') -Force | Out-Null
    $portableZip = Join-Path $releaseDir "Speech-Studio-$Version-portable-windows-x64.zip"
    if (Test-Path $portableZip) { Remove-Item -Force $portableZip }
    # Windows PowerShell 5.1 (Compress-Archive and ZipFile.CreateFromDirectory) writes backslashes
    # into entry names; other unzip tools then extract flat files named "frontend\dist\index.html".
    Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::Open($portableZip, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        $prefixLength = (Resolve-Path -LiteralPath $portableRoot).Path.TrimEnd('\').Length + 1
        Get-ChildItem -LiteralPath $portableRoot -Recurse -File | ForEach-Object {
            $entryName = $_.FullName.Substring($prefixLength).Replace('\', '/')
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $_.FullName, $entryName, [System.IO.Compression.CompressionLevel]::Optimal)
        }
    }
    finally {
        $zip.Dispose()
    }
    Remove-Item -LiteralPath $portableRoot -Recurse -Force

    $latest = [ordered]@{
        version = $Version
        notes = $ReleaseNotes
        pub_date = (Get-Date).ToUniversalTime().ToString('o')
        platforms = [ordered]@{
            'windows-x86_64' = [ordered]@{
                signature = $installerSignature
                url = "$downloadBase/$installerName"
            }
            'windows-x86_64-nsis' = [ordered]@{
                signature = $installerSignature
                url = "$downloadBase/$installerName"
            }
        }
    }
    # A byte-order mark in front of the JSON makes the updater reject it.
    [System.IO.File]::WriteAllText(
        (Join-Path $releaseDir 'latest.json'),
        ($latest | ConvertTo-Json -Depth 8),
        (New-Object System.Text.UTF8Encoding($false))
    )
    $sums = foreach ($file in (Join-Path $releaseDir $installerName), $portableZip) {
        "$((Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash.ToLowerInvariant()) *$(Split-Path -Leaf $file)"
    }
    [System.IO.File]::WriteAllText((Join-Path $releaseDir 'SHA256SUMS.txt'), (($sums -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
    Get-ChildItem $releaseDir -File | Select-Object Name, Length | Format-Table | Out-Host
    Write-Host "[OK] release $Version is in $releaseDir; upload the files to GitHub release v$Version (not a pre-release)"
}
finally {
    Pop-Location
}

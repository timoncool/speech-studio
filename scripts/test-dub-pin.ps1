$ErrorActionPreference = 'Stop'
# Historical script name; both Cargo graphs must now resolve all engine crates inside Speech.
$dubNames = '^(dub[-_].*|acpp-server|drama)$'
$required = @{
    'speech-server' = 'dub-core:ort','dub-asr:cuda','acpp-server:langid','dub-llm',
        'dub-translate','dub-captions','dub-sep','dub-faces','drama','dev/dub-llm:test-support'
    'speech-engines' = @('acpp-server:langid')
    'speech-setup' = 'dub-llm','acpp-server:langid','dev/dub-core:ort','dev/dub-asr:cuda'
    'speech-sys' = 'dub-core'
    'speech-text' = 'dub-core:ort'
}

function Read-GraphJson([string]$text) {
    if ($PSVersionTable.PSVersion.Major -ge 7) {
        return ($text | ConvertFrom-Json -AsHashtable -Depth 100)
    }
    Add-Type -AssemblyName System.Web.Extensions
    $serializer = New-Object System.Web.Script.Serialization.JavaScriptSerializer
    $serializer.MaxJsonLength = [int]::MaxValue
    return $serializer.DeserializeObject($text)
}

function Read-CargoGraph([string]$manifest, [switch]$Declarations) {
    $options = @()
    if ($Declarations) { $options += '--no-deps' }
    $json = cargo metadata --locked --offline --format-version 1 --manifest-path $manifest @options
    $code = $LASTEXITCODE
    if ($code -ne 0) { throw "cargo metadata $manifest $options exited $code" }
    return Read-GraphJson ($json -join ' ')
}

function Read-PinPackages($graph, [string]$lockPath) {
    $resolved = [Collections.Generic.HashSet[string]]::new()
    foreach ($node in $graph['resolve']['nodes']) { [void]$resolved.Add($node['id']) }
    $servers = @($graph['packages'] | Where-Object { $_['name'] -ceq 'speech-server' })
    if ($servers.Count -ne 1 -or $servers[0]['source'] -or !$resolved.Contains($servers[0]['id'])) {
        throw "$lockPath expected one local speech-server"
    }
    $lock = Get-Content -Raw -Encoding utf8 -LiteralPath $lockPath
    $blocks = $lock -csplit '(?m)^\[\[package\]\]\s*$'
    $locked = foreach ($block in ($blocks | Select-Object -Skip 1)) {
        if ($block -cnotmatch '(?m)^name = "([^"]+)"\r?$') { throw "$lockPath missing package name" }
        $name = $Matches[1]
        if ($block -cnotmatch '(?m)^version = "([^"]+)"\r?$') { throw "$lockPath invalid package $name" }
        $version = $Matches[1]
        $source = $null
        if ($block -cmatch '(?m)^source = "([^"]+)"\r?$') { $source = $Matches[1] }
        if ($name -match $dubNames -or $name -eq 'ort' -or $source -match 'dub-studio') {
            @{ name = $name; version = $version; source = $source }
        }
    }
    $packages = foreach ($package in $graph['packages']) {
        $name = $package['name']
        if ($name -match $dubNames -or $name -eq 'ort' -or $package['source'] -match 'dub-studio') {
            if (!$resolved.Contains($package['id'])) { throw "$lockPath unresolved $($package['id'])" }
            @{ name = $name; version = $package['version']; source = $package['source']; id = $package['id'] }
        }
    }
    $clients = @{}
    foreach ($package in $graph['packages']) {
        $owner = $package['name']
        if ($required[$owner] -cnotcontains 'acpp-server:langid') { continue }
        $node = $graph['resolve']['nodes'] | Where-Object { $_['id'] -ceq $package['id'] }
        $clients[$owner] = @($node['deps'] | Where-Object { $_['name'] -ceq 'acpp_server' } |
            ForEach-Object { $_['pkg'] })
    }
    return @{ metadata = @($packages); lock = @($locked); serverId = $servers[0]['id']; clients = $clients }
}

function Assert-DubPin($data) {
    if ($data.root.serverId -cne $data.desktop.serverId) {
        throw 'Desktop does not use the workspace speech-server'
    }
    $direct = $data.direct
    foreach ($owner in $required.Keys) {
        foreach ($spec in $required[$owner]) {
            $key, $feature = $spec -split ':'
            $dependency = $direct["$owner/$key"]
            if (!$dependency -or ($feature -and $dependency.features -cnotcontains $feature)) {
                throw "Missing dependency or feature: $owner/$spec"
            }
        }
    }
    $names = @('ort')
    foreach ($key in $direct.Keys) {
        if ($key -match '/dub[-_]tcpp$') { throw "Retired dependency: $key" }
        $local = Join-Path (Get-Location) ("crates/" + ($key -split '/')[-1])
        if ($direct[$key].source -or $direct[$key].path -ne [IO.Path]::GetFullPath($local)) { throw "Wrong direct source: $key" }
        $names += ($key -split '/')[-1]
    }
    $identity = @{}
    $ids = @{}
    foreach ($label in 'root','desktop') {
        foreach ($kind in 'metadata','lock') {
            $seen = @{}
            foreach ($package in $data[$label][$kind]) {
                $name = $package['name']
                if ($name -match '^dub[-_]tcpp$') { throw "Retired package: $label $kind $name" }
                if ($seen.ContainsKey($name)) { throw "Duplicate $label $kind $name" }
                $seen[$name] = $true
                $source = $package['source']
                if ($name -ceq 'ort') {
                    if ($source -cne 'registry+https://github.com/rust-lang/crates.io-index') {
                        throw "Wrong ORT source: $label $kind"
                    }
                } elseif ($source) {
                    throw "Wrong resolved source: $label $kind $name"
                }
                $signature = "$name $($package['version']) $source"
                if ($label -eq 'root' -and $kind -eq 'metadata') {
                    $identity[$name] = $signature
                    $ids[$name] = $package['id']
                } elseif ($identity[$name] -cne $signature -or
                    ($kind -eq 'metadata' -and $ids[$name] -cne $package['id'])) {
                    throw "Package mismatch: $label $kind $name"
                }
            }
            foreach ($name in ($names + @($identity.Keys))) {
                if ($seen.Keys -cnotcontains $name) { throw "Missing package: $label $kind $name" }
            }
        }
        foreach ($owner in $required.Keys) {
            if ($required[$owner] -cnotcontains 'acpp-server:langid') { continue }
            $client = $data[$label]['clients'][$owner]
            if ($client.Count -ne 1 -or $client[0] -cne $ids['acpp-server']) {
                throw "Wrong resolved acpp-server: $label $owner"
            }
        }
    }
    return 'Speech-local'
}

function Assert-TreeRoot($lines, $code, $graph, $name) {
    Write-Host "LASTEXITCODE=$code"
    $lines | ForEach-Object { Write-Host $_ }
    $package = $graph.metadata | Where-Object { $_['name'] -ceq $name }
    $expected = "$name v$($package['version'])"
    if ($name -eq 'dub-core') {
        $expected += " ($((Resolve-Path crates/dub-core).Path))"
    }
    if ($code -ne 0 -or !$lines -or @($lines)[0] -cne $expected) {
        Write-Host "Expected root: $expected"
        return $false
    }
    return $true
}

Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    $declarations = Read-CargoGraph Cargo.toml -Declarations
    $direct = [hashtable]::new([StringComparer]::Ordinal)
    foreach ($package in $declarations['packages']) {
        foreach ($dep in $package['dependencies']) {
            $name = $dep['name']
            if ($name -notmatch $dubNames -and $dep['rename'] -notmatch $dubNames -and
                $dep['source'] -notmatch 'dub-studio') { continue }
            $kind = if ($dep['kind']) { "$($dep['kind'])/" }
            $key = "$($package['name'])/$kind$name"
            if ($dep['rename'] -or $direct.ContainsKey($key)) { throw "Alias or duplicate: $key" }
            $direct[$key] = @{ path = $dep['path']; source = $dep['source']; features = $dep['features'] }
        }
    }
    $data = @{
        direct = $direct
        root = Read-PinPackages (Read-CargoGraph Cargo.toml) Cargo.lock
        desktop = Read-PinPackages (Read-CargoGraph desktop/src-tauri/Cargo.toml) desktop/src-tauri/Cargo.lock
    }
    Write-Host "[OK] Both graphs: $(Assert-DubPin $data)"
    $baseline = $data | ConvertTo-Json -Depth 30 -Compress
    foreach ($case in 'external path','old desktop lock','missing dependency','two revisions','missing dev','different desktop client','retired dependency') {
        $copy = Read-GraphJson $baseline
        $changed = 'git+https://github.com/timoncool/dub-studio?rev=old'
        switch ($case) {
            'different desktop client' {
                $expectedError = 'Wrong resolved acpp-server: desktop speech-setup'
                $copy['desktop']['clients']['speech-setup'] = @($changed)
            }
            'external path' {
                $expectedError = 'Wrong direct source: speech-server/dub-core'
                $copy['direct']['speech-server/dub-core']['path'] = '../outside'
            }
            'old desktop lock' {
                $expectedError = 'Wrong resolved source: desktop lock *'
                foreach ($entry in $copy['desktop']['lock']) {
                    if ($entry['name'] -ne 'ort') { $entry['source'] = $changed }
                }
            }
            'missing dependency' {
                $expectedError = 'Missing dependency or feature: speech-engines/acpp-server:langid'
                [void]$copy['direct'].Remove('speech-engines/acpp-server')
            }
            'retired dependency' {
                $expectedError = 'Retired dependency: speech-setup/dub-tcpp'
                $copy['direct']['speech-setup/dub-tcpp'] = $copy['direct']['speech-setup/dub-llm']
            }
            'two revisions' {
                $expectedError = 'Duplicate root lock dub-core'
                $copy['root']['lock'] += @{ name = 'dub-core'; source = $changed; version = '0.0.0' }
            }
            'missing dev' {
                $expectedError = 'Missing dependency or feature: speech-server/dev/dub-llm:test-support'
                [void]$copy['direct'].Remove('speech-server/dev/dub-llm')
            }
        }
        try { $null = Assert-DubPin $copy }
        catch {
            if ($_.Exception.Message -cnotlike $expectedError) { throw }
            Write-Host "[OK] Rejected $case : $_"
            continue
        }
        throw "Accepted $case"
    }

    Write-Host 'cargo tree --locked --offline --manifest-path Cargo.toml -i dub-core'
    $lines = cargo tree --locked --offline --manifest-path Cargo.toml -i dub-core
    $rootCore = Assert-TreeRoot $lines $LASTEXITCODE $data.root dub-core
    Write-Host 'cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml -i dub-core'
    $lines = cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml -i dub-core
    $desktopCore = Assert-TreeRoot $lines $LASTEXITCODE $data.desktop dub-core
    Write-Host 'cargo tree --locked --offline --manifest-path Cargo.toml -i ort'
    $lines = cargo tree --locked --offline --manifest-path Cargo.toml -i ort
    $rootOrt = Assert-TreeRoot $lines $LASTEXITCODE $data.root ort
    Write-Host 'cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml -i ort'
    $lines = cargo tree --locked --offline --manifest-path desktop/src-tauri/Cargo.toml -i ort
    $desktopOrt = Assert-TreeRoot $lines $LASTEXITCODE $data.desktop ort
    if (!$rootCore -or !$desktopCore -or !$rootOrt -or !$desktopOrt) { throw 'cargo tree verification failed' }
}
finally {
    Pop-Location
}

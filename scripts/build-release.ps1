# Build release\v<version>\AI-Handoff-MCP-v<version>-win-x64.zip and test exactly that file.
#
#   1. unit tests of the server and the desktop app (skip with -SkipTests; CI runs them as own steps)
#   2. desktop app from Cargo.lock, server packages from package-lock.json, both in a clean folder
#   3. ZIP: only known files, same content after unpacking
#   4. the end-to-end tests on the unpacked ZIP
#
# Uses temporary folders and random ports. Nothing is uploaded, and packages of other versions in
# release\ are left alone.
param(
    [switch]$SkipTests
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Root = Split-Path -Parent $PSScriptRoot
$Version = (Get-Content -LiteralPath (Join-Path $Root 'package.json') -Raw | ConvertFrom-Json).version
$Name = "AI-Handoff-MCP-v$Version-win-x64"
$CargoManifest = Join-Path $Root 'desktop-rust/Cargo.toml'
$BuiltExe = Join-Path $Root 'desktop-rust/target/release/ai-handoff-mcp-app.exe'
$ExeName = 'AI-Handoff-MCP.exe'
$RootFiles = @(
    'package.json', 'package-lock.json', 'start.ps1', 'setup.ps1', '.env.example',
    'README.md', 'README.vi.md', 'GUIDE.en.md', 'HUONG-DAN.md', 'CHANGELOG.md', 'LICENSE', 'THIRD-PARTY-NOTICES.md'
)
$Npm = (Get-Command 'npm.cmd', 'npm' -ErrorAction SilentlyContinue | Select-Object -First 1).Source

function Invoke-Checked {
    param([string]$Label, [scriptblock]$Command)
    Write-Host "==> $Label" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "$Label failed with exit code $LASTEXITCODE" }
}

# Not Get-FileHash: Windows PowerShell does not find it when PowerShell 7 started this script, as on GitHub.
function Get-Sha256 {
    param([string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try { [System.BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
    finally { $stream.Dispose(); $sha.Dispose() }
}

# Relative path and SHA-256 of every file below a folder.
function Get-Manifest {
    param([string]$Folder)
    $base = (Get-Item -LiteralPath $Folder -Force).FullName.TrimEnd('\', '/')
    Get-ChildItem -LiteralPath $base -Recurse -File -Force | ForEach-Object {
        $rel = $_.FullName.Substring($base.Length + 1).Replace('\', '/')
        "$rel $(Get-Sha256 $_.FullName)"
    } | Sort-Object
}

$CargoVersion = [regex]::Match((Get-Content -LiteralPath $CargoManifest -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
if ($CargoVersion -ne $Version) {
    throw "package.json has version $Version but desktop-rust/Cargo.toml has $CargoVersion"
}
Write-Host "Building $Name from $Root" -ForegroundColor Green

# The tests must run with the same packages as the release: install them if one is missing or has another version.
$SamePackages = 'const at = process.argv[1]; try { const wanted = require(at + ''/package-lock.json'').packages; for (const name in wanted) if (name && !wanted[name].optional && require(at + ''/'' + name + ''/package.json'').version !== wanted[name].version) throw 0 } catch { process.exitCode = 1 }'
& node -e $SamePackages $Root
if ($LASTEXITCODE -ne 0) {
    Push-Location -LiteralPath $Root
    try { Invoke-Checked 'Installing server packages for the tests' { & $Npm ci --ignore-scripts --no-audit --no-fund } }
    finally { Pop-Location }
}
if (-not $SkipTests) {
    Invoke-Checked 'Server tests' { node (Join-Path $Root 'tests/verify.mjs') }
    Invoke-Checked 'Desktop app tests' { cargo test --locked --manifest-path $CargoManifest }
}
Invoke-Checked 'Building the desktop app' { cargo build --release --locked --manifest-path $CargoManifest }

$Work = Join-Path ([System.IO.Path]::GetTempPath()) "ahm-release-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
$Stage = Join-Path $Work "stage/$Name"
$Zip = Join-Path $Work "$Name.zip"
# A space and a non-ASCII letter in the path, as in many user folders.
$Unpacked = Join-Path $Work ('unpacked th' + [char]0x1EED)
try {
    New-Item -ItemType Directory -Path (Join-Path $Stage 'src') -Force | Out-Null
    Copy-Item -LiteralPath $BuiltExe -Destination (Join-Path $Stage $ExeName)
    Copy-Item -Path (Join-Path $Root 'src/*.mjs') -Destination (Join-Path $Stage 'src')
    foreach ($file in $RootFiles) {
        Copy-Item -LiteralPath (Join-Path $Root $file) -Destination (Join-Path $Stage $file)
    }
    Push-Location -LiteralPath $Stage
    try { Invoke-Checked 'Installing server packages from package-lock.json' { & $Npm ci --omit=dev --ignore-scripts --no-audit --no-fund } }
    finally { Pop-Location }

    Write-Host '==> Creating and checking the ZIP' -ForegroundColor Cyan
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($Stage, $Zip, [System.IO.Compression.CompressionLevel]::Optimal, $true)
    [System.IO.Compression.ZipFile]::ExtractToDirectory($Zip, $Unpacked)
    $Package = Join-Path $Unpacked $Name

    $unexpected = @(Get-ChildItem -LiteralPath $Package -Force | Where-Object { $_.Name -notin ($RootFiles + $ExeName + 'src' + 'node_modules') })
    $unexpected += @(Get-ChildItem -LiteralPath $Package -Recurse -Force | Where-Object {
        ($_.Name -like '.env*' -and $_.Name -ne '.env.example') -or $_.Name -like 'audit*.jsonl' -or $_.Name -like '*.log' -or $_.Name -in @('.git', 'hub.json', 'courier', '.ai-handoff-images')
    })
    if ($unexpected.Count -gt 0) { throw "Unexpected files in the package: $($unexpected.FullName -join ', ')" }
    foreach ($needed in @($ExeName, 'src/server.mjs', 'src/launcher.mjs', 'src/antigravity.mjs', 'node_modules/zod/package.json', 'node_modules/@modelcontextprotocol/sdk/package.json')) {
        if (-not (Test-Path -LiteralPath (Join-Path $Package $needed))) { throw "Missing in the package: $needed" }
    }
    $expected = @(Get-Manifest $Stage)
    if (Compare-Object $expected @(Get-Manifest $Package)) { throw 'The unpacked files differ from the packed ones' }
    Write-Host "    $($expected.Count) files, unpacked copy is identical"

    $window = @(if ($env:OS -eq 'Windows_NT') { '--window' })
    Invoke-Checked 'End-to-end tests on the unpacked package' { node (Join-Path $Root 'tests/integration.mjs') --package $Package @window }

    $ReleaseDir = Join-Path $Root "release/v$Version"
    New-Item -ItemType Directory -Path $ReleaseDir -Force | Out-Null
    $ZipPath = Join-Path $ReleaseDir "$Name.zip"
    Copy-Item -LiteralPath $Zip -Destination $ZipPath -Force
    $Hash = Get-Sha256 $ZipPath
    [System.IO.File]::WriteAllText((Join-Path $ReleaseDir 'SHA256SUMS.txt'), "$Hash  $Name.zip`n")
    Write-Host "==> $ZipPath ($((Get-Item -LiteralPath $ZipPath).Length) bytes)" -ForegroundColor Green
    Write-Host "==> SHA-256 $Hash" -ForegroundColor Green
} finally {
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
}

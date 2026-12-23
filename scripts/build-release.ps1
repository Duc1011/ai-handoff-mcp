param(
    [string]$Version = "1.0.0",
    [switch]$SkipTests
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

if ([string]::IsNullOrWhiteSpace($Version) -or ($Version -match '[\\/:*?"<>|]')) {
    throw "Invalid version string: '$Version'"
}

$Root = Split-Path -Parent $PSScriptRoot
$FolderName = "AI-Handoff-MCP-v$Version-win-x64"
$ZipName = "$FolderName.zip"
$ReleaseDir = Join-Path $Root "release"
$ZipPath = Join-Path $ReleaseDir $ZipName
$SumsPath = Join-Path $ReleaseDir "SHA256SUMS.txt"
$CargoManifest = Join-Path $Root "desktop-rust\Cargo.toml"
$BuiltExe = Join-Path $Root "desktop-rust\target\release\ai-handoff-mcp-app.exe"
$StageRoot = Join-Path $env:TEMP "ai-handoff-mcp-release-$Version"
$StageDir = Join-Path $StageRoot $FolderName

function Invoke-Checked {
    param(
        [string]$Label,
        [scriptblock]$Command
    )
    Write-Host "==> $Label" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$Label failed with exit code $LASTEXITCODE"
    }
}

Write-Host "Building release package $FolderName from $Root" -ForegroundColor Green

if (-not $SkipTests) {
    $VerifyScript = Join-Path $Root "tests\verify.mjs"
    Invoke-Checked -Label "Running Node verification suite" -Command { node $VerifyScript }
    Invoke-Checked -Label "Running Rust unit tests" -Command { cargo test --offline --manifest-path $CargoManifest }
} else {
    Write-Host "==> Skipping tests (-SkipTests)" -ForegroundColor Yellow
}

Invoke-Checked -Label "Building Rust release binary" -Command { cargo build --release --offline --manifest-path $CargoManifest }

if (-not (Test-Path -LiteralPath $BuiltExe)) {
    throw "Expected release binary not found: $BuiltExe"
}

try {
    if (Test-Path -LiteralPath $StageRoot) {
        Remove-Item -LiteralPath $StageRoot -Recurse -Force
    }
    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null

    Write-Host "==> Staging files into $StageDir" -ForegroundColor Cyan

    # 1. Desktop executable (renamed)
    Copy-Item -LiteralPath $BuiltExe -Destination (Join-Path $StageDir "AI-Handoff-MCP.exe") -Force

    # 2. Backend ESM modules (src/*.mjs only)
    $StageSrc = Join-Path $StageDir "src"
    New-Item -ItemType Directory -Path $StageSrc -Force | Out-Null
    $MjsFiles = Get-ChildItem -Path (Join-Path $Root "src") -Filter "*.mjs" -File
    if (-not $MjsFiles -or $MjsFiles.Count -eq 0) {
        throw "No .mjs files found in $(Join-Path $Root 'src')"
    }
    foreach ($file in $MjsFiles) {
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $StageSrc $file.Name) -Force
    }

    # 3. Explicitly allowlisted root files
    $RootFiles = @(
        "package.json",
        "package-lock.json",
        "start.ps1",
        "setup.ps1",
        ".env.example",
        "README.md",
        "HUONG-DAN.md",
        "LICENSE",
        "CHANGELOG.md"
    )
    foreach ($rel in $RootFiles) {
        $srcPath = Join-Path $Root $rel
        if (-not (Test-Path -LiteralPath $srcPath)) {
            throw "Required release file missing: $srcPath"
        }
        Copy-Item -LiteralPath $srcPath -Destination (Join-Path $StageDir $rel) -Force
    }

    # 4. Production node_modules (package.json has zero devDependencies)
    $SrcNodeModules = Join-Path $Root "node_modules"
    if (-not (Test-Path -LiteralPath $SrcNodeModules)) {
        throw "node_modules not found: $SrcNodeModules (run npm ci first)"
    }
    Copy-Item -LiteralPath $SrcNodeModules -Destination (Join-Path $StageDir "node_modules") -Recurse -Force

    # 5. Guard against accidental forbidden artifacts inside staging directory
    $TopLevelForbiddenDirs = @("data", "desktop-rust", "bin", "tests", "release", ".git")
    $TopHits = Get-ChildItem -LiteralPath $StageDir -Force | Where-Object {
        $_.PSIsContainer -and ($_.Name -in $TopLevelForbiddenDirs -or $_.Name -like "*WebView2*")
    }
    $DeepHits = Get-ChildItem -LiteralPath $StageDir -Recurse -Force | Where-Object {
        ($_.Name -eq ".env") -or
        ($_.Name -like ".env.*" -and $_.Name -ne ".env.example") -or
        ($_.Name -like "*cloudflared*") -or
        ($_.Name -like "*WebView2*") -or
        ($_.Name -eq "manager.mjs") -or
        ($_.Name -eq "manager-ui.mjs") -or
        ($_.Name -eq ".git")
    }
    $ForbiddenChecks = @(@($TopHits) + @($DeepHits) | Where-Object { $null -ne $_ })
    if ($ForbiddenChecks.Count -gt 0) {
        $bad = ($ForbiddenChecks | ForEach-Object { $_.FullName }) -join ", "
        throw "Forbidden file(s)/folder(s) detected in staging directory: $bad"
    }

    # 6. Create release archive and SHA-256 checksum
    New-Item -ItemType Directory -Path $ReleaseDir -Force | Out-Null
    if (Test-Path -LiteralPath $ZipPath) {
        Remove-Item -LiteralPath $ZipPath -Force
    }

    Write-Host "==> Compressing to $ZipPath" -ForegroundColor Cyan
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $StageDir,
        $ZipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $true
    )

    $Hash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($SumsPath, "$Hash  $ZipName`n", $Utf8NoBom)

    $ZipInfo = Get-Item -LiteralPath $ZipPath
    $SizeMB = [Math]::Round($ZipInfo.Length / 1MB, 2)
    Write-Host "==> Done: $ZipPath ($($ZipInfo.Length) bytes / $SizeMB MB)" -ForegroundColor Green
    Write-Host "==> SHA-256: $Hash" -ForegroundColor Green
    Write-Host "==> Checksums written to $SumsPath" -ForegroundColor Green
} finally {
    if (Test-Path -LiteralPath $StageRoot) {
        Remove-Item -LiteralPath $StageRoot -Recurse -Force
    }
}

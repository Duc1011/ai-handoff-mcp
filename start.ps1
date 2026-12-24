$ErrorActionPreference = 'Continue'

# Thiết lập UTF-8 cho console trên Windows PowerShell 5.1
try {
    $null = & chcp 65001 2>$null
} catch {}
try {
    [Console]::InputEncoding = [System.Text.Encoding]::UTF8
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
    $OutputEncoding = [System.Text.Encoding]::UTF8
} catch {}

$ScriptRoot = $PSScriptRoot
$MinNodeVersion = [version]'20.12.0'

function Refresh-SessionPath {
    $machinePath = [System.Environment]::GetEnvironmentVariable('Path', 'Machine')
    $userPath = [System.Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @()
    if ($machinePath) { $parts += $machinePath }
    if ($userPath) { $parts += $userPath }
    if ($parts.Count -gt 0) {
        $env:Path = ($parts -join ';')
    }
}

function Get-NodeInfo {
    $nodeCmd = Get-Command node -ErrorAction SilentlyContinue
    if (-not $nodeCmd) {
        return $null
    }
    try {
        $rawVer = (& $nodeCmd.Source -e "console.log(process.versions.node)" 2>$null | Select-Object -First 1)
        if (-not $rawVer) {
            return $null
        }
        $cleanVer = ($rawVer.ToString().Trim() -replace '^v', '' -replace '-.*$', '')
        $parsed = [version]$cleanVer
        return @{
            Path = $nodeCmd.Source
            Version = $parsed
            Raw = $rawVer.ToString().Trim()
        }
    } catch {
        return $null
    }
}

Write-Host ''
Write-Host '=== AI Handoff MCP Launcher ===' -ForegroundColor Cyan

# 1. Kiểm tra Node.js >= 20.12
$nodeInfo = Get-NodeInfo
if (-not $nodeInfo -or $nodeInfo.Version -lt $MinNodeVersion) {
    if (-not $nodeInfo) {
        Write-Host '[!] Không tìm thấy Node.js trên máy.' -ForegroundColor Yellow
    } else {
        Write-Host ("[!] Phiên bản Node.js hiện tại ({0}) quá cũ. Cần Node.js >= {1}." -f $nodeInfo.Raw, $MinNodeVersion.ToString()) -ForegroundColor Yellow
    }

    $wingetCmd = Get-Command winget -ErrorAction SilentlyContinue
    if ($wingetCmd) {
        $isYes = $args -contains '--yes' -or $args -contains '-y'
        $shouldInstall = $false
        if ($isYes) {
            $shouldInstall = $true
        } else {
            try {
                $reply = Read-Host 'Bạn có muốn tự động cài Node.js LTS bằng winget không? [Y/n]'
                if ([string]::IsNullOrWhiteSpace($reply) -or $reply.Trim().ToLower().StartsWith('y')) {
                    $shouldInstall = $true
                }
            } catch {
                $shouldInstall = $false
            }
        }

        if ($shouldInstall) {
            Write-Host '[*] Đang cài đặt OpenJS.NodeJS.LTS qua winget...' -ForegroundColor Cyan
            & $wingetCmd.Source install -e --id OpenJS.NodeJS.LTS --accept-package-agreements --accept-source-agreements
            if ($LASTEXITCODE -ne 0) {
                Write-Host ("[x] Cài đặt Node.js bằng winget thất bại (mã lỗi {0})." -f $LASTEXITCODE) -ForegroundColor Red
                Write-Host '    Vui lòng cài thủ công tại: https://nodejs.org/' -ForegroundColor Yellow
                exit 1
            }
            Refresh-SessionPath
            $nodeInfo = Get-NodeInfo
        }
    } else {
        Write-Host '[!] Không tìm thấy winget để tự động cài đặt.' -ForegroundColor Yellow
    }

    if (-not $nodeInfo -or $nodeInfo.Version -lt $MinNodeVersion) {
        Write-Host '[x] Cần Node.js >= 20.12.0 để chạy công cụ này.' -ForegroundColor Red
        Write-Host '    Tải bản LTS tại: https://nodejs.org/' -ForegroundColor Yellow
        exit 1
    }
}

# 2. Kiểm tra thư viện @modelcontextprotocol/sdk
$sdkPath = Join-Path $ScriptRoot 'node_modules\@modelcontextprotocol\sdk'
if (-not (Test-Path -LiteralPath $sdkPath)) {
    $npmCmd = Get-Command npm -ErrorAction SilentlyContinue
    if (-not $npmCmd) {
        Write-Host '[x] Không tìm thấy npm. Hãy cài lại Node.js LTS từ https://nodejs.org/' -ForegroundColor Red
        exit 1
    }
    Write-Host '[*] Chưa có node_modules\@modelcontextprotocol\sdk. Đang chạy npm ci --omit=dev...' -ForegroundColor Cyan
    Push-Location -LiteralPath $ScriptRoot
    try {
        & $npmCmd.Source ci --omit=dev --ignore-scripts
        if ($LASTEXITCODE -ne 0) {
            Write-Host ("[x] npm ci thất bại (mã lỗi {0})." -f $LASTEXITCODE) -ForegroundColor Red
            exit $LASTEXITCODE
        }
    } finally {
        Pop-Location
    }
}

# 3. Chạy src\launcher.mjs
$launcherPath = Join-Path $ScriptRoot 'src\launcher.mjs'
if (-not (Test-Path -LiteralPath $launcherPath)) {
    Write-Host ("[x] Không tìm thấy file: {0}" -f $launcherPath) -ForegroundColor Red
    exit 1
}

& $nodeInfo.Path $launcherPath @args
exit $LASTEXITCODE

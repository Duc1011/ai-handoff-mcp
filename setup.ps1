$ErrorActionPreference = 'Continue'

try {
    $null = & chcp 65001 2>$null
} catch {}
try {
    [Console]::InputEncoding = [System.Text.Encoding]::UTF8
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
    $OutputEncoding = [System.Text.Encoding]::UTF8
} catch {}

$startScript = Join-Path $PSScriptRoot 'start.ps1'
if (-not (Test-Path -LiteralPath $startScript)) {
    Write-Host ("[x] Không tìm thấy file: {0}" -f $startScript) -ForegroundColor Red
    exit 1
}

& $startScript --setup @args
exit $LASTEXITCODE

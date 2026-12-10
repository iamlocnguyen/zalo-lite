<#
.SYNOPSIS
    One-click environment setup, build, and Desktop shortcut installer for Zalo Lite.
#>
$ErrorActionPreference = "Stop"

$ProjectRoot = Split-Path -Parent $PSScriptRoot
Set-Location $ProjectRoot

Write-Host "=========================================" -ForegroundColor Cyan
Write-Host "      ZALO LITE - 1-CLICK INSTALLER      " -ForegroundColor Cyan
Write-Host "=========================================" -ForegroundColor Cyan
Write-Host "Thu muc du an: $ProjectRoot"

# 1. Check Node.js (>= 22)
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue
if (-not $nodeCmd) {
    Write-Host "[!] Chua tim thay Node.js. Dang tu dong cai Node.js LTS qua winget..." -ForegroundColor Yellow
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        winget install --id OpenJS.NodeJS.LTS -e --accept-package-agreements --accept-source-agreements
        $env:Path = [System.Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [System.Environment]::GetEnvironmentVariable("Path", "User")
    } else {
        Write-Host "[X] Khong tim thay winget. Vui long cai Node.js >= 22 tu https://nodejs.org roi chay lai." -ForegroundColor Red
        exit 1
    }
}
$nodeVer = (node -v).Trim()
Write-Host "[OK] Node.js: $nodeVer" -ForegroundColor Green

# 2. Install Node.js dependencies
Write-Host "`n[1/3] Dang cai dat thu vien Node.js (npm install)..." -ForegroundColor Cyan
npm install
if ($LASTEXITCODE -ne 0) {
    Write-Host "[X] npm install that bai." -ForegroundColor Red
    exit 1
}
Write-Host "[OK] Da cai dat xong node_modules." -ForegroundColor Green

# 3. Build Rust Native GUI if binary does not exist yet
$ExePath = Join-Path $ProjectRoot "native\target\release\zalo-lite-native.exe"
if (-not (Test-Path $ExePath)) {
    $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargoCmd) {
        Write-Host "[!] Chua tim thay Rust (cargo). Dang tu dong cai Rustup qua winget..." -ForegroundColor Yellow
        if (Get-Command winget -ErrorAction SilentlyContinue) {
            winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements
            $env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
        } else {
            Write-Host "[X] Vui long cai Rust tu https://rustup.rs roi chay lai." -ForegroundColor Red
            exit 1
        }
    }
    Write-Host "`n[2/3] Dang bien dich Zalo Lite Native (lan dau mat ~1-2 phut)..." -ForegroundColor Cyan
    Push-Location (Join-Path $ProjectRoot "native")
    cargo build --release
    $buildCode = $LASTEXITCODE
    Pop-Location
    if ($buildCode -ne 0 -or -not (Test-Path $ExePath)) {
        Write-Host "[X] Bien dich Rust that bai." -ForegroundColor Red
        exit 1
    }
    Write-Host "[OK] Bien dich thanh cong!" -ForegroundColor Green
} else {
    Write-Host "`n[2/3] Da co san ban build Zalo Lite Native." -ForegroundColor Green
}

# 4. Create Desktop Shortcut (.lnk) with embedded Zalo Blue icon
Write-Host "`n[3/3] Dang tao shortcut Zalo Lite ra man hinh Desktop..." -ForegroundColor Cyan
$DesktopDir = [Environment]::GetFolderPath("Desktop")
$ShortcutPath = Join-Path $DesktopDir "Zalo Lite.lnk"

$WshShell = New-Object -ComObject WScript.Shell
$Shortcut = $WshShell.CreateShortcut($ShortcutPath)
$Shortcut.TargetPath = $ExePath
$Shortcut.WorkingDirectory = $ProjectRoot
$Shortcut.IconLocation = "$ExePath,0"
$Shortcut.Description = "Zalo Lite - Ultra-lightweight Windows Zalo client"
$Shortcut.Save()

Write-Host "[OK] Da tao shortcut tai: $ShortcutPath" -ForegroundColor Green
Write-Host "`n=========================================" -ForegroundColor Cyan
Write-Host "  CAI DAT HOAN TAT! Ban co the mo Zalo Lite tu Desktop." -ForegroundColor Green
Write-Host "=========================================" -ForegroundColor Cyan

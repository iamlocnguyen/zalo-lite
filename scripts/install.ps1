<#
.SYNOPSIS
    Self-contained 1-click installer for Zalo Lite (100% Pure Rust v0.3.0, 0 Node.js).
    Keeps the portable Rust and MinGW toolchains inside <ProjectRoot>\.runtime\ (if building from source),
    while storing user data (chat.db, session.enc) safely in %LOCALAPPDATA%\ZaloLite on drive C.
#>
$ErrorActionPreference = "Stop"

$ProjectRoot  = Split-Path -Parent $PSScriptRoot
$RuntimeDir   = Join-Path $ProjectRoot ".runtime"
$RustupHome   = Join-Path $RuntimeDir "rustup"
$CargoHome    = Join-Path $RuntimeDir "cargo"
$LocalCargoBin = Join-Path $CargoHome "bin"
$LocalCargoExe = Join-Path $LocalCargoBin "cargo.exe"
$MingwRoot     = Join-Path $RuntimeDir "mingw"
$MingwBin      = Join-Path $MingwRoot "mingw64\bin"
$ExeDir       = Join-Path $ProjectRoot "native\target\release"
$ExePath      = Join-Path $ExeDir "zalo-lite-native.exe"

Set-Location $ProjectRoot
New-Item -ItemType Directory -Force -Path $RuntimeDir | Out-Null

Write-Host "=========================================" -ForegroundColor Cyan
Write-Host "  ZALO LITE - 100% RUST PORTABLE SETUP   " -ForegroundColor Cyan
Write-Host "=========================================" -ForegroundColor Cyan
Write-Host "Thu muc du an : $ProjectRoot"
Write-Host "Moi truong    : $RuntimeDir (khong dung Node.js)"
Write-Host "Du lieu chat  : $env:LOCALAPPDATA\ZaloLite"

# 1. Build Rust Native binary if missing, using portable tools under .runtime\
if (-not (Test-Path $ExePath)) {
    $env:RUSTUP_HOME = $RustupHome
    $env:CARGO_HOME  = $CargoHome

    if (-not (Test-Path $LocalCargoExe)) {
        Write-Host "`n[1/3] Dang tai Rust portable vao .runtime\ (khong cai vao he thong)..." -ForegroundColor Cyan
        $rustupExe = Join-Path $RuntimeDir "rustup-init.exe"
        try {
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
            Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile $rustupExe -UseBasicParsing
            & $rustupExe -y --no-modify-path --default-toolchain stable-x86_64-pc-windows-gnu
            Remove-Item -Force $rustupExe -ErrorAction SilentlyContinue
        } catch {
            Write-Host "[X] Khong tai duoc Rust portable: $($_.Exception.Message)" -ForegroundColor Red
            exit 1
        }
    }

    # The windows-gnu Rust target still needs MinGW's assembler/binutils and C compiler.
    $MingwRequired = @("gcc.exe", "as.exe", "dlltool.exe")
    $MingwMissing = $MingwRequired | Where-Object { -not (Test-Path (Join-Path $MingwBin $_)) }
    if ($MingwMissing) {
        $Winget = Get-Command winget.exe -ErrorAction SilentlyContinue
        if (-not $Winget) {
            Write-Host "[X] Thieu MinGW-w64 va khong tim thay winget de tai bo cong cu." -ForegroundColor Red
            Write-Host "    Cai WinGet (App Installer), sau do chay lai Install-ZaloLite.bat." -ForegroundColor Yellow
            exit 1
        }

        $DownloadDir = Join-Path $RuntimeDir "mingw-download"
        New-Item -ItemType Directory -Force -Path $DownloadDir | Out-Null
        Write-Host "`n[1/3] Dang tai MinGW-w64 portable (co the hon 250 MB)..." -ForegroundColor Cyan
        & $Winget.Source download --id "BrechtSanders.WinLibs.POSIX.MSVCRT" --exact --architecture x64 --source winget --download-directory $DownloadDir --accept-package-agreements --accept-source-agreements --disable-interactivity
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[X] Khong tai duoc MinGW-w64 qua winget." -ForegroundColor Red
            exit 1
        }

        $MingwArchive = Get-ChildItem -LiteralPath $DownloadDir -Filter "*.zip" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if (-not $MingwArchive) {
            Write-Host "[X] Winget khong tao duoc file ZIP MinGW-w64." -ForegroundColor Red
            exit 1
        }

        New-Item -ItemType Directory -Force -Path $MingwRoot | Out-Null
        Expand-Archive -LiteralPath $MingwArchive.FullName -DestinationPath $MingwRoot -Force
        $MingwMissing = $MingwRequired | Where-Object { -not (Test-Path (Join-Path $MingwBin $_)) }
        if ($MingwMissing) {
            Write-Host "[X] Bo MinGW-w64 tai ve khong day du: $($MingwMissing -join ', ')" -ForegroundColor Red
            exit 1
        }
        Remove-Item -LiteralPath $DownloadDir -Recurse -Force
    }

    if (-not (Test-Path $LocalCargoExe)) {
        Write-Host "[X] Khong tim thay $LocalCargoExe sau khi cai dat." -ForegroundColor Red
        exit 1
    }

    $env:Path = "$MingwBin;$LocalCargoBin;$env:Path"
    Write-Host "`n[2/3] Dang bien dich Zalo Lite 100% Rust (lan dau mat vai phut)..." -ForegroundColor Cyan
    Push-Location (Join-Path $ProjectRoot "native")
    & $LocalCargoExe build --release
    $buildCode = $LASTEXITCODE
    Pop-Location
    if ($buildCode -ne 0 -or -not (Test-Path $ExePath)) {
        Write-Host "[X] Bien dich Rust that bai." -ForegroundColor Red
        exit 1
    }
    Write-Host "[OK] Bien dich thanh cong!" -ForegroundColor Green
} else {
    Write-Host "`n[2/3] Da co san ban build Zalo Lite 100% Rust: $ExePath" -ForegroundColor Green
}

# 2. Create/Replace Desktop Shortcut (.lnk) with embedded Zalo Blue icon
Write-Host "`n[3/3] Dang tao shortcut Zalo Lite ra man hinh Desktop..." -ForegroundColor Cyan
$DesktopDir   = [Environment]::GetFolderPath("Desktop")
$ShortcutPath = Join-Path $DesktopDir "Zalo Lite.lnk"
if (Test-Path $ShortcutPath) {
    Remove-Item -Force $ShortcutPath
}

$WshShell = New-Object -ComObject WScript.Shell
$Shortcut = $WshShell.CreateShortcut($ShortcutPath)
$Shortcut.TargetPath       = $ExePath
$Shortcut.WorkingDirectory = $ExeDir
$Shortcut.IconLocation     = "$ExePath,0"
$Shortcut.Description      = "Zalo Lite (100% Pure Rust, 0 Node.js)"
$Shortcut.Save()

Write-Host "[OK] Da tao shortcut tai: $ShortcutPath" -ForegroundColor Green
Write-Host "`n=========================================" -ForegroundColor Cyan
Write-Host "  HOAN TAT! 100% Pure Rust (0 Node.js)   " -ForegroundColor Green
Write-Host "=========================================" -ForegroundColor Cyan

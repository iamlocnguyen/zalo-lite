<#
.SYNOPSIS
    Self-contained 1-click installer for Zalo Lite.
    Installs portable Node.js (and Rust if needed) directly inside <ProjectRoot>\.runtime\
    so the entire environment stays cleanly inside the project folder, then creates a Desktop shortcut.
#>
$ErrorActionPreference = "Stop"

$ProjectRoot = Split-Path -Parent $PSScriptRoot
$RuntimeDir  = Join-Path $ProjectRoot ".runtime"
$LocalNodeDir = Join-Path $RuntimeDir "node"
$LocalNodeExe = Join-Path $LocalNodeDir "node.exe"
$LocalNpmCmd  = Join-Path $LocalNodeDir "npm.cmd"
$NodePortableVersion = "v22.14.0"

Set-Location $ProjectRoot
New-Item -ItemType Directory -Force -Path $RuntimeDir | Out-Null

Write-Host "=========================================" -ForegroundColor Cyan
Write-Host "   ZALO LITE - PORTABLE 1-CLICK SETUP    " -ForegroundColor Cyan
Write-Host "=========================================" -ForegroundColor Cyan
Write-Host "Thu muc du an : $ProjectRoot"
Write-Host "Moi truong    : $RuntimeDir"

# 1. Ensure portable Node.js inside <ProjectRoot>\.runtime\node\
$UseNodeExe = $null
$UseNpmCmd  = $null

if (Test-Path $LocalNodeExe) {
    $UseNodeExe = $LocalNodeExe
    $UseNpmCmd  = $LocalNpmCmd
    Write-Host "[OK] Dung Node.js cuc bo: $(& $UseNodeExe -v)" -ForegroundColor Green
} else {
    Write-Host "`n[1/4] Dang tai Node.js portable ($NodePortableVersion) vao .runtime\node\..." -ForegroundColor Cyan
    $zipName = "node-$NodePortableVersion-win-x64.zip"
    $zipUrl  = "https://nodejs.org/dist/$NodePortableVersion/$zipName"
    $zipPath = Join-Path $RuntimeDir $zipName
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $zipUrl -OutFile $zipPath -UseBasicParsing
        Expand-Archive -Path $zipPath -DestinationPath $RuntimeDir -Force
        $extractedDir = Join-Path $RuntimeDir "node-$NodePortableVersion-win-x64"
        if (Test-Path $LocalNodeDir) { Remove-Item -Recurse -Force $LocalNodeDir }
        Move-Item -Path $extractedDir -Destination $LocalNodeDir
        Remove-Item -Force $zipPath -ErrorAction SilentlyContinue
        $UseNodeExe = $LocalNodeExe
        $UseNpmCmd  = $LocalNpmCmd
        Write-Host "[OK] Da cai Node.js cuc bo: $(& $UseNodeExe -v)" -ForegroundColor Green
    } catch {
        Write-Host "[!] Khong tai duoc Node portable ($($_.Exception.Message)). Thu dung Node he thong..." -ForegroundColor Yellow
        $sysNode = Get-Command node -ErrorAction SilentlyContinue
        if (-not $sysNode) {
            Write-Host "[X] Khong co Node.js cuc bo lan he thong. Kiem tra mang va chay lai." -ForegroundColor Red
            exit 1
        }
        $UseNodeExe = $sysNode.Source
        $UseNpmCmd  = (Get-Command npm.cmd -ErrorAction SilentlyContinue).Source
    }
}

$env:Path = "$LocalNodeDir;$env:Path"

# 2. Install Node.js dependencies inside <ProjectRoot>\node_modules\
Write-Host "`n[2/4] Dang cai thu vien Node.js trong thu muc du an (npm install)..." -ForegroundColor Cyan
& $UseNpmCmd install
if ($LASTEXITCODE -ne 0) {
    Write-Host "[X] npm install that bai." -ForegroundColor Red
    exit 1
}
Write-Host "[OK] Da cai dat xong node_modules." -ForegroundColor Green

# 3. Build Rust Native GUI if binary does not exist yet (keep Rust inside .runtime if installing)
$ExePath = Join-Path $ProjectRoot "native\target\release\zalo-lite-native.exe"
if (-not (Test-Path $ExePath)) {
    $LocalCargoBin = Join-Path $RuntimeDir "cargo\bin"
    $env:RUSTUP_HOME = Join-Path $RuntimeDir "rustup"
    $env:CARGO_HOME  = Join-Path $RuntimeDir "cargo"
    if (Test-Path $LocalCargoBin) { $env:Path = "$LocalCargoBin;$env:Path" }

    $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargoCmd) {
        Write-Host "[!] Chua co Rust (cargo). Dang tai rustup-init vao .runtime\..." -ForegroundColor Yellow
        $rustupExe = Join-Path $RuntimeDir "rustup-init.exe"
        Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile $rustupExe -UseBasicParsing
        & $rustupExe -y --no-modify-path --default-toolchain stable-x86_64-pc-windows-gnu
        Remove-Item -Force $rustupExe -ErrorAction SilentlyContinue
        $env:Path = "$LocalCargoBin;$env:Path"
    }

    Write-Host "`n[3/4] Dang bien dich Zalo Lite Native (lan dau mat ~1-2 phut)..." -ForegroundColor Cyan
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
    Write-Host "`n[3/4] Da co san ban build Zalo Lite Native." -ForegroundColor Green
}

# 4. Create Desktop Shortcut (.lnk) with embedded Zalo Blue icon
Write-Host "`n[4/4] Dang tao shortcut Zalo Lite ra man hinh Desktop..." -ForegroundColor Cyan
$DesktopDir = [Environment]::GetFolderPath("Desktop")
$ShortcutPath = Join-Path $DesktopDir "Zalo Lite.lnk"

$WshShell = New-Object -ComObject WScript.Shell
$Shortcut = $WshShell.CreateShortcut($ShortcutPath)
$Shortcut.TargetPath = $ExePath
$Shortcut.WorkingDirectory = $ProjectRoot
$Shortcut.IconLocation = "$ExePath,0"
$Shortcut.Description = "Zalo Lite"
$Shortcut.Save()

Write-Host "[OK] Da tao shortcut tai: $ShortcutPath" -ForegroundColor Green
Write-Host "`n=========================================" -ForegroundColor Cyan
Write-Host "  HOAN TAT! Moi truong da nam gon trong $RuntimeDir" -ForegroundColor Green
Write-Host "=========================================" -ForegroundColor Cyan

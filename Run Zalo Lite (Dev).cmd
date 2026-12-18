@echo off
setlocal
cd /d "%~dp0native"

echo [1/3] Checking Rust code...
cargo check
if errorlevel 1 (
    echo.
    echo [ERROR] Code co loi bien dich. Nhan phim bat ky de dong...
    pause >nul
    exit /b 1
)

echo [2/3] Closing running ZaloLite.exe (if any)...
powershell -NoProfile -ExecutionPolicy Bypass -Command "$procs = Get-Process -Name 'ZaloLite' -ErrorAction SilentlyContinue; if ($procs) { $q = [char]34; $cs = 'using System; using System.Runtime.InteropServices; public static class ZaloTrayWin { [DllImport(' + $q + 'user32.dll' + $q + ', CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t); [DllImport(' + $q + 'user32.dll' + $q + ')] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l); }'; Add-Type -TypeDefinition $cs; $h = [ZaloTrayWin]::FindWindowW('ZaloLiteTrayWindowClass', 'Zalo Lite Tray'); if ($h -ne [IntPtr]::Zero) { [void][ZaloTrayWin]::PostMessageW($h, 0x8005, [IntPtr]::Zero, [IntPtr]::Zero) }; foreach ($p in $procs) { if (-not $p.WaitForExit(3000)) { Stop-Process -InputObject $p -Force -ErrorAction SilentlyContinue } } }"

echo [3/3] Building and running current code (dev)...
cargo run
if errorlevel 1 (
    echo.
    echo [ERROR] Khoi chay that bai. Nhan phim bat ky de dong...
    pause >nul
    exit /b 1
)

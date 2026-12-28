[CmdletBinding(SupportsShouldProcess)]
param()

$ErrorActionPreference = 'Stop'
$oldPath = $env:Path
$oldHome = $env:CARGO_HOME
Push-Location -LiteralPath $PSScriptRoot
try {
    if (!(Get-Command rc.exe -ErrorAction SilentlyContinue)) {
        $sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\rc.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName | Select-Object -Last 1
        if (!$sdk) { throw 'Install the Windows SDK or run from Developer PowerShell.' }
        $env:Path = "$($sdk.DirectoryName);$env:Path"
    }

    # Keep registry settings local to the build unless CARGO_HOME is explicit.
    if (!$oldHome) {
        $env:CARGO_HOME = Join-Path $PSScriptRoot 'target\cargo-home'
    }
    # Build separately because Windows locks the running executable.
    cargo build --locked --release -p luma-windows --target-dir target\restart
    if ($LASTEXITCODE) { throw 'Build failed. Luma was left running if already open.' }

    $new = Get-Item target\restart\release\Luma.exe
    $exe = Join-Path $PSScriptRoot 'target\release\Luma.exe'
    $running = Get-Process Luma -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $exe -and $_.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId }

    if ($running -and !('LumaLauncher' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class LumaLauncher {
    delegate bool Callback(IntPtr hwnd, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumThreadWindows(int id, Callback cb, IntPtr data);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern int GetClassName(IntPtr hwnd, StringBuilder name, int size);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);

    public static IntPtr FindSettings(int thread) {
        IntPtr found = IntPtr.Zero;
        EnumThreadWindows(thread, (hwnd, data) => {
            var name = new StringBuilder(256);
            GetClassName(hwnd, name, name.Capacity);
            if (name.ToString() != "Luma.Capture.Settings.1") return true;
            found = hwnd;
            return false;
        }, IntPtr.Zero);
        return found;
    }
    // WM_COMMAND with the tray's QUIT command from apps/windows/src/settings.rs.
    public static bool Quit(IntPtr hwnd) {
        return PostMessage(hwnd, 0x0111, (IntPtr)104, IntPtr.Zero);
    }
}
'@
    }
    foreach ($app in $running) {
        $window = [IntPtr]::Zero
        foreach ($thread in $app.Threads) {
            $window = [LumaLauncher]::FindSettings($thread.Id)
            if ($window -ne [IntPtr]::Zero) { break }
        }
        if ($window -eq [IntPtr]::Zero) { throw 'Cannot find the Luma settings window. Exit Luma from the tray and retry.' }
        if ($PSCmdlet.ShouldProcess("Luma PID $($app.Id)", 'Exit')) {
            if (![LumaLauncher]::Quit($window) -or !$app.WaitForExit(5000)) {
                throw 'Luma is busy. Exit it from the tray and retry.'
            }
        }
    }
    if ($PSCmdlet.ShouldProcess($exe, 'Install build and start')) {
        New-Item -ItemType Directory -Force -Path target\release | Out-Null
        Copy-Item -LiteralPath $new.FullName -Destination $exe -Force
        $started = Start-Process -FilePath $exe -PassThru
        if ($started.WaitForExit(1500)) { throw 'Luma exited immediately. Check for another running copy.' }
        Write-Host "Luma started (PID $($started.Id))"
    }
} finally {
    $env:Path = $oldPath
    $env:CARGO_HOME = $oldHome
    Pop-Location
}

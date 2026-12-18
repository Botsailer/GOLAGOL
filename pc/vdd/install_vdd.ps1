# Installs the Virtual Display Driver (MttVDD, signed by SignPath Foundation) for GOLAGOL.
# Must run elevated. Usage:  install_vdd.ps1 [-Uninstall]
param([switch]$Uninstall)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$target = 'C:\VirtualDisplayDriver'
$hwid = 'Root\MttVDD'
$log = Join-Path $env:TEMP 'golagol_vdd_install.log'
Start-Transcript -Path $log -Force | Out-Null

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class VddSetup {
    [StructLayout(LayoutKind.Sequential)]
    public struct SP_DEVINFO_DATA { public int cbSize; public Guid ClassGuid; public int DevInst; public IntPtr Reserved; }
    [DllImport("setupapi.dll", SetLastError = true)]
    static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid classGuid, IntPtr hwnd);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool SetupDiCreateDeviceInfoW(IntPtr set, string name, ref Guid classGuid, string desc, IntPtr hwnd, int flags, ref SP_DEVINFO_DATA data);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool SetupDiSetDeviceRegistryPropertyW(IntPtr set, ref SP_DEVINFO_DATA data, int prop, byte[] buf, int size);
    [DllImport("setupapi.dll", SetLastError = true)]
    static extern bool SetupDiCallClassInstaller(int fn, IntPtr set, ref SP_DEVINFO_DATA data);
    [DllImport("setupapi.dll", SetLastError = true)]
    static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);
    [DllImport("newdev.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool UpdateDriverForPlugAndPlayDevicesW(IntPtr hwnd, string hwid, string inf, int flags, out bool reboot);

    public static string CreateRootDevice(string hwid, string inf) {
        Guid display = new Guid("4D36E968-E325-11CE-BFC1-08002BE10318");
        IntPtr set = SetupDiCreateDeviceInfoList(ref display, IntPtr.Zero);
        try {
            SP_DEVINFO_DATA d = new SP_DEVINFO_DATA(); d.cbSize = Marshal.SizeOf(d);
            if (!SetupDiCreateDeviceInfoW(set, "Display", ref display, null, IntPtr.Zero, 1, ref d)) return "create " + Marshal.GetLastWin32Error();
            byte[] ids = System.Text.Encoding.Unicode.GetBytes(hwid + "\0\0");
            if (!SetupDiSetDeviceRegistryPropertyW(set, ref d, 1, ids, ids.Length)) return "hwid " + Marshal.GetLastWin32Error();
            if (!SetupDiCallClassInstaller(0x19, set, ref d)) return "register " + Marshal.GetLastWin32Error();
        } finally { SetupDiDestroyDeviceInfoList(set); }
        return UpdateDriver(hwid, inf);
    }

    // INSTALLFLAG_FORCE: also replaces a newer driver that is already on the device.
    public static string UpdateDriver(string hwid, string inf) {
        bool reboot;
        if (!UpdateDriverForPlugAndPlayDevicesW(IntPtr.Zero, hwid, inf, 1, out reboot)) return "driver " + Marshal.GetLastWin32Error();
        return reboot ? "ok-reboot" : "ok";
    }
}
'@

function Get-VddPackages {
    $names = @()
    pnputil /enum-drivers | Out-String -Stream | Select-String -Context 1,0 '(?i)original name:\s+mttvdd\.inf' | ForEach-Object {
        if ($_.Context.PreContext[0] -match '(oem\d+\.inf)') { $names += $Matches[1] }
    }
    $names
}

function Get-VddDevices {
    Get-PnpDevice -Class Display -ErrorAction SilentlyContinue | Where-Object {
        (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction SilentlyContinue).Data -contains $hwid
    }
}

try {
    if ($Uninstall) {
        Get-VddDevices | ForEach-Object { pnputil /remove-device $_.InstanceId | Out-Host }
        Get-VddPackages | ForEach-Object { pnputil /delete-driver $_ /uninstall /force | Out-Host }
        Write-Host 'GOLAGOL: virtual display removed.'
        exit 0
    }

    New-Item -ItemType Directory $target -Force | Out-Null
    Copy-Item (Join-Path $here 'vdd_settings.xml') $target -Force
    New-Item -Path 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver' -Force | Out-Null
    Set-ItemProperty -Path 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver' -Name 'VDDPATH' -Value $target

    $inf = Join-Path $here 'MttVDD.inf'
    $before = @(Get-VddPackages)
    $added = pnputil /add-driver $inf /install | Out-String
    Write-Host $added
    $mine = if ($added -match '(oem\d+\.inf)') { $Matches[1] } else { $null }

    if (Get-VddDevices) {
        $r = [VddSetup]::UpdateDriver($hwid, $inf)
        Write-Host "GOLAGOL: device exists, driver set -> $r"
        if (-not $r.StartsWith('ok')) { exit 2 }
        # Remove any other (e.g. newer, incompatible) copies so Windows can't switch back to them.
        $before | Where-Object { $_ -and $_ -ne $mine } | ForEach-Object { pnputil /delete-driver $_ /force | Out-Host }
        $id = (Get-VddDevices | Select-Object -First 1).InstanceId
        if ($id) { pnputil /restart-device $id | Out-Host }
    } else {
        $r = [VddSetup]::CreateRootDevice($hwid, $inf)
        Write-Host "GOLAGOL: create device -> $r"
        if (-not $r.StartsWith('ok')) { exit 2 }
    }
    exit 0
} catch {
    Write-Host "GOLAGOL: install failed: $_"
    exit 1
} finally {
    Stop-Transcript | Out-Null
}

# Stage the embedded APK. Local bundled-tools builds also need the local tool binaries.
param([switch]$ExternalTools)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$res = Join-Path $PSScriptRoot 'res'
New-Item -ItemType Directory $res -Force | Out-Null
Copy-Item (Join-Path $root 'app/build/outputs/apk/release/app-release.apk') (Join-Path $res 'golagol.apk') -Force
if ($ExternalTools) { return }

$vdd = Join-Path $res 'vdd'
New-Item -ItemType Directory $vdd -Force | Out-Null
$sdk = $env:ANDROID_HOME
if (!$sdk) { $sdk = Join-Path $env:LOCALAPPDATA 'Android/Sdk' }
$pt = Join-Path $sdk 'platform-tools'
foreach ($name in 'adb.exe', 'AdbWinApi.dll', 'AdbWinUsbApi.dll') {
    Copy-Item (Join-Path $pt $name) $res -Force
}
Copy-Item (Get-Command ffmpeg.exe -ErrorAction Stop).Source (Join-Path $res 'ffmpeg.exe') -Force
foreach ($name in 'MttVDD.dll', 'MttVDD.inf', 'mttvdd.cat') {
    Copy-Item (Join-Path $root "pc/vdd/$name") $vdd -Force
}

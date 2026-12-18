param([Parameter(Mandatory)][string]$Destination)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$packages = @(
    @{
        Name = 'Android Platform Tools'
        Url = 'https://dl.google.com/android/repository/platform-tools_r37.0.4-win.zip'
        Sha256 = '03970B47FA3FA4115287C1ED1A47226BBEE4D7AF467ABF42B31DDCDBAC02722A'
        Folder = ''
        Files = @('adb.exe', 'AdbWinApi.dll', 'AdbWinUsbApi.dll')
    },
    @{
        Name = 'FFmpeg'
        Url = 'https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip'
        Sha256 = 'B9BBBB3ACECE000CBEEC994F856649354E52C773807841E78908374B24D658FD'
        Folder = ''
        Files = @('ffmpeg.exe')
    },
    @{
        Name = 'Virtual Display Driver'
        Url = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/24.12.24/Signed-Driver-v24.12.24-x64.zip'
        Sha256 = 'F93E7CE3D640C83C419B1B72D2C83B2D8E34D83E8B7BA11F3328A40D2DA82FA4'
        Folder = 'vdd'
        Files = @('MttVDD.dll', 'MttVDD.inf', 'mttvdd.cat')
    }
)

foreach ($package in $packages) {
    $target = $Destination
    if ($package.Folder) { $target = Join-Path $Destination $package.Folder }
    $missing = @($package.Files | Where-Object { !(Test-Path -LiteralPath (Join-Path $target $_) -PathType Leaf) })
    if (!$missing.Count) { continue }

    Write-Host "Downloading $($package.Name) for GOLAGOL..."
    $work = Join-Path ([IO.Path]::GetTempPath()) ('golagol-tools-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $work | Out-Null
    try {
        $archive = Join-Path $work 'archive.zip'
        & curl.exe --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --retry 2 --connect-timeout 15 --max-time 300 --output $archive $package.Url
        if ($LASTEXITCODE) { throw "Failed to download $($package.Name) (curl exit $LASTEXITCODE)" }
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $package.Sha256) {
            throw "Checksum mismatch for $($package.Name)"
        }

        $extracted = Join-Path $work 'extracted'
        Expand-Archive -LiteralPath $archive -DestinationPath $extracted
        New-Item -ItemType Directory $target -Force | Out-Null
        foreach ($name in $missing) {
            $match = @(Get-ChildItem -LiteralPath $extracted -Filter $name -File -Recurse)
            if ($match.Count -ne 1) { throw "Expected one $name in $($package.Name)" }
            $partial = Join-Path $target ($name + '.part')
            Copy-Item -LiteralPath $match[0].FullName -Destination $partial -Force
            Move-Item -LiteralPath $partial -Destination (Join-Path $target $name)
        }
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue
    }
}

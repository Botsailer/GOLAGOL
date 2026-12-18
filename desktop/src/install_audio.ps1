$ErrorActionPreference = 'Stop'
$dir = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $dir | Out-Null
$zip = Join-Path $dir 'cable.zip'
Invoke-WebRequest -UseBasicParsing 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip' -OutFile $zip
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne 'BC44E8974191A5A2427D6C979E2DAB08DBB09925F3F435DFA2F0BA3E45B6EB90') {
    throw 'Unexpected VB-CABLE archive'
}
Expand-Archive $zip -DestinationPath $dir
$setup = Join-Path $dir 'VBCABLE_Setup_x64.exe'
if ((Get-AuthenticodeSignature $setup).Status -ne 'Valid') { throw 'Invalid setup signature' }
Start-Process -FilePath $setup -WorkingDirectory $dir -Verb RunAs -Wait

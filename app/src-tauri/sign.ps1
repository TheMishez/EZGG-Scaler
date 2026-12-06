# Code-signing hook called by `cargo tauri build` for every .exe it produces.
# Does nothing until a certificate is configured, so unsigned builds keep working.
#
# To enable: add two GitHub repository secrets
#   WINDOWS_CERT_PFX_B64   base64 of your code-signing .pfx  ([Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx")))
#   WINDOWS_CERT_PASSWORD  the .pfx password
param([string]$File)

if (-not $env:WINDOWS_CERT_PFX_B64) {
    Write-Host "sign.ps1: no certificate configured, leaving $File unsigned"
    exit 0
}

$pfx = Join-Path $env:RUNNER_TEMP "ezgg-sign.pfx"
[IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERT_PFX_B64))

$signtool = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe" |
    Sort-Object FullName | Select-Object -Last 1
if (-not $signtool) { Write-Error "signtool.exe not found"; exit 1 }

& $signtool.FullName sign /f $pfx /p $env:WINDOWS_CERT_PASSWORD /fd sha256 `
    /tr http://timestamp.digicert.com /td sha256 /d "EZGG Scaler" $File
$code = $LASTEXITCODE
Remove-Item $pfx -Force
exit $code

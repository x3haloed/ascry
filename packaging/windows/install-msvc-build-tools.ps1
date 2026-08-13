$ErrorActionPreference = "Stop"

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Run this script from an elevated PowerShell window."
}

$bootstrapper = Join-Path $env:TEMP "vs_BuildTools.exe"
$download = "https://aka.ms/vs/17/release/vs_BuildTools.exe"

Write-Host "Downloading Microsoft Visual Studio Build Tools..."
Invoke-WebRequest -UseBasicParsing $download -OutFile $bootstrapper

$signature = Get-AuthenticodeSignature $bootstrapper
if ($signature.Status -ne [System.Management.Automation.SignatureStatus]::Valid) {
    throw "Microsoft installer signature is not valid: $($signature.Status)"
}
if ($signature.SignerCertificate.Subject -notmatch "Microsoft Corporation") {
    throw "Unexpected installer signer: $($signature.SignerCertificate.Subject)"
}
Write-Host "Verified signer: $($signature.SignerCertificate.Subject)"

$arguments = @(
    "--quiet"
    "--wait"
    "--norestart"
    "--nocache"
    "--installPath"
    "C:\BuildTools"
    "--add"
    "Microsoft.VisualStudio.Workload.VCTools"
    "--includeRecommended"
)

Write-Host "Installing the MSVC compiler, linker, and Windows SDK..."
$process = Start-Process -FilePath $bootstrapper -ArgumentList $arguments -Wait -PassThru
if ($process.ExitCode -notin 0, 3010) {
    throw "Visual Studio Build Tools installer failed with exit code $($process.ExitCode)."
}

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) {
    throw "Installation completed but vswhere.exe was not found."
}

& $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
    -property installationPath

if ($process.ExitCode -eq 3010) {
    Write-Host "MSVC Build Tools installed. Restart Windows before building Ascry."
} else {
    Write-Host "MSVC Build Tools installed. Tell Codex when this window finishes."
}

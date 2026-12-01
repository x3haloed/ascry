#Requires -RunAsAdministrator
param(
    [string]$Binary = (Join-Path (Get-Location) "target\release\ascry.exe"),
    [string]$Config = (Join-Path $env:APPDATA "Ascry\host.conf"),
    [switch]$Update
)

$ErrorActionPreference = "Stop"

$binaryPath = (Resolve-Path $Binary).Path
$serviceName = "AscryConsole"
$installedBinary = Join-Path $env:ProgramFiles "Ascry\console\ascry.exe"

if ($Update) {
    if (-not (Get-Service -Name $serviceName -ErrorAction SilentlyContinue)) {
        throw "Service '$serviceName' is not installed. Run without -Update first."
    }
    Write-Host "Stopping $serviceName..."
    Stop-Service -Name $serviceName -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    Copy-Item -Path $binaryPath -Destination $installedBinary -Force
    Write-Host "Starting $serviceName..."
    Start-Service -Name $serviceName
    Get-Service -Name $serviceName
    exit 0
}

$configPath = (Resolve-Path $Config).Path

# Stop and disable the per-user AscryHost scheduled task if present so it does not compete for the port.
$schtasks = Join-Path $env:WINDIR "System32\schtasks.exe"
& $schtasks /Query /TN AscryHost 2>$null | Out-Null
if ($LASTEXITCODE -eq 0) {
    Write-Host "Stopping and disabling per-user AscryHost scheduled task..."
    & $schtasks /End /TN AscryHost 2>$null | Out-Null
    & $schtasks /Change /TN AscryHost /Disable | Out-Null
}

Write-Host "Installing $serviceName from $configPath..."
& $binaryPath install-console-host $configPath
if ($LASTEXITCODE -ne 0) {
    throw "ascry install-console-host failed with exit code $LASTEXITCODE."
}

Write-Host "Starting $serviceName..."
Start-Service -Name $serviceName
Get-Service -Name $serviceName

$ErrorActionPreference = "Stop"

$taskXml = Join-Path $env:APPDATA "Ascry\AscryHost.xml"
if (-not (Test-Path $taskXml)) {
    throw "AscryHost.xml was not found. Run 'ascry install-host CONFIG_PATH' first."
}

$scheduler = Join-Path $env:WINDIR "System32\schtasks.exe"
& $scheduler /Create /TN AscryHost /XML $taskXml /F
if ($LASTEXITCODE -ne 0) {
    throw "Task Scheduler rejected the Ascry host task (exit $LASTEXITCODE)."
}

& $scheduler /Run /TN AscryHost
if ($LASTEXITCODE -ne 0) {
    throw "The Ascry host task was installed but did not start (exit $LASTEXITCODE)."
}

Write-Host "AscryHost is installed and running in this interactive session."

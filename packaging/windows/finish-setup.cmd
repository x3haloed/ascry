@echo off
setlocal

net session >nul 2>&1
if not "%errorlevel%"=="0" (
  powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  exit /b
)

set "RESULT=C:\Users\Public\Desktop\Ascry Setup Result.txt"
set "TASK_XML=C:\Users\ascry\AppData\Roaming\Ascry\AscryHost.xml"
set "SCHEDULER=%WINDIR%\System32\schtasks.exe"

if not exist "%TASK_XML%" (
  >"%RESULT%" echo Ascry setup failed: %TASK_XML% was not found.
  exit /b 1
)

"%SCHEDULER%" /Create /TN AscryHost /XML "%TASK_XML%" /F >"%RESULT%" 2>&1
if errorlevel 1 exit /b %errorlevel%

"%SCHEDULER%" /Run /TN AscryHost >>"%RESULT%" 2>&1
if errorlevel 1 exit /b %errorlevel%

>>"%RESULT%" echo.
>>"%RESULT%" echo AscryHost is installed and started. Codex can continue remotely.
exit /b 0

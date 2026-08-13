@echo off
setlocal

if not exist "C:\BuildTools\Common7\Tools\VsDevCmd.bat" (
  echo MSVC Build Tools were not found at C:\BuildTools. 1>&2
  exit /b 1
)

call "C:\BuildTools\Common7\Tools\VsDevCmd.bat" -arch=x64 -host_arch=x64
if errorlevel 1 exit /b %errorlevel%

set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cargo +stable-x86_64-pc-windows-msvc test --workspace --locked
if errorlevel 1 exit /b %errorlevel%

cargo +stable-x86_64-pc-windows-msvc clippy --workspace --all-targets --locked -- -D warnings
if errorlevel 1 exit /b %errorlevel%

cargo +stable-x86_64-pc-windows-msvc build --release --locked --bin ascry
exit /b %errorlevel%

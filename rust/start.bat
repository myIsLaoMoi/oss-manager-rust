@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not defined OSS_ROOT set "OSS_ROOT=%CD%\runtime"
if not exist "%~dp0oss-manager.exe" (
    echo Download and extract oss-manager-windows-x64 from GitHub Actions:
    echo https://github.com/myIsLaoMoi/oss-manager-rust/actions/workflows/rust-build.yml
    pause
    exit /b 1
)
"%~dp0oss-manager.exe" %*
if errorlevel 1 (
    echo Unable to start oss-manager. Check the message above.
    pause
    exit /b 1
)

@echo off
setlocal enabledelayedexpansion

cd /d "%~dp0"

rem Keep Cargo target dir outside OneDrive to avoid sync/AV slowdown
if not defined CARGO_TARGET_DIR (
    set "CARGO_TARGET_DIR=%LOCALAPPDATA%\drin-target"
)

rem Ensure Cargo is on PATH
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" (
    set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
)

where cargo >nul 2>&1
if errorlevel 1 (
    echo [ERROR] cargo not found. Install Rust from https://rustup.rs and try again.
    goto :fail
)

rem Initialize MSVC x64 build tools if link.exe is not already available
where link.exe >nul 2>&1
if errorlevel 1 (
    set "VCVARS="
    set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
    if exist "!VSWHERE!" (
        for /f "usebackq tokens=*" %%i in (`"!VSWHERE!" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do (
            if exist "%%i\VC\Auxiliary\Build\vcvars64.bat" set "VCVARS=%%i\VC\Auxiliary\Build\vcvars64.bat"
        )
    )
    if not defined VCVARS (
        for %%p in (
            "%ProgramFiles(x86)%\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
            "%ProgramFiles%\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat"
            "%ProgramFiles%\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat"
            "%ProgramFiles%\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat"
        ) do (
            if not defined VCVARS if exist "%%~p" set "VCVARS=%%~p"
        )
    )
    if not defined VCVARS (
        echo [ERROR] Visual Studio C++ Build Tools ^(vcvars64.bat^) not found.
        goto :fail
    )
    echo Initializing MSVC x64 environment...
    call "!VCVARS!" >nul
    if errorlevel 1 (
        echo [ERROR] Failed to initialize MSVC environment.
        goto :fail
    )
)

rem Usage:
rem   build-release.bat          -> fast parallel incremental release (release-fast)
rem   build-release.bat ship     -> full fat-LTO shipping release (smaller binary, slower build)
set "PROFILE=release-fast"
if /i "%~1"=="ship" (
    set "PROFILE=release"
    shift
)

echo Target dir: !CARGO_TARGET_DIR!
echo Building Drin ^(profile: %PROFILE%^) ...
cargo build --locked --profile %PROFILE% -p drin %1 %2 %3 %4 %5
if errorlevel 1 (
    echo.
    echo [ERROR] Build failed.
    goto :fail
)

set "OUT=%CARGO_TARGET_DIR%\%PROFILE%\drin.exe"
echo.
if exist "%OUT%" (
    for %%F in ("%OUT%") do set "SIZE=%%~zF"
    echo [OK] Build succeeded!
    echo      Binary: !OUT!
    echo      Size:   !SIZE! bytes
    echo Launching Drin...
    start "" "%OUT%"
) else (
    echo [OK] Build succeeded!
)

exit /b 0

:fail
echo.
pause
exit /b 1

@echo off
rem Build the release artifacts: the portable zip, the setup program and the
rem Microsoft Store package, all from the same build.
rem
rem Needs the MSVC build tools. Run from anywhere; paths are resolved from
rem this file. Signing happens in the release workflow (.github/workflows).

setlocal
rem Find the newest Visual Studio with the C++ tools (also on a GitHub runner).
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VSDIR="
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSDIR=%%i"
if not defined VSDIR (
    echo Visual Studio build tools not found.
    exit /b 1
)
call "%VSDIR%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1

set "ROOT=%~dp0.."
cd /d "%ROOT%"
where cargo >nul 2>nul || set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

echo [1/5] building png2svg
cargo build --locked --release || exit /b 1

echo [2/5] staging the portable copy
if not exist "dist" mkdir "dist"
if not exist "dist\portable" mkdir "dist\portable"
copy /Y "target\release\png2svg.exe" "dist\portable\png2svg.exe" >nul || exit /b 1
rem The bare exe is what the in-app updater downloads, so it ships as its own
rem asset next to the zip and the setup program.
copy /Y "target\release\png2svg.exe" "dist\png2svg.exe" >nul || exit /b 1
copy /Y "LICENSE" "dist\portable\LICENSE" >nul
copy /Y "docs\PORTABLE-README.txt" "dist\portable\README.txt" >nul

echo [3/5] building the setup program
if not exist "installer\app" mkdir "installer\app"
copy /Y "target\release\png2svg.exe" "installer\app\png2svg.exe" >nul || exit /b 1
pushd installer
cargo build --locked --release || (popd & exit /b 1)
popd
copy /Y "installer\target\release\png2svg-setup.exe" "dist\png2svg-setup.exe" >nul || exit /b 1

echo [4/5] zipping the portable build
rem Use the Windows tar by full path: a GNU tar on PATH accepts -a but then
rem writes a plain archive, which Explorer cannot open as a .zip.
"%SystemRoot%\System32\tar.exe" -a -c -f "dist\png2svg-portable.zip" -C "dist\portable" . || exit /b 1

echo [5/5] building the Microsoft Store package
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "tools\make-msix.ps1" -Store || exit /b 1

echo.
echo artifacts:
dir /b dist
endlocal

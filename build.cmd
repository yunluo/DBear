@echo off
rem DBear release build: compile the app and collect the deploy artifact into dist\.
rem The binary embeds every asset (DBeaver icons, logo, locales) at compile time via
rem include_bytes!/i18n!, so dist\ ends up with a single portable DBear.exe.
setlocal
cd /d "%~dp0"

cargo build --release -p rustgrid-app
if errorlevel 1 (
    echo Build failed.
    exit /b 1
)

if not exist dist mkdir dist
copy /y "target\release\DBear.exe" "dist\DBear.exe" >nul
echo Done: dist\DBear.exe
endlocal

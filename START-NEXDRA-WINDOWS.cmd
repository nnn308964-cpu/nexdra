@echo off
rem Nexdra Universal Bootstrap, Windows entry. Finds PowerShell 7 (pwsh) or Windows PowerShell and runs the .ps1 entry.
rem It does NOT pass -ExecutionPolicy Bypass: if Group Policy blocks scripts, the script says so and stops.
setlocal
set "NX_DIR=%~dp0"
where pwsh >nul 2>nul
if not errorlevel 1 goto usepwsh
where powershell >nul 2>nul
if not errorlevel 1 goto useps
echo Nexdra: PowerShell was not found. Install PowerShell 7 yourself (https://aka.ms/powershell) and run this file again. [BOOT-002]
exit /b 66
:usepwsh
pwsh -NoProfile -File "%NX_DIR%START-NEXDRA-WINDOWS.ps1" %*
exit /b %errorlevel%
:useps
powershell -NoProfile -File "%NX_DIR%START-NEXDRA-WINDOWS.ps1" %*
exit /b %errorlevel%

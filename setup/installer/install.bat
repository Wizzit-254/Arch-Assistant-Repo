@echo off
setlocal

REM Install.bat - Arch Assistant Setup helper
REM Usage: install.bat "<source_dir>" "<dest_dir>"
REM   source_dir = folder containing Arch-Assistant-App (same dir as installer)
REM   dest_dir   = install destination

set SOURCE=%~1
set DEST=%~2

if "%SOURCE%"=="" (
    echo Error: source directory not specified
    exit /b 1
)
if "%DEST%"=="" (
    echo Error: destination directory not specified
    exit /b 1
)

echo ========================================
echo Arch Assistant Setup
echo ========================================
echo Source:  %SOURCE%
echo Dest:    %DEST%
echo ========================================

REM Step 1: Copy the complete Arch-Assistant-App folder
echo [1/2] Copying Arch-Assistant-App...
robocopy "%SOURCE%" "%DEST%\Arch-Assistant-App" /E /MT:8 /R:1 /W:1 /NFL /NDL /NJH /NJS /NP
if %ERRORLEVEL% GEQ 8 (
    echo ERROR: Robocopy failed with code %ERRORLEVEL%
    exit /b %ERRORLEVEL%
)
echo [1/2] Copy complete.

REM Step 2: Run Setup-Arch.ps1 -Quick
echo [2/2] Running Setup-Arch.ps1 -Quick...
powershell -NoProfile -ExecutionPolicy Bypass -File "%DEST%\Arch-Assistant-App\setup\Setup-Arch.ps1" -Quick -SkipKey
echo [2/2] Setup-Arch.ps1 complete.

echo.
echo ========================================
echo Installation complete!
echo ========================================

endlocal

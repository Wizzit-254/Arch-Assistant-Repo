REM ---------------------------------------------------------------------
REM  Removes the plain-text the online provider key from this folder.
REM  Run this once the setup has imported the key on every PC you copied
REM  this folder to. The key stays working on those machines - it is
REM  encrypted there with that machine's own DPAPI store.
REM ---------------------------------------------------------------------
@echo off
title Remove the plain-text the online provider key
echo.
del /q "%~dp0online_bootstrap_key.txt" 2>nul
if exist "%~dp0online_bootstrap_key.txt" (
  echo   Could not delete the key file.
) else (
  echo   Done - the plain-text key file is gone.
)
echo.
pause

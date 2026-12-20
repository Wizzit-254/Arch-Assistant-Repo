@echo off
REM ---------------------------------------------------------------------
REM  Arch / Nue Assistant - one-click setup for THIS computer.
REM  Double-click this file (or run it from a terminal).
REM ---------------------------------------------------------------------
title Arch / Nue Assistant - Setup
echo.
echo   Setting up the Arch / Nue assistant on this computer...
echo.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Setup-Arch.ps1" %*
echo.
pause

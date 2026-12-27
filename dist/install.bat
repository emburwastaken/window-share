@echo off
setlocal enabledelayedexpansion
title Window Share - install

echo.
echo   ============================================
echo     Window Share  -  one-time setup
echo   ============================================
echo.
echo   This runs a small background helper that lets your friend
echo   see and control ONE window on this PC (nothing else).
echo   It starts with Windows and sits in your system tray.
echo.

set "DEST=%LOCALAPPDATA%\WindowShare"
if not exist "%DEST%" mkdir "%DEST%"

copy /y "%~dp0window-share.exe" "%DEST%\window-share.exe" >nul
if errorlevel 1 (
  echo   Could not copy the program. Make sure you unzipped the whole folder first.
  echo.
  pause
  exit /b 1
)
copy /y "%~dp0config.json" "%DEST%\config.json" >nul

rem --- Start automatically every time you log in (no admin needed) ---
reg add "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "WindowShare" /t REG_SZ /d "\"%DEST%\window-share.exe\" agent" /f >nul

rem --- Stop any old copy, then start it now ---
taskkill /f /im window-share.exe >nul 2>&1
start "" "%DEST%\window-share.exe" agent

echo   Installed. It is running now and will start with Windows.
echo.
echo   -------------------------------------------------------------
echo     Send THIS link to your friend so they can connect:
echo.
for /f "usebackq delims=" %%U in (`"%DEST%\window-share.exe" url`) do echo        %%U
echo.
echo   -------------------------------------------------------------
echo.
echo   If the link shows "YOUR-PC-IP", open Tailscale and sign in
echo   (see the READ ME), then run this installer again.
echo.
echo   To stop sharing at any time: right-click the tray icon, or run
echo   uninstall.bat in this folder.
echo.
pause

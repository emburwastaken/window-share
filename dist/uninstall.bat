@echo off
title Window Share - uninstall
echo.
echo   Removing Window Share...

rem Stop it starting with Windows.
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "WindowShare" /f >nul 2>&1
rem Stop it now.
taskkill /f /im window-share.exe >nul 2>&1
rem Delete the installed files.
rmdir /s /q "%LOCALAPPDATA%\WindowShare" >nul 2>&1

echo   Done. Window Share is gone and will not start again.
echo.
pause

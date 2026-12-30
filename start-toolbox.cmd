@echo off
setlocal
cd /d "%~dp0app"
call npm.cmd run tauri:dev
if errorlevel 1 pause

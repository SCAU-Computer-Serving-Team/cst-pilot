@echo off
rem Start standalone Web dev bridge for pen.dev canvas (HMR + real cst-server backend).
rem Keep this entry point ASCII.
setlocal DisableDelayedExpansion
set "ROOT=%~dp0"
where pwsh >nul 2>nul
if not errorlevel 1 (
  pwsh -NoProfile -ExecutionPolicy Bypass -File "%ROOT%scripts\dev\pen-web-dev.ps1" %*
  exit /b %errorlevel%
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%scripts\dev\pen-web-dev.ps1" %*
exit /b %errorlevel%

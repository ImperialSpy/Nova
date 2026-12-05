@echo off
rem Nova, prebuilt: put this file and nova.exe (from the release zip) beside the title's executable in your
rem own dump, then double click this file. It starts the game with the measured settings (README "Build and run
rem with the measured settings"): 2560x1440, the title's own anti-aliasing, no DLSS, and the read-only BAR and
rem placed-read copies and shared HDR alias textures; ray tracing and frame generation stay off (nova.exe's defaults). Choices saved in
rem the F1 menu (ray tracing and frame generation too) win over these at the next start.
rem Anything after the file name is passed on, e.g.  Start-Nova.cmd --fps 60   or   Start-Nova.cmd --preload
rem ASCII only.
setlocal
set "EXE=%~dp0nova.exe"
if not exist "%EXE%" (
  echo nova.exe is not beside this file: %~dp0
  echo Put both into the folder of your own dump, next to the title's executable.
  pause
  exit /b 1
)
cd /d "%~dp0"
"%EXE%" play --res 1440 --dlss off --fg-type dlss ^
  --set NVRT_READONLY_BAR=1 --set NVRT_PLACED_READS=1 --set NVRT_PLACED_ORDER=0 --set NVRT_ALIAS_SHARE=1 %*
set "CODE=%ERRORLEVEL%"
if not "%CODE%"=="0" (
  echo.
  echo The game ended with code %CODE%. The logs are in %LOCALAPPDATA%\Nova\logs
  pause
)
exit /b %CODE%

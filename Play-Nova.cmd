@echo off
rem Double click: asks for your game folder once, builds the layer when it is missing or older than the code,
rem and starts the game with the measured fastest settings (scripts\play-nova.ps1, README "Build and run with
rem the measured settings"). ASCII only.
rem   Play-Nova.cmd             ask (first time), build when needed, play
rem   Play-Nova.cmd -Ask        ask for the paths again
rem   Play-Nova.cmd -Rebuild    build again even when current
rem   Play-Nova.cmd -Check      everything except starting the game
setlocal
set "PS1=%~dp0scripts\play-nova.ps1"
if not exist "%PS1%" (
  echo Not found: %PS1%
  pause
  exit /b 1
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" %*
echo.
pause

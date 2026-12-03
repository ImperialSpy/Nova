@echo off
setlocal EnableExtensions DisableDelayedExpansion
if not "%~1"=="" if /i not "%~1"=="pareto-residency" (
  echo Usage: Play-Nova.cmd pareto-residency 1>&2
  exit /b 2
)
if not defined nvrt_GAME_DIR set "nvrt_GAME_DIR=%~dp0..\game"
if not exist "%nvrt_GAME_DIR%\" (
  echo Set nvrt_GAME_DIR to your own dump folder, the one with the title's executable. 1>&2
  exit /b 2
)
set "runner=%~dp0Nova-3d-rtx-pareto-residency.exe"
if not exist "%runner%" set "runner=%~dp0target\release\nova.exe"
if not exist "%runner%" (
  echo Extract the Windows release or run cargo build --release --locked -p Nova. 1>&2
  exit /b 2
)
if not defined NVRT_AMBIENT_AIR set "NVRT_AMBIENT_AIR=1.5"
if not defined NVRT_CACHE_DIR if defined NVRT_HOME set "NVRT_CACHE_DIR=%NVRT_HOME%\cache-pareto"
if not defined NVRT_CACHE_DIR set "NVRT_CACHE_DIR=%LOCALAPPDATA%\Nova\cache-pareto"
if not defined NVRT_TEXTURE_NO_WAIT set "NVRT_TEXTURE_NO_WAIT=1"
if not defined NVRT_RELAY set "NVRT_RELAY=2"
if not defined NVRT_WIDE_BACK set "NVRT_WIDE_BACK=1"
if not defined NVRT_CARD_REHASH_RUNS set "NVRT_CARD_REHASH_RUNS=1"
if not defined NVRT_JOIN_COPIES set "NVRT_JOIN_COPIES=1"
if not defined NVRT_INDIRECT_WINDOW set "NVRT_INDIRECT_WINDOW=1"
if not defined NVRT_RELAY_COPY set "NVRT_RELAY_COPY=1"
if not defined NVRT_CARD_STEPS set "NVRT_CARD_STEPS=2"
if not defined NVRT_INDIRECT_BATCH set "NVRT_INDIRECT_BATCH=2"
if not defined NVRT_MAP_THREADS set "NVRT_MAP_THREADS=1"
if not defined NVRT_CARD_AWAKE set "NVRT_CARD_AWAKE=0"
if not defined NVRT_SHOW_AFTER set "NVRT_SHOW_AFTER=1"
if not defined NVRT_AMBIENT set "NVRT_AMBIENT=0.8"
if not defined NVRT_THIN set "NVRT_THIN=1"
if not defined NVRT_JOIN_PARTS set "NVRT_JOIN_PARTS=8"
if not defined NVRT_UPLOAD_AHEAD set "NVRT_UPLOAD_AHEAD=1"
if not defined NVRT_LEVELS_ON_DEMAND set "NVRT_LEVELS_ON_DEMAND=1"
if not defined NVRT_CARD_BUFFERS_MIN_KB set "NVRT_CARD_BUFFERS_MIN_KB=64"
if not defined NVRT_LOG if not defined RUST_LOG set "NVRT_LOG=warn"
"%runner%" run "%nvrt_GAME_DIR%" --console series-s --execute
exit /b %errorlevel%

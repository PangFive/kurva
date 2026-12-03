@echo off
title Muara Terminal — Local DoH Server
set "PORT=3456"
echo Starting Muara Terminal at http://localhost:%PORT%/
start "" "http://localhost:%PORT%/"
"%~dp0target\x86_64-pc-windows-gnullvm\release\muara-local-server.exe" --port %PORT%
pause

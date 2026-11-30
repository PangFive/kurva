@echo off
title Tradoor Terminal — Local DoH Server
set "PORT=3456"
echo Starting Tradoor Terminal at http://localhost:%PORT%/
start "" "http://localhost:%PORT%/"
"%~dp0target\x86_64-pc-windows-gnullvm\release\tradoor-local-server.exe" --port %PORT%
pause

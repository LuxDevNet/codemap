@echo off
setlocal
set "HERE=%~dp0"
set "EXE=%HERE%codemap.exe"
if not exist "%EXE%" (
  echo codemap.exe not found in %HERE%
  pause
  exit /b 1
)
set "RUN=%TEMP%\codemap-rust.exe"
copy /y "%EXE%" "%RUN%" >nul
"%RUN%" %*
pause

@echo off
setlocal EnableExtensions DisableDelayedExpansion
if not defined LOCALAPPDATA goto invalid_localappdata
rem Validate the environment value before percent expansion into the application command.
setlocal EnableDelayedExpansion
set "NIGHTINK_UNSAFE=!LOCALAPPDATA!"
for %%C in (A B C D E F G H I J K L M N O P Q R S T U V W X Y Z 0 1 2 3 4 5 6 7 8 9 . - _ : \) do if defined NIGHTINK_UNSAFE set "NIGHTINK_UNSAFE=!NIGHTINK_UNSAFE:%%C=!"
if defined NIGHTINK_UNSAFE set "NIGHTINK_UNSAFE=!NIGHTINK_UNSAFE: =!"
if defined NIGHTINK_UNSAFE goto invalid_localappdata
endlocal
set "ERRORLEVEL="
"%~dp0nightink_demo.exe" --allow-cpu-demo --library "%LOCALAPPDATA%\NightInkCpuDemoV1\notes.db"
set "NIGHTINK_EXIT=%ERRORLEVEL%"
if "%NIGHTINK_EXIT%"=="0" exit /b 0
echo NightInk CPU demo failed with exit code %NIGHTINK_EXIT%. 1>&2
pause
exit /b %NIGHTINK_EXIT%

:invalid_localappdata
echo NightInk CPU demo: LOCALAPPDATA is missing or not an ordinary demo path. Exit code 1. 1>&2
pause
exit /b 1

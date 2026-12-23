@echo off
rem Freefall (the Start menu entry): start the bundled brain in its own window
rem unless one already answers, then ask for tasks and run each one with the
rem Windows client in Preview unless Drive is explicitly selected.
rem No program of its own: cmd.exe runs this, and the brain runs through
rem freefall-brain.cmd (python.exe -I -B).
setlocal EnableExtensions DisableDelayedExpansion
title Freefall
set "HERE=%~dp0"
set "CLIENT=%HERE%bin\freefall-windows.exe"

echo Windows preview: Freefall plans each task and shows what it would do.
echo Preview does not click or type. Drive shares the primary screen and controls input across apps.
echo.

rem Is a brain answering? --fake: fake backends, so the check installs no
rem input hooks and captures nothing from the screen; without --text it only
rem connects, and exits 0 when the brain answers and 1 when none does. Any
rem other code (2, 4 and up, or negative when Windows cannot load or stops the
rem client) means the client itself failed: stop and say so, never "ready".
rem An ERRORLEVEL variable in the environment would hide the real code.
set "ERRORLEVEL="
rem The owner token of the brain this launcher starts (below). One left in
rem the environment from elsewhere would make the client refuse every brain.
set "FREEFALL_OWNER_TOKEN="
set "FREEFALL_OWNER_BRAIN="
if not exist "%CLIENT%" goto no_client
if "%FREEFALL_TERRA_PORTABLE%"=="1" goto portable
"%CLIENT%" --fake >nul 2>&1
set "CODE=%errorlevel%"
if "%CODE%"=="0" goto ready
rem 3: another Freefall's brain answers and serves only the Freefall that
rem started it. A second brain could not get the port: say so instead.
if "%CODE%"=="3" goto other_freefall
if not "%CODE%"=="1" goto client_failed
rem No brain answers: start one, but only when its files are there. A brain
rem that already answers needs none of them.
set "MISSING=%HERE%freefall-brain.cmd"
if not exist "%MISSING%" goto missing
set "MISSING=%HERE%brain\python\python.exe"
if not exist "%MISSING%" goto missing
rem A fresh 32-byte owner token for the brain started here. The brain reads
rem it once (FREEFALL_OWNER_TOKEN) and every client run below proves it holds
rem the same token and checks the brain's answer before anything is sent, so
rem a program that only holds the port gets nothing (same handshake as the
rem Mac app). The check below waits for that proof, not for any reply.
for /f "delims=" %%t in ('call "%MISSING%" -I -B -c "import secrets; print(secrets.token_hex(32))"') do set "FREEFALL_OWNER_TOKEN=%%t"
if not defined FREEFALL_OWNER_TOKEN goto no_token
set "FREEFALL_OWNER_BRAIN=ws://127.0.0.1:8765/v1/session"
echo Starting the Freefall brain in its own window...
rem --only-named-hosted: a key in the environment alone never picks a hosted
rem safety checker or speech-to-text (as the client's own brain start).
start "Freefall brain" /min "%HERE%freefall-brain.cmd" --only-named-hosted
for /l %%i in (1,1,60) do (
  timeout /t 1 /nobreak >nul
  "%CLIENT%" --fake >nul 2>&1 && goto ready
)
echo The brain did not answer within a minute. Open the "Freefall brain"
echo window on the taskbar to see why.
pause
exit /b 1

:other_freefall
echo Freefall is already running: its brain serves only the Freefall that
echo started it. Close the "Freefall brain" window on the taskbar (and the
echo other Freefall window), then start Freefall again.
goto stop

:no_token
echo Freefall cannot start its brain: the bundled Python made no owner token:
echo   "%MISSING%"
echo Reinstall Freefall to put it back.
goto stop

:no_client
echo Freefall cannot start: the Windows client is missing:
echo   "%CLIENT%"
echo Reinstall Freefall to put it back.
goto stop

:client_failed
echo Freefall cannot start: the Windows client exited with code %CODE%:
echo   "%CLIENT%"
echo Run that file in a terminal to see the error, or reinstall Freefall.
goto stop

:missing
echo Freefall cannot start its brain: this file is missing:
echo   "%MISSING%"
echo Reinstall Freefall to put it back.
goto stop

:stop
pause
exit /b 1

:ready
echo Freefall is ready. Esc twice stops a task.
echo The brain keeps running in its own window; close that window to stop it.
echo.

set "TERRA_BRAIN=ws://127.0.0.1:8765/v1/session"
goto controls

:portable
set "TERRA_BRAIN=ws://127.0.0.1:18765/v1/session"
:controls
set "TERRA_CLIENT=%CLIENT%"
set "FREEFALL_FOLLOW_UP=1"
:menu
echo Freefall is ready.
echo Preview, Guide and Background share the selected app with the configured planner.
echo Drive shares the primary screen and foreground controls with the planner and uses real input across apps.
if "%FREEFALL_TERRA_PORTABLE%"=="1" echo Planner: GPT-6.1 Terra via ChatGPT. Websites need an address, e.g. open youtube.com.
echo Close sensitive windows first. Press Esc twice to stop.
set "TERRA_APP="
set "TERRA_TASK="
set "TERRA_MODE=dry-run"
"%SystemRoot%\System32\choice.exe" /c PBGDSQF /m "Preview, Background, Guide, Drive, Settings, Quit, or Floating bar"
if errorlevel 7 goto bar
if errorlevel 6 exit /b
if errorlevel 5 goto settings
if errorlevel 4 goto drive
if errorlevel 3 (
    set "TERRA_MODE=guide"
) else if errorlevel 2 set "TERRA_MODE=background"
set /p "TERRA_APP=Open app name (e.g. notepad), or Enter to quit: "
if not defined TERRA_APP exit /b 0
goto task
:settings
"%TERRA_CLIENT%" --settings
goto menu
:bar
"%TERRA_CLIENT%" --bar
goto menu
:drive
set "TERRA_MODE=drive"
:task
set /p "TERRA_TASK=Task, /talk for conversation, or /voice for one request: "
if not defined TERRA_TASK exit /b 0
"%HERE%brain\python\python.exe" -I -B -m freefall.windows_launcher
echo.
goto menu

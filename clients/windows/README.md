# Dew for Windows

Open **Dew** to configure the companion or **Dew Bar** to toggle the
floating window. Ctrl+Space works while the tray host runs. Closing the
companion keeps the host running. The minus button hides the bar. Choose **Exit Dew** from the tray to
stop it. Automatic startup is off until enabled in Settings.

## Installing the beta

Open the x64 MSI published on the [Releases page](https://github.com/SwastikMethi/Dew/releases).
Compare the result of `Get-FileHash .\Dew-windows-x64.msi -Algorithm SHA256`
with the `Dew-windows-x64.msi` line in that release’s `SHA256SUMS`.
The beta is unsigned. SmartScreen may warn, and Smart App Control or managed Windows policies may block it.
Install over an older Dew build to upgrade. Close Dew from the tray before upgrading.

When a planned action fails, Dew checks whether it ran. If Windows cannot
confirm the result, Dew checks the screen and asks when the outcome remains
unclear. Answer yes only if the action took effect. After three unsuccessful
recovery attempts for one step, Dew asks whether to try again. You can stop
at any time. A recovery answer cannot replace a required approval.

The companion writes failure and recovery records to
`%LOCALAPPDATA%\Dew\Diagnostics`. They contain timing, a random reference,
mode, action category, reason, attempt count and outcome. They exclude
commands, screenshots, spoken or typed text, window titles and credentials.
They stay on this PC. Dew clears records older than seven days at startup
and hourly while running. If reporting a problem, share the reason code
and time from the latest record.

The installer uses a separate Dew upgrade family and installation directory.
The CLI still uses the freefall command names. If an older CLI is also on
PATH, use the full path under `%ProgramFiles%\Dew\bin`.

Guest keys last for the current process. To build with account support, set
`DEW_PUBLIC_PROJECT` to the HTTPS project URL and `DEW_PUBLIC_KEY` to its
`sb_publishable_` key before building. The release workflow takes these from
the repository variables `DEW_SUPABASE_URL` and `DEW_SUPABASE_PUBLISHABLE_KEY`.
The native client also accepts those two names as runtime overrides.
Leave both unset for a guest-only package. Never bundle a service-role key.
Key sync additionally requires the provider connections migration and
Supabase Vault. Never deploy the SQL stubs from `supabase/local`.
The companion shows MCP configuration under Settings when it finds
the bundled Python. Local speech assets are separate from the MSI.
Open **Voice** or **Local models** to download Whisper Large V3 Turbo,
Shunya or Libra. Dew verifies each asset, converts Shunya on the PC and
tests the worker before enabling it. Choose **Use** to activate recognition.
Choose **Automatic**, **CPU** or **GPU** before confirming the download.
Dew checks each model separately and shows the remaining download size.
GPU processing needs a compatible NVIDIA GPU with at least 4 GB of VRAM
and a driver supporting CUDA 12.0 for input or CUDA 12.8 for Libra.
If GPU support is unavailable, the CPU option explains why.

**Automatic** prefers GPU when available. **GPU** requests acceleration
and reports a fallback if the worker starts on CPU. **CPU** skips optional
GPU downloads. Use **Processing device** to change the choice later.
**Enable GPU** keeps the installed CPU model. Libra needs additional GPU
weights. Open **Repair…**, choose model or GPU files if both are installed,
then select **Start repair**. Cancel closes the dialog without checking files.

Recognition uses a private CUDA runtime on compatible NVIDIA PCs and otherwise runs on the CPU. The files live
under `%LOCALAPPDATA%\Dew\speech`. Resume reuses interrupted downloads and
checks their SHA-256 digests before extraction. The trash button discards
partial files or removes an installation. Verify and repair checks the model
and runtime against their installation fingerprint. Older installations
without a fingerprint need a fresh download on the first repair.
Typing and text replies remain available without speech downloads.

## CLI

The Windows client uses the shared Rust core (`../core`) and Windows backends.
`Dew.exe` opens the desktop companion. `freefall-windows.exe` supports the
console commands below. Both connect to the local brain over a loopback WebSocket.

```
freefall-windows [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
                 [--mode dry-run|background|guide|drive] [--private APP] [--seconds N]
freefall-windows --settings
freefall-windows --fake ...      # fake backends, any OS: nothing captured or touched
```

Dry-run is the default. Full screen is the default capture scope; `--private
APP` (the executable name, e.g. `notepad`) binds the session to the topmost
running instance of that app (pid plus process creation time). Background
mode needs `--private APP`: it only acts on the bound app, and a full-screen
session binds none. The client prints what it shares before the first
frame, and Windows draws its yellow capture border around it while the run
lasts. `--private WindowsTerminal` is refused: its tabs can hold other
programs, so the agent could see or type into the wrong one. Start a shell in
a console window of its own (`conhost.exe powershell`) and name the shell.
A Store app is found by its own executable (`Notepad`, `CalculatorApp`), not by
ApplicationFrameHost, which draws every Store app's frame:
`--private ApplicationFrameHost` is refused for that reason. When no window
matches, the error lists the visible windows it considered (title, executable
file name, and why each did not count); titles can name your files, so edit
them before sharing that list.
Esc twice stops everything.

### ChatGPT subscription

This checkout uses the Codex CLI bundled with the OpenAI desktop app from
the Microsoft Store (installed on the system drive). Sign in with ChatGPT
in that app. Dew checks the registered package under WindowsApps and
ignores npm launchers and PATH. An explicit `FREEFALL_CODEX_BIN` must match
the packaged executable. No API key is required.

With a Windows build that includes this checkout's Python backend, close
any older Dew brain, open a blank Notepad window and run in PowerShell:

```powershell
$env:FREEFALL_PROVIDER = "chatgpt:gpt-6.1-terra"
$env:FREEFALL_DECIDER = "local"
$env:FREEFALL_WINDOWS_PROMPT = "1"
freefall-windows --private notepad --text "Type Hello"
```

This previews the action. Add `--mode background` to allow input in the
selected app. Both modes send the task and selected window images to OpenAI
through Codex. Model access depends on the signed-in workspace.

The verified Windows client asks before sensitive actions in private
Background and Drive sessions. No or a 55-second timeout blocks the action.
The terminal uses the same client for every request. In Drive, use
`open youtube.com` for a website. A bare name like `open youtube` asks
for an installed app. Background cannot launch a link without risking
a focus change. Use Drive for switching apps or opening sites.

Guide answers about the selected app without posting input. Keep it visible
for temporary points, circles, arrows and highlights. The cues disappear
after five seconds or when you press a key. Type a follow-up
to continue in the same session, `/history` to review this session's requests,
or Enter to finish. Dew pauses capture at this prompt. Use `/voice`
for a single spoken request.
Use `/talk` at the initial task prompt for spoken follow-ups. The Terra portable
build uses local Parakeet v3 for both commands. It tries CUDA first and switches
to CPU automatically on failure. Other builds use Windows desktop recognition.
Only text and normal screen context
go to the selected planner. Wait for Listening before your first request.
In Terra portable Drive, `/talk` listens
while actions run. Say “Wait, use a new tab” to stop the current task and
provide a correction. An unclear interruption asks you to repeat. The Windows bar keeps
listening through spoken replies in `/talk` when Windows reports active echo
cancellation on the default microphone and can bind it to the default speakers.
Speaking stops the reply and starts your next turn. When echo control is
unavailable or you choose **Take turns**, the mic pauses during replies.
Without echo control, Terra also drops mic audio during other playback on the
default output. Use the same default output for all apps.
Only completed transcripts go to Terra. In Drive `/talk`, say “Close the
current window” by itself to send Alt+F4 directly. Windows can still ask you to
save unsaved work. Drive and Background can act immediately.
Actions that still require approval are declined without a popup. Say “stop listening”,
press Esc during listening or playback, or stay silent for 12 seconds to end.
Terra portable Drive has no overall task deadline. Individual requests can still
time out. Press Esc twice to stop an active task. Longer runs can use more quota.
Use `/speak` to read the last
reply aloud. These commands do not start Live mode. For eligible Background
tasks, `/save NAME` stores the steps and request in
`~/.freefall/windows-routines.json`. Use `run NAME` in the same app.

### Terra bar with local speech

Build from the Dew root with Cargo. Use an isolated portable folder with an embedded Python 3.13 brain, its dependencies and the shared voice-runtime. Point the embedded Python path at this checkout's src folder. Verify freefall.__file__ before launching. The paths below are examples for a prepared development machine.

~~~powershell
cargo build --locked --manifest-path clients/Cargo.toml -p freefall-windows --bin freefall-windows
./scripts/setup_windows_stt.ps1 -Portable ../Dew-local -Trial ../terra-asr-trial -Model turbo
./scripts/setup_windows_stt.ps1 -Portable ../Dew-local -Trial ../terra-asr-trial -Model shunya
./scripts/setup_windows_tts.ps1 -Bundle ../Dew-local -Libra
~~~

Place the built executable under the portable bin directory. Run it with --bar and FREEFALL_TERRA_PORTABLE=1. Keep planner credentials outside Git.

Use Python 3.12 for Libra. Pass -InstallerPython with its executable path if needed. The embedded STT worker continues using Python 3.13.
Start only one copy of the new bar. The speech menu offers Whisper Large V3 Turbo
(default) and Shunya. Switch between tasks. The choice is remembered in
%LOCALAPPDATA%\Freefall\terra-stt. A warm worker does not open the mic.
Use /talk for speech and interruption with echo control. Local Libra speaks
short phrases with Hindi in Devanagari, while the bar shows Roman text.
The planner still receives the same task and screen context as before.

Desktop Drive checks the active window or selected tab before closing it.
An explicit request may close the last tab. Verified local selections can include files and folders. Network paths, reparse points, system files,
uncertain selections and unsupported volumes stop the action. Leave Windows
save prompts to the user. Permanent deletion, sending, submitting and overwriting
still require a fresh spoken answer such as “Yes, go ahead” or “No”.

To reproduce the local rendering benchmark, add --libra --passes 20 to the
Turbo or Shunya benchmark below. On the 4 GiB RTX 3050 Ti, short English,
Hindi and mixed phrases took 621/617/714 ms at p95 with Turbo and
626/610/726 ms with Shunya. These are synthesis times before playback.
Peak sampled dedicated usage across ten switches and concurrent renders was
2918 MiB. Standalone idle usage was 2565 MiB with Turbo and 2533 MiB
with Shunya. Running a separate benchmark worker alongside the bar reached
3918 MiB. In 20 mixed-language trials with muted device output, p95 was
797 ms to the first buffer and 31 ms from cancellation to acknowledgement.
These timings exclude the planner, microphone detection and audible output.
Synthetic or recorded input does not measure room echo or pronunciation.
### Prepared recognition assets

The Shunya option expects a local `shunya-ct` export of
[Zero STT Hinglish](https://huggingface.co/shunyalabs/zero-stt-hinglish)
and a trusted Python 3.13 `runtime` with faster-whisper 1.2.1, CTranslate2
4.9.4 and tokenizers 0.22.2. It reuses the portable CUDA and ONNX libraries.
Keep models and private recordings outside Git.

In /talk, Roman Hinglish previews can change. The bar uses approximate
spelling for display. Only original final words reach the selected planner.
Protected actions require fresh spoken approval.

```powershell
$python = "../Dew-local/brain/python/python.exe"
& $python -B scripts/bench_windows_parakeet.py --portable ../Dew-local --model shunya --replay --clips ../terra-asr-trial/clips
```

To add [Turbo](https://huggingface.co/mobiuslabsgmbh/faster-whisper-large-v3-turbo/tree/0a363e9161cbc7ed1431c9597a8ceaf0c4f78fcf),
place the pinned model and JSON files in ../terra-asr-trial/turbo-ct before setup. Select the model in the bar.

Use mono 16 kHz PCM16 WAVs. For direct timings omit `--replay`. Use
`--model parakeet` for the baseline. Use `--manifest tests/fixtures/voice-bench/windows-stt.csv` to list missing
cases and match file stems to case IDs. Review targets and negation manually.
The benchmark prints transcripts locally. Replay measures worker events from
detected onset and clip end, excluding UI rendering and planner latency.

Command results and replies go to stdout. The exit status is 0 when the task
is done, when you stopped it with Esc twice, or when there was no `--text`
(a connection check); 1 when the brain stopped the task, `--seconds` ran out
first or the run failed (no brain, for one), with the reason on stderr; 2 for bad arguments, including a blank
`--text`. The Linux client (`freefall-linux`) shares this runner.

If every build script fails on Windows with `LNK1104: cannot open file
...build_script_build-*.exe`, the checkout path is too long: files under
`clients\target` add about 130 characters, and the linker cannot open paths
over 260. Clone to a shorter path, or point Cargo at a short folder for the
session:

```powershell
$env:CARGO_TARGET_DIR = "C:\ft"
```

## What each part does

| Part | Windows API | Decisions (tested on any OS) |
|---|---|---|
| Process identity, window list | `OpenProcess` + `GetProcessTimes` (exited processes refused), `EnumWindows`, `IsWindowVisible`, `IsIconic`, `DWMWA_CLOAKED`, `DWMWA_EXTENDED_FRAME_BOUNDS` | `winlist.rs` |
| Capture, full screen | Windows.Graphics.Capture monitor item, D3D11 staging readback, WIC JPEG | `frame.rs` (crop, fit the longer edge to 1920) |
| Capture, Private mode | one capture item per top-level window of the target, composited on black; no window or a failed window capture means no frame; `Frame.owner` is the target | `frame.rs` (composite), `winlist.rs` (paint order) |
| Accessibility | `IUIAutomation`, `ElementFromHandleBuildCache` on the target's windows, one cache request (control view, subtree) | `uia.rs` (`to_ax`, rect mapping, re-locating an element) |
| Secure fields | `IsPassword` cached; the value is never in the cache request and is read afterwards for plain fields only, never for a password field or under one; a password field is never acted on by element | `uia.rs` (`reads_value`, `plan_act`) |
| Act, background | `InvokePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ValuePattern.SetValue`, `SetFocus`; raw lines as messages posted to the target's own windows (`WindowFromPoint` checked against the target; keys go to the target thread's focus window, or, when Windows reports none because the app is in the background, its caret window, active window, then topmost window). The pointer never moves. Shortcuts with modifiers need drive mode. | `uia.rs` (`plan_act`), `background.rs`, `winlist.rs` (`first_window`) |
| Act, drive | `SendInput`, every record tagged `EVENT_TAG` in `dwExtraInfo`; typed text goes one character per call with a 15 ms pause at every length (one burst lost and repeated characters in Windows 11 Notepad, and squeezing long lines down to 6 ms still corrupted 2,000-character runs, public #939); the brain refuses a Drive `type` line over 1,000 characters (about 15 s) and tells the model to split it; before each character after the first, a user key or button press, a scroll, lost hooks, a held modifier or another window in front stops the line and lets go of held keys; refused while the user holds left or right Shift, Ctrl, Alt or Win (keys the agent holds itself are left out); in Private mode every point and press must be on the target's window and keys go out only while it is in front; punctuation through `VkKeyScanExW` on the foreground layout | `keys.rs` (`drive`, `pace_typing`, `modifier_guard`, `require_on_target`) |
| Held keys and buttons | what the agent holds (`hold control`, `hold mouse`) is tracked and let go of on Esc twice, takeover, `release all`, a `SendInput` that Windows cuts short (including a character left half typed) and exit; `computer.input.nack` lists what was released | core `plan::Held`, `Input::release_all`; `keys.rs` |
| Esc twice, takeover | `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on their own thread, never swallowing input; the session polls them between brain messages and before every command; if the hook loop fails (`GetMessageW` returns -1) the session stops as if Esc was pressed twice | `hooks.rs`, core `safety.rs`, `session.rs` (`poll_user`) |

Esc twice stops the session in every mode. Takeover (user input interrupting
the agent) applies while commands run or the agent holds a key or button,
and not in background or guide mode, as in the macOS app: the rest of the
batch never runs and held keys are let go.

Esc twice may not reach Dew while a window running as administrator
has focus: Windows does not pass input meant for an elevated window to a
non-elevated process's hooks. Click a normal window first, or close the
terminal running `freefall-windows`. The client says so before the first frame.

In the Terra terminal choose S for Settings, type ON and choose D for Drive.
Use OFF to revoke access. The client exposes the same setting via
`freefall-windows --settings`. Drive needs a verified bundled brain and a
real task. It shares the primary display, foreground executable name and
pointer. Close sensitive windows first. Double Esc stops input. A privileged
window may block hooks. Drive can focus running apps, open Start menu
shortcuts, common folders and validated web or mail links. Drive reads controls only from the foreground window. Private sessions
remain scoped to the bound app.

The session sends `platform: "windows"` in `session.create`, so the brain plans
ctrl shortcuts (`cmd` is the Windows key there), the safety gate confirms
Shift+Delete and checks other combos for risk, and typed text goes through
the Windows shell deny rules.

Coordinates: the client is per-monitor DPI aware (v2), so global points are
physical pixels and every display reports scale 1. Full-screen capture uses
the primary monitor (display 1). At startup, `--private APP` picks the monitor
showing the largest part of the app's topmost visible window. It stays on
that monitor for the session. If you move the app to another monitor, start
a new session there.

## Tests

```
make test-windows      # every decision above, on any OS
make check-windows     # the real backends type-check for x86_64-pc-windows-msvc, warnings denied
make test-clients      # plus the real brain: tests/brain_platform.rs checks ctrl is planned for this client
```

`tests/e2e_windows.rs` runs on a real Windows desktop only (the
`windows-latest` CI job sets `FREEFALL_WINDOWS_E2E=1`): it starts the brain
with a scripted fake model and the fixture app (`src/bin/fixture.rs`: a Name
field, a Password field holding a known secret, a button), binds to the
fixture in Private mode, types into the field and presses the button through
UI Automation, and checks that the fixture saw the press, the secret never
appeared in any tree, every read and frame was the fixture's, a full-screen
frame is a JPEG of the primary display, and the hooks turn the user's Esc
twice into a stop while ignoring the agent's own tagged Esc.

## Windows CI coverage

The [CI workflow](../../.github/workflows/ci.yml) runs Clippy and the Rust
client tests on a Windows runner, then the desktop end-to-end tests against
the fixture app: capture, UI Automation and the hooks. The separate `msi` job
builds the installer, then installs, checks and removes it.

Try the release on your own setup and report differences, especially for
particular apps, Windows versions and display configurations.

## Packaging

`packaging/build-msi.ps1` builds `Dew-<version>-x64.msi` (WiX 5, pinned):
the release client in `bin\` (added to PATH), the python.org Windows
embeddable Python in `brain\python\` (version and SHA-256 pinned in the
script), the brain and its dependencies next to it, `freefall-brain.cmd`
to start it on loopback, and `freefall.cmd`, the legacy console launcher. Only
`bin\` goes on PATH, so `bin\freefall-brain.cmd` runs the brain launcher one
folder up: `freefall-brain.cmd` (arguments pass through, e.g. `--port 8799`)
and `freefall-windows` both work by name in a new terminal (public #1105).

- **Started by hand.** `freefall-windows` run from a terminal, without
  `--fake`, starts the bundled brain itself when nothing listens at `--brain`
  (public #1213: it used to stop at "connection refused"). It finds the brain
  one folder above its own `bin\` (`brain\python\python.exe`), runs it the
  way `freefall-brain.cmd` does on the `--brain` port, waits up to a minute
  for it to listen, prints its notes (a missing model key, for one), and
  stops it when the run ends; the brain also exits when the client's pipe to
  it closes. If the brain exits before it listens, never listens, or dies
  during the run, the error ends with the brain's own output, one `brain:`
  line each. `--fake` never starts one (it is the console launcher's check),
  and a client outside an install adds how to start a brain to "cannot reach
  the brain".

- **The brain proves it is ours.** A brain the client or the console launcher
  starts gets a fresh 32-byte owner token in `FREEFALL_OWNER_TOKEN` (the
  entry makes it with the bundled Python). Every client run sends a fresh
  nonce and HMAC-SHA256(token, "freefall owner app\n" + nonce) in
  `session.create` and needs HMAC-SHA256(token, "freefall owner brain\n" +
  nonce) back in `session.created`: the Mac app's handshake. Until then the
  client acts on nothing the brain sends (no command, element table or
  confirmation reply), and without it the run stops with "brain not
  verified" before any frame. The token never crosses the socket. If another
  program (not a Dew brain) holds the asked port, the client starts its
  brain on the next free one, up to 10 ports on. A brain started by hand
  (`freefall-brain.cmd`, no token) is used as it is, and the run prints
  "brain not verified: this launch did not start the brain".

- **A second launch.** The desktop shortcuts route to the running host.
  Independent CLI sessions still enforce brain ownership.
- **Providers.** Select and test a planner in the companion. The test sends
  synthetic pixels and may incur API charges. The bar lists available models
  and asks before testing a new one. ChatGPT uses Codex browser sign-in and
  reconnects on startup if the saved model and login are still available.
  Anthropic API requires a separately billed key. Saved API key sync under
  Providers is optional and separate from subscription sign-in.
  Local speech uses the Windows audio workers. The standalone CLI and MCP
  server retain their own provider configuration.
- **Installation.** The two Start menu shortcuts invoke the client with
  `--companion` or `--bar`. The optional console launcher remains available
  in the installation folder. Apps and features lists Dew.
- **Package check.** Before installing anything, the `msi` CI job and the
  release job run `scripts/ci/check_msi.py tables` on the built MSI. It reads
  the MSI's own database and fails unless it ships `freefall.cmd`, both
  `freefall-brain.cmd` copies, the client, the brain's `python.exe` and
  `LICENSE.txt`, the Dew and Dew Bar shortcuts, the PATH entry,
  the setup pages and the upgrade code. The v0.2.0 MSI had no launchers, no
  Start menu entry and no setup pages (public #1440, #1462). The same script
  runs locally with msitools: `python3 scripts/ci/check_msi.py tables <msi>`.
- **No Visual C++ runtime needed.** The client links the C runtime in
  (`+crt-static`): a clean Windows has no Visual C++ runtime, and the
  v0.2.0 client needed `VCRUNTIME140.dll`. The CI runners have that runtime,
  so the build checks the client's imports (`check_msi.py imports`) instead.
- **Install check.** The `msi` CI job and the release job run
  `packaging/check-msi.ps1` on the runner after the build. It installs the
  MSI silently and checks the Apps and features entry (name, version,
  publisher, uninstall command), the Start menu entry and its target, the
  installed files, that the installed brain imports, and, with the PATH a
  new terminal gets, that `freefall-brain.cmd` and `freefall-windows` are
  found by name and the brain starts by name. Then it uninstalls
  and checks that the entry, the Start menu entry and the folder are gone.

- **Signed Python.** Windows Smart App Control, which runs only signed or
  reputable code, blocked the unsigned `_asyncio.pyd` and `_overlapped.pyd` of
  the earlier standalone CPython, so the brain could not start (public #810).
  python.org's embeddable Python is signed, and the build fails unless every
  `.exe`, `.dll` and `.pyd` in it has a valid signature from an exact,
  expected signer, matched by certificate thumbprint and common name: the
  Python Software Foundation for everything except `vcruntime140.dll` and
  `vcruntime140_1.dll`, which are Microsoft's: their own signature ("Microsoft
  Windows Software Compatibility Publisher"), or the Windows system catalog's
  ("Microsoft Windows"), which Windows can report instead because it ships the
  same DLLs. The SHA-256 pin on the archive fixes the files themselves. A
  failed check lists every file that did not match.
- **Hash-locked dependencies,** as the macOS DMG does: every dependency is an
  exact pin in `pyproject.toml` (with `pywin32`, mcp's Windows-only
  dependency, under a `sys_platform == 'win32'` marker), installed from
  `scripts/brain-lock-windows.txt` (`python3 scripts/dmg_brain.py lock`
  regenerates it with `uv pip compile --python-platform x86_64-pc-windows-msvc
  --generate-hashes`) with `--require-hashes --no-deps`, wheels only, from
  PyPI only, with `PIP_CONFIG_FILE` set to the null device and no `PIP_*`
  variable from the build machine. The build fails if the lock and the pins
  differ or if pip installed anything that is not an exact pin. The embeddable
  Python has no pip, so a host Python of the same minor version installs into
  its `Lib\site-packages` through a throwaway build venv, and the brain itself
  is built offline (`--no-build-isolation --no-index`) with the locked
  setuptools.
- **Only what the brain runs,** as the macOS DMG does (`PRUNE_SITE` in
  `scripts/dmg_brain.py`). setuptools is left out after the build: its
  unsigned launchers would ship, and its `distutils-precedence.pth` would run
  at every brain start. Of pywin32 only what mcp imports stays: `pywintypes`,
  `win32api`, `win32con` and `win32job` (with `_win32sysloader` and the
  pywintypes DLL). Pythonwin, COM, ISAPI, the service host, the demos, tests,
  headers and the other extension modules are left out. The build, and the
  install check on the installed copy, import these modules and fail if they
  do not load.
- **Still unsigned:** the client and the compiled parts of some dependency
  wheels (cffi, cryptography, msgpack, pillow, pydantic-core, pywin32,
  rpds-py, websockets). The build prints them; Smart App Control judges those
  by reputation.
- **Isolated brain:** `freefall-brain.cmd` runs `python.exe -I -B`, so user
  site-packages, `PYTHONPATH` and `PYTHONUSERBASE` cannot load code into it.
- **No build-machine paths:** the client is built with `--remap-path-prefix`
  for the checkout and the cargo home, pip installs with `--no-compile`,
  `direct_url.json` and the console-script launchers are removed, byte-code is
  compiled once with
  `python -B -m compileall -f -s <stage> -p brain\python --invalidation-mode unchecked-hash`,
  and the build fails if any staged file still names the checkout, the stage
  folder or the cargo home.

It builds a file; it does not sign, upload or publish. The `msi` CI job runs it
on every pull request, with Python 3.13 as the host.

```
pwsh clients/windows/packaging/build-msi.ps1 -HostPython python
```

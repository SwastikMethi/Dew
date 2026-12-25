# Terra floating window: current design

This describes the Windows implementation in `clients/windows/src/win/bar.rs`.

## Appearance and layout

- A topmost, rounded black bar with orange primary controls, light text, a dark input background and a Windows drop shadow. It uses Segoe UI and scales with window DPI.
- The compact bar is approximately 334 × 62 logical pixels. It contains a microphone button, status, mode and target label, speech-model button, and a control for opening the command box. During a task, Stop replaces the expand control.
- The expanded view is approximately 402 × 110 logical pixels, growing to 402 × 210 when there is reply text. It adds a command field and Send button; replies, transcripts, notices and errors can appear underneath.
- Expansion and collapse animate when Windows animations are enabled. The bar stays within the monitor work area and can be dragged by its status/background. It is not manually resizable.

## Controls

- **Microphone:** starts listening; while listening it pauses the microphone, and while Terra is speaking it interrupts playback. Its icon and accessible label change with state.
- **Command box:** the keyboard/expand control opens text entry. Send starts a typed request. Follow-ups can be spoken or typed when requested.
- **Model:** a Windows popup menu selects Whisper Large V3 Turbo or Shunya. Model switching is disabled while busy and shows a loading status.
- **Mode and target:** one Windows popup combines Preview, Guide, Background and Drive with available apps. Drive targets the primary screen; other modes use the selected app. The same menu also contains local/cloud voice, interruption preferences and Exit Terra.
- **Stop:** cancels the active task. A consent request can replace the usual controls with Allow and Decline.

## Status and feedback

The status text reports states including Ready, Starting mic, Listening, Hearing you, Paused, Thinking, Working, Speaking, Your turn, Reply needed, Done, Stopped, Blocked and Error. Hearing you has moving bars; Thinking has pulsing dots; working, startup and loading states use a spinner. Done, Stopped, Blocked and Error have symbols. Speaking is shown as text and the microphone control changes to interrupt speech.

The window expands when needed to show replies, follow-up requests and errors. The bar can relocate if it covers a target Terra needs to interact with.

## Current design limitations

- Fixed-size layouts do not support user resizing.
- Model and mode selectors use native Windows popup menus; the mode menu also mixes several unrelated settings.
- Some controls rely primarily on icons and tooltips, so their behavior may not be obvious to a new user.
- The displayed status reflects frontend events; actual task, model and speech behavior depends on the backend and runtime.

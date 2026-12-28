# Dew security

## Report a vulnerability privately

Sign in to GitHub and [report the vulnerability to Dew’s maintainers](https://github.com/SwastikMethi/Dew/security/advisories/new). Include your Dew version, operating system, impact and steps to reproduce with dummy data. Remove credentials, personal information and screen contents. Keep vulnerability details out of public issues and website feedback.

## Before you start a task

Dew can see your desktop and operate apps with your permissions. Close sensitive windows, review the sharing prompt and check each proposed action before approving it. Screen content can contain misleading instructions. A safety check can miss an unsafe action.

- **Windows** shares the first display by default. The command-line client’s `--private` option limits capture to the selected app’s windows. Check the yellow capture border. UI Automation skips values in recognized password fields. Screenshots can still contain visible secrets, including custom controls and notifications.
- **Stopping** an active Windows task takes two presses of Esc. An elevated window can prevent Dew from receiving them. Focus a normal window and retry, or exit Dew from the tray. Hiding the bar leaves Dew running. Stopping cannot undo actions already completed.
- **macOS** uses Screen Recording and Accessibility permissions. The native app attempts to mask password fields and withholds frames when it cannot verify the focused field. Coverage depends on the app and browser. Custom controls and Python-only capture may expose sensitive content. Grant microphone access only if you use voice.

## Data and credentials

Review the provider named in the consent prompt before sharing a frame. A configured planner or verification service can receive screenshots, app text, typed requests, speech transcripts and relevant memory. Local Windows speech recognition and synthesis run on your PC. A hosted planner still receives task context. Cloud speech and Live modes can also send audio to their providers.

Guest provider keys last for the process. Optional Supabase sign-in enables account features including saved memory. Windows uses Credential Manager for local account secrets. Provider key sync stores keys in Supabase Vault and requires recent email verification for protected operations. Review saved memories before working with confidential data. Keep service-role keys out of client builds.

## Diagnostics and installation

Windows recovery records under `%LOCALAPPDATA%\Dew\Diagnostics` include timing, categories, attempts and outcomes. Dew cleans up records older than seven days at startup and hourly while running. Separate detailed session logs under `runs/` can include prompts, typed text and model output. Keep them private. Share only a redacted reason code and time when requesting help.

The Windows beta is unsigned. Compare the installer’s SHA-256 with the release checksum. Follow your organization’s policies and keep Windows protections enabled.

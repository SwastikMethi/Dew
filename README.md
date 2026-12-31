# Dew

![Dew emerges from the water, introduces Voice and Memory, then reveals the Windows tagline](assets/dew-reveal.gif)

Dew is a Windows companion with a floating bar. Type or speak a task and ask follow-up questions alongside the app you’re using.

## Windows beta

Dew 0.3.16 is an unsigned x64 beta. Check the [Releases page](https://github.com/SwastikMethi/Dew/releases) for availability. Verify the MSI’s SHA-256 against its published checksum before opening it. Windows may show a SmartScreen warning or block the unsigned installer under Smart App Control or your organization’s policy.

After successful interactive setup, the Windows installer automatically sends the Dew version and whether it was a fresh install or upgrade to [getdew.pages.dev](https://getdew.pages.dev/privacy#counts). No activity logs or device identifiers are included. Silent installs, repairs and removals send nothing.

After installing, open **Dew** from the Start menu or desktop. Use **Dew Bar** or **Ctrl+Space** to toggle the floating bar. Closing the dashboard leaves Dew running in the tray. Use **Exit Dew** from the tray to quit.

## Run from source

Start with the [Windows setup guide](clients/windows/README.md#terra-bar-with-local-speech) and [bar controls](FLOATING_WINDOW_CURRENT_DESIGN.md). Update checks are disabled until a signed release is available.

- **Listen** with Whisper Large V3 Turbo or Shunya. Download and select a recognizer under **Voice**.
- **Talk** using `/talk` for spoken replies from Libra. You can interrupt Dew while it speaks.
- Speech recognition and synthesis run locally. Your planner can receive task and screen context. Keep credentials outside the repository.

[Report a Dew issue](https://github.com/SwastikMethi/Dew/issues) | [Contributing](CONTRIBUTING.md)

## Attribution

Dew builds on Freefall by walidboulanouar and contributors, distributed under the [MIT license](LICENSE).

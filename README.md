# Dew

![Dew emerges from the water, introduces Voice and Memory, then reveals the Windows tagline](assets/dew-reveal.gif)

Dew brings Terra to Windows in a floating bar. Type a task or speak to Terra, then ask a follow-up without leaving the app you're using.

## Run from source

Start with the [Windows setup guide](clients/windows/README.md#terra-bar-with-local-speech) and [bar controls](FLOATING_WINDOW_CURRENT_DESIGN.md). You'll need the pinned Rust toolchain, a prepared Windows runtime, model files and a configured planner. There is no published Dew installer yet. Update checks are disabled until a signed release is available.

- **Listen** with Whisper Large V3 Turbo by default, or switch to Shunya in the bar.
- **Talk** using `/talk` for spoken replies from Libra. You can interrupt Terra while it speaks.
- Speech recognition and synthesis run locally. Your planner can receive task and screen context. Keep credentials outside the repository.

[Report a Dew issue](https://github.com/SwastikMethi/Dew/issues) | [Contributing](CONTRIBUTING.md)

## Attribution

Dew builds on Freefall by walidboulanouar and contributors, distributed under the [MIT license](LICENSE).

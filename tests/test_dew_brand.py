from pathlib import Path

from freefall.brain.prompt import system_prompt
from freefall.live.agent import LIVE_PROMPT
from freefall.providers.chatgpt import TOOL_PREAMBLE, TOOL_SPEC
from freefall.server.recovery import client_error

ROOT = Path(__file__).resolve().parents[1]


def test_dew_identity_keeps_the_tool_contract():
    for prompt in (system_prompt(), system_prompt(guide=True), system_prompt(guide=True, draw=False),
                   LIVE_PROMPT, TOOL_PREAMBLE, TOOL_SPEC["description"]):
        assert "Dew" in prompt and "Freefall" not in prompt
    assert TOOL_SPEC["name"] == "freefall_commands"


def test_keyboard_recovery_supports_both_clients():
    source = (ROOT / "clients/windows/src/keys.rs").read_text(encoding="utf-8")
    for name in ("Freefall", "Dew"):
        message = f"bad_command: release Shift, Ctrl, Alt and Win before {name} types"
        assert client_error(message) == message
        assert (message in source) == (name == "Dew")


def test_windows_confirmation_and_license():
    source = (ROOT / "clients/windows/src/win/input.rs").read_text(encoding="utf-8")
    assert 'w!("Dew")' in source and "Allow this Dew action?" in source
    license_text = (ROOT / "LICENSE").read_text(encoding="ascii")
    for author in ("Freefall contributors", "Swastik Methi"):
        assert f"Copyright (c) 2026 {author}" in license_text

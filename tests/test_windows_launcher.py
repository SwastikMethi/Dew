from unittest.mock import Mock

import pytest

from freefall import windows_launcher as launcher


@pytest.mark.parametrize("task", ["open youtube", "open youtube.com", "search for cats", 'compare "A" & B | %x% !'])
@pytest.mark.parametrize("mode", ["drive", "background", "guide", "dry-run"])
def test_one_client_path(monkeypatch, task, mode):
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    call = Mock(return_value=0)
    monkeypatch.setattr(launcher.subprocess, "call", call)
    assert launcher.run("chrome", task, mode, "client") == 0
    args = call.call_args.args[0]
    assert args[0] == "client" and args[-4:] == ["--mode", mode, "--text", task]
    assert args[3:5] == ["--seconds", str(2**64 - 1) if mode == "drive" else "300"]
    assert args[5:-4] == ([] if mode == "drive" else ["--private", "chrome"])
    call.assert_called_once()


def test_no_implicit_desktop():
    with pytest.raises(ValueError):
        launcher.run("", "test", "background", "client")

"""Pass terminal input as arguments to the standard Windows client."""

import os
import subprocess


def run(app: str, task: str, mode: str, client: str) -> int:
    if mode not in {"dry-run", "background", "drive", "guide"} or not task.strip():
        raise ValueError("Select a mode and enter a task.")
    # The client takes an unsigned 64-bit budget and polls for cancellation every 100 ms.
    seconds = (2**64 - 1) if mode == "drive" and os.getenv("FREEFALL_TERRA_PORTABLE") == "1" else 300
    args = [client, "--brain", os.environ.get("TERRA_BRAIN", "ws://127.0.0.1:18765/v1/session"), "--seconds", str(seconds)]
    if mode != "drive":
        if not app.strip():
            raise ValueError("Choose a running app for a private task.")
        args.extend(["--private", app.strip()])
    return subprocess.call([*args, "--mode", mode, "--text", task])


if __name__ == "__main__":
    try:
        raise SystemExit(run(os.environ.pop("TERRA_APP", ""), os.environ.pop("TERRA_TASK"),
                             os.environ.pop("TERRA_MODE"), os.environ.pop("TERRA_CLIENT")))
    except (OSError, ValueError, KeyError) as exc:
        raise SystemExit(f"Freefall: {exc}") from exc

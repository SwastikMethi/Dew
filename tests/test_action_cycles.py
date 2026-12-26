import asyncio

import pytest

from freefall.types import Frame
from test_brain import DISPLAY, _live


@pytest.mark.parametrize(
    "screens, stop_turn, warned",
    [
        ([b"results", b"search"] * 3, 6, True),
        ([b"page1", b"search", b"page2", b"search", b"page3", b"search"], None, False),
        ([b"results", b"search"] * 2 + [b"results", b"new page"], None, True),
        ([b"results", None] * 3, None, False),
    ],
    ids=["stalled-full-cycle", "new-results", "progress-after-warning", "no-fresh-frame"],
)
def test_action_cycles(screens, stop_turn, warned):
    scripts = ["click 10 10\n", "click 20 20\n"] * 3 + ['done "finished"\n']
    brain, provider, _, _ = _live(scripts, max_turns=len(scripts), verify_done=False, replan_check=False)
    execute = brain.executor.execute
    states = iter(screens)

    async def show_next_screen(cmd, frame):
        result = await execute(cmd, frame)
        if cmd.verb == "click":
            result.posted_t = brain.clock.now()
            screen = next(states)
            if screen is not None:
                brain.ring.push(Frame(screen, 1280, 831, result.posted_t + 0.001, display=DISPLAY))
        return result

    brain.executor.execute = show_next_screen
    result = asyncio.run(brain.run("collect the results"))
    assert result.status == ("stuck" if stop_turn else "done")
    assert result.turns == (stop_turn or len(scripts))
    warnings = [
        turn for turn, call in enumerate(provider.calls, 1)
        if "The same actions returned to the same screens" in call["messages"][1].content
    ]
    assert warnings == ([5] if warned else [])

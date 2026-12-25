import pytest

from freefall.brain.prompt import system_prompt


@pytest.mark.parametrize("draw", [True, False])
def test_answers_are_spoken_and_routine_summaries_are_quiet(draw):
    prompt = system_prompt(platform="windows", app_client=True, draw=draw)
    assert 'use say "..." to give the answer or requested result before done' in prompt
    assert 'Routine action summaries do not need a say' in prompt
    assert 'Keep the summary concise but preserve key facts needed for follow-ups' in prompt
    if draw:
        assert 'say a brief answer, then done' in prompt

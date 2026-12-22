"""Every Python block of the README PyPI shows runs, against the fake of control, as it is written."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

README = Path(__file__).parent.parent / "README.md"


def _blocks() -> list[str]:
    return re.findall(r"^```python\n(.*?)^```$", README.read_text(), flags=re.M | re.S)


def test_the_readme_has_its_examples() -> None:
    assert len(_blocks()) == 3


@pytest.mark.parametrize("at", range(3))
def test_each_example_runs(
    at: int, control: str, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.setenv("VIRTAX_API", control)
    monkeypatch.setenv("VIRTAX_API_KEY", "vk_readme")
    exec(compile(_blocks()[at], f"README block {at}", "exec"), {"__name__": "__readme__"})
    said = capsys.readouterr().out
    if at == 0:
        assert "exited 0" in said
    if at == 2:
        assert "is gone" in said

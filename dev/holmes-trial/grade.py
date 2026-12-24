#!/usr/bin/env python3
"""Grade an answer with the answer keys of dev/sim, by the rules sim.py applies to Basile.

usage: grade.py <scenario> <answer file>...

Evidence ids are Basile's own, so the citation point of sim.py is left out: the maximum is 9.
"""
import json
import re
import sys
from pathlib import Path

SCENARIOS = Path(__file__).resolve().parent.parent / "sim" / "scenarios"


def answer(path: Path) -> tuple[str, str]:
    """The final answer, and everything the tools returned."""
    text = path.read_text(encoding="utf-8")
    if path.suffix != ".json":
        return text, text
    data = json.loads(text)
    return data.get("result") or "", json.dumps(data.get("tool_calls") or [], ensure_ascii=False)


def grade(scenario: dict, conclusion: str, raw: str) -> dict:
    low = conclusion.lower()
    root = all(any(t in low for t in group) for group in scenario["root_cause_all"])
    secondary = any(
        all(any(t in line for t in group) for group in scenario["secondary_sentence_all"])
        for line in re.split(r"\n|\.\s", low)
    )
    decisive = scenario["decisive_evidence"]["term"] in raw
    # The whole answer is searched, ruled-out leads included: read each hit before counting it as an error.
    hits = [t for t in scenario.get("forbidden", []) if t in low]
    return {"score": root * 5 + secondary * 2 + decisive * 2, "root_cause": root, "secondary": secondary,
            "decisive_found": decisive, "forbidden_mentions": hits}


if __name__ == "__main__":
    if len(sys.argv) < 3 or not re.fullmatch(r"[a-z0-9-]+", sys.argv[1]):
        raise SystemExit(__doc__)
    key = json.loads((SCENARIOS / f"{sys.argv[1]}.json").read_text(encoding="utf-8"))
    for name in sys.argv[2:]:
        print(Path(name).name, json.dumps(grade(key, *answer(Path(name)))))

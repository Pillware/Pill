"""
The log lines a benchmark reads, and what it says when one of them disappears.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    Every number a benchmark records comes from a line the engine printed, so a
    renamed, reworded or dropped line is not a small thing: the phase it marks
    silently turns into part of the phase before it, and the metric keeps its
    name with a different meaning. That is drift, and a measurement that hides
    it reads as an improvement.

    A benchmark declares the lines it depends on as `LogToken`s and hands each
    finished launch's lines to `LogTokenLedger.check`. The ledger counts the
    launches each token appeared in, and `commit` writes the answer into the
    measurement: one `log_tokens.missing` sample per launch, and an attachment
    naming every token that did not appear with the pattern it looks for. The
    console and the viewer then say so plainly, so a run whose tokens are all
    there confirms the contract it relies on, and one that lost a token says
    which.

    A token is matched anywhere in the launch's output, not in a position: the
    order a benchmark reads its own timeline in is that benchmark's business,
    and a token that appears but no longer where it belongs still shows up in
    the phases, where its neighbours' times move.

--- SCRIPT ---
"""

# Standard library
import re
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Sequence, Union

# Current package
from .measurement import MeasurementRecorder
from .processes import TimedLine

PatternText = Union[str, "re.Pattern[str]"]
# The group a run's token verdict is recorded under.
LOG_TOKEN_GROUP = "Log tokens"


@dataclass(frozen=True)
class LogToken:
    """One log line a benchmark's numbers come from.

    `pattern` is a substring or a compiled pattern; an alternation states the
    lines any of which means the same thing (`loadable artifact loaded|watching
    for source changes`).
    """

    identifier: str
    label: str
    pattern: PatternText
    description: str = ""


def token_text(token: LogToken) -> str:
    """The pattern as a reader sees it in the report."""
    return token.pattern.pattern if isinstance(token.pattern, re.Pattern) else str(token.pattern)


def token_matches(token: LogToken, lines: Sequence[TimedLine]) -> bool:
    """Whether any of `lines` carries the token."""
    pattern = token.pattern
    if isinstance(pattern, str):
        return any(pattern in line.text for line in lines)
    return any(pattern.search(line.text) for line in lines)


def missing_tokens(lines: Sequence[TimedLine], tokens: Sequence[LogToken]) -> List[LogToken]:
    """The tokens `lines` does not carry, in the order they were declared."""
    return [token for token in tokens if not token_matches(token, lines)]


def milestone_token(milestone: Any) -> LogToken:
    """A startup milestone as a token: the line that ends the phase it marks."""
    return LogToken(
        milestone.identifier,
        milestone.phase_label,
        milestone.pattern,
        milestone.description,
    )


class LogTokenLedger:
    """Counts, launch by launch, which of a benchmark's log tokens appeared.

    A benchmark declares a token the first time it sees it, so a token list
    built at run time (one per surface, per case) needs no separate setup: a
    launch reports the tokens it looked for, and the ledger keeps the union in
    first-seen order.
    """

    def __init__(self) -> None:
        self._tokens: Dict[str, LogToken] = {}
        self._hits: Dict[str, int] = {}
        self._misses_per_launch: List[int] = []
        self.launches = 0

    def check(self, lines: Sequence[TimedLine], tokens: Sequence[LogToken]) -> List[LogToken]:
        """Records one launch's lines against `tokens`; returns the ones that did not appear."""
        self.launches += 1
        for token in tokens:
            if token.identifier not in self._tokens:
                self._tokens[token.identifier] = token
                self._hits[token.identifier] = 0
        missing = missing_tokens(lines, tokens)
        for token in tokens:
            if token not in missing:
                self._hits[token.identifier] += 1
        self._misses_per_launch.append(len(missing))
        return missing

    def declared(self) -> List[LogToken]:
        """Every token the run has looked for, in the order it first saw it."""
        return list(self._tokens.values())

    def missing(self) -> List[LogToken]:
        """The tokens at least one launch did not carry, in declaration order."""
        return [token for token in self._tokens.values() if self._hits[token.identifier] < self.launches]

    def missing_launches(self, token: LogToken) -> int:
        """How many launches did not carry `token`."""
        return self.launches - self._hits.get(token.identifier, 0)

    def summary(self) -> str:
        """One sentence for the report: `14 of 14 log tokens matched`."""
        total = len(self._tokens)
        missing = len(self.missing())
        if not total:
            return "no log tokens were declared"
        if not missing:
            return "{} of {} log tokens matched".format(total, total)
        return "{} of {} log tokens matched; {} did not appear".format(total - missing, total, missing)

    def attachment(self) -> Dict[str, Any]:
        """The `log_tokens` attachment: the verdict and every token the run looked for."""
        return {
            "launches": self.launches,
            "declared": len(self._tokens),
            "missing": [
                {
                    "id": token.identifier,
                    "label": token.label,
                    "pattern": token_text(token),
                    "description": token.description,
                    "launches_missing": self.missing_launches(token),
                }
                for token in self.missing()
            ],
        }

    def commit(self, recorder: MeasurementRecorder) -> None:
        """Writes this ledger into the measurement: the samples, the attachment and a note.

        A run that declared no token (a benchmark that has not adopted the
        check yet) records nothing, so nothing claims a contract it did not
        check.
        """
        if not self._tokens or not self.launches:
            return
        for count in self._misses_per_launch:
            recorder.add_sample(
                "log_tokens.missing",
                float(count),
                label="log tokens that did not appear",
                unit="count",
                better="lower",
                group=LOG_TOKEN_GROUP,
                description=(
                    "How many of the log lines this benchmark reads were absent from a launch. A non-zero value "
                    "means the engine's log text drifted and the phases it feeds no longer measure what they say."
                ),
            )
        missing = self.missing()
        if missing:
            recorder.note(
                "log drift: {}. The lines themselves are in the run's `log_tokens` attachment.".format(
                    ", ".join(token.label for token in missing)
                )
            )
        recorder.attach("log_tokens", self.attachment())

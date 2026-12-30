"""Reads what `presentation_probe` prints. All times in the log are microseconds."""

from dataclasses import dataclass, field


@dataclass
class PresentationLog:
    commits: dict = field(default_factory=dict)
    callbacks: dict = field(default_factory=dict)
    presented: dict = field(default_factory=dict)
    discarded: dict = field(default_factory=dict)
    targets: dict = field(default_factory=dict)

    @classmethod
    def parse(cls, text):
        log = cls()
        events = {
            "commit": log.commits,
            "callback": log.callbacks,
            "presented": log.presented,
            "discarded": log.discarded,
            "target": log.targets,
        }
        # The last line can be incomplete while the probe still writes.
        for line in text.splitlines(keepends=True):
            if not line.endswith("\n"):
                break
            kind, *numbers = line.split()
            if kind in events:
                frame, at = map(int, numbers[:2])
                events[kind][frame] = at
        return log

    def callbacks_between(self, start, end):
        return sorted(at for at in self.callbacks.values() if start <= at < end)

    def unanswered(self, start, end):
        """The frames sent in this time that got no presentation feedback."""
        answered = self.presented.keys() | self.discarded.keys()
        return [
            frame
            for frame, at in self.commits.items()
            if start <= at < end and frame not in answered
        ]


def percentile(values, share):
    if not values:
        return None
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(share * len(ordered)))]


def gaps_ms(times):
    return [(later - earlier) / 1000 for earlier, later in zip(times, times[1:])]

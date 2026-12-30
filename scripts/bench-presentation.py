"""Measure frame pacing, idle cost and recovery of a nested compositor.

Give more than one LABEL=PATH to compare builds. The runs alternate between
the builds, so a change in the load of the machine reaches both.

The numbers come from outside the compositor: the events that a client gets,
the frames that the host gets, and the CPU time and voluntary context switches of the process.
They do not include the display, the kernel driver or a GPU. A nested
compositor stamps a frame when the host takes it, not when light leaves a
panel.
"""

import argparse
import json
import math
import os
import platform
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from nested_session import NestedSession, now_us, wait_for
from presentation_log import gaps_ms, percentile

ROOT = Path(__file__).resolve().parents[1]
SETTLE_SECONDS = 1.5
HELD_COMMIT_MS = 5000
APP = "presentation-bench"
HIDDEN = "presentation-bench-hidden"
ANSWER_US = 200_000


def pacing(log, start, end):
    callbacks = log.callbacks_between(start, end)
    gaps = gaps_ms(callbacks)
    seconds = (end - start) / 1e6
    presented = [frame for frame, at in log.commits.items()
                 if start <= at < end and frame in log.presented]
    delays = [(log.presented[frame] - log.commits[frame]) / 1000 for frame in presented]
    return {
        "callbacks_per_second": len(callbacks) / seconds,
        "callback_gap_p50_ms": percentile(gaps, 0.5),
        "callback_gap_p95_ms": percentile(gaps, 0.95),
        "callback_gap_max_ms": max(gaps, default=None),
        "commit_to_shown_p50_ms": percentile(delays, 0.5),
        "frames_presented": len(presented),
        "frames_unanswered": len(log.unanswered(start, end - ANSWER_US)),
    }


def idle(open_session, seconds):
    """One window that does not change."""
    with open_session() as session:
        session.start("multi_monitor_probe", "spawn", 1, "--app-id", APP)
        session.wait_for_windows(APP)
        time.sleep(SETTLE_SECONDS)
        return session.measure(seconds)


def client_pacing(open_session, seconds, workspace=None):
    with open_session() as session:
        session.start("presentation_probe", "animate", APP, log="client.log", workspace=workspace)
        session.wait_for_windows(APP)
        time.sleep(SETTLE_SECONDS)
        start = now_us()
        usage = session.measure(seconds)
        return usage | pacing(session.log("client.log"), start, now_us())


def animated(open_session, seconds):
    """A visible client that draws on each callback."""
    return client_pacing(open_session, seconds)


def hidden(open_session, seconds):
    """The same client on a workspace that no output shows."""
    return client_pacing(open_session, seconds, workspace=2)


def held_commit(open_session, _):
    """A still window with one frame that is due later."""
    with open_session() as session:
        client = session.start(
            "presentation_probe", "timed", APP, HELD_COMMIT_MS, log="client.log"
        )
        session.wait_for_windows(APP)
        wait_for(
            lambda: session.log("client.log").targets,
            [session.compositor, client],
            seconds=10,
            interval=0.01,
        )
        time.sleep(SETTLE_SECONDS)
        usage = session.measure(HELD_COMMIT_MS / 1000 - SETTLE_SECONDS - 0.5)
        time.sleep(1)
        log = session.log("client.log")
        frame, target = next(iter(log.targets.items()))
        released, shown = log.callbacks.get(frame), log.presented.get(frame)
        return usage | {
            "released_after_target_ms": released and (released - target) / 1000,
            "shown_after_target_ms": shown and (shown - target) / 1000,
        }


def interrupted(open_session, seconds):
    """Workspace switches that each interrupt the one before."""
    with open_session() as session:
        session.start("multi_monitor_probe", "spawn", 1, "--app-id", APP)
        session.start("multi_monitor_probe", "spawn", 1, "--app-id", HIDDEN, workspace=2)
        session.wait_for_windows(APP)
        session.wait_for_windows(HIDDEN)
        time.sleep(SETTLE_SECONDS)
        session.run("multi_monitor_probe", "activate", "winit", "2,1,2,1,2")
        still = session.wait_until_still()
        return {"still_after_ms": still * 1000} | session.measure(seconds)


def output_loss(open_session, seconds):
    """The output goes and comes back in the middle of a workspace switch.

    Both clients are on hidden workspaces until the output is back."""
    with open_session(outputs=2) as session:
        session.start("presentation_probe", "animate", APP, log="client.log")
        session.start("presentation_probe", "animate", HIDDEN, log="hidden.log", workspace=2)
        session.wait_for_windows(APP)
        session.wait_for_windows(HIDDEN)
        time.sleep(SETTLE_SECONDS)

        def longest_silence(name, start):
            callbacks = session.log(name).callbacks_between(start, now_us())
            return max(gaps_ms([start, *callbacks, now_us()]))

        result = {}
        for step, setting in (("lost", ["winit-1", "off=true"]), ("returned", ["winit-1"])):
            survivor = "winit-1" if step == "lost" else "winit-2"
            session.run("multi_monitor_probe", "activate", survivor, "2,1")
            start = now_us()
            session.run("wlr_outputs", "--apply", *setting)
            time.sleep(seconds)
            result[f"{step}_visible_silence_ms"] = longest_silence("client.log", start)
            result[f"{step}_hidden_silence_ms"] = longest_silence("hidden.log", start)
        return result


SCENARIOS = {
    scenario.__name__: scenario
    for scenario in (idle, animated, hidden, held_commit, interrupted, output_loss)
}


def build(text):
    label, separator, path = text.partition("=")
    if not separator:
        label, path = "compositor", text
    path = Path(path).resolve()
    if not path.is_file() or not os.access(path, os.X_OK):
        raise argparse.ArgumentTypeError(f"{path} is not a program")
    return label, path


def arguments():
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug"
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("builds", nargs="*", type=build, metavar="LABEL=PATH")
    parser.add_argument("--examples", type=Path, default=target / "examples")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--scenario", action="append", choices=SCENARIOS)
    parser.add_argument("--json", type=Path, help="write each run to this file")
    parsed = parser.parse_args()
    parsed.builds = parsed.builds or [build(str(target / "compositor"))]
    if parsed.runs < 1 or not math.isfinite(parsed.seconds) or parsed.seconds <= 0:
        parser.error("--runs and --seconds must be positive")
    if len(dict(parsed.builds)) != len(parsed.builds):
        parser.error("give each build a different label")
    return parsed


def shown(value):
    return "-" if value is None else f"{value:.1f}"


def summary(samples):
    values = [value for value in samples if value is not None]
    if not values:
        return "-"
    return f"{shown(statistics.median(values))} ({shown(min(values))}..{shown(max(values))})"


def report(results, labels):
    print("Each value is the median and the range of the runs.")
    for scenario, runs in results.items():
        print(f"\n{scenario}: {SCENARIOS[scenario].__doc__.splitlines()[0]}")
        print(f"  {'':28}" + "".join(f"{label:>30}" for label in labels))
        for metric in runs[labels[0]][0]:
            row = (summary([run[metric] for run in runs[label]]) for label in labels)
            print(f"  {metric:28}" + "".join(f"{cell:>30}" for cell in row))


def main():
    options = arguments()
    labels = [label for label, _ in options.builds]
    names = options.scenario or list(SCENARIOS)
    results = {name: {label: [] for label in labels} for name in names}
    for run in range(options.runs):
        ordered = options.builds if run % 2 == 0 else options.builds[::-1]
        for name in names:
            for label, compositor in ordered:
                with tempfile.TemporaryDirectory(prefix="crown-bench-") as scratch:
                    def open_session(outputs=1):
                        return NestedSession(
                            compositor, options.examples.resolve(), Path(scratch), outputs
                        )

                    results[name][label].append(SCENARIOS[name](open_session, options.seconds))
    if options.json:
        record = {
            "kernel": platform.release(),
            "cpus": os.cpu_count(),
            "load_average": os.getloadavg(),
            "software_rendering": os.environ.get("LIBGL_ALWAYS_SOFTWARE") == "1",
            "seconds": options.seconds,
            "builds": {
                label: subprocess.run(
                    ["sha256sum", path], stdout=subprocess.PIPE, text=True, check=True
                ).stdout.split()[0]
                for label, path in options.builds
            },
            "results": results,
        }
        options.json.write_text(json.dumps(record, indent=1) + "\n")
    report(results, labels)


if __name__ == "__main__":
    main()

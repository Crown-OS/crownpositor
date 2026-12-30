"""Run the compositor's display regressions on a private headless Weston host."""

import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROBES = (
    "multi_monitor",
    "presentation",
    "hidden_toplevel",
    "keyboard_focus",
    "input",
    "window_capture",
)
SUITES = (
    "cursor_capture",
    "hidden_toplevel",
    "input",
    "keyboard_focus",
    "multi_monitor",
    "presentation",
    "session_startup",
    "termination",
    "unplugged_monitor",
    "window_capture",
    "window_capture_colors",
)


def environment(root):
    env = os.environ.copy()
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "WORKSPACE"):
        env.pop(key, None)
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    env.setdefault("CARGO_BUILD_JOBS", "2")
    env.update(
        HOME=str(root),
        XDG_RUNTIME_DIR=str(root),
        TMPDIR=str(root),
        CROWN_CONFIG_DIR=str(root / "config/crownos"),
        CROWN_CONFIG_LAYERS="",
        CROWN_CONFIG_HISTORY="",
        CARGO_TERM_COLOR="never",
        LIBGL_ALWAYS_SOFTWARE="1",
        PYTHONDONTWRITEBYTECODE="1",
    )
    for location in ("CONFIG", "CACHE", "STATE", "DATA"):
        env[f"XDG_{location}_HOME"] = str(root / location.lower())
    return env


def check(root):
    env = environment(root)
    cargo = ["--locked", "-p", "compositor"]
    examples = [arg for probe in PROBES for arg in ("--example", f"{probe}_probe")]
    examples.extend(["--example", "wlr_outputs"])
    suites = [arg for suite in SUITES for arg in ("--test", f"nested_{suite}")]
    tests = ["cargo", "test", *cargo, *suites, "--no-fail-fast"]
    subprocess.run(
        ["cargo", "build", *cargo, "--bin", "compositor", *examples],
        env=env,
        cwd=ROOT,
        check=True,
    )
    subprocess.run([*tests, "--no-run"], env=env, cwd=ROOT, check=True)

    host = [
        "weston",
        "--no-config",
        "--backend=headless",
        "--renderer=pixman",
        "--shell=kiosk-shell.so",
        "--width=1080",
        "--height=720",
        "--idle-time=0",
        "--socket=host",
    ]
    with subprocess.Popen(host, env=env, cwd=ROOT) as weston:
        try:
            socket = root / "host"
            deadline = time.monotonic() + 30
            while not socket.is_socket():
                if weston.poll() is not None:
                    raise RuntimeError(f"Weston exited with {weston.returncode}")
                if time.monotonic() >= deadline:
                    raise TimeoutError("Weston did not create its Wayland socket")
                time.sleep(0.05)

            env["WAYLAND_DISPLAY"] = str(socket)
            session = ["timeout", "--kill-after=5s", "5m", "dbus-run-session", "--"]
            result = subprocess.run(
                [
                    *session,
                    *tests,
                    "--",
                    "--ignored",
                    "--test-threads=1",
                    "--format=pretty",
                ],
                cwd=ROOT,
                env=env,
                stdout=subprocess.PIPE,
                text=True,
                check=False,
            )
            print(result.stdout, end="", flush=True)
            result.check_returncode()
            passed = re.findall(
                r"^test result: ok\. [1-9]\d* passed", result.stdout, re.MULTILINE
            )
            if len(passed) != len(SUITES):
                raise RuntimeError("One or more nested test suites did not run")
            subprocess.run(
                [*session, sys.executable, "scripts/check-frames.py"],
                cwd=ROOT,
                env=env,
                check=True,
            )
        finally:
            weston.terminate()
            try:
                weston.wait(timeout=5)
            except subprocess.TimeoutExpired:
                weston.kill()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="crown-display-", dir="/tmp") as temporary:
        check(Path(temporary))

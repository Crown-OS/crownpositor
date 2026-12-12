"""Compare two-buffer damage tracking with full repaints on a nested display."""

from contextlib import ExitStack
import os
from pathlib import Path
import subprocess
import tempfile
import time


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def wait_for(predicate, processes):
    deadline = time.monotonic() + 90
    while not predicate():
        for process in processes:
            if process.poll() is not None:
                raise RuntimeError(f"{process.args[0]} exited with {process.returncode}")
        if time.monotonic() > deadline:
            raise TimeoutError("Timed out waiting for the nested compositor")
        time.sleep(0.1)


def run(root):
    host = Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "debug"
    config = root / "config"
    config.mkdir()
    env = dict(os.environ, XDG_RUNTIME_DIR=str(root), CROWN_CONFIG_DIR=str(config))
    env.pop("WORKSPACE", None)
    settings = dict(
        WAYLAND_DISPLAY=str(host),
        CROWN_BACKEND="winit",
        CROWN_NESTED_OUTPUTS="1",
        CROWN_DEBUG_FRAMES=str(root),
        CROWN_DEBUG_SPIN="1",
        CROWN_DEBUG_SHADOW="1",
        CROWN_DEBUG_BY_FRAME="1",
        CROWN_DEBUG_DUMP="1-60",
        CROWN_DEBUG_THRESHOLD="0",
        CROWN_DEBUG_SCRIPT="5:overview,16:overview,31:ws@1,45:ws@0,60:snap",
    )
    with ExitStack() as stack:
        app = subprocess.Popen([target / "compositor"], env=env | settings)
        stack.callback(stop, app)
        wait_for((root / "wayland-1").is_socket, [app])
        probe = subprocess.Popen(
            [target / "examples/multi_monitor_probe", "spawn", "2", "--app-id", "animation-test"],
            env=env | {"WAYLAND_DISPLAY": "wayland-1"},
        )
        stack.callback(stop, probe)
        final = root / "f00060.ref.ppm"
        wait_for(lambda: final.exists() and final.stat().st_size == (
            root / "f00060.inc.ppm"
        ).stat().st_size, [app, probe])

    # A step without damage emits no pair. Reject a run with no visible motion.
    frames = sorted(root.glob("f*.inc.ppm"))
    first = frames[0].read_bytes()
    changed = False
    for frame in frames:
        pixels = frame.read_bytes()
        reference = frame.with_name(frame.name.replace(".inc.", ".ref."))
        if pixels != reference.read_bytes():
            raise RuntimeError(f"Incremental repaint differs at {frame.name}")
        changed |= pixels != first
    if not changed:
        raise RuntimeError("No visible change during the animation")
    print(f"{len(frames)} incremental frames matched full repaints")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="crownpositor-frames-") as scratch:
        run(Path(scratch))

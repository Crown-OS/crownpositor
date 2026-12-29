"""Compare two-buffer damage tracking with full repaints on a nested display."""

import os
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from frame_check import compare_frames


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
    last_step = 68
    trace = root / "compositor.log"
    settings = {
        "WAYLAND_DISPLAY": str(host),
        "RUST_LOG": "warn,compositor::backend::debug_frames=info",
        "NO_COLOR": "1",
        "CROWN_BACKEND": "winit",
        "CROWN_NESTED_OUTPUTS": "1",
        "CROWN_DEBUG_FRAMES": str(root),
        "CROWN_DEBUG_SPIN": "1",
        "CROWN_DEBUG_SHADOW": "1",
        "CROWN_DEBUG_BY_FRAME": "1",
        "CROWN_DEBUG_DUMP": f"1-{last_step}",
        "CROWN_DEBUG_THRESHOLD": "0",
        "CROWN_DEBUG_SCRIPT": f"5:overview,16:overview,31:ws@1,45:ws@0,{last_step}:snap",
    }
    with ExitStack() as stack:
        output = stack.enter_context(trace.open("wb"))
        app = subprocess.Popen([target / "compositor"], env=env | settings, stdout=output)
        stack.callback(stop, app)
        wait_for((root / "wayland-1").is_socket, [app])
        probe = subprocess.Popen(
            [target / "examples/multi_monitor_probe", "spawn", "2", "--app-id", "animation-test"],
            env=env | {"WAYLAND_DISPLAY": "wayland-1"},
        )
        stack.callback(stop, probe)
        frame = root / f"f{last_step:05}.inc.ppm"
        reference = root / f"f{last_step:05}.ref.ppm"
        wait_for(
            lambda: reference.exists() and reference.stat().st_size == frame.stat().st_size,
            [app, probe],
        )

    pairs, partial = compare_frames(root, trace.read_text(), last_step, minimum_partial=10)
    print(f"{pairs} incremental frames matched full repaints, including {partial} partial repaints")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="crownpositor-frames-") as scratch:
        run(Path(scratch))

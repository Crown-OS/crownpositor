"""A nested compositor on the host display in WAYLAND_DISPLAY, and what it costs."""

import os
import re
import subprocess
import time
from contextlib import ExitStack
from dataclasses import dataclass
from pathlib import Path

from presentation_log import PresentationLog

SOCKET = "wayland-1"
HOST_COMMIT = re.compile(rb"-> wl_surface[@#]\d+\.commit\(")
CLOCK_TICKS_PER_SECOND = os.sysconf("SC_CLK_TCK")


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def require_running(processes):
    for process in processes:
        if process.poll() is not None:
            raise RuntimeError(f"{process.args[0]} exited with {process.returncode}")


def wait_for(predicate, processes, seconds=90, interval=0.1):
    deadline = time.monotonic() + seconds
    while not predicate():
        require_running(processes)
        if time.monotonic() > deadline:
            raise TimeoutError("Timed out waiting for the nested compositor")
        time.sleep(interval)


def now_us():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000


def thread_voluntary_switches(task):
    try:
        status = (task / "status").read_text()
    except (FileNotFoundError, ProcessLookupError):
        return 0
    return int(re.search(r"^voluntary_ctxt_switches:\s*(\d+)", status, re.MULTILINE)[1])


@dataclass(frozen=True)
class Usage:
    """What the compositor process used from its start until `at`."""

    at: float
    cpu_ms: float
    voluntary_switches: int
    host_frames: int

    def since(self, earlier):
        seconds = self.at - earlier.at
        return {
            "cpu_percent": (self.cpu_ms - earlier.cpu_ms) / seconds / 10,
            "voluntary_switches_per_second": (self.voluntary_switches - earlier.voluntary_switches) / seconds,
            "host_frames": self.host_frames - earlier.host_frames,
            "host_frames_per_second": (self.host_frames - earlier.host_frames) / seconds,
        }


class NestedSession(ExitStack):
    """Stops each program it started when the session ends."""

    def __init__(self, compositor, examples, root, outputs=1):
        super().__init__()
        self.root = root
        self.examples = examples
        self.trace = root / "host-protocol.log"
        self.client = dict(os.environ, XDG_RUNTIME_DIR=str(root), WAYLAND_DISPLAY=SOCKET)
        for key in ("WORKSPACE", "CROWN_NESTED_NAMES", "CROWN_NESTED_EDID", "CROWN_DEBUG_SPIN"):
            self.client.pop(key, None)
        config = root / "config"
        config.mkdir()
        probe = examples / "multi_monitor_probe"
        (config / "agents.ron").write_text(f'(trusted_executables: ["{probe}"])\n')
        host = Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
        environment = self.client | {
            "WAYLAND_DISPLAY": str(host),
            "WAYLAND_DEBUG": "client",
            "RUST_LOG": "warn",
            "CROWN_BACKEND": "winit",
            "CROWN_NESTED_OUTPUTS": str(outputs),
            "CROWN_CONFIG_DIR": str(config),
            # The system layer starts the panels, which add their own frames.
            "CROWN_CONFIG_LAYERS": "",
            "CROWN_CONFIG_HISTORY": "",
            "CROWN_XWAYLAND_SATELLITE": "/nonexistent/xwayland-satellite",
            "DBUS_SESSION_BUS_ADDRESS": "unix:path=/nonexistent/bus",
        }
        trace = self.enter_context(self.trace.open("wb"))
        self.compositor = subprocess.Popen(
            [compositor], env=environment, stdout=subprocess.DEVNULL, stderr=trace
        )
        self.callback(stop, self.compositor)
        self.processes = [self.compositor]
        try:
            wait_for((root / SOCKET).is_socket, [self.compositor])
        except BaseException:
            self.close()
            raise

    def start(self, probe, *arguments, log=None, workspace=None):
        environment = self.client | ({"WORKSPACE": str(workspace)} if workspace else {})
        output = self.enter_context(open(self.root / log, "wb")) if log else subprocess.DEVNULL
        process = subprocess.Popen(
            [self.examples / probe, *map(str, arguments)], env=environment, stdout=output
        )
        self.callback(stop, process)
        self.processes.append(process)
        return process

    def run(self, probe, *arguments):
        return subprocess.run(
            [self.examples / probe, *map(str, arguments)],
            env=self.client,
            stdout=subprocess.PIPE,
            text=True,
            check=True,
            timeout=30,
        ).stdout

    def wait_for_windows(self, app_id, count=1):
        wait_for(
            lambda: self.run("multi_monitor_probe", "placements").count(f"app_id={app_id} ")
            >= count,
            self.processes,
        )

    def log(self, name):
        require_running(self.processes)
        return PresentationLog.parse((self.root / name).read_text())

    def usage(self):
        require_running(self.processes)
        process = Path("/proc") / str(self.compositor.pid)
        # The process name can hold spaces, so count the fields after it.
        fields = (process / "stat").read_text().rpartition(")")[2].split()
        ticks = int(fields[11]) + int(fields[12])
        voluntary_switches = sum(
            thread_voluntary_switches(task) for task in (process / "task").iterdir()
        )
        return Usage(
            at=time.monotonic(),
            cpu_ms=ticks * 1000 / CLOCK_TICKS_PER_SECOND,
            voluntary_switches=voluntary_switches,
            host_frames=len(HOST_COMMIT.findall(self.trace.read_bytes())),
        )

    def measure(self, seconds):
        before = self.usage()
        time.sleep(seconds)
        return self.usage().since(before)

    def wait_until_still(self, quiet=0.5, limit=20):
        """The seconds until the last frame. Fails when frames never stop."""
        started = last_frame = time.monotonic()
        frames = self.usage().host_frames
        while time.monotonic() - last_frame < quiet:
            if time.monotonic() - started > limit:
                raise TimeoutError(f"The compositor still draws after {limit} s")
            time.sleep(0.01)
            drawn = self.usage().host_frames
            if drawn != frames:
                frames, last_frame = drawn, time.monotonic()
        return last_frame - started

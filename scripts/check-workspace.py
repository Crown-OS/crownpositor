"""Check dependency direction between compositor subsystems without building them."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
# Private libraries can use earlier groups and shared libraries such as protocols.
LAYERS = (
    ("core", "animation", "backend", "gpu", "color", "wayland", "session"),
    ("backend-kms", "backend-winit", "layout", "display"),
    ("shell", "effects"),
    ("renderer", "input", "capture"),
)
level = {
    f"crownpositor-{name}": index
    for index, group in enumerate(LAYERS)
    for name in group
}
metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
    cwd=ROOT,
))
packages = {
    package["name"]: package
    for package in metadata["packages"]
    if package["name"].startswith("crownpositor-") and package["name"] != "crownpositor-control"
}
if packages.keys() != level.keys():
    raise SystemExit(f"Update layer assignments for {sorted(packages.keys() ^ level.keys())}")
for name, package in packages.items():
    directory = name.removeprefix("crownpositor-")
    if Path(package["manifest_path"]) != ROOT / directory / "Cargo.toml":
        raise SystemExit(f"Expected {name} at {directory}/Cargo.toml")
    for dependency in package["dependencies"]:
        target = dependency["name"]
        if target == "compositor" or level.get(target, -1) >= level[name]:
            raise SystemExit(f"Unexpected dependency from {name} to {target}")
print(f"Checked {len(packages)} compositor crates")

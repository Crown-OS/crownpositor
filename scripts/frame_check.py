"""Check pairs from the compositor's binary RGB frame dump."""

import re

HEADER = re.compile(rb"P6\n([1-9][0-9]*) ([1-9][0-9]*)\n255\n")


def compare_frames(root):
    # A step without damage emits neither file. Either file requires its peer.
    steps = {path.name.partition(".")[0] for path in root.glob("f*.*.ppm")}
    first = None
    changed = False
    for step in sorted(steps):
        frame = root / f"{step}.inc.ppm"
        reference = root / f"{step}.ref.ppm"
        if not frame.is_file() or not reference.is_file():
            raise RuntimeError(f"Missing frame at {step}")
        pixels = frame.read_bytes()
        if pixels != reference.read_bytes():
            raise RuntimeError(f"Incremental repaint differs at {frame.name}")
        header = HEADER.match(pixels)
        if not header or len(pixels) != header.end() + 3 * int(header[1]) * int(header[2]):
            raise RuntimeError(f"Incomplete RGB frame at {step}")
        if first is None:
            first = pixels
        changed |= pixels != first
    if not changed:
        raise RuntimeError("No visible change during the animation")
    return len(steps)

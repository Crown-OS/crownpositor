"""Check pairs from the compositor's binary RGB frame dump."""

import re

HEADER = re.compile(rb"P6\n([1-9][0-9]*) ([1-9][0-9]*)\n255\n")
DIFF = re.compile(r"debug diff frame=(\d+) age=(\d+) .*?damage=\[([^\]]*)\]")
RECT = re.compile(r"\(-?\d+, -?\d+, (\d+), (\d+)\)")


def compare_frames(root, trace, last_step, minimum_partial):
    # A step without damage emits no pair. Use the render trace to detect
    # steps where the compositor drew a frame but both writes failed.
    damage = {}
    for number, age, rectangles in DIFF.findall(trace):
        if 1 <= int(number) <= last_step:
            area = sum(int(w) * int(h) for w, h in RECT.findall(rectangles))
            damage[f"f{int(number):05}"] = area if age == "2" else 0
    steps = {path.name.partition(".")[0] for path in root.glob("f*.*.ppm")}
    first = None
    changed = False
    partial = 0
    for step in sorted(steps | damage.keys()):
        if step not in damage:
            raise RuntimeError(f"No render trace for {step}")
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
        if 0 < damage[step] < int(header[1]) * int(header[2]):
            partial += 1
        if first is None:
            first = pixels
        changed |= pixels != first
    if not changed:
        raise RuntimeError("No visible change during the animation")
    if partial < minimum_partial:
        raise RuntimeError(f"Only {partial} partial repaints, need {minimum_partial}")
    return len(steps), partial

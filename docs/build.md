# Building the compositor workspace

Use stable Rust with rustfmt and Clippy, plus Python 3.9 or newer. Keep these checkouts in the same
parent directory. The revisions below identify the source used for the
workspace split, with Smithay pinned by Cargo.lock.

| Crown-OS repository | Baseline revision |
|---|---|
| [crownos-config](https://github.com/Crown-OS/crownos-config) | `2719e048b5ae98c3c02a3887adc86cf7fcb586e4` |
| [crownos-ipc](https://github.com/Crown-OS/crownos-ipc) | `7f43f922dc5b9eeb7f423ba148927814b20af21e` |
| [crownos-plugins](https://github.com/Crown-OS/crownos-plugins) | `712e6e0cef3eebfa07d886b01b6cb13231fe088b` |
| [crownos-protocols](https://github.com/Crown-OS/crownos-protocols) | `2c3d6158263c0677d709d36f5208d747924312a9` |
| [crownpositor](https://github.com/Crown-OS/crownpositor) | `e0f9d21763010519dfe48064ad78c9da58b5c9e5` |
| [crownui](https://github.com/Crown-OS/crownui) | `a6ac4289e14f40e6e5fa999ecfaea15fcb381b58` |

On Debian, install pkg-config, the C build tools and development packages
for libseat, libinput, libdrm, GBM, EGL, libudev, libxkbcommon, Wayland,
pixman, systemd and PAM. From the crownpositor directory, run

```sh
cargo fmt --check
python3 scripts/check-workspace.py
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
```

## Nested display checks

To check the compositor without a desktop session, install Weston with its
headless backend, Mesa with software rendering, D-Bus and GNU coreutils.
Allow 350 MiB for the frame pairs in the Cargo target directory. Run

```sh
python3 -B -m unittest discover -s scripts -p 'test_*.py'
python3 scripts/check-nested.py
```

The second command builds the probes. It starts a private Weston display
and runs the monitor, input, capture and session tests on it. The monitor
test counts frame callbacks as a window moves between two equal displays.
The last check compares each pair of images. It rejects missing images and
incomplete writes, even if the two files contain the same bytes.

The presentation test reads the log of a client. Each frame must get an
answer: shown, or replaced by a newer one. A frame with a
`wp_commit_timer_v1` time must not cause other frames until it is due. The
clients of an output that goes, and of a hidden workspace, must continue to
draw.

To run just the monitor and frame checks on a host Wayland display, run

```sh
cargo build -p compositor --bin compositor --example multi_monitor_probe
cargo test -p compositor --test nested_multi_monitor -- --ignored --test-threads=1
python3 scripts/check-frames.py
```

The frame check launches a private nested compositor and two windows. It
opens and closes the overview and switches workspaces over 68 fixed steps.
It checks each frame in the render log against a full repaint. At least
ten frames must redraw only part of a reused buffer. Steps with no damage
produce no pair. Set `LIBGL_ALWAYS_SOFTWARE=1` to exercise Mesa's
software renderer. Use a small host resolution for this check since it saves
pairs of uncompressed RGB images in a temporary directory.

The full workspace suite also exercises PAM. The lockscreen worker fixture
assumes that PAM rejects requests to an unconfigured service. Check the host
test environment if that assertion fails.

## Presentation benchmark

To compare two builds, keep the compositor binary of the first build, then
run the benchmark with a label for each binary:

```sh
cp target/debug/compositor /tmp/before
# change and build the compositor
python3 scripts/check-nested.py --benchmark \
    before=/tmp/before after=target/debug/compositor --json result.json
```

Without a binary it measures the current build. `--scenario` selects one
scenario, and `--runs` and `--seconds` set the length. One run takes about
half a minute for each binary. The runs alternate between the binaries. Do
not build other software at the same time.

| Scenario | What it measures |
|---|---|
| idle | Frames, CPU time and voluntary context switches with one still window |
| animated | The rate and the gaps of frame callbacks, and the time from a commit until it is shown |
| hidden | The same client on a workspace that no output shows |
| held_commit | The cost of a frame that is due later, and how late it is |
| interrupted | The time until the last frame after five switches that interrupt each other |
| output_loss | The longest time without a callback when an output goes and when it returns |

These numbers come from outside the compositor: the events that a client
receives, the commits on the host display, and `/proc`. They have limits:

- The renderer is Mesa's software renderer. CPU time includes the drawing.
- The host has a 60 Hz timer and no panel. A nested frame gets the time of
  the buffer swap, not the time when light leaves a display.
- The KMS backend, its vblanks, VRR and direct scanout do not run.
- The host log adds a small cost to each frame, equal for all builds.

See the [subsystem map and hardware matrix](architecture.md) for the
expected behavior of each route. For hardware measurements, record the commit, GPU and driver versions,
connector layout, refresh rates, VRR state, allocator and render device.
Compare identical idle, animation, capture and fullscreen workloads before
and after the split. Collect p95 frame preparation time and missed vblanks
per output. Software execution cannot establish a hardware baseline.

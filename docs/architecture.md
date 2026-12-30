# Compositor workspace

The `compositor` executable owns the calloop state and implements Smithay
handlers. It connects the shell to live Wayland resources, assembles render
elements, and submits work to the chosen backend. The library entry points
remain `run`, `Exit`, and `RESTART_SESSION_STATUS`. The existing configuration,
protocols and client libraries retain their package names.

## Ownership

Each directory in the table is at the workspace root. It builds a private
`crownpositor-<directory>` library.
Run `python3 scripts/check-workspace.py` to check dependency direction.
A library may depend on earlier groups and existing shared packages. Only the
application combines all groups. Keep callbacks that need application state in
the application, or pass them to a generic service at construction time.

| Group | Directory | Responsibilities |
|---|---|---|
| 1 | core | IDs, coordinate conversions, mode and EDID helpers |
| 1 | animation | Frame clock, springs, animation primitives shared with spacecontrol |
| 1 | backend | Backend preference, redraw states and presentation transitions |
| 1 | gpu | Device ranking, context generations, imported buffers, allocation, route policy |
| 1 | color | Color descriptions, output conversion and night light |
| 1 | wayland | Client state, identity, surface and committed buffer helpers |
| 1 | session | Async completion channel, media controls, process environment, X11 sockets and exit status |
| 2 | layout | Placement, decorations and layout geometry |
| 2 | backend-kms | Plane and CRTC policy, presentation watchdog, feedback, HDR, VRR and tearing |
| 2 | backend-winit | Nested output names, geometry, modes, coordinate mapping and EDID |
| 2 | display | Backlight and DDC workers, brightness levels and lid policy |
| 3 | shell | Tiles, workspaces, focus history, transitions and opaque snapshot handles |
| 3 | effects | GLES programs, decoration drawing, blur and per-context resources |
| 4 | renderer | Frame preparation, snapshot storage, surface trees and reusable render elements |
| 4 | capture | Format selection, pacing, NV12 conversion and synchronization |
| 4 | input | Actions, keymaps, shortcuts, gestures and bindings |

## A frame

1. Calloop drains pending events. `State::finish_dispatch` reconciles the scene,
   focus and protocol state before flushing queued KMS and offscreen work.
   Winit also draws in response to its host window's redraw event.
2. KMS samples one target time for both timed commits and animation sampling.
   Each monitor advances its own springs. Protocol tracks follow their surface
   across outputs and ignore older targets. A nested viewport which just
   settled still needs its last repaint. The first step after a rest is one
   refresh at most, so motion does not skip ahead. An output sleeps when its
   next timed commit is more than one refresh away, and a timer wakes it.
3. Display and capture use `FrameRequest::prepare` to apply bounds, transforms,
   lock and fullscreen effect policy. The application builds the element list
   from the live shell. Each optional shader is initialized independently.
   Closing windows hold opaque snapshot leases. The renderer owns the texture.
4. Only a synchronized, nonempty frame may go to KMS. Submitted frames wait
   for the driver. Empty frames use an estimated vblank. Failed frames retry
   on a timer even without animation. The redraw state rejects completions
   from the wrong source. Recovery clears a held flip before reusing buffers.
5. After rendering the application updates visibility and icons, then flushes
   Wayland clients.

## Multi-GPU behavior

The backend ranks seat devices by `CROWN_RENDER_DEVICE`, connected internal
panel, connected display count, boot status and path. A candidate must create
a renderer. Explicit sync must also remain available when already advertised.
The primary owns default DMA-BUF feedback, snapshots and offscreen rendering.

A secondary can compose locally when it can sample every default format and
modifier. An explicit device selection, primary-context content such as a
closing snapshot, or a failed local frame selects the primary and Smithay's
cross-device copy path. Local failure keeps the fallback until the surface
is rebuilt or its primary changes. Watch the output, route, preparation time
and late flag in the frame trace. Preparation time excludes display latency.

When a GPU leaves, detach its renderer and invalidate its import hints.
A replacement at the same node gets a new generation. On primary loss,
stop existing captures, select a surviving renderer, update DMA-BUF feedback
and explicit sync, discard dependent caches and queue redraws. Clients must
start fresh captures. If no viable device remains or the advertised globals
cannot be updated, request a session restart. These paths require hardware
validation before deployment.

## Validation matrix

See [build instructions](build.md) for commands. Collect traces on both the
baseline and the refactor with identical scenes and driver versions.

| Setup | Exercise | Check |
|---|---|---|
| Software Wayland host | Nested test with two viewports | Both windows map to winit-1 |
| Single GPU | Fullscreen, windowed, lock, unlock, VT switch, suspend and resume | No stale locked frame, stall or continuous idle wakeups |
| Mixed 60 and 144 Hz | Move an animating window across outputs, close it, run a virtual output | Independent presentation times and a final settled frame on each output |
| Integrated and discrete GPU | Connect and disconnect external monitor, repeat with forced render device | Expected route and format tranches, no cross-context textures |
| Removable primary | Start a capture, unplug the primary and reconnect | Capture stops, surviving heads redraw, new capture succeeds or the session requests restart if required |
| VRR and HDR | Toggle VRR, direct scanout, HDR and cursor overlays | Correct plane fallback, colors, pacing and presentation feedback |
| EGL and Vulkan allocation | Repeat with `CROWN_RENDER_API=egl` and `CROWN_RENDER_API=vulkan` with and without `CROWN_DIRECT_SCANOUT=0` | Import and copy behavior, missed vblanks and p95 preparation times per output |

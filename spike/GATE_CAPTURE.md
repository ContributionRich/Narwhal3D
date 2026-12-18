# Private X11 gate screenshots

`gate_capture.screenshot(bpy, filepath=...)` normally calls Blender's existing
screenshot operator. Only `NARWHAL_GATE_XIMAGE=1` selects the alternate provider;
`NARWHAL_GATE_XIMAGE_HELPER` must then name an absolute executable path.

Build the dependency-free Rust helper in the Linux gate image (X11 headers are
not required, but the X11 development linker library is):

```sh
rustc -O --edition=2024 spike/gate_ximage.rs -o /tmp/gate-ximage
export NARWHAL_GATE_XIMAGE=1
export NARWHAL_GATE_XIMAGE_HELPER=/tmp/gate-ximage
```

The Python boundary is necessary to read the current Blender window's physical
size and process identity. X11 selection, pixel extraction, RGB conversion and
lossless PNG encoding are Rust. Existing screenshot consumers, dimensions,
Blender bottom-up image loading, crops, pixel thresholds and assertions remain
unchanged. Offscreen GPU framebuffer tests still read their actual framebuffer;
this provider does not intercept or replace GPU APIs.

## Capture contract

Use a **private, unwindowed, 24-bit Xvfb**, with TCP disabled. Never point a gate
at a personal desktop. The helper captures one mapped client with the requested
PID and exact physical size, not the root image and not a scaled or guessed crop.
It rejects missing/ambiguous matches, reparented clients, screen-clipped clients,
unsupported color masks and occlusion by another top-level window. Multiple
windows of different sizes work when unobscured; equal-sized windows of the same
process are deliberately refused rather than selecting the wrong one. There is
no fallback to Blender readback, another window, an old image or fixture pixels.

The gate helper returns top-down PNG rows. Blender's normal image loader supplies
the existing bottom-up pixel indexing to tests. No DPI multiplier is applied: a
DPI/physical-size mismatch fails selection instead of silently shifting crops.
A stale destination is removed before capture, and helper errors fail the caller.

## Qualification

```sh
rustfmt --edition 2024 --check spike/gate_ximage.rs
clippy-driver --edition=2024 -D warnings spike/gate_ximage.rs -o /tmp/gate-ximage
rustc --edition=2024 --test spike/gate_ximage.rs -o /tmp/gate-ximage-tests
/tmp/gate-ximage-tests
# On a private 24-bit Xvfb only:
/tmp/gate-ximage-tests --include-ignored
```

The real-X11 fixture paints independently known red/blue rows at a nonzero window
position. It checks exact client pixels/orientation and refuses PID, dimensions,
ambiguous-window and occlusion errors. Replacing red-channel extraction with
blue-channel extraction must make this fixture fail, then restoring it must pass.
The application's real pixel suites must also pass before enabling this path for
a full gate. A synthetic capture fixture alone is not application qualification.

This provider does not make renderer-specific golden hashes portable. A renderer
mismatch remains a test failure: do not regenerate or relax goldens merely to
admit another backend. Full gate qualification remains required.

## Measured checkpoint

The five-test Rust suite passed on private Xvfb, including its real pixel fixture;
a red-channel extraction mutation failed (exit 101), and the original passed
again. The operator produced all-zero RGB in a factory-startup llvmpipe/OpenGL
window; X-image capture produced visible pixels of the same physical dimensions.
Disabling DRI3 did not repair the operator. Vulkan initialization failed and
Blender fell back to OpenGL; that was not a successful Vulkan test.

Four application suites passed with the provider: public UI report, AI Settings
(241 checks), live v4 (224 checks at 1600x1000), and window overlay in both themes.
The existing region-overlay mutation failed both light/dark popup seam pixel
assertions; the restored run passed. A 2560x1440 live-v4 run hit its unchanged
0.5-second double-click deadline; no timing assertion was changed.

Native painter remains **not qualified**: all 24 recorded crop hashes failed.
The independent existing host-painter recording mode also differed from all 24
committed golden hashes, with identical crop boxes. Six remote host hashes
matched the preceding native run; the other 18 did not. This is evidence of a
remote render/golden incompatibility, not permission to replace the fixture and
not proof that native and host painting are fully identical remotely.

The other routed screenshot suites and direct GPU readbacks still need full-gate
qualification. No assertions, expected pixels or golden files were changed.

A final independent Pillow root/client byte comparison was prepared but did not
run: the remote resource guard repeatedly refused at 9 GiB available / load >=8.
Its waiting job was stopped; no deferred capture is left running. The committed
Rust source is byte-identical to the mutation-restored real-X11 GREEN source.
The precise driver/runtime defect behind black default-framebuffer readback is
not established; the demonstrated boundary failure is narrower than a Mesa fix.

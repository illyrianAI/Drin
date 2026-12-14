# Reused native framebuffer contamination

Classification: **confirmed defect**, P2. `app-shell/src/frame.rs::paint` cleared a Softbuffer surface only on resize.
The configured direct CPU renderer blends translucent primitives into that surface; it does not clear the caller's
background. After asynchronous opening of a large file, the Welcome logo/text remained visible under the banner.
The native X11 image `native-large-before-clear.png` records this observation.

The regression draws an opaque first scene and a translucent second scene into a reused surface, then compares the
second result with rendering the same scene into a fresh surface. It fails with the previous resize-only clearing
(`render-before.log`) and passes with unconditional clearing before actual rasterization (`render-after.log`).
`prepare_surface` is called after the identical-frame early return, so this change introduces no periodic work or
new repaint requests. It reuses the existing bounded framebuffer and adds no allocation. The renderer's public
compositing semantics are unchanged.

This is a correctness fix with an additional memory-bandwidth cost on changed frames. A standalone release-mode
clear/no-clear microbenchmark and repeated native measurements quantify that cost separately; neither establishes
foreground scrolling or typing latency. Native screenshot inspection and final results are recorded in the final
verification ledger. No improvement in overall speed is claimed.

Reproduce the clear microbenchmark with `rustc -C opt-level=3 docs/review/render-clear-bench.rs -o /tmp/drin-clear-bench`
and run that binary on a quiet host. It alternates clear/no-clear order across five repetitions, 200 fills per row,
at 1100×750, 1920×1080 and 3840×2160. It isolates the added clear, not actual egui rasterization or end-to-end frames.
The no-clear reference produces incorrect reused-frame output and is not a viable optimization.

`native-probes.py` records the desktop harness, including its machine-local tool paths. It requires Python Xlib/Pillow,
xdotool and an X11/Xwayland session; port those tool paths before reproducing elsewhere. Each case uses five fresh
ordinary release processes, scratch XDG roots, 3 seconds settling and a 5 second CPU/RSS sample. Filesystem caches
are warm/uncontrolled. All measured probe windows were unfocused; these are background-window results.

Final outcome: all 922 default workspace tests and nine ignored release guards passed. Forty post-fix native runs
closed cleanly, and the inspected large-file image has no Welcome-page remnants. The additional same-SSD pairs
show no additional anonymous-memory retention and no resolved idle CPU difference; file-backed RSS varies. See
PERF for all medians/ranges and the measured clear cost. The old/ordinary final binaries are retained in the private
external archive as `drin-before-surface-clear` and `drin-final`. To reproduce the paired native harness, first copy
the former into `target/review-before-clear/drin` on the same filesystem as `target/release/drin`, then run the
recorded `native-clear-paired.py` after supplying its documented Xlib/Pillow/xdotool prerequisites. Staging/build
caches were deleted after measurements to reclaim disk.

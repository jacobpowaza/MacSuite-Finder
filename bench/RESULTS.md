# Rendering-stack benchmark: winit+wgpu (raw) vs iced vs GTK4

Date: 2026-12-15. Everything here lives in `bench/`. To reproduce: build each project with `cargo build --release`, then run `./run_all.sh` and `python3 summarize.py`.

## TL;DR

* **At this scene size, raw performance doesn't decide it.** When the GPU path is healthy, all three keep up with 144 Hz: median frame interval is about 6.95–7.05 ms. Main-thread work per frame is under 1 ms for raw wgpu and about 0.7–1.5 ms for GTK.
* **This machine's GPU setup matters more than the framework.** The monitor is driven by the **Intel Arrow Lake iGPU** (Hyprland `AQ_DRM_DEVICES=/dev/dri/intel-igpu`, HDMI-A-2 on card1/i915). The only Vulkan ICDs installed are **nvidia and lvp**; there is no Intel ANV driver. So every Vulkan path (wgpu default, iced default, GSK `vulkan` default) renders on an RTX A400 and the frame is copied over PCIe to the iGPU for composition. Under this light load the NVIDIA driver drops the GPU to P8 (~300 MHz) within ~4 s, as `nvidia-smi` sampling during runs showed. After that, frames miss the 6.94 ms deadline and the whole run locks to **72 fps**. That is why the Vulkan rows are bimodal. GL/EGL paths run on Mesa iris on the iGPU, the same GPU as the compositor. They are more stable and start up 2–4x faster.
  * Possible fixes are the user's call and need root: install `vulkan-intel`, or plug the monitor into the A400.
* **GTK 4.24 has a native CSS `backdrop-filter: blur()`.** I checked this visually (`screenshots/gtk4_css_backdrop_filter.png`). libgtk-4 also contains `ext_background_effect_manager_v1` symbols, and Hyprland 0.57.2 exports that global too.
* **iced has no backdrop blur and no popups or drag-and-drop on Wayland** (it inherits winit 0.30's Wayland gaps). Raw wgpu gives full control, but winit 0.30 has the same Wayland gaps, so you would end up using SCTK directly.

## Environment

* Arch Linux, kernel 7.3.8, Hyprland 0.57.2, one 1920x1080@144 Hz monitor at scale 1.0.
* Intel Arrow Lake-S iGPU (Mesa 26.3.1, display/compositor GPU) plus 2x NVIDIA RTX A400 (driver 620.85.02; GPU0 used for rendering).
* 14 cores, rustc/cargo 1.100.1, system GTK 4.24.2, libadwaita 1.10.0 (not used).
* Hyprland auto-floats non-resizable windows, so all three got a real 1200x800 floating window. I checked this with `hyprctl clients` and with the `window_px` value in the JSON.
* The desktop was in normal use (a few other apps), so there was some background noise. Load average was about 2 during runs.

## Crate versions (from Cargo.lock)

| project | key crates |
|---|---|
| `wgpu_raw` | winit **0.30.13** (latest stable; 0.31.0-beta.5 exists), wgpu **30.0.2** (31.0.1 is the newest release, but glyphon 0.12.0 requires wgpu ^30), glyphon **0.12.0**, cosmic-text 0.19.0, bytemuck 1.25.2, pollster 0.4.0 |
| `iced` | iced **0.14.0** (iced_wgpu 0.14.0, iced_widget 0.14.2, iced_winit 0.14.1), which pulls in wgpu **27.0.1**, winit 0.30.13 and cosmic-text 0.15.0. Features: `wgpu`, `advanced` |
| `gtk4` | gtk4 **0.11.5** (feature `v4_20`), gdk4/gsk4 0.11.5, glib 0.22.11, linked against system GTK 4.24.2 |

## The scene (identical parameters, in `common/metrics.rs`)

* Window 1200x800. 3000 tiles laid out in 10 columns, cell 116x140.
* Each tile is a 96x96 rounded rect (radius 10, 1px border at rgba(0,0,0,.18), pastel fill per tile) with two centred labels, "File N.txt" at 12px and "NNN KB" at 11px.
* Scroll offset = t x 600 px/s, wrapping. The content is 42,000 px tall, so a 10 s run scrolls 6,000 px and the wrap point is never reached.
* A 260x800 panel on the left holds 10 sidebar labels, with a translucent tint (0.55 alpha) and a 1px right edge.
* Each program exits itself 10 s after its first frame and prints one `BENCH_JSON {...}` line.

How each framework builds it:
* **wgpu_raw**
  * Virtualised by hand: only visible rows are emitted.
  * One instanced SDF rounded-rect pipeline (4-vertex triangle strip per instance, AA through the SDF). glyphon draws text, with each tile's two `Buffer`s shaped lazily on first view and then cached.
  * The scene goes to an offscreen texture A. Then: 4-tap downsample to 1/4 resolution, 9-tap Gaussian H then V (5 linear taps each), and a composite pass that samples A or the blurred copy inside the panel rect and mixes in the tint. Panel text is drawn last on top.
  * Six render passes per frame in total.
* **iced**
  * `stack![scrollable(column of rows), panel]`. Each frame a `window::frames()` tick drives `operation::scroll_to`.
  * iced has no virtualised grid, so the default `virtualized` mode materialises only the visible rows plus spacers. `BENCH_MODE=full` builds all 300 rows (3000 containers, 6000 text widgets) every frame.
  * The panel is a container with a translucent background. **There is no blur**: iced cannot read what is behind a widget.
* **gtk4**
  * `GtkGridView` (virtualised by the toolkit, item recycling through `SignalListItemFactory`) inside a `GtkScrolledWindow`, with the `GtkOverlay` panel on top. A frame-clock tick callback sets the vadjustment.
  * Tile colours are bucketed into 24 hue CSS classes, because a CSS provider per widget would be absurd. Colours are near-identical to the others.
  * Three blur modes:
    * `BENCH_BLUR=1` (default): a `GtkWidgetPaintable` of the grid in a `GtkPicture` with CSS `filter: blur(16px)`, clipped to the panel. This works on any GTK 4.
    * `BENCH_BLUR=css`: CSS `backdrop-filter: blur(16px)` on the panel. GTK 4.24 renders this as a real backdrop blur.
    * `BENCH_BLUR=0`: tint only.

## How each metric was measured

* **Compile time:** `cargo clean && cargo build --release` with all crates already downloaded, 14 jobs, timed by wall clock. The release profile has `strip = true`.
* **First frame:** `run_bench.py` stores the Unix time in `BENCH_T0` just before `fork/exec`, and the app computes `now - BENCH_T0` at its first frame.
  * wgpu: when the first `queue.present()` returns.
  * iced: the first `window::frames()` tick. This fires on `RedrawRequested`, just before iced draws, so it is a few ms optimistic.
  * gtk: the first `GdkFrameClock::after-paint`.
* **Peak RSS:** kernel `ru_maxrss` from `os.wait4()`.
* **CPU %:**
  * Whole-process: `(utime+stime)/wall` from rusage, which includes startup.
  * Steady: `/proc/self/stat` ticks between the first frame and exit.
  * Neither includes compositor CPU.
* **Frame intervals:** p50/p95/p99 over about 10 s, plus the count of intervals above 1.5/144 s = 10.42 ms.
  * wgpu: time between successive `present()` returns.
  * iced: time between `window::frames()` messages.
  * gtk: time between frame-clock tick callbacks. GTK also has **real compositor presentation timestamps** (`GdkFrameTimings::presentation_time`, from wp_presentation), shown in the last column.
* **CPU per frame:**
  * wgpu: from the start of `RedrawRequested` to the return of `present()`, minus swapchain-acquire wait. This covers scene build, glyphon prepare and encode+submit.
  * gtk: from the tick to after-paint. This covers update, layout, snapshot and GSK render submit on the main thread.
  * iced: no hook is available. Use steady CPU % instead.

## Build results

| | clean release build | incremental (touch main.rs) | binary (stripped) | crates in lockfile | LOC (main) |
|---|---|---|---|---|---|
| wgpu_raw | 22.6 s | 1.1 s | 11.3 MB (static, includes wgpu, naga, cosmic-text, swash, fontdb) | 286 | 598 rs + 110 wgsl |
| iced | 30.9 s | 1.9 s | 15.8 MB | 384 | 139 |
| gtk4 | 24.5 s | 0.3 s | 0.5 MB (+ system libgtk-4.so 13 MB, shared) | 65 | 303 |

## Runtime results: final round

There were 3 runs per config, interleaved round-robin to spread desktop and GPU-clock noise. Cells show the **median (min–max)** across runs. Raw per-run JSON is in `results/*.json`.

Config names: `vk` = Vulkan on the NVIDIA A400, with a cross-GPU copy to the iGPU. `gl` = GLES/GL through EGL on the Intel iGPU (`WGPU_BACKEND=gl` / `GSK_RENDERER=gl`). `immediate`/`fifo`/`autovsync` = swapchain present mode. On Wayland, "immediate" still does not tear here, because nobody asks for tearing-control; pacing comes from frame callbacks.

| config | runs | first frame ms (spawn→first present) | peak RSS MB | CPU % (whole process life) | CPU % (steady, after 1st frame) | avg fps | interval p50 ms | p95 | p99 | frames >10.42 ms | total frames | CPU/frame p50 ms | p95 | p99 | GDK presentation-interval p99 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| wgpu_vk_fifo | 3 | 219 (219–228) | 296 (296–296) | 11.6 (10.7–12.2) | 9.0 (7.8–9.5) | 120.3 (74.0–136.1) | 7.09 (7.00–13.80) | 14.29 (12.81–15.44) | 15.36 (14.46–19.43) | 236 (79–692) | 1205 (741–1363) | 0.62 (0.60–0.86) | 1.14 (0.95–1.76) | 1.71 (1.55–2.39) | - |
| wgpu_vk_immediate | 3 | 214 (210–224) | 296 (296–296) | 10.8 (10.3–12.1) | 8.1 (7.3–9.6) | 87.6 (75.6–119.5) | 13.12 (7.10–13.82) | 15.35 (14.39–15.51) | 16.73 (15.49–17.00) | 557 (248–677) | 877 (758–1196) | 0.72 (0.61–0.81) | 1.46 (1.38–1.54) | 2.01 (1.97–2.27) | - |
| wgpu_gl_fifo | 3 | 63 (60–64) | 278 (278–278) | 9.2 (8.6–9.7) | 8.6 (7.9–9.2) | 115.4 (72.4–123.8) | 7.11 (7.03–13.86) | 14.59 (14.13–15.57) | 17.15 (15.76–21.46) | 260 (195–710) | 1155 (725–1239) | 0.63 (0.60–0.96) | 1.21 (1.17–1.62) | 2.25 (1.70–2.50) | - |
| iced_vk_autovsync | 3 | 236 (223–236) | 305 (304–305) | 14.1 (13.9–15.3) | 11.4 (11.3–12.9) | 92.9 (79.0–125.0) | 12.26 (7.05–13.59) | 15.19 (14.14–16.12) | 16.21 (14.91–18.48) | 508 (190–639) | 931 (791–1251) | - | - | - | - |
| iced_vk_immediate | 3 | 202 (196–203) | 305 (304–305) | 15.4 (14.0–15.5) | 13.2 (11.7–13.4) | 112.5 (84.9–130.9) | 7.18 (7.00–13.35) | 14.86 (13.74–15.17) | 16.26 (14.86–17.32) | 312 (131–585) | 1126 (851–1311) | - | - | - | - |
| iced_gl_autovsync | 3 | 77 (76–81) | 278 (278–278) | 14.6 (14.6–14.8) | 14.0 (13.8–14.1) | 127.2 (126.9–130.5) | 7.03 (7.02–7.03) | 13.86 (13.65–14.09) | 15.33 (15.23–15.69) | 161 (132–163) | 1273 (1271–1307) | - | - | - | - |
| iced_vk_full_immediate | 3 | 277 (250–280) | 332 (332–332) | 58.0 (56.7–60.3) | 56.9 (55.4–59.2) | 137.0 (130.0–138.2) | 6.96 (6.94–6.99) | 10.74 (10.52–13.88) | 14.19 (14.02–15.89) | 79 (74–137) | 1371 (1301–1383) | - | - | - | - |
| gtk4_gl_blur | 3 | 135 (125–137) | 310 (310–310) | 18.4 (18.1–18.5) | 17.6 (17.3–17.7) | 96.4 (93.3–97.6) | 7.71 (7.51–12.63) | 14.65 (14.57–14.69) | 21.04 (21.03–21.09) | 457 (440–489) | 965 (935–978) | 1.40 (1.37–1.41) | 2.67 (2.61–2.94) | 3.85 (3.83–4.34) | 20.84 (20.84–20.84) |
| gtk4_vulkan_blur | 3 | 287 (285–289) | 328 (328–328) | 45.4 (44.8–46.0) | 43.6 (43.0–44.1) | 77.7 (71.2–79.9) | 13.81 (13.77–13.89) | 21.06 (21.05–21.27) | 22.90 (22.08–25.31) | 536 (515–555) | 779 (714–800) | 5.73 (4.71–5.98) | 10.45 (10.36–10.80) | 12.89 (12.37–13.02) | 27.78 (20.84–27.78) |
| gtk4_gl_noblur | 3 | 127 (119–129) | 310 (310–310) | 18.5 (18.3–19.0) | 17.7 (17.5–18.2) | 129.1 (128.8–130.7) | 6.99 (6.99–7.01) | 13.67 (13.67–13.68) | 14.47 (14.39–14.65) | 143 (129–145) | 1293 (1289–1309) | 1.05 (1.03–1.13) | 2.11 (2.07–2.17) | 3.11 (2.98–3.20) | 13.89 (13.89–13.89) |
| gtk4_vulkan_noblur | 3 | 298 (283–305) | 326 (325–326) | 15.6 (15.1–15.7) | 12.5 (12.2–12.7) | 129.9 (116.1–135.9) | 7.00 (6.97–7.10) | 13.52 (12.52–14.30) | 14.53 (14.30–16.55) | 139 (79–267) | 1300 (1164–1360) | 0.73 (0.71–0.77) | 1.50 (1.41–1.89) | 2.69 (2.51–3.16) | 13.89 (13.89–13.89) |
| gtk4_gl_cssbackdrop | 3 | 127 (126–128) | 311 (311–311) | 19.8 (19.2–20.1) | 19.0 (18.4–19.4) | 96.2 (95.8–98.3) | 7.48 (7.33–7.68) | 14.65 (14.51–14.95) | 21.16 (21.05–21.30) | 452 (435–453) | 964 (959–986) | 1.51 (1.49–1.54) | 3.05 (3.04–3.10) | 4.26 (4.18–4.52) | 20.84 |
| gtk4_vulkan_cssbackdrop | 3 | 280 (273–291) | 329 (329–343) | 51.5 (50.2–51.6) | 49.9 (48.4–50.0) | 59.7 (59.6–62.0) | 14.20 (14.11–17.55) | 28.04 (27.94–28.14) | 29.78 (28.96–31.17) | 468 (451–496) | 598 (598–622) | 8.11 (7.92–8.20) | 15.85 (15.23–16.48) | 18.43 (17.85–19.03) | 34.72 (27.78–34.72) |

Notes on the table:
* **GTK's real compositor presentation interval agrees with its tick intervals.** In the healthy GTK rows, presentations land exactly on 6.94 ms or 13.89 ms (one or two vblanks). So the tick-based numbers for iced and wgpu, which have no such hook, are credible proxies.
* **The Vulkan rows are bimodal.** Individual runs are either ~130–137 fps or ~72–80 fps, depending on whether the A400 had already dropped to P8 (see TL;DR). This is environment-driven, not framework-driven. It hits the *lightest* workloads hardest: `iced_vk_full_immediate` (57% CPU) keeps the GPU clocks up and gets 137 fps, while raw wgpu at 8% CPU sometimes drops to 72 fps.
  * My first spot checks seemed to show "Fifo = 73 fps, Immediate = 140 fps" for wgpu. With more runs that turned out to be this same clock effect, not the present mode.
* **GL on the iGPU is the most stable apples-to-apples comparison:**
  * `wgpu_gl_fifo`: 8.6% steady CPU, 0.63 ms CPU/frame.
  * `iced_gl_autovsync`: 14% CPU.
  * `gtk4_gl_noblur`: 17.7% CPU, 1.05 ms/frame.
  * All three hold p50 ≈ 7.0 ms. Between 11% (GTK, iced) and 22% (wgpu, plus one fully 72 fps run) of intervals are >10.4 ms. That residue shows up across all three, so it is probably iGPU/compositor contention rather than any one framework.
* **Blur cost:**
  * wgpu's hand-written dual-pass blur adds no measurable CPU.
  * GTK `filter: blur` on a WidgetPaintable costs about 0.35 ms/frame on GL but **5.7 ms/frame and 44% CPU on GSK-Vulkan**, much of it in-kernel (sys time about 4 s per 10 s run on the NVIDIA path).
  * GTK CSS `backdrop-filter` behaves the same way: GL 96 fps / 19% CPU; Vulkan 60 fps / 50% CPU / 8 ms per frame.
  * On GL, both GTK blur variants drop about 25% of frames to 2 vblanks (p50 7.5 ms, p95 14.6 ms), so GTK's blur is not free even on the GL path.
* **Startup:**
  * NVIDIA Vulkan init dominates the Vulkan rows: about 200–300 ms to first frame.
  * On the iGPU through GL: wgpu 63 ms, iced 77 ms, GTK 127 ms.
* **RSS** is dominated by the GPU driver: about 280 MB on Mesa/GL and about 300–330 MB on NVIDIA. Framework overhead is in the tens of MB. iced in `full` (non-virtualised) mode adds about 27 MB.
* **iced without virtualisation** (`iced_vk_full_immediate`) holds 137 fps but burns **57% of a core**. Rebuilding and laying out 9000 widgets every frame is the cost, compared with 13% when virtualised by hand. iced 0.14 has no built-in virtualised list or grid, so you have to write it yourself.
* Threads: wgpu_raw 5–6, gtk4 11–13, iced 24–29 (its default thread-pool executor).

### First round (supplementary, noisier)

This first round was sequential, not interleaved, and ran while other heavy builds were going on (load average about 8). It also used the default Vulkan adapter. Iced was not pinned to a backend: its default ran at 366 MB RSS and probably initialised both NVIDIA GPUs. It shows the same bimodality.

| config | runs | first frame ms (spawn→first present) | peak RSS MB | CPU % (whole process life) | CPU % (steady, after 1st frame) | avg fps | interval p50 ms | p95 | p99 | frames >10.42 ms | total frames | CPU/frame p50 ms | p95 | p99 | GDK presentation-interval p99 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| gtk4_vulkan_blur | 3 | 291 (285–294) | 327 (327–328) | 46.1 (44.7–47.6) | 44.3 (42.9–45.7) | 78.2 (71.0–79.7) | 13.78 (13.72–13.90) | 21.00 (20.96–21.33) | 22.41 (22.23–26.20) | 501 (482–511) | 783 (712–798) | 5.17 (4.58–6.17) | 10.87 (10.40–12.04) | 12.64 (11.83–13.18) | 20.84 (20.84–27.78) |
| gtk4_vulkan_noblur | 2 | 287 (283–291) | 325 (325–325) | 14.8 (14.1–15.5) | 11.8 (10.9–12.7) | 87.8 (71.7–103.8) | 10.59 (7.28–13.90) | 16.22 (14.67–17.76) | 22.03 (20.92–23.14) | 534 (390–679) | 878 (718–1039) | 0.97 (0.80–1.15) | 2.77 (2.36–3.17) | 4.50 (3.68–5.32) | 27.78 (27.77–27.78) |
| gtk4_ngl_blur | 3 | 132 (128–134) | 310 (310–311) | 22.4 (19.9–23.0) | 21.7 (19.2–22.2) | 119.8 (119.6–124.8) | 7.02 (7.00–7.03) | 14.14 (14.02–14.15) | 15.02 (14.88–19.67) | 227 (186–232) | 1200 (1198–1249) | 1.32 (1.21–1.42) | 2.78 (2.31–2.90) | 4.15 (3.34–4.26) | 13.89 (13.89–20.83) |
| gtk4_ngl_noblur | 2 | 132 (130–133) | 310 (310–310) | 18.8 (17.7–19.9) | 17.9 (16.7–19.1) | 130.2 (129.5–130.8) | 6.99 (6.99–7.00) | 13.69 (13.57–13.82) | 14.74 (14.51–14.96) | 131 (126–136) | 1304 (1297–1310) | 1.07 (1.00–1.13) | 2.21 (2.03–2.39) | 3.39 (2.88–3.89) | 13.89 |
| iced_autovsync | 3 | 242 (229–251) | 366 (366–366) | 15.5 (14.0–16.7) | 12.6 (11.1–14.1) | 73.5 (72.6–126.8) | 13.91 (7.04–13.91) | 15.53 (14.02–16.21) | 17.05 (15.04–21.66) | 694 (172–701) | 736 (728–1269) | - | - | - | - |
| iced_full_immediate | 2 | 271 (254–289) | 394 (394–394) | 52.0 (45.8–58.3) | 50.5 (43.9–57.1) | 119.2 (98.2–140.3) | 7.72 (6.96–8.48) | 12.93 (9.25–16.60) | 16.43 (13.52–19.34) | 234 (43–426) | 1194 (983–1405) | - | - | - | - |
| iced_immediate | 3 | 238 (234–245) | 366 (366–367) | 16.9 (15.7–17.7) | 14.3 (12.9–15.2) | 126.0 (73.7–137.0) | 7.06 (6.98–13.78) | 13.91 (11.53–16.13) | 15.25 (14.43–20.55) | 180 (70–686) | 1261 (738–1372) | - | - | - | - |
| wgpu_raw_fifo | 3 | 226 (215–226) | 296 (296–297) | 12.5 (12.4–12.7) | 9.9 (9.7–10.2) | 129.9 (129.8–131.2) | 7.01 (7.01–7.02) | 13.84 (13.56–13.88) | 14.97 (14.97–15.18) | 141 (128–142) | 1301 (1300–1314) | 0.64 (0.62–0.64) | 1.18 (1.12–1.25) | 1.88 (1.78–2.07) | - |
| wgpu_raw_immediate | 3 | 233 (196–234) | 297 (296–297) | 11.0 (11.0–11.9) | 8.2 (7.9–9.2) | 81.8 (74.1–95.0) | 13.54 (11.75–13.81) | 15.23 (15.16–15.56) | 19.91 (16.10–20.74) | 611 (489–692) | 820 (742–951) | 0.83 (0.74–0.88) | 1.68 (1.49–1.68) | 2.28 (2.14–2.35) | - |
| wgpu_raw_mailbox | 2 | 227 (220–234) | 296 (296–297) | 11.1 (10.8–11.3) | 8.1 (7.8–8.3) | 73.3 (73.2–73.5) | 13.81 (13.75–13.87) | 15.61 (15.41–15.81) | 19.29 (17.37–21.21) | 697 (693–701) | 736 (734–737) | 0.88 (0.88–0.89) | 1.75 (1.67–1.82) | 2.40 (2.27–2.53) | - |

## Qualitative assessment: Wayland integration

| | winit 0.30 + wgpu (raw) | iced 0.14 | GTK 4.24 (gtk4-rs 0.11) |
|---|---|---|---|
| **xdg_popup / menus outside the window** | **No.** winit has no popup or subsurface API on Wayland; only toplevels. You would need to create the xdg_popup yourself on a second wayland-client connection, and also do seat and input handling for it. In practice that means using smithay-client-toolkit (SCTK) directly instead of winit. | **No.** Menus, pick lists and tooltips are overlays drawn inside the window and clipped to it. Multi-window gives toplevels only. (The pop-os/libcosmic fork of iced adds SCTK-based popups and layer-shell, but that is not upstream iced.) | **Yes, natively.** `GtkPopover`/`GtkPopoverMenu`/`GtkPopoverMenuBar` use xdg_popup with positioner flip/slide, so context menus can extend past the window edge. |
| **DnD source to other apps** | **No.** The winit 0.30 Wayland backend has no wl_data_device handling at all. I grepped the source: `DroppedFile` exists in the API but is never emitted on Wayland, so not even file-drop-in works. You would implement wl_data_device/wl_data_source yourself (SCTK has helpers). | **No** (same winit backend). | **Yes.** `GtkDragSource` + `GdkContentProvider` (`text/uri-list`, `GFile` lists, custom MIME types), `GtkDropTarget`, drag icons. |
| **Custom shader access** | **Full.** Any WGSL or pipeline, offscreen passes, and blur as implemented here. | **Partial.** The `shader` widget / `wgpu::Primitive` lets you run your own pipeline inside a widget's bounds. It **cannot sample what is behind it**: the iced_wgpu surface is created with `RENDER_ATTACHMENT` usage only, and primitives draw in order into the frame target. So backdrop blur means forking iced_wgpu. | **No custom shaders in the GSK pipeline** (`GskGLShader` is deprecated and unsupported on the Vulkan renderer). Built-ins: blur, shadows, opacity, colour matrix, masks, CSS `filter`, and **CSS `backdrop-filter: blur()`**, which renders in 4.24. Escape hatches: `GtkGLArea`, or rendering with wgpu/Vulkan into a dmabuf and importing it with `GdkDmabufTextureBuilder` (optionally passed through to a subsurface with `GtkGraphicsOffload`). |
| **Translucent blurred sidebar** | Done in-app (6 passes) at about 0 measurable CPU. Could also use compositor blur through ext-background-effect (see below). | Translucent fill only, with no blur (screenshot shows sharp tiles under the panel). | Two native ways, both working: WidgetPaintable + `filter: blur`, or `backdrop-filter`. Cheap-ish on GSK-GL, expensive on GSK-Vulkan with this hybrid-GPU setup. |
| **Fractional scaling** | Supported by winit (`wp_fractional_scale_v1` + viewporter, see `platform_impl/linux/wayland/types/wp_fractional_scaling.rs`). Your renderer must honour the f64 `scale_factor` (this bench does). **Not exercised at runtime** (monitor is at 1.0). | Inherited from winit. iced scales layout and rasterises text at physical size. Not exercised. | Supported natively (`wp_fractional_scale_v1`, which libgtk-4 references) with the GL/Vulkan renderers. Not exercised. |
| **Raw wl_surface for extra protocols** (e.g. ext-background-effect-v1) | Yes. `raw-window-handle` gives `wl_surface*`/`wl_display*`. Bind extra globals by wrapping the foreign display (`wayland-backend` `client_system` feature) and attach them to winit's surface. | Yes. `iced::window::run(id, \|w: &dyn Window\| ...)` gives the same raw handles. | Yes. The `gdk4-wayland` 0.11.5 crate provides `WaylandSurface::wl_surface()` and `WaylandDisplay::wl_display()`, plus wayland-client objects behind the `wayland_crate` feature. GTK 4.24 itself also contains `ext_background_effect_manager_v1` symbols (unverified which public API, if any, exposes it). |
| **ext-background-effect-v1 availability** | Hyprland 0.57.2 exports `ext_background_effect_manager_v1` (found in the binary), and wayland-protocols on this system ships `staging/ext-background-effect`. Usable from all three through the raw surface. | same | same, possibly also built into GTK |
| **Text, IME, accessibility** (not benchmarked; matters for a Finder) | glyphon/cosmic-text: good shaping. You build editing, IME (winit has text-input-v3) and accessibility (AccessKit) yourself. | cosmic-text, built-in text input; IME support exists but is less mature. Accessibility was still limited as of 0.14. | Pango/HarfBuzz, full IME, AT-SPI accessibility, native file-chooser portal, `GFile`/GIO for the file-system work itself. |

## Assessment for a macOS-Finder recreation

* **GTK4** gives the most of what Finder needs on Wayland out of the box:
  * real popups and menus, DnD to and from other apps, a virtualised `GridView`/`ColumnView`, GIO file operations, and now native backdrop blur;
  * the smallest binary and the fastest incremental builds;
  * per-frame main-thread cost of about 1 ms in this scene.
  * The downsides: no custom shaders in the pipeline, CSS-driven styling instead of pixel-exact control, and blur that is expensive on the NVIDIA-Vulkan path (prefer `GSK_RENDERER=gl` on this machine, or fix the Vulkan driver situation).
* **Raw wgpu** is the cheapest at runtime (about 0.6 ms CPU per frame, about 8% CPU, 6 threads) and gives total visual control. But winit 0.30 has no popups and no DnD on Wayland, so a real file manager would need SCTK (or a winit fork) plus your own widget, text-editing, accessibility and IME stack. That is a big build-it-yourself cost.
* **iced 0.14** sits in between on ergonomics, but has the gaps of both: winit's Wayland limits, no backdrop access, no built-in virtualised grid, and the highest CPU among the virtualised variants (13–14%, and 57% without virtualisation). It would need libcosmic's fork, or upstream changes, for popups and DnD.

## Caveats and what was not done

* All windows were floating at 1200x800 and scale 1.0. Fractional scaling, popups and DnD were assessed from source and API, not exercised at runtime.
* The frame-interval sources differ by framework (present return, `RedrawRequested` tick, frame-clock tick). Only GTK provides compositor presentation timestamps.
* There is no GPU-time measurement. Intel iGPU utilisation is not available without root, and NVIDIA utilisation was only spot-sampled.
* The iced first-frame number is a few ms optimistic, because it is taken before render.
* The tile colours in GTK are quantised to 24 hues, and iced's colour handling produces slightly lighter pastels. The geometry is identical across all three.
* No setting was changed on the system (no sudo, no Hyprland config). Present mode, backend and renderer were chosen only through per-process env vars.

## Files

* `common/metrics.rs`: shared scene constants and the JSON recorder, `include!`-d by all three projects.
* `wgpu_raw/src/{main.rs,shaders.wgsl}`, `iced/src/main.rs`, `gtk4/src/main.rs`.
* `run_bench.py`: launcher that sets `BENCH_T0`, collects rusage, samples `/proc` CPU and appends to `results/<config>.json`.
* `run_all.sh`: all configurations, run round-robin.
* `summarize.py`: builds the markdown tables. Set `RESULTS_DIR=results_round1` for the first round.
* `shot.sh` and `screenshots/`: visual checks of each scene.
* Env knobs:
  * `BENCH_PRESENT=fifo|immediate|mailbox` and `WGPU_BACKEND=vulkan|gl` (wgpu_raw)
  * `ICED_PRESENT_MODE`, `WGPU_BACKEND` and `BENCH_MODE=full` (iced)
  * `GSK_RENDERER=gl|vulkan` and `BENCH_BLUR=1|0|css` (gtk4)

# Bistro: background loading notes

What was tried to keep Bistro at 60 fps while it loads in the background, how each attempt measured, and why the current code won. Kept for revisiting.

## Kept

- Frame gate: 2 frames in flight. The CPU waits on the oldest until last frame end + period − last record time, and skips the draw if it is still running (`pill_renderer/modules/runtime/src/renderer/frame_gate.rs`).
- Uploads: one engine-pool job per texture or mesh decodes it, creates the GPU object and records the level-0 copy and mip draws (`pill_renderer/modules/runtime/src/resources/uploads.rs`).
- Staging: texture level 0 goes through a pool of 8 × 16 MiB mapped buffers, created on the upload thread and reused after `map_async`; a larger texture gets a buffer of its own, one at a time. This caps texture uploads in flight at 8 + 1 (`pill_renderer/modules/runtime/src/gpu/staging_pool.rs`).
- Landing: up to 64 MiB of finished uploads per frame (`SUBMIT_BYTES_PER_FRAME`).
- Native device: built as a job, frames skipped until it lands (`pill_renderer/modules/runtime/src/starting.rs`).

## Measurement

- Scene: PillMark `flythrough` on Bistro, `release-fast` shipping build, textures capped at 1024, first ride recorded, 5 rides per mode (immediate, fifo, immediate with half the textures unloaded and reloaded at 10 s).
- Metric: presented intervals over 16.7 ms (`renderer.frame_interval_ms`), summed over 5 rides.
- Machine: MacBook Pro M1 Pro, 16 GiB, AC power, window kept frontmost. Runs on battery with Low Power Mode are not comparable.
- Run ids are local folders under `devops/benchmarks/measurements/flythrough/` (gitignored).
- Floor: an empty scene has 2 intervals over budget in 30 s, longest 20.0 ms (17-38-40).

| build | immediate | swap at 10 s | fifo | spawn → scene ready |
|---|---|---|---|---|
| 1 frame in flight + staging pool + 64 MiB/frame (12-33-15, 12-37-27, 12-40-36) | 10 | 13 | 37 | 3.2–3.7 s |
| kept: 2 frames in flight (15-14-57, 15-19-44) | 9 | 8 | not measured (15-22-21 reused a stale binary) | 3.2–3.6 s |

The staging pool replaced one temporary mapped buffer per texture. At 2k textures it cut immediate-mode intervals over budget from 44 to 7 (vs 11-48-21).

## Tried, not kept

| change | reference | measured | why dropped |
|---|---|---|---|
| Per-frame landing cap 8 MiB instead of 64 MiB | none | immediate 1 → 3, swap 3 → 7 over budget (within spread). Frames landing ≤ 8 MiB still spent 18–33 ms GPU time on uploads | Upload GPU time did not scale with bytes landed |
| Texture decodes in flight: 2 instead of 2 × pool threads (min 8) | none | GPU p50 while loading still 10–12 ms; load 9.3 s instead of 2.6 s | Slower load, no frame-time gain. Busy CPU cores slow this GPU: 2 `yes` processes raised GPU p50 from 5.5 to 8.9 ms on a loaded scene |
| macOS job pool at `QOS_CLASS_UTILITY` (0x11) instead of `USER_INITIATED` (0x19), on the 1-in-flight build | Linux nice 10, Windows `BELOW_NORMAL` in `modules/engine/pill_core/src/platform/threads/pool.rs` | No measured gain | No gain alone. Its effect inside the next two rows is not separated |
| Sources method, points 1–4: wait blocks on the frame 2 back (no deadline, no skip); level 0 via `queue.write_texture`, meshes via `queue.write_buffer`; no per-frame cap; staging pool removed | [Apple: synchronizing CPU and GPU work](https://developer.apple.com/documentation/metal/synchronizing-cpu-and-gpu-work), [Apple: triple buffering](https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/TripleBuffering.html), [Vulkan: frame pacing](https://docs.vulkan.org/tutorial/latest/Building_a_Simple_Engine/Advanced_Topics/Synchronization_2_Frame_Pacing.html), [Vulkan: non-blocking uploads](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/02_non_blocking_uploads.html), [Vulkan: staging sync](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/03_staging_sync.html), [toji: buffer uploads](https://toji.dev/webgpu-best-practices/buffer-uploads.html), [wgpu `StagingBelt`](https://docs.rs/wgpu/latest/src/wgpu/util/belt.rs.html) | Main-thread iterations over budget (presented metric missing in this build): immediate 159, swap 240, fifo 87, vs 2, 9, 7 on the 1-in-flight build. Load 2.5–3.1 s (15-48-55, 15-53-18, 15-55-56) | 15–30× more hitches while loading. Spans (15-59-55): every finished upload lands in one frame, so the gate waits up to 82 ms; upload jobs at `USER_INITIATED` preempt the ECS workers (default class 0x15) for up to 44 ms |
| The row above + `QOS_CLASS_UTILITY` + one upload landing per frame | same; one landing per frame is not from any source | Presented over budget: immediate 29, swap 20, fifo 26; longest 77.5 / 42.9 / 59.2 ms. Load 6.7–7.6 / 6.8–7.0 / 17.5–17.8 s (16-55-06, 16-59-58, 17-02-35) | More hitches than kept in immediate and swap; load 2–5× longer. Gaps left (spans 17-06-30): present 11–18 ms, sync assets + submit 14.2 + 8.8 ms, acquire 10.7–27 ms, one 515 ms stall under no span |

Not applied from the sources:
- Dedicated transfer queue ([Vulkan: transfer queues](https://docs.vulkan.org/tutorial/latest/Synchronization/Transfer_Queues_Streaming/01_introduction.html)): wgpu's `request_device` returns one `(Device, Queue)`, so uploads share the render queue.
- Mips shipped in the file instead of drawn at upload ([toji: image textures](https://toji.dev/webgpu-best-practices/img-textures.html)): out of scope for this round.

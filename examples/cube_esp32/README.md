# cube_esp32

The cube example for the ESP32-C6. By default the project only logs `hello`
to the serial console once at start-up; after that the runtime's heartbeat
and frame breakdown are the only lines.
Built with its `rendering` feature, it also draws a rotating cube and shows it
on a 240x280 ST7789 panel.

There is no C# twin: a device build refuses a C# project, because the chip has
no CLR.

| Project           | What it uses                                                                                 |
| ----------------- | -------------------------------------------------------------------------------------------- |
| `cube_esp32_rust` | `pill_engine`; with `rendering`, also `pill_rendering` and `esp-idf-hal` for the panel's SPI |

| File                  | What it holds                                                                    |
| --------------------- | -------------------------------------------------------------------------------- |
| `src/lib.rs`          | The greeting, which every build runs                                             |
| `src/rotating_cube.rs` | Everything `rendering` adds: the cube, its spin, and the ST7789 driver and pins |

## Wire the panel

Only needed for `rendering`. The pins are the ESP32-C6-DevKitC-1's, and they
are named once, at the top of `src/rotating_cube.rs`:

| Panel | ESP32-C6 | Role                                  |
| ----- | -------- | ------------------------------------- |
| VCC   | 3V3      | Power                                 |
| GND   | GND      | Ground                                |
| DIN   | GPIO 7   | SPI data (MOSI)                       |
| CLK   | GPIO 6   | SPI clock                             |
| CS    | GPIO 10  | Chip select                           |
| DC    | GPIO 9   | Low for a command byte, high for data |
| RST   | GPIO 8   | Reset                                 |
| BL    | GPIO 5   | Backlight, driven high                |

## Build the image

The device build needs ESP-IDF 5.1.3, its RISC-V toolchain and the espup `esp`
Rust toolchain. Export ESP-IDF's environment first: without it `esp-idf-sys`
downloads an ESP-IDF of its own and fails on the toolchain version. Run it from
the repository root:

```powershell
. "C:\Users\<you>\.espressif\esp-idf\v5.1.3\export.ps1"

# The logging build.
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target riscv32imac-esp-espidf

# The rotating cube on the panel.
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target riscv32imac-esp-espidf --features rendering
```

`--features rendering` turns on two features with one name: the project's own,
which builds the cube and registers the panel, and the embedded frontend's,
which attaches the renderer with no window and hands it every frame.

The bundle lands in `examples/cube_esp32/cube_esp32_rust/build/<date>/`: the
image `CubeEsp32Rust.elf`, `bootloader.bin` and `memory_partitions_config.csv`.

## Flash and watch it

Flash the bundle's bootloader and partition table with the image, not the image
alone, so the board runs the layout the build declared. Replace `COM4` with your
board's port:

```powershell
$env:BUNDLE = "examples/cube_esp32/cube_esp32_rust/build/<date>"
espflash flash --before default-reset --chip esp32c6 --port COM4 --flash-size 8mb --bootloader "$env:BUNDLE/bootloader.bin" --partition-table "$env:BUNDLE/memory_partitions_config.csv" --monitor --monitor-baud 921600 "$env:BUNDLE/CubeEsp32Rust.elf"
```

A board that never ran a Pill image is erased once first:
`espflash erase-flash --chip esp32c6 --port COM4 --before default-reset`.

The console's UART runs at 921600 baud, not the usual 115200, so the frame
loop waits less on the serial line
(`modules/frontends/pill_embedded/res/esp32/sdk_config` explains why). The
console reaches both of the board's USB ports. On the native USB port
(USB-Serial-JTAG) the baud rate makes no difference. On the USB-UART bridge
port a terminal needs the same rate, for example
`espflash monitor --port COM4 --baud 921600`, and only the chip ROM's first
few boot lines, still sent at 115200, show as garbage.

## Panel settings

Everything about how a frame reaches the glass sits at the top of the `panel`
module in `src/rotating_cube.rs`, so another panel or another chip changes
those constants and nothing in the renderer:

| Setting                 | Default          | What it decides                                                                                                   |
| ----------------------- | ---------------- | ----------------------------------------------------------------------------------------------------------------- |
| `PANEL_BYTE_ORDER`      | `HighByteFirst`  | The byte order the panel reads; the renderer stores its pixels in it, so a frame goes out with no copy. `LowByteFirst` also switches an ST7789 through RAMCTRL - check the colours, not every module honours it over SPI |
| `PRESENT_MODE`          | `Queued`         | `Queued` hands the frame to the SPI DMA and lets the next frame start; `Blocking` waits for every transfer, for a chip or bus without DMA |
| `SPI_CLOCK_HERTZ`       | 64 MHz           | The SPI clock                                                                                                     |
| `TRANSFER_BYTES`        | 32 KB            | The longest single transfer; the driver uses the bus's own limit when that is smaller                            |
| `QUEUED_TRANSFER_LIMIT` | 8                | Transfers kept in flight at once; a 240x280 frame in 32 KB transfers needs five                                  |

`panel ready` prints the byte order, the present mode and the transfer size
the board ended up with. When the SPI driver refuses a queued transfer, the
console says `queued panel transfer refused` once and the panel sends every
frame blocking from then on.

## What to watch

After ESP-IDF's boot log and the engine's start-up lines:

```
[cube_esp32] hello
[cube_esp32] panel ready | width=240 height=280 byte_order=HighByteFirst present_mode=Queued transfer_bytes=32768 free_heap_bytes=315176 largest_free_block_bytes=294912
[panel] renderer attached | width=240 height=280 byte_order=HighByteFirst
[panel] first frame presented | instances=1 draw_micros=155885 present_micros=31776
```

The `panel` lines only appear with `rendering`. `panel ready` reports the heap
just before the renderer takes its two 134,400-byte buffers, so a project that
grows can see how close it is. `[panel] frame timings` is gone: the project
turns on the engine's frame breakdown (`engine.frame_breakdown: true` in its
`project_settings.yaml`), so every few seconds the console gets one block with
the frame's time and every step's and system's share of it. Its rows are:

- `engine frame`, with the six frame steps under it - the two batched phases,
  the two command flushes, the scripts and the post-project phase;
- `panel transfer wait`, how long the frame loop waited for the panel to
  finish reading the previous frame before drawing over it - the part of a
  queued transfer the engine's frame did not cover;
- `panel draw` and `panel hand-over`, the renderer's draw of the frame and the
  transfer to the display, which are what set the board's frame rate;
- `pacing sleep`, what the frontend waits after a frame: the rest of the
  16.7 ms budget, but never less than one 1 ms FreeRTOS tick;
- `other`, the rest of the frame period nothing named;
- the systems that ran, slowest first, each with its owner and phase.

Times appear in milliseconds, or in microseconds when the frame period is
under one. The switch is off in every other project; turn it on in a project's
`project_settings.yaml` or for one run with `PILL__ENGINE__FRAME_BREAKDOWN=1`.
The engine guide's profiling page explains every row, beside its own filled-in
block.

On the ESP32-C6 the cube runs at about 4 frames a second: drawing takes about
150 ms, because the chip has no floating-point unit and the rasterizer works in
floats, and the transfer takes about 32 ms. The cube turns at the same speed
whatever frame rate the board reaches, because the spin is scaled by each
frame's time.

The same project also runs in the desktop headless host
(`PROJECT_PATH=../examples/cube_esp32/cube_esp32_rust`, `cargo run --package
pill_standalone` from `modules/`), where nothing paces the updates and the
lines arrive as fast as the machine runs.

## If the picture looks wrong

ST7789 panels differ in two settings, both constants in `src/rotating_cube.rs`:

| What you see                         | Change                                                       |
| ------------------------------------ | ------------------------------------------------------------ |
| Red and blue swapped (a blue cube)   | `PORTRAIT_RGB` from `0x00` to `0x08`, the BGR colour order   |
| Colours inverted (a dark-blue cube on white) | Remove the `INVERSION_ON` command from `start`       |
| The picture shifted by 20 rows       | `ROW_OFFSET`: `20` for a 240x280 panel, `0` for a 240x240 one |
| Colours speckled or wrong in a way neither row above fixes | `to_be_bytes` to `to_le_bytes` in `write_frame`: the pixel byte order |
| A black panel and no errors          | Check the wiring and that BL reaches the backlight           |

## Memory

The renderer holds a framebuffer and a depth buffer at the panel's size, two
bytes per pixel each: 263 KB at 240x280, out of about 336 KB of heap the board
has free after start-up. The panel driver adds one 4 KB staging buffer and sends
the frame through it, so the frame is never copied whole.

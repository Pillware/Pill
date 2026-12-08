# cube_esp32

The cube example for the ESP32. A plain build logs `hello` once and then only the
runtime's heartbeat and frame breakdown; with its `rendering` feature it draws a
rotating cube on a 240x280 ST7789 panel. There is no C# twin: a device build
refuses a C# project, because the chip has no CLR.

| Project           | What it uses                                                               |
| ----------------- | -------------------------------------------------------------------------- |
| `cube_esp32_rust` | `pill_engine`; with `rendering`, `pill_rendering` and `esp-idf-hal` for SPI |

| File                           | What it holds                                                        |
| ------------------------------ | -------------------------------------------------------------------- |
| `src/lib.rs`                   | The greeting, and what `rendering` adds: the cube, its spin and light |
| `src/st7789_display_driver.rs` | The ST7789 driver: settings, pins, start-up sequence, frame write     |

## Wire the panel

Needed for `rendering` only. The pins live in `src/st7789_display_driver.rs`, one
block per embedded device config picked by the target's `embedded_device:` key, so changing embedded device configs never
means editing the file. Both XIAOs use the same six `D` pads:

| Panel | DevKitC-1 | XIAO ESP32C6 | XIAO ESP32S3 | Role                            |
| ----- | --------- | ------------ | ------------ | ------------------------------- |
| VCC   | 3V3       | 3V3          | 3V3          | Power                           |
| GND   | GND       | GND          | GND          | Ground                          |
| DIN   | GPIO 7    | D7 (GPIO 17) | D7 (GPIO 44) | SPI data (MOSI)                 |
| CLK   | GPIO 6    | D6 (GPIO 16) | D6 (GPIO 43) | SPI clock                       |
| CS    | GPIO 10   | D10 (GPIO 18)| D10 (GPIO 9) | Chip select                     |
| DC    | GPIO 9    | D9 (GPIO 20) | D9 (GPIO 8)  | Low for a command, high for data |
| RST   | GPIO 8    | D8 (GPIO 19) | D8 (GPIO 7)  | Reset                           |
| BL    | GPIO 5    | D5 (GPIO 23) | D5 (GPIO 6)  | Backlight, driven high          |

On the DevKitC-1, GPIO 5, 8 and 9 are strapping pins, driven by the panel once the
chip has booted. Both XIAOs wire the panel onto UART0's pads (GPIO 16/17 and
43/44), so their settings in `modules/frontends/pill_embedded/res/embedded_device_configs/`
move the console to USB-Serial-JTAG: read the log over the same USB-C cable you flash with.

## Build the image

Needs ESP-IDF 5.1.3 with its environment exported, its compiler for the chip, and
the espup `esp` toolchain. Without the export the build stops and asks for it,
because `esp-idf-sys` would otherwise download an ESP-IDF of its own and fail
its version check. The RISC-V compiler that `idf_tools.py` does not add has to
go on `PATH` by hand. From the repository root:

```powershell
. "C:\Users\<you>\.espressif\esp-idf\v5.1.3\export.ps1"
$env:PATH = "D:\.embuild\espressif\tools\riscv32-esp-elf\esp-12.2.0_20230208\riscv32-esp-elf\bin;$env:PATH"

python devops/tools/pill.py build examples/cube_esp32/cube_esp32_rust --build-target embedded_device.esp32_c6
python devops/tools/pill.py build examples/cube_esp32/cube_esp32_rust --build-target embedded_device.esp32_c6 --features rendering
```

The same line with `--build-target embedded_device.esp32_c6_xiao` or `--build-target embedded_device.esp32_s3_xiao` builds the cube for
the XIAOs. `--features rendering` turns on two features of that name: the
project's, which builds the cube and registers the panel, and the embedded device
frontend's, which attaches the renderer with no window and hands it every frame.

A target's `embedded_device:` names a folder under
`modules/frontends/pill_embedded/res/embedded_device_configs/` with the embedded device
config's settings and partition layout, and reaches the project's `build.rs` as
`PILL_EMBEDDED_DEVICE_CONFIG`, which picks the pins. `esp32_c6` is the DevKitC-1
(8 MB flash, UART console at 921600), `esp32_c6_xiao` the C6 XIAO (4 MB, so a 3 MB app
partition, console on USB-Serial-JTAG), `esp32_s3_xiao` the S3 XIAO (8 MB, a 4 MB app
and 3 MB of project space, and the PSRAM profile whose second buffer draws whole
frames rather than bands). The S3 XIAO has two folders: `xiao_esp32s3` leaves its
PSRAM off and `xiao_esp32s3_psram` turns it on. `esp32_s3` builds the first, `esp32_s3_psram`
and `esp32_s3_xiao` the second. A new embedded device config is an `embedded_device:` line plus its own folder.
The build sets `PILL_EMBEDDED_DEVICE_CONFIG` from the target and ignores a value set
by hand, so an embedded device config left in a shell never builds another embedded device's image.

The bundle lands in the project's `build/<date>/`, or where
`PILL_ARTIFACTS_DIR` points: `CubeEsp32Rust.elf`, `bootloader.bin`,
`partition-table.bin` and `memory_partitions_config.csv`. An image larger than
its share of the app partition stops the build before anything is copied.

### The S3 is Xtensa

Its build also needs the Xtensa compiler on `PATH` (12.2.0 for ESP-IDF 5.1.3,
under `~/.espressif/tools/xtensa-esp32s3-elf/`) and a `cargo +esp` toolchain that
can emit Xtensa code. The espup toolchains 1.94.0.0 through 1.95.0.0 cannot -
their LLVM 21 stops with `rustc-LLVM ERROR: Cannot select` (`esp-rs/rust#275`,
`#277`, `#281`) - so this tree uses 1.93.0.0 (`espup install --toolchain-version
1.93.0.0`). RISC-V works on either, so the C6 is unaffected.

On 1.93.0.0 the `image` crate, reached through the renderer's data crate, trips a
second backend bug in its JPEG DCT, so `modules/frontends/pill_embedded/Cargo.toml`
compiles that one crate at `opt-level = 0`; remove the override once the fork is
fixed.

## Flash and watch it

Flash the bundle's bootloader and partition table with the image, so the
embedded device runs the layout the build declared. Set `--chip`
(`esp32c6`, or `esp32s3` for the S3 XIAO), `--flash-size` (`8mb` for the
DevKitC-1 and the S3 XIAO, `4mb` for the C6 XIAO) and `--port` to your
embedded device:

```powershell
$env:BUNDLE = "examples/cube_esp32/cube_esp32_rust/build/<date>"
espflash flash --before default-reset --chip esp32c6 --port COM4 --flash-size 8mb --bootloader "$env:BUNDLE/bootloader.bin" --partition-table "$env:BUNDLE/memory_partitions_config.csv" --monitor --monitor-baud 921600 "$env:BUNDLE/CubeEsp32Rust.elf"
```

An embedded device that never ran a Pill image is erased once first with `espflash
erase-flash`. The DevKitC-1's console UART runs at 921600 baud rather than 115200,
so the frame loop waits less on it: a terminal on its USB-UART bridge needs
`--baud 921600` and shows the chip ROM's first lines, still at 115200, as garbage,
while USB-Serial-JTAG ignores the rate. On either XIAO the console is
USB-Serial-JTAG. After ESP-IDF's boot log and the engine's start-up lines:

```
[cube_esp32] hello
[cube_esp32] display ready | width=240 height=280 byte_order=HighByteFirst present_mode=Queued transfer_bytes=32768 free_heap_bytes=315176 largest_free_block_bytes=294912
[panel] renderer attached | width=240 height=280 byte_order=HighByteFirst
[panel] first frame presented | instances=1 draw_micros=155885 present_micros=31776
```

The `[panel]` lines are the engine's and appear only with `rendering`; `display
ready` reports the heap just before the renderer takes its two 134,400-byte
buffers. A refused queued transfer logs `queued display transfer refused` once,
and every frame goes blocking from then on.

The project turns on the engine's frame
breakdown (`engine.frame_breakdown: true`), which logs one block every few
seconds - `engine frame` with its six steps, `panel transfer wait`, `panel draw`
and `panel hand-over`, `pacing sleep` (the rest of the 16.7 ms budget, at least
one 1 ms tick), `other`, then each system slowest first. Times are milliseconds,
or microseconds when the frame period is under one. The switch is off in other
projects; turn it on with `engine.frame_breakdown: true`, or for one run with
`PILL__ENGINE__FRAME_BREAKDOWN=1`.

## Frame rate

Drawing is most of the frame. The C6 has no floating-point unit, and the first
frame's `draw_micros` above is about 156 ms, so the cube runs at a few frames a
second; the frame breakdown's `panel draw` line shows where the draw goes. The
picture on the wire, 134,400 bytes, takes about 17 ms at the DevKitC-1's 64 MHz,
54 ms at the C6 XIAO's 20 MHz and 108 ms at the S3's 10 MHz. With `Queued` the
transfer runs while the next frame is drawn. The spin is scaled by each frame's
time, so the cube turns as fast on all three. The project also runs in the desktop headless host
(`PROJECT_PATH=../examples/cube_esp32/cube_esp32_rust`, `cargo run --package
pill_standalone` from `modules/`), where nothing paces the updates.

## Display settings

Everything about how a frame reaches the glass sits at the top of
`src/st7789_display_driver.rs`, so another panel or chip changes those constants
and nothing in the renderer:

| Setting                 | Default                        | What it decides                                                                                                                                          |
| ----------------------- | ------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `DISPLAY_BYTE_ORDER`    | `HighByteFirst`                | The byte order the panel reads and the renderer stores, so a frame goes out uncopied. `LowByteFirst` also switches the ST7789 through RAMCTRL - check the colours, not every module honours it over SPI |
| `PRESENT_MODE`          | `Queued`, `Blocking` on the S3 | `Queued` hands the frame to the DMA and starts the next one; `Blocking` waits for each transfer, for a bus without DMA or for frames in PSRAM, which the DMA sends as zeros |
| `SPI_CLOCK_HERTZ`       | 64 / 20 / 10 MHz               | One per embedded device config: the DevKitC-1's directly-routed pins, the XIAOs' matrix-routed ones (40 MHz left the C6 XIAO blank), and the S3 starting slow. Too fast a clock corrupts the start-up sequence and leaves the panel backlit and empty |
| `TRANSFER_BYTES`        | 32 KB                          | The longest single transfer; the bus's own limit wins when it is smaller                                                                                  |
| `QUEUED_TRANSFER_LIMIT` | 8                              | Transfers in flight at once; a 240x280 frame at 32 KB needs five                                                                                          |

## If the picture looks wrong

ST7789 panels differ in a few settings, all constants in
`src/st7789_display_driver.rs`:

| What you see                                 | Change                                                       |
| -------------------------------------------- | ------------------------------------------------------------ |
| Red and blue swapped (a blue cube)           | `PORTRAIT_RGB` from `0x00` to `0x08`, the BGR colour order   |
| Colours inverted (a dark-blue cube on white) | Remove the `INVERSION_ON` command from `start`               |
| The picture shifted by 20 rows               | `ROW_OFFSET`: `20` for a 240x280 panel, `0` for a 240x240 one |
| Colours speckled or otherwise wrong          | `DISPLAY_BYTE_ORDER` from `HighByteFirst` to `LowByteFirst`  |
| A black panel and no errors                  | Check the wiring, and that BL reaches the backlight           |

## Memory

A framebuffer and a depth buffer at the panel's size, two bytes a pixel each: 263
KB at 240x280, out of the roughly 336 KB of heap free after start-up. The driver
adds one 4 KB staging buffer, which only the `Blocking` and byte-swapping paths
copy the frame through; a `Queued` frame goes to the DMA straight from the
framebuffer.

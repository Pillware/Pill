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

| File                        | What it holds                                                          |
| --------------------------- | ---------------------------------------------------------------------- |
| `src/lib.rs`                | The greeting, and what `rendering` adds: the cube, its spin and its light |
| `src/st7789_display_driver.rs` | How the frame reaches the glass: the ST7789 driver, its settings and pins |

## Wire the panel

Only needed for `rendering`. Every wiring this example carries lives in
`src/st7789_display_driver.rs`, picked by the target's `board:` key rather than
by editing the file. The two XIAO boards are wired to the same six `D` pads; the
GPIO behind each pad differs, which is what the third column of that table shows:

| Panel | ESP32-C6-DevKitC-1 | XIAO ESP32C6 | XIAO ESP32S3 | Role                                  |
| ----- | ------------------ | ------------ | ------------ | ------------------------------------- |
| VCC   | 3V3                | 3V3          | 3V3          | Power                                 |
| GND   | GND                | GND          | GND          | Ground                                |
| DIN   | GPIO 7             | D7 (GPIO 17) | D7 (GPIO 44) | SPI data (MOSI)                       |
| CLK   | GPIO 6             | D6 (GPIO 16) | D6 (GPIO 43) | SPI clock                             |
| CS    | GPIO 10            | D10 (GPIO 18)| D10 (GPIO 9) | Chip select                           |
| DC    | GPIO 9             | D9 (GPIO 20) | D9 (GPIO 8)  | Low for a command byte, high for data |
| RST   | GPIO 8             | D8 (GPIO 19) | D8 (GPIO 7)  | Reset                                 |
| BL    | GPIO 5             | D5 (GPIO 23) | D5 (GPIO 6)  | Backlight, driven high                |

On the DevKitC-1, GPIO 5, 8 and 9 are strapping pins, which the panel drives
once the chip has booted.

Both XIAO boards put two of the panel's lines on pads the chip also uses for
UART0 (GPIO 16 and 17 on the C6, GPIO 43 and 44 on the S3), which is why their
settings files move the console to the chip's USB-Serial-JTAG
(`modules/frontends/pill_embedded/res/xiao_esp32c6/sdk_config` and
`res/xiao_esp32s3/sdk_config`): every log line would otherwise arrive on the
panel's clock line. Read the log on the same USB-C cable you flash through.

## Build the image

The device build needs ESP-IDF 5.1.3, its RISC-V toolchain and the espup `esp`
Rust toolchain. Export ESP-IDF's environment first: without it `esp-idf-sys`
downloads an ESP-IDF of its own and fails on the toolchain version. On this
machine that means the toolchain directory `idf_tools.py` does not add, so
prepend `D:\.embuild\espressif\tools\riscv32-esp-elf\esp-12.2.0_20230208\riscv32-esp-elf\bin`
to `PATH` as well. Run it from the repository root:

```powershell
. "C:\Users\<you>\.espressif\esp-idf\v5.1.3\export.ps1"

# The logging build.
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target c6

# The rotating cube on the panel.
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target c6 --features rendering

# The same on the XIAO ESP32C6.
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target c6_xiao --features rendering

# And on the XIAO ESP32S3, whose build needs the Xtensa toolchain (see below).
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target s3_xiao --features rendering
```

`--features rendering` turns on two features with one name: the project's own,
which builds the cube and registers the panel, and the embedded frontend's,
which attaches the renderer with no window and hands it every frame.

The target's `board:` key names a folder under
`modules/frontends/pill_embedded/res/`, which carries the settings that board
changes and its own partition layout, and the same name reaches the project's
`build.rs` as `PILL_EMBEDDED_BOARD`, which picks the panel's pins. `c6` is the
DevKitC-1 (8 MB flash, UART console at 921600); `c6_xiao` is the C6 XIAO (4 MB
flash, so the app sits in a 3 MB factory partition, console on the chip's own
USB-Serial-JTAG); `s3_xiao` is the S3 XIAO (8 MB flash, a 4 MB app and 3 MB of
project space, the same console move, and the PSRAM renderer profile, whose
second buffer lets it draw a whole frame instead of bands). A board with no
target yet is one `board:` line away, under a name you choose:

```powershell
$env:PILL_EMBEDDED_BOARD = "xiao_esp32c6"
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target c6 --features rendering
```

The S3 is Xtensa, not RISC-V, so its build needs the Xtensa compiler on `PATH`
as well (`~/.espressif/tools/xtensa-esp32s3-elf/<version>/xtensa-esp32s3-elf/bin`,
12.2.0 for ESP-IDF 5.1.3) and a `cargo +esp` toolchain that can generate Xtensa
code. The espup toolchains from 1.94.0.0 to 1.95.0.0 cannot - their LLVM 21
backs out with `rustc-LLVM ERROR: Cannot select` on this workspace
(`esp-rs/rust#275`, `#277`, `#281`) - so the toolchain here is 1.93.0.0
(`espup install --toolchain-version 1.93.0.0`) until the fork is fixed. On
RISC-V either works, so the C6 targets are unaffected.

Even on 1.93.0.0 one crate trips a second backend bug: `image`, which reaches
every image through the renderer's data crate, dies on its JPEG DCT
(`Cannot select: i32 = Constant<-4096>`). `modules/frontends/pill_embedded/Cargo.toml`
therefore compiles that one crate at `opt-level = 0`; remove that override once
the fork is fixed.

The bundle lands in `examples/cube_esp32/cube_esp32_rust/build/<date>/` (or the
folder `PILL_ARTIFACTS_DIR` names): the image `CubeEsp32Rust.elf`,
`bootloader.bin` and `memory_partitions_config.csv`.

## Flash and watch it

Flash the bundle's bootloader and partition table with the image, not the image
alone, so the board runs the layout the build declared. Replace `COM4` with your
board's port, `--chip` with the chip (`esp32c6`, or `esp32s3` for the S3 XIAO)
and `--flash-size` with the board's flash chip (`8mb` for the DevKitC-1 and the
S3 XIAO, `4mb` for the C6 XIAO):

```powershell
$env:BUNDLE = "examples/cube_esp32/cube_esp32_rust/build/<date>"
espflash flash --before default-reset --chip esp32c6 --port COM4 --flash-size 8mb --bootloader "$env:BUNDLE/bootloader.bin" --partition-table "$env:BUNDLE/memory_partitions_config.csv" --monitor --monitor-baud 921600 "$env:BUNDLE/CubeEsp32Rust.elf"
```

A board that never ran a Pill image is erased once first:
`espflash erase-flash --chip esp32c6 --port COM4 --before default-reset`.

On either XIAO the console is the chip's own USB-Serial-JTAG, so
`--monitor-baud` does not matter there — reading the port at 921600 simply
works.

The console's UART runs at 921600 baud, not the usual 115200, so the frame
loop waits less on the serial line
(`modules/frontends/pill_embedded/res/ESP32-C6-DevKitC-1-N8/sdk_config` explains why). The
console reaches both of the board's USB ports. On the native USB port
(USB-Serial-JTAG) the baud rate makes no difference. On the USB-UART bridge
port a terminal needs the same rate, for example
`espflash monitor --port COM4 --baud 921600`, and only the chip ROM's first
few boot lines, still sent at 115200, show as garbage.

## Display settings

Everything about how a frame reaches the glass sits at the top of
`src/st7789_display_driver.rs`, so another panel or another chip changes those
constants and nothing in the renderer:

| Setting                 | Default          | What it decides                                                                                                   |
| ----------------------- | ---------------- | ----------------------------------------------------------------------------------------------------------------- |
| `DISPLAY_BYTE_ORDER`    | `HighByteFirst`  | The byte order the panel reads; the renderer stores its pixels in it, so a frame goes out with no copy. `LowByteFirst` also switches an ST7789 through RAMCTRL - check the colours, not every module honours it over SPI |
| `PRESENT_MODE`          | `Queued`, `Blocking` on the S3 | `Queued` hands the frame to the SPI DMA and lets the next frame start; `Blocking` waits for every transfer, for a chip or bus without DMA, or for a board whose frames the DMA cannot read (the S3's live in PSRAM, so that board copies each frame through internal RAM and sends it blocking) |
| `SPI_CLOCK_HERTZ`       | 64 / 20 / 10 MHz | The SPI clock, one constant per board: the DevKitC-1's directly-routed bus pins take 64 MHz, the C6 XIAO's matrix-routed ones 20 MHz (40 MHz there left the panel blank), and the S3 XIAO starts at 10 MHz, on a clock pin that also goes through the matrix. A clock the panel cannot follow corrupts the start-up sequence and leaves the panel backlit with nothing on it |
| `TRANSFER_BYTES`        | 32 KB            | The longest single transfer; the driver uses the bus's own limit when that is smaller                            |
| `QUEUED_TRANSFER_LIMIT` | 8                | Transfers kept in flight at once; a 240x280 frame in 32 KB transfers needs five                                  |

`display ready` prints the byte order, the present mode and the transfer size
the board ended up with. When the SPI driver refuses a queued transfer, the
console says `queued display transfer refused` once and the display sends every
frame blocking from then on.

## What to watch

After ESP-IDF's boot log and the engine's start-up lines:

```
[cube_esp32] hello
[cube_esp32] display ready | width=240 height=280 byte_order=HighByteFirst present_mode=Queued transfer_bytes=32768 free_heap_bytes=315176 largest_free_block_bytes=294912
[panel] renderer attached | width=240 height=280 byte_order=HighByteFirst
[panel] first frame presented | instances=1 draw_micros=155885 present_micros=31776
```

The `[panel]` lines are the engine's and only appear with `rendering`. The
project's own `display ready` reports the heap just before the renderer takes
its two 134,400-byte buffers, so a project that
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

On the ESP32-C6 the cube runs at about 50 frames a second on the DevKitC-1 and
about 16 on the C6 XIAO: drawing takes 5 to 6 ms at the flat tier the C6 profile
defaults to, and nearly all of the rest of the frame is the picture on the wire.
That transfer is 8 ms at 64 MHz, which the DevKitC-1 gets from its
directly-routed bus pins, and 54 ms at the 20 MHz the C6 XIAO's matrix-routed
pins take — 40 MHz there left the panel backlit and blank. The S3 XIAO runs at
about 8 frames a second at the 10 MHz it starts with, 106 ms of the frame on the
wire; raise its clock in steps once the picture is right. The cube
turns at the same speed whatever frame rate the board reaches, because the spin
is scaled by each frame's time.

The same project also runs in the desktop headless host
(`PROJECT_PATH=../examples/cube_esp32/cube_esp32_rust`, `cargo run --package
pill_standalone` from `modules/`), where nothing paces the updates and the
lines arrive as fast as the machine runs.

## If the picture looks wrong

ST7789 panels differ in a few settings, all constants in
`src/st7789_display_driver.rs`:

| What you see                         | Change                                                       |
| ------------------------------------ | ------------------------------------------------------------ |
| Red and blue swapped (a blue cube)   | `PORTRAIT_RGB` from `0x00` to `0x08`, the BGR colour order   |
| Colours inverted (a dark-blue cube on white) | Remove the `INVERSION_ON` command from `start`       |
| The picture shifted by 20 rows       | `ROW_OFFSET`: `20` for a 240x280 panel, `0` for a 240x240 one |
| Colours speckled or wrong in a way neither row above fixes | `DISPLAY_BYTE_ORDER` from `HighByteFirst` to `LowByteFirst`: the byte order of a pixel |
| A black panel and no errors          | Check the wiring and that BL reaches the backlight           |

## Memory

The renderer holds a framebuffer and a depth buffer at the panel's size, two
bytes per pixel each: 263 KB at 240x280, out of about 336 KB of heap the board
has free after start-up. The panel driver adds one 4 KB staging buffer and sends
the frame through it, so the frame is never copied whole.

# cube_esp32

The cube example for the ESP32-C6, before it draws anything. The board has no
display output yet, so the project only logs to the serial console: `hello`
once at start-up, then the number of every frame.

There is no C# twin: a device build refuses a C# project, because the chip has
no CLR.

| Project           | What it uses                                                    |
| ----------------- | --------------------------------------------------------------- |
| `cube_esp32_rust` | `pill_engine` only: one ECS system that reads the engine's clock |

## Build the image

The device build needs ESP-IDF 5.1.3, its RISC-V toolchain and the espup `esp`
Rust toolchain. Export ESP-IDF's environment first: without it `esp-idf-sys`
downloads an ESP-IDF of its own and fails on the toolchain version. Run it from
the repository root:

```powershell
. "C:\Users\<you>\.espressif\esp-idf\v5.1.3\export.ps1"
python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target riscv32imac-esp-espidf
```

The bundle lands in `examples/cube_esp32/cube_esp32_rust/build/<date>/`: the
image `CubeEsp32Rust.elf`, `bootloader.bin` and `memory_partitions_config.csv`.

## Flash and watch it

Flash the bundle's bootloader and partition table with the image, not the image
alone, so the board runs the layout the build declared. Replace `COM4` with your
board's port:

```powershell
$env:BUNDLE = "examples/cube_esp32/cube_esp32_rust/build/<date>"
espflash flash --chip esp32c6 --port COM4 --flash-size 8mb --bootloader "$env:BUNDLE/bootloader.bin" --partition-table "$env:BUNDLE/memory_partitions_config.csv" --monitor "$env:BUNDLE/CubeEsp32Rust.elf"
```

A board that never ran a Pill image is erased once first:
`espflash erase-flash --chip esp32c6 --port COM4 --before default-reset`.

## What to watch

After ESP-IDF's boot log and the engine's start-up lines:

```
[cube_esp32] hello
[cube_esp32] frame=1
[cube_esp32] frame=2
[cube_esp32] frame=3
```

The device frontend paces updates to 60 a second, so the frame lines arrive at
about that rate. The same project also runs in the desktop headless host
(`PROJECT_PATH=../examples/cube_esp32/cube_esp32_rust`, `cargo run --package
pill_standalone` from `modules/`), where nothing paces the updates and the
lines arrive as fast as the machine runs.

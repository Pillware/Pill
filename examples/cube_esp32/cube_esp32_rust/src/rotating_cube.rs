//! The rotating cube the `rendering` feature draws, and the ST7789 panel the
//! ESP32-C6 shows it on.
//!
//! # Responsibilities
//!
//! - Build the cube's mesh and material in code, and add the camera and the
//!   cube to the world ([`setup`]).
//! - Spin the cube around X, Y and Z every frame ([`spin_cube_system`]).
//! - On the ESP32-C6, drive a 240x280 ST7789 panel over SPI and register it as
//!   the project's panel output, so the frontend hands it every frame the
//!   renderer draws ([`panel::St7789Panel`]).
//!
//! # Design
//!
//! The renderer belongs to the frontend, not to this project. Each frame it
//! draws the scene this world describes into its own RGB565 buffer, then lends
//! those pixels to the output registered here. This file says what to draw and
//! how the pixels reach the glass; it never draws a pixel itself.
//!
//! The mesh and the material are built in code rather than read from `res`, so
//! the device image needs no asset pack and no file system.
//!
//! The panel exists only in the device build (`target_os = "espidf"`). A
//! desktop build with this feature still builds the scene, but registers no
//! output, so nothing shows it.
//!
//! # Wiring
//!
//! The pins are the ESP32-C6-DevKitC-1's, chosen clear of the strapping pins
//! (4, 5, 8, 9, 15), the USB pins (12, 13) and UART0 (16, 17). GPIO 6 and 7 are
//! the SPI2 pins the chip routes directly, which is what allows the fastest
//! clock.
//!
//! | Panel | ESP32-C6 | Role                                   |
//! | ----- | -------- | -------------------------------------- |
//! | VCC   | 3V3      | Power                                  |
//! | GND   | GND      | Ground                                 |
//! | DIN   | GPIO 7   | SPI data (MOSI)                        |
//! | CLK   | GPIO 6   | SPI clock                              |
//! | CS    | GPIO 18  | Chip select, low while a write runs    |
//! | DC    | GPIO 19  | Low for a command byte, high for data  |
//! | RST   | GPIO 20  | Reset, low to reset                    |
//! | BL    | GPIO 21  | Backlight, driven high                 |

// External crates
use pill_engine::{system, AssetManager, Engine, Query, Res, SystemError, Time, World};
use pill_rendering::{
    CameraComponent, Material, Mesh, MeshRendererComponent, MeshVertex, TransformComponent,
};

// =============================================================================
// Constants
// =============================================================================

/// Spin speed around X, Y and Z, in radians per second: the desktop cube's.
pub const SPIN_RATES_RADIANS_PER_SECOND: [f32; 3] = [0.6, 1.0, 0.3];

/// Where the camera stands: on +Z, looking down -Z at the cube. Closer than the
/// desktop cube's camera, so the cube fills more of a small panel.
const CAMERA_TRANSLATION: [f32; 3] = [0.0, 0.0, 3.0];

/// The cube's colour, as sRGB channels in `0.0..=1.0`: an orange that stays
/// readable on a small panel in daylight.
const CUBE_COLOUR: [f32; 3] = [1.0, 0.55, 0.1];

/// The material slot both renderers read a surface's base colour from.
const BASE_COLOUR_SLOT: &str = "pbr_base";

/// The six faces of the unit cube, as `(normal, tangent, bitangent)`.
///
/// Each face's corners are its centre plus or minus half a tangent and half a
/// bitangent. The tangent crossed with the bitangent is the normal, so the
/// corners in the order [`cube_mesh`] takes them wind counter-clockwise when
/// seen from outside.
const CUBE_FACES: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
    ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
    ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
    ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
    ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
];

// =============================================================================
// Free Functions
// =============================================================================

/// Registers the renderer's data, adds the camera and the cube, and, on the
/// ESP32-C6, registers the panel the frames go to.
///
/// # Errors
///
/// Returns why the scene could not be built - the world has no asset store, or
/// an entity could not be created - or why the panel did not start.
pub fn setup(engine: &mut Engine) -> Result<(), String> {
    // Step 1: the renderer's components, asset types and the resources its
    // frame system reads.
    let status = pill_rendering::register(engine);
    if status != 0 {
        return Err(format!(
            "the renderer's data failed to register with status {status}"
        ));
    }
    // Step 2: the camera and the cube.
    create_scene(engine.world_mut())?;
    // Step 3: the panel, on the board only.
    #[cfg(target_os = "espidf")]
    {
        let panel = panel::St7789Panel::take()
            .map_err(|error| format!("the ST7789 panel did not start: {error}"))?;
        engine
            .world_mut()
            .insert_resource(pill_rendering::PanelOutputSlot::new(panel));
        // The renderer's two buffers are allocated next, and each needs one
        // free block of `width * height * 2` bytes, so the free heap and its
        // longest block are what decide whether the panel can run.
        let (free_bytes, largest_free_block_bytes) = panel::free_heap();
        pill_engine::tracing::info!(
            "[cube_esp32] panel ready | width={} height={} free_heap_bytes={} largest_free_block_bytes={}",
            panel::PANEL_WIDTH,
            panel::PANEL_HEIGHT,
            free_bytes,
            largest_free_block_bytes
        );
    }
    Ok(())
}

/// Adds the camera, then the cube with its mesh and material, unless the world
/// already has them.
///
/// The check keeps a second `init` - what a desktop hot reload runs - from
/// adding a second cube.
///
/// # Errors
///
/// Returns the engine's entity-creation error as text, or a message when the
/// world has no `AssetManager` resource.
fn create_scene(world: &mut World) -> Result<(), String> {
    // Step 1: the camera.
    if Query::<&CameraComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        world
            .create_entity()
            .with(CameraComponent::default())
            .with(TransformComponent {
                translation: CAMERA_TRANSLATION,
                ..Default::default()
            })
            .build()
            .map_err(|error| error.to_string())?;
    }

    // Step 2: the cube, with its mesh and material added to the asset store.
    if Query::<&MeshRendererComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        let asset_manager = world
            .get_resource_mut::<AssetManager>()
            .ok_or("the engine AssetManager resource is missing")?;
        let mesh_handle = asset_manager.add(cube_mesh());
        let material_handle = asset_manager.add(
            Material::builder("cube")
                .color_parameter(BASE_COLOUR_SLOT, CUBE_COLOUR)
                .build(),
        );
        world
            .create_entity()
            .with(TransformComponent::default())
            .with(
                MeshRendererComponent::builder()
                    .mesh(&mesh_handle)
                    .material(&material_handle)
                    .build(),
            )
            .build()
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The unit cube, centred on the origin: four corners and two triangles per
/// face, so every face carries its own normal.
fn cube_mesh() -> Mesh {
    let mut vertices = Vec::with_capacity(CUBE_FACES.len() * 4);
    let mut indices = Vec::with_capacity(CUBE_FACES.len() * 6);
    for (normal, tangent, bitangent) in CUBE_FACES {
        let first_index = vertices.len() as u32;
        // Corners counter-clockwise from the face's lower left, seen from
        // outside, with the texture coordinates that go with them.
        for (tangent_side, bitangent_side, texture_coordinates) in [
            (-0.5, -0.5, [0.0, 1.0]),
            (0.5, -0.5, [1.0, 1.0]),
            (0.5, 0.5, [1.0, 0.0]),
            (-0.5, 0.5, [0.0, 0.0]),
        ] {
            let position = std::array::from_fn(|axis| {
                normal[axis] * 0.5 + tangent[axis] * tangent_side + bitangent[axis] * bitangent_side
            });
            vertices.push(MeshVertex {
                position,
                texture_coordinates,
                normal,
                tangent,
                bitangent,
            });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first_index + corner));
    }
    Mesh::from_data("cube", vertices, indices)
}

/// Spins every drawn entity around X, Y and Z.
///
/// The rotation is scaled by the time the frame took, so the cube turns at the
/// same speed whatever frame rate the panel reaches.
#[system(name = "spin_cube")]
fn spin_cube_system(
    time: Res<Time>,
    mut drawn_entities: Query<(&mut TransformComponent, &MeshRendererComponent)>,
) -> Result<(), SystemError> {
    let Some(time) = time.get() else {
        return Ok(());
    };
    let delta_seconds = time.delta_seconds();
    let [x, y, z] = SPIN_RATES_RADIANS_PER_SECOND;
    let frame_rotation = glam::Quat::from_euler(
        glam::EulerRot::XYZ,
        x * delta_seconds,
        y * delta_seconds,
        z * delta_seconds,
    );
    for (mut transform, _) in drawn_entities.iter_mut() {
        let current_rotation = glam::Quat::from_array(
            pill_engine::common_components::rotation_or_identity(transform.rotation),
        );
        transform.rotation = (frame_rotation * current_rotation).normalize().to_array();
    }
    Ok(())
}

// =============================================================================
// The panel
// =============================================================================

/// The ST7789 panel driver: the SPI bus, the control pins, the panel's start-up
/// sequence and the frame write.
#[cfg(target_os = "espidf")]
pub mod panel {
    // External crates
    use esp_idf_hal::delay::FreeRtos;
    use esp_idf_hal::gpio::{AnyIOPin, AnyOutputPin, Output, OutputPin, PinDriver};
    use esp_idf_hal::peripherals::Peripherals;
    use esp_idf_hal::spi::config::{Config, DriverConfig, MODE_0};
    use esp_idf_hal::spi::{Dma, SpiDeviceDriver, SpiDriver};
    use esp_idf_hal::sys::EspError;
    use esp_idf_hal::units::Hertz;
    use pill_rendering::{PanelFrame, PanelOutput};

    /// The panel's width in pixels.
    pub const PANEL_WIDTH: u32 = 240;

    /// The panel's height in pixels.
    pub const PANEL_HEIGHT: u32 = 280;

    /// The first controller column the glass shows. The ST7789's memory is
    /// 240x320; this panel shows all 240 columns.
    const COLUMN_OFFSET: u16 = 0;

    /// The first controller row the glass shows: a 240x280 panel shows rows 20
    /// to 299 of the controller's 320.
    const ROW_OFFSET: u16 = 20;

    /// The SPI clock. 40 MHz is within what the ST7789 is specified for; one
    /// full 240x280 frame then takes about 54 ms on the wire.
    const SPI_CLOCK_HERTZ: u32 = 64_000_000;

    /// Bytes per SPI write while a frame is sent: the DMA transfer size, and
    /// the size of the one staging buffer the panel keeps.
    const CHUNK_BYTES: usize = 4096;

    /// Frames between two reports of failed writes, so a disconnected panel
    /// does not flood the log.
    const FAILURE_REPORT_FRAMES: u32 = 300;

    // The ST7789 commands this driver sends, by their datasheet names.

    /// SWRESET: resets every register to its default.
    const SOFTWARE_RESET: u8 = 0x01;
    /// SLPOUT: leaves sleep mode.
    const SLEEP_OUT: u8 = 0x11;
    /// NORON: normal display mode, the whole panel active.
    const NORMAL_MODE_ON: u8 = 0x13;
    /// INVON: inverts every pixel, which the IPS glass these panels use needs
    /// for true colours.
    const INVERSION_ON: u8 = 0x21;
    /// DISPON: turns the output on.
    const DISPLAY_ON: u8 = 0x29;
    /// CASET: the column range the next memory write fills.
    const COLUMN_ADDRESS_SET: u8 = 0x2A;
    /// RASET: the row range the next memory write fills.
    const ROW_ADDRESS_SET: u8 = 0x2B;
    /// RAMWR: the pixel data follows.
    const MEMORY_WRITE: u8 = 0x2C;
    /// MADCTL: scan direction and colour order.
    const MEMORY_ACCESS_CONTROL: u8 = 0x36;
    /// COLMOD: bits per pixel on the interface.
    const PIXEL_FORMAT: u8 = 0x3A;

    /// MADCTL value: portrait, top to bottom, left to right, RGB order. A panel
    /// that shows red and blue swapped needs `0x08` (BGR) instead.
    const PORTRAIT_RGB: u8 = 0x00;
    /// COLMOD value: 16-bit RGB565 pixels.
    const RGB565: u8 = 0x55;

    /// The heap's free bytes and its longest free block, in bytes, as
    /// `(free, largest block)`.
    pub fn free_heap() -> (usize, usize) {
        use esp_idf_hal::sys::{
            heap_caps_get_free_size, heap_caps_get_largest_free_block, MALLOC_CAP_8BIT,
        };
        // SAFETY: both functions only read the allocator's bookkeeping, take a
        // capability mask by value and may be called from any task.
        unsafe {
            (
                heap_caps_get_free_size(MALLOC_CAP_8BIT),
                heap_caps_get_largest_free_block(MALLOC_CAP_8BIT),
            )
        }
    }

    /// A 240x280 ST7789 on SPI2, with its data/command, reset and backlight
    /// pins.
    pub struct St7789Panel {
        /// The panel on the SPI bus; the driver toggles chip select per write.
        spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
        /// Low while a command byte is sent, high while data is.
        data_command: PinDriver<'static, AnyOutputPin, Output>,
        /// Held high once the panel is reset; kept so it stays driven.
        _reset: PinDriver<'static, AnyOutputPin, Output>,
        /// Held high to keep the backlight on; kept so it stays driven.
        _backlight: PinDriver<'static, AnyOutputPin, Output>,
        /// The staging buffer one SPI write sends: pixels in the panel's byte
        /// order. Stored as words, so it is four-byte aligned and the SPI
        /// driver can send it by DMA without copying it first.
        chunk: Vec<u32>,
        /// Frames whose write failed since the last report.
        failed_frames: u32,
        /// Frames presented since the last failure report.
        frames_since_report: u32,
    }

    impl St7789Panel {
        /// Takes the chip's peripherals, starts the SPI bus and the panel, and
        /// turns the backlight on.
        ///
        /// # Errors
        ///
        /// Returns the ESP-IDF error when the peripherals were already taken, or
        /// when the SPI bus or a pin cannot be configured. A panel that is not
        /// connected does not fail here: SPI writes are not acknowledged.
        pub fn take() -> Result<Self, EspError> {
            // Step 1: the bus and the pins.
            let peripherals = Peripherals::take()?;
            let pins = peripherals.pins;
            let spi = SpiDeviceDriver::new_single(
                peripherals.spi2,
                pins.gpio6,
                pins.gpio7,
                None::<AnyIOPin>,
                Some(pins.gpio18),
                &DriverConfig::new().dma(Dma::Auto(CHUNK_BYTES)),
                &Config::new()
                    .baudrate(Hertz(SPI_CLOCK_HERTZ))
                    .data_mode(MODE_0)
                    .write_only(true),
            )?;
            let data_command = PinDriver::output(pins.gpio19.downgrade_output())?;
            let mut reset = PinDriver::output(pins.gpio20.downgrade_output())?;
            let backlight = PinDriver::output(pins.gpio21.downgrade_output())?;

            // Step 2: a hardware reset: high, a pulse low, then the time the
            // controller needs before it takes a command.
            reset.set_high()?;
            FreeRtos::delay_ms(5);
            reset.set_low()?;
            FreeRtos::delay_ms(10);
            reset.set_high()?;
            FreeRtos::delay_ms(120);

            // Step 3: the start-up sequence, then the backlight.
            let mut panel = Self {
                spi,
                data_command,
                _reset: reset,
                _backlight: backlight,
                chunk: vec![0; CHUNK_BYTES / 4],
                failed_frames: 0,
                frames_since_report: 0,
            };
            panel.start()?;
            panel._backlight.set_high()?;
            Ok(panel)
        }

        /// Sends the start-up sequence: out of sleep, 16-bit pixels, portrait,
        /// inverted for IPS glass, display on.
        ///
        /// # Errors
        ///
        /// Returns the ESP-IDF error of the first write that failed.
        fn start(&mut self) -> Result<(), EspError> {
            self.command(SOFTWARE_RESET, &[])?;
            FreeRtos::delay_ms(150);
            self.command(SLEEP_OUT, &[])?;
            FreeRtos::delay_ms(120);
            self.command(MEMORY_ACCESS_CONTROL, &[PORTRAIT_RGB])?;
            self.command(PIXEL_FORMAT, &[RGB565])?;
            self.command(INVERSION_ON, &[])?;
            self.command(NORMAL_MODE_ON, &[])?;
            FreeRtos::delay_ms(10);
            self.command(DISPLAY_ON, &[])?;
            FreeRtos::delay_ms(20);
            Ok(())
        }

        /// Sends one command byte, then its parameters as data.
        ///
        /// # Errors
        ///
        /// Returns the ESP-IDF error of the write or the pin change that failed.
        fn command(&mut self, command: u8, parameters: &[u8]) -> Result<(), EspError> {
            self.data_command.set_low()?;
            self.spi.write(&[command])?;
            if !parameters.is_empty() {
                self.data_command.set_high()?;
                self.spi.write(parameters)?;
            }
            Ok(())
        }

        /// Writes one full frame: the window that covers the glass, then every
        /// pixel, high byte first, one staging buffer at a time.
        ///
        /// # Errors
        ///
        /// Returns the ESP-IDF error of the first write that failed; the rest of
        /// the frame is not sent.
        fn write_frame(&mut self, pixels: &[u16]) -> Result<(), EspError> {
            // Step 1: the window, inclusive at both ends, in controller
            // coordinates.
            let column_end = COLUMN_OFFSET + PANEL_WIDTH as u16 - 1;
            let row_end = ROW_OFFSET + PANEL_HEIGHT as u16 - 1;
            let [column_start_high, column_start_low] = COLUMN_OFFSET.to_be_bytes();
            let [column_end_high, column_end_low] = column_end.to_be_bytes();
            let [row_start_high, row_start_low] = ROW_OFFSET.to_be_bytes();
            let [row_end_high, row_end_low] = row_end.to_be_bytes();
            self.command(
                COLUMN_ADDRESS_SET,
                &[
                    column_start_high,
                    column_start_low,
                    column_end_high,
                    column_end_low,
                ],
            )?;
            self.command(
                ROW_ADDRESS_SET,
                &[row_start_high, row_start_low, row_end_high, row_end_low],
            )?;

            // Step 2: the pixels. The renderer packs each one as a native u16,
            // and the panel reads the high byte first.
            self.command(MEMORY_WRITE, &[])?;
            self.data_command.set_high()?;
            let chunk_bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut self.chunk);
            for pixel_run in pixels.chunks(CHUNK_BYTES / 2) {
                for (pixel, destination) in pixel_run.iter().zip(chunk_bytes.chunks_exact_mut(2)) {
                    destination.copy_from_slice(&pixel.to_be_bytes());
                }
                self.spi.write(&chunk_bytes[..pixel_run.len() * 2])?;
            }
            Ok(())
        }
    }

    impl PanelOutput for St7789Panel {
        fn size(&self) -> (u32, u32) {
            (PANEL_WIDTH, PANEL_HEIGHT)
        }

        fn present(&mut self, frame: PanelFrame<'_>) {
            // A frame of another size would be written across the wrong rows.
            if frame.width != PANEL_WIDTH || frame.height != PANEL_HEIGHT {
                pill_engine::tracing::error!(
                    "[cube_esp32] panel frame refused | width={} height={}",
                    frame.width,
                    frame.height
                );
                return;
            }
            if let Err(error) = self.write_frame(frame.pixels) {
                if self.failed_frames == 0 {
                    pill_engine::tracing::error!("[cube_esp32] panel write failed: {error}");
                }
                self.failed_frames += 1;
            }
            // Report the failures of the last few seconds once, then count again.
            self.frames_since_report += 1;
            if self.frames_since_report >= FAILURE_REPORT_FRAMES {
                if self.failed_frames > 0 {
                    pill_engine::tracing::error!(
                        "[cube_esp32] panel writes failed | frames={} of={}",
                        self.failed_frames,
                        self.frames_since_report
                    );
                }
                self.failed_frames = 0;
                self.frames_since_report = 0;
            }
        }
    }
}

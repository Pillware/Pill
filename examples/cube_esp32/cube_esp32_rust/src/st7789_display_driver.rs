//! The ST7789 display driver: SPI2, the control pins, the start-up sequence and
//! the frame write ([`St7789Display`]).
//!
//! # Responsibilities
//!
//! - Start SPI2, the control pins and the display for the embedded device this image was
//!   built for ([`St7789Display::take`]).
//! - Register as the project's display output and put the frames it is handed on
//!   the glass.
//! - Report the heap the renderer's buffers come from ([`free_heap`]).
//!
//! # Design
//!
//! A frame leaves one of three ways, picked per frame:
//!
//! - **Queued** (the default): the frame goes to the SPI DMA in a few large
//!   transfers and `begin_present` returns at once, so the engine draws the next
//!   frame while the display receives this one.
//! - **Blocking**: the same transfers waited for one by one, for a bus without
//!   DMA or memory the DMA cannot read.
//! - **Swapped**: a frame in the wrong byte order is copied a pixel at a time
//!   into the staging buffer, bytes swapped, and sent from there.
//!
//! The constants below say which one an embedded device uses. Another display or chip changes
//! them, never the renderer.
//!
//! The file exists only in the device build (`target_os = "espidf"`); a desktop
//! build draws nothing.
//!
//! # Wiring
//!
//! Three embedded device configs, chosen at compile time by `build.rs` from
//! `PILL_EMBEDDED_DEVICE_CONFIG` - the same name that picks the embedded device config's SDK settings and
//! partition layout. A further embedded device config is a folder under
//! `modules/frontends/pill_embedded/res/embedded_device_configs/` plus its pins in
//! [`St7789Display::take`].
//!
//! **ESP32-C6-DevKitC-1-N8** (the default), by GPIO:
//!
//! | Display | ESP32-C6 | Role                 |
//! | ----- | -------- | -------------------- |
//! | VCC   | 3V3      | Power                |
//! | GND   | GND      | Ground               |
//! | DIN   | GPIO 7   | SPI data (MOSI)      |
//! | CLK   | GPIO 6   | SPI clock (SPI2 pin) |
//! | CS    | GPIO 10  | Chip select          |
//! | DC    | GPIO 9   | Command/data select  |
//! | RST   | GPIO 8   | Reset                |
//! | BL    | GPIO 5   | Backlight            |
//!
//! **Both XIAO embedded devices** use the same six `D` pads. On each of them the display's
//! clock and data land on UART0's pins, so that embedded device's image puts its console
//! on USB-Serial-JTAG instead:
//!
//! | Display | XIAO | ESP32-C6 | ESP32-S3 | Role                 |
//! | ----- | ---- | -------- | -------- | -------------------- |
//! | VCC   | 3V3  | —        | —        | Power                |
//! | GND   | GND  | —        | —        | Ground               |
//! | DIN   | D7   | GPIO 17  | GPIO 44  | SPI data (MOSI)      |
//! | CLK   | D6   | GPIO 16  | GPIO 43  | SPI clock            |
//! | CS    | D10  | GPIO 18  | GPIO 9   | Chip select          |
//! | DC    | D9   | GPIO 20  | GPIO 8   | Command/data select  |
//! | RST   | D8   | GPIO 19  | GPIO 7   | Reset                |
//! | BL    | D5   | GPIO 23  | GPIO 6   | Backlight            |

// Standard library
use std::ptr;

// External crates
use esp_idf_hal::delay::{FreeRtos, BLOCK};
use esp_idf_hal::gpio::{AnyIOPin, AnyOutputPin, Output, OutputPin, PinDriver};
use esp_idf_hal::peripherals::Peripherals;
use esp_idf_hal::spi::config::{Config, DriverConfig, MODE_0};
use esp_idf_hal::spi::{Dma, SpiDeviceDriver, SpiDriver};
use esp_idf_hal::sys::{
    esp, esp_rom_delay_us, spi_bus_get_max_transaction_len, spi_device_get_trans_result,
    spi_device_queue_trans, spi_host_device_t_SPI2_HOST, spi_transaction_t,
    spi_transaction_t__bindgen_ty_1, EspError,
};
use esp_idf_hal::units::Hertz;
use pill_rendering::{DisplayFrame, DisplayOutput, PixelByteOrder};

// =============================================================================
// Settings: what another display, bus or chip may need changed
// =============================================================================

/// The order the display reads each pixel's two bytes in. The renderer stores its
/// pixels in this order, so a frame needs no copy.
///
/// `HighByteFirst` is the ST7789's own order and works with every module.
/// `LowByteFirst` needs the RAMCTRL switch in `start`; the datasheet describes
/// that mode for parallel interfaces, so check a module's colours before relying
/// on it over SPI.
pub const DISPLAY_BYTE_ORDER: PixelByteOrder = PixelByteOrder::HighByteFirst;

/// How a frame is sent to the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentMode {
    /// Every transfer is waited for, so the frame is on the glass before the
    /// loop goes on. Works on any chip and bus.
    Blocking,
    /// The frame is queued for the SPI DMA and the loop goes on at once; it waits
    /// only when the renderer is about to draw again. Needs DMA on the bus and a
    /// frame in memory the DMA can read - not PSRAM. The first refused transfer
    /// is logged once, and every later frame goes [`PresentMode::Blocking`].
    Queued,
}

/// How this display sends its frames.
///
/// The S3 XIAO sends blocking: its renderer allocates frames in PSRAM, which the
/// SPI DMA cannot read - it transfers zeros and the display stays dark.
#[cfg(not(esp32_s3_xiao))]
pub const PRESENT_MODE: PresentMode = PresentMode::Queued;
#[cfg(esp32_s3_xiao)]
pub const PRESENT_MODE: PresentMode = PresentMode::Blocking;

/// 64 MHz on the DevKitC-1, whose bus pins are SPI2's own.
#[cfg(esp32_c6_devkit)]
const SPI_CLOCK_HERTZ: u32 = 64_000_000;

/// 20 MHz on the XIAO ESP32C6, whose bus pins go through the GPIO matrix. 40 MHz
/// there corrupted the start-up sequence and left the display backlit and blank.
///
/// A frame is 134,400 bytes, about 54 ms on the wire here; that transfer sets
/// the frame rate, drawing costs 6 ms. Raise it in steps and watch for a blank
/// or speckled picture.
#[cfg(esp32_c6_xiao)]
const SPI_CLOCK_HERTZ: u32 = 20_000_000;

/// 10 MHz on the XIAO ESP32S3, whose clock pin is D6/GPIO 43 and so also goes
/// through the GPIO matrix. Raise it in steps; too fast a clock corrupts the
/// start-up sequence and leaves the display backlit and empty.
#[cfg(esp32_s3_xiao)]
const SPI_CLOCK_HERTZ: u32 = 10_000_000;

/// The longest single transfer, in bytes, and the DMA size of the bus. The chip
/// may allow less: at start-up the bus's own limit is read and the smaller of the
/// two used (32 KB on the ESP32-C6).
const TRANSFER_BYTES: usize = 32 * 1024;

/// The most transfers kept queued at once. A frame needs five at 32 KB; past
/// this many, queueing waits for the oldest to finish.
const QUEUED_TRANSFER_LIMIT: usize = 8;

/// How long the data/command line settles after each switch, in microseconds.
///
/// Without it a parameter byte can be sampled as a command: on the S3 a window
/// command then never took effect and its pixels landed in the previous window.
const COMMAND_SETTLE_MICROS: u32 = 20;

/// Size of the staging buffer every write passes through, in bytes.
const STAGING_BYTES: usize = 4096;

// =============================================================================
// The display's geometry and commands
// =============================================================================

/// The display's width in pixels.
pub const DISPLAY_WIDTH: u32 = 240;

/// The display's height in pixels.
pub const DISPLAY_HEIGHT: u32 = 280;

/// The first controller column on the glass; this display shows all 240.
const COLUMN_OFFSET: u16 = 0;

/// The first controller row on the glass, out of the controller's 320.
const ROW_OFFSET: u16 = 20;

/// Frames between two failure reports, so a dead display does not flood the log.
const FAILURE_REPORT_FRAMES: u32 = 300;

// The ST7789 commands this driver sends, by their datasheet names.

/// SWRESET: resets every register to its default.
const SOFTWARE_RESET: u8 = 0x01;
/// SLPOUT: leaves sleep mode.
const SLEEP_OUT: u8 = 0x11;
/// NORON: normal display mode, the whole display active.
const NORMAL_MODE_ON: u8 = 0x13;
/// INVON: inverts every pixel, which IPS glass needs for true colours.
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
/// RAMCTRL: how the controller takes data in, including a pixel's byte order.
const RAM_CONTROL: u8 = 0xB0;

/// MADCTL value: portrait, top to bottom, RGB order. `0x08` is BGR instead.
const PORTRAIT_RGB: u8 = 0x00;
/// COLMOD value: 16-bit RGB565 pixels.
const RGB565: u8 = 0x55;
/// RAMCTRL values: the reset defaults (`0x00`, `0xF0`) with ENDIAN set, so the
/// display reads each pixel's low byte first.
const RAM_CONTROL_LOW_BYTE_FIRST: [u8; 2] = [0x00, 0xF8];

// =============================================================================
// The heap
// =============================================================================

/// The heap's free bytes and longest free block, as `(free, largest block)`.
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

// =============================================================================
// TransferQueue
// =============================================================================

/// The SPI transfers of the frame being sent, oldest first, as a ring over one
/// boxed array: ESP-IDF reads a descriptor until its transfer is collected.
struct TransferQueue {
    /// One descriptor per transfer that can be in flight.
    descriptors: Box<[spi_transaction_t; QUEUED_TRANSFER_LIMIT]>,
    /// The slot the next transfer is queued from.
    next_slot: usize,
    /// Transfers queued and not yet collected.
    in_flight: usize,
}

// SAFETY: the descriptors hold raw pointers into the frame being sent, which is
// why the queue is not `Send` on its own. Only the frame loop's thread touches
// it, and those pointers are read only while the caller of `begin_present` keeps
// the frame alive.
unsafe impl Send for TransferQueue {}

impl TransferQueue {
    /// A queue with nothing in flight.
    fn new() -> Self {
        Self {
            descriptors: Box::new([spi_transaction_t::default(); QUEUED_TRANSFER_LIMIT]),
            next_slot: 0,
            in_flight: 0,
        }
    }
}

// =============================================================================
// St7789Display
// =============================================================================

/// A 240x280 ST7789 on SPI2, with its command/data, reset and backlight pins.
pub struct St7789Display {
    /// The display on the SPI bus; the driver toggles chip select per
    /// transfer.
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    /// Low while a command byte is sent, high while data is.
    data_command: PinDriver<'static, AnyOutputPin, Output>,
    /// Held high once the display is reset; kept so it stays driven.
    _reset: PinDriver<'static, AnyOutputPin, Output>,
    /// Held high to keep the backlight on; kept so it stays driven.
    _backlight: PinDriver<'static, AnyOutputPin, Output>,
    /// The longest single transfer, in bytes: [`TRANSFER_BYTES`] or the bus's.
    transfer_bytes: usize,
    /// The transfers of the frame being sent.
    queue: TransferQueue,
    /// Cleared for good at the first refused queued transfer.
    queues_frames: bool,
    /// The buffer every write is copied through, allocated on first use. Stored
    /// as words so it stays four-byte aligned for the SPI driver.
    staging: Vec<u32>,
    /// Frames whose write failed since the last report.
    failed_frames: u32,
    /// Frames presented since the last failure report.
    frames_since_report: u32,
}

impl St7789Display {
    /// Takes the peripherals, starts the SPI bus and the display, and turns the
    /// backlight on.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error when the peripherals were taken, or a pin or the
    /// bus cannot be configured. An absent display does not fail: SPI writes are
    /// not acknowledged.
    pub fn take() -> Result<Self, EspError> {
        // Step 1: the bus and this embedded device's pins; `build.rs` picked one wiring.
        let peripherals = Peripherals::take()?;
        let pins = peripherals.pins;
        #[cfg(esp32_c6_devkit)]
        let (clock, data, chip_select, data_command_pin, reset_pin, backlight_pin) = (
            pins.gpio6.downgrade_output(),
            pins.gpio7.downgrade_output(),
            pins.gpio10.downgrade_output(),
            pins.gpio9.downgrade_output(),
            pins.gpio8.downgrade_output(),
            pins.gpio5.downgrade_output(),
        );
        #[cfg(esp32_c6_xiao)]
        let (clock, data, chip_select, data_command_pin, reset_pin, backlight_pin) = (
            pins.gpio16.downgrade_output(),
            pins.gpio17.downgrade_output(),
            pins.gpio18.downgrade_output(),
            pins.gpio20.downgrade_output(),
            pins.gpio19.downgrade_output(),
            pins.gpio23.downgrade_output(),
        );
        #[cfg(esp32_s3_xiao)]
        let (clock, data, chip_select, data_command_pin, reset_pin, backlight_pin) = (
            pins.gpio43.downgrade_output(),
            pins.gpio44.downgrade_output(),
            pins.gpio9.downgrade_output(),
            pins.gpio8.downgrade_output(),
            pins.gpio7.downgrade_output(),
            pins.gpio6.downgrade_output(),
        );
        let spi = SpiDeviceDriver::new_single(
            peripherals.spi2,
            clock,
            data,
            None::<AnyIOPin>,
            Some(chip_select),
            &DriverConfig::new().dma(Dma::Auto(TRANSFER_BYTES)),
            &Config::new()
                .baudrate(Hertz(SPI_CLOCK_HERTZ))
                .data_mode(MODE_0)
                .write_only(true)
                .queue_size(QUEUED_TRANSFER_LIMIT),
        )?;
        let data_command = PinDriver::output(data_command_pin)?;
        let mut reset = PinDriver::output(reset_pin)?;
        let backlight = PinDriver::output(backlight_pin)?;

        // Step 2: the longest transfer this bus takes, in whole words.
        let mut bus_limit_bytes = 0usize;
        // SAFETY: SPI2 was set up just above, and ESP-IDF writes the limit
        // into the local it is handed.
        esp!(unsafe {
            spi_bus_get_max_transaction_len(spi_host_device_t_SPI2_HOST, &mut bus_limit_bytes)
        })?;
        let transfer_bytes = TRANSFER_BYTES.min(bus_limit_bytes) / 4 * 4;
        let transfer_bytes = transfer_bytes.max(4);

        // Step 3: a hardware reset, then the time the controller needs.
        reset.set_high()?;
        FreeRtos::delay_ms(5);
        reset.set_low()?;
        FreeRtos::delay_ms(10);
        reset.set_high()?;
        FreeRtos::delay_ms(120);

        // Step 4: the start-up sequence, then the backlight.
        let mut display = Self {
            spi,
            data_command,
            _reset: reset,
            _backlight: backlight,
            transfer_bytes,
            queue: TransferQueue::new(),
            queues_frames: true,
            staging: Vec::new(),
            failed_frames: 0,
            frames_since_report: 0,
        };
        display.start()?;
        display._backlight.set_high()?;
        Ok(display)
    }

    /// The longest single SPI transfer a frame is sent in, in bytes.
    pub fn transfer_bytes(&self) -> usize {
        self.transfer_bytes
    }

    /// Blinks the backlight `count` times and leaves it on - the one output whose
    /// effect is visible without the display cooperating, so it shows whether this
    /// driver's pin writes reach the embedded device.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first failed pin change.
    pub fn blink_backlight(&mut self, count: u32) -> Result<(), EspError> {
        for _ in 0..count {
            self._backlight.set_low()?;
            FreeRtos::delay_ms(250);
            self._backlight.set_high()?;
            FreeRtos::delay_ms(250);
        }
        Ok(())
    }

    /// Fills the display with one RGB565 colour, without the renderer: the bluntest
    /// wiring check. The colour means the lines work, garbage means the bytes
    /// arrive but are framed wrongly, nothing means they do not arrive.
    /// `0xF800` is red, `0x07E0` green, `0x001F` blue.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first failed write.
    pub fn fill(&mut self, colour: u16) -> Result<(), EspError> {
        let mut row = [0u8; DISPLAY_WIDTH as usize * 2];
        for pixel in row.chunks_exact_mut(2) {
            pixel.copy_from_slice(&colour.to_be_bytes());
        }
        self.start_memory_write(0, DISPLAY_HEIGHT)?;
        for _ in 0..DISPLAY_HEIGHT {
            self.spi.write(&row)?;
        }
        Ok(())
    }

    /// Sends the start-up sequence: out of sleep, 16-bit pixels in the configured
    /// byte order, portrait, inverted for IPS glass, display on.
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
        // The controller reads the high byte first after a reset; only the
        // other order needs saying.
        if DISPLAY_BYTE_ORDER == PixelByteOrder::LowByteFirst {
            self.command(RAM_CONTROL, &RAM_CONTROL_LOW_BYTE_FIRST)?;
        }
        self.command(INVERSION_ON, &[])?;
        self.command(NORMAL_MODE_ON, &[])?;
        FreeRtos::delay_ms(10);
        self.command(DISPLAY_ON, &[])?;
        FreeRtos::delay_ms(20);
        Ok(())
    }

    /// Sends one command byte, then its parameters as data, letting the
    /// data/command line settle at each switch.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the failed write or pin change.
    fn command(&mut self, command: u8, parameters: &[u8]) -> Result<(), EspError> {
        self.data_command.set_low()?;
        self.spi.write(&[command])?;
        self.settle_command_line()?;
        if !parameters.is_empty() {
            self.data_command.set_high()?;
            self.spi.write(parameters)?;
            self.settle_command_line()?;
        }
        Ok(())
    }

    /// Waits the time the data/command line needs to settle.
    ///
    /// # Errors
    ///
    /// Never fails today; the signature leaves room for a waiting call that can.
    fn settle_command_line(&mut self) -> Result<(), EspError> {
        // SAFETY: the ROM's busy-wait reads no memory and may be called
        // from any context.
        unsafe { esp_rom_delay_us(COMMAND_SETTLE_MICROS) };
        Ok(())
    }

    /// Opens the window at `first_row` for `rows` rows and starts a memory write,
    /// so the bytes that follow are pixels. A whole frame passes zero and every
    /// row; a band is one slice of a frame.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first write that failed.
    fn start_memory_write(&mut self, first_row: u32, rows: u32) -> Result<(), EspError> {
        // The window, inclusive at both ends, in controller coordinates.
        let column_end = COLUMN_OFFSET + DISPLAY_WIDTH as u16 - 1;
        let row_start = ROW_OFFSET + first_row as u16;
        let row_end = row_start + rows as u16 - 1;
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
        self.command(MEMORY_WRITE, &[])?;
        self.data_command.set_high()
    }

    /// Sends a frame already in the display's byte order, copying it through the
    /// staging buffer and waiting for each write.
    ///
    /// The copy is what makes it safe: the SPI DMA cannot read a frame allocated
    /// in PSRAM - it sends zeros and the display stays dark - while the staging
    /// buffer stays in internal RAM.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first write that failed; the rest of
    /// the frame is not sent.
    fn send_frame_blocking(&mut self, frame: DisplayFrame<'_>) -> Result<(), EspError> {
        self.start_memory_write(frame.first_row, frame.height)?;
        if self.staging.is_empty() {
            self.staging = vec![0; STAGING_BYTES / 4];
        }
        let staging_bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut self.staging);
        let frame_bytes: &[u8] = bytemuck::cast_slice(frame.pixels);
        for run in frame_bytes.chunks(STAGING_BYTES) {
            staging_bytes[..run.len()].copy_from_slice(run);
            self.spi.write(&staging_bytes[..run.len()])?;
        }
        Ok(())
    }

    /// Queues a frame already in the display's byte order for DMA, straight from
    /// its memory, and returns without waiting.
    ///
    /// If the driver refuses a transfer, the queued ones are waited for, the rest
    /// of this frame goes blocking, and so does every later frame.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the command or blocking write that
    /// failed.
    ///
    /// # Safety
    ///
    /// `pixels` stays allocated and unchanged until
    /// [`Self::collect_transfers`] has returned.
    unsafe fn queue_frame(&mut self, frame: DisplayFrame<'_>) -> Result<(), EspError> {
        self.start_memory_write(frame.first_row, frame.height)?;
        let bytes: &[u8] = bytemuck::cast_slice(frame.pixels);
        let mut transfers = bytes.chunks(self.transfer_bytes);
        while let Some(transfer) = transfers.next() {
            // SAFETY: `transfer` is part of `pixels`, which the caller keeps
            // alive and unchanged until the transfers are collected.
            let Err(error) = (unsafe { self.queue_transfer(transfer) }) else {
                continue;
            };
            self.collect_transfers()?;
            self.queues_frames = false;
            pill_engine::tracing::warn!(
                "[cube_esp32] queued display transfer refused ({error}); sending frames blocking"
            );
            self.spi.write(transfer)?;
            for remaining in transfers.by_ref() {
                self.spi.write(remaining)?;
            }
            return Ok(());
        }
        Ok(())
    }

    /// Sends a frame in another byte order, swapping each pixel into the staging
    /// buffer and waiting for each write.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first write that failed; the rest of
    /// the frame is not sent.
    fn send_frame_swapped(&mut self, frame: DisplayFrame<'_>) -> Result<(), EspError> {
        self.start_memory_write(frame.first_row, frame.height)?;
        if self.staging.is_empty() {
            self.staging = vec![0; STAGING_BYTES / 4];
        }
        let staging_bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut self.staging);
        for pixel_run in frame.pixels.chunks(STAGING_BYTES / 2) {
            for (pixel, destination) in pixel_run.iter().zip(staging_bytes.chunks_exact_mut(2)) {
                let rgb565 = frame.byte_order.from_stored(*pixel);
                destination.copy_from_slice(&DISPLAY_BYTE_ORDER.to_stored(rgb565).to_ne_bytes());
            }
            self.spi.write(&staging_bytes[..pixel_run.len() * 2])?;
        }
        Ok(())
    }

    /// Queues one transfer, waiting for the oldest first when all slots are busy.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error when the SPI driver refuses the transfer.
    ///
    /// # Safety
    ///
    /// `bytes` stays allocated and unchanged until
    /// [`Self::collect_transfers`] has collected this transfer.
    unsafe fn queue_transfer(&mut self, bytes: &[u8]) -> Result<(), EspError> {
        if self.queue.in_flight == QUEUED_TRANSFER_LIMIT {
            self.collect_oldest_transfer()?;
        }
        let slot = self.queue.next_slot;
        let descriptor = &mut self.queue.descriptors[slot];
        *descriptor = spi_transaction_t {
            length: bytes.len() * 8,
            __bindgen_anon_1: spi_transaction_t__bindgen_ty_1 {
                tx_buffer: bytes.as_ptr().cast(),
            },
            ..Default::default()
        };
        // SAFETY: the device is this driver's own. The descriptor sits in
        // the boxed array, which does not move while the transfer is queued,
        // and it points at `bytes`, which the caller keeps alive until the
        // transfer is collected.
        esp!(unsafe { spi_device_queue_trans(self.spi.device(), descriptor, BLOCK) })?;
        self.queue.next_slot = (slot + 1) % QUEUED_TRANSFER_LIMIT;
        self.queue.in_flight += 1;
        Ok(())
    }

    /// Waits for the oldest queued transfer.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error when the SPI driver cannot report it.
    fn collect_oldest_transfer(&mut self) -> Result<(), EspError> {
        let mut finished: *mut spi_transaction_t = ptr::null_mut();
        // SAFETY: the device is this driver's own and has a transfer
        // queued; ESP-IDF writes the finished descriptor's address into the
        // local it is handed.
        esp!(unsafe { spi_device_get_trans_result(self.spi.device(), &mut finished, BLOCK) })?;
        self.queue.in_flight -= 1;
        Ok(())
    }

    /// Waits for every queued transfer, so the frame is on the glass and its
    /// pixels may change.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error when the SPI driver cannot report one.
    fn collect_transfers(&mut self) -> Result<(), EspError> {
        while self.queue.in_flight > 0 {
            self.collect_oldest_transfer()?;
        }
        Ok(())
    }

    /// Counts a frame, reporting failures once and then every few seconds.
    fn record_frame(&mut self, result: Result<(), EspError>) {
        if let Err(error) = result {
            if self.failed_frames == 0 {
                pill_engine::tracing::error!("[cube_esp32] display write failed: {error}");
            }
            self.failed_frames += 1;
        }
        self.frames_since_report += 1;
        if self.frames_since_report >= FAILURE_REPORT_FRAMES {
            if self.failed_frames > 0 {
                pill_engine::tracing::error!(
                    "[cube_esp32] display writes failed | frames={} of={}",
                    self.failed_frames,
                    self.frames_since_report
                );
            }
            self.failed_frames = 0;
            self.frames_since_report = 0;
        }
    }
}

impl DisplayOutput for St7789Display {
    fn size(&self) -> (u32, u32) {
        (DISPLAY_WIDTH, DISPLAY_HEIGHT)
    }

    fn byte_order(&self) -> PixelByteOrder {
        DISPLAY_BYTE_ORDER
    }

    fn present(&mut self, frame: DisplayFrame<'_>) {
        // SAFETY: `frame` is borrowed for this whole call, and its transfers
        // are collected before the call returns.
        unsafe { self.begin_present(frame) };
        self.finish_present();
    }

    unsafe fn begin_present(&mut self, frame: DisplayFrame<'_>) {
        // Step 1: a frame of another width, or rows off the glass, is refused.
        if frame.width != DISPLAY_WIDTH
            || frame.height == 0
            || frame.first_row + frame.height > DISPLAY_HEIGHT
        {
            pill_engine::tracing::error!(
                "[cube_esp32] display frame refused | width={} height={} first_row={}",
                frame.width,
                frame.height,
                frame.first_row
            );
            return;
        }
        // Step 2: one frame at a time - the previous transfers go first.
        let mut result = self.collect_transfers();
        // Step 3: send this one the fastest way it allows.
        if result.is_ok() {
            result = if frame.byte_order != DISPLAY_BYTE_ORDER {
                self.send_frame_swapped(frame)
            } else if PRESENT_MODE == PresentMode::Queued && self.queues_frames {
                // SAFETY: the caller keeps `frame.pixels` alive and
                // unchanged until `finish_present` - which collects these
                // transfers - returns; the next `begin_present` collects
                // them first as well.
                unsafe { self.queue_frame(frame) }
            } else {
                self.send_frame_blocking(frame)
            };
        }
        self.record_frame(result);
    }

    fn strip_rows(&self) -> Option<u32> {
        // One band per queue entry: as many rows as one transfer holds.
        let rows = (self.transfer_bytes / (DISPLAY_WIDTH as usize * 2)).clamp(1, 64);
        Some(rows as u32)
    }

    fn finish_present(&mut self) {
        if let Err(error) = self.collect_transfers() {
            pill_engine::tracing::error!("[cube_esp32] display transfer did not finish: {error}");
        }
    }
}

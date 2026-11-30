//! The ST7789 display driver: the settings another panel or chip may need
//! changed, the SPI bus, the control pins, the display's start-up sequence and
//! the frame write ([`St7789Display`]).
//!
//! # Responsibilities
//!
//! - Start SPI2, the control pins and the display on the board this image was
//!   built for ([`St7789Display::take`]).
//! - Register as the project's panel output, so the frontend hands this file
//!   every frame the renderer draws, and put those pixels on the glass.
//! - Report the heap the renderer's buffers have to come out of ([`free_heap`]).
//!
//! # Design
//!
//! A frame goes out one of three ways, picked per frame from the settings and
//! from what the frame is:
//!
//! - **Queued** (the default): the frame's memory is queued for the SPI
//!   peripheral's DMA in a few large transfers and `begin_present` returns at
//!   once. The engine runs its next frame while the panel receives this one.
//! - **Blocking**: the same transfers straight from the frame's memory, each
//!   waited for. For a chip or bus without DMA, or memory DMA cannot read.
//! - **Swapped**: a frame stored in another byte order than the panel reads is
//!   copied a pixel at a time into a small staging buffer, bytes swapped, and
//!   sent from there. Only a renderer that ignored the byte order this panel
//!   asked for produces such a frame.
//!
//! How they reach the glass is set by the constants at the top of this file:
//! the byte order the panel reads, which the renderer stores its pixels in so a
//! frame needs no copy, and whether a frame is queued for DMA while the next
//! one is prepared or sent before the frame loop goes on. Another panel or
//! another chip changes those, not the renderer.
//!
//! This file only exists in the device build (`target_os = "espidf"`). Built
//! for the desktop, the project draws no frame and registers no output.
//!
//! # Wiring
//!
//! Three boards, kept side by side in [`St7789Display::take`] and chosen at
//! compile time by `build.rs` from `PILL_EMBEDDED_BOARD` - the same folder name
//! that picks the board's SDK settings and partition layout. A further board is a
//! folder under `modules/frontends/pill_embedded/res/` plus its pins there.
//!
//! **ESP32-C6-DevKitC-1-N8**, the default, wired by GPIO number:
//!
//! | Panel | ESP32-C6 | Role                                   |
//! | ----- | -------- | -------------------------------------- |
//! | VCC   | 3V3      | Power                                  |
//! | GND   | GND      | Ground                                 |
//! | DIN   | GPIO 7   | SPI data (MOSI)                        |
//! | CLK   | GPIO 6   | SPI clock (the chip's own SPI2 pin)    |
//! | CS    | GPIO 10  | Chip select, low while a write runs    |
//! | DC    | GPIO 9   | Low for a command byte, high for data  |
//! | RST   | GPIO 8   | Reset, low to reset                    |
//! | BL    | GPIO 5   | Backlight, driven high                 |
//!
//! **Seeed Studio XIAO ESP32C6**, wired by its `D` labels: D6, D7, D8 and D9 are
//! GPIO 16, 17, 19 and 20, so two of the bus pins sit on UART0's pads. The image
//! built for this board therefore keeps its console on the chip's USB-Serial-JTAG
//! and leaves those pads to the panel.
//!
//! | Panel | XIAO | ESP32-C6 | Role                                  |
//! | ----- | ---- | -------- | ------------------------------------- |
//! | VCC   | 3V3  | —        | Power                                 |
//! | GND   | GND  | —        | Ground                                |
//! | DIN   | D7   | GPIO 17  | SPI data (MOSI)                       |
//! | CLK   | D6   | GPIO 16  | SPI clock                             |
//! | CS    | D10  | GPIO 18  | Chip select                           |
//! | DC    | D9   | GPIO 20  | Low for a command byte, high for data |
//! | RST   | D8   | GPIO 19  | Reset                                 |
//! | BL    | D5   | GPIO 23  | Backlight, driven high                |
//!
//! **Seeed Studio XIAO ESP32S3**, the same six `D` pads - but on the S3's own
//! pin map, where D6 and D7 are GPIO 43 and 44 and D8, D9 and D10 are GPIO 7, 8
//! and 9. D6 and D7 are UART0's pads here too, so this board's image also keeps
//! its console on USB-Serial-JTAG, and the clock runs through the GPIO matrix.
//!
//! | Panel | XIAO | ESP32-S3 | Role                                  |
//! | ----- | ---- | -------- | ------------------------------------- |
//! | VCC   | 3V3  | —        | Power                                 |
//! | GND   | GND  | —        | Ground                                |
//! | DIN   | D7   | GPIO 44  | SPI data (MOSI)                       |
//! | CLK   | D6   | GPIO 43  | SPI clock                             |
//! | CS    | D10  | GPIO 9   | Chip select                           |
//! | DC    | D9   | GPIO 8   | Low for a command byte, high for data |
//! | RST   | D8   | GPIO 7   | Reset                                 |
//! | BL    | D5   | GPIO 6   | Backlight, driven high                |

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
use pill_rendering::{PanelFrame, PanelOutput, PixelByteOrder};

// =============================================================================
// Settings: what another panel, bus or chip may need changed
// =============================================================================

/// The order the panel reads the two bytes of each pixel in.
///
/// The renderer is told this order and stores its pixels in it, so a frame
/// goes from the renderer's memory to the panel with no copy.
/// `HighByteFirst` is the ST7789's own order after a reset and works with
/// every ST7789 module. `LowByteFirst` switches the panel, through its
/// RAMCTRL register, to read the low byte first, which leaves the
/// renderer's pixels in the processor's own order; the ST7789 datasheet
/// describes that mode for its parallel interfaces, so check a module's
/// colours before relying on it over SPI. A panel of another kind sets
/// whichever order its controller reads.
pub const DISPLAY_BYTE_ORDER: PixelByteOrder = PixelByteOrder::HighByteFirst;

/// How a frame is sent to the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentMode {
    /// Every transfer is waited for, so a frame is on the panel before the
    /// frame loop goes on. Works on any chip and bus.
    Blocking,
    /// The frame is queued for the SPI peripheral's DMA and the frame loop
    /// goes on at once: the engine runs its next frame while the panel
    /// receives this one, and the loop waits for the transfer only when the
    /// renderer is about to draw again. Needs DMA on the bus and the frame in
    /// memory DMA can read, which on the ESP32-C6 is all of its RAM. The
    /// first time the SPI driver refuses a queued transfer, the panel says
    /// so once and sends every later frame [`PresentMode::Blocking`].
    Queued,
}

/// How this panel sends its frames.
///
/// Queued is the default: the frame is handed to the SPI DMA and the engine
/// draws the next one while the panel receives it. The S3 board sends every
/// frame blocking, because its renderer allocates the frames in PSRAM and the
/// SPI peripheral's DMA cannot read PSRAM - it transfers zeros and the panel
/// stays dark while the frame time looks right.
#[cfg(not(board_xiao_s3))]
pub const PRESENT_MODE: PresentMode = PresentMode::Queued;
#[cfg(board_xiao_s3)]
pub const PRESENT_MODE: PresentMode = PresentMode::Blocking;

/// The SPI clock: the chip's 64 MHz on the DevKitC-1, whose bus pins are the
/// SPI2 ones it routes directly.
#[cfg(board_devkit_c6)]
const SPI_CLOCK_HERTZ: u32 = 64_000_000;

/// The SPI clock on the XIAO ESP32C6: 20 MHz, because its bus pins are
/// matrix-routed and 40 MHz on them left the panel backlit and blank - the
/// start-up sequence arrived corrupted, so the controller never left its
/// power-on state. 20 MHz draws.
///
/// A full 240x280 frame is 134,400 bytes, about 54 ms on the wire at this
/// clock, and that transfer is what sets the board's frame rate - drawing the
/// frame costs 6 ms. Raise this in steps and watch for a blank or speckled
/// picture; the transfer wait in the frame breakdown says what it buys.
#[cfg(board_xiao_c6)]
const SPI_CLOCK_HERTZ: u32 = 20_000_000;

/// The SPI clock on the XIAO ESP32S3: 10 MHz to start with, because its panel
/// clock is D6, which is GPIO 43 - UART0's pad, so the bus goes through the
/// GPIO matrix rather than the chip's own SPI pins, exactly as on the C6 XIAO.
/// Raise it in steps there too: a clock the controller cannot follow corrupts
/// the start-up sequence and leaves the panel backlit with nothing on it.
#[cfg(board_xiao_s3)]
const SPI_CLOCK_HERTZ: u32 = 10_000_000;

/// The longest single SPI transfer the driver asks for, in bytes, and the
/// DMA size the bus is set up with.
///
/// The chip may allow less. At start-up the driver asks ESP-IDF for the
/// bus's own limit - 32 KB on the ESP32-C6, whose SPI length register holds
/// 18 bits - and uses the smaller of the two, so a frame goes out as a few
/// transfers of that size.
const TRANSFER_BYTES: usize = 32 * 1024;

/// The most transfers the driver keeps queued at once.
///
/// A 240x280 frame in 32 KB transfers needs five. On a chip whose transfers
/// are shorter a frame needs more: past this many, queueing the next one
/// waits for the oldest to finish, so the frame still goes out whole, but
/// less of it overlaps the next frame.
const QUEUED_TRANSFER_LIMIT: usize = 8;

/// How long the data/command line is given to settle around a command byte,
/// in microseconds.
///
/// The line is switched while the clock is idle, and the controller samples it
/// on the next clock edge. Without the wait, a parameter byte can be read as a
/// command: the ESP32-S3 showed this as a window command that never took
/// effect, with pixels landing in the previous window.
const COMMAND_SETTLE_MICROS: u32 = 20;

/// Bytes per write when a frame's byte order is not the panel's and every
/// pixel is swapped through the staging buffer.
const STAGING_BYTES: usize = 4096;

// =============================================================================
// The display's geometry and commands
// =============================================================================

/// The panel's width in pixels.
pub const DISPLAY_WIDTH: u32 = 240;

/// The panel's height in pixels.
pub const DISPLAY_HEIGHT: u32 = 280;

/// The first controller column the glass shows. The ST7789's memory is
/// 240x320; this panel shows all 240 columns.
const COLUMN_OFFSET: u16 = 0;

/// The first controller row the glass shows: a 240x280 panel shows rows 20
/// to 299 of the controller's 320.
const ROW_OFFSET: u16 = 20;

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
/// RAMCTRL: how the controller takes data into its memory, including the
/// byte order of a pixel.
const RAM_CONTROL: u8 = 0xB0;

/// MADCTL value: portrait, top to bottom, left to right, RGB order. A panel
/// that shows red and blue swapped needs `0x08` (BGR) instead.
const PORTRAIT_RGB: u8 = 0x00;
/// COLMOD value: 16-bit RGB565 pixels.
const RGB565: u8 = 0x55;
/// RAMCTRL values: the reset defaults - memory written from the MCU
/// interface (`0x00`), then `0xF0` - with the ENDIAN bit (bit 3 of the
/// second byte) set, so the panel reads the low byte of each pixel first.
const RAM_CONTROL_LOW_BYTE_FIRST: [u8; 2] = [0x00, 0xF8];

// =============================================================================
// The heap
// =============================================================================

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

// =============================================================================
// TransferQueue
// =============================================================================

/// The SPI transfers of the frame being sent, oldest first.
///
/// ESP-IDF reads a queued transfer's descriptor until the transfer is
/// collected, so the descriptors live in one boxed array that does not move
/// when the panel does, used as a ring.
struct TransferQueue {
    /// One descriptor per transfer that can be in flight.
    descriptors: Box<[spi_transaction_t; QUEUED_TRANSFER_LIMIT]>,
    /// The slot the next transfer is queued from.
    next_slot: usize,
    /// Transfers queued and not yet collected.
    in_flight: usize,
}

// SAFETY: a descriptor holds a raw pointer into the frame being sent, which
// is the only reason the queue is not `Send` by itself. The queue is touched
// only from the frame loop's thread, through the panel output behind the
// slot's lock, and the SPI driver reads those pointers only while the
// caller of `begin_present` keeps the frame they point into alive.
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

/// A 240x280 ST7789 on SPI2, with its data/command, reset and backlight
/// pins.
pub struct St7789Display {
    /// The panel on the SPI bus; the driver toggles chip select per
    /// transfer.
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    /// Low while a command byte is sent, high while data is.
    data_command: PinDriver<'static, AnyOutputPin, Output>,
    /// Held high once the panel is reset; kept so it stays driven.
    _reset: PinDriver<'static, AnyOutputPin, Output>,
    /// Held high to keep the backlight on; kept so it stays driven.
    _backlight: PinDriver<'static, AnyOutputPin, Output>,
    /// The longest single transfer, in bytes: [`TRANSFER_BYTES`] or the
    /// bus's own limit, whichever is smaller.
    transfer_bytes: usize,
    /// The transfers of the frame being sent.
    queue: TransferQueue,
    /// Whether frames are still queued: cleared for good the first time the
    /// SPI driver refuses a queued transfer.
    queues_frames: bool,
    /// The staging buffer the swapped path sends from, allocated the first
    /// time a frame needs it. Stored as words, so it is four-byte aligned
    /// and the SPI driver can send it by DMA without copying it first.
    staging: Vec<u32>,
    /// Frames whose write failed since the last report.
    failed_frames: u32,
    /// Frames presented since the last failure report.
    frames_since_report: u32,
}

impl St7789Display {
    /// Takes the chip's peripherals, starts the SPI bus and the panel, and
    /// turns the backlight on.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error when the peripherals were already taken, or
    /// when the SPI bus or a pin cannot be configured. A panel that is not
    /// connected does not fail here: SPI writes are not acknowledged.
    pub fn take() -> Result<Self, EspError> {
        // Step 1: the bus and the pins of the board this image was built
        // for. Every wiring this project carries is here, so no board's build
        // edits this file; `build.rs` picks one from `PILL_EMBEDDED_BOARD`. The
        // device's queue holds as many transfers as the driver keeps in flight.
        let peripherals = Peripherals::take()?;
        let pins = peripherals.pins;
        #[cfg(board_devkit_c6)]
        let (clock, data, chip_select, data_command_pin, reset_pin, backlight_pin) = (
            pins.gpio6.downgrade_output(),
            pins.gpio7.downgrade_output(),
            pins.gpio10.downgrade_output(),
            pins.gpio9.downgrade_output(),
            pins.gpio8.downgrade_output(),
            pins.gpio5.downgrade_output(),
        );
        #[cfg(board_xiao_c6)]
        let (clock, data, chip_select, data_command_pin, reset_pin, backlight_pin) = (
            pins.gpio16.downgrade_output(),
            pins.gpio17.downgrade_output(),
            pins.gpio18.downgrade_output(),
            pins.gpio20.downgrade_output(),
            pins.gpio19.downgrade_output(),
            pins.gpio23.downgrade_output(),
        );
        #[cfg(board_xiao_s3)]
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

        // Step 2: the longest transfer this chip's bus takes, as a whole
        // number of words.
        let mut bus_limit_bytes = 0usize;
        // SAFETY: SPI2 was set up just above, and ESP-IDF writes the limit
        // into the local it is handed.
        esp!(unsafe {
            spi_bus_get_max_transaction_len(spi_host_device_t_SPI2_HOST, &mut bus_limit_bytes)
        })?;
        let transfer_bytes = TRANSFER_BYTES.min(bus_limit_bytes) / 4 * 4;
        let transfer_bytes = transfer_bytes.max(4);

        // Step 3: a hardware reset: high, a pulse low, then the time the
        // controller needs before it takes a command.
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

    /// Switches the backlight off and on `count` times, a quarter second each
    /// way, and leaves it on.
    ///
    /// The one pin whose effect is visible without the panel cooperating, so it
    /// says whether this driver's pin writes reach the board at all.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first pin change that failed.
    pub fn blink_backlight(&mut self, count: u32) -> Result<(), EspError> {
        for _ in 0..count {
            self._backlight.set_low()?;
            FreeRtos::delay_ms(250);
            self._backlight.set_high()?;
            FreeRtos::delay_ms(250);
        }
        Ok(())
    }

    /// Fills the whole panel with one RGB565 colour, without the renderer.
    ///
    /// The bluntest wiring check: a panel that shows the colour has working
    /// data, clock, chip-select, data/command and reset lines. Garbage instead
    /// of a flat colour means the bytes are arriving but framed wrongly, and
    /// nothing at all means they are not arriving. `fill(0xF800)` is red,
    /// `0x07E0` green, `0x001F` blue.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first write that failed.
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

    /// Sends the start-up sequence: out of sleep, 16-bit pixels in the
    /// byte order the settings name, portrait, inverted for IPS glass,
    /// display on.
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

    /// Sends one command byte, then its parameters as data.
    ///
    /// Each switch of the data/command line waits a moment: the line has to
    /// settle while the clock is idle, or the controller samples the wrong
    /// level and reads a parameter as a command byte - which on this board
    /// showed as a window command that never took effect, and pixels landing
    /// in the previous window.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the write or the pin change that failed.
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
    /// Currently always succeeds; the signature matches the callers so a
    /// later busy-wait with a failure can be added in one place.
    fn settle_command_line(&mut self) -> Result<(), EspError> {
        // SAFETY: the ROM's busy-wait reads no memory and may be called
        // from any context.
        unsafe { esp_rom_delay_us(COMMAND_SETTLE_MICROS) };
        Ok(())
    }

    /// Sets the window to `rows` rows starting at `first_row`, and starts a
    /// memory write, so the bytes that follow are pixels.
    ///
    /// A whole frame is `first_row` zero and every row; a band is one of the
    /// slices the frame loop hands over so the panel can be drained while the
    /// next slice is copied.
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

    /// Sends a frame stored in the panel's byte order by copying it through the
    /// staging buffer, one transfer at a time, and waiting for each.
    ///
    /// The copy is what makes this path safe: the SPI peripheral's DMA cannot
    /// read a frame the renderer allocated in PSRAM - it sends zeros, which
    /// paints the panel black for the length of a real transfer - while the
    /// staging buffer is small enough to stay in internal RAM. A board without
    /// PSRAM pays one extra copy of the frame; a board with it needs the copy.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first write that failed; the rest of
    /// the frame is not sent.
    fn send_frame_blocking(&mut self, frame: PanelFrame<'_>) -> Result<(), EspError> {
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

    /// Queues a frame stored in the panel's byte order for DMA, straight
    /// from its memory, and returns without waiting for it.
    ///
    /// When the SPI driver refuses a transfer - memory DMA cannot read, for
    /// example - the transfers already queued are waited for, the rest of
    /// the frame is sent blocking, and so is every later frame.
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
    unsafe fn queue_frame(&mut self, frame: PanelFrame<'_>) -> Result<(), EspError> {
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

    /// Sends a frame stored in another byte order than the panel reads, by
    /// swapping each pixel into the staging buffer on the way out and
    /// waiting for each write.
    ///
    /// # Errors
    ///
    /// Returns the ESP-IDF error of the first write that failed; the rest of
    /// the frame is not sent.
    fn send_frame_swapped(&mut self, frame: PanelFrame<'_>) -> Result<(), EspError> {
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

    /// Queues one transfer of `bytes`, waiting for the oldest transfer first
    /// when every descriptor is in flight.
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

    /// Waits for the oldest queued transfer to finish.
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

    /// Waits for every queued transfer to finish, so the frame they send is
    /// on the panel and its pixels may change.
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

    /// Counts a frame and its result, reporting failures once and then once
    /// every few seconds while they last.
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

impl PanelOutput for St7789Display {
    fn size(&self) -> (u32, u32) {
        (DISPLAY_WIDTH, DISPLAY_HEIGHT)
    }

    fn byte_order(&self) -> PixelByteOrder {
        DISPLAY_BYTE_ORDER
    }

    fn present(&mut self, frame: PanelFrame<'_>) {
        // SAFETY: `frame` is borrowed for this whole call, and its transfers
        // are collected before the call returns.
        unsafe { self.begin_present(frame) };
        self.finish_present();
    }

    unsafe fn begin_present(&mut self, frame: PanelFrame<'_>) {
        // Step 1: a frame of another width, or rows that fall off the glass,
        // would be written across the wrong rows.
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
        // Step 2: the panel takes one frame at a time, and a command cannot
        // go out while pixels are queued, so the frame before goes first.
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
        // One band per queue entry, so a band is as many rows as the SPI
        // driver's largest transfer holds.
        let rows = (self.transfer_bytes / (DISPLAY_WIDTH as usize * 2)).clamp(1, 64);
        Some(rows as u32)
    }

    fn finish_present(&mut self) {
        if let Err(error) = self.collect_transfers() {
            pill_engine::tracing::error!("[cube_esp32] display transfer did not finish: {error}");
        }
    }
}

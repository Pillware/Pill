//! Writes the main window's drawn frame `PILL_SCREENSHOT_FRAME` to the PNG `PILL_SCREENSHOT`.
//! # Responsibilities: count to the frame, copy its image before it is presented, save it

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::gpu::{readback::read_buffers_blocking, texture_uploader::padded_row_bytes};

const DEFAULT_FRAME: u32 = 10;
const BYTES_PER_PIXEL: u32 = 4;

/// A screenshot asked for and not taken yet.
pub(crate) struct Screenshot {
    path: PathBuf,
    frames_left: u32,
}

/// One frame's image, copied into a buffer by the frame's own commands.
pub(crate) struct CopiedFrame {
    buffer: wgpu::Buffer,
    size: (u32, u32),
    padded_row_bytes: u32,
    is_bgra: bool,
    path: PathBuf,
}

/// The PNG this run is asked to write.
pub(crate) fn requested_path() -> Option<PathBuf> {
    std::env::var_os("PILL_SCREENSHOT")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// Whether the PNG can be written from images of `format`.
pub(crate) fn is_supported(format: wgpu::TextureFormat) -> bool {
    matches!(
        format.remove_srgb_suffix(),
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
    )
}

impl Screenshot {
    pub(crate) fn from_environment() -> Option<Self> {
        requested_path().map(|path| Self {
            path,
            frames_left: std::env::var("PILL_SCREENSHOT_FRAME")
                .ok()
                .and_then(|frame| frame.trim().parse().ok())
                .unwrap_or(DEFAULT_FRAME),
        })
    }

    /// Counts one drawn frame. On the one asked for, records the copy of `image`.
    pub(crate) fn count_frame(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        image: &wgpu::Texture,
    ) -> Option<CopiedFrame> {
        self.frames_left = self.frames_left.saturating_sub(1);
        if self.frames_left > 0 {
            return None;
        }
        let size = (image.width(), image.height());
        let padded_row_bytes = padded_row_bytes(size.0, BYTES_PER_PIXEL);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: u64::from(padded_row_bytes) * u64::from(size.1),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            image.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: None,
                },
            },
            image.size(),
        );
        Some(CopiedFrame {
            buffer,
            size,
            padded_row_bytes,
            is_bgra: image.format().remove_srgb_suffix() == wgpu::TextureFormat::Bgra8Unorm,
            path: self.path.clone(),
        })
    }
}

impl CopiedFrame {
    /// Waits for the submitted copy and writes the PNG.
    pub(crate) fn save(self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let sources = [(&self.buffer, self.buffer.size())];
        let written = read_buffers_blocking(device, queue, "screenshot", &sources, |bytes| {
            let rgb = rgb_rows(bytes[0], self.size.0, self.padded_row_bytes, self.is_bgra);
            write_png(&self.path, &rgb, self.size)
        })
        .unwrap_or_else(|| Err("the GPU did not hand the image back".to_string()));
        let path = self.path.display();
        match written {
            Ok(()) => pill_core::info!(
                target: telemetry_target::RENDERING,
                "screenshot written to {path}"
            ),
            Err(error) => pill_core::warn!(
                target: telemetry_target::RENDERING,
                "no screenshot at {path}: {error}"
            ),
        }
    }
}

/// The colours of a padded four-channel image, without its padding and alpha.
fn rgb_rows(bytes: &[u8], width: u32, padded_row_bytes: u32, is_bgra: bool) -> Vec<u8> {
    bytes
        .chunks_exact(padded_row_bytes as usize)
        .flat_map(|row| row[..(width * BYTES_PER_PIXEL) as usize].as_chunks::<4>().0)
        .flat_map(|&[first, green, third, _]| {
            if is_bgra {
                [third, green, first]
            } else {
                [first, green, third]
            }
        })
        .collect()
}

fn write_png(path: &Path, rgb: &[u8], (width, height): (u32, u32)) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(rgb)
        .and_then(|()| writer.finish())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_bgra_rows_become_tight_rgb() {
        let bytes = [3, 2, 1, 255, 9, 9, 9, 9, 6, 5, 4, 255, 9, 9, 9, 9];
        assert_eq!(rgb_rows(&bytes, 1, 8, true), [1, 2, 3, 4, 5, 6]);
        assert_eq!(rgb_rows(&bytes, 1, 8, false), [3, 2, 1, 6, 5, 4]);
    }
}

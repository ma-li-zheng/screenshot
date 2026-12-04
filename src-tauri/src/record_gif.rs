use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{anyhow, Context as _};
use gif::{Encoder, Frame, Repeat};
use image::{imageops, ImageBuffer, Rgba};
use tempfile::{NamedTempFile, TempPath};

pub const FPS: u32 = 10;
const MAX_EDGE: u32 = 640;

struct PendingFrame {
    rgba: Vec<u8>,
    start_cs: u64,
}

pub struct GifRecording {
    encoder: Encoder<BufWriter<File>>,
    temp_path: TempPath,
    width: u16,
    height: u16,
    pending: Option<PendingFrame>,
}

impl GifRecording {
    pub fn new(path: &Path, width: u32, height: u32) -> anyhow::Result<Self> {
        let edge = width.max(height);
        let scale = f64::from(MAX_EDGE.min(edge)) / f64::from(edge);
        let scaled = |dimension| (f64::from(dimension) * scale).round().max(1.0) as u16;
        let (width, height) = (scaled(width), scaled(height));
        let dir = path.parent().context("GIF 保存目录不存在")?;
        let (file, temp_path) = NamedTempFile::new_in(dir)?.into_parts();
        let mut encoder = Encoder::new(BufWriter::new(file), width, height, &[])?;
        encoder.set_repeat(Repeat::Infinite)?;
        Ok(Self {
            encoder,
            temp_path,
            width,
            height,
            pending: None,
        })
    }

    pub fn add_frame(&mut self, pixels: &[u8], width: u32, height: u32, time_cs: u64) -> anyhow::Result<()> {
        let mut rgba = if (width, height) == (u32::from(self.width), u32::from(self.height)) {
            pixels.to_vec()
        } else {
            let image = ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, pixels)
                .context("GIF 画面尺寸错误")?;
            imageops::resize(&image, self.width.into(), self.height.into(), imageops::FilterType::Triangle).into_raw()
        };
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2); // BGRA → RGBA
            pixel[3] = 255;
        }
        let start_cs = if let Some(previous) = self.pending.take() {
            if previous.rgba == rgba {
                self.pending = Some(previous);
                return Ok(());
            }
            self.write_frame(previous, time_cs)?;
            time_cs
        } else {
            0
        };
        self.pending = Some(PendingFrame { rgba, start_cs });
        Ok(())
    }

    fn write_frame(&mut self, mut pending: PendingFrame, end_cs: u64) -> anyhow::Result<()> {
        let mut frame = Frame::from_rgba_speed(self.width, self.height, &mut pending.rgba, 15);
        let mut delay = end_cs.saturating_sub(pending.start_cs).max(2);
        // GIF 每帧最多保存 65535 个百分之一秒。长时间静止时拆分延时。
        frame.make_lzw_pre_encoded();
        while delay > 0 {
            frame.delay = delay.min(u64::from(u16::MAX)) as u16;
            self.encoder.write_lzw_pre_encoded_frame(&frame)?;
            delay -= u64::from(frame.delay);
        }
        Ok(())
    }

    pub fn finish(mut self, path: &Path, end_cs: u64) -> anyhow::Result<()> {
        let pending = self.pending.take().ok_or_else(|| anyhow!("未采集到 GIF 画面"))?;
        self.write_frame(pending, end_cs)?;
        let mut writer = self.encoder.into_inner()?;
        writer.flush()?;
        drop(writer);
        self.temp_path.persist_noclobber(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_looping_gif_with_resized_frames_and_elapsed_delays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.gif");
        let mut recording = GifRecording::new(&path, 400, 800).unwrap();
        let red = [0, 0, 255, 0].repeat(400 * 800);
        let blue = [255, 0, 0, 0].repeat(400 * 800);
        recording.add_frame(&red, 400, 800, 5).unwrap();
        recording.add_frame(&red, 400, 800, 19).unwrap();
        recording.add_frame(&blue, 400, 800, 40).unwrap();
        assert!(!path.exists());
        recording.finish(&path, 50).unwrap();

        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut gif = options.read_info(File::open(path).unwrap()).unwrap();
        assert_eq!((gif.width(), gif.height()), (320, 640));
        assert_eq!(gif.repeat(), Repeat::Infinite);
        let first = gif.read_next_frame().unwrap().unwrap();
        assert_eq!(first.delay, 40);
        assert_eq!(&first.buffer[..4], &[255, 0, 0, 255]);
        let second = gif.read_next_frame().unwrap().unwrap();
        assert_eq!(second.delay, 10);
        assert_eq!(&second.buffer[..4], &[0, 0, 255, 255]);
        assert!(gif.read_next_frame().unwrap().is_none());
    }
}

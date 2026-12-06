use std::collections::VecDeque;

use windows_capture::d3d11::StagingTexture;
use windows_capture::frame::Frame;
use windows_capture_api::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    ID3D11Device, ID3D11DeviceContext,
};
use windows_capture_api::Win32::Graphics::Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ERROR_WAS_STILL_DRAWING};

const SLOTS: usize = 3;

/// Copy the selected region into a bounded ring. The frame worker reads it once the GPU is done.
/// The caller serializes all access to the immediate context with the frame queue mutex.
pub struct Readback {
    context: ID3D11DeviceContext,
    textures: Vec<StagingTexture>,
    pending: VecDeque<(usize, i64)>,
    next: usize,
    region: D3D11_BOX,
}

impl Readback {
    pub fn new(
        device: &ID3D11Device,
        context: ID3D11DeviceContext,
        (x, y, width, height): (u32, u32, u32, u32),
    ) -> anyhow::Result<Self> {
        let textures = (0..SLOTS)
            .map(|_| StagingTexture::new(device, width, height, DXGI_FORMAT_B8G8R8A8_UNORM))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            context,
            textures,
            pending: VecDeque::with_capacity(SLOTS),
            next: 0,
            region: D3D11_BOX { left: x, top: y, front: 0, right: x + width, bottom: y + height, back: 1 },
        })
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn queue(&mut self, frame: &Frame, timestamp: i64) -> bool {
        if self.pending.len() == SLOTS || self.region.right > frame.width() || self.region.bottom > frame.height() {
            return false;
        }
        let slot = self.next;
        // Submit the copy before returning the source frame to the capture pool.
        unsafe {
            self.context.CopySubresourceRegion(
                self.textures[slot].texture(), 0, 0, 0, 0, frame.as_raw_texture(), 0, Some(&self.region),
            );
            self.context.Flush();
        }
        self.pending.push_back((slot, timestamp));
        self.next = (slot + 1) % SLOTS;
        true
    }

    pub fn read_ready(&mut self, pixels: &mut Vec<u8>, bottom_up: bool) -> anyhow::Result<Option<i64>> {
        let Some(&(slot, timestamp)) = self.pending.front() else {
            return Ok(None);
        };
        let texture = &self.textures[slot];
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let result = unsafe {
            self.context.Map(texture.texture(), 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut mapped))
        };
        if let Err(error) = result {
            if error.code() == DXGI_ERROR_WAS_STILL_DRAWING {
                return Ok(None);
            }
            return Err(error.into());
        }

        let stride = texture.desc().Width as usize * 4;
        let rows = texture.desc().Height as usize;
        let pitch = mapped.RowPitch as usize;
        let source = mapped.pData.cast::<u8>();
        if source.is_null() || pitch < stride {
            unsafe { self.context.Unmap(texture.texture(), 0) };
            anyhow::bail!("显存读回返回了无效的视频帧");
        }
        pixels.resize(stride * rows, 0);
        for (row, dest) in pixels.chunks_exact_mut(stride).enumerate() {
            let y = if bottom_up { rows - 1 - row } else { row };
            // A successful Map holds these rows until Unmap. Only copy initialized pixel bytes.
            let line = unsafe { std::slice::from_raw_parts(source.add(y * pitch), stride) };
            dest.copy_from_slice(line);
        }
        unsafe { self.context.Unmap(texture.texture(), 0) };
        self.pending.pop_front();
        Ok(Some(timestamp))
    }
}

use crate::{Frame, Result, frame::byte_len, invalid};
use std::ffi::c_void;
use windows::{
    Win32::Graphics::{
        Direct2D::*,
        Direct3D11::*,
        Dxgi::{Common::*, IDXGISwapChain},
        Gdi::*,
    },
    core::{Error, IUnknown, Interface},
};

/// How the application wrote the swap-chain alpha channel.
#[derive(Clone, Copy, Debug)]
pub enum SwapChainAlpha {
    Opaque,
    Straight,
    Premultiplied,
}

impl Frame {
    /// Copy a GDI-compatible Direct2D render target after drawing.
    /// The GDI copy has no reliable alpha, so all pixels are marked opaque.
    ///
    /// `target` is a COM interface pointer, which `Interface::as_raw` gives in
    /// every version of the `windows` crate. The caller keeps its reference.
    ///
    /// # Safety
    /// `target` must be null or point to a live COM object. Call on the render
    /// thread between BeginDraw and EndDraw, outside layers, with no outstanding DC.
    pub unsafe fn from_d2d(target: *mut c_void) -> Result<Self> {
        let object = unsafe { IUnknown::from_raw_borrowed(&target) }
            .ok_or_else(|| invalid("the Direct2D render target is null"))?;
        let rt: ID2D1RenderTarget = object
            .cast()
            .map_err(|error| invalid(format!("not a Direct2D render target: {error}")))?;
        let size = unsafe { rt.GetPixelSize() };
        let (width, height) = (i32::try_from(size.width)?, i32::try_from(size.height)?);
        let len = byte_len(size.width, size.height)?;
        let mut dpi = [0.0; 2];
        unsafe { rt.GetDpi(dpi.as_mut_ptr(), dpi.as_mut_ptr().add(1)) };
        let gdi: ID2D1GdiInteropRenderTarget = object.cast()?;

        let mut bits = std::ptr::null_mut();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let bitmap =
            Bitmap(unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)? });
        if bits.is_null() {
            return Err(invalid("CreateDIBSection returned no pixel storage"));
        }
        // The private DC drops before the selected bitmap.
        let memory = MemoryDc(unsafe { CreateCompatibleDC(None) });
        if memory.0.is_invalid() {
            return Err(Error::from_thread().into());
        }
        let old = unsafe { SelectObject(memory.0, bitmap.0.into()) };
        if old.is_invalid() || old.0 as isize == -1 {
            return Err(Error::from_thread().into());
        }

        let dc = unsafe { gdi.GetDC(D2D1_DC_INITIALIZE_MODE_COPY) }.map_err(|error| {
            if error.code().0 as u32 == 0x8899_001a {
                invalid("D2DERR_TARGET_NOT_GDI_COMPATIBLE (0x8899001A): set D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE in D2D1_RENDER_TARGET_PROPERTIES.usage when creating the Direct2D render target.")
            } else {
                invalid(format!("{error} Call the Direct2D hook between BeginDraw and EndDraw, with no active layer."))
            }
        })?;
        let acquired = TargetDc(Some(&gdi));
        let copy = unsafe { BitBlt(memory.0, 0, 0, width, height, Some(dc), 0, 0, SRCCOPY) };
        let flushed = unsafe { GdiFlush() };
        let release = acquired.release();
        copy?;
        flushed.ok()?;
        release?;

        let mut pixels = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), len) }.to_vec();
        normalize(&mut pixels, false, SwapChainAlpha::Opaque);
        Self::from_bgra(size.width, size.height, dpi, pixels)
    }

    /// Read back buffer 0 from a D3D11 swap chain after rendering and before Present.
    /// Supports single-sample BGRA8 and RGBA8 UNORM (including sRGB) buffers.
    ///
    /// `swap_chain` is a COM interface pointer, as for [`Frame::from_d2d`].
    ///
    /// # Safety
    /// `swap_chain` must be null or point to a live COM object. The caller must serialize use of the D3D11 immediate context and swap chain
    /// for the duration of the copy. Finish Direct2D drawing with EndDraw first.
    pub unsafe fn from_swap_chain(
        swap_chain: *mut c_void,
        dpi: [f32; 2],
        alpha: SwapChainAlpha,
    ) -> Result<Self> {
        let swap_chain: IDXGISwapChain = unsafe { IUnknown::from_raw_borrowed(&swap_chain) }
            .ok_or_else(|| invalid("the swap chain is null"))?
            .cast()
            .map_err(|error| invalid(format!("not a DXGI swap chain: {error}")))?;
        let source: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0)? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) };
        let rgba = match desc.Format {
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => false,
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => true,
            _ => return Err(invalid("swap chain must use BGRA8 or RGBA8 UNORM")),
        };
        if desc.SampleDesc.Count != 1 {
            return Err(invalid("multisampled swap chains are unsupported"));
        }
        let len = byte_len(desc.Width, desc.Height)?;
        let device = unsafe { source.GetDevice()? };
        let context = unsafe { device.GetImmediateContext()? };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging))? };
        let staging = staging.ok_or_else(|| invalid("D3D11 returned no staging texture"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context.CopyResource(&staging, &source);
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let _mapping = Mapping {
            context: &context,
            staging: &staging,
        };
        let pitch = mapped.RowPitch as usize;
        let row_bytes = desc.Width as usize * 4;
        if mapped.pData.is_null()
            || pitch < row_bytes
            || pitch
                .checked_mul(desc.Height as usize)
                .is_none_or(|bytes| bytes > isize::MAX as usize)
        {
            return Err(invalid(
                "D3D11 returned an invalid mapped row pitch or pointer",
            ));
        }
        let mut pixels = Vec::with_capacity(len);
        for row in 0..desc.Height as usize {
            let ptr = unsafe { mapped.pData.cast::<u8>().add(row * pitch) };
            pixels.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr, row_bytes) });
        }
        normalize(&mut pixels, rgba, alpha);
        Self::from_bgra(desc.Width, desc.Height, dpi, pixels)
    }
}

fn normalize(bytes: &mut [u8], rgba: bool, alpha: SwapChainAlpha) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        if rgba {
            pixel.swap(0, 2);
        }
        match alpha {
            SwapChainAlpha::Opaque => pixel[3] = 255,
            SwapChainAlpha::Straight => {}
            SwapChainAlpha::Premultiplied => {
                let a = u32::from(pixel[3]);
                for channel in &mut pixel[..3] {
                    *channel = (u32::from(*channel) * 255 + a / 2)
                        .checked_div(a)
                        .unwrap_or(0)
                        .min(255) as u8;
                }
            }
        }
    }
}

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

struct TargetDc<'a>(Option<&'a ID2D1GdiInteropRenderTarget>);

impl TargetDc<'_> {
    fn release(mut self) -> windows::core::Result<()> {
        // An empty update rectangle tells Direct2D the source DC was read only.
        unsafe { self.0.take().unwrap().ReleaseDC(Some(&Default::default())) }
    }
}

impl Drop for TargetDc<'_> {
    fn drop(&mut self) {
        if let Some(target) = self.0.take() {
            let _ = unsafe { target.ReleaseDC(Some(&Default::default())) };
        }
    }
}

struct Mapping<'a> {
    context: &'a ID3D11DeviceContext,
    staging: &'a ID3D11Texture2D,
}

impl Drop for Mapping<'_> {
    fn drop(&mut self) {
        unsafe { self.context.Unmap(self.staging, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_stored_rgba_and_premultiplied_alpha() {
        let mut pixels = [128, 64, 0, 128, 0, 0, 0, 0];
        normalize(&mut pixels, true, SwapChainAlpha::Premultiplied);
        assert_eq!(pixels, [0, 128, 255, 128, 0, 0, 0, 0]);

        let mut pixels = [20, 30, 40, 50];
        normalize(&mut pixels, false, SwapChainAlpha::Straight);
        assert_eq!(pixels, [20, 30, 40, 50]);
        normalize(&mut pixels, false, SwapChainAlpha::Opaque);
        assert_eq!(pixels, [20, 30, 40, 255]);
    }
}

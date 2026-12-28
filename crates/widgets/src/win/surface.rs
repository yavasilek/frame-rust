//! A 32-bit top-down DIB with its memory DC: what Direct2D draws into and what a layered window
//! is updated from.

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};

/// Largest width or height in pixels.
const MAX_PIXELS: u32 = 8192;

pub struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl Surface {
    /// # Errors
    /// When Windows cannot make a bitmap of that size.
    pub fn new(width: u32, height: u32) -> windows::core::Result<Self> {
        let width = width.clamp(1, MAX_PIXELS);
        let height = height.clamp(1, MAX_PIXELS);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative: the first row is the top one.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: `info` describes a 32-bit bitmap and `bits` receives its memory, which lives as
        // long as the bitmap owned here.
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                return Err(windows::core::Error::from_thread());
            }
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self {
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    #[must_use]
    pub const fn dc(&self) -> HDC {
        self.dc
    }

    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub const fn size(&self) -> SIZE {
        SIZE {
            cx: self.width as i32,
            cy: self.height as i32,
        }
    }

    /// Puts back pixels that `pixels` gave; those of another size are left out.
    pub fn restore(&self, pixels: &[u8]) {
        if pixels.len() != self.width as usize * self.height as usize * 4 {
            return;
        }
        // SAFETY: the bitmap holds as many bytes as checked above, and `pixels` is a copy
        // elsewhere, so that the two do not overlap.
        unsafe {
            let _ = GdiFlush();
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, pixels.len());
        }
    }

    /// The pixels as blue, green, red and alpha, premultiplied.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: the bitmap holds `width * height` 4-byte pixels and is alive with `self`; GDI
        // has finished drawing into it once flushed.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: the DC and bitmap were made in `new` and are released once, the bitmap after it
        // is taken out of the DC.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

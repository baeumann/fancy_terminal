//! Puts the finished picture on the screen.
//!
//! Windows: a layered window (`UpdateLayeredWindow`), which gives real per-pixel
//! transparency, so the shadow and the round corners blend with the desktop.
//! Elsewhere: `softbuffer`.

use std::rc::Rc;

use fancy_terminal::render::Clip;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

#[cfg(not(windows))]
pub use soft::Presenter;
#[cfg(windows)]
pub use win::Presenter;

#[cfg(not(windows))]
mod soft {
    use super::*;
    use std::num::NonZeroU32;

    pub struct Presenter {
        surface: softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>,
        size: (usize, usize),
    }

    impl Presenter {
        pub fn new(window: Rc<Window>, display: OwnedDisplayHandle) -> Result<Presenter, String> {
            let context = softbuffer::Context::new(display).map_err(|e| e.to_string())?;
            let surface = softbuffer::Surface::new(&context, window).map_err(|e| e.to_string())?;
            Ok(Presenter { surface, size: (0, 0) })
        }

        /// `px` is the whole picture; `damage` is the part that changed.
        pub fn present(&mut self, px: &[u32], width: usize, height: usize, damage: Option<Clip>) -> Result<(), String> {
            let (Some(w), Some(h)) = (NonZeroU32::new(width as u32), NonZeroU32::new(height as u32)) else {
                return Ok(());
            };
            let resized = self.size != (width, height);
            if resized {
                self.surface.resize(w, h).map_err(|e| e.to_string())?;
                self.size = (width, height);
            }
            let mut buffer = self.surface.buffer_mut().map_err(|e| e.to_string())?;
            buffer.copy_from_slice(px);
            let rect = damage.filter(|_| !resized).and_then(|d| {
                Some(softbuffer::Rect {
                    x: d.x0.max(0) as u32,
                    y: d.y0.max(0) as u32,
                    width: NonZeroU32::new((d.x1 - d.x0).max(0) as u32)?,
                    height: NonZeroU32::new((d.y1 - d.y0).max(0) as u32)?,
                })
            });
            match rect {
                Some(r) => buffer.present_with_damage(&[r]),
                None => buffer.present(),
            }
            .map_err(|e| e.to_string())
        }
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
        HGDIOBJ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, UpdateLayeredWindowIndirect, GWL_EXSTYLE, ULW_ALPHA,
        UPDATELAYEREDWINDOWINFO, WS_EX_LAYERED,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// A memory bitmap the size of the window.
    struct Dib {
        dc: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u32,
        width: usize,
        height: usize,
    }

    impl Dib {
        fn new(width: usize, height: usize) -> Option<Dib> {
            // SAFETY: plain GDI calls with a correctly sized header; every failure is checked.
            unsafe {
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if dc.is_null() {
                    return None;
                }
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                let mut bits = std::ptr::null_mut();
                let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                if bitmap.is_null() || bits.is_null() {
                    DeleteDC(dc);
                    return None;
                }
                let old = SelectObject(dc, bitmap);
                Some(Dib {
                    dc,
                    bitmap,
                    old,
                    bits: bits.cast(),
                    width,
                    height,
                })
            }
        }

        fn pixels(&mut self) -> &mut [u32] {
            // SAFETY: the section holds width*height pixels and lives as long as self.
            unsafe { std::slice::from_raw_parts_mut(self.bits, self.width * self.height) }
        }
    }

    impl Drop for Dib {
        fn drop(&mut self) {
            // SAFETY: handles created in `new`, released once.
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bitmap);
                DeleteDC(self.dc);
            }
        }
    }

    pub struct Presenter {
        hwnd: HWND,
        dib: Option<Dib>,
        offset: (i32, i32),
        _window: Rc<Window>,
    }

    impl Presenter {
        pub fn new(window: Rc<Window>, _display: OwnedDisplayHandle) -> Result<Presenter, String> {
            let handle = window.window_handle().map_err(|e| e.to_string())?;
            let RawWindowHandle::Win32(h) = handle.as_raw() else {
                return Err("not a Win32 window".into());
            };
            Ok(Presenter {
                hwnd: h.hwnd.get() as HWND,
                dib: None,
                offset: (0, 0),
                _window: window,
            })
        }

        /// `px` is the client area (premultiplied ARGB); `damage` is the part that changed.
        pub fn present(&mut self, px: &[u32], width: usize, height: usize, damage: Option<Clip>) -> Result<(), String> {
            // SAFETY: `hwnd` belongs to the window we keep alive; out-pointers are local.
            unsafe {
                let mut full = damage.is_none();
                let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                if ex & WS_EX_LAYERED as isize == 0 {
                    // winit rewrites the styles when the window state changes
                    SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
                    full = true;
                }
                let mut wr: RECT = std::mem::zeroed();
                let mut origin = POINT { x: 0, y: 0 };
                if GetWindowRect(self.hwnd, &mut wr) == 0 || ClientToScreen(self.hwnd, &mut origin) == 0 {
                    return Err("the window is gone".into());
                }
                let (ww, wh) = (
                    (wr.right - wr.left).max(0) as usize,
                    (wr.bottom - wr.top).max(0) as usize,
                );
                if ww == 0 || wh == 0 || width == 0 || height == 0 {
                    return Ok(());
                }
                let offset = (origin.x - wr.left, origin.y - wr.top);
                if self.dib.as_ref().is_none_or(|d| (d.width, d.height) != (ww, wh)) {
                    self.dib = None;
                    self.dib = Some(Dib::new(ww, wh).ok_or("out of memory for the window bitmap")?);
                    full = true;
                }
                full |= offset != self.offset;
                self.offset = offset;
                let dib = self.dib.as_mut().expect("just created");
                let (ox, oy) = (offset.0.max(0) as usize, offset.1.max(0) as usize);
                let copy_w = width.min(ww.saturating_sub(ox));
                let copy_h = height.min(wh.saturating_sub(oy));
                let area = match damage {
                    Some(d) if !full => d.intersect(Clip {
                        x0: 0,
                        y0: 0,
                        x1: copy_w as i32,
                        y1: copy_h as i32,
                    }),
                    _ => Clip {
                        x0: 0,
                        y0: 0,
                        x1: copy_w as i32,
                        y1: copy_h as i32,
                    },
                };
                GdiFlush();
                let bits = dib.pixels();
                if full {
                    bits.fill(0);
                }
                for y in area.y0 as usize..area.y1 as usize {
                    let (x0, x1) = (area.x0 as usize, area.x1 as usize);
                    let at = (y + oy) * ww + ox;
                    bits[at + x0..at + x1].copy_from_slice(&px[y * width + x0..y * width + x1]);
                }
                let size = SIZE {
                    cx: ww as i32,
                    cy: wh as i32,
                };
                let source = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let dirty = RECT {
                    left: area.x0 + ox as i32,
                    top: area.y0 + oy as i32,
                    right: area.x1 + ox as i32,
                    bottom: area.y1 + oy as i32,
                };
                let info = UPDATELAYEREDWINDOWINFO {
                    cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                    hdcDst: std::ptr::null_mut(),
                    pptDst: std::ptr::null(),
                    psize: &size,
                    hdcSrc: dib.dc,
                    pptSrc: &source,
                    crKey: 0,
                    pblend: &blend,
                    dwFlags: ULW_ALPHA,
                    prcDirty: if full { std::ptr::null() } else { &dirty },
                };
                if UpdateLayeredWindowIndirect(self.hwnd, &info) == 0 {
                    self.dib = None; // start over next time
                    return Err("UpdateLayeredWindow failed".into());
                }
            }
            Ok(())
        }
    }
}

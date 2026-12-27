//! A small software canvas. GDI cannot draw smooth circles or rounded corners,
//! so shapes are rasterized here and only text goes through GDI.
use std::{
    mem::{size_of, zeroed},
    ptr::null_mut,
};
use windows_sys::Win32::Graphics::Gdi::*;

/// Text is drawn at this multiple and averaged down, which keeps it smooth at 100% scaling.
const SS: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}
impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
    Wrap,
}

/// Coordinates are logical units; `scale` maps them to device pixels. Colors are 0xRRGGBB.
pub struct Canvas {
    w: i32,
    h: i32,
    pub scale: f32,
    px: Vec<u32>,
}

pub fn load_fonts() {
    for font in [
        &include_bytes!("../assets/Inter-Regular.ttf")[..],
        &include_bytes!("../assets/Inter-SemiBold.ttf")[..],
    ] {
        let count = 0;
        unsafe {
            AddFontMemResourceEx(font.as_ptr().cast(), font.len() as u32, null_mut(), &count);
        }
    }
}

/// The panel's typeface at a size in device pixels. The caller deletes it.
pub unsafe fn font(size: f32, bold: bool) -> HFONT {
    let face = if bold { "Inter SemiBold" } else { "Inter" };
    CreateFontW(
        -size.round() as i32,
        0,
        0,
        0,
        if bold { FW_SEMIBOLD } else { FW_NORMAL } as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        0,
        0,
        ANTIALIASED_QUALITY as u32,
        0,
        wide(face).as_ptr(),
    )
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

impl Canvas {
    pub fn new(w: i32, h: i32, scale: f32, color: u32) -> Self {
        Self {
            w,
            h,
            scale,
            px: vec![color; (w * h) as usize],
        }
    }

    fn blend(&mut self, x: i32, y: i32, color: u32, alpha: f32) {
        if alpha <= 0. || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let p = &mut self.px[(y * self.w + x) as usize];
        let mix = |shift: u32| {
            let (a, b) = ((*p >> shift & 255) as f32, (color >> shift & 255) as f32);
            ((a + (b - a) * alpha.min(1.)).round() as u32) << shift
        };
        *p = mix(16) | mix(8) | mix(0);
    }

    /// Fills pixels by their signed distance to an edge, given in device pixels.
    fn shape(&mut self, r: Rect, color: u32, distance: impl Fn(f32, f32) -> f32) {
        let s = self.scale;
        for y in (r.y * s).floor() as i32 - 1..=((r.y + r.h) * s).ceil() as i32 {
            for x in (r.x * s).floor() as i32 - 1..=((r.x + r.w) * s).ceil() as i32 {
                let d = distance(x as f32 + 0.5, y as f32 + 0.5);
                self.blend(x, y, color, 0.5 - d);
            }
        }
    }

    pub fn round_rect(&mut self, r: Rect, radius: f32, color: u32) {
        let s = self.scale;
        // Snap edges to whole pixels so card borders stay sharp.
        let (x0, y0) = ((r.x * s).round(), (r.y * s).round());
        let (x1, y1) = (((r.x + r.w) * s).round(), ((r.y + r.h) * s).round());
        let (cx, cy) = ((x0 + x1) / 2., (y0 + y1) / 2.);
        let (hw, hh) = ((x1 - x0) / 2., (y1 - y0) / 2.);
        let rad = (radius * s).min(hw).min(hh);
        self.shape(r, color, |x, y| {
            let (dx, dy) = ((x - cx).abs() - hw + rad, (y - cy).abs() - hh + rad);
            dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - rad
        });
    }

    pub fn dot(&mut self, cx: f32, cy: f32, radius: f32, color: u32) {
        let s = self.scale;
        let bounds = rect(cx - radius, cy - radius, 2. * radius, 2. * radius);
        self.shape(bounds, color, |x, y| {
            (x - cx * s).hypot(y - cy * s) - radius * s
        });
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: u32) {
        let s = self.scale;
        let bounds = rect(
            a.0.min(b.0) - width,
            a.1.min(b.1) - width,
            (a.0 - b.0).abs() + 2. * width,
            (a.1 - b.1).abs() + 2. * width,
        );
        let (vx, vy) = ((b.0 - a.0) * s, (b.1 - a.1) * s);
        self.shape(bounds, color, |x, y| {
            let (px, py) = (x - a.0 * s, y - a.1 * s);
            let t = ((px * vx + py * vy) / (vx * vx + vy * vy).max(1e-6)).clamp(0., 1.);
            (px - vx * t).hypot(py - vy * t) - width * s / 2.
        });
    }

    /// Fills the marked cells of a grid, one logical unit each. Every cell covers whole device
    /// pixels, so the blocks stay sharp at every scale.
    pub fn cells(
        &mut self,
        x: f32,
        y: f32,
        columns: usize,
        cells: impl Iterator<Item = bool>,
        color: u32,
    ) {
        let s = self.scale;
        let (x0, y0) = ((x * s).round() as i32, (y * s).round() as i32);
        let size = (s.round() as usize).max(1);
        for (i, _) in cells.enumerate().filter(|(_, filled)| *filled) {
            for n in 0..size * size {
                let left = i % columns * size + n % size;
                let top = i / columns * size + n / size;
                self.blend(x0 + left as i32, y0 + top as i32, color, 1.);
            }
        }
    }

    /// Text is vertically centered in `r`, or wrapped from its top with `Align::Wrap`.
    pub fn text(&mut self, r: Rect, s: &str, size: f32, bold: bool, color: u32, align: Align) {
        let (x0, y0) = (
            (r.x * self.scale).round() as i32,
            (r.y * self.scale).round() as i32,
        );
        let (w, h) = (
            (r.w * self.scale).round() as i32,
            (r.h * self.scale).round() as i32,
        );
        if w <= 0 || h <= 0 || s.is_empty() {
            return;
        }
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w * SS;
            info.bmiHeader.biHeight = -h * SS;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return;
            }
            let font = font(size * self.scale * SS as f32, bold);
            let old_bitmap = SelectObject(dc, bitmap);
            let old_font = SelectObject(dc, font);
            SetTextColor(dc, 0xffffff);
            SetBkMode(dc, TRANSPARENT as i32);
            let mut area = windows_sys::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: w * SS,
                bottom: h * SS,
            };
            let layout = match align {
                Align::Wrap => DT_WORDBREAK,
                Align::Left => DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                Align::Center => DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_CENTER,
                Align::Right => DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_RIGHT,
            };
            DrawTextW(dc, wide(s).as_ptr(), -1, &mut area, layout | DT_NOPREFIX);
            GdiFlush();
            let mask = std::slice::from_raw_parts(bits as *const u32, (w * h * SS * SS) as usize);
            for y in 0..h {
                for x in 0..w {
                    let mut sum = 0;
                    for row in 0..SS {
                        let start = ((y * SS + row) * w * SS + x * SS) as usize;
                        sum += mask[start..start + SS as usize]
                            .iter()
                            .map(|p| p & 255)
                            .sum::<u32>();
                    }
                    let alpha = sum as f32 / (255 * SS * SS) as f32;
                    self.blend(x0 + x, y0 + y, color, alpha);
                }
            }
            SelectObject(dc, old_font);
            SelectObject(dc, old_bitmap);
            DeleteObject(font);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }

    pub unsafe fn present(&self, dc: HDC) {
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = self.w;
        info.bmiHeader.biHeight = -self.h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        SetDIBitsToDevice(
            dc,
            0,
            0,
            self.w as u32,
            self.h as u32,
            0,
            0,
            0,
            self.h as u32,
            self.px.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cells_stay_sharp_at_every_scale() {
        for scale in [1., 1.25, 1.5, 2., 3.] {
            let mut c = Canvas::new(60, 30, scale, 0xffffff);
            c.cells(2., 2., 2, [true, false, true, true].into_iter(), 0x111111);
            let size = scale.round() as usize;
            assert!(c.px.iter().all(|p| [0xffffff, 0x111111].contains(p)));
            let inked = c.px.iter().filter(|p| **p == 0x111111).count();
            assert_eq!(inked, 3 * size * size);
        }
    }
}

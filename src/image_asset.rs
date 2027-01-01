//! Opaque clipboard pictures. Stored as standard, lossless top-left 24-bit RLE TGA;
//! the active page, its frames and its PDF plan share one RGB buffer per asset.
use crate::model::{Id, Rect};
use std::sync::Arc;

pub(crate) const MIME: &str = "image/x-tga";
const MAX_PIXELS: usize = 16_000_000;
pub(crate) const PAGE_PIXELS: usize = 32_000_000;
pub(crate) const PAGE_IMAGES: usize = 64;
pub const TOO_LARGE: &str = "Picture too large (maximum 16 megapixels and 65535 per side)";
const INVALID: &str = "Cannot paste this bitmap (need 24 or 32-bit RGB)";

#[derive(Debug, PartialEq)]
pub struct Picture {
    width: usize,
    height: usize,
    rgb: Vec<[u8; 3]>,
    // Only ephemeral text rasters have alpha. TGA and clipboard stay opaque.
    alpha: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct PlacedImage {
    pub id: Id,
    pub asset: Id,
    pub z: i64,
    pub rect: Rect,
    pub picture: Arc<Picture>,
}

impl Picture {
    pub fn width(&self) -> usize {
        self.width
    }
    pub fn height(&self) -> usize {
        self.height
    }
    pub fn pixels(&self) -> &[[u8; 3]] {
        &self.rgb
    }

    /// Straight alpha for derived text rasters; stored pictures are opaque.
    pub fn alpha(&self) -> Option<&[u8]> {
        self.alpha.as_deref()
    }

    pub(crate) fn from_pixels(width: usize, rgb: Vec<[u8; 3]>, alpha: Option<Vec<u8>>) -> Option<Self> {
        let count = rgb.len();
        let height = count.checked_div(width)?;
        if count == 0 || count > MAX_PIXELS || height * width != count
            || width > u16::MAX as usize || height > u16::MAX as usize
            || alpha.as_ref().is_some_and(|a| a.len() != count) {
            return None;
        }
        Some(Self { width, height, rgb, alpha })
    }

    #[cfg(test)]
    pub(crate) fn fit(&self, view: Rect, sheet: (f32, f32)) -> Option<Rect> {
        self.fit_on(view, sheet, crate::model::WritingStart::LEFT)
    }

    pub(crate) fn fit_on(&self, mut view: Rect, sheet: (f32, f32), start: crate::model::WritingStart) -> Option<Rect> {
        let limits = start.item_bounds((view.x0.min(0.).into(), view.y0.min(0.).into()));
        if start.infinite() {
            view.y0 = view.y0.max(limits.y0);
            view.y1 = view.y1.min(limits.y1);
            if view.y1 <= view.y0 { return None; }
        }
        let place = |(left, right): (f32, f32)| {
            let left = view.x0.max(left);
            let right = view.x1.min(right);
            if left >= right { return None; }
            let (w, h) = (self.width as f32, self.height as f32);
            let scale = (0.9 * (right - left) / w).min(0.9 * view.h() / h).min(0.75);
            let x0 = (left + right - w * scale) / 2.0;
            let y0 = view.y0 + (view.h() - h * scale) / 2.0;
            let rect = Rect { x0, y0, x1: x0 + w * scale, y1: y0 + h * scale };
            (rect.w() > 0.0 && rect.h() > 0.0 && view.contains(&rect)).then_some(rect)
        };
        // Panned past the sheet, or its visible sliver cannot hold a nonempty rectangle.
        let full = (limits.x0, limits.x1);
        if start.infinite() { place(full) } else { place(sheet).or_else(|| place(full)) }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut data = vec![0; 18];
        data[2] = 10;
        data[12..14].copy_from_slice(&(self.width as u16).to_le_bytes());
        data[14..16].copy_from_slice(&(self.height as u16).to_le_bytes());
        data[16..].copy_from_slice(&[24, 0x20]);
        for mut row in self.rgb.chunks_exact(self.width) {
            while !row.is_empty() {
                let same = row.iter().take(128).take_while(|&&p| p == row[0]).count();
                let n = if same > 1 {
                    same
                } else {
                    // Stop just before the next run. Packets never cross a scan line.
                    row.windows(2).take(128).position(|p| p[0] == p[1]).unwrap_or(row.len().min(128))
                };
                data.push((n - 1) as u8 | if same > 1 { 128 } else { 0 });
                for &[r, g, b] in &row[..if same > 1 { 1 } else { n }] {
                    data.extend([b, g, r]);
                }
                row = &row[n..];
            }
        }
        data
    }

    pub(crate) fn decode(data: &[u8], remaining: usize) -> Option<Self> {
        let h = data.get(..18)?;
        if h[..12] != [0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0] || h[16..] != [24, 0x20] {
            return None;
        }
        let width = u16::from_le_bytes([h[12], h[13]]) as usize;
        let height = u16::from_le_bytes([h[14], h[15]]) as usize;
        let count = width * height;
        if count == 0 || count > remaining.min(MAX_PIXELS) {
            return None;
        }
        let mut rgb = Vec::new();
        let mut src = &data[18..];
        while !src.is_empty() {
            let tag = src[0];
            let n = usize::from(tag & 127) + 1;
            if n > count - rgb.len() || n > width - rgb.len() % width {
                return None;
            }
            let bytes = if tag >= 128 { 3 } else { 3 * n };
            let packet = src.get(1..=bytes)?;
            if tag >= 128 {
                rgb.resize(rgb.len() + n, [packet[2], packet[1], packet[0]]);
            } else {
                rgb.extend(packet.chunks_exact(3).map(|p| [p[2], p[1], p[0]]));
            }
            src = &src[bytes + 1..];
        }
        (rgb.len() == count).then_some(Self { width, height, rgb, alpha: None })
    }
}

/// CF_DIB / CF_DIBV5 packed DIB (no file header). Validate the whole pixel range
/// before reserving any memory. BI_RGB's fourth byte is padding, not opacity.
pub fn parse_dib(data: &[u8]) -> Result<Picture, &'static str> {
    let word = |i| data.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or(INVALID);
    let header = word(0)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) || data.len() < header {
        return Err(INVALID);
    }
    let width = word(4)? as i32;
    let signed = word(8)? as i32;
    let planes_bits = word(12)?;
    let bits = planes_bits >> 16;
    if width <= 0 || signed == 0 || planes_bits as u16 != 1 || !matches!(bits, 24 | 32) {
        return Err(INVALID);
    }
    let (width, height) = (width as usize, signed.unsigned_abs() as usize);
    if width > 65535 || height > 65535 || width * height > MAX_PIXELS {
        return Err(TOO_LARGE);
    }
    // Embedded/linked profiles have variable placement; never follow or guess them.
    if header == 124 && (word(112)? != 0 || word(116)? != 0) {
        return Err(INVALID);
    }
    let mut offset = header;
    let masks = match word(16)? {
        0 => [0xff0000, 0xff00, 0xff],
        3 => {
            if header == 40 {
                offset += 12;
            }
            [word(40)?, word(44)?, word(48)?]
        }
        _ => return Err(INVALID),
    };
    let mut used = 0;
    for mask in masks {
        if mask == 0 || used & mask != 0 || mask.leading_zeros() < 32 - bits {
            return Err(INVALID);
        }
        let max = mask >> mask.trailing_zeros();
        if max & max.wrapping_add(1) != 0 {
            return Err(INVALID);
        }
        used |= mask;
    }
    let palette = word(32)? as usize;
    if palette > 256 {
        return Err(INVALID);
    }
    offset += palette * 4;
    let bytes = bits as usize / 8;
    let stride = (width * bytes + 3) & !3;
    let size = word(20)? as usize;
    if size != 0 && size != stride * height {
        return Err(INVALID);
    }
    let pixels = data.get(offset..offset + stride * height).ok_or(INVALID)?;
    let mut rgb = Vec::new();
    rgb.try_reserve_exact(width * height).map_err(|_| TOO_LARGE)?;
    for y in 0..height {
        let start = if signed < 0 { y } else { height - 1 - y } * stride;
        for p in pixels[start..start + width * bytes].chunks_exact(bytes) {
            rgb.push(if masks == [0xff0000, 0xff00, 0xff] {
                [p[2], p[1], p[0]]
            } else {
                let value = u32::from_le_bytes([p[0], p[1], p[2], p.get(3).copied().unwrap_or(0)]);
                masks.map(|mask| {
                    let max = u64::from(mask);
                    ((u64::from(value & mask) * 255 + max / 2) / max) as u8
                })
            });
        }
    }
    Ok(Picture { width, height, rgb, alpha: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dib(header: usize, bits: u8, height: i32, masks: Option<[u32; 3]>) -> Vec<u8> {
        let mut d = vec![0; header];
        d[0] = header as u8;
        d[4] = 1;
        d[8..12].copy_from_slice(&height.to_le_bytes());
        d[12] = 1;
        d[14] = bits;
        if let Some(channels) = masks {
            d[16] = 3;
            d.resize(header.max(52), 0);
            for (p, mask) in d[40..52].chunks_exact_mut(4).zip(channels) {
                p.copy_from_slice(&mask.to_le_bytes());
            }
        }
        d.extend([10, 20, 30, 0, 40, 50, 60, 255]);
        d
    }

    #[test]
    fn padded_rgb_and_bitfields_respect_orientation_and_channel_order() {
        for (size, bits) in [(40, 24), (40, 32), (52, 24), (56, 32), (108, 24), (124, 32)] {
            let normal = dib(size, bits, 2, None);
            assert_eq!(parse_dib(&normal).unwrap().pixels(), &[[60, 50, 40], [30, 20, 10]]);
            let fields = dib(size, bits, -2, Some([255, 0xff00, 0xff0000]));
            assert_eq!(parse_dib(&fields).unwrap().pixels(), &[[10, 20, 30], [40, 50, 60]]);
            for d in [normal, fields] {
                for end in 0..d.len() {
                    assert!(parse_dib(&d[..end]).is_err());
                }
            }
        }
        let mut packed = dib(124, 32, -2, Some([0x3ff00000, 0xffc00, 1023]));
        packed[124..128].copy_from_slice(&0x3ff80000u32.to_le_bytes());
        assert_eq!(parse_dib(&packed).unwrap().pixels()[0], [255, 128, 0]);
    }

    #[test]
    fn hostile_dibs_fail_before_allocating_pixels() {
        for (at, bad) in [
            (0, 41),
            (4, 0),
            (4, -1),
            (4, i32::MAX),
            (8, i32::MIN),
            (8, 0),
            (12, 2),
            (12, 16 << 16 | 1),
            (16, 1),
            (16, 4),
            (20, -1),
            (32, -1),
            (112, 24),
            (116, 512),
        ] {
            let mut d = dib(124, 32, 2, None);
            d[at..at + 4].copy_from_slice(&bad.to_le_bytes());
            assert!(parse_dib(&d).is_err());
        }
        for masks in [[0, 2, 4], [1, 1, 2], [5, 8, 16], [1, 2, 1 << 25]] {
            assert!(parse_dib(&dib(40, 24, 2, Some(masks))).is_err());
        }
        let mut d = dib(40, 32, 4001, None);
        d[4..8].copy_from_slice(&4000i32.to_le_bytes());
        assert_eq!(parse_dib(&d), Err(TOO_LARGE));
        d[8..12].copy_from_slice(&4000i32.to_le_bytes());
        assert_eq!(parse_dib(&d), Err(INVALID));
    }

    #[test]
    fn tga_round_trip_mixed_runs_and_clipped_placement() {
        let rgb = (0..1299).map(|i| if i % 433 < 200 { [0, 1, 12] } else { [i as u8, 9, 7] }).collect();
        let p = Picture { width: 433, height: 3, rgb, alpha: None };
        let encoded = p.encode();
        assert_eq!(Picture::decode(&encoded, 1299).unwrap(), p);
        assert!(Picture::decode(&encoded, 1298).is_none());
        for end in 0..encoded.len() {
            assert!(Picture::decode(&encoded[..end], 1299).is_none());
        }
        let view = Rect::new((125., 200.), (800., 500.));
        let rect = p.fit(view, (0., 300.)).unwrap();
        assert!(view.contains(&rect) && rect.x1 < 300. && rect.x0 > 125.);
        assert!((rect.w() / rect.h() - 433. / 3.).abs() < 0.01);
        assert_eq!(p.fit(view, (0., 120.)).unwrap().center().0, 462.5);
        assert_eq!(p.fit(Rect::new((3072., 4.), (3200., 500.)), (0., 120.)), None);
    }

    #[test]
    fn visible_left_sheet_is_bit_identical_to_original_picture_placement() {
        // The pre-direction formula. Compare exact f32 values, not rounded screen positions.
        fn old(p: &Picture, view: Rect, page_width: f32) -> Option<Rect> {
            let right = view.x1.min(page_width);
            let (w, h) = (p.width as f32, p.height as f32);
            let scale = (0.9 * (right - view.x0) / w).min(0.9 * view.h() / h).min(0.75);
            let x0 = (view.x0 + right - w * scale) / 2.0;
            let y0 = view.y0 + (view.h() - h * scale) / 2.0;
            let rect = Rect { x0, y0, x1: x0 + w * scale, y1: y0 + h * scale };
            (rect.w() > 0.0 && rect.h() > 0.0 && view.contains(&rect)).then_some(rect)
        }
        for (width, height) in [(1, 1), (2, 337), (433, 3), (120, 120), (1024, 600)] {
            let p = Picture { width, height, rgb: vec![[1, 2, 3]; width * height], alpha: None };
            for w in [300., 595.28, 1024., 14400.] {
                for (left, top, right, bottom) in [(0., 0., 220., 180.), (0., 0., 900., 770.),
                    (145.25, 705., 1200., 880.), (299., 1., 400., 117.), (450., 64., 760., 160.),
                    (0., 0., 4320., 2480.), (594.99, 500., 664., 610.), (2700., 0., 3072., 247.)] {
                    let view = Rect::new((left, top), (right, bottom));
                    if let Some(expected) = old(&p, view, w) {
                        assert_eq!(p.fit(view, (0., w)), Some(expected));
                    }
                }
            }
        }
    }

    #[test]
    fn custom_sheet_and_off_sheet_fallback_use_only_visible_horizontal_space() {
        let p = Picture { width: 20, height: 8, rgb: vec![[0, 0, 0]; 160], alpha: None };
        for (x0, x1, expected) in [(0., 1200., 650.), (250., 700., 550.), (770., 950., 835.),
            (900., 1100., 1000.), (0., 250., 125.), (2600., 3500., 2836.)] {
            let view = Rect::new((x0, 25.), (x1, 125.));
            assert_eq!(p.fit(view, (400., 900.)).unwrap().center(), (expected, 75.));
        }
    }
}

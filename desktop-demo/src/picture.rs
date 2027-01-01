//! File imports never feed the clipboard or import an encoded file into a note.
//! Only bounded, upright RGB pixels can cross the normal paste boundary.
use crate::demo_adapter::{DesktopPort, Visible};
use crate::demo_lifecycle::{Edit, Life, PaintTag, Scope};
use crate::demo_view::Selection;
use nightink::image_asset::Picture;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Source { Gallery, Camera, Latest(SystemTime) }

pub(crate) const INVALID: &str = "Can't open this picture";
const LARGE: &str = "Picture too large";
const MISSING: &str = "No new photo. Try Picture.";
const LIMIT: u64 = 64 * 1024 * 1024;
const LONG_SIDE: u32 = 3072;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Format { Jpeg, Png, Bmp }

fn format(path: &Path) -> Option<Format> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jfif" => Some(Format::Jpeg),
        "png" => Some(Format::Png),
        "bmp" => Some(Format::Bmp),
        _ => None,
    }
}

/// Don't insert an old photo if Camera was cancelled, or silently fall back to
/// an older one if the newest supported file is still being written.
pub(crate) fn latest(folder: &Path, since: SystemTime) -> Result<PathBuf, &'static str> {
    let mut newest = None;
    for entry in std::fs::read_dir(folder).map_err(|_| MISSING)? {
        let entry = entry.map_err(|_| MISSING)?;
        let path = entry.path();
        if format(&path).is_none() { continue; }
        let meta = entry.metadata().map_err(|_| MISSING)?;
        if !meta.is_file() { continue; }
        let time = meta.modified().map_err(|_| MISSING)?;
        if time >= since { newest = newest.max(Some((time, path))); }
    }
    newest.map(|(_, path)| path).ok_or(MISSING)
}

pub(crate) fn read(path: &Path, decode: impl FnOnce(&[u8], Image) -> Result<Picture, &'static str>)
    -> Result<Picture, &'static str>
{
    let kind = format(path).ok_or("Choose a JPEG, PNG or BMP")?;
    let file = std::fs::File::open(path).map_err(|_| INVALID)?;
    let meta = file.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() || meta.len() == 0 { return Err(INVALID); }
    if meta.len() > LIMIT { return Err(LARGE); }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(meta.len() as usize).map_err(|_| LARGE)?;
    bytes.resize(meta.len() as usize, 0);
    file.take(meta.len()).read_exact(&mut bytes).map_err(|_| INVALID)?;
    let image = Image::inspect(&bytes, kind)?;
    decode(&bytes, image)
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) struct Image {
    pub format: Format,
    pub original: (u32, u32),
    pub scaled: (u32, u32),
    orientation: u16,
}

impl Image {
    pub(crate) fn inspect(data: &[u8], format: Format) -> Result<Self, &'static str> {
        let (w, h, orientation) = match format {
            Format::Jpeg => jpeg(data),
            Format::Png => png(data),
            Format::Bmp => bmp(data),
        }.ok_or(INVALID)?;
        if w == 0 || h == 0 { return Err(INVALID); }
        let long = w.max(h);
        if long > 16_384 || w * h > 64_000_000 { return Err(LARGE); }
        let size = |n: u32| if long <= LONG_SIDE { n } else { ((n * LONG_SIDE + long / 2) / long).max(1) };
        Ok(Self { format, original: (w,h), scaled: (size(w), size(h)), orientation })
    }

    /// WIC returns premultiplied BGRA, top down. Flatten transparency on white
    /// and perform all eight TIFF transforms, including the two transposes.
    pub(crate) fn upright(self, pixels: Vec<u8>) -> Result<Picture, &'static str> {
        let (w,h) = (self.scaled.0 as usize, self.scaled.1 as usize);
        if pixels.len() != w * h * 4 { return Err(INVALID); }
        let (width, height) = if self.orientation > 4 { (h,w) } else { (w,h) };
        // Reuse the clipboard's checked constructor with a fresh top-down,
        // opaque RGB DIB. Never copy a header or profile from the source file.
        let stride = (width * 3 + 3) & !3;
        let mut dib = Vec::new();
        dib.try_reserve_exact(40 + stride * height).map_err(|_| LARGE)?;
        dib.resize(40 + stride * height, 0);
        dib[0] = 40;
        dib[4..8].copy_from_slice(&(width as u32).to_le_bytes());
        dib[8..12].copy_from_slice(&(-(height as i32)).to_le_bytes());
        dib[12] = 1;
        dib[14] = 24;
        for y in 0..height {
            for x in 0..width {
                let (u,v) = match self.orientation {
                    1 => (x,y), 2 => (w-1-x,y), 3 => (w-1-x,h-1-y), 4 => (x,h-1-y),
                    5 => (y,x), 6 => (y,h-1-x), 7 => (w-1-y,h-1-x), 8 => (w-1-y,x),
                    _ => return Err(INVALID),
                };
                let i = (v * w + u) * 4;
                let white = 255 - pixels[i+3];
                let j = 40 + y * stride + x * 3;
                dib[j..j+3].copy_from_slice(&[pixels[i], pixels[i+1], pixels[i+2]].map(|v| v.saturating_add(white)));
            }
        }
        drop(pixels);
        nightink::image_asset::parse_dib(&dib)
    }
}

// Only the primary IFD's SHORT Orientation is relevant. Never walk linked
// directories, thumbnails, GPS pointers, external profiles or arbitrary offsets.
fn orientation(tiff: &[u8]) -> Option<u16> {
    let little = match tiff.get(..4)? { b"II*\0" => true, b"MM\0*" => false, _ => return None };
    let short = |b: &[u8]| {
        let pair = [b[0], b[1]];
        if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) }
    };
    let offset = tiff.get(4..8)?.try_into().ok()?;
    let at = if little { u32::from_le_bytes(offset) } else { u32::from_be_bytes(offset) };
    let dir = tiff.get(at as usize..)?;
    let n = short(dir.get(..2)?) as usize;
    for tag in dir.get(2..2 + 12*n)?.chunks_exact(12) {
        if short(tag) == 0x112 {
            let one = if little { 1u32.to_le_bytes() } else { 1u32.to_be_bytes() };
            if short(&tag[2..]) != 3 || tag[4..8] != one { return None; }
            let turn = short(&tag[8..]);
            return (1..=8).contains(&turn).then_some(turn);
        }
    }
    Some(1)
}

// Restrict the input before creating a codec. WIC still has to decode the
// complete frame successfully and agree with these dimensions.
fn jpeg(data: &[u8]) -> Option<(u32,u32,u16)> {
    let mut rest = data.strip_prefix(&[0xff, 0xd8])?;
    let mut turn = 1;
    let mut size = None;
    while rest.first() == Some(&0xff) {
        while rest.first() == Some(&0xff) { rest = &rest[1..]; }
        let marker = *rest.first()?;
        let len = u16::from_be_bytes(rest.get(1..3)?.try_into().ok()?) as usize;
        let payload = rest.get(3..1 + len)?;
        rest = &rest[1 + len..];
        match marker {
            0xe1 if payload.starts_with(b"Exif\0\0") => turn = orientation(&payload[6..]).unwrap_or(1),
            0xc0..=0xc2 if size.is_none() => {
                let h = u16::from_be_bytes(payload.get(1..3)?.try_into().ok()?);
                let w = u16::from_be_bytes(payload.get(3..5)?.try_into().ok()?);
                size = Some((w as u32, h as u32));
            }
            0xda => {
                // Motion photos can have a movie or another image after EOI.
                // Require scan data and an end marker, not EOF at that marker.
                let (w,h) = size?;
                return rest.get(1..)?.windows(2).any(|p| p == [0xff, 0xd9]).then_some((w,h,turn));
            }
            0xe0..=0xef | 0xfe | 0xc4 | 0xdb | 0xdd => (),
            _ => return None,
        }
    }
    None
}

fn png(data: &[u8]) -> Option<(u32,u32,u16)> {
    let mut rest = data.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")?;
    let word = |b: &[u8]| Some(u32::from_be_bytes(b.get(..4)?.try_into().ok()?));
    let (w,h) = (word(rest)?, word(rest.get(4..)?)?);
    rest = rest.get(17..)?; // remainder of IHDR including CRC
    let mut turn = 1;
    let mut pixels = false;
    loop {
        let len = word(rest)? as usize;
        if len > rest.len() { return None; }
        let chunk = rest.get(..12+len)?;
        rest = &rest[12+len..];
        match &chunk[4..8] {
            b"eXIf" => turn = orientation(&chunk[8..8+len]).unwrap_or(1),
            b"IDAT" => pixels |= len != 0,
            // Empty IEND always has this CRC. Ignore any vendor trailer.
            b"IEND" => return (pixels && len == 0 && chunk[8..] == [0xae,0x42,0x60,0x82]).then_some((w,h,turn)),
            b"IHDR" => return None,
            _ => (),
        }
    }
}

fn bmp(data: &[u8]) -> Option<(u32,u32,u16)> {
    data.strip_prefix(b"BM")?;
    let word = |i| Some(u32::from_le_bytes(data.get(i..i+4)?.try_into().ok()?));
    let header = word(14)?;
    let start = word(10)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) || start < 14 + header as usize
        || word(2)? as usize != data.len() || start >= data.len() { return None; }
    let bits = word(26)?;
    if bits as u16 != 1 || !matches!(bits >> 16, 1 | 4 | 8 | 16 | 24 | 32) || !matches!(word(30)?, 0 | 3) { return None; }
    let w = word(18)?;
    let h = (word(22)? as i32).unsigned_abs();
    let stride = (u64::from(w) * u64::from(bits >> 16)).div_ceil(32) * 4;
    if stride > (data.len() - start) as u64 / u64::from(h.max(1)) { return None; }
    Some((w,h,1))
}

/// Revalidate the exact painted page after a chooser or asynchronous decode.
/// No pending cut is consumed. Only the newly allocated asset is selected, not
/// an older copy with the same pixels or an unrelated item at the same bounds.
#[derive(Clone, Copy)]
pub(crate) struct Target { scope: Scope, tag: PaintTag, edit: u64 }
impl Target {
    pub(crate) fn capture(life: &Life<impl DesktopPort>, tag: PaintTag) -> Option<Self> {
        if !life.can_toggle_panel(tag) || !life.idle_for_edit() { return None; }
        Some(Self { scope: life.scope()?, tag, edit: life.edit_cut() })
    }
    pub(crate) fn insert(self, life: &mut Life<impl DesktopPort>, picture: Picture) -> Option<Follow> {
        if life.scope() != Some(self.scope) || life.edit_cut() != self.edit || !life.can_toggle_panel(self.tag)
            || !life.paste(picture) { return None; }
        let Edit::Paste(pixels) = &life.pending()?.edit else { return None };
        Some(Follow { scope: self.scope, pixels: Arc::downgrade(pixels) })
    }
}

pub(crate) struct Follow { scope: Scope, pixels: Weak<Picture> }
impl Follow {
    pub(crate) fn select(pending: &mut Option<Self>, life: &mut Life<impl DesktopPort>, view: Visible) {
        let Some(follow) = pending.as_ref() else { return };
        if follow.scope != view.scope || follow.pixels.strong_count() == 0 { *pending = None; return; }
        if life.pending().is_some() { return; }
        let Some(frame) = life.transport().visible_frame(view) else { return };
        let selected = frame.images.iter().find(|i| Arc::as_ptr(&i.picture) == follow.pixels.as_ptr())
            .map(|i| Selection { ids: vec![i.id], bounds: i.rect, has_picture: true });
        *pending = None;
        if selected.is_some() {
            life.shape = None;
            life.eraser.selected = false;
            life.lasso.room = false;
            life.selected_ink = nightink::demo_bridge::SelectedInk::Pictures;
            life.selection_menu = Default::default();
            life.selection = selected;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn jpeg_fixture(turn: u8, width: u16, height: u16) -> Vec<u8> {
        // A single gray 8x8 block, zero DC and EOB, with big-endian EXIF.
        let mut bytes = vec![0xff, 0xd8];
        let mut segment = |marker, data: &[u8]| {
            bytes.extend([0xff, marker]);
            bytes.extend(((data.len()+2) as u16).to_be_bytes());
            bytes.extend(data);
        };
        let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
        exif.extend([turn,0,0,0,0,0,0]);
        segment(0xe1, &exif);
        segment(0xfe, b"synthetic-private-location");
        let mut quant = [1;65];
        quant[0] = 0;
        segment(0xdb, &quant);
        let [a,b] = height.to_be_bytes();
        let [c,d] = width.to_be_bytes();
        segment(0xc0, &[8,a,b,c,d,1,1,0x11,0]);
        for table in [0,0x10] {
            let mut codes = [0;18];
            codes[0] = table;
            codes[1] = 1;
            segment(0xc4, &codes);
        }
        segment(0xda, &[1,1,0,0,63,0]);
        bytes.extend([0x3f,0xff,0xd9]);
        bytes
    }

    // 3x2 RGBA (10,20,30,255), eXIf tag 6, little endian.
    pub(crate) const PNG: &[u8] = &[
        137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,3,0,0,0,2,8,6,0,0,0,157,116,102,26,
        0,0,0,26,101,88,73,102,73,73,42,0,8,0,0,0,1,0,18,1,3,0,1,0,0,0,6,0,0,0,0,0,0,0,183,72,17,41,
        0,0,0,17,73,68,65,84,120,156,99,224,18,145,251,15,195,12,200,28,0,87,89,7,99,57,131,203,69,
        0,0,0,0,73,69,78,68,174,66,96,130,
    ];

    pub(crate) fn bitmap() -> Vec<u8> {
        let mut b = vec![0;54];
        b[..2].copy_from_slice(b"BM");
        b[2] = 78;
        b[10] = 54;
        b[14] = 40;
        b[18] = 3;
        b[22] = 2;
        b[26] = 1;
        b[28] = 24;
        b.extend([30,20,10,30,20,10,30,20,10,0,0,0].repeat(2));
        b
    }

    #[test]
    fn picture_inbox_codecs_only_synthetic_bytes() {
        for (kind, bytes, bgra, expected, size) in [
            (Format::Jpeg, jpeg_fixture(6,3,2), [128,128,128,255], [128;3], (2,3)),
            (Format::Png, PNG.to_vec(), [30,20,10,255], [10,20,30], (2,3)),
            (Format::Bmp, bitmap(), [30,20,10,255], [10,20,30], (3,2)),
        ] {
            let image = Image::inspect(&bytes, kind).unwrap();
            // Headless builds verify the same fixtures, orientation and RGB contract
            // using synthetic decoder output. Only a Windows build can test WIC.
            let result = image.upright(bgra.repeat(6)).unwrap();
            assert_eq!((result.width(), result.height()), size);
            assert_eq!(result.pixels(), &[expected;6]);
            #[cfg(all(windows, feature = "nightink_demo"))]
            {
                let decoded = crate::demo_desktop::decode_fixture(&bytes, image);
                assert_eq!((decoded.width(), decoded.height()), size);
                assert_eq!(decoded.pixels(), &[expected;6]);
            }
        }
    }

    #[test]
    fn picture_jpeg_png_bmp_and_reject_every_truncation_or_wrong_kind() {
        for (format, bytes, turn) in [(Format::Jpeg, jpeg_fixture(8,3,2), 8), (Format::Png, PNG.to_vec(), 6),
            (Format::Bmp, bitmap(), 1)] {
            for i in 0..bytes.len() { assert!(Image::inspect(&bytes[..i], format).is_err()); }
            for kind in [Format::Jpeg, Format::Png, Format::Bmp] {
                assert_eq!(Image::inspect(&bytes, kind).is_ok(), kind == format);
            }
            let info = Image::inspect(&bytes, format).unwrap();
            assert_eq!(info.original, (3,2));
            assert_eq!(info.scaled, (3,2));
            assert_eq!(info.orientation, turn);
            assert!(info.upright(vec![0;23]).is_err());
            let opaque = info.upright([30,20,10,255].repeat(6)).unwrap();
            assert_eq!(opaque.pixels(), &[[10,20,30];6]);
            assert_eq!(info.upright([0,0,0,0].repeat(6)).unwrap().pixels(), &[[255;3];6]);
        }
    }

    #[test]
    fn picture_jpeg_all_exif_rotations_and_reflections() {
        for (i, expected) in [[1,2,3,4,5,6],[3,2,1,6,5,4],[6,5,4,3,2,1],[4,5,6,1,2,3],
            [1,4,2,5,3,6],[4,1,5,2,6,3],[6,3,5,2,4,1],[3,6,2,5,1,4]].into_iter().enumerate() {
            let image = Image::inspect(&jpeg_fixture(i as u8+1,3,2), Format::Jpeg).unwrap();
            let result = image.upright((1..=6).flat_map(|x| [0,0,x,255]).collect()).unwrap();
            assert_eq!((result.width(), result.height()), if i < 4 { (3,2) } else { (2,3) });
            assert_eq!(result.pixels(), expected.map(|x| [x,0,0]));
        }
    }

    #[test]
    fn picture_rejects_bad_dimensions_and_scales_before_pixel_allocation() {
        for (w,h) in [(0,1),(1,0),(16385,1),(8000,8001),(65535,65535)] {
            assert!(Image::inspect(&jpeg_fixture(1,w,h), Format::Jpeg).is_err());
        }
        for (w,h,scaled) in [(8000,6000,(3072,2304)),(4000,6000,(2048,3072)),(1,16384,(1,3072)),(120,160,(120,160))] {
            assert_eq!(Image::inspect(&jpeg_fixture(1,w,h), Format::Jpeg).unwrap().scaled, scaled);
        }
        let mut huge = PNG.to_vec();
        huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(Image::inspect(&huge, Format::Png), Err(LARGE));
        let mut damaged = bitmap();
        damaged[10] = 2;
        assert_eq!(Image::inspect(&damaged, Format::Bmp), Err(INVALID));
    }

    #[test]
    fn picture_phone_sizes_scale_inside_64_megapixel_limit() {
        for (w,h) in [(8064,6048), (8160,6120), (8000,8000)] {
            let image = Image::inspect(&jpeg_fixture(1,w,h), Format::Jpeg).unwrap();
            assert_eq!(image.scaled, (3072, if w == h { 3072 } else { 2304 }));
        }
    }

    #[test]
    fn picture_trailers_preserve_first_image_but_require_end_marker() {
        let mut first = jpeg_fixture(6,3,2);
        let expected = Image::inspect(&first, Format::Jpeg).unwrap();
        for trailer in [b"motion trailer".to_vec(), jpeg_fixture(8,2,3)] {
            let mut joined = first.clone();
            joined.extend(trailer);
            assert_eq!(Image::inspect(&joined, Format::Jpeg), Ok(expected));
        }
        first.truncate(first.len() - 2);
        first[16..18].copy_from_slice(&[0xff,0xd9]); // not an end marker inside EXIF
        assert_eq!(Image::inspect(&first, Format::Jpeg), Err(INVALID));
        let mut png = PNG.to_vec();
        png.extend(b"maker trailer");
        assert_eq!(Image::inspect(&png, Format::Png), Image::inspect(PNG, Format::Png));
        png[PNG.len()-1] ^= 1;
        assert_eq!(Image::inspect(&png, Format::Png), Err(INVALID));
    }

    #[test]
    fn picture_missing_broken_and_unknown_exif_defaults_to_upright() {
        for turn in [0,9] {
            assert_eq!(Image::inspect(&jpeg_fixture(turn,3,2), Format::Jpeg).unwrap().orientation, 1);
        }
        let mut bad = jpeg_fixture(6,3,2);
        bad[16..20].fill(0xff); // TIFF directory points outside the APP1 segment
        assert_eq!(Image::inspect(&bad, Format::Jpeg).unwrap().orientation, 1);
        let end = 4 + u16::from_be_bytes([bad[4],bad[5]]) as usize;
        bad.drain(2..end);
        assert_eq!(Image::inspect(&bad, Format::Jpeg).unwrap().orientation, 1);
        let mut png = PNG.to_vec();
        png[45..49].fill(0xff); // same out-of-range IFD in a PNG eXIf chunk
        assert_eq!(Image::inspect(&png, Format::Png).unwrap().orientation, 1);
    }
}

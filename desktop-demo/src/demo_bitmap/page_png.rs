//! Whole saved page, never the displayed bitmap or a prefix of Overview.
//! Only `preflight` runs on the event loop; all drawing is on the PDF worker.
use super::*;
use nightink::export_layout::{ExportMode, ExportPlan, PictureArea, PictureSheet};

pub(crate) const TOO_LONG: &str = "Page too long for a picture";
pub(crate) const TOO_WIDE: &str = "Page too large for a picture";
pub(crate) const EMPTY: &str = "This page is empty.";
pub(crate) const FAILED: &str = "Cannot draw this picture.";
pub(crate) const WAIT: &str = "Wait for the page to be ready and try again.";
const SIDE: usize = 65_535;
const PIXELS: usize = 16_000_000;
const STRIPE_PIXELS: usize = 2048 * 2048;

// A virtual full page: all layers project through this one viewport, even
// when the actual BGRX / marker storage holds only a few rows. Never expose
// this oversized layout to a screen Bitmap, cache or late-guide patch.
struct Grid {
    view: Viewport,
    layout: Layout,
    stripe_rows: usize,
}

impl Grid {
    fn new(area: PictureArea, dims: Size) -> Result<Self, &'static str> {
        let Size { width, height, scale } = dims;
        if !(1..=SIDE).contains(&width) || !(1..=SIDE).contains(&height)
            || width.checked_mul(height).is_none_or(|n| n > PIXELS)
        {
            return Err(FAILED);
        }
        let view = Viewport::with_offset(scale, area.left, area.top).map_err(|_| FAILED)?;
        let stride = width.checked_mul(4).ok_or(FAILED)?;
        let bytes = height.checked_mul(stride).ok_or(FAILED)?;
        let layout = Layout { w: width as u32, h: height as u32, stride, bytes, sparse_dots: false, live_marker: 0, mark_ink: false };
        Ok(Self { view, layout, stripe_rows: (STRIPE_PIXELS / width).min(2048) })
    }

    fn draw(&self, page: &PictureSheet<'_>, rows: Range<usize>, pixels: &mut Vec<u8>,
        mask: &mut Vec<CoverageWord>, budget: usize,
    ) -> Result<usize, &'static str> {
        if rows.is_empty() || rows.end > self.layout.h as usize || rows.len() > self.stripe_rows {
            return Err(FAILED);
        }
        let bytes = rows.len().checked_mul(self.layout.stride).ok_or(FAILED)?;
        overwrite_size(pixels, bytes).map_err(|_| FAILED)?;
        let markers = page.strokes.iter().any(|s| s.highlighter);
        let mask = Renderer::mask(mask, bytes, markers).map_err(|_| FAILED)?;
        let mut unused = GuideRows::default();
        let mut band = PageBand::<false> { layout: self.layout, paper: page.paper, rows,
            bytes: pixels, ink_rows: &mut unused };
        band.guides(self.view, &GuideRows {
            paper_heading: page.paper_heading_top_pt.map(f32::to_bits), ..GuideRows::default()
        });
        let cols = 0..self.layout.w as usize;
        for image in &page.images {
            // Asset zero is the derived title decoration, never stored ink or a photo.
            if image.asset == 0 && image.z == i64::MIN {
                let clear = heading_edge_clearance(page.paper.lines, self.view.scale());
                let end = (self.view.guide_y(image.rect.y1.into()) - clear - 0.5).ceil() as usize;
                band.image_before(self.view, image, cols.clone(), end);
            } else {
                band.image(self.view, image, cols.clone());
            }
        }
        band.ink(self.view, page.strokes.iter().copied(), mask, budget).map_err(|_| FAILED)
    }
}

#[derive(Clone, Copy, Debug)]
struct Size {
    width: usize,
    height: usize,
    scale: f64,
}

fn size(area: PictureArea) -> Result<Size, &'static str> {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if !(w.is_finite() && w > 0. && h.is_finite() && h > 0.) { return Err(FAILED); }
    let dimensions = |scale: f64| {
        let width = (w * scale).ceil() as usize;
        let height = (h * scale).ceil() as usize;
        (width <= SIDE && height <= SIDE && width.checked_mul(height)? <= PIXELS)
            .then_some(Size { width, height, scale })
    };
    if let Some(full) = dimensions(2.) { return Ok(full); }
    let mut best = dimensions(1.).ok_or(if w > h { TOO_WIDE } else { TOO_LONG })?;
    // Test the rounded-up dimensions, not the area of the unrounded sheet.
    let mut high = 2.;
    for _ in 0..24 {
        let mid = (best.scale + high) * 0.5;
        if let Some(fits) = dimensions(mid) { best = fits; } else { high = mid; }
    }
    Ok(best)
}

pub(crate) fn preflight(area: Option<PictureArea>) -> Result<(), &'static str> {
    size(area.ok_or(EMPTY)?).map(drop)
}

pub(crate) fn encode(plan: &ExportPlan) -> Result<Vec<u8>, &'static str> {
    if plan.pages().len() != 1 { return Err(FAILED); }
    let area = plan.picture_area().ok_or(EMPTY)?;
    let dims = size(area)?;
    let replanned;
    let long = if plan.mode() == ExportMode::Continuous {
        plan
    } else {
        replanned = plan.replan(ExportMode::Continuous).map_err(|_| FAILED)?;
        &replanned
    };
    let page = long.picture_sheet().ok_or(FAILED)?;
    let s = page.layout;
    if s.source_left_pt < area.left || s.source_top_pt < area.top
        || s.source_right_pt > area.right || s.end_y_pt > area.bottom
    {
        return Err(FAILED);
    }
    let rows = raster(page, area, dims, MAX_NATIVE_INK_WORK)?;
    png(dims.width, dims.height, &rows)
}

fn raster(page: PictureSheet<'_>, area: PictureArea, dims: Size, mut remaining: usize) -> Result<Vec<u8>, &'static str> {
    let Size { width, height, scale } = dims;
    // The interactive renderer hides patterns below four pixels per step.
    // Export must instead fail closed, never silently turn ruled paper blank.
    if page.paper.lines != Lines::Blank && f64::from(page.paper.rule_spacing_pt()) * scale < 4. {
        return Err(FAILED);
    }
    let charge = |left: &mut usize, amount: usize| spend(left, amount).map_err(|_| FAILED);
    let grid = Grid::new(area, dims)?;
    // Charge even segments outside the current stripe which don't enter
    // the row/pixel budget. Export has no additional visibility pre-scan.
    let stripes = height.div_ceil(grid.stripe_rows);
    for stroke in &page.strokes {
        charge(&mut remaining, stroke.samples.len().checked_mul(stripes).ok_or(FAILED)?)?;
    }
    for image in &page.images {
        let r = image.rect;
        let (w, h) = (f64::from(r.w()) * scale, f64::from(r.h()) * scale);
        // Never allow a tiny placement to fall between every pixel centre.
        if !(w >= 1. && h >= 1. && f64::from(r.x0) >= area.left && f64::from(r.y0) >= area.top
            && f64::from(r.x1) <= area.right && f64::from(r.y1) <= area.bottom)
        {
            return Err(FAILED);
        }
        // Include both image edges. Each global output row belongs to just one stripe.
        let columns = (w.ceil() as usize).checked_add(2).ok_or(FAILED)?;
        let rows = (h.ceil() as usize).checked_add(2).ok_or(FAILED)?;
        charge(&mut remaining, columns.checked_mul(rows).ok_or(FAILED)?)?;
    }
    let stride = width.checked_mul(3).and_then(|n| n.checked_add(1)).ok_or(FAILED)?;
    let len = stride.checked_mul(height).ok_or(FAILED)?;
    let mut rows = Vec::new();
    rows.try_reserve_exact(len).map_err(|_| FAILED)?;
    rows.resize(len, 0); // PNG filter 0 on every row.
    let mut coverage = Vec::new();
    let mut pixels = Vec::new();
    for first in (0..height).step_by(grid.stripe_rows) {
        let end = (first + grid.stripe_rows).min(height);
        let used = grid.draw(&page, first..end, &mut pixels, &mut coverage, remaining)?;
        charge(&mut remaining, used)?;
        let output = rows[first * stride..end * stride].chunks_exact_mut(stride);
        for (row, src) in output.zip(pixels.chunks_exact(grid.layout.stride)) {
            for (dst, px) in row[1..].chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                dst.copy_from_slice(&[px[2], px[1], px[0]]);
            }
        }
    }
    Ok(rows)
}

// RGB8, top-down. A single IDAT with stored DEFLATE blocks keeps time linear,
// including on noisy photos, and requires no compressor scratch or new codec.
fn png(width: usize, height: usize, rows: &[u8]) -> Result<Vec<u8>, &'static str> {
    if !(1..=SIDE).contains(&width) || !(1..=SIDE).contains(&height)
        || width.checked_mul(height).is_none_or(|n| n > PIXELS)
        || (3 * width + 1).checked_mul(height) != Some(rows.len())
    {
        return Err(FAILED);
    }
    let mut table = [0u32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 { c = (c >> 1) ^ if c & 1 == 1 { 0xedb88320 } else { 0 }; }
        *entry = c;
    }
    let crc = |out: &mut Vec<u8>, len: usize| {
        let mut sum = !0u32;
        for &b in &out[out.len() - len - 4..] {
            sum = table[(sum as u8 ^ b) as usize] ^ (sum >> 8);
        }
        out.extend((!sum).to_be_bytes());
    };
    let zlen = rows.len() + 5 * rows.len().div_ceil(SIDE) + 6;
    let mut out = Vec::new();
    out.try_reserve_exact(57 + zlen).map_err(|_| FAILED)?;
    out.extend(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR");
    out.extend((width as u32).to_be_bytes());
    out.extend((height as u32).to_be_bytes());
    out.extend([8, 2, 0, 0, 0]);
    crc(&mut out, 13);
    out.extend((zlen as u32).to_be_bytes());
    out.extend(b"IDAT\x78\x01");
    let (mut a, mut b) = (1u32, 0u32);
    let mut blocks = rows.chunks(SIDE);
    while let Some(block) = blocks.next() {
        let n = block.len() as u16;
        out.push(u8::from(blocks.len() == 0));
        out.extend(n.to_le_bytes());
        out.extend((!n).to_le_bytes());
        out.extend_from_slice(block);
        // 4096 bytes keep both Adler sums in u32 even for all 255s.
        for group in block.chunks(4096) {
            for &byte in group { a += u32::from(byte); b += a; }
            a %= 65521;
            b %= 65521;
        }
    }
    out.extend(((b << 16) | a).to_be_bytes());
    crc(&mut out, zlen);
    out.extend(b"\x00\x00\x00\x00IEND");
    crc(&mut out, 0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::export_layout::{plan, ExportDocument, ExportPageInput};
    use nightink::model::{Item, PageStyle};

    fn dot(id: Id, x: f32, y: f32, color: [u8; 3], highlighter: bool) -> Item {
        Item::ink(id, id, Stroke {
            color, width_pt: 6., highlighter, samples: vec![Sample { x, y, p: 0.5 }],
        })
    }

    fn snapshot(items: &[Item], style: &PageStyle) -> ExportPlan {
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 7, style, items }]).unwrap();
        plan(&doc, ExportMode::A4).unwrap()
    }

    fn png_boxes(count: Id) {
        // A saved v1 text item: one red X, 14 pt Arial. All boxes use the
        // same cached glyph pixels but each must land at its own position.
        let body = nightink::model::Body::Unknown {
            kind: nightink::page_edit::text::KIND, asset: None,
            data: b"\x01\0\x01\0\x0e\xff\0\0\x05Arial\x01\0X".to_vec(),
        };
        let items: Vec<_> = (0..count).map(|i| {
            let (x, y) = ((i % 16) as f32 * 32., (i / 16) as f32 * 36.);
            Item { id: i + 1, z: i + 1, bounds: Rect::new((x, y), (x + 32., y + 36.)), body: body.clone(), shape: None }
        }).collect();
        let mut style = PageStyle::default();
        style.set_lines(Lines::Blank);
        let a4 = snapshot(&items, &style);
        let bytes = encode(&a4).expect("encode all saved text boxes");
        let long = a4.replan(ExportMode::Continuous).unwrap();
        let page = long.picture_sheet().unwrap();
        assert_eq!(page.images.len(), count as usize);
        let area = long.picture_area().unwrap();
        let dims = size(area).unwrap();
        let rows = raster(page, area, dims, MAX_NATIVE_INK_WORK).unwrap();
        let stride = dims.width * 3 + 1;
        for item in &items {
            let r = item.bounds;
            let x = ((f64::from(r.x0) - area.left) * dims.scale).round() as usize;
            let y = ((f64::from(r.y0) - area.top) * dims.scale).round() as usize;
            assert!((y..y + 72).any(|row| {
                let offset = row * stride + 1 + x * 3;
                rows[offset..offset + 64 * 3].chunks_exact(3).any(|p| p == [255, 0, 0])
            }), "missing text box {}", item.id);
        }
        assert!(bytes == png(dims.width, dims.height, &rows).unwrap());
    }

    #[test]
    fn png_boxes_65_beyond_the_photo_limit() { png_boxes(65); }

    #[test]
    fn png_boxes_256_at_the_editor_limit() { png_boxes(256); }

    #[test]
    fn screen_and_png_use_the_saved_paper_between_guides() {
        let mut screen = Renderer::default();
        for lines in [Lines::Blank, Lines::Ruled, Lines::Dotted] {
            let mut style = PageStyle::decode("paper=112A5D;spacing=24");
            style.set_lines(lines);
            screen.paper = *style.look();
            screen.render(48, 48, Viewport::new(1., 0.).unwrap(), &[], None).unwrap();
            let front = screen.front().unwrap();
            assert_eq!(front.paper_rgb, [17, 42, 93]);
            let offset = 12 * front.stride() + 12 * 4;
            assert_eq!(&front.bytes()[offset..offset + 4], &[93, 42, 17, 0]);
            let plan = snapshot(&[dot(1, 60., 50., [255; 3], false)], &style);
            let area = plan.picture_area().unwrap();
            let dims = size(area).unwrap();
            let long = plan.replan(ExportMode::Continuous).unwrap();
            let rows = raster(long.picture_sheet().unwrap(), area, dims, MAX_NATIVE_INK_WORK).unwrap();
            let offset = 12 * (1 + dims.width * 3) + 1 + 12 * 3;
            assert_eq!(&rows[offset..offset + 3], &[17, 42, 93]);
            assert_eq!(encode(&plan).unwrap(), png(dims.width, dims.height, &rows).unwrap());
        }
    }

    #[test]
    fn heading398_picture_stripes_match_screen_and_keep_negative_ink() {
        let (width, height) = (380, 175);
        for dir in ["ltr", "rtl"] {
            for kind in ["blank", "ruled", "horizontal", "vertical", "grid", "dotted", "keywords", "columns", "checklist"] {
                for offset in [0, 13] {
                    let style = PageStyle::decode(&format!("dir={dir};lines={kind};spacing=24;rule_offset={offset}"));
                    let edge = style.look().start.edge();
                    let left = if dir == "rtl" { edge - width as f64 } else { edge };
                    let item = dot(1, left as f32 + 140., -30., [201, 22, 111], false);
                    let saved = snapshot(&[item], &style).replan(ExportMode::Continuous).unwrap();
                    let mut page = saved.picture_sheet().unwrap();
                    page.paper_heading_top_pt = Some(-75.);
                    let area = PictureArea { left, right: left + width as f64, top: -100., bottom: 75. };
                    let grid = Grid::new(area, Size { width, height, scale: 1. }).unwrap();
                    let mut screen = Renderer { paper: *style.look(), ..Renderer::default() };
                    screen.set_heading_top(Some(-75.));
                    screen.render(width as u32, height as u32, grid.view, &page.strokes, None).unwrap();
                    let front = screen.front().unwrap();
                    assert_eq!(front.bytes.chunks_exact(4).nth(70 * width + 140).unwrap(), [111, 22, 201, 0]);
                    let mut pixels = Vec::new();
                    let mut mask = Vec::new();
                    for rows in [0..45, 45..103, 103..height] {
                        grid.draw(&page, rows.clone(), &mut pixels, &mut mask, MAX_NATIVE_INK_WORK).unwrap();
                        let expected = &front.bytes[rows.start * front.stride()..rows.end * front.stride()];
                        assert_eq!(pixels.as_slice(), expected, "{dir} {kind} {offset} {rows:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn heading398_picture_title_image_does_not_cover_the_first_rule() {
        let style = PageStyle::decode("lines=grid;spacing=24");
        let plan = snapshot(&[dot(1, 200., 80., [1, 2, 3], false)], &style).replan(ExportMode::Continuous).unwrap();
        let mut page = plan.picture_sheet().unwrap();
        page.paper_heading_top_pt = Some(-75.);
        let area = PictureArea { left: 0., right: 320., top: -80., bottom: 100. };
        let grid = Grid::new(area, Size { width: 320, height: 180, scale: 1. }).unwrap();
        let bg = [7, 150, 122];
        let (_, image) = nightink::page_edit::text::heading_line(&Default::default(), 100., 400, bg, None).unwrap();
        page.images.push(PlacedImage { id: 7, asset: 0, z: i64::MIN,
            rect: Rect::new((60., -75.), (160., 0.)), picture: image });
        let mut pixels = Vec::new();
        grid.draw(&page, 0..180, &mut pixels, &mut Vec::new(), MAX_NATIVE_INK_WORK).unwrap();
        let at = |y: usize| pixels.chunks_exact(4).nth(y * 320 + 80).unwrap();
        assert_eq!(at(78), bgrx(bg));
        assert_eq!(at(79), bgrx(page.paper.guide_color(SCREEN_RULE)));
        assert_eq!(at(80), at(79));
    }

    #[test]
    fn screen_and_png_shift_only_the_horizontal_guide_origin() {
        let mut screen = Renderer::default();
        for lines in [Lines::Ruled, Lines::Grid, Lines::Dotted, Lines::Checklist, Lines::Keywords, Lines::Columns] {
            let mut style = PageStyle::decode("spacing=24;rule_offset=13");
            style.set_lines(lines);
            screen.paper = *style.look();
            let plan = snapshot(&[dot(1, 100., 100., [255; 3], false)], &style);
            let long = plan.replan(ExportMode::Continuous).unwrap();
            let page = long.picture_sheet().unwrap();
            let grid = Grid::new(plan.picture_area().unwrap(), Size { width: 48, height: 48, scale: 1. }).unwrap();
            let rows = draw_rows(&grid, &page, 0..48);
            screen.render(48, 48, grid.view, &[], None).unwrap();
            assert_eq!(screen.front().unwrap().bytes(), rows);
            let pixel = |x: usize, y: usize| rows.as_chunks::<4>().0[y * 48 + x];
            if lines == Lines::Dotted {
                assert_eq!(pixel(24, 13), bgrx(crate::defaults::SCREEN_DOT));
                assert_eq!(pixel(24, 24), bgrx(screen.paper.paper));
            } else {
                assert_eq!(pixel(5, 13), bgrx(SCREEN_RULE));
                assert_eq!(pixel(5, 24), bgrx(screen.paper.paper));
            }
            if lines == Lines::Grid { assert_eq!(pixel(24, 5), bgrx(SCREEN_RULE)); }
            if lines == Lines::Checklist { assert_eq!(pixel(18, 31), bgrx(crate::defaults::SCREEN_CHECK)); }
        }
    }

    // A synthetic top-down 18×18 picture. Exactly one source row or column
    // is coloured, so skipping a single texel at a seam cannot go unnoticed.
    fn stripe_picture(x: f32, y: f32, column: bool) -> PlacedImage {
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 18;
        dib[8..12].copy_from_slice(&(-18i32).to_le_bytes());
        dib[12] = 1;
        dib[14] = 32;
        for row in 0..18 {
            for col in 0..18 {
                let index = if column { col } else { row };
                dib.extend(if index == 11 { [91, 11, 201, 0] } else { [0; 4] });
            }
        }
        PlacedImage { id: 8, asset: 8, z: 8, rect: Rect::new((x, y), (x + 16., y + 16.)),
            picture: nightink::image_asset::parse_dib(&dib).unwrap().into() }
    }

    fn draw_rows(grid: &Grid, page: &PictureSheet<'_>, range: Range<usize>) -> Vec<u8> {
        let mut bytes = Vec::new();
        grid.draw(page, range, &mut bytes, &mut Vec::new(), MAX_NATIVE_INK_WORK).unwrap();
        bytes
    }

    #[test]
    fn b33_png_one_to_one_row_at_10240_and_thin_rule_ties() {
        let mut style = PageStyle::default();
        style.set_lines(Lines::Ruled);
        style.set_spacing(24.);
        let ink = Item::ink(1, 1, Stroke { color: [9; 3], width_pt: 2., highlighter: false,
            samples: vec![Sample { x: 1262.25, y: 9962.5, p: 0.5 }] });
        let plan = snapshot(&[ink], &style);
        let area = plan.picture_area().unwrap();
        assert_eq!((area.left, area.top, area.right, area.bottom), (0., 0., 1264., 10000.));
        let dims = size(area).unwrap();
        assert_eq!((dims.width, dims.height, dims.scale), (1422, 11250, 1.125));
        let long = plan.replan(ExportMode::Continuous).unwrap();
        let mut page = long.picture_sheet().unwrap();
        page.images.push(stripe_picture(16., 9092., false));
        let grid = Grid::new(area, dims).unwrap();
        assert_eq!(grid.stripe_rows, 2048);
        // Request just the adjacent rows, not a 16-megapixel test allocation.
        for (row, expected) in [(10238, [0; 3]), (10239, [201, 11, 91]), (10240, [0; 3])] {
            let bytes = draw_rows(&grid, &page, row..row + 1);
            assert_eq!(bytes.as_chunks::<4>().0[21], bgrx(expected));
        }
        let rules = draw_rows(&grid, &page, 161..163);
        for line in rules.chunks_exact(grid.layout.stride) {
            assert_eq!(line.as_chunks::<4>().0[7], bgrx(SCREEN_RULE));
        }
    }

    #[test]
    fn b33_png_one_to_one_column_at_10240_with_negative_origin() {
        let area = PictureArea { left: -64., top: -32., right: 9936., bottom: 1232. };
        let dims = size(area).unwrap();
        assert_eq!((dims.width, dims.height, dims.scale), (11250, 1422, 1.125));
        let plan = snapshot(&[dot(1, 0., 0., [0; 3], false)], &PageStyle::default());
        let long = plan.replan(ExportMode::Continuous).unwrap();
        let mut page = long.picture_sheet().unwrap();
        page.images.push(stripe_picture(9092. - 64., 16. - 32., true));
        let grid = Grid::new(area, dims).unwrap();
        let bytes = draw_rows(&grid, &page, 21..22);
        let pixels = bytes.as_chunks::<4>().0;
        assert_eq!(pixels[10238], bgrx([0; 3]));
        assert_eq!(pixels[10239], bgrx([201, 11, 91]));
        assert_eq!(pixels[10240], bgrx([0; 3]));
    }

    #[test]
    fn b33_png_split_stripes_equal_one_whole_frame_for_every_layer() {
        let area = PictureArea { left: -16., top: -32., right: 176., bottom: 112. };
        let dims = Size { width: 216, height: 162, scale: 1.125 };
        let grid = Grid::new(area, dims).unwrap();
        let crossing = |id, x, color, highlighter| Item::ink(id, id, Stroke {
            samples: [-8., 65., 42., 104.].map(|y| Sample { x, y, p: 0.5 }).to_vec(),
            width_pt: 6., color, highlighter,
        });
        let items = [crossing(1, 16., [8, 10, 12], false), crossing(2, 80., [200, 140, 120], true)];
        for lines in [Lines::Grid, Lines::Dotted, Lines::Checklist] {
            let mut style = PageStyle::default();
            style.set_lines(lines);
            style.set_spacing(24.);
            style.set_margin(false);
            let plan = snapshot(&items, &style);
            let long = plan.replan(ExportMode::Continuous).unwrap();
            let mut page = long.picture_sheet().unwrap();
            page.images.push(stripe_picture(102., 2., false));
            let whole = draw_rows(&grid, &page, 0..dims.height);
            let pixels = whole.as_chunks::<4>().0;
            assert_eq!(pixels[66 * dims.width + 36], bgrx([8, 10, 12]));
            if lines == Lines::Grid {
                assert_eq!(pixels[66 * dims.width + 108], bgrx([90, 63, 54]));
            }
            for first in (0..dims.height).step_by(7) {
                let end = (first + 7).min(dims.height);
                let slice = draw_rows(&grid, &page, first..end);
                assert_eq!(slice, whole[first * grid.layout.stride..end * grid.layout.stride]);
            }
        }
    }

    #[test]
    fn b33_png_odd_width_reused_marker_mask_matches_whole_dotted_frame() {
        let area = PictureArea { left: 0., top: 0., right: 65., bottom: 4111. };
        let dims = Size { width: 65, height: 4111, scale: 1. };
        let grid = Grid::new(area, dims).unwrap();
        assert_eq!(grid.stripe_rows, 2048);
        // Only the test oracle takes all 267,215 pixels in one pass.
        assert!(dims.width * dims.height <= STRIPE_PIXELS);
        let whole_grid = Grid { stripe_rows: dims.height, ..Grid::new(area, dims).unwrap() };
        let mut style = PageStyle::default();
        style.set_lines(Lines::Dotted);
        style.set_spacing(24.);
        let marker = |id, x, color| Item::ink(id, id, Stroke {
            samples: [6.5, 4105.5].map(|y| Sample { x, y, p: 0.5 }).to_vec(),
            width_pt: 6., color, highlighter: true,
        });
        let mut scratch = Vec::new();
        let mut mask = Vec::new();
        // Move the overlap on pass two; old coverage must become plain paper.
        for x in [8usize, 40] {
            let mut items = vec![marker(1, x as f32 + 0.5, [200, 140, 120]),
                marker(2, x as f32 + 4.5, [80, 160, 220])];
            // Clip the first pass's dot at both edges, down to bit 14 of the last word.
            if x == 8 { items.push(dot(3, 64.5, 4110.5, [200, 140, 120], true)); }
            let long = snapshot(&items, &style).replan(ExportMode::Continuous).unwrap();
            let page = long.picture_sheet().unwrap();
            let whole = draw_rows(&whole_grid, &page, 0..dims.height);
            let pixels = whole.as_chunks::<4>().0;
            let at = |col: usize, row: usize| pixels[row * dims.width + col];
            let paper = bgrx([0; 3]);
            assert_eq!(at(64, 4110), if x == 8 { bgrx([90, 63, 54]) } else { paper });
            for y in [2047, 2048, 4095, 4096, 4105] {
                assert_ne!(at(x, y), at(x + 4, y));
                assert_eq!(at(x + 2, y), bgrx([86, 107, 129]));
                assert_eq!(at(50 - x, y), paper);
            }
            assert!((4102..4107).any(|y| (22..27).any(|col| at(col, y) != paper)));
            for rows in [0..2048, 2048..4096, 4096..4111] {
                let expected = &whole[rows.start * grid.layout.stride..rows.end * grid.layout.stride];
                grid.draw(&page, rows, &mut scratch, &mut mask, MAX_NATIVE_INK_WORK).unwrap();
                assert_eq!(scratch.as_slice(), expected);
            }
        }
    }

    #[test]
    fn b33_png_admission_never_shrinks_below_one_or_truncates() {
        let fits = |w, h| size(PictureArea { left: 0., top: 0., right: w, bottom: h });
        assert_eq!(fits(400., 800.).unwrap().scale, 2.);
        assert_eq!(fits(4000., 4000.).unwrap().scale, 1.);
        assert_eq!(fits(4000., 4000.001).unwrap_err(), TOO_LONG);
        assert_eq!(fits(65_535., 72.).unwrap().width, 65_535);
        assert_eq!(fits(65_535.001, 72.).unwrap_err(), TOO_WIDE);
        assert_eq!(fits(72., 65_536.).unwrap_err(), TOO_LONG);
        assert_eq!(fits(f64::NAN, 1.).unwrap_err(), FAILED);
        let style = PageStyle::default();
        assert_eq!(preflight(snapshot(&[], &style).picture_area()), Err(EMPTY));
        for (x, y, why) in [(12., 50_000., TOO_LONG), (-70_000., 4., TOO_WIDE)] {
            let page = snapshot(&[dot(1, x, y, [0; 3], false)], &style);
            assert_eq!(preflight(page.picture_area()), Err(why));
            assert_eq!(encode(&page).unwrap_err(), why);
        }
        let long = snapshot(&[dot(1, 23., 20_000., [0; 3], false)], &style);
        let d = size(long.picture_area().unwrap()).unwrap();
        assert!(d.scale >= 1. && d.scale < 2. && d.height > 20_000 && d.width * d.height <= PIXELS);
    }

    #[test]
    fn b33_png_unrepresentable_paper_or_brush_is_not_silently_removed() {
        let mut style = PageStyle::default();
        style.set_spacing(2.);
        style.set_lines(Lines::Dotted);
        let page = snapshot(&[dot(1, 23., 20_000., [0; 3], false)], &style);
        assert_eq!(encode(&page).unwrap_err(), FAILED);
        let stroke = Stroke { color: [14; 3], width_pt: 300., highlighter: true,
            samples: vec![Sample { x: 200., y: 200., p: 0.5 }] };
        let page = snapshot(&[Item::ink(1, 1, stroke)], &PageStyle::default());
        assert_eq!(encode(&page).unwrap_err(), FAILED);
    }

    #[test]
    fn b33_png_both_signed_edges_rtl_rules_and_tile_seams_survive() {
        let mut style = PageStyle::decode("dir=rtl;edge=300;size=120x180");
        style.set_lines(Lines::Ruled);
        style.set_spacing(24.);
        let items = [dot(1, -24., -30., [11, 12, 13], false), dot(2, 311., 1100., [17, 18, 19], false),
            dot(3, 140., 989., [0, 79, 139], false)];
        let plan = snapshot(&items, &style);
        assert!(plan.sheets().len() > 1);
        let before = nightink::export_pdf::encode_pdf(&plan).unwrap();
        let area = plan.picture_area().unwrap();
        assert!(area.left < -27. && area.top < -33. && area.right > 314. && area.bottom >= 1139.);
        let dims = size(area).unwrap();
        let long = plan.replan(ExportMode::Continuous).unwrap();
        let sheet = long.picture_sheet().unwrap();
        assert!(sheet.paper.start.right());
        let rows = raster(sheet, area, dims, MAX_NATIVE_INK_WORK).unwrap();
        let at = |x: f64, y: f64| {
            let col = ((x - area.left) * dims.scale).floor() as usize;
            let row = ((y - area.top) * dims.scale).floor() as usize;
            let n = row * (1 + dims.width * 3) + 1 + col * 3;
            [rows[n], rows[n + 1], rows[n + 2]]
        };
        assert_eq!(at(-24., -30.), [11, 12, 13]);
        assert_eq!(at(311., 1100.), [17, 18, 19]);
        assert_eq!(at(140., 989.), [0, 79, 139]);
        assert_eq!(at(140., 24.), SCREEN_RULE);
        assert_eq!(at(140., 34.), [0; 3]);
        assert!(!rows.chunks_exact(1 + dims.width * 3).any(|r| r[1..].chunks_exact(3).any(|p| p == PDF_END_COLOR)));
        assert_eq!(encode(&plan).unwrap(), png(dims.width, dims.height, &rows).unwrap());
        assert_eq!(plan.mode(), ExportMode::A4);
        assert_eq!(before, nightink::export_pdf::encode_pdf(&plan).unwrap());
        assert_eq!(raster(long.picture_sheet().unwrap(), area, dims, 4).unwrap_err(), FAILED);
    }

    #[test]
    fn live_and_committed_bgrx_match_stored_rgb_in_png_rows() {
        let colors: Vec<_> = nightink::defaults::PENS.iter().map(|p| p.color).chain([
            [237, 235, 233], [117, 191, 255], [255, 102, 227], [32, 31, 30],
            [0, 79, 138], [0, 79, 140], [18, 52, 86],
        ]).collect();
        let x = |i: usize| 6 + 12 * i;
        // Give the black pen a contrasting underlay so missing ink cannot pass.
        let mut items = vec![dot(1, x(8) as f32 + 0.5, 8.5, [255; 3], false)];
        items.extend(colors.iter().enumerate().map(|(i, &color)| {
            dot(i as Id + 2, x(i) as f32 + 0.5, 8.5, color, false)
        }));
        let strokes: Vec<_> = items.iter().map(|item| item.stroke().unwrap()).collect();
        let dims = Size { width: 12 * colors.len(), height: 16, scale: 1. };
        let area = PictureArea { left: 0., top: 0., right: dims.width as f64, bottom: 16. };
        let mut style = PageStyle::default();
        style.set_lines(Lines::Blank);
        let plan = snapshot(&items, &style).replan(ExportMode::Continuous).unwrap();
        let rows = raster(plan.picture_sheet().unwrap(), area, dims, MAX_NATIVE_INK_WORK).unwrap();
        let view = Viewport::new(1., 0.).unwrap();
        let mut screen = Renderer::default();
        let pixel = |screen: &Renderer, i: usize| {
            let frame = screen.front().unwrap();
            let offset = 8 * frame.stride() + x(i) * 4;
            <[u8; 4]>::try_from(&frame.bytes()[offset..offset + 4]).unwrap()
        };
        for (i, &[r, g, b]) in colors.iter().enumerate() {
            screen.render(dims.width as u32, 16, view, &strokes[..i + 1], Some(strokes[i + 1])).unwrap();
            assert_eq!(pixel(&screen, i), [b, g, r, 0]);
            if i == 7 { assert_eq!(pixel(&screen, 8), [255, 255, 255, 0]); }
        }
        screen.render(dims.width as u32, 16, view, &strokes, None).unwrap();
        for (i, &[r, g, b]) in colors.iter().enumerate() {
            assert_eq!(pixel(&screen, i), [b, g, r, 0]);
            let offset = 8 * (1 + dims.width * 3) + 1 + x(i) * 3;
            assert_eq!(&rows[offset..offset + 3], &[r, g, b]);
        }
    }

    #[test]
    fn b33_png_marker_blends_once_over_picture_and_below_pen() {
        let mut style = PageStyle::default();
        style.set_lines(Lines::Blank);
        let mut marker = dot(2, 50., 50., [200, 140, 120], true);
        if let nightink::model::Body::Ink(s) = &mut marker.body { s.samples.resize(4, s.samples[0]); }
        let page = snapshot(&[marker, dot(1, 70., 50., [7, 8, 9], false)], &style);
        let long = page.replan(ExportMode::Continuous).unwrap();
        let area = page.picture_area().unwrap();
        let dims = size(area).unwrap();
        let mut sheet = long.picture_sheet().unwrap();
        let mut rgb = [0u8; 44];
        rgb[0] = 40; rgb[4] = 1; rgb[8] = 1; rgb[12] = 1; rgb[14] = 32;
        rgb[40..43].copy_from_slice(&[20, 40, 80]);
        sheet.images.push(PlacedImage { id: 11, z: 12, asset: 5, rect: Rect::new((10., 10.), (90., 60.)),
            picture: nightink::image_asset::parse_dib(&rgb).unwrap().into() });
        let rows = raster(sheet, area, dims, MAX_NATIVE_INK_WORK).unwrap();
        let at = |x: usize| { let n = 100 * (1 + 3 * dims.width) + 1 + 6 * x; [rows[n], rows[n + 1], rows[n + 2]] };
        assert_eq!(at(35), [80, 40, 20]);
        assert_eq!(at(50), [134, 85, 65]);
        assert_eq!(at(70), [7, 8, 9]);
    }

    #[test]
    fn b33_png_rgb_framing_crc_and_stored_zlib_boundaries() {
        let one = png(1, 1, &[0, 12, 34, 56]).unwrap();
        assert_eq!(&one[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&one[29..33], &[0x90, 0x77, 0x53, 0xde]);
        assert_eq!(&one[41..52], &[120, 1, 1, 4, 0, 251, 255, 0, 12, 34, 56]);
        assert!(one.ends_with(b"IEND\xaeB`\x82"));
        let mut rows = vec![255; 301 * 255];
        for row in rows.chunks_exact_mut(301) { row[0] = 0; }
        let bytes = png(100, 255, &rows).unwrap();
        assert_eq!(&bytes[43..48], &[0, 255, 255, 0, 0]);
        assert_eq!(bytes[48 + SIDE], 1);
        assert_eq!(&bytes[48..48 + SIDE], &rows[..SIDE]);
        assert_eq!(&bytes[53 + SIDE..bytes.len() - 20], &rows[SIDE..]);
        let (a, b) = rows.iter().fold((1u32, 0u32), |(a, b), &x| {
            let a = (a + u32::from(x)) % 65521;
            (a, (b + a) % 65521)
        });
        assert_eq!(&bytes[bytes.len() - 20..bytes.len() - 16], &((b << 16) | a).to_be_bytes());
        assert!(png(1, 2, &[0; 4]).is_err());
    }
}

//! A tiny BGRX patch for Surface::patch. No frame raster, database, image decode,
//! window handle or mutable page crosses onto this worker. The UI never joins it.
use super::Window;
use crate::demo_view::SheetMap;
use nightink::model::HIGHLIGHT_ALPHA;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};
use std::time::{Duration, Instant};

// Limits are independent of PDF's snapshot limits. Budget the *whole batch*,
// including marker coverage, and also cap per-sheet geometry and pixel visits.
const BATCH_BYTES: usize = 4 * 1024 * 1024;
const MAX_PIXELS: usize = 128 * 1024;
const MAX_STROKES: usize = 8192;
const MAX_WORK: usize = 300_000;
const MARKER: u16 = (HIGHLIGHT_ALPHA * 100. + 0.5) as u16;

#[derive(Clone)]
pub(crate) struct Patch(Arc<Vec<u8>>);
impl PartialEq for Patch {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Patch {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

pub(super) struct Batch {
    pub window: Window,
    tiles: Vec<Option<Patch>>,
}
impl Batch {
    pub fn empty(window: Window) -> Self {
        Self { window, tiles: vec![] }
    }
    #[cfg(test)]
    pub fn pixel_capacity(&self) -> usize {
        self.tiles.iter().flatten().map(|p| p.0.capacity()).sum()
    }
    pub fn tile(&self, index: usize) -> Option<Patch> {
        self.tiles.get(index.checked_sub(self.window.first)?)?.clone()
    }
}

pub(super) struct Job {
    pub window: Window,
    cancel: Arc<AtomicBool>,
    ready: Arc<OnceLock<Batch>>,
    worker: std::thread::JoinHandle<()>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl Job {
    pub fn start(map: SheetMap, window: Window) -> Option<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(OnceLock::new());
        let (stop, reply) = (cancel.clone(), ready.clone());
        let worker = std::thread::Builder::new()
            .name("overview".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let batch = render(&map, window, &stop);
                if !stop.load(Ordering::Relaxed) {
                    let _ = reply.set(batch);
                }
            })
            .ok()?;
        Some(Self { window, cancel, ready, worker })
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn finished(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn take(&mut self) -> Option<Batch> {
        if self.cancel.load(Ordering::Relaxed) {
            return None;
        }
        Some(Arc::get_mut(&mut self.ready)?.take().unwrap_or_else(|| Batch::empty(self.window)))
    }
}

pub(super) fn render(map: &SheetMap, window: Window, stop: &AtomicBool) -> Batch {
    let mut batch = Batch::empty(window);
    let (w, h) = (window.w, window.h);
    let pixels = w.saturating_mul(h);
    if !(1..=MAX_PIXELS).contains(&pixels) {
        return batch;
    }
    let mut remaining = BATCH_BYTES - 2 * pixels;
    let end = Instant::now() + Duration::from_millis(120);
    for i in window.first..window.end {
        if stop.load(Ordering::Relaxed) || Instant::now() >= end || 4 * pixels > remaining {
            break;
        }
        let tile = draw(map, i, w, h, stop, end.min(Instant::now() + Duration::from_millis(25)));
        if tile.is_some() {
            remaining -= 4 * pixels;
        }
        batch.tiles.push(tile);
    }
    batch
}

fn draw(map: &SheetMap, index: usize, w: usize, h: usize, stop: &AtomicBool, end: Instant) -> Option<Patch> {
    let sheet = map.read(index)?;
    let (layout, strokes) = sheet.parts();
    if strokes.size_hint().0 > MAX_STROKES {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(w * h * 4).ok()?;
    // Overview tiles are intentionally unruled at every zoom. Keep that
    // existing plain paper for the heading as well as the rest of the sheet.
    let [r, g, b] = map.paper_rgb();
    for _ in 0..w * h {
        bytes.extend_from_slice(&[b, g, r, 0]);
    }
    let mut budget = MAX_WORK;
    let active = || !stop.load(Ordering::Relaxed) && Instant::now() < end;
    // A compact strip may have less than A4 height. Fit the complete
    // sheet once, keeping pictures and ink in the same coordinate system.
    let scale = (w as f64 / layout.width_pt).min(h as f64 / layout.height_pt);
    let left = (w as f64 - layout.width_pt * scale).max(0.) / 2.;
    let top = (h as f64 - layout.height_pt * scale).max(0.) / 2.;
    let point = |x: f32, y: f32| {
        let (x, y) = layout.to_sheet_pt(x.into(), y.into());
        ((left + x * scale).floor() as i32, (top + y * scale).floor() as i32)
    };
    for (rect, picture) in sheet.pictures() {
        if !active() {
            return None;
        }
        let p = picture?;
        let (x0, y0) = point(rect.x0, rect.y0);
        let (x1, y1) = point(rect.x1, rect.y1);
        let (dx, dy) = ((x1 - x0).max(1), (y1 - y0).max(1));
        budget = budget.checked_sub(1 + (dx * dy) as usize)?;
        for y in y0.max(0)..(y0 + dy).min(h as i32) {
            if !active() {
                return None;
            }
            let row = (y - y0) as usize * p.height() / dy as usize;
            for x in x0.max(0)..(x0 + dx).min(w as i32) {
                let col = (x - x0) as usize * p.width() / dx as usize;
                let index = row * p.width() + col;
                let [r, g, b] = *p.pixels().get(index)?;
                let offset = (y as usize * w + x as usize) * 4;
                let dst = &mut bytes[offset..offset + 3];
                let src = [b, g, r];
                let a = p.alpha().map_or(255, |mask| u32::from(mask[index]));
                match a {
                    0 => {},
                    255 => dst.copy_from_slice(&src),
                    _ => for (d, s) in dst.iter_mut().zip(src) {
                        *d = ((u32::from(s) * a + u32::from(*d) * (255 - a) + 127) / 255) as u8;
                    },
                }
            }
        }
    }
    let mut marks = Vec::<u16>::new();
    for marker in [true, false] {
        for (i, s) in sheet.parts().1.enumerate() {
            if i >= MAX_STROKES || !active() {
                return None;
            }
            if s.highlighter != marker {
                continue;
            }
            if marker && marks.is_empty() {
                marks.try_reserve_exact(w * h).ok()?;
                marks.resize(w * h, 0);
            }
            let [r, g, b] = s.color;
            let diameter = (s.width_pt as f64 * scale * layout.scale).round().clamp(1., 6.) as i32;
            let first = s.samples.first()?;
            let mut last = point(first.x, first.y);
            // Sample the centreline at most 128 times, keeping both ends. Dots
            // and repeated projected points still leave a minimum one-pixel mark.
            let step = s.samples.len().div_ceil(128);
            for chunk in s.samples.chunks(step) {
                if !active() {
                    return None;
                }
                let p = chunk.last()?;
                let next = point(p.x, p.y);
                let (dx, dy) = (next.0 - last.0, next.1 - last.1);
                let steps = dx.abs().max(dy.abs());
                budget = budget.checked_sub(((steps + 1) * diameter * diameter) as usize)?;
                for t in 0..=steps {
                    let x = last.0 + dx * t / steps.max(1) - diameter / 2;
                    let y = last.1 + dy * t / steps.max(1) - diameter / 2;
                    for row in y.max(0)..(y + diameter).min(h as i32) {
                        for col in x.max(0)..(x + diameter).min(w as i32) {
                            let off = row as usize * w + col as usize;
                            let dst = &mut bytes[4 * off..4 * off + 3];
                            if marker {
                                if marks[off] == (i + 1) as u16 {
                                    continue;
                                }
                                marks[off] = (i + 1) as u16;
                                for (v, c) in dst.iter_mut().zip([b, g, r]) {
                                    *v = ((u16::from(*v) * (100 - MARKER) + u16::from(c) * MARKER + 50) / 100) as u8;
                                }
                            } else {
                                dst.copy_from_slice(&[b, g, r]);
                            }
                        }
                    }
                }
                last = next;
            }
        }
    }
    active().then(|| Patch(Arc::new(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
    use nightink::ink::{Sample, Stroke};
    use nightink::model::{Item, PageStyle};

    #[test]
    fn heading398_overview_remains_unruled_on_negative_and_positive_paper() {
        let ink = [Item::ink(1, 1, Stroke { color: [231, 40, 19], width_pt: 16., highlighter: false,
            samples: vec![Sample { x: 200., y: -50., p: 1. }, Sample { x: 230., y: 80., p: 1. }] })];
        let stop = AtomicBool::new(false);
        let mut baseline: Option<Patch> = None;
        for kind in ["blank", "ruled", "horizontal", "vertical", "grid", "dotted", "keywords", "columns", "checklist"] {
            let style = PageStyle::decode(&format!("canvas=infinite;lines={kind};rule_offset=13;paper=112A5D"));
            let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 4, style: &style, items: &ink }]).unwrap();
            let plan = Arc::new(plan(&doc, ExportMode::A4).unwrap());
            let map = SheetMap::from_plan(&plan).unwrap();
            assert!(map.top(0).unwrap() < 0.);
            let tile = draw(&map, 0, 100, 145, &stop, Instant::now() + Duration::from_secs(1)).unwrap();
            assert!(tile.bytes().chunks_exact(4).any(|p| p == [19, 40, 231, 0]));
            assert!(tile.bytes().chunks_exact(4).any(|p| p == [93, 42, 17, 0]));
            if let Some(first) = &baseline { assert_eq!(tile.bytes(), first.bytes(), "{kind}"); }
            else { baseline = Some(tile); }
        }
    }
}

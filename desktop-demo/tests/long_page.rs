//! Synthetic SQLite + CPU only. No drawing or input. In desktop-demo:
//! cargo test --offline --locked --release --test long_page -- --ignored --nocapture --test-threads=1
//! Times are elapsed, including SQLite/owner waits; not pen latency or rendering throughput.
use nightink::demo_bridge::{launch, Bridge, ExitCause, OwnerExit, Quit, Update, ViewSpec};
use nightink::demo_view::Viewport;
use nightink::editor::{CloseOutcome, ContactPhase, Editor};
use nightink::ink::{Sample, Stroke};
use nightink::model::{encode_body, Id, Item};
use nightink::page_edit::PageEdit;
use nightink::sqlite::Db;
use nightink::store::{Op, Store};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn close(editor: Editor) {
    assert!(matches!(editor.close(500), CloseOutcome::Closed(r) if r.clean()));
}

#[derive(Clone, Copy, Debug)]
enum Layout {
    Long,
    Dense,
}
impl Layout {
    fn origin(self, i: usize) -> (f32, f32) {
        let (cols, dx, dy) = match self {
            Self::Long => (10, 52., 32.),
            Self::Dense => (32, 18., 12.),
        };
        (20. + (i % cols) as f32 * dx, 48. + (i / cols) as f32 * dy)
    }

    // Variable lengths, pressure, loops, dots and occasional broad highlights. Keep
    // the dense page within the actual frame budgets, not 50k strokes on one pixel.
    fn handwriting(self, i: usize) -> Stroke {
        let (x, y) = self.origin(i);
        let highlighter = i % 47 == 13;
        let n = if i % 19 == 11 { 1 } else { 14 + (i * 13) % 39 };
        let width = match self {
            Self::Long => 18. + (i % 22) as f32,
            Self::Dense => 8. + (i % 7) as f32,
        };
        let samples = (0..n)
            .map(|k| {
                let t = k as f32 / (n - 1).max(1) as f32;
                let phase = (2. + (i % 5) as f32) * t * std::f32::consts::PI;
                Sample {
                    x: x + width * t + 1.6 * (phase * 2.).sin(),
                    y: y + if highlighter { t } else { 3.8 * phase.sin() },
                    p: 0.25 + 0.45 * (t * std::f32::consts::PI).sin() + 0.12 * phase.cos(),
                }
            })
            .collect();
        Stroke {
            samples,
            color: if highlighter {
                [255, 215, 72]
            } else {
                [24, 42, 80 + (i % 4) as u8 * 40]
            },
            highlighter,
            width_pt: if highlighter {
                6.
            } else {
                1. + 0.25 * (i % 4) as f32
            },
        }
    }
}

fn seed(path: &Path, layout: Layout, count: usize) -> (Id, Id) {
    let editor = Editor::open(path, 0).unwrap();
    let page = editor.page_id().unwrap();
    close(editor);
    let (store, contents) = Store::open(path, || {}).unwrap();
    let first = contents.next_id;
    for from in (0..count).step_by(512) {
        store.save(
            (from..count.min(from + 512))
                .map(|i| Op::PutItem {
                    page,
                    item: Arc::new(Item::ink(
                        first + i as Id,
                        i as i64 + 1,
                        layout.handwriting(i),
                    )),
                })
                .collect(),
        );
        assert!(store.flush());
    }
    assert!(store.close().is_ok());
    (page, first)
}

fn next(bridge: &mut Bridge) -> Update {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match bridge.poll() {
            Update::Idle => {
                assert!(Instant::now() < deadline, "owner reply timeout");
                std::thread::yield_now();
            }
            reply => return reply,
        }
    }
}

fn query(bridge: &mut Bridge, scale: f64, y: f64) -> Duration {
    let start = Instant::now();
    let tag = bridge
        .want_view(ViewSpec {
            viewport: Viewport::new(scale, y).unwrap(),
            width: 1200,
            height: 900,
        })
        .unwrap();
    bridge.try_snapshot(1).unwrap();
    assert!(matches!(next(bridge), Update::FrameReady(t) if t == tag));
    start.elapsed()
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1e6
}

fn verify(path: &Path, layout: Layout, page: Id, first: Id, count: usize, added: Item) -> Duration {
    let start = Instant::now();
    let editor = Editor::open(path, 400).unwrap();
    let reopen = start.elapsed();
    assert_eq!(editor.page_id(), Some(page));
    let ink = editor.ink();
    assert_eq!(ink.len(), count + 1);
    let db = Db::open_existing(path).unwrap();
    let mut rows = db
        .prepare("SELECT page,id,z,kind,data FROM item ORDER BY z,id")
        .unwrap();
    let original =
        (0..count).map(|i| Item::ink(first + i as Id, i as i64 + 1, layout.handwriting(i)));
    for (actual, expected) in ink.iter().zip(original.chain([added])) {
        assert_eq!((actual.id, actual.z), (expected.id, expected.z));
        assert_eq!(actual.stroke, expected.stroke().unwrap());
        assert!(rows.next().unwrap());
        let (kind, data) = encode_body(&expected.body);
        assert_eq!(
            (rows.int(0), rows.int(1), rows.int(2), rows.int(3)),
            (page, expected.id, expected.z, kind)
        );
        assert_eq!(rows.blob(4), data);
    }
    assert!(!rows.next().unwrap());
    drop(rows);
    drop(db);
    close(editor);
    reopen
}

fn exercise(layout: Layout, count: usize, repeats: usize) {
    let dir = std::env::temp_dir().join(format!(
        "nightink-long-{}-{layout:?}-{count}",
        std::process::id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let temp = Temp(dir);
    let path = temp.0.join("synthetic.db");
    let (page, first) = seed(&path, layout, count);

    // The production portable owner prepares frames. Time through FrameReady, not
    // optional PDF guide completion. Keep this separate from direct editor timings.
    let start = Instant::now();
    let (mut bridge, owner) = launch(path.clone(), 1).unwrap();
    assert!(matches!(next(&mut bridge), Update::Open(Ok(_))));
    let open = start.elapsed();
    let frame = query(&mut bridge, 2., 0.);
    let first_frame = bridge.frame().unwrap();
    let visible = first_frame.ink.len();
    assert_eq!(visible == 0, count == 0);
    let right = layout.origin(3).0 - 2.;
    let polygon = [(16., 42.), (right, 42.), (right, 54.), (16., 54.)];
    let ids: Vec<_> = (first..first + count.min(3) as Id).collect();
    let lasso = median(
        (0..repeats)
            .map(|_| {
                let start = Instant::now();
                let selected = first_frame.lasso(&polygon);
                let elapsed = start.elapsed();
                assert_eq!(selected.map(|s| s.ids).unwrap_or_default(), ids);
                elapsed
            })
            .collect(),
    );
    let mut pan = Vec::new();
    let mut zoom = Vec::new();
    for i in 0..repeats {
        let y = f64::from(layout.origin(i * count / repeats).1) - 24.;
        pan.push(query(&mut bridge, 2., y));
        zoom.push(query(&mut bridge, 3., y));
        assert_eq!(bridge.frame().unwrap().ink.is_empty(), count == 0);
        query(&mut bridge, 2., y); // restore scale before next pan
    }
    bridge.try_close(2).unwrap();
    assert!(matches!(next(&mut bridge), Update::Quit(Quit::Clean)));
    assert!(matches!(owner.join().unwrap(), OwnerExit::Closed {
        cause: ExitCause::RequestedClose, recovery, contact: None,
    } if recovery.clean()));

    let mut editor = Editor::open(&path, 3).unwrap();
    let reserve = median(
        (0..63)
            .map(|i| {
                let start = Instant::now();
                let token = editor.reserve_contact(i, 4).unwrap();
                let elapsed = start.elapsed();
                assert_eq!(token.z(), count as i64 + 1);
                editor.discard_contact(token).unwrap();
                elapsed
            })
            .collect(),
    );
    let remember = if ids.is_empty() {
        None
    } else {
        Some(median(
            (0..repeats)
                .map(|_| {
                    let action = PageEdit::Remember { ids: ids.clone() };
                    let start = Instant::now();
                    assert!(!editor.page_edit(action, 5, |_| unreachable!()).unwrap().0);
                    start.elapsed()
                })
                .collect(),
        ))
    };
    // Save and erase just one mark in the top margin. Leave the final one on disk.
    let mut mark = layout.handwriting(5);
    for p in &mut mark.samples {
        p.y -= 32.;
    }
    let hit = mark.samples[0];
    let mut save = Vec::new();
    let mut erase = Vec::new();
    let mut added = None;
    for i in 0..=repeats {
        let now = 6 + i as i64;
        let token = editor.reserve_contact(100 + i as u64, now).unwrap();
        assert_eq!(token.z(), count as i64 + 1);
        let stroke = mark.clone();
        let start = Instant::now();
        editor.accept_stroke(token, stroke, now).unwrap();
        assert_eq!(
            editor.flush(now).contact.unwrap().phase,
            ContactPhase::Durable
        );
        if i == repeats {
            added = Some(Item::ink(token.id(), token.z(), mark));
            break;
        }
        save.push(start.elapsed());
        let action = PageEdit::Erase {
            path: vec![(hit.x, hit.y)],
            radius_pt: 1.,
            whole: true,
        };
        let start = Instant::now();
        assert!(
            editor
                .page_edit(action, now, |preview| {
                    preview.items.len() == count && !preview.items.contains_key(&token.id())
                })
                .unwrap()
                .0
        );
        erase.push(start.elapsed());
    }
    close(editor);
    let reopen = verify(&path, layout, page, first, count, added.unwrap());
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    eprintln!("{layout:?} n={count} visible={visible} us: open={:.1} frame={:.1} pan={:.1} zoom={:.1} reserve={reserve:.3} save={:.1} erase={:.1} lasso={lasso:.1} remember={} reopen={:.1}",
        us(open), us(frame), median(pan), median(zoom), median(save), median(erase),
        remember.map_or_else(|| "-".into(), |t| format!("{t:.1}")), us(reopen));
}

#[test]
fn long_page_round_trip() {
    exercise(Layout::Long, 0, 1);
    exercise(Layout::Long, 360, 3);
    exercise(Layout::Dense, 360, 3);
}

#[test]
#[ignore = "manual release timings with up to 50,000 synthetic strokes"]
fn measure_long_pages() {
    for (layout, count) in [
        (Layout::Long, 0),
        (Layout::Long, 5_000),
        (Layout::Long, 50_000),
        (Layout::Dense, 5_000),
        (Layout::Dense, 50_000),
    ] {
        exercise(layout, count, 11);
    }
}

#[test]
#[ignore = "manual release PDF memory check on 50,000 synthetic handwriting strokes"]
fn export_long_and_dense_handwriting() {
    use nightink::export_layout::ExportMode;
    use nightink::export_pdf::encode_pdf;

    for layout in [Layout::Long, Layout::Dense] {
        let dir = std::env::temp_dir().join(format!("nightink-pdf-{layout:?}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let temp = Temp(dir);
        let path = temp.0.join("synthetic.db");
        seed(&path, layout, 50_000);
        let book = Db::open_existing(&path).unwrap().int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
        let (mut bridge, owner) = launch(path, 1).unwrap();
        assert!(matches!(next(&mut bridge), Update::Open(Ok(_))));
        query(&mut bridge, 2., 0.);
        let tag = bridge.frame().unwrap().tag;
        bridge.mark_presented(tag).unwrap();
        let start = Instant::now();
        let page = loop {
            match bridge.frame().unwrap().pdf_page() {
                Ok((_, plan)) => break plan,
                Err("Preparing page; try Export PDF again") if start.elapsed() < Duration::from_secs(30) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("{e}"),
            }
        };
        assert!(page.sheets().len() > 1);
        let pdf = match layout {
            Layout::Long => encode_pdf(&page).unwrap(),
            Layout::Dense => {
                let (_, plan) = bridge.try_pdf_collection(tag, book, 2).unwrap()
                    .plan_for(ExportMode::Continuous).unwrap();
                assert_eq!(plan.sheets().len(), 1);
                plan.encode_pdf().unwrap()
            }
        };
        assert!(pdf.starts_with(b"%PDF-1.") && pdf.ends_with(b"%%EOF\n"));
        assert!(pdf.capacity() <= 448 * 1024 * 1024);
        eprintln!("{layout:?}: {} bytes, {} capacity in {:?}", pdf.len(), pdf.capacity(), start.elapsed());
        bridge.try_close(3).unwrap();
        assert!(matches!(next(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
    }
}

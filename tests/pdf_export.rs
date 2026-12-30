use nightink::demo_view::{PageGuides, Viewport};
use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput, ExportPlan};
use nightink::export_pdf::encode_pdf;
use nightink::ink::{inside, radius, Sample, Stroke};
use nightink::model::{Item, PageStyle};
use std::io::Write;

fn layout(items: &[Item]) -> ExportPlan {
    let doc = ExportDocument::try_new(&[ExportPageInput {
        page_id: 7,
        style: &PageStyle::default(),
        items,
    }])
    .unwrap();
    plan(&doc, ExportMode::A4).unwrap()
}

fn keep_for_parser(name: &str, bytes: &[u8]) {
    // Optionally keep the same synthetic PDFs for a separate, offline parser check.
    if let Some(dir) = std::env::var_os("NIGHTINK_PDF_CHECK_DIR") {
        std::fs::File::create_new(std::path::Path::new(&dir).join(name))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
}

fn check(plan: &ExportPlan, name: &str) -> String {
    let bytes = encode_pdf(plan).unwrap();
    keep_for_parser(name, &bytes);
    assert!(bytes.starts_with(b"%PDF-1.4\n"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    let pdf = std::str::from_utf8(&bytes[15..]).unwrap();
    assert!(!pdf.contains("/Image"));
    let start = pdf
        .split("startxref\n")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let mut index = std::str::from_utf8(&bytes[start..]).unwrap().lines();
    assert_eq!(index.next(), Some("xref"));
    let count: usize = index
        .next()
        .unwrap()
        .strip_prefix("0 ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(index.next(), Some("0000000000 65535 f "));
    for id in 1..count {
        let offset: usize = index.next().unwrap()[..10].parse().unwrap();
        assert!(bytes[offset..].starts_with(format!("{id} 0 obj\n").as_bytes()));
    }
    assert_eq!(index.next(), Some("trailer"));
    for stream in pdf.split("\nstream\n").skip(1) {
        let (body, after) = stream.split_once("\nendstream\nendobj\n").unwrap();
        assert_eq!(
            after.lines().nth(1).unwrap().parse::<usize>().unwrap(),
            body.len()
        );
    }
    assert_eq!(pdf.matches("/Type /Page ").count(), plan.sheets().len());
    assert_eq!(
        pdf.matches("0.000000000 0.000000000 0.000000000 rg")
            .count(),
        plan.sheets().len()
    );
    pdf.to_owned()
}

fn sample(x: f32, y: f32, p: f32) -> Sample {
    Sample { x, y, p }
}
fn ink(id: i64, highlighter: bool, samples: Vec<Sample>) -> Item {
    Item::ink(
        id,
        id,
        Stroke {
            highlighter,
            samples,
            width_pt: 8.0,
            color: if highlighter {
                [255, 255, 0]
            } else {
                [0, 0, 255]
            },
        },
    )
}

#[test]
fn blank_is_one_dark_a4_sheet() {
    let pdf = check(&layout(&[]), "blank.pdf");
    assert!(pdf.contains("/Count 1 "));
    assert!(pdf.contains("/MediaBox [0 0 595.280000000 841.890000000]"));
    assert!(!pdf.contains(" c\n"));
}

#[test]
fn pressure_width_and_highlights_are_vector_paths_behind_ink() {
    let page = layout(&[
        ink(1, false, vec![sample(50., 40., 0.), sample(80., 40., 1.)]),
        ink(2, true, vec![sample(50., 40., 0.)]),
        ink(
            3,
            true,
            (0..160).map(|i| sample(20. + i as f32, 45., 1.)).collect(),
        ),
    ]);
    let pdf = check(&page, "ink.pdf");
    assert!(pdf.contains("/ca 0.45 /BM /Normal"));
    assert_eq!(pdf.matches("/HL gs").count(), 2);
    assert!(pdf.contains("/S /Transparency /I true"));
    assert!(pdf.contains("1.000000000 1.000000000 0.000000000 rg\n54.000 801.890 m"));
    let pen = pdf
        .find("0.000000000 0.000000000 1.000000000 rg\n51.000 801.890 m")
        .unwrap();
    assert!(pdf.find("/H0 Do").unwrap() < pen);
    assert!(pdf[pen..].contains("87.000 801.890 m"));
    // The two collinear highlight chunks need only their endpoints; the single
    // dot and both ends of the pressure-changing pen stroke are still present.
    assert_eq!(pdf.matches(" c\n").count(), 4 * (2 + 1 + 4));
}

#[test]
fn long_page_cuts_before_crossing_ink_exactly_at_display_guides() {
    let page = layout(&[
        ink(1, false, vec![sample(20., 100., 0.)]),
        ink(2, false, vec![sample(40., 820., 0.), sample(40., 860., 0.)]),
        ink(3, false, vec![sample(60., 1900., 0.)]),
        ink(4, false, vec![sample(80., 3000., 0.)]),
    ]);
    let guides = PageGuides::from_plan(&page, 7).unwrap();
    let cuts = guides.visible(Viewport::new(1.0, 0.0).unwrap(), 4000);
    assert_eq!(cuts.len(), 4);
    assert!(cuts[0].y_pt < 820.0);
    let pdf = check(&page, "long.pdf");
    let mut top = 0.0;
    for (i, body) in pdf.split("\nstream\n").skip(1).enumerate() {
        let body = body.split("\nendstream").next().unwrap();
        let x = 21 + i * 20;
        let y = 841.89 - ([100., 820., 1900., 3000.][i] - top);
        assert!(body.contains(&format!("{x}.000 {y:.3} m")));
        assert_eq!(body.matches(" c\n").count(), if i == 1 { 8 } else { 4 });
        top = cuts[i].y_pt;
    }
}

#[test]
fn four_full_handwritten_sheets_fit() {
    // 100 written lines, 24 short strokes each: 96,000 samples.
    let items: Vec<Item> = (0..2_400)
        .map(|i| {
            let (x, y) = (45. + (i % 24) as f32 * 22., 40. + (i / 24) as f32 * 30.);
            let samples = (0..40).map(|k| sample(x + k as f32 * 0.4, y + (k % 9) as f32, 0.5));
            ink(i + 1, false, samples.collect())
        })
        .collect();
    let page = layout(&items);
    assert!(page.sheets().len() >= 4);
    let start = std::time::Instant::now();
    let bytes = encode_pdf(&page).unwrap();
    let elapsed = start.elapsed();
    assert!(bytes.ends_with(b"%%EOF\n"));
    eprintln!(
        "{} sheets, {} bytes, {:.3} bytes/sample, encode {elapsed:?}",
        page.sheets().len(),
        bytes.len(),
        bytes.len() as f64 / 96_000.0
    );
    assert!(bytes.len() <= 8_000_000);
    keep_for_parser("full.pdf", &bytes);
}

// Read the actual ink paths (paper uses re), subdividing each quarter-circle cubic.
fn polygons(pdf: &str) -> Vec<Vec<(f32, f32)>> {
    let mut paths = Vec::new();
    let mut path = Vec::new();
    for line in pdf.lines() {
        let Some((coords, op)) = line.rsplit_once(' ') else {
            continue;
        };
        if !matches!(op, "m" | "l" | "c") {
            continue;
        }
        let v: Vec<f32> = coords
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        if op == "m" && !path.is_empty() {
            paths.push(std::mem::take(&mut path));
        }
        if op != "c" {
            path.push((v[0], v[1]));
        } else {
            let (x, y) = *path.last().unwrap();
            for i in 1..=32 {
                let t = i as f32 / 32.0;
                let u = 1.0 - t;
                let cubic =
                    |a, b, c, d| u * u * u * a + 3. * u * t * (u * b + t * c) + t * t * t * d;
                path.push((cubic(x, v[0], v[2], v[4]), cubic(y, v[1], v[3], v[5])));
            }
        }
    }
    paths.push(path);
    paths
}

// Independent reference: does a linearly varying disc ever cover this point?
// Minimize squared distance minus squared radius on each original segment.
fn covered(s: &Stroke, x: f32, y: f32, pad: f32) -> bool {
    s.samples.iter().enumerate().any(|(i, a)| {
        let b = &s.samples[(i + 1).min(s.samples.len() - 1)];
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let (u, v) = (x - a.x, y - a.y);
        let r = radius(s, a.p) + pad;
        let dr = radius(s, b.p) - radius(s, a.p);
        let k = dx * dx + dy * dy - dr * dr;
        let f = u * dx + v * dy + r * dr;
        let t = if k > 0. { (f / k).clamp(0., 1.) } else { 0. };
        // Both endpoints are visited independently, including coincident dots.
        (u - t * dx).hypot(v - t * dy) <= r + t * dr
    })
}

#[test]
fn actual_pdf_covers_original_ink_within_twenty_millipoints() {
    for marker in [false, true] {
        let items = [
            ink(1, marker, vec![sample(16., 22., 1.)]),
            ink(
                2,
                marker,
                vec![
                    sample(30., 16., 0.),
                    sample(36., 16.012, 0.5),
                    sample(42., 16., 1.),
                    sample(30., 28., 0.),
                    sample(42., 23., 0.),
                    sample(50., 23., 1.),
                    sample(58., 23., 0.),
                    sample(58., 23., 0.75),
                ],
            ),
        ];
        let name = if marker { "marker.pdf" } else { "pen.pdf" };
        let paths = polygons(&check(&layout(&items), name));
        for ix in 0..=600 {
            for iy in 0..=300 {
                let (x, y) = (8.0 + ix as f32 / 10.0, 7.0 + iy as f32 / 10.0);
                let expected = |pad| {
                    items
                        .iter()
                        .any(|i| covered(i.stroke().unwrap(), x, y, pad))
                };
                let drawn = paths.iter().any(|p| inside(p, x, 841.89 - y));
                assert!(
                    if drawn {
                        expected(0.02)
                    } else {
                        !expected(-0.02)
                    },
                    "marker={marker}, ({x},{y}), drawn={drawn}"
                );
            }
        }
    }
}

#[test]
fn each_sheet_uses_its_own_paper_without_changing_the_dark_background() {
    let doc = ExportDocument::try_new(&[
        ExportPageInput { page_id: 1, style: &PageStyle::default(), items: &[] },
        ExportPageInput { page_id: 2, style: &PageStyle::decode("lines=grid"), items: &[] },
        ExportPageInput { page_id: 3, style: &PageStyle::decode("lines=blank"), items: &[] },
    ]).unwrap();
    let pdf = check(&plan(&doc, ExportMode::A4).unwrap(), "paper.pdf");
    let mut sheets = pdf.split("\nstream\n").skip(1).map(|s| s.split("endstream").next().unwrap());
    let ruled = sheets.next().unwrap();
    let grid = sheets.next().unwrap();
    let blank = sheets.next().unwrap();
    fn fills(sheet: &str) -> Vec<&str> {
        sheet.lines().filter(|l| l.ends_with(" rg")).collect()
    }
    let page = "0.000000000 0.000000000 0.000000000 rg";
    let rule = "0.188235294 0.235294118 0.250980392 rg"; // #303C40
    let margin = "0.392156863 0.274509804 0.274509804 rg"; // #644646
    assert_eq!(fills(ruled), [page, rule, margin]);
    assert_eq!(fills(grid), [page, rule]);
    assert_eq!(fills(blank), [page]);
    assert!(grid.matches("0.750000000 841.890000000 re f").count() > 1);
    assert_eq!(blank.matches(" re f").count(), 1);
}

#[test]
fn writing_start_frames_both_pdf_modes_and_extends_for_marks_on_either_side() {
    let doc = |text, items: &[Item]| ExportDocument::try_new(&[ExportPageInput {
        page_id: 7, style: &PageStyle::decode(text), items,
    }]).unwrap();
    let middle = [ink(1, false, vec![sample(2520., 50., 0.5), sample(3010., 50., 0.5)])];
    let ends = [ink(2, false, vec![sample(0., 50., 0.5), sample(3072., 50., 0.5)])];
    for mode in [ExportMode::A4, ExportMode::Continuous] {
        for (text, start, end, margin) in [("dir=rtl", 2476.72, 3072., 557.405),
            ("dir=rtl;edge=900", 304.72, 900., 557.405), ("dir=ltr;edge=2110", 2110., 2705.28, 37.125)] {
            let input = doc(text, if end == 3072. { &middle } else { &[] });
            let output = plan(&input, mode).unwrap();
            assert_eq!(output.sheets().len(), 1);
            let sheet = output.sheets().next().unwrap();
            assert!((sheet.source_left_pt - start).abs() < 1e-9);
            assert!((sheet.source_right_pt - end).abs() < 1e-9);
            assert_eq!(output.pages()[0].right_edge_pt, sheet.source_right_pt);
            assert_eq!(sheet.scale, 1.);
            assert!((sheet.width_pt - 595.28).abs() < 1e-9);
            let pdf = encode_pdf(&output).unwrap();
            assert!(String::from_utf8_lossy(&pdf).contains(&format!("{margin:.9} 0.000000000 0.750000000 ")));
        }
        let output = plan(&doc("dir=rtl;edge=900", &ends), mode).unwrap();
        let sheet = output.sheets().next().unwrap();
        assert!(sheet.source_left_pt < 0. && sheet.source_right_pt > 3072.);
        assert_eq!(sheet.scale < 1., mode == ExportMode::A4);
        assert!(encode_pdf(&output).is_ok());
        let original = encode_pdf(&plan(&doc("", &middle), mode).unwrap()).unwrap();
        for bad in ["dir=ltr", "dir=rtl;edge=NaN", "dir=rtl;edge=-2", "dir=rtl;edge=3073", "dir=bad;edge=900"] {
            assert_eq!(encode_pdf(&plan(&doc(bad, &middle), mode).unwrap()).unwrap(), original);
        }
    }
}

#[test]
fn wide_handwriting_uses_one_scale_per_logical_page() {
    use nightink::export_layout::ExportWarning;

    for (direction, x) in [("ltr", 10.), ("rtl", 2342.)] {
        let style = PageStyle::decode(&format!("dir={direction};spacing=33.12"));
        let items: Vec<_> = (1..=40).map(|i| {
            let y = i as f32 * 33.12;
            ink(i, false, vec![sample(x, y, 0.5), sample(x + 720., y, 0.5)])
        }).collect();
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 7, style: &style, items: &items }]).unwrap();
        let output = plan(&doc, ExportMode::A4).unwrap();
        let sheets: Vec<_> = output.sheets().collect();
        assert_eq!(sheets.len(), 2);
        let first = sheets[0];
        assert!((0.8..0.82).contains(&first.scale));
        assert_eq!(first.end_y_pt, 841.89 / first.scale);
        assert_eq!(output.warnings().len(), sheets.len());
        for (s, warning) in sheets.iter().zip(output.warnings()) {
            assert_eq!(s.scale, first.scale);
            assert_eq!(s.source_left_pt, first.source_left_pt);
            assert_eq!(s.source_right_pt, first.source_right_pt);
            assert!((s.source_right_pt - s.source_left_pt - 595.28 / s.scale).abs() < 1e-9);
            assert_eq!(*warning, ExportWarning::ScaledSheet { page_id: 7, sheet_number: s.sheet_number, scale: s.scale });
        }
        let pdf = encode_pdf(&output).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("/Count 2 "));
        let long = output.replan(ExportMode::Continuous).unwrap();
        assert_eq!(long.sheets().len(), 1);
        assert_eq!(long.sheets().next().unwrap().scale, 1.);
    }
}

#[test]
fn a4_isolates_only_the_outlier_and_respects_breaks_and_groups() {
    let style = PageStyle::decode("breaks=100,350;keep=3+4");
    let items = [(1, 50.), (2, 200.), (3, 300.), (4, 400.), (5, 500.), (6, 600.), (7, 700.)]
        .map(|(id, y)| ink(id, false, vec![sample(10., y, 0.5), sample(if id == 5 { 3000. } else { 730. }, y, 0.5)]));
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 7, style: &style, items: &items }]).unwrap();
    let output = plan(&doc, ExportMode::A4).unwrap();
    let sheets: Vec<_> = output.sheets().collect();
    assert_eq!(sheets.len(), 4);
    assert_eq!(sheets[0].end_y_pt, 100.);
    assert!(sheets[1].end_y_pt > 400. && sheets[1].end_y_pt < 500.);
    assert!(sheets[2].scale < 0.4 && sheets[2].end_y_pt < 600.);
    assert!((0.8..0.82).contains(&sheets[0].scale));
    for i in [1, 3] { assert_eq!(sheets[i].scale, sheets[0].scale); }
    assert!(encode_pdf(&output).is_ok());
}

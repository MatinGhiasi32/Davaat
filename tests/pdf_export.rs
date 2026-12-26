use nightink::demo_view::{PageGuides, Viewport};
use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput, ExportPlan};
use nightink::export_pdf::encode_pdf;
use nightink::ink::{Sample, Stroke};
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

fn check(plan: &ExportPlan, name: &str) -> String {
    let bytes = encode_pdf(plan).unwrap();
    // Optionally keep the same synthetic PDFs for a separate, offline parser check.
    if let Some(dir) = std::env::var_os("NIGHTINK_PDF_CHECK_DIR") {
        std::fs::File::create_new(std::path::Path::new(&dir).join(name))
            .unwrap()
            .write_all(&bytes)
            .unwrap();
    }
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
        pdf.matches("0.125490196 0.121568627 0.117647059 rg")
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
    assert!(pdf.contains("1.000000000 1.000000000 0.000000000 rg\n54.000000 801.890000 m"));
    let pen = pdf
        .find("0.000000000 0.000000000 1.000000000 rg\n51.000000 801.890000 m")
        .unwrap();
    assert!(pdf.find("/H0 Do").unwrap() < pen);
    assert!(pdf[pen..].contains("87.000000 801.890000 m"));
    assert_eq!(pdf.matches(" c\n").count(), 4 * 163);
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
        assert!(body.contains(&format!("{x}.000000 {y:.6} m")));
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
    let bytes = encode_pdf(&page).unwrap();
    assert!(bytes.ends_with(b"%%EOF\n"));
    eprintln!("{} sheets, {} bytes", page.sheets().len(), bytes.len());
}

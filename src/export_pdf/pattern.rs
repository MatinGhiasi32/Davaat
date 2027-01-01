//! One PDF tiling pattern per decorated sheet, not a path per crossing. Keep
//! page-local pattern coordinates in points, even for scaled continuous pages.
use super::*;
use crate::defaults::{CHECK_GAP_PT, CHECK_SIZE_PT, DOT_RADIUS_PT, SCREEN_CHECK, SCREEN_DOT};

pub(super) fn needed(look: Look) -> bool {
    matches!(look.lines, Lines::Dotted | Lines::Checklist)
}

pub(super) fn tile(out: &mut Buffer, offsets: &mut Vec<usize>, s: &SheetLayout, look: Look) -> fmt::Result {
    let step = f64::from(look.rule_spacing_pt());
    let scale = s.scale;
    let (x_step, x, y, mark) = if look.lines == Lines::Dotted {
        // A zero-length segment with round caps paints a disk (PDF 1.4 §4.3.2).
        let (x, y) = xy(s, 0., look.rule_offset_pt());
        (step, x.rem_euclid(step * scale), y, format!("1 J {} w 0 0 m 0 0 l S", 2. * DOT_RADIUS_PT))
    } else {
        let (x, y) = xy(s, look.check_center_x(), look.rule_offset_pt() - CHECK_GAP_PT - CHECK_SIZE_PT / 2.);
        let side = CHECK_SIZE_PT - f64::from(RULE_WIDTH_PT);
        let a = -side / 2.;
        (CHECK_SIZE_PT + 2., x, y, format!("{RULE_WIDTH_PT} w {a} {a} {side} {side} re S"))
    };
    let y = y.rem_euclid(step * scale);
    let color = if look.lines == Lines::Dotted { SCREEN_DOT } else { SCREEN_CHECK };
    let [r, g, b] = look.guide_color(color).map(|v| f64::from(v) / 255.);
    let body = format!("{r:.9} {g:.9} {b:.9} RG\n{mark}\n");
    let half = x_step / 2.;
    out.object(offsets)?;
    writeln!(out, "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 2 /Resources << >> \
        /BBox [-{half:.9} -{half:.9} {half:.9} {half:.9}] /XStep {x_step:.9} /YStep {step:.9} \
        /Matrix [{scale:.12} 0 0 {scale:.12} {x:.9} {y:.9}] /Length {} >>\nstream", body.len())?;
    out.write_str(&body)?;
    out.write_str("\nendstream\nendobj\n")
}

pub(super) fn paint(out: &mut Buffer, s: &SheetLayout, look: Look, heading: Option<&std::ops::Range<f64>>) -> fmt::Result {
    let (mut left, mut right) = (s.source_left_pt, s.source_right_pt);
    if look.lines == Lines::Checklist {
        // Exactly one column; the same clipping also keeps the unfilled tail
        // of a sheet empty after a manual or ink-avoiding cut.
        left = left.max(look.check_center_x() - CHECK_SIZE_PT / 2.);
        right = right.min(look.check_center_x() + CHECK_SIZE_PT / 2.);
    }
    if left >= right { return Ok(()); }
    let paint = |out: &mut Buffer, top, bottom| {
        if top >= bottom { return Ok(()); }
        let (x, y) = xy(s, left, bottom);
        out.write_str("q /Pattern cs /Paper scn\n")?;
        rect(out, x, y, (right - left) * s.scale, (bottom - top) * s.scale)?;
        out.write_str("Q\n")
    };
    let Some(h) = heading else { return paint(out, s.source_top_pt, s.end_y_pt); };
    let step = f64::from(look.rule_spacing_pt());
    let offset = look.rule_offset_pt();
    let (above, below) = if look.lines == Lines::Dotted {
        // Skip a whole disk if its centre is in the band, including its
        // outer rim. Neighbouring dots keep their original grid coordinates.
        let last = offset + (((h.start - offset) / step).ceil() - 1.) * step;
        let next = offset + ((h.end - offset) / step).ceil() * step;
        (last + DOT_RADIUS_PT, next - DOT_RADIUS_PT)
    } else {
        // Never paint a checklist mark cut in two at the band edge.
        let bottom = offset - CHECK_GAP_PT;
        let top = bottom - CHECK_SIZE_PT;
        (bottom + ((h.start - bottom) / step).floor() * step,
            top + ((h.end - top) / step).ceil() * step)
    };
    if look.lines == Lines::Checklist && step < CHECK_SIZE_PT {
        // At very narrow imported spacing, adjacent boxes overlap. Tiling is
        // still exact far from the strip; only the two short edge ranges need
        // individual complete boxes so that a rejected box cannot leak.
        let upper_seam = (h.start - CHECK_SIZE_PT).clamp(s.source_top_pt, s.end_y_pt);
        let lower_seam = (h.end + CHECK_SIZE_PT).clamp(s.source_top_pt, s.end_y_pt);
        paint(out, s.source_top_pt, upper_seam)?;
        checks(out, s, look, left, right, upper_seam, s.end_y_pt.min(h.start),
            f64::NEG_INFINITY, above)?;
        checks(out, s, look, left, right, s.source_top_pt.max(h.end), lower_seam,
            below + CHECK_SIZE_PT, f64::INFINITY)?;
        paint(out, lower_seam, s.end_y_pt)?;
    } else {
        paint(out, s.source_top_pt, s.end_y_pt.min(above))?;
        paint(out, s.source_top_pt.max(below), s.end_y_pt)?;
    }
    Ok(())
}

// Only the overlap seam of a densely spaced imported checklist comes here.
fn checks(out: &mut Buffer, s: &SheetLayout, look: Look, left: f64, right: f64,
    top: f64, bottom: f64, first_edge: f64, last_edge: f64) -> fmt::Result {
    if top >= bottom { return Ok(()); }
    let (x, y) = xy(s, left, bottom);
    let (w, h) = ((right - left) * s.scale, (bottom - top) * s.scale);
    let [r, g, b] = look.guide_color(SCREEN_CHECK).map(|v| f64::from(v) / 255.);
    let line = f64::from(RULE_WIDTH_PT) * s.scale;
    writeln!(out, "q {x:.9} {y:.9} {w:.9} {h:.9} re W n")?;
    writeln!(out, "{r:.9} {g:.9} {b:.9} RG {line:.9} w")?;
    let origin = look.rule_offset_pt() - CHECK_GAP_PT;
    let step = f64::from(look.rule_spacing_pt());
    let mut edge = (origin + ((top - origin) / step).ceil() * step).max(first_edge);
    let side = CHECK_SIZE_PT * s.scale - line;
    while edge <= last_edge && edge - CHECK_SIZE_PT < bottom {
        let (x, y) = xy(s, look.check_center_x(), edge);
        writeln!(out, "{:.9} {:.9} {side:.9} {side:.9} re S", x - side / 2., y + line / 2.)?;
        edge += step;
    }
    out.write_str("Q\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export_layout::{plan, ExportDocument, ExportPageInput};
    use crate::model::{Item, PageStyle};

    fn dot(y: f32, x: f32) -> Item {
        Item::ink(1, 1, Stroke { samples: vec![Sample { x, y, p: 0.5 }],
            width_pt: 2., color: [20, 40, 50], highlighter: false })
    }

    fn pdf(kind: &str, items: &[Item], mode: ExportMode) -> (String, Vec<String>) {
        let style = PageStyle::decode(&format!("dir=rtl;lines={kind};spacing=24;breaks=100"));
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items }]).unwrap();
        let bytes = encode_pdf(&plan(&doc, mode).unwrap()).unwrap();
        let bodies = super::super::tests::streams(&bytes).into_iter().map(|b| String::from_utf8(b).unwrap()).collect();
        (String::from_utf8_lossy(&bytes).into_owned(), bodies)
    }

    #[test]
    fn dots_follow_grid_origin_across_a_cut_and_clip_the_unused_tail() {
        let (file, bodies) = pdf("dotted", &[dot(175., 2900.)], ExportMode::A4);
        assert_eq!(bodies.len(), 4);
        assert!(file.contains("/Pattern << /Paper 7 0 R"));
        assert!(file.contains("/Pattern << /Paper 11 0 R"));
        assert_eq!(file.matches("/XStep 24.000000000 /YStep 24.000000000").count(), 2);
        // The RTL sheet begins at x=2476.72. Global crossing x=2496 is 19.28 in.
        for y in ["1.890000000", "5.890000000"] {
            assert!(file.contains(&format!("/Matrix [1.000000000000 0 0 1.000000000000 19.280000000 {y}]")));
        }
        assert!(bodies[0].contains("0.000000000 741.890000000 595.280000000 100.000000000 re f"));
        assert_eq!(bodies[0].matches(" re f").count(), 2);
        assert!(bodies[1].contains("1 J 1.8 w 0 0 m 0 0 l S"));
        assert!(bodies[2].find("/Paper scn").unwrap() < bodies[2].find(" m\n").unwrap());
    }

    #[test]
    fn shifted_guides_follow_the_written_origin_across_a_cut() {
        let items = [dot(175., 2900.)];
        let (_, ruled) = pdf("ruled;rule_offset=13", &items, ExportMode::A4);
        for (page, y) in ruled.iter().zip([13., 9.]) {
            assert!(page.contains(&format!("0.000000000 {:.9} 595.280000000 0.750000000 re f", 841.89 - y - 0.375)));
        }
        let (dots, _) = pdf("dotted;rule_offset=13", &items, ExportMode::A4);
        for y in ["12.890000000", "16.890000000"] {
            assert!(dots.contains(&format!("19.280000000 {y}]")));
        }
        let (checks, _) = pdf("checklist;rule_offset=13", &[], ExportMode::Continuous);
        assert!(checks.contains("576.530000000 0.390000000]"));
    }

    #[test]
    fn heading398_pdf_patterns_keep_phase_whole_marks_and_the_first_writing_line() {
        let sheet = SheetLayout { page_id: 1, sheet_number: 1, width_pt: 320., height_pt: 240.,
            start_y_pt: -100., end_y_pt: 140., source_left_pt: 0., source_right_pt: 320., source_top_pt: -100., scale: 1. };
        let ops = |kind, offset| {
            let style = PageStyle::decode(&format!("lines={kind};rule_offset={offset};spacing=24"));
            let mut out = Buffer::default();
            paper(&mut out, &sheet, *style.look(), Some(-75.)).unwrap();
            String::from_utf8(out.bytes).unwrap()
        };
        let ruled = ops("ruled", 0);
        assert!(ruled.contains("0.000000000 139.625000000 320.000000000 0.750000000 re f"));
        assert!(ruled.contains("37.125000000 0.000000000 0.750000000 240.000000000 re f"));
        assert!(!ruled.contains("0.000000000 163.625000000 320.000000000 0.750000000 re f"));
        let grid = ops("grid", 13);
        assert!(grid.contains("0.000000000 126.625000000 320.000000000 0.750000000 re f"));
        assert!(grid.contains("23.625000000 215.000000000 0.750000000 25.000000000 re f"));
        assert!(grid.contains("23.625000000 0.000000000 0.750000000 140.000000000 re f"));
        let keywords = ops("keywords", 13);
        assert!(keywords.contains("149.625000000 215.000000000 0.750000000 25.000000000 re f"));
        assert!(keywords.contains("149.625000000 0.000000000 0.750000000 140.000000000 re f"));
        let dotted = ops("dotted", 13);
        assert_eq!(dotted.matches("/Paper scn").count(), 2);
        assert!(dotted.contains("0.000000000 222.100000000 320.000000000 17.900000000 re f"));
        assert!(dotted.contains("0.000000000 0.000000000 320.000000000 127.900000000 re f"));
        let checks = ops("checklist", 13);
        assert_eq!(checks.matches("/Paper scn").count(), 2);
        assert!(checks.contains("12.250000000 228.000000000 13.000000000 12.000000000 re f"));
        assert!(checks.contains("12.250000000 0.000000000 13.000000000 121.000000000 re f"));
    }

    #[test]
    fn heading398_dense_pdf_checklist_draws_only_bounded_complete_marks_at_the_seams() {
        let sheet = SheetLayout { page_id: 1, sheet_number: 1, width_pt: 320., height_pt: 240.,
            start_y_pt: -100., end_y_pt: 140., source_left_pt: 0., source_right_pt: 320., source_top_pt: -100., scale: 1. };
        let style = PageStyle::decode("lines=checklist;rule_offset=1;spacing=4");
        let mut out = Buffer::default();
        paper(&mut out, &sheet, *style.look(), Some(-75.)).unwrap();
        let ops = String::from_utf8(out.bytes).unwrap();
        assert_eq!(ops.matches("/Paper scn").count(), 2);
        assert_eq!(ops.matches("re W n").count(), 2);
        assert!(ops.contains("12.625000000 124.375000000 12.250000000 12.250000000 re S"));
        assert!(!ops.contains("12.625000000 128.375000000 12.250000000 12.250000000 re S"));
    }

    #[test]
    fn long_dots_cost_one_tile_and_templates_follow_the_right_edge() {
        let (file, bodies) = pdf("dotted", &[dot(1_000_000., 2800.)], ExportMode::Continuous);
        assert!(file.len() < 2500 && file.contains("/UserUnit "));
        assert_eq!(bodies.len(), 2);
        let (_, checks) = pdf("checklist", &[], ExportMode::Continuous);
        assert!(checks[0].contains("570.030000000 0.000000000 13.000000000 841.890000000 re f"));
        assert!(checks[1].contains("0.75 w -6.125 -6.125 12.25 12.25 re S"));
        for (kind, xs) in [("keywords", &[444.905][..]), ("columns", &[557.405, 297.305][..])] {
            let (_, pages) = pdf(kind, &[], ExportMode::Continuous);
            for x in xs {
                assert!(pages[0].contains(&format!("{x:.9} 0.000000000 0.750000000 841.890000000 re f")));
            }
        }
    }
}

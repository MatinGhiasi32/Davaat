//! PDF feedback is part of the measured controls, never an overlay on paper.
//! Remove displaced commands before recording hits; on return they are new
//! commands and must pass the ordinary 200 ms guard again.
use super::browser::Browser;
use super::page_paint::{Drawing, Glyph};
use super::painter::{Align, Surface, CHROME, SOFT, TEXT, WARNING};
use super::*;
use crate::demo_bitmap::page_png;
use crate::pdf_export::{Format, Phase, Receipt};
use nightink::demo_bridge::PdfTarget;

impl Receipt {
    pub(super) fn row(&self) -> Option<Id> {
        if let Act::ExportRow(choice) = &self.action {
            if let PdfTarget::Row { id, .. } = choice.target {
                return Some(id);
            }
        }
        None
    }
}

impl Browser {
    /// Staged pixels and toolbar badges are not seen results. The shell calls
    /// this only for the exact front whose control paint has completed.
    /// For cleanup warnings, seen only lets Back retire matching UI. Identical
    /// sanitized text cannot prove disclosure for a particular export, so
    /// PdfExport::observed independently retains the private-file notice.
    pub(crate) fn note_pdf_drawn(&mut self, scene: &Chrome) {
        if let Some(r) = &mut self.receipt {
            if !r.seen
                && r.phase != Phase::Working
                && scene.cells.iter().any(|c| {
                    c.nav == Some(Nav::Receipt(r.phase, r.format))
                        && c.text == r.detail
                        && c.subtitle.as_deref() == Some(&r.folder)
                })
            {
                r.seen = true;
            }
        }
    }

    pub(crate) fn leave_receipt(&mut self) {
        if let Some(r) = &mut self.receipt {
            if r.seen {
                self.receipt = None;
            } else {
                r.action = Act::OpenExport;
            }
        }
    }

    pub(super) fn show_receipt(&self, out: &mut Chrome) {
        let Some(receipt) = &self.receipt else { return };
        let phase = receipt.phase;
        let g = out.geometry;
        let m = g.metrics;
        let mut col = g.panel;
        let working = phase == Phase::Working;
        let mut compact = false;
        if working {
            for c in &mut out.cells {
                if matches!(c.action, Some(Act::SetPdfMode(_))) {
                    c.role = Role::Disabled;
                    c.action = None;
                }
            }
        }
        let top = if out.targets.chooser {
            let mut bottom = col.y;
            for c in &mut out.cells {
                if matches!(c.nav, Some(Nav::ExportChoice { .. })) {
                    bottom = bottom.max(c.rect.y + c.rect.h);
                    if working {
                        c.selected = c.action.as_ref() == Some(&receipt.action);
                        c.role = Role::Disabled;
                        c.action = None;
                    }
                }
            }
            if out.cells.iter().any(|c| c.nav == Some(Nav::SavePicture)) {
                col.y + m.px(344)
            } else if col.h >= m.px(300) {
                col.y + m.px(296)
            } else {
                bottom + m.px(12)
            }
        } else if let Some(c) = out.cells.iter().find(|c| match receipt.action {
            Act::ExportRow(_) => {
                out.targets.selected == receipt.row()
                    && matches!(c.nav, Some(Nav::Shelf(shelf::Tile::Export { .. })))
            }
            Act::ExportPdf(_) | Act::ExportTool(_) | Act::SavePicture { .. } => c.action.as_ref() == Some(&receipt.action),
            _ => false,
        }) {
            if c.rect.x < g.canvas.x {
                col = Box2 { x: 0, w: g.canvas.x, ..g.canvas };
            }
            compact = matches!(c.nav, Some(Nav::Shelf(shelf::Tile::Export { compact: true })))
                || matches!(receipt.action, Act::ExportPdf(_) | Act::ExportTool(_) | Act::SavePicture { .. });
            c.rect.y + c.rect.h
        } else {
            // The source menu closed. Keep its result discoverable, without
            // changing the command, slot, pen bank or chooser activation.
            if receipt.seen {
                return;
            }
            if let Some(c) = out.cells.iter_mut().find(|c| c.nav == Some(Nav::Export)
                || (g.band.w < m.px(480) && c.action == Some(Act::OpenExport) && c.text == "Export")) {
                c.nav = Some(Nav::PdfBadge(phase));
                c.text = match phase {
                    Phase::Working => "Export",
                    Phase::Done => "Done",
                    Phase::Failed { .. } => "Failed",
                }
                .into();
            }
            return;
        };
        let bottom = if out.targets.chooser { out.chooser_bottom() } else { col.y + col.h };
        // The two active 40-DIP rows are rounded separately at odd DPI.
        let full = if !out.targets.chooser && !compact { 2 * m.px(40) } else { m.px(80) };
        let min = m.px(44);
        let mut area = Box2 { y: top, h: full.min(bottom - top), ..col };
        let covers_pager = compact
            && out.cells.iter().any(|c| {
                matches!(c.action, Some(Act::PanelPage(_)))
                    && c.rect.y >= col.y
                    && c.rect.y < area.y + area.h
                    && c.rect.y + c.rect.h > area.y
            });
        if area.h < min || compact && (area.h < full || covers_pager) {
            // Short chooser: retain its Back/Tools/format row. For Manage,
            // provide a Back of our own instead of hiding an active pager.
            let chooser = out.targets.chooser;
            out.cells
                .retain(|c| c.rect.x < col.x || c.rect.y < col.y || chooser && !matches!(c.nav, Some(Nav::ExportChoice { .. })));
            if !chooser {
                out.add(
                    Box2 { x: col.x + m.px(8), w: m.px(76), h: m.px(40), ..col },
                    "Back",
                    Role::Quiet,
                    Some(Act::DismissReceipt),
                );
            } else if !working {
                for c in &mut out.cells {
                    if c.action == Some(Act::CloseExport) && c.text == "Back" {
                        c.action = Some(Act::DismissReceipt);
                    }
                }
            }
            area.y = if chooser {
                // Never cover Back or the reserved warning line.
                (col.y + m.px(if col.h >= m.px(300) { 56 } else { 48 })).min(bottom - min)
            } else { col.y + m.px(48) };
            area.h = full.min(bottom - area.y);
        }
        if area.h < full {
            area.h = min.min(bottom - area.y);
        }
        // A joined row background is paint only and stays behind the note.
        out.cells.retain(|c| {
            matches!(c.nav, Some(Nav::Shelf(shelf::Tile::Band(..))))
                || c.rect.x >= area.x + area.w
                || c.rect.x + c.rect.w <= area.x
                || c.rect.y + c.rect.h <= area.y
                || c.rect.y >= area.y + area.h
        });
        let raised = !compact && !out.targets.chooser;
        let note = out.add(area, &receipt.detail, Role::Info, None);
        note.nav = Some(Nav::Receipt(phase, receipt.format));
        note.subtitle = Some(receipt.folder.clone().into());
        note.selected = raised;
    }
}

impl Phase {
    pub(super) fn glyph(self) -> Glyph {
        match self {
            Self::Working => Glyph::Dots,
            Self::Done => Glyph::Check,
            Self::Failed { .. } => Glyph::Failed,
        }
    }
}

impl<S: Surface> Drawing<'_, S> {
    pub(super) fn receipt(&mut self, cell: &CellPaint, phase: Phase, format: Format) -> Result<(), ()> {
        let m = self.m;
        let r = cell.rect;
        let short = r.h + 1 < m.px(80);
        let bg = if cell.selected { nightink::defaults::PAGE } else { CHROME };
        let png = format == Format::Png;
        let too_large = png && matches!(phase, Phase::Failed { .. })
            && matches!(cell.text.as_str(), page_png::TOO_LONG | page_png::TOO_WIDE);
        let (heading, ink, icon) = match phase {
            Phase::Working if png => ("Making the picture…", TEXT, SOFT),
            Phase::Done if png => ("Picture saved", TEXT, TEXT),
            Phase::Failed { .. } if too_large => (cell.text.as_str(), WARNING, WARNING),
            Phase::Failed { .. } if png => ("Picture not saved", WARNING, WARNING),
            Phase::Working => ("Making the PDF…", TEXT, SOFT),
            Phase::Done => ("PDF saved", TEXT, TEXT),
            Phase::Failed { .. } => ("Not exported", WARNING, WARNING),
        };
        self.icon(phase.glyph(), r.x + m.px(34), r.y + m.px(14), 20, icon, bg)?;
        let bounds = |offset| Box2 { x: r.x + m.px(56), y: r.y + m.px(offset), w: r.w - m.px(68), h: m.px(18) };
        if phase.cleanup_warning(&cell.text) {
            // Two complete lines in the 44 DIP slot, even in a 240 DIP
            // column. Do not split the title string or append reassurance.
            if short {
                self.out.label(bounds(4), "Save failed. Private", WARNING, 12, 600, Align::Left)?;
                return self.out.label(bounds(22), "temp file may remain.", WARNING, 12, 400, Align::Left);
            }
            self.out.label(bounds(4), heading, WARNING, 14, 600, Align::Left)?;
            self.out.label(bounds(22), "A private temp file", TEXT, 12, 400, Align::Left)?;
            self.out.label(bounds(40), "may remain in the", TEXT, 12, 400, Align::Left)?;
            return self.out.label(bounds(58), "chosen folder.", TEXT, 12, 400, Align::Left);
        }
        self.out.label(bounds(4), heading, ink, if too_large { 12 } else { 14 }, 600, Align::Left)?;
        if too_large {
            return self.out.label(bounds(22), "Picture not saved.", TEXT, 12, 400, Align::Left);
        }
        let detail = cell.text.as_str();
        if short {
            if phase == Phase::Done {
                let mut tail = detail;
                let mut shown = detail.to_owned();
                while self.out.advance_at(&shown, m, 12)? > bounds(22).w && tail.len() > 4 {
                    tail = &tail[tail.chars().next().unwrap().len_utf8()..];
                    shown = format!("…{tail}");
                }
                return self.out.label(bounds(22), &shown, SOFT, 12, 400, Align::Field { rtl: false });
            }
            let label = match phase {
                Phase::Done => detail,
                Phase::Failed { .. } if detail.contains("Try another folder") => "Try another folder.",
                _ => detail,
            };
            return self.out.label(bounds(22), label, SOFT, 12, 400, Align::Left);
        }
        match phase {
            Phase::Working => self.out.label(bounds(22), detail, SOFT, 14, 400, Align::Left),
            Phase::Done => {
                let (first, last) = file_lines(detail, bounds(22).w, |s| self.out.advance_at(s, m, 14))?;
                // Force the paragraph (not the letters) left-to-right, like
                // Explorer. Neither the stored path nor other names change.
                let file = Align::Field { rtl: false };
                self.out.label(bounds(22), first, TEXT, 14, 400, file)?;
                let y = if let Some(second) = last {
                    self.out.label(bounds(39), &second, TEXT, 14, 400, file)?;
                    55
                } else {
                    39
                };
                let folder = format!("in {}", cell.subtitle.as_deref().unwrap_or_default());
                self.out.label(bounds(y), &folder, SOFT, 12, 400, Align::Left)
            }
            Phase::Failed { safe } => {
                let split = detail.match_indices(' ').min_by_key(|(i, _)| i.abs_diff(detail.len() / 2));
                let (first, last) = if detail.len() > 25 {
                    split.map_or((detail, ""), |(i, _)| (&detail[..i], &detail[i + 1..]))
                } else {
                    (detail, "")
                };
                self.out.label(bounds(22), first, TEXT, 14, 400, Align::Left)?;
                self.out.label(bounds(39), last, TEXT, 14, 400, Align::Left)?;
                if safe {
                    self.out.label(bounds(55), "Your notes are safe.", SOFT, 12, 400, Align::Left)?;
                }
                Ok(())
            }
        }
    }
}

/// Split on UTF-8 boundaries. Preserve the extension and the distinguishing
/// end of a long file name, not merely two prefixes with trailing ellipses.
fn file_lines(
    file: &str,
    room: i32,
    mut width: impl FnMut(&str) -> Result<i32, ()>,
) -> Result<(&str, Option<String>), ()> {
    if width(file)? <= room {
        return Ok((file, None));
    }
    let cuts: Vec<_> = file.char_indices().map(|(i, _)| i).filter(|i| *i + 4 <= file.len()).collect();
    let mut lo = 0;
    let mut hi = cuts.len();
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if width(&file[..cuts[mid]])? <= room {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let split = cuts.get(lo).copied().unwrap_or(0);
    if width(&file[split..])? <= room {
        return Ok((&file[..split], Some(file[split..].into())));
    }
    hi = cuts.len();
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if width(&format!("…{}", &file[cuts[mid]..]))? <= room {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let tail = cuts.get(hi).copied().unwrap_or(split);
    Ok((&file[..split], Some(format!("…{}", &file[tail..]))))
}

#[cfg(test)]
#[test]
fn b28_measured_file_lines_keep_the_extension_and_scalar_boundaries() {
    let width = |s: &str| Ok(s.chars().count() as i32);
    assert_eq!(file_lines("یادداشت.pdf", 20, width).unwrap(), ("یادداشت.pdf", None));
    assert_eq!(file_lines("رساله_بلند.pdf", 9, width).unwrap(), ("رساله_بلن", Some("د.pdf".into())));
    for name in ["A mixed یادداشت title that includes 文.pdf", "یادداشت بسیار بلند درباره آزمایشگاه.pdf"]
    {
        let (first, second) = file_lines(name, 11, width).unwrap();
        let last = second.unwrap();
        assert!(name.starts_with(first));
        assert!(last.starts_with('…') && last.ends_with(".pdf") && last.chars().count() <= 11);
        assert!(name.ends_with(&last['…'.len_utf8()..]));
        assert!(!Align::Field { rtl: false }.rtl(name));
    }
    assert!(file_lines("unknown.pdf", 10, |_| Err(())).is_err());
}

#[cfg(test)]
#[test]
fn b33_png_long_mixed_names_keep_extension_and_last_component() {
    let width = |s: &str| Ok(s.chars().count() as i32);
    for name in ["یادداشت بسیار طولانی ۳۶.png", "A very long document 報告 42.PNG"] {
        let (first, last) = file_lines(name, 12, width).unwrap();
        let tail = last.unwrap();
        assert!(name.starts_with(&first) && name.ends_with(tail.strip_prefix('…').unwrap()));
        assert!(tail.to_ascii_lowercase().ends_with(".png") && tail.chars().count() <= 12);
    }
}

#[cfg(test)]
#[test]
fn b33_private_file_receipts_fit_without_reassurance_or_implicit_acknowledgement() {
    use super::painter::{Cache, Rgb};
    struct LinesShown(Metrics, Box2, Vec<String>);
    impl Surface for LinesShown {
        fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> { Ok(()) }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> { Ok(()) }
        fn label(&mut self, b: Box2, text: &str, _: Rgb, size: i32, _: i32, _: Align) -> Result<(), ()> {
            let (m, area) = (self.0, self.1);
            assert_eq!(b.w, area.w - m.px(68));
            assert!(b.x >= area.x && b.x + b.w <= area.x + area.w);
            assert!(b.y >= area.y && b.y + b.h <= area.y + area.h);
            assert!(self.advance_at(text, m, size)? <= b.w, "{text}");
            self.2.push(text.to_owned());
            Ok(())
        }
    }
    const RAW: &str = "PDF write failed; incomplete file may remain: SYNTHETIC-PRIVATE-A";
    const OTHER: &str = "PDF write failed; incomplete file may remain: SYNTHETIC-PRIVATE-B";
    const WARNING_AT_CLOSE: &str = "An export failed. A temporary file with private content may remain in the chosen folder.";
    let palette = super::tests::fixture().pens;
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for (short, width) in [(true, 240), (false, 240), (false, 280)] {
            for format in [Format::Pdf, Format::Png] {
                let action = match format {
                    Format::Pdf => Act::ExportPdf(None),
                    Format::Png => Act::SavePicture { chooser: width == 240, revision: 1 },
                };
                let geometry = Geometry::new(m, m.px(1440), m.px(if short { 468 } else { 880 })).unwrap();
                let render = |b: &Browser| b.scene(geometry, ExportMode::A4, Some(&palette), Look::default(),
                    Default::default(), Default::default(), None, 0, None);
                let mut job = crate::pdf_export::PdfExport::polled_cleanup_for_test(format, RAW);
                let mut browser = Browser::default();
                browser.position = Some(PagePosition {
                    notebook: (17, "Studio".into()), section: (23, "Light".into()),
                    index: 0, total: 1, previous: None, next: None,
                });
                browser.scope = Some(nightink::demo_bridge::LibraryScope { opening: 1, activation: 1, page: Some(2) });
                browser.revision = 1;
                browser.receipt = Some(Receipt::failed(action.clone(), RAW));
                let mut scene = if width == 240 {
                    // Leaving before the result was painted must keep a badge.
                    browser.leave_receipt();
                    browser.toolbar = Tab::Page;
                    let badge = render(&browser);
                    let open = badge.cells.iter().find(|c| matches!(c.nav, Some(Nav::PdfBadge(_)))).unwrap();
                    assert!(open.text == "Failed" && open.action == Some(Act::OpenExport));
                    browser.note_pdf_drawn(&badge);
                    job.observed(&browser);
                    assert!(!browser.receipt.as_ref().unwrap().seen);
                    assert!(browser.route_at(geometry, open.action.clone().unwrap(), false, None).is_none());
                    assert!(browser.export_open);
                    render(&browser)
                } else {
                    // A shelf receipt borrows the wider left column.
                    let mut scene = Chrome { targets: Default::default(), section_line: None, geometry,
                        cells: vec![], has_bitmap: true };
                    scene.geometry.canvas.x = m.px(width);
                    scene.geometry.canvas.w -= m.px(width);
                    let row = Box2 { x: 0, y: geometry.canvas.y, w: m.px(width), h: m.px(44) };
                    scene.add(row, "Export", Role::Quiet, Some(action.clone()));
                    browser.show_receipt(&mut scene);
                    scene
                };
                let note = scene.cells.iter().find(|c| matches!(c.nav, Some(Nav::Receipt(..)))).unwrap();
                let phase = Phase::Failed { safe: false };
                assert!(note.nav == Some(Nav::Receipt(phase, format)));
                assert_eq!(note.rect.w, m.px(width));
                assert_eq!(note.rect.h, m.px(if short { 44 } else { 80 }));
                assert!(!note.text.contains("SYNTHETIC") && note.subtitle.as_deref() == Some(""));
                let mut shown = LinesShown(m, note.rect, vec![]);
                Drawing { out: &mut shown, cache: &mut Cache::default(), m }.receipt(note, phase, format).unwrap();
                let expected = if short {
                    "Save failed. Private temp file may remain."
                } else if format == Format::Png {
                    "Picture not saved A private temp file may remain in the chosen folder."
                } else {
                    "Not exported A private temp file may remain in the chosen folder."
                };
                assert_eq!(shown.2.join(" "), expected);
                browser.note_pdf_drawn(&scene);
                job.observed(&browser);
                assert!(browser.receipt.as_ref().unwrap().seen);
                if width == 240 {
                    let back = scene.cells.iter().find(|c| c.text == "Back" && c.action == Some(Act::CloseExport)).unwrap();
                    assert!(browser.route_at(geometry, back.action.clone().unwrap(), false, None).is_none());
                    assert!(!browser.export_open && browser.receipt.is_none());
                    let toolbar = render(&browser);
                    assert!(toolbar.cells.iter().any(|c| c.nav == Some(Nav::Export)
                        && c.text == "Export" && c.action == Some(Act::OpenExport)));
                    assert!(!toolbar.cells.iter().any(|c| matches!(c.nav, Some(Nav::PdfBadge(_)))));
                    job.observed(&browser);
                }
                assert_eq!(job.finish_after_save(), Some(WARNING_AT_CLOSE));

                // A stale cell may look identical. It must not discharge a new
                // same-format attempt's private-file warning, even on repeat.
                let mut later = crate::pdf_export::PdfExport::polled_cleanup_for_test(format, OTHER);
                browser.receipt = Some(Receipt::failed(action.clone(), OTHER));
                browser.note_pdf_drawn(&scene);
                later.observed(&browser);
                later.observed(&browser);
                assert_eq!(later.finish_after_save(), Some(WARNING_AT_CLOSE));
                browser.receipt = Some(Receipt::failed(action, "PDF write failed: unrelated"));
                browser.note_pdf_drawn(&scene);
                assert!(!browser.receipt.as_ref().unwrap().seen);
                browser.show_receipt(&mut scene);
                browser.note_pdf_drawn(&scene);
                let ordinary = browser.receipt.as_ref().unwrap();
                assert!(ordinary.seen && matches!(ordinary.phase, Phase::Failed { safe: true }));

                let mut working = Receipt::failed(ordinary.action.clone(), RAW);
                working.phase = Phase::Working;
                working.detail = "Waiting for the page…".into();
                browser.receipt = Some(working);
                browser.show_receipt(&mut scene);
                assert!(scene.cells.iter().any(|c| c.nav == Some(Nav::Receipt(Phase::Working, format))));
                browser.note_pdf_drawn(&scene);
                assert!(!browser.receipt.as_ref().unwrap().seen);
            }
        }
    }
}

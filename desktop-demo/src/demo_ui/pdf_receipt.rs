//! PDF feedback is part of the measured controls, never an overlay on paper.
//! Remove displaced commands before recording hits; on return they are new
//! commands and must pass the ordinary 200 ms guard again.
use super::browser::Browser;
use super::page_paint::{Drawing, Glyph};
use super::painter::{Align, Surface, CHROME, SOFT, TEXT, WARNING};
use super::*;
use crate::pdf_export::{Phase, Receipt};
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
    pub(crate) fn note_pdf_drawn(&mut self, scene: &Chrome) {
        if let Some(r) = &mut self.receipt {
            if !r.seen
                && r.phase != Phase::Working
                && scene.cells.iter().any(|c| {
                    c.nav == Some(Nav::Receipt(r.phase))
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
            if col.h >= m.px(300) {
                col.y + m.px(296)
            } else {
                bottom + m.px(12)
            }
        } else if let Some(c) = out.cells.iter().find(|c| match receipt.action {
            Act::ExportRow(_) => {
                out.targets.selected == receipt.row()
                    && matches!(c.nav, Some(Nav::Shelf(shelf::Tile::Export { .. })))
            }
            Act::ExportPdf(_) | Act::ExportTool(_) => c.action.as_ref() == Some(&receipt.action),
            _ => false,
        }) {
            if c.rect.x < g.canvas.x {
                col = Box2 { x: 0, w: g.canvas.x, ..g.canvas };
            }
            compact = matches!(c.nav, Some(Nav::Shelf(shelf::Tile::Export { compact: true })))
                || matches!(receipt.action, Act::ExportPdf(_) | Act::ExportTool(_));
            c.rect.y + c.rect.h
        } else {
            // The source menu closed. Keep its result discoverable, without
            // changing the command, slot, pen bank or chooser activation.
            if receipt.seen {
                return;
            }
            if let Some(c) = out.cells.iter_mut().find(|c| c.nav == Some(Nav::Export)) {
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
        note.nav = Some(Nav::Receipt(phase));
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
    pub(super) fn receipt(&mut self, cell: &CellPaint, phase: Phase) -> Result<(), ()> {
        let m = self.m;
        let r = cell.rect;
        let short = r.h + 1 < m.px(80);
        let bg = if cell.selected { nightink::defaults::PAGE } else { CHROME };
        let (heading, ink, icon) = match phase {
            Phase::Working => ("Making the PDF…", TEXT, SOFT),
            Phase::Done => ("PDF saved", TEXT, TEXT),
            Phase::Failed { .. } => ("Not exported", WARNING, WARNING),
        };
        self.icon(phase.glyph(), r.x + m.px(34), r.y + m.px(14), 20, icon, bg)?;
        let bounds = |offset| Box2 { x: r.x + m.px(56), y: r.y + m.px(offset), w: r.w - m.px(68), h: m.px(18) };
        self.out.label(bounds(4), heading, ink, 14, 600, Align::Left)?;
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

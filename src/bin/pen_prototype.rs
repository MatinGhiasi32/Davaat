//! Stage 1: proves pen input. Pressure, the eraser end, the side button, palm rejection and latency.
//! It does not save anything except a log of raw input for diagnosing problems.
#![windows_subsystem = "windows"]

use nightink::defaults::*;
use nightink::gate::{Touch, TouchGate, View};
use nightink::ink::*;
use nightink::optin::{self, PenGraphics};
use nightink::platform::clock::{ms, now_ms, qpc};
use nightink::platform::gfx::{self, Gfx, Mesh};
use nightink::platform::pointer::{self, Digitizers, Kind, PenPoint};
use nightink::tool::{Contact, Step, Tool};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Write as _;
use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{ID2D1DeviceContext, D2D1_DRAW_TEXT_OPTIONS_NONE};
use windows::Win32::Graphics::DirectWrite::{IDWriteTextFormat, DWRITE_MEASURING_MODE_NATURAL};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const BAR_DIP: f32 = 60.0;
const ERASER_MM: f32 = 1.5;
/// Test programs ask for state with this message; the reply is the number asked for.
pub const WM_QUERY: u32 = WM_APP + 1;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Latency {
    Plain,
    Trail,
    Predict,
}

#[derive(Default)]
struct Stats {
    input_ms: VecDeque<f64>,
    frame_ms: VecDeque<f64>,
    pen_dt: VecDeque<f64>,
    last_pen: i64,
    last_sync: i64,
    last_shown: u32,
    waiting: VecDeque<(u32, i64)>,
}

fn keep(q: &mut VecDeque<f64>, v: f64) {
    if q.len() == 240 {
        q.pop_front();
    }
    q.push_back(v);
}

fn percentile(q: &VecDeque<f64>, p: f64) -> f64 {
    let mut v: Vec<f64> = q.iter().copied().collect();
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64 - 1.0) * p).max(0.0) as usize).copied().unwrap_or(0.0)
}

struct App {
    hwnd: HWND,
    gfx: Gfx,
    digitizers: Digitizers,
    font: IDWriteTextFormat,
    dpi: f32,
    view: View,
    gate: TouchGate,
    strokes: Vec<Stroke>,
    selected: Vec<bool>,
    dry: Mesh,
    dry_stale: bool,
    wet: Vec<Sample>,
    wet_mesh: Mesh,
    ui_mesh: Mesh,
    lasso: Vec<(f32, f32)>,
    contact: Option<(Contact, Tool)>,
    pen_id: Option<u32>,
    hover_id: Option<u32>,
    in_bar: bool,
    pen: usize,
    mode: Latency,
    last_point: Option<PenPoint>,
    erase_at: Option<(f32, f32)>,
    show_info: bool,
    dirty: bool,
    frame_ready: bool,
    active_until: f64,
    boosted: bool,
    newest_input: i64,
    tap: Option<(u32, f32, f32)>,
    stats: Stats,
    log: Option<std::io::BufWriter<std::fs::File>>,
    erased: u32,
    lassos: u32,
    trail_fed: usize,
    lasso_done: bool,
    /// Every raw pen button bit seen so far.
    seen_buttons: u32,
    shown_ms: VecDeque<f64>,
}

impl App {
    fn new(hwnd: HWND, allowed: PenGraphics) -> Result<App> {
        let mut r = RECT::default();
        unsafe { GetClientRect(hwnd, &mut r)? };
        let dpi = unsafe { GetDpiForWindow(hwnd) } as f32;
        let gfx = Gfx::new(hwnd, r.right as u32, r.bottom as u32, allowed)?;
        let scale = dpi / 72.0;
        let font = gfx.text_format(13.0 * dpi / 96.0, false)?;
        Ok(App {
            hwnd,
            digitizers: Digitizers::default(),
            font,
            dpi,
            view: View { x: 0.0, y: -BAR_DIP * 0.75, scale },
            gate: TouchGate::new(px_per_mm(hwnd, dpi), scale * 0.25, scale * 8.0),
            strokes: vec![],
            selected: vec![],
            dry: Mesh::default(),
            dry_stale: false,
            wet: vec![],
            wet_mesh: Mesh::default(),
            ui_mesh: Mesh::default(),
            lasso: vec![],
            contact: None,
            pen_id: None,
            hover_id: None,
            in_bar: false,
            pen: 0,
            mode: if gfx.has_trail() { Latency::Trail } else { Latency::Plain },
            last_point: None,
            erase_at: None,
            show_info: true,
            dirty: true,
            frame_ready: false,
            active_until: 0.0,
            boosted: false,
            newest_input: 0,
            tap: None,
            stats: Stats::default(),
            log: open_log(),
            erased: 0,
            lassos: 0,
            trail_fed: 0,
            lasso_done: false,
            seen_buttons: 0,
            shown_ms: VecDeque::new(),
            gfx,
        })
    }

    fn dip(&self, v: f32) -> f32 {
        v * self.dpi / 96.0
    }

    fn log(&mut self, f: impl FnOnce(&mut String)) {
        if let Some(l) = &mut self.log {
            let mut s = String::new();
            f(&mut s);
            let _ = writeln!(l, "{s}");
        }
    }

    // ---- pen -----------------------------------------------------------------------------------

    fn pen_event(&mut self, msg: u32, id: u32) {
        let points = self.digitizers.pen(self.hwnd, id);
        let now = now_ms();
        self.active_until = now + 1500.0;
        let old = self.view;
        for p in &points {
            if p.in_range {
                self.hover_id = Some(id);
                self.gate.pen_near(now, &mut self.view);
            }
            if self.stats.last_pen != 0 {
                let dt = ms(p.time - self.stats.last_pen);
                if dt > 0.2 && dt < 40.0 {
                    keep(&mut self.stats.pen_dt, dt);
                }
            }
            self.seen_buttons |= p.raw_buttons;
            self.stats.last_pen = p.time;
            self.newest_input = self.newest_input.max(p.time);
            self.log(|s| {
                let _ = write!(
                    s, "pen,{msg:#x},{id},{:.3},{:.2},{:.2},{:.4},{},{},{},{},{}",
                    ms(p.time), p.x, p.y, p.pressure, p.tilt.0, p.tilt.1,
                    p.buttons.barrel as u8, p.buttons.eraser as u8, p.in_contact as u8
                );
            });
        }
        self.dirty |= old != self.view;
        let Some(&last) = points.last() else {
            if msg == WM_POINTERUP && self.pen_id == Some(id) {
                self.finish_contact();
            }
            return;
        };
        self.last_point = Some(last);
        self.dirty = true;
        match msg {
            WM_POINTERDOWN if self.pen_id.is_none() => {
                self.pen_id = Some(id);
                self.in_bar = last.y < self.dip(BAR_DIP);
                if self.in_bar {
                    self.press(last.x, last.y);
                } else {
                    self.pen_down(last);
                }
            }
            WM_POINTERUPDATE if self.pen_id == Some(id) && !self.in_bar => {
                for p in points.iter().filter(|p| p.in_contact) {
                    self.pen_move(*p);
                }
                self.feed_trail();
            }
            WM_POINTERUP if self.pen_id == Some(id) => {
                self.finish_contact();
            }
            _ => {}
        }
        if self.contact.is_none() {
            // Show where the eraser end would erase while it hovers.
            self.erase_at = (last.buttons.eraser && last.in_range).then(|| self.view.to_page(last.x, last.y));
        }
    }

    fn sample(&self, p: PenPoint) -> Sample {
        let (x, y) = self.view.to_page(p.x, p.y);
        Sample { x, y, p: p.pressure }
    }

    fn width(&self) -> f32 {
        mm_to_pt(PENS[self.pen].width_mm)
    }

    fn pen_down(&mut self, p: PenPoint) {
        let (c, tool) = Contact::down(p.buttons, ms(p.time));
        self.contact = Some((c, tool));
        self.selected.iter_mut().for_each(|s| *s = false);
        self.lasso.clear();
        let at = self.view.to_page(p.x, p.y);
        match tool {
            Tool::Draw => {
                self.wet.clear();
                self.wet.push(self.sample(p));
                self.trail_fed = 0;
                if self.mode != Latency::Plain {
                    self.gfx.trail_start(PENS[self.pen].color);
                    self.feed_trail();
                }
            }
            Tool::Erase => {
                self.erase_at = Some(at);
                self.erase(at, at);
            }
            Tool::Lasso => self.lasso.push(at),
        }
        self.lasso_done = false;
    }

    fn pen_move(&mut self, p: PenPoint) {
        let Some((contact, tool)) = &mut self.contact else { return };
        let step = contact.update(p.buttons, ms(p.time));
        match step {
            Step::Use(t) => *tool = t,
            Step::TurnIntoLasso => *tool = Tool::Lasso,
            Step::FinishLasso | Step::Idle => {}
        }
        let at = self.view.to_page(p.x, p.y);
        match step {
            Step::Use(Tool::Draw) => {
                let s = self.sample(p);
                // Drop repeats, but keep pressure changes in place: that is how a dot gets fat.
                match self.wet.last_mut() {
                    Some(l) if (l.x - s.x).hypot(l.y - s.y) < 0.02 => l.p = l.p.max(s.p),
                    _ => self.wet.push(s),
                }
            }
            Step::Use(Tool::Erase) => {
                let from = self.erase_at.unwrap_or(at);
                self.erase(from, at);
                self.erase_at = Some(at);
            }
            Step::Use(Tool::Lasso) => self.lasso.push(at),
            Step::TurnIntoLasso => {
                self.lasso = self.wet.drain(..).map(|s| (s.x, s.y)).collect();
                self.lasso.push(at);
                self.gfx.trail_start(PENS[self.pen].color);
            }
            Step::FinishLasso => {
                self.finish_lasso();
                self.lasso_done = true;
            }
            Step::Idle => {}
        }
    }

    /// Lets the compositor draw samples that arrived after our last frame.
    fn feed_trail(&mut self) {
        if self.mode == Latency::Plain || !matches!(self.contact, Some((_, Tool::Draw))) {
            return;
        }
        let width = self.width();
        let px = |s: &Sample| {
            let (x, y) = self.view.to_screen(s.x, s.y);
            (x, y, pen_radius(width, s.p) * self.view.scale)
        };
        // Start from the last point already given, so the pieces join up.
        let new: Vec<_> = self.wet[self.trail_fed.min(self.wet.len())..].iter().map(px).collect();
        if new.is_empty() {
            return;
        }
        let mut ahead = vec![];
        if self.mode == Latency::Predict && self.wet.len() >= 4 {
            let n = self.wet.len();
            let (a, b) = (px(&self.wet[n - 4]), px(&self.wet[n - 1]));
            let v = ((b.0 - a.0) / 3.0, (b.1 - a.1) / 3.0);
            ahead = (1..=2).map(|k| (b.0 + v.0 * k as f32, b.1 + v.1 * k as f32, b.2)).collect();
        }
        self.trail_fed = self.wet.len();
        self.gfx.trail_add(&new, &ahead);
    }

    fn finish_contact(&mut self) {
        self.pen_id = None;
        self.in_bar = false;
        if let Some((_, tool)) = self.contact.take() {
            match tool {
                Tool::Draw if !self.wet.is_empty() => {
                    let s = Stroke { samples: std::mem::take(&mut self.wet), color: PENS[self.pen].color, width_pt: self.width(), highlighter: false };
                    if !self.dry_stale {
                        let mut v = vec![];
                        tessellate(&s, TOLERANCE_PT, pack(s.color, 255), &mut v);
                        self.dry_stale = self.gfx.append(&mut self.dry, &v).is_err();
                    }
                    self.strokes.push(s);
                    self.selected.push(false);
                }
                Tool::Lasso if !self.lasso_done => self.finish_lasso(),
                _ => {}
            }
        }
        self.erase_at = None;
        self.dirty = true;
    }

    fn erase(&mut self, from: (f32, f32), to: (f32, f32)) {
        let r = mm_to_pt(ERASER_MM);
        let before = self.strokes.len();
        self.strokes.retain(|s| !eraser_hits(s, from, to, r));
        if self.strokes.len() != before {
            self.erased += (before - self.strokes.len()) as u32;
            self.selected = vec![false; self.strokes.len()];
            self.dry_stale = true;
        }
    }

    fn finish_lasso(&mut self) {
        if self.lasso.len() < 3 {
            self.lasso.clear();
            return;
        }
        self.lassos += 1;
        self.selected = self.strokes.iter().map(|s| lasso_selects(&self.lasso, s)).collect();
        self.dirty = true;
    }

    // ---- touch ---------------------------------------------------------------------------------

    fn touch_event(&mut self, msg: u32, id: u32) {
        let Some(t) = self.digitizers.touch(self.hwnd, id) else {
            self.gate.up(id);
            return;
        };
        let now = now_ms();
        if t.canceled {
            self.tap = None;
            self.gate.cancel(id, now, &mut self.view);
            self.dirty = true;
            return;
        }
        self.active_until = now + 1500.0;
        self.newest_input = self.newest_input.max(t.time);
        let c = Touch { id, x: t.x, y: t.y, size_mm: t.w_px.max(t.h_px) / self.px_per_mm(), confident: t.confident };
        match msg {
            WM_POINTERDOWN => {
                if self.gate.down(c, now, &self.view) && t.y < self.dip(BAR_DIP) {
                    self.tap = Some((id, t.x, t.y));
                }
            }
            WM_POINTERUPDATE => {
                // A press on the toolbar must stay small and stay put.
                let off = self.tap.is_some_and(|s| s.0 == id && (s.1 - t.x).hypot(s.2 - t.y) > self.dip(12.0));
                self.gate.moved(c, now, &mut self.view);
                if off || self.gate.is_ignored(id) {
                    self.tap = None;
                }
            }
            _ => {
                if let Some((_, x, y)) = self.tap.take_if(|t| t.0 == id) {
                    if msg == WM_POINTERUP && !self.gate.is_ignored(id) {
                        self.press(x, y);
                    }
                }
                self.gate.up(id);
            }
        }
        self.dirty = true;
        let ignored = self.gate.is_ignored(id);
        self.log(|s| {
            let _ = write!(
                s, "touch,{msg:#x},{id},{:.3},{:.1},{:.1},{:.1},{},{}",
                ms(t.time), t.x, t.y, c.size_mm, c.confident as u8, ignored as u8
            );
        });
    }

    fn px_per_mm(&self) -> f32 {
        px_per_mm(self.hwnd, self.dpi)
    }

    // ---- toolbar -------------------------------------------------------------------------------

    fn buttons(&self) -> Vec<(f32, f32, &'static str)> {
        let labels = ["Plain", "OS ink trail", "Trail + guess", "Info", "Clear"];
        let widths = [70.0, 110.0, 120.0, 60.0, 65.0];
        let mut x = 20.0 + PENS.len() as f32 * 44.0 + 20.0;
        labels.iter().zip(widths).map(|(l, w)| { let r = (self.dip(x), self.dip(x + w), *l); x += w + 8.0; r }).collect()
    }

    fn press(&mut self, x: f32, y: f32) {
        self.dirty = true;
        let slot = (x / self.dip(1.0) - 20.0) / 44.0;
        if slot >= 0.0 && slot < PENS.len() as f32 && y < self.dip(BAR_DIP) {
            self.pen = slot as usize;
            return;
        }
        match self.buttons().iter().position(|b| x >= b.0 && x < b.1) {
            Some(0) => self.mode = Latency::Plain,
            Some(1) if self.gfx.has_trail() => self.mode = Latency::Trail,
            Some(2) if self.gfx.has_trail() => self.mode = Latency::Predict,
            Some(3) => self.show_info = !self.show_info,
            Some(4) => {
                self.strokes.clear();
                self.selected.clear();
                self.lasso.clear();
                self.dry_stale = true;
            }
            _ => {}
        }
    }

    // ---- drawing -------------------------------------------------------------------------------

    fn render(&mut self) -> Result<()> {
        if self.dry_stale {
            let mut v = vec![];
            for s in &self.strokes {
                tessellate(s, TOLERANCE_PT, pack(s.color, 255), &mut v);
            }
            self.gfx.replace(&mut self.dry, &v)?;
            self.dry_stale = false;
        }
        let mut v = vec![];
        mesh(&self.wet, PENS[self.pen].color, self.width(), &mut v);
        self.gfx.replace(&mut self.wet_mesh, &v)?;

        let (w, h) = (self.gfx.width as f32, self.gfx.height as f32);
        let mut ui: Vec<Vertex> = vec![];
        let rect = |ui: &mut Vec<Vertex>, x0: f32, y0: f32, x1: f32, y1: f32, c: u32| {
            let p = |x, y| Vertex { x, y, rgba: c };
            ui.extend([p(x0, y0), p(x1, y0), p(x0, y1), p(x0, y1), p(x1, y0), p(x1, y1)]);
        };
        // Rule lines, snapped to whole pixels so they stay crisp.
        let line = (RULE_WIDTH_PT * self.view.scale).round().max(1.0);
        let mut n = (self.view.y / RULE_SPACING_PT).ceil().max(1.0);
        loop {
            let y = ((n * RULE_SPACING_PT - self.view.y) * self.view.scale).round();
            if y > h {
                break;
            }
            rect(&mut ui, 0.0, y, w, y + line, pack(RULE, 255));
            n += 1.0;
        }
        let x = ((MARGIN_X_PT - self.view.x) * self.view.scale).round();
        rect(&mut ui, x, 0.0, x + line, h, pack(MARGIN, 255));
        let under = ui.len();

        // Selection, lasso and eraser outlines go above the ink.
        let px = |p: (f32, f32)| self.view.to_screen(p.0, p.1);
        for (s, _) in self.strokes.iter().zip(&self.selected).filter(|(_, sel)| **sel) {
            let pts: Vec<Sample> = s.samples.iter().map(|q| { let p = px((q.x, q.y)); Sample { x: p.0, y: p.1, p: 0.5 } }).collect();
            let mut m = vec![];
            mesh(&pts, [0x4C, 0xC2, 0xFF], s.width_pt * self.view.scale + self.dip(5.0), &mut m);
            m.iter_mut().for_each(|v| v.rgba = pack([0x4C, 0xC2, 0xFF], 90));
            ui.extend(m);
        }
        for i in 1..self.lasso.len() {
            if i % 6 < 4 {
                let (a, b) = (px(self.lasso[i - 1]), px(self.lasso[i]));
                let seg = [Sample { x: a.0, y: a.1, p: 0.5 }, Sample { x: b.0, y: b.1, p: 0.5 }];
                mesh(&seg, [0xC8, 0xC8, 0xC8], self.dip(1.5), &mut ui);
            }
        }
        if let Some(e) = self.erase_at {
            let (c, r) = (px(e), mm_to_pt(ERASER_MM) * self.view.scale);
            let ring: Vec<Sample> = (0..=32).map(|i| {
                let a = i as f32 / 32.0 * std::f32::consts::TAU;
                Sample { x: c.0 + r * a.cos(), y: c.1 + r * a.sin(), p: 0.5 }
            }).collect();
            mesh(&ring, [0xE0, 0xE0, 0xE0], self.dip(1.0), &mut ui);
        }
        // Toolbar.
        let bar = self.dip(BAR_DIP);
        rect(&mut ui, 0.0, 0.0, w, bar, pack([0x29, 0x29, 0x29], 255));
        for (i, p) in PENS.iter().enumerate() {
            let c = Sample { x: self.dip(20.0 + 44.0 * i as f32 + 22.0), y: bar / 2.0, p: 0.5 };
            if i == self.pen {
                mesh(&[c], [0xFF; 3], self.dip(38.0), &mut ui);
            }
            mesh(&[c], [0x60; 3], self.dip(31.0), &mut ui);
            mesh(&[c], p.color, self.dip(29.0), &mut ui);
        }
        let on = |i: usize| match i {
            0 => self.mode == Latency::Plain,
            1 => self.mode == Latency::Trail,
            2 => self.mode == Latency::Predict,
            3 => self.show_info,
            _ => false,
        };
        let buttons = self.buttons();
        for (i, b) in buttons.iter().enumerate() {
            let c = if on(i) { [0x5B, 0x2D, 0x90] } else { [0x40; 3] };
            rect(&mut ui, b.0, self.dip(12.0), b.1, bar - self.dip(12.0), pack(c, 255));
        }

        self.gfx.replace(&mut self.ui_mesh, &ui[..under])?;
        self.gfx.begin(PAGE);
        self.gfx.draw(&self.ui_mesh, 0.0, 0.0, 1.0);
        let v = self.view;
        self.gfx.draw(&self.dry, v.x, v.y, v.scale);
        self.gfx.draw(&self.wet_mesh, v.x, v.y, v.scale);
        self.gfx.replace(&mut self.ui_mesh, &ui[under..])?;
        self.gfx.draw(&self.ui_mesh, 0.0, 0.0, 1.0);
        self.gfx.resolve();
        let info = if self.show_info { self.info() } else { String::new() };
        let (font, d) = (self.font.clone(), self.dpi / 96.0);
        self.gfx.text(|c| {
            for b in &buttons {
                label(c, &font, b.2, [b.0 + 10.0 * d, 21.0 * d, b.1, bar]);
            }
            label(c, &font, &info, [w - 430.0 * d, bar + 12.0 * d, w, h]);
        })?;

        self.gfx.present()?;
        let now = qpc();
        if self.newest_input != 0 {
            keep(&mut self.stats.input_ms, ms(now - self.newest_input));
            self.stats.waiting.push_back((self.gfx.present_count(), self.newest_input));
            self.newest_input = 0;
        }
        if let Some((count, sync)) = self.gfx.frame_stats() {
            let shown = count.wrapping_sub(self.stats.last_shown);
            if self.stats.last_shown != 0 && (1..=4).contains(&shown) && sync > self.stats.last_sync {
                let dt = ms(sync - self.stats.last_sync);
                if dt < 60.0 {
                    keep(&mut self.stats.frame_ms, dt / shown as f64);
                }
            }
            (self.stats.last_shown, self.stats.last_sync) = (count, sync);
            while let Some(&(c, t)) = self.stats.waiting.front() {
                if c > count {
                    break;
                }
                self.stats.waiting.pop_front();
                if c == count {
                    let shown_after = ms(sync - t);
                    self.log(|s| { let _ = write!(s, "frame,{c},{shown_after:.3}"); });
                    keep(&mut self.shown_ms, shown_after);
                }
            }
        }
        Ok(())
    }

    fn info(&self) -> String {
        let mut s = String::new();
        let median = |q| percentile(q, 0.5);
        if let Some(p) = self.last_point {
            let what = match (&self.contact, p.in_range) {
                (Some((_, Tool::Draw)), _) => "drawing",
                (Some((_, Tool::Erase)), _) => "ERASING (back of pen)",
                (Some((_, Tool::Lasso)), _) => "LASSO (side button)",
                (None, true) => "hovering",
                _ => "away",
            };
            let _ = writeln!(s, "Pen: {what}\nPressure: {:.0}%   Tilt: {}, {}", p.pressure * 100.0, p.tilt.0, p.tilt.1);
            let _ = writeln!(s, "Side button: {}   Eraser end: {}", yes(p.buttons.barrel), yes(p.buttons.eraser));
            let _ = writeln!(s, "Pen reports: {:.0} per second", 1000.0 / median(&self.stats.pen_dt).max(0.1));
        } else {
            let _ = writeln!(s, "Touch the page with the pen");
        }
        let _ = writeln!(s, "\nTouches used: {}   ignored so far: {}", self.gate.active(), self.gate.ignored_total);
        let _ = writeln!(s, "Strokes: {}   selected: {}", self.strokes.len(), self.selected.iter().filter(|s| **s).count());
        let _ = writeln!(s, "\nScreen: {:.0} Hz", 1000.0 / median(&self.stats.frame_ms).max(1.0));
        let _ = writeln!(s, "Input to frame sent: {:.1} ms (worst 5%: {:.1})", median(&self.stats.input_ms), percentile(&self.stats.input_ms, 0.95));
        let _ = writeln!(s, "Input to frame shown: {:.1} ms (worst 5%: {:.1})", median(&self.shown_ms), percentile(&self.shown_ms, 0.95));
        s
    }

    fn query(&self, what: usize) -> isize {
        let radii = || self.strokes.last().map(|s| s.samples.iter().map(|p| radius(s, p.p)).collect::<Vec<_>>()).unwrap_or_default();
        (match what {
            0 => self.strokes.len() as f64,
            1 => self.selected.iter().filter(|s| **s).count() as f64,
            2 => self.view.x as f64 * 100.0,
            3 => self.view.y as f64 * 100.0,
            4 => self.view.scale as f64 * 1000.0,
            5 => self.gate.ignored_total as f64,
            6 => radii().iter().fold(0f32, |a, b| a.max(*b)) as f64 * 1000.0,
            7 => radii().iter().fold(1e9f32, |a, b| a.min(*b)) as f64 * 1000.0,
            8 => self.erased as f64,
            9 => self.lassos as f64,
            10 => self.gfx.has_trail() as u8 as f64,
            11 => 1e5 / percentile(&self.stats.frame_ms, 0.5).max(1.0),
            12 => percentile(&self.stats.input_ms, 0.5) * 1000.0,
            13 => percentile(&self.stats.input_ms, 0.95) * 1000.0,
            14 => percentile(&self.shown_ms, 0.5) * 1000.0,
            15 => percentile(&self.shown_ms, 0.95) * 1000.0,
            16 => self.strokes.last().map_or(0, |s| s.samples.len()) as f64,
            18 => self.seen_buttons as f64,
            17 => self.gfx.msaa_samples() as f64,
            optin::IDENTITY_QUERY => optin::IDENTITY as f64,
            _ => -1.0,
        }) as isize
    }
}

/// Triangles for a bare line, dot or outline.
fn mesh(samples: &[Sample], color: [u8; 3], width: f32, out: &mut Vec<Vertex>) {
    let s = Stroke { samples: samples.to_vec(), color, width_pt: width, highlighter: false };
    tessellate(&s, TOLERANCE_PT, pack(color, 255), out);
}

fn yes(b: bool) -> &'static str {
    if b { "ON" } else { "off" }
}

fn label(c: &ID2D1DeviceContext, f: &IDWriteTextFormat, s: &str, r: [f32; 4]) {
    let t: Vec<u16> = s.encode_utf16().collect();
    let r = D2D_RECT_F { left: r[0], top: r[1], right: r[2], bottom: r[3] };
    unsafe {
        let col = D2D1_COLOR_F { r: 0.85, g: 0.85, b: 0.85, a: 1.0 };
        if let Ok(b) = c.CreateSolidColorBrush(&col, None) {
            c.DrawText(&t, f, &r, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }
}

/// Real pixels per millimetre of glass, for judging the size of a palm.
fn px_per_mm(hwnd: HWND, dpi: f32) -> f32 {
    let raw = unsafe {
        let m = windows::Win32::Graphics::Gdi::MonitorFromWindow(hwnd, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (0, 0);
        GetDpiForMonitor(m, MDT_RAW_DPI, &mut x, &mut y).map(|_| x).unwrap_or(0)
    };
    if raw > 40 { raw as f32 / 25.4 } else { dpi / 25.4 }
}

fn open_log() -> Option<std::io::BufWriter<std::fs::File>> {
    let dir = std::env::current_exe().ok()?.parent()?.join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let f = std::fs::File::create(dir.join(format!("pen-{t}.csv"))).ok()?;
    Some(std::io::BufWriter::with_capacity(1 << 16, f))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WM_TABLET_QUERYSYSTEMGESTURESTATUS: u32 = 0x02CC;
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    // Messages can arrive while the window is being created.
    let Some(app) = ptr.as_mut() else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERENTER | WM_POINTERLEAVE | WM_POINTERCAPTURECHANGED => {
            let id = pointer::id_of(wp);
            match pointer::kind_of(id) {
                Kind::Pen => {
                    if msg == WM_POINTERLEAVE || msg == WM_POINTERCAPTURECHANGED {
                        // Losing the pen mid-stroke keeps the ink drawn so far.
                        if app.pen_id == Some(id) {
                            app.finish_contact();
                        }
                        app.erase_at = None;
                        app.gate.pen_left(now_ms());
                        app.dirty = true;
                    } else {
                        app.pen_event(msg, id);
                    }
                }
                Kind::Touch if msg != WM_POINTERENTER => app.touch_event(msg, id),
                Kind::Touch => {}
                Kind::Other => {
                    // The device is gone: end whatever it was doing.
                    if app.hover_id == Some(id) {
                        app.gate.pen_left(now_ms());
                    }
                    if app.pen_id == Some(id) {
                        app.finish_contact();
                    }
                    app.gate.up(id);
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
            }
            LRESULT(0)
        }
        // No press-and-hold ring, tap feedback or flicks: they delay ink.
        WM_TABLET_QUERYSYSTEMGESTURESTATUS => LRESULT(0x1 | 0x8 | 0x10 | 0x10000 | 0x80000 | 0x100000),
        WM_LBUTTONDOWN => {
            let (x, y) = ((lp.0 & 0xffff) as i16 as f32, (lp.0 >> 16) as i16 as f32);
            if y < app.dip(BAR_DIP) {
                app.press(x, y);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let d = (wp.0 >> 16) as i16 as f32;
            if wp.0 & 0x8 != 0 {
                let (w, h) = (app.gfx.width as f32 / 2.0, app.gfx.height as f32 / 2.0);
                let base = app.dpi / 72.0;
                let s = (app.view.scale * 1.1f32.powf(d / 120.0)).clamp(base * 0.25, base * 8.0);
                app.view.zoom_at(w, h, s);
            } else {
                app.view.y -= d / app.view.scale;
            }
            app.dirty = true;
            LRESULT(0)
        }
        WM_SIZE => {
            if app.gfx.resize((lp.0 & 0xffff) as u32, (lp.0 >> 16 & 0xffff) as u32).is_err() {
                PostQuitMessage(1);
            }
            // Windows runs its own loop while a border is dragged, so draw from here.
            let _ = app.render();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            app.digitizers.forget();
            LRESULT(0)
        }
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            app.dirty = true;
            LRESULT(0)
        }
        WM_QUERY => LRESULT(app.query(wp.0)),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn run(allowed: PenGraphics) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        gfx::see_real_refresh_rate();
        let inst = GetModuleHandleW(None)?;
        let class = w!("NightInkPenPrototype");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP, class, w!("NightInk pen prototype"), WS_OVERLAPPEDWINDOW,
            100, 100, 2200, 1400, None, None, Some(inst.into()), None,
        )?;
        let off = windows::core::BOOL(0);
        for f in [
            FEEDBACK_TOUCH_CONTACTVISUALIZATION, FEEDBACK_PEN_BARRELVISUALIZATION, FEEDBACK_PEN_TAP, FEEDBACK_PEN_DOUBLETAP,
            FEEDBACK_PEN_PRESSANDHOLD, FEEDBACK_PEN_RIGHTTAP, FEEDBACK_TOUCH_TAP, FEEDBACK_TOUCH_DOUBLETAP,
            FEEDBACK_TOUCH_PRESSANDHOLD, FEEDBACK_TOUCH_RIGHTTAP, FEEDBACK_GESTURE_PRESSANDTAP,
        ] {
            let _ = SetWindowFeedbackSetting(hwnd, f, 0, 4, Some(&off as *const _ as _));
        }
        let mut app = Box::new(App::new(hwnd, allowed)?);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *app as *mut App as isize);
        let windowed = std::env::args().any(|a| a == "--windowed");
        let _ = ShowWindow(hwnd, if windowed { SW_SHOW } else { SW_MAXIMIZE });

        let wait = [app.gfx.waitable];
        let mut msg = MSG::default();
        loop {
            // Wake for input, or for the swap chain once it can take the next frame.
            let want_frame = app.dirty && !app.frame_ready;
            let ready = app.dirty && app.frame_ready;
            let timeout = if ready { 0 } else if app.boosted { 250 } else { u32::MAX };
            let handles: Option<&[HANDLE]> = if want_frame { Some(&wait) } else { None };
            let r = MsgWaitForMultipleObjectsEx(handles, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            if want_frame && r == WAIT_OBJECT_0 {
                app.frame_ready = true;
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let active = now_ms() < app.active_until;
            if active != app.boosted {
                gfx::boost_refresh(active);
                app.boosted = active;
            }
            if app.dirty && app.frame_ready {
                (app.dirty, app.frame_ready) = (false, false);
                if let Err(e) = app.render() {
                    // Stop sending messages to it before it is dropped.
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    return Err(e);
                }
            }
        }
    }
}

fn main() {
    let allowed = optin::or_exit(optin::pen_graphics(std::env::args_os().skip(1)));
    let failed = match std::panic::catch_unwind(move || run(allowed)) {
        Ok(Ok(())) => return,
        Ok(Err(e)) => format!("{e}"),
        Err(_) => "The prototype crashed.".into(),
    };
    let text = windows::core::HSTRING::from(failed);
    unsafe { MessageBoxW(None, &text, w!("NightInk pen prototype"), MB_ICONERROR) };
}

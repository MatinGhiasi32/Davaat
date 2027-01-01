//! Formatting targets are independent of the selected pen. Only choices on a
//! nonempty range are page edits; the insertion style is a view preference.
use super::*;
use crate::demo_ui::{format::{self, Choice, Value}, heading};
use nightink::model::TitleLook;

fn contrast(paper: Color) -> Color {
    if super::super::shapes::luminance(paper) > 0.4 { [0; 3] } else { [255; 3] }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Defaults {
    style: Style,
    // None means use contrasting ink on the next page, not a stored RGB value.
    color: Option<Color>,
}

impl Defaults {
    fn on(&self, paper: Color) -> Style {
        Style { color: self.color.unwrap_or_else(|| contrast(paper)), ..self.style.clone() }
    }
}

fn value(s: &Style) -> Value {
    Value { font: Some(s.face.to_string()), size: Some(s.size), color: Some(s.color) }
}

impl State {
    pub(super) fn initial_style(&self, paper: Color) -> Style {
        if let Some(p) = &self.preferred { return p.on(paper); }
        let mut style = self.last.clone().unwrap_or_default();
        let bg = super::super::shapes::luminance(paper);
        let ink = super::super::shapes::luminance(style.color);
        if self.last.is_none() || ink.max(bg) < 1.5 * ink.min(bg) { style.color = contrast(paper); }
        style
    }

    fn target(&self, paper: Color) -> Value {
        let Some(a) = &self.active else { return value(&self.initial_style(paper)) };
        let mut styles = a.e.range().filter_map(|i| a.e.doc.style(i));
        let Some(first) = styles.next() else { return value(&a.e.next) };
        let mut v = value(first);
        for s in styles {
            if s.face != first.face { v.font = None; }
            if s.size != first.size { v.size = None; }
            if s.color != first.color { v.color = None; }
            if v.font.is_none() && v.size.is_none() && v.color.is_none() { break; }
        }
        v
    }

    pub(crate) fn decorate(&mut self, out: &mut Chrome, heading: &heading::State, paper: Look) {
        if !self.panel.is_open() && !out.cells.iter().any(|c| matches!(c.action, Some(Act::Format(_)))) { return; }
        let title = heading.title_look();
        let (value, automatic) = if let Some(t) = &title {
            (Value { font: Some(t.font.clone()), size: Some(t.size),
                color: Some(t.ink(paper.paper)) }, t.color.is_none())
        } else {
            (self.target(paper.paper), self.active.is_none() && self.preferred.as_ref().is_none_or(|p| p.color.is_none()))
        };
        let mut sample = String::new();
        if self.panel.is_open() {
            if self.fonts_epoch != text::font_epoch() || self.fonts.is_empty() {
                self.fonts = text::installed_fonts();
                self.fonts_epoch = text::font_epoch();
            }
            if let Some(s) = heading.title_text() { sample = s; }
            else if let Some(a) = &self.active {
                let range = a.e.range();
                sample = a.e.doc.plain().chars().skip(range.start)
                    .take(if range.is_empty() { 48 } else { range.len().min(48) }).collect();
                if sample.trim().is_empty() { sample = a.e.doc.plain().chars().take(48).collect(); }
            }
        }
        let keyboard_top = self.pane.map(|b| b.y).or_else(|| self.expected.then(|| {
            let g = out.geometry;
            g.canvas.y + available_height(g, None, true)
        }));
        self.panel.decorate(out, format::Context { value: &value, fonts: &self.fonts, recent: &self.recent,
            sample: &sample, rtl: paper.start.right(), title: title.is_some(), automatic, keyboard_top, paper: paper.paper });
    }

    // A choice on selected letters must not merge with the typing burst
    // that created them. Offer that burst before the list accepts a choice.
    pub(crate) fn begin_formatting(&mut self) {
        if self.active.as_ref().is_some_and(|a| !a.e.range().is_empty()) { self.burst = None; }
    }

    pub(crate) fn choose_style(&mut self, heading: &mut heading::State, choice: Choice, paper: Color) -> bool {
        if self.exit || self.drag.is_some() || self.warning() { return false; }
        if let Some(mut look) = heading.title_look() {
            match &choice {
                Choice::Font(name) => look.font.clone_from(name),
                Choice::Size(n) if (10..=28).contains(n) => look.size = *n,
                Choice::Size(_) => return false,
                Choice::Color(c) => look.color = *c,
            }
            heading.set_title_look(look);
        } else {
            let insertion = self.active.as_ref().is_none_or(|a| a.e.range().is_empty());
            let mut next = self.active.as_ref().map_or_else(|| self.initial_style(paper), |a| a.e.next.clone());
            let change = |style: &mut Style| match &choice {
                Choice::Font(face) => style.face = face.as_str().into(),
                Choice::Size(n) => style.size = *n,
                Choice::Color(c) => style.color = c.unwrap_or_else(|| contrast(paper)),
            };
            if matches!(choice, Choice::Size(n) if !(6..=96).contains(&n)) { return false; }
            let prior = (self.preferred.clone(), next.clone());
            let auto = self.preferred.as_ref().is_none_or(|p| p.color.is_none()) && next.color == contrast(paper);
            change(&mut next);
            if self.active.is_some() {
                self.format(change);
                if self.limit { return false; }
            }
            let color = match choice { Choice::Color(c) => c, _ => (!auto).then_some(next.color) };
            if insertion && (prior.1 != next || prior.0.as_ref().and_then(|d| d.color) != color) {
                if self.insertion_undo.len() >= 32 { self.insertion_undo.remove(0); }
                self.insertion_undo.push(prior);
            }
            self.insertion_redo.clear();
            self.preferred = Some(Defaults { style: next, color });
        }
        if let Choice::Font(name) = choice {
            self.recent.retain(|f| f != &name);
            self.recent.insert(0, name);
            self.recent.truncate(3);
        }
        true
    }

    pub(crate) fn insertion_history(&mut self, redo: bool, paper: Color) -> bool {
        let now = self.active.as_ref().map_or_else(|| self.initial_style(paper), |a| a.e.next.clone());
        let (from, to) = if redo { (&mut self.insertion_redo, &mut self.insertion_undo) }
            else { (&mut self.insertion_undo, &mut self.insertion_redo) };
        let Some((preferred, next)) = from.pop() else { return false };
        to.push((self.preferred.take(), now));
        self.preferred = preferred;
        self.last = Some(next.clone());
        if let Some(a) = &mut self.active { a.e.next = next; }
        true
    }

    pub(crate) fn end_insertion(&mut self) {
        self.insertion_undo.clear();
        self.insertion_redo.clear();
    }

    // Bounded lines: valid family names contain no control characters. Keep
    // title and body defaults independent. No draft or sample text is stored.
    pub(crate) fn preferences(&self, title: &TitleLook) -> String {
        fn rgb(c: Option<Color>) -> String {
            c.map_or_else(|| "auto".into(), |[r,g,b]| format!("{r:02x}{g:02x}{b:02x}"))
        }
        let body = self.preferred.clone().unwrap_or_default();
        let mut s = format!("{}\n{}\n{}\n{}\n{}\n{}",body.style.face,body.style.size,rgb(body.color),title.font,title.size,rgb(title.color));
        for name in self.recent.iter().take(3) { s.push('\n'); s.push_str(name); }
        s
    }

    pub(crate) fn restore_preferences(&mut self, title: &mut TitleLook, s: &str) -> Option<()> {
        fn family(s: &str) -> Option<&str> {
            (!s.is_empty() && !s.starts_with('@') && s.encode_utf16().count() < 32 && !s.chars().any(char::is_control)).then_some(s)
        }
        fn rgb(s: &str) -> Option<Option<Color>> {
            if s == "auto" { return Some(None); }
            if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
            let [_, r,g,b] = u32::from_str_radix(s,16).ok()?.to_be_bytes();
            Some(Some([r,g,b]))
        }
        if s.len() > 1024 { return None; }
        let mut it = s.split('\n');
        let mut style = Style::default();
        style.face = family(it.next()?)?.into();
        style.size = it.next()?.parse().ok().filter(|n| (6..=96).contains(n))?;
        let color = rgb(it.next()?)?;
        let font = family(it.next()?)?.into();
        let size = it.next()?.parse().ok().filter(|n| (10..=28).contains(n))?;
        let look = TitleLook { font, size, color: rgb(it.next()?)? };
        let recent = it.map(|s| family(s).map(str::to_owned)).collect::<Option<Vec<_>>>()?;
        if recent.len() > 3 { return None; }
        self.preferred = Some(Defaults { style, color });
        self.recent = recent;
        *title = look;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::Metrics;

    fn draft() -> State {
        let mut s = State::default();
        s.start(Scope { session: 1, library: 1, page: 1, activation: 1 });
        let r = Rect::new((60., 180.), (320., 212.));
        s.active = Active::open(Editor::default(), r, None, Look::default().start.item_bounds((0., 0.)));
        s
    }

    #[test]
    fn formatting398_mixed_range_changes_one_property_and_frame_changes_all() {
        let mut s = draft();
        let mut h = heading::State::default();
        s.paste(0, Some("abc"));
        let before = s.active.as_ref().unwrap().e.doc.clone();
        for choice in [Choice::Font("Arial".into()), Choice::Size(24), Choice::Color(Some([10,55,90]))] {
            assert!(s.choose_style(&mut h, choice, [0;3]));
        }
        assert_eq!(s.active.as_ref().unwrap().e.doc, before);
        assert!(s.insertion_history(false, [0;3]));
        assert_eq!(s.target([0;3]).color, Some([255;3]));
        assert!(s.insertion_history(true, [0;3]));
        s.paste(0, Some("xyz"));
        let a = s.active.as_mut().unwrap();
        a.e.mark(1, false);
        a.e.mark(5, true);
        assert_eq!(s.target([0;3]), Value::default());
        s.burst = Some(TypingBurst::add(None, 100));
        s.begin_formatting();
        assert!(s.burst.is_none());
        assert!(s.choose_style(&mut h, Choice::Size(19), [0;3]));
        assert_eq!(s.target([0;3]), Value { size: Some(19), ..Default::default() });
        let a = s.active.as_ref().unwrap();
        assert_eq!(a.e.range(), 1..5);
        assert_eq!(a.e.doc.style(0).unwrap().size, 14);
        assert_eq!(a.e.doc.style(5).unwrap().size, 24);
        assert!(s.key(65, true, false, 0));
        assert!(s.choose_style(&mut h, Choice::Color(None), [255;3]));
        let a = s.active.as_ref().unwrap();
        assert!(a.e.whole && a.e.range().all(|i| a.e.doc.style(i).unwrap().color == [0;3]));
        assert_eq!(a.e.doc.plain(), "abcxyz");
    }

    #[test]
    fn formatting398_idle_defaults_recents_and_title_round_trip_without_sample_text() {
        let mut s = State::default();
        let mut h = heading::State::default();
        h.last_look = TitleLook { font: "Ali;=,%".into(), size: 27, color: Some([1,2,3]) };
        for name in ["Arial", "Tahoma", "Serif", "Arial", "متن;=%"] {
            assert!(s.choose_style(&mut h, Choice::Font(name.into()), [0;3]));
        }
        assert!(s.choose_style(&mut h, Choice::Size(96), [0;3]));
        assert!(s.choose_style(&mut h, Choice::Color(None), [0;3]));
        assert!(!s.enabled() && !s.unsaved());
        let saved = s.preferences(&h.last_look);
        let mut restored = State::default();
        let mut title = TitleLook::default();
        restored.restore_preferences(&mut title, &saved).unwrap();
        assert_eq!(title, h.last_look);
        assert_eq!(restored.recent, ["متن;=%", "Arial", "Serif"]);
        assert_eq!(restored.initial_style([255;3]), Style { face: "متن;=%".into(), size: 96, color: [0;3] });
        assert_eq!(restored.initial_style([0;3]).color, [255;3]);
        for bad in ["", "Segoe UI\n97\nauto\nSerif\n12\n111111", "bad\tname\n16\n000000\nArial\n28\nauto"] {
            assert!(restored.restore_preferences(&mut title, bad).is_none());
            assert_eq!(restored.preferences(&title), saved);
        }
    }

    #[test]
    fn formatting398_floating_menu_is_selection_only_in_the_page_workspace() {
        let mut s = draft();
        s.paste(0, Some("abcd"));
        let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: true };
        let v = Viewport::new(1.,0.).unwrap();
        s.page_controls(&mut out, v, &PenPalette::default());
        assert!(out.cells.is_empty());
        assert!(s.key(65, true, false, 0));
        s.page_controls(&mut out, v, &PenPalette::default());
        assert_eq!(out.cells.len(), 5);
        for cmd in [Command::Copy, Command::Cut, Command::Paste, Command::Delete] {
            assert!(out.cells.iter().any(|c| c.action == Some(Act::Text(cmd.clone()))));
        }
    }
}

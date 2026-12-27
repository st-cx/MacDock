//! Ephemeral tray filter. Result IDs always refer to the original grid
//! slots. Neither filtering nor paging changes the grid or its saved order.
use super::{white, Target, Ui, ID_ICON};
use crate::{
    i18n::t,
    tray::{grid::Grid, Icon},
    window_search::{Query, SearchKey},
};

pub(super) const OPEN: u32 = 94;
pub(super) const BACK: u32 = 95;
pub(super) const CLEAR: u32 = 96;
pub(super) const PREV: u32 = 97;
pub(super) const NEXT: u32 = 98;
pub(super) const FIELD: u32 = 99;
const PAGE: usize = 6;
const ROW: f32 = 36.;
const TOP: f32 = 57.;

struct Label {
    target: Target,
    name: String,
    tip: String,
    // Transliteration is lazy. Empty search and ordinary tray opening
    // never call the pinyin library.
    keys: Option<(SearchKey, Option<SearchKey>)>,
}

fn labels(ic: &Icon) -> (&str, &str) {
    let first = ic.tip.lines().next().unwrap_or_default().trim();
    let name = ic.name.trim();
    if name.is_empty() {
        (first, "")
    } else if name.eq_ignore_ascii_case(first) {
        (name, "")
    } else {
        (name, first)
    }
}

impl Label {
    fn score(&mut self, q: &Query) -> Option<u32> {
        let (name, tip) = self.keys.get_or_insert_with(|| {
            (
                SearchKey::new(&self.name),
                (!self.tip.is_empty()).then(|| SearchKey::new(&self.tip)),
            )
        });
        match tip {
            Some(tip) => q.score(&[(name, &self.name), (tip, &self.tip)]),
            None => q.score(&[(name, &self.name)]),
        }
    }
}

#[derive(Default)]
pub(super) struct Filter {
    pub(super) text: String,
    changed: bool,
    entries: Vec<Option<Label>>,
    ranked: Vec<(u32, usize)>,
    selected: Option<usize>,
    start: usize,
    wheel: i32,
    pointer: Option<(u32, (f32, f32))>,
    right: Option<(u32, Target)>,
}

impl Filter {
    fn end(&self) -> usize {
        (self.start + PAGE).min(self.ranked.len())
    }

    fn result(&self, pos: usize) -> Option<(u32, Target)> {
        let slot = self.ranked.get(pos)?.1;
        Some((ID_ICON + slot as u32, self.entries.get(slot)?.as_ref()?.target))
    }

    pub(super) fn choice(&self) -> Option<(u32, Target)> {
        if self.changed {
            return None;
        }
        let i = self.selected?;
        (self.start..self.end())
            .contains(&i)
            .then(|| self.result(i))
            .flatten()
    }

    pub(super) fn visible(&self, id: u32, held: Target) -> bool {
        !self.changed && (self.start..self.end()).any(|p| self.result(p) == Some((id, held)))
    }

    // Even before the next paint, an update can withdraw a result,
    // replace its label or move the hit to another app.
    pub(super) fn still_matches(&self, id: u32, ic: &Icon) -> bool {
        let Some(slot) = id.checked_sub(ID_ICON) else {
            return false;
        };
        let Some(Some(item)) = self.entries.get(slot as usize) else {
            return false;
        };
        self.visible(id, Target::of(ic)) && labels(ic) == (item.name.as_str(), item.tip.as_str())
    }

    fn sync(&mut self, grid: &Grid, icons: &[Icon], shown: &[Option<Target>]) {
        let previous = self.choice().map(|(_, t)| t);
        let mut refresh = self.changed || self.entries.len() != shown.len();
        self.entries.resize_with(shown.len(), || None);
        for (slot, target) in shown.iter().enumerate() {
            let item = &mut self.entries[slot];
            let Some(target) = *target else {
                refresh |= item.take().is_some();
                continue;
            };
            let Some(icon) = grid.index(slot).and_then(|i| icons.get(i)) else {
                refresh |= item.take().is_some();
                continue;
            };
            let (name, tip) = labels(icon);
            if item
                .as_ref()
                .is_some_and(|l| l.target == target && l.name == name && l.tip == tip)
            {
                continue;
            }
            *item = Some(Label {
                target,
                name: name.into(),
                tip: tip.into(),
                keys: None,
            });
            refresh = true;
        }
        if !refresh {
            return;
        }
        let terms = (!self.text.trim().is_empty()).then(|| Query::new(&self.text));
        self.ranked.clear();
        for (slot, item) in self.entries.iter_mut().enumerate() {
            let Some(label) = item else {
                continue;
            };
            if let Some(score) = terms.as_ref().map_or(Some(0), |q| label.score(q)) {
                self.ranked.push((score, slot));
            }
        }
        if terms.is_some() {
            self.ranked.sort_unstable();
        }
        self.selected = if self.changed {
            self.start = 0;
            (!self.ranked.is_empty() && terms.is_some()).then_some(0)
        } else {
            // Never give Enter to a successor after a re-registration.
            previous.and_then(|t| {
                self.ranked
                    .iter()
                    .position(|&(_, i)| self.entries[i].as_ref().is_some_and(|e| e.target == t))
            })
        };
        self.changed = false;
        self.reveal();
    }

    fn reveal(&mut self) {
        if let Some(i) = self.selected {
            if i < self.start {
                self.start = i;
            } else if i >= self.start + PAGE {
                self.start = i + 1 - PAGE;
            }
        }
        self.start = self.start.min(self.ranked.len().saturating_sub(PAGE));
    }

    fn invalidate(&mut self) {
        self.changed = true;
        self.pointer = None;
        self.right = None;
        self.selected = None;
        self.wheel = 0;
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.invalidate();
    }

    pub(super) fn input(&mut self, c: char) {
        match c {
            '\x08' if !self.text.is_empty() => {
                self.text.pop();
            }
            c if !c.is_control() && self.text.chars().count() < 64 => self.text.push(c),
            _ => return,
        }
        self.invalidate();
    }

    pub(super) fn arrows(&mut self, vk: u32) {
        let n = self.ranked.len();
        if n == 0 || self.changed {
            return;
        }
        let i = self.selected.unwrap_or(self.start);
        self.selected = Some(match vk {
            0x26 => self.selected.map_or(self.end() - 1, |k| k.saturating_sub(1)),
            0x28 => self.selected.map_or(self.start, |k| (k + 1).min(n - 1)),
            0x21 => i.saturating_sub(PAGE),
            0x22 => (i + PAGE).min(n - 1),
            0x24 => 0,
            0x23 => n - 1,
            _ => return,
        });
        self.pointer = None;
        self.right = None;
        self.wheel = 0;
        self.reveal();
    }

    pub(super) fn scroll(&mut self, delta: i32) {
        if self.ranked.len() <= PAGE || self.changed {
            return;
        }
        self.wheel = self.wheel.saturating_add(delta);
        let steps = self.wheel / 120;
        self.wheel %= 120;
        if steps == 0 {
            return;
        }
        let before = self.start;
        self.start = before
            .saturating_add_signed(-(steps as isize))
            .min(self.ranked.len() - PAGE);
        if self.start != before {
            self.selected = self.selected.map(|i| self.start + i.saturating_sub(before));
            self.pointer = None;
            self.right = None;
        }
    }

    pub(super) fn press(&mut self, id: u32, p: (f32, f32)) {
        self.pointer = Some((id, p));
    }
    pub(super) fn drag(&mut self, p: (f32, f32)) {
        if self
            .pointer
            .is_some_and(|(_, start)| (p.0 - start.0).hypot(p.1 - start.1) >= 5.)
        {
            self.pointer = None;
        }
    }
    pub(super) fn release(&mut self) -> Option<u32> {
        self.pointer.take().map(|(id, _)| id)
    }
    pub(super) fn right_down(&mut self, pair: Option<(u32, Target)>) {
        self.right = pair;
    }
    pub(super) fn right_up(&mut self) -> Option<(u32, Target)> {
        self.right.take()
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, grid: &Grid, icons: &[Icon], shown: &[Option<Target>]) -> f32 {
        self.sync(grid, icons, shown);
        let w = ui.w;
        if ui.hit(BACK, 0., 0., 27., 30.) {
            ui.fill(0., 0., 26., 30., 8., white(36));
        }
        ui.glyph(12., 15., '\u{E72B}', 13., white(230));
        ui.hit(FIELD, 28., 0., w - 28., 30.);
        ui.fill(28., 0., w - 28., 30., 9., white(20));
        ui.outline(28., 0., w - 28., 30., 9., 1.2, (108, 189, 255, 234));
        if !self.text.is_empty() {
            let over = ui.hit(CLEAR, w - 27., 0., 27., 30.);
            ui.glyph(w - 14., 15., '\u{E711}', 10., white(if over { 255 } else { 185 }));
        }
        let available = w - 38. - if self.text.is_empty() { 8. } else { 27. };
        if !ui.composing_search(&self.text, 38., 15., available, 13., white(250)) {
            let width = if self.text.is_empty() {
                ui.text_mid(
                    41.,
                    15.,
                    t("Name, pinyin or initials"),
                    12.,
                    400,
                    white(174),
                    available - 3.,
                );
                0.
            } else {
                let mut tail = self.text.as_str();
                if ui.smooth_label_width(tail, 13.) > available - 2. {
                    let mut offsets = [0usize; 64];
                    let mut n = 0;
                    for (i, _) in tail.char_indices().take(offsets.len()) {
                        offsets[n] = i;
                        n += 1;
                    }
                    let begin = offsets[..n]
                        .partition_point(|&i| ui.smooth_label_width(&tail[i..], 13.) > available - 2.);
                    tail = &tail[offsets[..n].get(begin).copied().unwrap_or(tail.len())..];
                }
                ui.smooth_label_mid(38., 15., tail, 13., white(252), Some(available))
            };
            let x = 38. + width;
            ui.search_caret(x, 7., 16.);
            ui.fill(x, 7., 1.2, 16., 0.6, (111, 203, 255, 255));
        }

        let n = self.ranked.len();
        if n == 0 {
            let msg = t("No Results");
            let width = ui.text_w(msg, 13., 500);
            ui.text_mid(
                ((w - width) * 0.5).max(2.),
                63.,
                msg,
                13.,
                500,
                white(192),
                w - 4.,
            );
            return 94.;
        }
        let through = self.end();
        let mut edge = w - 3.;
        if n > PAGE {
            for (id, enabled, glyph) in [
                (NEXT, through < n, '\u{E70D}'),
                (PREV, self.start > 0, '\u{E70E}'),
            ] {
                edge -= 23.;
                if enabled && ui.hit(id, edge, 32., 23., 23.) {
                    ui.fill(edge, 32., 23., 23., 7., white(31));
                }
                ui.glyph(
                    edge + 11.5,
                    43.5,
                    glyph,
                    10.,
                    white(if enabled { 219 } else { 78 }),
                );
            }
        }
        let count = if n > PAGE {
            format!("{}–{} / {}", self.start + 1, through, n)
        } else {
            n.to_string()
        };
        let cw = ui.text_w(&count, 11., 500);
        ui.text_mid(edge - cw - 2., 43.5, &count, 11., 500, white(180), cw + 2.);
        ui.text_mid(
            3.,
            43.5,
            t("Background apps"),
            11.,
            500,
            white(174),
            edge - cw - 14.,
        );
        for (row, index) in (self.start..through).enumerate() {
            let slot = self.ranked[index].1;
            let id = ID_ICON + slot as u32;
            let Some(icon) = grid.index(slot).and_then(|i| icons.get(i)) else {
                continue;
            };
            let Some(item) = &self.entries[slot] else {
                continue;
            };
            let y = TOP + row as f32 * ROW;
            let hover = ui.hit(id, 0., y, w, ROW);
            if self.selected == Some(index) {
                ui.fill(
                    0.,
                    y,
                    w,
                    ROW - 1.,
                    8.,
                    (17, 110, 200, if hover { 238 } else { 203 }),
                );
            } else if hover {
                ui.fill(0., y, w, ROW - 1., 8., white(36));
            }
            if let Some(img) = &icon.image {
                ui.image(img, 8., y + 8., 20., 20.);
            }
            if item.tip.is_empty() {
                let title = if item.name.is_empty() {
                    t("Background apps")
                } else {
                    &item.name
                };
                ui.text_mid(36., y + 17.5, title, 13., 500, white(248), w - 41.);
            } else {
                ui.text_mid(36., y + 10., &item.name, 12.5, 500, white(248), w - 41.);
                ui.text_mid(36., y + 25., &item.tip, 10.5, 400, white(183), w - 41.);
            }
        }
        TOP + (through - self.start) as f32 * ROW
    }
}

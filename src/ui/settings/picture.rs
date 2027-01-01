//! The small picture of the screen on the Layout page: where the dock, the top bar and everything on them are drawn, and
//! where an item dropped on it goes. Pure.

use crate::ui::config::{BarForm, Config, Edge};
use crate::ui::draw::R;

/// What a tile stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// An item: its zone and place there (see `Config::zone`).
    Item(usize, usize),
    Start,
    Apps,
}

#[derive(Clone, Copy, Debug)]
pub struct Tile {
    pub r: R,
    pub part: Part,
}

/// A place an item can be dropped: before the `at`th item of `zone`.
#[derive(Clone, Copy, Debug)]
pub struct Gap {
    pub zone: usize,
    pub at: usize,
    pub x: f32,
    pub y: f32,
}

/// The dock or the top bar.
#[derive(Clone, Debug)]
pub struct Strip {
    pub edge: Edge,
    pub r: R,
    pub form: BarForm,
    /// What is behind its tiles, for its form.
    pub pills: Vec<R>,
    pub tiles: Vec<Tile>,
    pub gaps: Vec<Gap>,
    pub tile: f32,
}

#[derive(Clone, Debug)]
pub struct Picture {
    pub frame: R,
    pub dock: Strip,
    pub bar: Strip,
}

const THICK: f32 = 36.0;
const EDGE: f32 = 8.0;
const PAD: f32 = 5.0;
const GAP: f32 = 4.0;

/// A run of tiles: what is on it, with the zones' gaps between them.
enum Bit {
    Gap(usize, usize),
    Tile(Part),
}

fn zone_bits(c: &Config, z: usize) -> Vec<Bit> {
    let n = c.zone(z).len();
    let mut v = Vec::new();
    for i in 0..n {
        // Switched off, the start button is nowhere.
        if c.start_button == "none" && c.zone(z)[i] == "start" {
            continue;
        }
        v.push(Bit::Gap(z, i));
        v.push(Bit::Tile(Part::Item(z, i)));
    }
    v.push(Bit::Gap(z, n));
    v
}

/// How many tiles wide a part is.
fn units(p: Part) -> f32 {
    if p == Part::Apps { 3.0 } else { 1.0 }
}

fn strip(edge: Edge, r: R, groups: Vec<Vec<Bit>>, align: &str, form: BarForm) -> Strip {
    let vertical = edge.vertical();
    let len = if vertical { r.h } else { r.w };
    let parts = |g: &Vec<Bit>| g.iter().filter_map(|b| if let Bit::Tile(p) = b { Some(*p) } else { None }).collect::<Vec<_>>();
    let all: Vec<Part> = groups.iter().flat_map(&parts).collect();
    let n: f32 = all.iter().map(|p| units(*p)).sum();
    // As big as fits: every tile, the space between them and between the groups.
    let between = 10.0;
    let full = groups.iter().filter(|g| !parts(g).is_empty()).count() as f32;
    let spare = (all.len() as f32 - full).max(0.0) * GAP + full * 2.0 * PAD + (full - 1.0).max(0.0) * between;
    let tile = ((len - spare) / n.max(1.0)).clamp(8.0, THICK - 2.0 * PAD);
    let size = |g: &Vec<Bit>| {
        let p = parts(g);
        if p.is_empty() { 0.0 } else { p.iter().map(|p| units(*p) * tile).sum::<f32>() + (p.len() - 1) as f32 * GAP + 2.0 * PAD }
    };
    let (a, b, z) = (size(&groups[0]), size(&groups[1]), size(&groups[2]));
    let lo = if a > 0.0 { a + between } else { 0.0 };
    let hi = len - b - if z > 0.0 { z + between } else { 0.0 };
    let mid = match align {
        "start" => lo,
        "end" => hi,
        _ => ((len - b) / 2.0).min(hi).max(lo),
    };
    let mut s = Strip { edge, r, form, pills: Vec::new(), tiles: Vec::new(), gaps: Vec::new(), tile };
    let cross = (THICK - tile) / 2.0;
    // Along the strip and across it, to the picture.
    let at = |u: f32, l: f32| if vertical { R::new(r.x + cross, r.y + u, tile, l) } else { R::new(r.x + u, r.y + cross, l, tile) };
    // From the screen's edge on.
    let out = |p: R| match edge {
        Edge::Top => R::new(p.x, p.y - EDGE, p.w, p.h + EDGE),
        Edge::Bottom => R::new(p.x, p.y, p.w, p.h + EDGE),
        Edge::Left => R::new(p.x - EDGE, p.y, p.w + EDGE, p.h),
        Edge::Right => R::new(p.x, p.y, p.w + EDGE, p.h),
    };
    if n > 0.0 {
        match form {
            BarForm::Floating => s.pills.push(r),
            BarForm::Bar if vertical => s.pills.push(out(r)),
            BarForm::Bar => s.pills.push(out(R::new(r.x - EDGE, r.y, r.w + 2.0 * EDGE, r.h))),
            _ => {}
        }
    }
    for (g, (from, w)) in groups.iter().zip([(0.0, a), (mid, b), (len - z, z)]) {
        if !form.whole() && w > 0.0 {
            let p = if vertical { R::new(r.x, r.y + from, r.w, w) } else { R::new(r.x + from, r.y, w, r.h) };
            s.pills.push(if form == BarForm::Hanging { out(p) } else { p });
        }
        let mut u = from + if w > 0.0 { PAD } else { 0.0 };
        let first = u;
        for bit in g {
            match bit {
                Bit::Gap(zone, i) => {
                    let g = (u - if u > first { GAP / 2.0 } else { 2.0 }).clamp(0.0, len);
                    s.gaps.push(Gap { zone: *zone, at: *i, x: if vertical { r.cx() } else { r.x + g }, y: if vertical { r.y + g } else { r.cy() } });
                }
                Bit::Tile(p) => {
                    let l = units(*p) * tile;
                    s.tiles.push(Tile { r: at(u, l), part: *p });
                    u += l + GAP;
                }
            }
        }
    }
    s
}

pub fn picture(c: &Config, frame: R) -> Picture {
    let side = |e: Edge, other: Edge| {
        let f = frame.inset(EDGE);
        match e {
            Edge::Top => R::new(f.x, f.y, f.w, THICK),
            Edge::Bottom => R::new(f.x, f.bottom() - THICK, f.w, THICK),
            // Clear of the other one, when that runs along the top or the bottom.
            Edge::Left | Edge::Right => {
                let top = if other == Edge::Top { THICK + EDGE } else { 0.0 };
                let end = if other == Edge::Bottom { THICK + EDGE } else { 0.0 };
                R::new(if e == Edge::Left { f.x } else { f.right() - THICK }, f.y + top, THICK, f.h - top - end)
            }
        }
    };
    let mut main = zone_bits(c, 3);
    // Beside the apps, unless it is one of the items.
    if c.start_by_apps() {
        main.push(Bit::Tile(Part::Start));
    }
    if c.apps_in_dock() {
        main.push(Bit::Tile(Part::Apps));
    }
    main.extend(zone_bits(c, 4));
    Picture {
        frame,
        dock: strip(c.dock_edge, side(c.dock_edge, c.bar_edge), vec![zone_bits(c, 5), main, zone_bits(c, 6)], &c.dock_align, if c.dock_is_bar() { BarForm::Bar } else { BarForm::Islands }),
        bar: strip(c.bar_edge, side(c.bar_edge, c.dock_edge), vec![zone_bits(c, 0), zone_bits(c, 1), zone_bits(c, 2)], "center", c.bar_form()),
    }
}

impl Picture {
    /// Where an item let go at `(x, y)` lands: the nearest place on the strip there; None when it is on neither.
    pub fn drop_at(&self, x: f32, y: f32) -> Option<Gap> {
        let on = |s: &Strip| s.r.inset(-12.0).contains(x, y);
        let s = if on(&self.bar) {
            &self.bar
        } else if on(&self.dock) {
            &self.dock
        } else {
            return None;
        };
        let d = |g: &Gap| if s.edge.vertical() { (g.y - y).abs() } else { (g.x - x).abs() };
        s.gaps.iter().min_by(|a, b| d(a).total_cmp(&d(b))).copied()
    }
}

/// Puts `item` in a gap. Its own old place is taken out first, so a later gap of the same zone moves down by one. Pure.
pub fn place(c: &mut Config, item: &str, g: Gap) {
    let was = c.zone(g.zone).iter().position(|i| i == item);
    let at = if was.is_some_and(|w| w < g.at) { g.at - 1 } else { g.at };
    c.place_item(item, Some((g.zone, at)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: R = R { x: 100.0, y: 50.0, w: 600.0, h: 230.0 };

    #[test]
    fn the_start_button_is_beside_the_apps_until_it_is_an_item() {
        let mut c = Config::default();
        assert!(picture(&c, F).dock.tiles.iter().any(|t| t.part == Part::Start));
        c.place_item("start", Some((0, 0)));
        let p = picture(&c, F);
        assert!(!p.dock.tiles.iter().any(|t| t.part == Part::Start), "not twice");
        assert!(p.bar.tiles.iter().any(|t| t.part == Part::Item(0, 0)), "on the top bar's left");
        // With nothing else on the dock, the dock holds nothing: the button is on the bar.
        c.dock_apps = false;
        assert!(c.dock_is_empty());
        c.place_item("start", None);
        assert!(!c.dock_is_empty(), "back beside where the apps would be");
        // Switched off, it is no item either: a bar or a dock with nothing else on it is empty.
        for z in 0..crate::ui::config::ZONE_COUNT {
            let mut c = Config { start_button: "none".into(), dock_apps: false, ..Config::default() };
            for i in crate::ui::config::BAR_ITEMS {
                c.place_item(i.0, None);
            }
            c.place_item("start", Some((z, 0)));
            assert!(c.bar_is_empty() && c.dock_is_empty(), "zone {z}");
            let p = picture(&c, F);
            assert!(p.bar.tiles.is_empty() && p.dock.tiles.is_empty(), "zone {z}");
            c.start_button = "windows".into();
            assert_eq!((c.bar_is_empty(), c.dock_is_empty()), (z > 2, z <= 2), "zone {z}");
        }
    }

    #[test]
    fn the_apps_are_in_the_dock_until_they_are_an_item() {
        let mut c = Config::default();
        assert!(c.apps_in_dock());
        assert!(picture(&c, F).dock.tiles.iter().any(|t| t.part == Part::Apps));
        c.place_item("apps", Some((1, 0)));
        let p = picture(&c, F);
        assert!(!c.apps_in_dock());
        assert!(!p.dock.tiles.iter().any(|t| t.part == Part::Apps), "not twice");
        assert!(p.bar.tiles.iter().any(|t| t.part == Part::Item(1, 0)), "in the top bar's centre");
        // Switched off, they are nowhere, wherever the item is.
        c.dock_apps = false;
        assert!(!c.apps_in_dock());
    }

    #[test]
    fn everything_fits_inside() {
        let mut c = Config::default();
        // Every item on one zone, on each edge in turn.
        for (e, z) in [(Edge::Bottom, 6), (Edge::Left, 4), (Edge::Right, 5), (Edge::Top, 3)] {
            c.set_edge(true, e);
            for i in crate::ui::config::BAR_ITEMS.iter() {
                c.place_item(i.0, Some((z, usize::MAX)));
            }
            let p = picture(&c, F);
            assert_eq!(p.dock.tiles.len(), crate::ui::config::BAR_ITEMS.len(), "every item: the start button and the apps are among them here");
            if e.vertical() {
                continue; // Smallest tiles: it may run over, along its edge only.
            }
            for t in &p.dock.tiles {
                assert!(t.r.x >= F.x && t.r.right() <= F.right() + 0.5 && t.r.y >= F.y && t.r.bottom() <= F.bottom(), "{e:?} {:?}", t.r);
            }
        }
    }

    #[test]
    fn the_picture_has_the_bars_form() {
        let mut c = Config::default();
        let pills = |c: &Config| picture(c, F).bar.pills;
        let (floats, n) = (pills(&c)[0].y, pills(&c).len());
        assert!(n > 1 && floats > F.y);
        c.bar_style = "hanging".into();
        assert!(pills(&c).len() == n && pills(&c).iter().all(|p| p.y == F.y));
        c.bar_style = "floating".into();
        assert!(matches!(pills(&c)[..], [p] if p.y > F.y && p.x > F.x));
        c.bar_style = "bar".into();
        assert!(matches!(pills(&c)[..], [p] if p.y == F.y && p.x == F.x && p.w == F.w));
        c.bar_style = "clear".into();
        assert!(pills(&c).is_empty());
    }

    #[test]
    fn dropped_where_it_is_let_go() {
        let mut c = Config::default();
        c.right = vec!["tray".into(), "status".into(), "bell".into()];
        let p = picture(&c, F);
        // Before the first of the right part.
        let first = p.bar.tiles.iter().find(|t| t.part == Part::Item(2, 0)).unwrap().r;
        let g = p.drop_at(first.x + 1.0, first.cy()).unwrap();
        assert_eq!((g.zone, g.at), (2, 0));
        // From the first place to after the last: it ends last, the rest keep their order.
        let last = p.bar.tiles.iter().find(|t| t.part == Part::Item(2, 2)).unwrap().r;
        let g = p.drop_at(last.right() - 1.0, last.cy()).unwrap();
        place(&mut c, "tray", g);
        assert_eq!(c.right, ["status", "bell", "tray"]);
        // The middle of the screen is neither.
        assert!(p.drop_at(F.cx(), F.cy()).is_none());
        // The island stays on the top bar.
        let d = p.dock.r;
        assert!(p.drop_at(d.cx(), d.cy()).is_some());
    }

    #[test]
    fn an_empty_zone_can_be_dropped_on() {
        let mut c = Config::default();
        (c.left, c.center, c.right) = (vec![], vec![], vec![]);
        let p = picture(&c, F);
        assert!(p.bar.tiles.is_empty() && p.bar.pills.is_empty());
        let zones: Vec<usize> = [p.bar.r.x + 5.0, p.bar.r.cx(), p.bar.r.right() - 5.0].iter().map(|x| p.drop_at(*x, p.bar.r.cy()).unwrap().zone).collect();
        assert_eq!(zones, [0, 1, 2]);
    }
}

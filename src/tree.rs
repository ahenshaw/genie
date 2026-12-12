//! Pan-and-zoom pedigree (ancestors) and descendant charts.
//!
//! Layout happens in "world" coordinates; everything is then painted at its
//! real on-screen size (fonts are sized `size × zoom`) rather than drawn at
//! 1:1 and scaled as a bitmap layer, so text stays crisp at every zoom.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::epaint::CubicBezierShape;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2, pos2, vec2,
};
use elegance::{Button, ButtonSize, Segment, SegmentedControl, SegmentedSize, Theme, glyphs};

use crate::app::Action;
use crate::fonts;
use crate::homepath::{self, HomePath};
use crate::model::{Document, PersonSummary, Relation};
use crate::tidy::{self, TidyNode};
use crate::views::person_context_menu;
use crate::widgets::{dashed_rect, fit_text, mix, paint_avatar, sex_color};

const BOX_W: f32 = 220.0;
const BOX_H: f32 = 64.0;
const ADD_H: f32 = 44.0;
const GAP_X: f32 = 64.0;
const GAP_Y: f32 = 14.0;
const GAP_V: f32 = 72.0;
const COUPLE_GAP: f32 = 24.0;
/// Horizontal gap between neighbouring boxes in the upward pedigree.
const PEDIGREE_GAP: f32 = 16.0;
/// Horizontal gap between neighbouring descendant subtrees.
const DESC_GAP: f32 = 28.0;
/// In the sideways descendant chart, the gaps between partners stacked in
/// a column and between neighbouring subtrees: partners sit closer.
const SIDE_COUPLE_GAP: f32 = 16.0;
const SIDE_DESC_GAP: f32 = 36.0;
/// Children stacked in a column hang this far right of their spine.
const STACK_INDENT: f32 = 28.0;
/// Room right of a stacked box for its "more below" count.
const STACK_TAIL: f32 = 44.0;
/// Stack a family's children once there are at least this many leaves.
const STACK_MIN: usize = 3;
const MODE_ANCESTORS: usize = 0;
const MODE_BOTH: usize = 2;
const GENERATIONS: [&str; 5] = ["3", "4", "5", "6", "7"];
const ZOOM_MIN: f32 = 0.08;
const ZOOM_MAX: f32 = 1.75;
/// Below this zoom only box outlines are drawn; text would be illegible.
const DETAIL_ZOOM: f32 = 0.35;
/// The "siblings" box beside the centre person; it stands in for them in
/// the arrow keys' list of boxes.
const STUB: &str = "\u{1}siblings";
/// The partner box below the centre person in the sideways Ancestors
/// chart, which shows no partners otherwise.
const PARTNER: &str = "\u{1}partner";
const STUB_W: f32 = 150.0;
const STUB_H: f32 = 44.0;
/// The open sibling list's rows, in screen points (it doesn't zoom).
const ROW_H: f32 = 40.0;
const LIST_W: f32 = 260.0;
const DOWN: Vec2 = vec2(0.0, 1.0);
/// How long boxes take to glide to their new places, in seconds.
const GLIDE: f64 = 0.35;
/// A swipe on a touch screen is a drag this quick and this long (in
/// screen points), mostly along one axis; a slower one pans.
const FLICK_SECS: f64 = 0.35;
const FLICK_MIN: f32 = 40.0;

pub struct TreeView {
    mode: usize,
    gens_idx: usize,
    /// Screen offset of the world origin from the canvas' top-left.
    pan: Vec2,
    zoom: f32,
    fit_pending: bool,
    last_bounds: Option<Rect>,
    last_key: Option<(String, usize, usize, bool)>,
    /// Every chart drawn sideways: generations left to right, ancestors
    /// to the right and descendants to the left. Otherwise down the page.
    sideways: bool,
    /// Each person's box in the last frame, in world coordinates.
    boxes: Vec<(String, Rect)>,
    /// After an arrow key: who it moved to, from whom, and where on the
    /// canvas their box was, so the new tree is drawn with them there.
    stepped: Option<Step>,
    /// The steps that led here, oldest first: each opposite key takes one
    /// back, so → → → then ← ← ← ends where it began.
    trail: Vec<Crumb>,
    /// The centre person's siblings, opened from the siblings box.
    siblings: Option<SiblingList>,
    /// Who the partner box (in `boxes` as [`PARTNER`]) names. It stands in
    /// for them in a glide, so they rise from it into the centre, and the
    /// person left behind sinks into it.
    partner: Option<String>,
    /// Where each person's box was on screen last frame (canvas-relative),
    /// as shown, so the next layout can glide from there.
    shown: HashMap<String, Vec2>,
    glide: Option<Glide>,
    /// The drag under way, which may turn out to be a swipe.
    flick: Option<Flick>,
}

/// A drag that may be a swipe: where and when it began, where the
/// finger is now, and whether it's a finger at all.
struct Flick {
    origin: Pos2,
    start: f64,
    last: Pos2,
    touch: bool,
}

/// The arrow key a swipe stands for: the chart follows the finger, so
/// swiping left brings in what's to the right, like →.
fn flick_key(moved: Vec2, secs: f64) -> Option<egui::Key> {
    use egui::Key;
    let (ax, ay) = (moved.x.abs(), moved.y.abs());
    if secs > FLICK_SECS || ax.max(ay) < FLICK_MIN {
        return None;
    }
    if ax >= 2.0 * ay {
        Some(if moved.x < 0.0 { Key::ArrowRight } else { Key::ArrowLeft })
    } else if ay >= 2.0 * ax {
        Some(if moved.y < 0.0 { Key::ArrowDown } else { Key::ArrowUp })
    } else {
        None
    }
}

/// Boxes moving from the old layout to a new one.
struct Glide {
    start: f64,
    /// Each person's starting offset from their new place, on screen.
    from: HashMap<String, Vec2>,
}

struct SiblingList {
    root: String,
    /// Everyone in birth order, the centre person among them.
    rows: Vec<String>,
    highlight: usize,
}

impl SiblingList {
    /// Opens on whoever is next to the centre person, or on `prefer`.
    fn new(doc: &Document, root: &str, prefer: Option<&str>) -> Option<Self> {
        let rows = sibling_rows(doc, root);
        if rows.len() < 2 {
            return None;
        }
        let me = rows.iter().position(|x| x == root).unwrap_or(0);
        let next = if me > 0 { me - 1 } else { me + 1 };
        let highlight = prefer.and_then(|p| rows.iter().position(|x| x == p)).filter(|&i| i != me).unwrap_or(next);
        Some(Self { root: root.to_string(), rows, highlight })
    }
}

/// The centre person and their brothers and sisters, eldest first; those
/// with no birth year last.
fn sibling_rows(doc: &Document, root: &str) -> Vec<String> {
    let mut rows = doc.siblings(root);
    rows.push(root.to_string());
    rows.sort_by_key(|x| doc.person(x).and_then(|p| p.birth_year).unwrap_or(i32::MAX));
    rows
}

/// What happened at the siblings box this frame.
enum StubEvent {
    None,
    Toggle,
    Choose(usize),
}

/// One step on the trail: who it went from and to, and how.
struct Crumb {
    to: String,
    from: String,
    dir: Vec2,
    mode: (usize, bool),
}

struct Step {
    to: String,
    from: String,
    /// The arrow that made it; its opposite retraces it. Zero for a
    /// sibling chosen from the list, which no arrow takes back: the keys
    /// beside them are for their partners.
    dir: Vec2,
    /// The chart it was made in, and which way round; in another the keys
    /// mean other things.
    mode: (usize, bool),
    /// Used once, on arriving.
    at: Option<Vec2>,
}

impl Default for TreeView {
    fn default() -> Self {
        Self { mode: 0, gens_idx: 1, pan: Vec2::ZERO, zoom: 1.0, fit_pending: true, last_bounds: None, last_key: None, sideways: true, boxes: Vec::new(), stepped: None, trail: Vec::new(), siblings: None, partner: None, shown: HashMap::new(), glide: None, flick: None }
    }
}

/// Maps world coordinates to the screen while drawing one frame.
struct Canvas<'a> {
    doc: &'a Document,
    root: &'a str,
    /// The way back to the home person, highlighted and never cut short.
    path: Option<Arc<HomePath>>,
    actions: &'a mut Vec<Action>,
    origin: Pos2,
    zoom: f32,
    clip: Rect,
    /// Every person's box drawn, in world coordinates, for the arrow keys.
    boxes: Vec<(String, Rect)>,
    /// Mid-glide: how far each person's box still is from its place.
    offsets: HashMap<String, Vec2>,
    /// Mid-glide: the opacity of lines and of boxes new to the view.
    fade: f32,
    /// People drawn so far this frame; only a first box glides.
    seen: HashSet<String>,
}

impl TreeView {
    fn generations_picker(&mut self, ui: &mut Ui) {
        let p = Theme::current(ui.ctx()).palette;
        // On a phone the label goes if there's no room for it.
        let labelled = !crate::widgets::compact(ui.ctx()) || ui.available_width() > 250.0;
        if labelled {
            ui.label(RichText::new("Generations").size(12.0).color(p.text_muted));
        }
        ui.add(SegmentedControl::new(&mut self.gens_idx, GENERATIONS).size(SegmentedSize::Small).id_salt("tree_gens")).on_hover_text("Generations shown");
        if self.mode == MODE_BOTH && ui.available_width() > 60.0 {
            ui.label(RichText::new("each way").size(12.0).color(p.text_faint));
        }
    }

    fn orientation_picker(&mut self, ui: &mut Ui) {
        let mut orient = usize::from(self.sideways);
        ui.add(
            SegmentedControl::from_segments(
                &mut orient,
                [
                    Segment::text("Down").hover_text("Ancestors above, descendants below"),
                    Segment::text("Sideways").hover_text("Ancestors to the right, descendants to the left"),
                ],
            )
            .size(SegmentedSize::Small)
            .id_salt("tree_orient"),
        );
        self.sideways = orient == 1;
    }

    pub fn show_both(&mut self) {
        self.mode = MODE_BOTH;
    }

    /// Whether the charts are drawn sideways (remembered between sessions).
    pub fn sideways(&self) -> bool {
        self.sideways
    }

    pub fn set_sideways(&mut self, sideways: bool) {
        self.sideways = sideways;
    }

    /// The arrow that crosses to a partner: → down the page, ↓ sideways.
    fn across(&self) -> Vec2 {
        if self.sideways { DOWN } else { vec2(1.0, 0.0) }
    }

    pub fn show(&mut self, ui: &mut Ui, doc: &Document, selected: Option<&str>, actions: &mut Vec<Action>) {
        let p = Theme::current(ui.ctx()).palette;
        let Some(root) = selected.filter(|x| doc.person(x).is_some()) else {
            crate::widgets::muted(ui, "Select someone to see their tree.");
            return;
        };
        let gens = self.gens_idx + 3;

        ui.horizontal(|ui| {
            ui.add(
                SegmentedControl::from_segments(
                    &mut self.mode,
                    [
                        Segment::text("Ancestors").hover_text("Parents, grandparents… fanning out to the right"),
                        Segment::text("Descendants").hover_text("Partners, children, grandchildren… downward"),
                        Segment::text("Both").hover_text("Ancestors above and descendants below the selected person"),
                    ],
                )
                .size(SegmentedSize::Small)
                .id_salt("tree_mode"),
            );
            // On a phone, the orientation and generations get a row of their own below.
            let compact = crate::widgets::compact(ui.ctx());
            if !compact {
                self.orientation_picker(ui);
                ui.add_space(12.0);
                self.generations_picker(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new(format!("{}  Fit", glyphs::ZOOM_OUT)).outline().size(ButtonSize::Small)).clicked() {
                    self.fit_pending = true;
                }
                // Each only if it fits beside the chart buttons.
                if ui.available_width() > 48.0 && ui.add(Button::new("1:1").outline().size(ButtonSize::Small)).on_hover_text("Actual size").clicked() {
                    self.zoom_to(1.0, self.last_canvas_center(ui));
                }
                if ui.available_width() > 48.0 {
                    ui.label(RichText::new(format!("{:.0}%", self.zoom * 100.0)).size(12.0).color(p.text_muted));
                }
                if ui.available_width() > 420.0 {
                    ui.label(RichText::new("Drag to pan · Ctrl+scroll to zoom · click or arrow keys to move").size(12.0).color(p.text_faint));
                }
            });
        });
        if crate::widgets::compact(ui.ctx()) {
            ui.horizontal(|ui| {
                self.orientation_picker(ui);
                ui.add_space(8.0);
                self.generations_picker(ui);
            });
        }
        ui.add_space(8.0);

        let key = (root.to_string(), self.mode, gens, self.sideways);
        if self.last_key.as_ref() != Some(&key) {
            self.fit_pending = true;
            self.last_key = Some(key);
        }

        Frame::new()
            .fill(mix(p.bg, p.card, 0.5))
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(12)
            .show(ui, |ui| {
                let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
                ui.data_mut(|d| d.insert_temp(egui::Id::new("tree_canvas_size"), rect.size()));
                self.handle_input(ui, rect, &resp);
                if self.siblings.as_ref().is_some_and(|l| l.root != root) {
                    self.siblings = None;
                }
                self.arrow_keys(ui, rect, doc, root, actions);

                let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
                child.set_clip_rect(rect.shrink(1.0));
                // Fitting needs the layout's bounds, which drawing produces;
                // on the frame a fit is pending, draw invisibly first.
                let fitting = self.fit_pending;
                if fitting {
                    child.set_invisible();
                }
                // How far along a glide is: 0 at the old places, 1 at the new.
                let now = ui.input(|i| i.time);
                let eased = match &self.glide {
                    Some(g) if !fitting => {
                        let t = ((now - g.start) / GLIDE).clamp(0.0, 1.0) as f32;
                        if t < 1.0 {
                            ui.ctx().request_repaint();
                        }
                        1.0 - (1.0 - t).powi(3)
                    }
                    _ => 1.0,
                };
                if eased >= 1.0 && !fitting {
                    self.glide = None;
                }
                let offsets: HashMap<String, Vec2> = self.glide.as_ref().map(|g| g.from.iter().map(|(x, d)| (x.clone(), *d * (1.0 - eased))).collect()).unwrap_or_default();
                let fade = if self.glide.is_some() { eased } else { 1.0 };
                let bounds = {
                    let path = homepath::find(ui.ctx(), doc, root);
                    // The Ancestors chart shows no partners: a box for the
                    // one the partner key goes to.
                    let partner = (self.mode == MODE_ANCESTORS).then(|| self.key_target(doc, root, self.across(), false)).flatten().map(|(x, _)| x);
                    let mut canvas = Canvas { doc, root, path, actions, origin: rect.min + self.pan, zoom: self.zoom, clip: rect, boxes: Vec::new(), offsets, fade, seen: HashSet::new() };
                    let bounds = match (self.mode, self.sideways) {
                        (MODE_ANCESTORS, true) => canvas.ancestors(&mut child, gens, None),
                        (MODE_ANCESTORS, false) => canvas.ancestors_up(&mut child, gens, Pos2::ZERO, false),
                        (MODE_BOTH, sideways) => canvas.hourglass(&mut child, gens, sideways),
                        (_, sideways) => canvas.descendants(&mut child, gens, sideways),
                    };
                    self.boxes = std::mem::take(&mut canvas.boxes);
                    let mut bounds = bounds;
                    // The partner box first, so an open sibling list covers it.
                    let me = self.boxes.iter().find(|(x, _)| x == root).map(|(_, r)| *r);
                    self.partner = None;
                    if let (Some(to), Some(me)) = (partner, me) {
                        // Below the centre person sideways, beside them down the page.
                        let center = if self.sideways { pos2(me.center().x, me.bottom() + COUPLE_GAP + STUB_H / 2.0) } else { pos2(me.right() + COUPLE_GAP + BOX_W / 2.0, me.center().y) };
                        let at = Rect::from_center_size(center, vec2(BOX_W, STUB_H));
                        let partners = partners_of(doc, root);
                        let nth = partners.iter().position(|x| *x == to).map(|i| (i + 1, partners.len()));
                        let mut faded = child.new_child(UiBuilder::new().max_rect(rect));
                        faded.set_clip_rect(rect.shrink(1.0));
                        // Gliding in from the centre (the person just left) it
                        // needn't fade in as well.
                        if !canvas.offsets.contains_key(&to) {
                            faded.multiply_opacity(fade);
                        }
                        if fitting {
                            faded.set_invisible();
                        }
                        if canvas.partner_stub(&mut faded, at, &to, nth) {
                            // They take this person's place, as with the key.
                            let here = self.pan + me.center().to_vec2() * self.zoom;
                            self.record(Step { to: to.clone(), from: root.to_string(), dir: self.across(), mode: (self.mode, self.sideways), at: Some(here) }, false);
                            canvas.actions.push(Action::Select(to.clone()));
                        }
                        self.boxes.push((PARTNER.to_string(), at));
                        self.partner = Some(to);
                        bounds = bounds.union(at);
                    }
                    // The siblings box: left of the centre person's row, or
                    // above them in the sideways Ancestors chart.
                    let stub = stub_rect(&self.boxes, root, self.sideways).filter(|_| !doc.siblings(root).is_empty());
                    if let Some(stub) = stub {
                        let count = doc.siblings(root).len();
                        let mut faded = child.new_child(UiBuilder::new().max_rect(rect));
                        faded.set_clip_rect(rect.shrink(1.0));
                        faded.multiply_opacity(fade);
                        if fitting {
                            faded.set_invisible();
                        }
                        match canvas.siblings_stub(&mut faded, stub, count, self.siblings.as_ref(), self.sideways) {
                            StubEvent::None => {}
                            StubEvent::Toggle => {
                                self.siblings = match self.siblings.take() {
                                    Some(_) => None,
                                    None => SiblingList::new(doc, root, None),
                                };
                            }
                            StubEvent::Choose(i) => {
                                if let Some(l) = self.siblings.take() {
                                    // A sibling takes this person's place, so their own siblings box is where this one is.
                                    let at = self.boxes.iter().find(|(x, _)| x == root).map(|(_, r)| self.pan + r.center().to_vec2() * self.zoom);
                                    self.record(Step { to: l.rows[i].clone(), from: root.to_string(), dir: Vec2::ZERO, mode: (self.mode, self.sideways), at }, false);
                                    canvas.actions.push(Action::Select(l.rows[i].clone()));
                                }
                            }
                        }
                        self.boxes.push((STUB.to_string(), stub));
                        bounds = bounds.union(stub);
                    }
                    bounds
                };
                self.last_bounds = Some(bounds.expand(40.0));
                // Arrived by arrow key: same zoom, with the new centre person
                // where their box was, so the eye can follow.
                let arrived = if fitting { self.stepped.as_mut().filter(|s| s.to == root).and_then(|s| s.at.take()) } else { None };
                let root_box = self.boxes.iter().find(|(x, _)| x == root).map(|(_, r)| r.center());
                if let (Some(at), Some(world)) = (arrived, root_box) {
                    self.pan = at - world.to_vec2() * self.zoom;
                    // Then nudge it back in if it spills out of the canvas:
                    // all of it if it fits, else at least the centre person.
                    let tree = Rect::from_min_max((self.pan + bounds.min.to_vec2() * self.zoom).to_pos2(), (self.pan + bounds.max.to_vec2() * self.zoom).to_pos2());
                    let keep = if tree.width() <= rect.width() - 40.0 && tree.height() <= rect.height() - 40.0 {
                        tree
                    } else {
                        let r = self.boxes.iter().find(|(x, _)| x == root).map(|(_, r)| *r).unwrap_or(bounds);
                        Rect::from_min_max((self.pan + r.min.to_vec2() * self.zoom).to_pos2(), (self.pan + r.max.to_vec2() * self.zoom).to_pos2())
                    };
                    let inner = Rect::from_min_size(Pos2::ZERO, rect.size()).shrink(20.0);
                    let push = |lo: f32, hi: f32, min: f32, max: f32| if lo < min { min - lo } else if hi > max { max - hi } else { 0.0 };
                    self.pan += vec2(push(keep.left(), keep.right(), inner.left(), inner.right()), push(keep.top(), keep.bottom(), inner.top(), inner.bottom()));
                    self.fit_pending = false;
                    self.start_glide(now);
                    ui.ctx().request_repaint();
                } else if fitting {
                    self.fit(rect, bounds.expand(40.0));
                    self.start_glide(now);
                    self.fit_pending = false;
                    ui.ctx().request_repaint();
                } else {
                    self.remember_shown(now);
                }
            });
    }

    fn last_canvas_center(&self, ui: &Ui) -> Vec2 {
        ui.data(|d| d.get_temp::<Vec2>(egui::Id::new("tree_canvas_size"))).unwrap_or(Vec2::ZERO) / 2.0
    }

    fn handle_input(&mut self, ui: &Ui, rect: Rect, resp: &egui::Response) {
        if resp.dragged() {
            self.pan += resp.drag_delta();
            let (origin, start, at, touch) = ui.input(|i| (i.pointer.press_origin(), i.pointer.press_start_time(), i.pointer.interact_pos(), i.any_touches()));
            if self.flick.is_none()
                && let (Some(origin), Some(start)) = (origin, start)
            {
                self.flick = Some(Flick { origin, start, last: origin, touch: false });
            }
            if let Some(f) = self.flick.as_mut() {
                f.last = at.unwrap_or(f.last);
                f.touch |= touch;
            }
        }
        if resp.drag_stopped()
            && let Some(f) = self.flick.take()
        {
            self.swipe(ui, f);
        }
        if !resp.dragged() {
            self.flick = None;
        }
        if !resp.contains_pointer() {
            return;
        }
        let (zoom_delta, scroll, pointer) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.pointer.hover_pos()));
        if zoom_delta != 1.0 {
            let anchor = pointer.map(|p| p - rect.min).unwrap_or(rect.size() / 2.0);
            // egui's per-notch factor is large for a chart; soften it.
            self.zoom_to(self.zoom * zoom_delta.powf(0.6), anchor);
        } else if scroll != Vec2::ZERO {
            self.pan += scroll;
        }
    }

    /// Where each person's (first) box lands on screen with the current
    /// pan and zoom, canvas-relative.
    fn places(&self) -> HashMap<String, Vec2> {
        let mut out = HashMap::new();
        for (x, r) in &self.boxes {
            let x = if x == PARTNER { self.partner.as_ref().unwrap_or(x) } else { x };
            out.entry(x.clone()).or_insert(self.pan + r.center().to_vec2() * self.zoom);
        }
        out
    }

    /// After a new layout: everyone who was on screen glides from there.
    fn start_glide(&mut self, now: f64) {
        let new = self.places();
        // Everyone already in view is in it, those staying put too, so
        // they aren't taken for newcomers and faded in.
        let from: HashMap<String, Vec2> = new.iter().filter_map(|(x, to)| Some((x.clone(), *self.shown.get(x)? - *to))).collect();
        let animate = from.values().any(|d| d.length() > 0.5);
        self.glide = animate.then_some(Glide { start: now, from });
    }

    /// Records where boxes are shown this frame, mid-glide included.
    fn remember_shown(&mut self, now: f64) {
        let mut places = self.places();
        if let Some(g) = &self.glide {
            let t = ((now - g.start) / GLIDE).clamp(0.0, 1.0) as f32;
            let left = (1.0 - t).powi(3);
            for (x, d) in &g.from {
                if let Some(p) = places.get_mut(x) {
                    *p += *d * left;
                }
            }
        }
        self.shown = places;
    }

    /// Makes a step: remembered for the arrival, and on the trail (taken
    /// off it if it goes `back`). A trail that doesn't lead to where the
    /// step starts (someone was picked another way) is dropped first.
    fn record(&mut self, step: Step, back: bool) {
        if back {
            self.trail.pop();
        } else {
            if self.trail.last().is_some_and(|c| c.to != step.from || c.mode != step.mode) {
                self.trail.clear();
            }
            self.trail.push(Crumb { to: step.to.clone(), from: step.from.clone(), dir: step.dir, mode: step.mode });
        }
        self.stepped = Some(step);
    }

    /// The last step on the trail, if it led to `root` in this chart.
    fn arrival(&self, root: &str) -> Option<&Crumb> {
        self.trail.last().filter(|c| c.to == root && c.mode == (self.mode, self.sideways))
    }

    /// Where arrow `dir` goes from `root`, and whether that retraces a
    /// step on the trail: the opposite of an arrow's step goes back, even to
    /// someone this chart doesn't show (children, in the Ancestors chart).
    /// With `mother`, the parent key goes to the mother (else the father)
    /// rather than back the way you came.
    fn key_target(&self, doc: &Document, root: &str, dir: Vec2, mother: bool) -> Option<(String, bool)> {
        let towards_parents = if self.sideways { dir.x > 0.0 } else { dir.y < 0.0 };
        if mother && towards_parents {
            return doc.mother(root).or_else(|| doc.father(root)).map(|x| (x, false));
        }
        let arrival = self.arrival(root);
        if let Some(s) = arrival.filter(|s| s.dir == -dir) {
            return Some((s.from.clone(), true));
        }
        let came_from = arrival.map(|s| s.from.as_str());
        step_target(doc, &self.boxes, root, dir, self.sideways, self.mode != MODE_ANCESTORS, came_from).map(|x| (x, false))
    }

    /// Arrow keys walk the family (see [`step_target`]), making each
    /// person the centre person. The opposite key retraces an arrow's
    /// step, in the same chart. Shift with the parent key goes to the
    /// mother instead of the father.
    fn arrow_keys(&mut self, ui: &Ui, rect: Rect, doc: &Document, root: &str, actions: &mut Vec<Action>) {
        // Not while typing, nor with modifiers (Alt+arrows go back and forward).
        if ui.memory(|m| m.focused().is_some()) {
            return;
        }
        if let Some(list) = self.siblings.as_mut() {
            use egui::{Key, Modifiers};
            // Opened by ←, ← again goes and → closes; in the sideways
            // chart, opened by ↑, Enter goes and ← → close.
            let sideways = self.sideways;
            let (up, down, go, close) = ui.input_mut(|i| {
                let mut k = |key| i.consume_key(Modifiers::NONE, key);
                let (left, right) = (k(Key::ArrowLeft), k(Key::ArrowRight));
                (k(Key::ArrowUp), k(Key::ArrowDown), k(Key::Enter) | (left && !sideways), k(Key::Escape) | right | (left && sideways))
            });
            if up {
                list.highlight = list.highlight.saturating_sub(1);
            } else if down {
                list.highlight = (list.highlight + 1).min(list.rows.len() - 1);
            } else if close {
                self.siblings = None;
            } else if go {
                let to = list.rows[list.highlight].clone();
                if to != root {
                    // A sibling takes this person's place, so their own siblings box is where this one is.
                    let at = self.boxes.iter().find(|(x, _)| x == root).map(|(_, r)| self.pan + r.center().to_vec2() * self.zoom);
                    self.record(Step { to: to.clone(), from: root.to_string(), dir: Vec2::ZERO, mode: (self.mode, self.sideways), at }, false);
                    actions.push(Action::Select(to));
                }
                self.siblings = None;
            }
            return;
        }
        // Shift first: the plain key would match a shifted press too.
        // Shift with the parent key goes to the mother's side.
        let key = ui.input_mut(|i| {
            [(egui::Key::ArrowUp, vec2(0.0, -1.0)), (egui::Key::ArrowDown, vec2(0.0, 1.0)), (egui::Key::ArrowLeft, vec2(-1.0, 0.0)), (egui::Key::ArrowRight, vec2(1.0, 0.0))]
                .into_iter()
                .find_map(|(k, d)| {
                    if i.consume_key(egui::Modifiers::SHIFT, k) {
                        Some((d, true))
                    } else {
                        i.consume_key(egui::Modifiers::NONE, k).then_some((d, false))
                    }
                })
        });
        let Some((dir, mother)) = key else { return };
        let Some((to, back)) = self.key_target(doc, root, dir, mother) else { return };
        if to == STUB {
            // Onto the siblings box: open the list, on the person we came from if they're in it.
            let came_from = self.arrival(root).map(|s| s.from.clone());
            self.siblings = SiblingList::new(doc, root, came_from.as_deref());
            return;
        }
        // Keep the eye on them: they take their box's place on screen, or
        // this person's if the chart didn't show them.
        let screen = |x: &str| self.boxes.iter().find(|(b, _)| b == x).map(|(_, r)| self.pan + r.center().to_vec2() * self.zoom);
        let at = screen(&to).or_else(|| screen(root)).filter(|p| rect.shrink(20.0).contains(rect.min + *p)).unwrap_or(rect.size() / 2.0);
        self.record(Step { to: to.clone(), from: root.to_string(), dir, mode: (self.mode, self.sideways), at: Some(at) }, back);
        actions.push(Action::Select(to));
    }

    /// A quick swipe of a finger is an arrow key (see [`flick_key`]),
    /// pressed for [`Self::arrow_keys`]. The chart stays where the finger
    /// left it, and glides on from there. Only for touch: a mouse drag
    /// always pans.
    fn swipe(&mut self, ui: &Ui, f: Flick) {
        let now = ui.input(|i| i.time);
        let Some(key) = f.touch.then(|| flick_key(f.last - f.origin, now - f.start)).flatten() else { return };
        ui.ctx().input_mut(|i| i.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }));
    }

    /// Changes zoom keeping the world point under `anchor` (canvas-relative) fixed.
    fn zoom_to(&mut self, zoom: f32, anchor: Vec2) {
        let zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        let world = (anchor - self.pan) / self.zoom;
        self.zoom = zoom;
        self.pan = anchor - world * zoom;
    }

    fn fit(&mut self, rect: Rect, bounds: Rect) {
        let zoom = (rect.width() / bounds.width()).min(rect.height() / bounds.height());
        self.zoom = zoom.clamp(ZOOM_MIN, 1.0);
        self.pan = rect.size() / 2.0 - bounds.center().to_vec2() * self.zoom;
    }
}

impl Canvas<'_> {
    fn pt(&self, world: Pos2) -> Pos2 {
        self.origin + world.to_vec2() * self.zoom
    }

    fn rect(&self, world: Rect) -> Rect {
        Rect::from_min_max(self.pt(world.min), self.pt(world.max))
    }

    fn px(&self, v: f32) -> f32 {
        v * self.zoom
    }

    fn font(&self, size: f32) -> FontId {
        FontId::proportional(size * self.zoom)
    }

    /// A connector's stroke; connectors fade in after a new layout.
    fn stroke(&self, width: f32, color: Color32) -> Stroke {
        Stroke::new((width * self.zoom).max(1.0), color.gamma_multiply(self.fade))
    }

    fn radius(&self, r: f32) -> CornerRadius {
        CornerRadius::same((r * self.zoom).round().clamp(1.0, 255.0) as u8)
    }

    fn line(&self, ui: &Ui, a: Pos2, b: Pos2, stroke: Stroke) {
        ui.painter().line_segment([self.pt(a), self.pt(b)], stroke);
    }

    fn detailed(&self) -> bool {
        self.zoom >= DETAIL_ZOOM
    }

    /// Whether the link between `a` and `b` is on the way home.
    fn on_path(&self, a: &str, b: &str) -> bool {
        self.path.as_ref().is_some_and(|h| h.joins(a, b))
    }

    /// Where the way home continues down from `x`, if it runs through `x`'s
    /// children.
    fn next_home_child(&self, x: &str) -> Option<&str> {
        let line = self.path.as_ref()?.down_line();
        if x == self.root {
            return line.first().map(String::as_str);
        }
        let i = line.iter().position(|y| y == x)?;
        line.get(i + 1).map(String::as_str)
    }

    fn path_stroke(&self, ui: &Ui) -> Stroke {
        self.stroke(3.0, homepath::color(&Theme::current(ui.ctx()).palette))
    }

    fn is_home(&self, xref: &str) -> bool {
        self.path.as_ref().is_some_and(|h| h.home() == xref)
    }

    fn person_box(&mut self, ui: &mut Ui, world: Rect, xref: &str) {
        self.boxes.push((xref.to_string(), world));
        let first = self.seen.insert(xref.to_string());
        match first.then(|| self.offsets.get(xref).copied()).flatten() {
            // Gliding from where they were: draw shifted.
            Some(offset) => {
                self.origin += offset;
                self.draw_person(ui, world, xref);
                self.origin -= offset;
            }
            // New to the view: fade in where they'll be.
            None if self.fade < 1.0 => {
                let mut faded = ui.new_child(UiBuilder::new().max_rect(ui.max_rect()));
                faded.set_clip_rect(ui.clip_rect());
                faded.multiply_opacity(self.fade);
                self.draw_person(&mut faded, world, xref);
            }
            None => self.draw_person(ui, world, xref),
        }
    }

    fn draw_person(&mut self, ui: &mut Ui, world: Rect, xref: &str) {
        let rect = self.rect(world);
        if !rect.intersects(self.clip) {
            return;
        }
        let p = Theme::current(ui.ctx()).palette;
        let Some(person) = self.doc.person(xref) else { return };
        let id = ui.id().with(("box", xref, world.min.x as i32, world.min.y as i32));
        let resp = ui.interact(rect.intersect(self.clip), id, Sense::click());
        let is_root = xref == self.root;
        let hovered = resp.hovered();
        let accent = sex_color(&p, person.sex);
        let painter = ui.painter();
        let shadow = Color32::from_black_alpha(if p.is_dark { 60 } else { 18 });
        painter.rect_filled(rect.translate(vec2(0.0, self.px(3.0))), self.radius(10.0), shadow);
        let fill = if hovered { mix(p.card, p.focus, 0.06) } else { p.card };
        let stroke = if is_root {
            Stroke::new(2.0, p.focus)
        } else if self.is_home(xref) {
            Stroke::new(2.0, homepath::color(&p))
        } else if hovered {
            Stroke::new(1.5, mix(p.border, p.focus, 0.6))
        } else {
            Stroke::new(1.0, p.border)
        };
        painter.rect(rect, self.radius(10.0), fill, stroke, StrokeKind::Inside);

        if self.detailed() {
            let stripe = Rect::from_min_size(world.min + vec2(6.0, 12.0), vec2(4.0, world.height() - 24.0));
            painter.rect_filled(self.rect(stripe), self.radius(2.0), accent);
            self.avatar(ui, world.min + vec2(34.0, world.height() / 2.0), 16.0, person);
            let x = world.left() + 60.0;
            let w = self.px(world.right() - x - 10.0);
            let name_font = FontId::new(self.px(14.0), fonts::semibold());
            let name = fit_text(ui, &person.display, &name_font, w);
            let life = person.lifespan();
            let name_y = if life.is_empty() { world.center().y } else { world.top() + 24.0 };
            ui.painter().text(self.pt(pos2(x, name_y)), Align2::LEFT_CENTER, name, name_font, p.text);
            if !life.is_empty() {
                ui.painter().text(self.pt(pos2(x, world.top() + 43.0)), Align2::LEFT_CENTER, life, self.font(12.0), p.text_muted);
            }
            if self.is_home(xref) {
                let at = self.pt(pos2(world.right() - 14.0, world.top() + 14.0));
                ui.painter().text(at, Align2::CENTER_CENTER, glyphs::HOME.to_string(), self.font(13.0), homepath::color(&p));
            }
        } else {
            painter.rect_filled(rect.shrink(self.px(14.0)), self.radius(4.0), mix(p.card, accent, 0.35));
        }

        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let resp = if self.detailed() { resp } else { resp.on_hover_text(&person.display) };
        if resp.clicked() {
            self.actions.push(Action::Select(xref.to_string()));
        }
        if resp.double_clicked() {
            self.actions.push(Action::Edit(xref.to_string()));
        }
        person_context_menu(&resp, self.doc, xref, None, self.actions);
    }

    /// The partner box: who ↓ goes to, and which of several partners
    /// they are. True when clicked.
    fn partner_stub(&mut self, ui: &mut Ui, world: Rect, xref: &str, nth: Option<(usize, usize)>) -> bool {
        let p = Theme::current(ui.ctx()).palette;
        // Mid-glide, still on its way from where this person was.
        let rect = self.rect(world).translate(self.offsets.get(xref).copied().unwrap_or_default());
        if !rect.intersects(self.clip) {
            return false;
        }
        let Some(person) = self.doc.person(xref) else { return false };
        let resp = ui.interact(rect.intersect(self.clip), ui.id().with("partner_stub"), Sense::click());
        let color = if resp.hovered() { p.focus } else { p.text_faint };
        if resp.hovered() {
            ui.painter().rect_filled(rect, self.radius(10.0), mix(p.card, p.focus, 0.06));
        }
        dashed_rect(ui, rect, color);
        if self.detailed() {
            let caption = match nth {
                Some((i, n)) if n > 1 => format!("partner, {i} of {n}"),
                _ => "partner".to_string(),
            };
            let font = self.font(13.0);
            let name = fit_text(ui, &person.display, &font, rect.width() - self.px(24.0));
            let c = rect.center();
            ui.painter().text(c - vec2(0.0, self.px(7.0)), Align2::CENTER_CENTER, name, font, if resp.hovered() { p.focus } else { p.text_muted });
            ui.painter().text(c + vec2(0.0, self.px(10.0)), Align2::CENTER_CENTER, caption, self.font(11.0), p.text_faint);
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Partner: click, or press ↓, to go to them").clicked()
    }

    /// The siblings box, and the list of siblings when it's open. In the
    /// sideways chart the box is above the centre person, and the list
    /// opens upward, off them.
    fn siblings_stub(&mut self, ui: &mut Ui, world: Rect, count: usize, list: Option<&SiblingList>, sideways: bool) -> StubEvent {
        let p = Theme::current(ui.ctx()).palette;
        let rect = self.rect(world);
        let mut event = StubEvent::None;
        if rect.intersects(self.clip) {
            let resp = ui.interact(rect.intersect(self.clip), ui.id().with("sibling_stub"), Sense::click());
            let lit = resp.hovered() || list.is_some();
            let color = if lit { p.focus } else { p.text_faint };
            if lit {
                ui.painter().rect_filled(rect, self.radius(10.0), mix(p.card, p.focus, 0.06));
            }
            dashed_rect(ui, rect, color);
            if self.detailed() {
                let label = format!("{count} sibling{}", if count == 1 { "" } else { "s" });
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, self.font(13.0), color);
            }
            let tip = if sideways { "Brothers and sisters: click, or press ↑ to choose one" } else { "Brothers and sisters: click, or press ← to choose one" };
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() {
                event = StubEvent::Toggle;
            }
        }
        let Some(list) = list else { return event };
        // The list doesn't zoom: it hangs below the box at reading size.
        let n = list.rows.len();
        let top = self.list_row(world, n, 0, sideways) - vec2(0.0, ROW_H / 2.0);
        let frame = Rect::from_min_size(pos2(top.x - LIST_W / 2.0, top.y), vec2(LIST_W, ROW_H * list.rows.len() as f32)).expand(4.0);
        let painter = ui.painter();
        painter.rect_filled(frame.translate(vec2(0.0, 3.0)), CornerRadius::same(10), Color32::from_black_alpha(if p.is_dark { 70 } else { 24 }));
        painter.rect(frame, CornerRadius::same(10), p.card, Stroke::new(1.0, p.border), StrokeKind::Inside);
        for (i, x) in list.rows.iter().enumerate() {
            let Some(person) = self.doc.person(x) else { continue };
            let row = Rect::from_center_size(self.list_row(world, n, i, sideways), vec2(LIST_W, ROW_H));
            let me = *x == list.root;
            let resp = ui.interact(row, ui.id().with(("sibling_row", i)), if me { Sense::hover() } else { Sense::click() });
            if i == list.highlight || (resp.hovered() && !me) {
                ui.painter().rect_filled(row.shrink2(vec2(4.0, 2.0)), CornerRadius::same(6), mix(p.card, p.focus, if i == list.highlight { 0.16 } else { 0.07 }));
            }
            let accent = sex_color(&p, person.sex);
            ui.painter().circle_filled(pos2(row.left() + 16.0, row.center().y), 4.0, accent);
            let name_font = FontId::new(13.5, if me { fonts::semibold() } else { egui::FontFamily::Proportional });
            let name = fit_text(ui, &person.display, &name_font, LIST_W - 110.0);
            let color = if me { p.text_muted } else { p.text };
            ui.painter().text(pos2(row.left() + 28.0, row.center().y), Align2::LEFT_CENTER, name, name_font, color);
            let right = if me { "this person".to_string() } else { person.lifespan() };
            ui.painter().text(pos2(row.right() - 12.0, row.center().y), Align2::RIGHT_CENTER, right, FontId::proportional(11.5), p.text_faint);
            if !me && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                event = StubEvent::Choose(i);
            }
        }
        event
    }

    /// Where row `i` of the open sibling list (of `n` rows) is centred on
    /// screen: under the box (over it if `upward`), or the other way if
    /// there's no room, and kept inside the canvas.
    fn list_row(&self, stub: Rect, n: usize, i: usize, upward: bool) -> Pos2 {
        let s = self.rect(stub);
        let h = ROW_H * n as f32;
        let x = s.center().x.clamp(self.clip.left() + LIST_W / 2.0 + 8.0, (self.clip.right() - LIST_W / 2.0 - 8.0).max(self.clip.left() + LIST_W / 2.0 + 8.0));
        let below = s.bottom() + 8.0;
        let above = s.top() - 8.0 - h;
        let fits_below = below + h <= self.clip.bottom() - 8.0;
        let fits_above = above >= self.clip.top() + 8.0;
        let top = if upward { if fits_above || !fits_below { above.max(self.clip.top() + 8.0) } else { below } } else if fits_below || !fits_above { below } else { above };
        pos2(x, top + ROW_H * (i as f32 + 0.5))
    }

    fn avatar(&self, ui: &Ui, center: Pos2, radius: f32, person: &PersonSummary) {
        paint_avatar(ui, self.pt(center), self.px(radius), person);
    }

    fn add_box(&mut self, ui: &mut Ui, world: Rect, label: &str, anchor: &str, rel: Relation) {
        if self.fade < 1.0 {
            let mut faded = ui.new_child(UiBuilder::new().max_rect(ui.max_rect()));
            faded.set_clip_rect(ui.clip_rect());
            faded.multiply_opacity(self.fade);
            let fade = std::mem::replace(&mut self.fade, 1.0);
            self.add_box(&mut faded, world, label, anchor, rel);
            self.fade = fade;
            return;
        }
        let rect = self.rect(world);
        if !rect.intersects(self.clip) || crate::widgets::read_only(ui.ctx()) {
            return;
        }
        let p = Theme::current(ui.ctx()).palette;
        let resp = ui.interact(rect.intersect(self.clip), ui.id().with(("add", anchor, label)), Sense::click());
        let color = if resp.hovered() { p.focus } else { p.text_faint };
        if resp.hovered() {
            ui.painter().rect_filled(rect, self.radius(10.0), mix(p.card, p.focus, 0.05));
        }
        dashed_rect(ui, rect, color);
        if self.detailed() {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("{}  {label}", glyphs::PLUS), self.font(13.0), color);
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label).clicked() {
            self.actions.push(Action::AddRelative(anchor.to_string(), rel));
        }
    }

    /// Builds the pedigree as a tree for [`tidy::layout`]: each person's
    /// children in the layout are their father and mother (or an "add"
    /// slot where one is unknown). `size` gives a slot's breadth.
    fn ancestor_tree(&self, gens: usize, size: impl Fn(&Slot) -> f32) -> AncestorTree {
        // Show every known generation plus one row of "add" slots.
        fn deepest(doc: &Document, x: &str, g: usize, gens: usize, path: &mut Vec<String>) -> usize {
            if g + 1 >= gens || path.iter().any(|p| p == x) {
                return g;
            }
            path.push(x.to_string());
            let d = [doc.father(x), doc.mother(x)]
                .into_iter()
                .flatten()
                .map(|p| deepest(doc, &p, g + 1, gens, path))
                .max()
                .unwrap_or(g);
            path.pop();
            d
        }
        let last_gen = (deepest(self.doc, self.root, 0, gens, &mut Vec::new()) + 1).min(gens - 1);

        let mut t = AncestorTree::default();
        let mut path = Vec::new();
        self.push_ancestor(&mut t, Slot::Person(self.root.to_string()), 0, last_gen, &mut path, &size);
        t
    }

    fn push_ancestor(&self, t: &mut AncestorTree, slot: Slot, g: usize, last_gen: usize, path: &mut Vec<String>, size: &impl Fn(&Slot) -> f32) -> usize {
        let i = t.nodes.len();
        t.nodes.push(TidyNode::new(size(&slot)));
        t.generation.push(g);
        let person = match &slot {
            Slot::Person(x) => Some(x.clone()),
            Slot::Add { .. } => None,
        };
        t.slots.push(slot);
        let Some(x) = person else { return i };
        if g >= last_gen || path.contains(&x) {
            return i;
        }
        path.push(x.clone());
        for (parent, rel) in [(self.doc.father(&x), Relation::Father), (self.doc.mother(&x), Relation::Mother)] {
            let slot = match parent {
                // Someone who is their own ancestor would recurse forever.
                Some(p) if path.contains(&p) => continue,
                Some(p) => Slot::Person(p),
                None => Slot::Add { child: x.clone(), rel },
            };
            let c = self.push_ancestor(t, slot, g + 1, last_gen, path, size);
            t.nodes[i].children.push(c);
        }
        path.pop();
        i
    }

    fn draw_slot(&mut self, ui: &mut Ui, slot: &Slot, center: Pos2) -> Rect {
        match slot {
            Slot::Person(x) => {
                let r = Rect::from_center_size(center, vec2(BOX_W, BOX_H));
                self.person_box(ui, r, x);
                r
            }
            Slot::Add { child, rel } => {
                let r = Rect::from_center_size(center, vec2(BOX_W, ADD_H));
                let label = if *rel == Relation::Father { "Add father" } else { "Add mother" };
                self.add_box(ui, r, label, child, rel.clone());
                r
            }
        }
    }

    /// The pedigree fanning out to the right. With `root_center`, placed
    /// with the root there and the root's own box left out (it belongs to
    /// the descendant half).
    fn ancestors(&mut self, ui: &mut Ui, gens: usize, root_center: Option<Pos2>) -> Rect {
        let p = Theme::current(ui.ctx()).palette;
        let t = self.ancestor_tree(gens, |s| if matches!(s, Slot::Person(_)) { BOX_H } else { ADD_H });
        let ys = tidy::layout(&t.nodes, 0, GAP_Y);
        let shift = root_center.map_or(Vec2::ZERO, |c| c - pos2(BOX_W / 2.0, ys[0]));
        let center = |i: usize| pos2(t.generation[i] as f32 * (BOX_W + GAP_X) + BOX_W / 2.0, ys[i]) + shift;

        // Connectors first, so boxes paint over them.
        for (i, n) in t.nodes.iter().enumerate() {
            for &c in &n.children {
                let from = center(i) + vec2(BOX_W / 2.0, 0.0);
                let to = center(c) - vec2(BOX_W / 2.0, 0.0);
                let color = if matches!(t.slots[c], Slot::Person(_)) { mix(p.border, p.text_faint, 0.5) } else { p.border };
                let stroke = if t.joins(i, c, |a, b| self.on_path(a, b)) { self.path_stroke(ui) } else { self.stroke(1.5, color) };
                let mid = (from.x + to.x) / 2.0;
                let pts = [from, pos2(mid, from.y), pos2(mid, to.y), to].map(|q| self.pt(q));
                ui.painter().add(CubicBezierShape::from_points_stroke(pts, false, Color32::TRANSPARENT, stroke));
            }
        }
        let mut bounds = Rect::NOTHING;
        for (i, slot) in t.slots.iter().enumerate().skip(usize::from(root_center.is_some())) {
            bounds = bounds.union(self.draw_slot(ui, slot, center(i)));
        }
        bounds
    }

    /// Ancestors fanning one way, descendants the other, meeting at the
    /// root: up and down the page, or right and left sideways.
    fn hourglass(&mut self, ui: &mut Ui, gens: usize, sideways: bool) -> Rect {
        let geo = Geo { sideways };
        let d = self.descendant_tree(gens, geo);
        let root_center = geo.rect(d.person_rect(0)).center();
        let up = if sideways { self.ancestors(ui, gens, Some(root_center)) } else { self.ancestors_up(ui, gens, root_center, true) };
        let down = self.draw_descendants(ui, &d);
        up.union(down)
    }

    /// Draws the pedigree above `root_center`, without the root's own box
    /// if `skip_root` (in the Both chart it belongs to the descendant half).
    fn ancestors_up(&mut self, ui: &mut Ui, gens: usize, root_center: Pos2, skip_root: bool) -> Rect {
        let p = Theme::current(ui.ctx()).palette;
        let t = self.ancestor_tree(gens, |_| BOX_W);
        let xs = tidy::layout(&t.nodes, 0, PEDIGREE_GAP);
        let center = |i: usize| pos2(root_center.x + xs[i], root_center.y - t.generation[i] as f32 * (BOX_H + GAP_V));
        let height = |i: usize| if matches!(t.slots[i], Slot::Person(_)) { BOX_H } else { ADD_H };

        for (i, n) in t.nodes.iter().enumerate() {
            if n.children.is_empty() {
                continue;
            }
            let child_top = center(i) - vec2(0.0, BOX_H / 2.0);
            let bus_y = child_top.y - GAP_V / 2.0;
            let line = self.stroke(1.5, mix(p.border, p.text_faint, 0.5));
            self.line(ui, child_top, pos2(child_top.x, bus_y), line);
            for &c in &n.children {
                let parent_bottom = center(c) + vec2(0.0, height(c) / 2.0);
                let color = if matches!(t.slots[c], Slot::Person(_)) { mix(p.border, p.text_faint, 0.5) } else { p.border };
                let stroke = self.stroke(1.5, color);
                self.line(ui, pos2(child_top.x, bus_y), pos2(parent_bottom.x, bus_y), stroke);
                self.line(ui, pos2(parent_bottom.x, bus_y), parent_bottom, stroke);
            }
            if let Some(&c) = n.children.iter().find(|&&c| t.joins(i, c, |a, b| self.on_path(a, b))) {
                let parent_bottom = center(c) + vec2(0.0, height(c) / 2.0);
                let hl = self.path_stroke(ui);
                self.line(ui, child_top, pos2(child_top.x, bus_y), hl);
                self.line(ui, pos2(child_top.x, bus_y), pos2(parent_bottom.x, bus_y), hl);
                self.line(ui, pos2(parent_bottom.x, bus_y), parent_bottom, hl);
            }
        }
        let mut bounds = Rect::NOTHING;
        for (i, slot) in t.slots.iter().enumerate().skip(usize::from(skip_root)) {
            bounds = bounds.union(self.draw_slot(ui, slot, center(i)));
        }
        bounds
    }

    fn descendants(&mut self, ui: &mut Ui, gens: usize, sideways: bool) -> Rect {
        let d = self.descendant_tree(gens, Geo { sideways });
        self.draw_descendants(ui, &d)
    }

    fn families_of(&self, x: &str) -> Vec<(String, Option<String>, Vec<String>)> {
        self.doc
            .spouse_families(x)
            .into_iter()
            .map(|f| {
                let sp = self.doc.spouse_in(&f, x);
                let kids = self.doc.children(&f);
                (f, sp, kids)
            })
            .collect()
    }

    fn couple_width(&self, x: &str, depth: usize, g: Geo) -> f32 {
        let fams = self.families_of(x);
        let spouses = fams.iter().filter(|f| f.1.is_some()).count();
        let add_slot = depth == 0 && spouses == 0;
        let n = 1 + spouses + usize::from(add_slot);
        n as f32 * g.ea() + (n - 1) as f32 * g.couple_gap()
    }

    /// Each node is a "unit": a person and their partners side by side.
    /// Its layout children are all their children, family by family; a
    /// run of childless children is stacked in one column instead (down
    /// the page; sideways they're in a column anyway).
    fn descendant_tree(&self, gens: usize, geo: Geo) -> DescendantTree {
        let mut t = DescendantTree { geo, ..Default::default() };
        let mut seen = HashSet::new();
        self.push_descendant(&mut t, self.root.to_string(), 0, 0, gens, &mut seen);
        t.xs = tidy::layout(&t.nodes, 0, geo.subtree_gap());
        t
    }

    /// Adds `x`'s subtree; returns (unit index, layout node index).
    fn push_descendant(&self, t: &mut DescendantTree, x: String, depth: usize, family: usize, gens: usize, seen: &mut HashSet<String>) -> (usize, usize) {
        // Someone reached twice (cousins who married) is drawn again, alone.
        let repeat = !seen.insert(x.clone());
        let width = if repeat { t.geo.ea() } else { self.couple_width(&x, depth, t.geo) };
        let n = t.nodes.len();
        t.nodes.push(TidyNode::new(width));
        let u = t.units.len();
        let fams = self.families_of(&x);
        let total: usize = fams.iter().map(|f| f.2.len()).sum();
        // Past the generation limit only the way home carries on.
        let beyond = depth + 1 >= gens;
        let follow = if beyond { self.next_home_child(&x).map(str::to_string) } else { None };
        let hidden = if repeat || !beyond {
            0
        } else {
            total - usize::from(follow.is_some())
        };
        let partners = fams.iter().filter(|f| f.1.is_some()).count();
        let left_spouse = !repeat && partners >= 2 && fams.first().is_some_and(|f| f.1.is_some());
        t.units.push(Unit { xref: x, depth, family, width, repeat, hidden, kids: Vec::new(), place: Place::Node(n), left_spouse });
        if repeat || (beyond && follow.is_none()) {
            return (u, n);
        }
        let mut kids = Vec::new();
        for (fi, (_, _, children)) in fams.iter().enumerate() {
            for k in children {
                if follow.as_ref().is_some_and(|f| f != k) {
                    continue;
                }
                kids.push(self.push_descendant(t, k.clone(), depth + 1, fi, gens, seen));
            }
        }
        t.units[u].kids = kids.iter().map(|k| k.0).collect();

        let leaves = kids.iter().all(|&(_, kn)| t.nodes[kn].children.is_empty());
        let one_family = kids.iter().all(|&(ku, _)| t.units[ku].family == t.units[kids[0].0].family);
        // Sideways, siblings already sit in a column.
        if kids.len() >= STACK_MIN && leaves && one_family && !t.geo.sideways {
            // One tall layout node stands in for the whole column.
            let widest = kids.iter().map(|&(ku, _)| t.units[ku].width).fold(0.0, f32::max);
            let tail = if kids.iter().any(|&(ku, _)| t.units[ku].hidden > 0) { STACK_TAIL } else { 0.0 };
            let height = kids.len() as f32 * (BOX_H + GAP_Y) - GAP_Y;
            let pitch = BOX_H + GAP_V;
            let span = ((height + GAP_V) / pitch).ceil() as usize;
            let g = t.nodes.len();
            t.nodes.push(TidyNode { size: STACK_INDENT + widest + tail, span, children: Vec::new() });
            for (row, &(ku, _)) in kids.iter().enumerate() {
                t.units[ku].place = Place::Stacked { group: g, row };
                // The column's spine runs down the left: partners go right.
                t.units[ku].left_spouse = false;
            }
            t.nodes[n].children = vec![g];
        } else {
            t.nodes[n].children = kids.iter().map(|k| k.1).collect();
        }
        (u, n)
    }

    /// Draws the descendant chart. It is laid out with the sibling axis as
    /// x and the generations as y, and turned into place by `t.geo`.
    fn draw_descendants(&mut self, ui: &mut Ui, t: &DescendantTree) -> Rect {
        let p = Theme::current(ui.ctx()).palette;
        let g = t.geo;
        let line = self.stroke(1.5, mix(p.border, p.text_faint, 0.5));
        let link = self.stroke(2.0, mix(p.purple, p.border, 0.3));
        let mut bounds = Rect::NOTHING;
        // Lines are drawn through the turn.
        let seg = |c: &Self, ui: &Ui, a: Pos2, b: Pos2, s: Stroke| c.line(ui, g.pt(a), g.pt(b), s);

        // Connectors: couples, then each family down to its children.
        for (i, u) in t.units.iter().enumerate() {
            if u.repeat {
                continue;
            }
            let me = t.person_rect(i);
            let mut drops = Vec::new();
            for (sp, r) in partner_rects(u, me, &self.families_of(&u.xref), g) {
                match (sp, r) {
                    (Some(sp), Some(r)) => {
                        // The link spans the gap beside the partner's box, on
                        // whichever side of the person it is.
                        let (from_x, to_x) = if r.left() < me.left() { (r.right(), me.left()) } else { (r.left() - g.couple_gap(), r.left()) };
                        let stroke = if self.on_path(&u.xref, &sp) { self.path_stroke(ui) } else { link };
                        seg(self, ui, pos2(from_x, me.center().y), pos2(to_x, me.center().y), stroke);
                        drops.push(pos2((from_x + to_x) / 2.0, me.center().y));
                    }
                    _ => drops.push(me.center_bottom()),
                }
            }
            // With children by more than one partner, each family's line to
            // its children runs at its own height: the leftmost lowest, each
            // further right higher. Families lie left to right in that
            // order, so no family's lines cross another's.
            let with_kids: Vec<usize> = (0..drops.len()).filter(|fi| u.kids.iter().any(|&c| t.units[c].family == *fi)).collect();
            for (fi, from) in drops.iter().enumerate() {
                let kids: Vec<usize> = u.kids.iter().copied().filter(|&c| t.units[c].family == fi).collect();
                let Some(&first) = kids.first() else { continue };
                let rank = with_kids.iter().position(|f| *f == fi).unwrap_or(0);
                let level = if with_kids.len() <= 1 { 0.5 } else { 0.75 - 0.5 * rank as f32 / (with_kids.len() - 1) as f32 };
                let bus_y = me.bottom() + g.gap_d() * level;
                let home_kid = kids.iter().copied().find(|&c| self.on_path(&u.xref, &t.units[c].xref));
                let hl = self.path_stroke(ui);
                seg(self, ui, *from, pos2(from.x, bus_y), line);
                if let Place::Stacked { .. } = t.units[first].place {
                    // A spine down the left of the column, a stub to each box.
                    let spine_x = t.person_rect(first).left() - STACK_INDENT / 2.0;
                    let last = t.person_rect(*kids.last().unwrap());
                    seg(self, ui, pos2(from.x.min(spine_x), bus_y), pos2(from.x.max(spine_x), bus_y), line);
                    seg(self, ui, pos2(spine_x, bus_y), pos2(spine_x, last.center().y), line);
                    for &c in &kids {
                        let r = t.person_rect(c);
                        seg(self, ui, pos2(spine_x, r.center().y), r.left_center(), line);
                    }
                    if let Some(c) = home_kid {
                        let r = t.person_rect(c);
                        seg(self, ui, *from, pos2(from.x, bus_y), hl);
                        seg(self, ui, pos2(from.x, bus_y), pos2(spine_x, bus_y), hl);
                        seg(self, ui, pos2(spine_x, bus_y), pos2(spine_x, r.center().y), hl);
                        seg(self, ui, pos2(spine_x, r.center().y), r.left_center(), hl);
                    }
                } else {
                    let tops: Vec<Pos2> = kids.iter().map(|&c| t.person_rect(c).center_top()).collect();
                    let lo = tops.iter().map(|q| q.x).fold(from.x, f32::min);
                    let hi = tops.iter().map(|q| q.x).fold(from.x, f32::max);
                    seg(self, ui, pos2(lo, bus_y), pos2(hi, bus_y), line);
                    for top in tops {
                        seg(self, ui, pos2(top.x, bus_y), top, line);
                    }
                    if let Some(c) = home_kid {
                        let top = t.person_rect(c).center_top();
                        seg(self, ui, *from, pos2(from.x, bus_y), hl);
                        seg(self, ui, pos2(from.x, bus_y), pos2(top.x, bus_y), hl);
                        seg(self, ui, pos2(top.x, bus_y), top, hl);
                    }
                }
            }
        }

        // Boxes. An add box is the same size either way round: placed by
        // its centre, turned.
        let add_at = |center: Pos2| Rect::from_center_size(g.pt(center), vec2(BOX_W, ADD_H));
        for (i, u) in t.units.iter().enumerate() {
            let me = t.person_rect(i);
            bounds = bounds.union(g.rect(me));
            self.person_box(ui, g.rect(me), &u.xref);
            if u.repeat {
                continue;
            }
            let fams = self.families_of(&u.xref);
            for (sp, r) in partner_rects(u, me, &fams, g) {
                if let (Some(s), Some(r)) = (sp, r) {
                    self.person_box(ui, g.rect(r), &s);
                    bounds = bounds.union(g.rect(r));
                }
            }
            let has_kids = fams.iter().any(|f| !f.2.is_empty());
            if u.depth == 0 && fams.iter().all(|f| f.1.is_none()) {
                let r = add_at(pos2(me.right() + g.couple_gap() + g.ea() / 2.0, me.center().y));
                self.add_box(ui, r, "Add partner", &u.xref, Relation::Spouse);
                bounds = bounds.union(r);
            }
            if u.hidden > 0 {
                let (at, align, r) = if let Place::Stacked { .. } = u.place {
                    // Beside the box: below it is the next sibling.
                    let right = me.left() + u.width;
                    let r = Rect::from_min_size(pos2(right + 6.0, me.center().y - 8.0), vec2(STACK_TAIL - 6.0, 16.0));
                    (r.left_center(), Align2::LEFT_CENTER, r)
                } else if g.sideways {
                    // Just left of the box, where its children would be.
                    let at = g.pt(pos2(me.center().x, me.bottom() + 6.0));
                    (at, Align2::RIGHT_CENTER, Rect::from_min_max(at - vec2(60.0, 8.0), at + vec2(0.0, 8.0)))
                } else {
                    let r = Rect::from_min_size(me.left_bottom() + vec2(0.0, 6.0), vec2(BOX_W, 16.0));
                    (r.center(), Align2::CENTER_CENTER, r)
                };
                let text = if g.sideways { format!("‹ {} more", u.hidden) } else { format!("{} {} more", glyphs::CHEVRON_DOWN, u.hidden) };
                if self.detailed() {
                    ui.painter().text(self.pt(at), align, text, self.font(11.5), p.text_faint);
                }
                bounds = bounds.union(r);
            } else if u.depth == 0 && !has_kids {
                let depth = if g.sideways { BOX_W } else { ADD_H };
                let r = add_at(pos2(me.center().x, me.bottom() + g.gap_d() + depth / 2.0));
                seg(self, ui, me.center_bottom(), pos2(me.center().x, me.bottom() + g.gap_d()), self.stroke(1.5, p.border));
                let fam = fams.first().map(|f| f.0.clone());
                self.add_box(ui, r, "Add child", &u.xref, Relation::Child(fam));
                bounds = bounds.union(r);
            }
        }
        bounds
    }
}

/// Each of a unit's families, in order: its partner and where their box
/// goes, beside the person's box `me`. The first partner is on the left
/// when the unit says so; the rest follow on the right.
/// Where the siblings box goes: left of whatever is left-most in the
/// centre person's row (a partner may be on that side), or, sideways,
/// where ← and → are for children and parents, above whatever is top-most
/// in their column.
fn stub_rect(boxes: &[(String, Rect)], root: &str, sideways: bool) -> Option<Rect> {
    let me = boxes.iter().find(|(x, _)| x == root)?.1;
    if sideways {
        let top = boxes.iter().map(|(_, r)| r).filter(|r| (r.center().x - me.center().x).abs() < 1.0 && r.max.y <= me.max.y).map(|r| r.top()).fold(me.top(), f32::min);
        return Some(Rect::from_center_size(pos2(me.center().x, top - COUPLE_GAP - STUB_H / 2.0), vec2(STUB_W, STUB_H)));
    }
    let left = boxes.iter().map(|(_, r)| r).filter(|r| (r.center().y - me.center().y).abs() < 1.0 && r.max.x <= me.max.x).map(|r| r.left()).fold(me.left(), f32::min);
    Some(Rect::from_center_size(pos2(left - COUPLE_GAP - STUB_W / 2.0, me.center().y), vec2(STUB_W, STUB_H)))
}

/// Who an arrow key goes to from `root` (or [`STUB`], the siblings box);
/// [`TreeView::key_target`] adds going back the way you came.
/// By family, not by what happens to sit that way on screen. Down the
/// page: ↑ is the father (else the mother); ↓ a child, the nearest shown
/// or else the eldest; ← → a partner on that side, or the siblings box on
/// the left. Sideways turns that a quarter: → the father, ← a child, ↑ ↓
/// a partner, or the siblings box above.
///
/// The Ancestors chart shows no partners (`partners_shown` false): there
/// the partner key (→, or ↓ sideways) goes to the other parent of the
/// child we came from, or else on past the partner we came from (back to
/// them, if they're the only one), so pressing it again goes round them
/// all; and the opposite key goes to the siblings box.
fn step_target(doc: &Document, boxes: &[(String, Rect)], root: &str, dir: Vec2, sideways: bool, partners_shown: bool, came_from: Option<&str>) -> Option<String> {
    let (parent, child) = if sideways { (dir.x > 0.0, dir.x < 0.0) } else { (dir.y < 0.0, dir.y > 0.0) };
    if parent {
        return doc.father(root).or_else(|| doc.mother(root));
    }
    let families = doc.spouse_families(root);
    if child {
        let children: HashSet<String> = families.iter().flat_map(|f| doc.children(f)).collect();
        let shown = nearest(boxes, root, dir, &children).map(|(x, _)| x);
        return shown.or_else(|| {
            let mut kids: Vec<String> = children.into_iter().collect();
            kids.sort_by_key(|x| (doc.person(x).and_then(|p| p.birth_year).unwrap_or(i32::MAX), x.clone()));
            kids.into_iter().next()
        });
    }
    if !partners_shown {
        let forward = if sideways { dir.y > 0.0 } else { dir.x > 0.0 };
        return if forward {
            let partners: Vec<(String, &String)> = families.iter().filter_map(|f| Some((doc.spouse_in(f, root)?, f))).collect();
            let theirs = partners.iter().find(|(_, f)| came_from.is_some_and(|c| doc.children(f).iter().any(|k| k == c)));
            let at = partners.iter().position(|(x, _)| Some(x.as_str()) == came_from);
            let next = at.map_or(partners.first(), |i| partners.get((i + 1) % partners.len()));
            theirs.or(next).map(|(x, _)| x.clone())
        } else {
            boxes.iter().any(|(x, _)| x == STUB).then(|| STUB.to_string())
        };
    }
    let mut across: HashSet<String> = families.iter().filter_map(|f| doc.spouse_in(f, root)).collect();
    across.insert(STUB.to_string());
    nearest(boxes, root, dir, &across).map(|(x, _)| x)
}

/// Everyone `root` has a family with, in the order of their families.
fn partners_of(doc: &Document, root: &str) -> Vec<String> {
    doc.spouse_families(root).iter().filter_map(|f| doc.spouse_in(f, root)).collect()
}

/// Of the boxes of people in `among`, the one nearest `from`'s in
/// direction `dir` (a unit vector), within about 70° of it.
fn nearest(boxes: &[(String, Rect)], from: &str, dir: Vec2, among: &HashSet<String>) -> Option<(String, Rect)> {
    let start = boxes.iter().find(|(x, _)| x == from)?.1.center();
    let ahead: Vec<(&String, &Rect, f32)> = boxes
        .iter()
        .filter(|(x, _)| x != from && among.contains(x))
        .filter_map(|(x, r)| {
            let d = r.center() - start;
            let along = d.dot(dir);
            let across = (d.x * dir.y - d.y * dir.x).abs();
            (along > 1.0 && across < along * 3.0).then_some((x, r, along + 2.0 * across))
        })
        .collect();
    ahead.into_iter().min_by(|a, b| a.2.total_cmp(&b.2)).map(|(x, r, _)| (x.clone(), *r))
}

fn partner_rects(u: &Unit, me: Rect, fams: &[(String, Option<String>, Vec<String>)], g: Geo) -> Vec<(Option<String>, Option<Rect>)> {
    let step = g.ea() + g.couple_gap();
    let mut right = 1.0;
    fams.iter()
        .enumerate()
        .map(|(j, (_, sp, _))| {
            let Some(sp) = sp else { return (None, None) };
            let r = if u.left_spouse && j == 0 {
                me.translate(vec2(-step, 0.0))
            } else {
                let r = me.translate(vec2(right * step, 0.0));
                right += 1.0;
                r
            };
            (Some(sp.clone()), Some(r))
        })
        .collect()
}

/// How the descendant chart is turned. It is laid out with the sibling
/// axis as x and the generations as y, in boxes `ea` along by `ed` deep;
/// sideways, the whole layout turns a quarter so that children sit to
/// the left (and ancestors, in the Both chart, to the right).
#[derive(Clone, Copy, Default)]
struct Geo {
    sideways: bool,
}

impl Geo {
    /// A box's extent along the sibling axis.
    fn ea(self) -> f32 {
        if self.sideways { BOX_H } else { BOX_W }
    }
    /// A box's extent along the generations.
    fn ed(self) -> f32 {
        if self.sideways { BOX_W } else { BOX_H }
    }
    /// The gap between generations.
    fn gap_d(self) -> f32 {
        if self.sideways { GAP_X } else { GAP_V }
    }
    fn couple_gap(self) -> f32 {
        if self.sideways { SIDE_COUPLE_GAP } else { COUPLE_GAP }
    }
    fn subtree_gap(self) -> f32 {
        if self.sideways { SIDE_DESC_GAP } else { DESC_GAP }
    }
    /// From the layout into the world: down the page as it is, sideways
    /// with the generations running leftward and siblings downward.
    fn pt(self, p: Pos2) -> Pos2 {
        if self.sideways { pos2(-p.y, p.x) } else { p }
    }
    fn rect(self, r: Rect) -> Rect {
        Rect::from_two_pos(self.pt(r.min), self.pt(r.max))
    }
}

/// A place in the pedigree: a known ancestor or an invitation to add one.
enum Slot {
    Person(String),
    Add { child: String, rel: Relation },
}

#[derive(Default)]
struct AncestorTree {
    nodes: Vec<TidyNode>,
    slots: Vec<Slot>,
    generation: Vec<usize>,
}

impl AncestorTree {
    /// Whether slots `a` and `b` hold two people `linked` says are joined.
    fn joins(&self, a: usize, b: usize, linked: impl Fn(&str, &str) -> bool) -> bool {
        match (&self.slots[a], &self.slots[b]) {
            (Slot::Person(x), Slot::Person(y)) => linked(x, y),
            _ => false,
        }
    }
}

enum Place {
    /// Positioned by its own layout node.
    Node(usize),
    /// The `row`-th box in a stacked column laid out as node `group`.
    Stacked { group: usize, row: usize },
}

struct Unit {
    xref: String,
    depth: usize,
    /// Which of the parent's families this unit was born into.
    family: usize,
    width: f32,
    repeat: bool,
    /// Children not drawn because of the generation limit.
    hidden: usize,
    /// Units of this person's children, as drawn.
    kids: Vec<usize>,
    place: Place,
    /// With two or more partners, the first is drawn to the person's left
    /// and the rest to the right, as in the profile's family map, so each
    /// couple's children hang from their own link.
    left_spouse: bool,
}

#[derive(Default)]
struct DescendantTree {
    geo: Geo,
    nodes: Vec<TidyNode>,
    units: Vec<Unit>,
    /// Centre of each layout node, with the root's at 0.
    xs: Vec<f32>,
}

impl DescendantTree {
    /// The unit's own box (right of a first partner drawn on the left),
    /// in the layout's own terms: turn it with `geo` to draw.
    fn person_rect(&self, u: usize) -> Rect {
        let unit = &self.units[u];
        let g = self.geo;
        let row_top = unit.depth as f32 * (g.ed() + g.gap_d());
        let shift = if unit.left_spouse { g.ea() + g.couple_gap() } else { 0.0 };
        let (left, top) = match unit.place {
            Place::Node(n) => (self.xs[n] - unit.width / 2.0 + shift, row_top),
            Place::Stacked { group, row } => (
                self.xs[group] - self.nodes[group].size / 2.0 + STACK_INDENT,
                row_top + row as f32 * (BOX_H + GAP_Y),
            ),
        };
        Rect::from_min_size(pos2(left, top), vec2(g.ea(), g.ed()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: &str, cx: f32, cy: f32) -> (String, Rect) {
        (x.to_string(), Rect::from_center_size(pos2(cx, cy), vec2(BOX_W, BOX_H)))
    }

    /// Me (I1, born 1950) with Dad (I2) and Mum (I3); my wife (I4); our
    /// children Old (I5, 1975) and Young (I6, 1980); Young's husband (I7).
    /// A great-grandfather (I8) to make sure nobody distant is chosen.
    const FAMILY: &str = "0 HEAD\n0 @I1@ INDI\n1 NAME Me /X/\n1 BIRT\n2 DATE 1950\n1 FAMC @F1@\n1 FAMS @F2@\n0 @I2@ INDI\n1 NAME Dad /X/\n1 FAMS @F1@\n0 @I3@ INDI\n1 NAME Mum /Y/\n1 FAMS @F1@\n0 @I4@ INDI\n1 NAME Wife /Z/\n1 FAMS @F2@\n0 @I5@ INDI\n1 NAME Old /X/\n1 BIRT\n2 DATE 1975\n1 FAMC @F2@\n0 @I6@ INDI\n1 NAME Young /X/\n1 BIRT\n2 DATE 1980\n1 FAMC @F2@\n1 FAMS @F3@\n0 @I7@ INDI\n1 NAME Husband /W/\n1 FAMS @F3@\n0 @I8@ INDI\n1 NAME Great /X/\n0 @F1@ FAM\n1 HUSB @I2@\n1 WIFE @I3@\n1 CHIL @I1@\n0 @F2@ FAM\n1 HUSB @I1@\n1 WIFE @I4@\n1 CHIL @I5@\n1 CHIL @I6@\n0 @F3@ FAM\n1 HUSB @I7@\n1 WIFE @I6@\n0 TRLR\n";

    const UP: Vec2 = vec2(0.0, -1.0);
    const LEFT: Vec2 = vec2(-1.0, 0.0);
    const RIGHT: Vec2 = vec2(1.0, 0.0);

    #[test]
    fn up_is_the_father_whatever_sits_above() {
        let (doc, _) = Document::from_bytes(FAMILY.as_bytes());
        // A distant ancestor exactly above, the parents well off to the side.
        let boxes = [at("I1", 0.0, 0.0), at("I8", 0.0, -400.0), at("I2", -300.0, -136.0), at("I3", 300.0, -136.0)];
        assert_eq!(step_target(&doc, &boxes, "I1", UP, false, true, None).as_deref(), Some("I2"));
        assert_eq!(step_target(&doc, &[], "I1", RIGHT, true, false, None).as_deref(), Some("I2"));
        // Without a father, the mother.
        assert_eq!(step_target(&doc, &[], "I4", UP, false, true, None), None);
    }

    #[test]
    fn down_is_a_child_never_a_child_in_law() {
        let (doc, _) = Document::from_bytes(FAMILY.as_bytes());
        // Young's husband sits right below; the children are off to the sides.
        let boxes = [at("I1", 0.0, 0.0), at("I7", 0.0, 136.0), at("I5", -300.0, 136.0), at("I6", 250.0, 136.0)];
        assert_eq!(step_target(&doc, &boxes, "I1", DOWN, false, true, None).as_deref(), Some("I6"));
        // None shown: the eldest.
        assert_eq!(step_target(&doc, &[], "I1", DOWN, false, true, None).as_deref(), Some("I5"));
    }

    #[test]
    fn across_is_a_partner_or_the_siblings_box() {
        let (doc, _) = Document::from_bytes(FAMILY.as_bytes());
        let mut boxes = vec![at("I1", 0.0, 0.0), at("I4", 244.0, 0.0), at("I5", -244.0, 136.0)];
        assert_eq!(step_target(&doc, &boxes, "I1", RIGHT, false, true, None).as_deref(), Some("I4"));
        // Nothing on the left but a child below: no move.
        assert_eq!(step_target(&doc, &boxes, "I1", LEFT, false, true, None), None);
        boxes.push((STUB.to_string(), stub_rect(&boxes, "I1", false).unwrap()));
        assert_eq!(step_target(&doc, &boxes, "I1", LEFT, false, true, None).as_deref(), Some(STUB));
    }

    #[test]
    fn the_ancestors_chart_turns_the_keys_a_quarter() {
        let (doc, _) = Document::from_bytes(FAMILY.as_bytes());
        // → parents, ← children, and nothing else either way.
        assert_eq!(step_target(&doc, &[], "I1", RIGHT, true, false, None).as_deref(), Some("I2"));
        assert_eq!(step_target(&doc, &[], "I1", LEFT, true, false, None).as_deref(), Some("I5"));
        assert_eq!(step_target(&doc, &[], "I4", RIGHT, true, false, None), None);
        // ↓ a partner; ↑ the siblings box above, when there is one.
        assert_eq!(step_target(&doc, &[], "I1", DOWN, true, false, None).as_deref(), Some("I4"));
        let mut boxes = vec![at("I1", 0.0, 0.0)];
        assert_eq!(step_target(&doc, &boxes, "I1", UP, true, false, None), None);
        let stub = stub_rect(&boxes, "I1", true).unwrap();
        assert!(stub.bottom() < boxes[0].1.top());
        boxes.push((STUB.to_string(), stub));
        assert_eq!(step_target(&doc, &boxes, "I1", UP, true, false, None).as_deref(), Some(STUB));
    }

    #[test]
    fn sideways_down_finds_the_other_parent_then_the_next_partner() {
        // Dad (I1) had Ann (I2) with Joan (I3), then Bob (I4) with Kay (I5).
        let ged = "0 HEAD\n0 @I1@ INDI\n1 NAME Dad /X/\n1 FAMS @F1@\n1 FAMS @F2@\n0 @I2@ INDI\n1 NAME Ann /X/\n1 FAMC @F1@\n0 @I3@ INDI\n1 NAME Joan /Y/\n1 FAMS @F1@\n0 @I4@ INDI\n1 NAME Bob /X/\n1 FAMC @F2@\n0 @I5@ INDI\n1 NAME Kay /Z/\n1 FAMS @F2@\n0 @F1@ FAM\n1 HUSB @I1@\n1 WIFE @I3@\n1 CHIL @I2@\n0 @F2@ FAM\n1 HUSB @I1@\n1 WIFE @I5@\n1 CHIL @I4@\n0 TRLR\n";
        let (doc, _) = Document::from_bytes(ged.as_bytes());
        let down = |from: Option<&str>| step_target(&doc, &[], "I1", DOWN, true, false, from);
        assert_eq!(down(None).as_deref(), Some("I3"));
        assert_eq!(down(Some("I4")).as_deref(), Some("I5"));
        assert_eq!(down(Some("I3")).as_deref(), Some("I5"));
        assert_eq!(down(Some("I5")).as_deref(), Some("I3"));
        // A sole partner: ↓ goes back to them.
        assert_eq!(step_target(&doc, &[], "I3", DOWN, true, false, Some("I1")).as_deref(), Some("I1"));
    }

    #[test]
    fn sideways_the_layout_turns_children_to_the_left() {
        let g = Geo { sideways: true };
        // A child one generation on lies to the left; siblings run down.
        assert_eq!(g.pt(pos2(0.0, 100.0)), pos2(-100.0, 0.0));
        assert_eq!(g.pt(pos2(50.0, 0.0)), pos2(0.0, 50.0));
        // A box laid out ea by ed is drawn the usual way round.
        let r = g.rect(Rect::from_min_size(Pos2::ZERO, vec2(g.ea(), g.ed())));
        assert_eq!(r.size(), vec2(BOX_W, BOX_H));
        assert_eq!(Geo::default().rect(Rect::from_min_size(Pos2::ZERO, vec2(BOX_W, BOX_H))).size(), vec2(BOX_W, BOX_H));
    }

    #[test]
    fn sideways_with_partners_shown_up_and_down_cross_to_them() {
        let (doc, _) = Document::from_bytes(FAMILY.as_bytes());
        // My wife stacked below me, the siblings box above.
        let mut boxes = vec![at("I1", 0.0, 0.0), at("I4", 0.0, 80.0)];
        boxes.push((STUB.to_string(), stub_rect(&boxes, "I1", true).unwrap()));
        assert_eq!(step_target(&doc, &boxes, "I1", DOWN, true, true, None).as_deref(), Some("I4"));
        assert_eq!(step_target(&doc, &boxes, "I1", UP, true, true, None).as_deref(), Some(STUB));
        // Down the page, the Ancestors chart's partner key is →.
        assert_eq!(step_target(&doc, &[], "I1", RIGHT, false, false, None).as_deref(), Some("I4"));
    }

    #[test]
    fn a_quick_swipe_is_the_arrow_it_pulls_into_view() {
        use egui::Key;
        assert_eq!(flick_key(vec2(-120.0, 10.0), 0.2), Some(Key::ArrowRight));
        assert_eq!(flick_key(vec2(120.0, -10.0), 0.2), Some(Key::ArrowLeft));
        assert_eq!(flick_key(vec2(5.0, -90.0), 0.2), Some(Key::ArrowDown));
        assert_eq!(flick_key(vec2(0.0, 90.0), 0.2), Some(Key::ArrowUp));
        // Too slow, too short, or slantwise: a pan.
        assert_eq!(flick_key(vec2(-120.0, 0.0), 0.8), None);
        assert_eq!(flick_key(vec2(-20.0, 0.0), 0.1), None);
        assert_eq!(flick_key(vec2(-80.0, 70.0), 0.2), None);
    }

    #[test]
    fn the_opposite_keys_retrace_the_whole_trail() {
        let (doc, _) = Document::from_bytes(FAMILY.as_bytes());
        // Sideways Ancestors: from Old (I5) → to Me (I1), → to Dad (I2).
        let mut tv = TreeView::default();
        let mut root = "I5".to_string();
        let mut walk = |tv: &mut TreeView, dir: Vec2| {
            let (to, back) = tv.key_target(&doc, &root, dir, false).unwrap();
            tv.record(Step { to: to.clone(), from: root.clone(), dir, mode: (tv.mode, tv.sideways), at: None }, back);
            root = to.clone();
            to
        };
        assert_eq!(walk(&mut tv, RIGHT), "I1");
        assert_eq!(walk(&mut tv, RIGHT), "I2");
        assert_eq!(walk(&mut tv, LEFT), "I1");
        assert_eq!(walk(&mut tv, LEFT), "I5");
        // Off the trail, ← is a child again (Old has none).
        assert!(tv.key_target(&doc, "I5", LEFT, false).is_none());
    }

    #[test]
    fn the_siblings_box_sits_left_of_the_row() {
        let mut boxes = vec![at("me", 0.0, 0.0), at("wife", 244.0, 0.0), at("kid", 0.0, 136.0)];
        let stub = stub_rect(&boxes, "me", false).unwrap();
        assert!(stub.right() < boxes[0].1.left());
        assert_eq!(stub.center().y, 0.0);
        // With a partner on the left too, it goes beyond them.
        boxes.push(at("first wife", -244.0, 0.0));
        let stub = stub_rect(&boxes, "me", false).unwrap();
        assert!(stub.right() < boxes[3].1.left());
    }

    #[test]
    fn siblings_list_in_birth_order_opening_next_to_me() {
        let ged = "0 HEAD\n0 @I1@ INDI\n1 NAME Ann /X/\n1 BIRT\n2 DATE 1950\n1 FAMC @F1@\n0 @I2@ INDI\n1 NAME Bob /X/\n1 BIRT\n2 DATE 1945\n1 FAMC @F1@\n0 @I3@ INDI\n1 NAME Cy /X/\n1 BIRT\n2 DATE 1955\n1 FAMC @F1@\n0 @F1@ FAM\n1 CHIL @I1@\n1 CHIL @I2@\n1 CHIL @I3@\n0 TRLR\n";
        let (doc, _) = Document::from_bytes(ged.as_bytes());
        assert_eq!(sibling_rows(&doc, "I1"), ["I2", "I1", "I3"]);
        let l = SiblingList::new(&doc, "I1", None).unwrap();
        assert_eq!(l.rows[l.highlight], "I2");
        let l = SiblingList::new(&doc, "I1", Some("I3")).unwrap();
        assert_eq!(l.rows[l.highlight], "I3");
        let l = SiblingList::new(&doc, "I2", None).unwrap();
        assert_eq!(l.rows[l.highlight], "I1");
    }
}

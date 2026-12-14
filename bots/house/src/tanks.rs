//! Tank-company brains (`Field`): one per side, every hull steered by
//! the same field.
//!  - the GUN takes the hull its crew can track best — slew time, range,
//!    how much of him shows, finishing a wounded one — and STAYS on it
//!    until he's dead or out of sight `HOLD`; it won't fire with a mate
//!    near the impact. FOCUS FIRE prefers a hull mates are engaging;
//!  - MOVEMENT descends an energy landscape over a ring of candidate
//!    spots: be in the range band of the nearest known enemy, seen by
//!    exactly one of them (a fair shot; more is a crossfire, none is no
//!    work) — while reloading or mauled, by none — stay near the platoon,
//!    not on top of a mate. With nothing known the company SWEEPS: even
//!    lanes across the field's width, end to end and back. HULL-DOWN: a
//!    watcher who sees only the turret over a crest counts for less, and
//!    a fire position with the hull masked from all is sought out;
//!  - the SPIRAL replaces that movement with a company MOTIVE MAP: a
//!    vector per 16m cell, rebuilt every tick from the picture — far from
//!    him, in at him curving clockwise; at the orbit radius, round him
//!    clockwise (as the map shows it); inside it, back out. The nearest
//!    enemy has the say, a sighting's pull fading as the minimap fades it.
//!    The radius grows in contact (spiralling out) and tightens with the
//!    company's edge in hulls; with nothing left on the picture the map
//!    spirals round where he was last seen, widening (HUNTING). Each
//!    hull drives along the map, minding mates inside `SPACING`; its gun
//!    lays on the nearest enemy the company remembers and fires there
//!    every time it's loaded. RELIEF (spiral): in contact the ground
//!    bends each hull's way off the map — reloading, downhill into the
//!    depressions; loaded, uphill to the crests — so it dips while it
//!    reloads and comes up to shoot. FLANKS: the flow splits round each
//!    enemy — the side of the line from him to us that a cell is on goes
//!    round that flank, toward his rear — instead of one way round.
//!    PREDICTION: each enemy's motion is read off the company's
//!    sightings; the map is built from where he's going and the gun fires
//!    where he'll be when the round lands, scattered by how unsure that
//!    is (a retreating line no longer gains by being chased). CONTACT
//!    RANGE: the orbit starts at the range contact was made at (he's in
//!    gun range already) and spirals out from there; it used to start at
//!    120m, so first contact meant diving in. It drives at cruising speed
//!    in a fight too.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::{Aim, HullCmd, Overlay, TanksView};
use crate::core::armor::Spot;
use crate::core::config::{armor as acfg, tank as tcfg};
use crate::core::forest::sight_clear;
use crate::core::nav;
use crate::core::rng::Rng;
use crate::core::vehicles::wrap_angle;

/// MOTIVE MAP: cell size, the orbit radius before any contact (on contact
/// it's set to the range he was found at), how fast the
/// radius grows in contact (m/s), and how softly it turns from "in at
/// him" to "round him" to "back out" across the radius (m).
const FLOW_CELL: f32 = 16.0;
const ORBIT_R: f32 = 120.0;
const SPIRAL: f32 = 1.5;
const ORBIT_SOFT: f32 = 40.0;
/// HUNTING: the orbit tightens with the company's edge in hulls (his
/// over ours), never inside this; with nothing remembered the map
/// spirals round where he was last seen, from this radius, widening
/// `SEARCH_GROW` m/s while contact stays lost.
const ORBIT_MIN: f32 = 60.0;
const SEARCH_GROW: f32 = 2.0;
/// CLOSING: at his hulls over ours this low or under, the orbit lets go —
/// the company drives onto him; and the SPREAD search ring turns this
/// fast (rad/s) while it widens, each hull on its own bearing of it.
const COMMIT_ODDS: f32 = 1.0 / 3.0;
const SEARCH_TURN: f32 = 0.05;
/// PATROL LINE: how far past his outermost known hull the line runs on
/// each side (rad of arc, so its ends see round his flanks), how fast each
/// hull sweeps its stretch of it (rad/s of phase), and how far round its
/// slot a hull looks for a spot with a view of his zone's edge (m).
const PATROL_OVERHANG: f32 = 0.35;
const PATROL_RATE: f32 = 0.15;
const PATROL_LOOK: f32 = 18.0;
/// PREDICTION: the longest it extrapolates a hull's motion (s), and the
/// spread of a predicted shot — this share of how far he may have gone,
/// plus a floor (m) — so the guesses scatter round the prediction
/// instead of all missing it the same way.
const LEAD_MAX: f32 = 6.0;
const LEAD_SPREAD: f32 = 0.0;
const LEAD_FLOOR: f32 = 0.0;
/// PREDICTION: a sighting this fresh (s) is preferred to any staler one.
const FRESH: f32 = 1.5;
/// PREDICTION: how much of the straight-line lead to take — he weaves, so
/// the full extrapolation overshoots every turn.
const LEAD_SHARE: f32 = 0.5;

/// A tank company's brain; its tactics are switches.
pub struct Field {
    name: &'static str,
    focus: bool,
    hull_down: bool,
    spiral: bool,
    /// SPIRAL: the ground bends the map (`RELIEF`).
    relief: bool,
    /// SPIRAL: the gun fires where he's going (`PREDICTION`), and the map
    /// is built from where he's going.
    predict: bool,
    predict_map: bool,
    /// SPIRAL: the flow splits round him, each side round its own flank
    /// (not one way round).
    flank: bool,
    /// SPIRAL: drive at cruising speed in a fight too (it only slowed
    /// down because the house AI did).
    cruise_fight: bool,
    /// SPIRAL: the orbit starts at the range contact was made at (it's
    /// in gun range already — spiralling in from there threw it away),
    /// and whether the company is in contact now.
    contact_radius: bool,
    in_contact: bool,
    /// SPIRAL: the map's vectors curl along the field's edge as they near
    /// it (`edge_curl`), so no line runs off the map.
    curl: bool,
    /// SPIRAL: CLOSING — with a big edge the orbit lets go, and with the
    /// picture empty each hull searches its own bearing round the last
    /// sighting (one blob searching one circle let a survivor run out the
    /// clock).
    close: bool,
    /// SPIRAL: PATROL LINE instead of the orbit in contact — an arc at the
    /// orbit's range round his ZONE OF CONTROL (the hulls he's known to
    /// have), spanning past both extremes of it; each hull sweeps its own
    /// stretch back and forth, taking spots with a view of his zone's edge.
    patrol: bool,
    /// The orbit radius this tick (what the patrol line stands off at).
    orbit_now: f32,
    /// SPIRAL: the dispersed FRONT instead of orbit or patrol (see `Front`).
    front: Option<Front>,
    /// PREDICTION: each enemy's motion as read off the company's sightings.
    tracks: BTreeMap<Entity, Track>,
    now: f32,
    hulls: BTreeMap<Entity, HullMem>,
    /// SPIRAL: the company's motive map and what it's built from.
    flow: Overlay,
    flow_r: f32,
    flow_last: Option<Vec2>,
    flow_quiet: f32,
}

/// PREDICTION: where an enemy hull was last seen (and when) and how fast
/// it's been going.
struct Track {
    pos: Vec3,
    at: f32,
    vel: Vec3,
    speed: f32,
}

/// PREDICTION: where `s` will be `ahead` seconds from now, by his motion.
fn predicted(tracks: &BTreeMap<Entity, Track>, s: &Spot, ahead: f32) -> Vec3 {
    match tracks.get(&s.entity) {
        Some(t) => s.pos + t.vel * ((s.age + ahead) * LEAD_SHARE).min(LEAD_MAX),
        None => s.pos,
    }
}

/// What the brain remembers about one of its hulls.
struct HullMem {
    /// Countdown to the next movement decision, and what it picked.
    think: f32,
    goal: Vec3,
    /// The hull its gun is on, and seconds it's been out of sight.
    target: Option<Entity>,
    lost: f32,
    /// Sweeping (nothing known): heading back toward its own side.
    sweep_back: bool,
    /// RELIEF: loaded (uphill) when it last chose its way.
    peeking: bool,
}

impl Field {
    fn new(name: &'static str, focus: bool, hull_down: bool, spiral: bool) -> Self {
        Self {
            name,
            focus,
            hull_down,
            spiral,
            relief: spiral,
            predict: spiral,
            predict_map: spiral,
            flank: spiral,
            cruise_fight: spiral,
            contact_radius: spiral,
            in_contact: false,
            curl: false,
            close: spiral,
            patrol: false,
            orbit_now: ORBIT_R,
            front: spiral.then(Front::default),
            tracks: BTreeMap::new(),
            now: 0.0,
            hulls: BTreeMap::new(),
            flow: Overlay { cell: FLOW_CELL, half: 0.0, field: Vec::new(), lines: Vec::new() },
            flow_r: ORBIT_R,
            flow_last: None,
            flow_quiet: 0.0,
        }
    }
    /// Focus fire and hull-down: the A/B baseline.
    pub fn classic() -> Self {
        Self::new("classic", true, true, false)
    }
    /// Classic's gunnery, moving by the spiral.
    pub fn spiral() -> Self {
        Self::new("spiral", true, true, true)
    }
    /// No tactics at all.
    pub fn plain() -> Self {
        Self::new("plain", false, false, false)
    }
    /// A/B only: the spiral before PREDICTION and the flanking flow.
    pub fn spiral_prev() -> Self {
        Self { predict: false, predict_map: false, flank: false, ..Self::new("spiral0", true, true, true) }
    }
    /// A/B only: one of the three on its own.
    pub fn spiral_variant(name: &'static str, predict: bool, predict_map: bool, flank: bool) -> Self {
        Self { predict, predict_map, flank, ..Self::new(name, true, true, true) }
    }
    /// A/B only: the spiral with or without the contact-range orbit and
    /// cruising in a fight.
    pub fn spiral_ab(name: &'static str, contact_radius: bool, cruise_fight: bool) -> Self {
        Self { contact_radius, cruise_fight, ..Self::new(name, true, true, true) }
    }
    /// A/B only: the spiral without the edge curl.
    pub fn spiral_nocurl(name: &'static str) -> Self {
        Self { curl: false, ..Self::new(name, true, true, true) }
    }
    /// A/B only: the spiral holding a PATROL LINE in contact.
    pub fn spiral_patrol(name: &'static str, curl: bool) -> Self {
        Self { patrol: true, curl, front: None, ..Self::new(name, true, true, true) }
    }
    /// A/B only: the spiral without CLOSING.
    pub fn spiral_noclose(name: &'static str) -> Self {
        Self { close: false, ..Self::new(name, true, true, true) }
    }

    /// PREDICTION: read each enemy's motion off the company's sightings
    /// (a sighting refreshed is a new fix of him).
    fn read_tracks(&mut self, view: &TanksView) {
        self.now += view.dt;
        let now = self.now;
        let top = tcfg::SPEED * 1.6;
        self.tracks.retain(|e, _| view.contacts.iter().any(|s| s.entity == *e));
        for s in view.contacts {
            let at = now - s.age;
            match self.tracks.get_mut(&s.entity) {
                Some(t) if at > t.at + 0.3 && s.pos.distance(t.pos) > 0.05 => {
                    // Direction from the heading he was seen on (it doesn't
                    // lag a weave the way a track of fixes does); only the
                    // speed — signed, he may be reversing — comes from the
                    // fixes.
                    let v = (s.pos - t.pos) / (at - t.at);
                    let v = Vec3::new(v.x, 0.0, v.z);
                    let heading = Vec3::new(-s.yaw.sin(), 0.0, -s.yaw.cos());
                    let speed = v.length().min(top) * v.dot(heading).signum();
                    t.speed = t.speed * 0.5 + speed * 0.5;
                    t.vel = heading * t.speed;
                    t.pos = s.pos;
                    t.at = at;
                }
                Some(t) if at > t.at + 0.3 => {
                    // Seen again where he was: he's stopped.
                    t.speed *= 0.5;
                    t.vel *= 0.5;
                    t.at = at;
                }
                Some(_) => {}
                None => {
                    self.tracks.insert(s.entity, Track { pos: s.pos, at, vel: Vec3::ZERO, speed: 0.0 });
                }
            }
        }
    }



    /// SPIRAL: rebuild the motive map from the company's picture.
    fn build_flow(&mut self, view: &TanksView) {
        let t = view.team as usize;
        let half = view.half;
        let known: Vec<(Vec2, f32)> = view.contacts.iter().map(|s| (if self.predict_map { predicted(&self.tracks, s, 0.0) } else { s.pos }.xz(), fade(s))).collect();
        // FLANKS: each side of the line from him to us goes round its own
        // flank — the axis is toward the company's middle.
        let centre = (!view.hulls.is_empty()).then(|| view.hulls.iter().map(|h| h.pos.xz()).sum::<Vec2>() / view.hulls.len() as f32);
        let flank = self.flank.then_some(centre).flatten();
        // CONTACT RANGE: on first contact (or contact regained once the
        // picture emptied) the orbit is set to how far off he is — from the
        // company's middle to the nearest of them — then spirals out.
        if known.is_empty() {
            self.in_contact = false;
        } else if !self.in_contact {
            self.in_contact = true;
            if let (true, Some(c)) = (self.contact_radius, centre) {
                let range = known.iter().map(|(e, _)| e.distance(c)).fold(f32::INFINITY, f32::min);
                self.flow_r = range.max(ORBIT_MIN);
            }
        }
        if !known.is_empty() {
            self.flow_r += SPIRAL * view.dt;
        }
        // Where he was last seen (the freshest sighting while one's live),
        // and how long since.
        self.flow_quiet += view.dt;
        if let Some(s) = view.contacts.iter().filter(|s| s.age < 1.0).min_by(|a, b| a.age.total_cmp(&b.age)) {
            self.flow_last = Some(s.pos.xz());
            self.flow_quiet = 0.0;
        }
        let ahead = Vec2::new(0.0, (view.homes[1 - t].z - view.homes[t].z).signum());
        let n = (2.0 * half / FLOW_CELL).ceil() as usize + 1;
        // HUNTING: the orbit tightens with our edge in hulls...
        let odds = (view.alive[1 - t] as f32 / view.alive[t].max(1) as f32).min(1.0);
        let r = if self.close && odds <= COMMIT_ODDS { 0.0 } else { (self.flow_r * odds).max(ORBIT_MIN) };
        self.orbit_now = r;
        // ...and with nothing left on the picture, search round where he
        // was last seen, widening.
        let search = self.flow_last.map(|e| (e, ORBIT_MIN + SEARCH_GROW * self.flow_quiet));
        self.flow.half = half;
        self.flow.field = (0..n * n)
            .map(|i| {
                let p = Vec2::new(-half + (i % n) as f32 * FLOW_CELL, -half + (i / n) as f32 * FLOW_CELL);
                let v = motive(&known, r, search, ahead, flank, p);
                if self.curl { edge_curl(v, p, half) } else { v }
            })
            .collect();
    }
}

/// EDGE CURL: how far in from the edge (m) the curl has mostly faded.
const CURL_SOFT: f32 = 60.0;

/// EDGE CURL: bend `v` at `p` away from running off the field. By how
/// near the nearest edge is — none at the centre, all of it at the edge,
/// on a tanh — the part of `v` heading out through that edge is taken
/// away, so a line straight out from the middle stays straight, and at
/// the edge it runs along it, whichever way it was already tipping
/// (straight out, the clockwise way).
fn edge_curl(v: Vec2, p: Vec2, half: f32) -> Vec2 {
    let (ax, az) = (p.x.abs(), p.y.abs());
    let n = if ax > az { Vec2::new(p.x.signum(), 0.0) } else { Vec2::new(0.0, p.y.signum()) };
    let d = (half - ax.max(az)).max(0.0);
    let k = 1.0 - (d / CURL_SOFT).tanh() / (half / CURL_SOFT).tanh();
    let out = v.dot(n);
    if out <= 0.0 {
        return v;
    }
    let along = v - n * out;
    let tip = if along.length() > 1e-3 { along.normalize() } else { Vec2::new(-n.y, n.x) };
    // Keep the speed: what's taken off the outward part goes along the edge.
    let kept = out * (1.0 - k);
    (tip * (v.length() * v.length() - kept * kept).max(0.0).sqrt() + n * kept).normalize_or(v)
}

/// How much a sighting still counts, as the minimap fades it: full while
/// live (seen in the last second), then down to nothing over `MEMORY`.
fn fade(s: &Spot) -> f32 {
    if s.age < 1.0 {
        1.0
    } else {
        (1.0 - s.age / acfg::MEMORY).clamp(0.0, 1.0)
    }
}

/// Round `e` with a radial pull to radius `r`: clockwise (on the map: x
/// right, +z down), or — given where we are (`from`) — round whichever
/// flank of him `p` is on, toward his rear (the two sides of the line
/// from him to us wrap opposite ways and meet behind him).
fn orbit(e: Vec2, r: f32, p: Vec2, from: Option<Vec2>) -> Vec2 {
    let d = p - e;
    let dist = d.length().max(1.0);
    let out = d / dist;
    let mut round = Vec2::new(-out.y, out.x);
    if let Some(c) = from {
        let axis = (c - e).normalize_or(out);
        // Away from the axis: the tangent that opens the angle to it.
        if axis.perp_dot(out) < 0.0 {
            round = -round;
        }
    }
    let radial = -((dist - r) / ORBIT_SOFT).tanh();
    (round + out * radial * 1.5).normalize()
}

/// The motive at `p`: per known enemy, `orbit` him at `r`; the nearest
/// has the say. A sighting's pull fades as it goes stale, handing over
/// to `search` — orbiting where he was last seen — or, before any
/// contact, straight `ahead`.
fn motive(known: &[(Vec2, f32)], r: f32, search: Option<(Vec2, f32)>, ahead: Vec2, flank: Option<Vec2>, p: Vec2) -> Vec2 {
    let lost = search.map_or(ahead, |(e, r)| orbit(e, r, p, None));
    let (mut v, mut held, mut wsum) = (Vec2::ZERO, 0.0, 0.0);
    for (e, fade) in known {
        let dist = (p - *e).length();
        let w = (dist + 10.0).powi(-4);
        v += orbit(*e, r, p, flank) * w;
        held += fade * w;
        wsum += w;
    }
    if wsum > 0.0 {
        let held = held / wsum;
        ((v / wsum).normalize_or_zero() * held + lost * (1.0 - held)).normalize_or(lost)
    } else {
        lost
    }
}

impl Field {
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The spiral's motive map, for the minimap.
    pub fn overlay(&self) -> Option<&Overlay> {
        self.spiral.then_some(&self.flow)
    }

    /// The company's orders this tick.
    pub fn tanks(&mut self, view: &TanksView, rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        let dt = view.dt;
        let team = view.team as usize;
        let enemy = 1 - team;
        let half = view.half;
        self.read_tracks(view);
        if self.spiral && self.front.is_none() {
            self.build_flow(view);
        }
        // Forget the dead; new hulls think staggered (40 hulls don't all
        // decide on one tick).
        self.hulls.retain(|e, _| view.hulls.iter().any(|h| h.e == *e));
        for (i, h) in view.hulls.iter().enumerate() {
            self.hulls.entry(h.e).or_insert(HullMem { think: i as f32 * 0.031, goal: h.pos, target: None, lost: 0.0, sweep_back: false, peeking: false });
        }
        let known: Vec<Vec3> = view.contacts.iter().map(|s| s.pos).collect();
        let press = view.pressure();
        let front_goals = match self.front.as_mut() {
            Some(fr) => {
                let goals = fr.plan(view);
                fr.draw(&mut self.flow, view.half);
                Some(goals)
            }
            None => None,
        };
        // PATROL LINE: his zone (predicted spots), its middle, and the arc
        // round it from his left extreme to his right as seen from us.
        let line = if self.patrol && !known.is_empty() && !view.hulls.is_empty() {
            let zone: Vec<Vec2> = view.contacts.iter().map(|s| predicted(&self.tracks, s, 0.0).xz()).collect();
            let g = zone.iter().sum::<Vec2>() / zone.len() as f32;
            let c = view.hulls.iter().map(|h| h.pos.xz()).sum::<Vec2>() / view.hulls.len() as f32;
            let toward_us = (c - g).normalize_or(Vec2::Y);
            let base = toward_us.y.atan2(toward_us.x);
            let ang = |p: Vec2| {
                let d = p - g;
                wrap_angle(d.y.atan2(d.x) - base)
            };
            let reach = zone.iter().map(|z| z.distance(g)).fold(0.0f32, f32::max);
            let radius = reach + self.orbit_now;
            let (lo, hi) = zone.iter().fold((0.0f32, 0.0f32), |(lo, hi), z| {
                let a = ang(*z);
                (lo.min(a), hi.max(a))
            });
            let (lo, hi) = ((lo - PATROL_OVERHANG).max(-2.6), (hi + PATROL_OVERHANG).min(2.6));
            // Hulls take slots in the order they already stand round him.
            let mut order: Vec<(f32, Entity)> = view.hulls.iter().map(|h| (ang(h.pos.xz()), h.e)).collect();
            order.sort_by(|a, b| a.0.total_cmp(&b.0));
            let slot: BTreeMap<Entity, usize> = order.iter().enumerate().map(|(i, (_, e))| (*e, i)).collect();
            Some((g, base, radius, lo, hi, slot, zone))
        } else {
            None
        };
        let mut orders = Vec::new();
        for (idx, h) in view.hulls.iter().enumerate() {
            let pos = h.pos;
            let muzzle = pos + Vec3::Y * tcfg::TURRET;
            let mates_targets: Vec<Option<Entity>> = view.hulls.iter().filter(|o| o.e != h.e).map(|o| self.hulls.get(&o.e).and_then(|m| m.target)).collect();
            let mem = self.hulls.get_mut(&h.e).expect("added above");

            // TARGET, on each look: stay on the one we're on while he
            // shows (and through a short loss of him — a crest, a tree, a
            // mate across the line); otherwise the one we can track best.
            if h.looked {
                let mut best: Option<(f32, Entity)> = None;
                let mut on_target = false;
                for v in h.in_view.iter().filter(|v| v.dist >= tcfg::RANGE_MIN && v.area >= acfg::SEE) {
                    if mem.target == Some(v.e) {
                        on_target = true;
                        best = Some((f32::NEG_INFINITY, v.e));
                        continue;
                    }
                    if on_target {
                        continue;
                    }
                    let bearing = (-(v.pos.x - pos.x)).atan2(-(v.pos.z - pos.z));
                    let mut score = wrap_angle(bearing - h.turret).abs() / tcfg::TRAVERSE + v.dist / 120.0 + v.hp / tcfg::HP - (v.area / 300.0).min(1.0) * 0.5;
                    // FOCUS FIRE: a hull mates are already shooting at goes
                    // down sooner — three half-dead tanks still shoot back.
                    if self.focus {
                        let on = mates_targets.iter().filter(|t| **t == Some(v.e)).count();
                        score -= 0.35 * on.min(3) as f32;
                    }
                    if best.is_none_or(|(b, _)| score < b) {
                        best = Some((score, v.e));
                    }
                }
                let alive = mem.target.is_some_and(|t| view.contacts.iter().any(|s| s.entity == t));
                if !on_target && alive && mem.lost < acfg::HOLD {
                    mem.lost += acfg::SCAN;
                } else {
                    mem.lost = 0.0;
                    mem.target = best.map(|(_, e)| e);
                }
            }
            let nearest_known = known.iter().min_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos))).copied();
            // Never into a mate: nobody of ours within the burst.
            let clear = |p: Vec3| view.hulls.iter().all(|o| o.e == h.e || o.pos.distance(p) > 9.0);

            // GUN.
            let (aim, fire) = if self.spiral {
                // SPIRAL: on the nearest enemy the company remembers (its
                // own sighting or a mate's), every time it's loaded.
                let mut anchor = view.contacts.iter().min_by(|a, b| a.pos.distance_squared(pos).total_cmp(&b.pos.distance_squared(pos))).map(|s| s.pos);
                // PREDICTION: where he'll be when the round gets there,
                // scattered by how unsure that is.
                if self.predict {
                    // Fresh sightings first: a stale one's error grows by the
                    // second (it's what the trace showed the misses were).
                    let fresh = view.contacts.iter().any(|s| s.age < FRESH);
                    let pick = view.contacts.iter().filter(|s| !fresh || s.age < FRESH).map(|s| (s, predicted(&self.tracks, s, muzzle.distance(s.pos) / tcfg::SHOT_SPEED))).min_by(|a, b| a.1.distance_squared(pos).total_cmp(&b.1.distance_squared(pos)));
                    if let Some((s, p)) = pick {
                        let gone = p.distance(s.pos);
                        let spread = LEAD_SPREAD * gone + LEAD_FLOOR;
                        anchor = Some(p + Vec3::new(rng.range(-spread, spread), 0.0, rng.range(-spread, spread)));
                    }
                }
                match anchor {
                    Some(p) => (Aim::Point(p), clear(p) && muzzle.distance(p) >= tcfg::RANGE_MIN),
                    None => (Aim::Point(nearest_known.unwrap_or(view.homes[enemy])), false),
                }
            } else {
                match mem.target.and_then(|t| view.contacts.iter().find(|s| s.entity == t)) {
                    Some(s) => (Aim::Tracked, clear(s.pos)),
                    None => (Aim::Point(nearest_known.unwrap_or(view.homes[enemy])), false),
                }
            };

            // MOVE: descend the field over a ring of candidate spots.
            // (RELIEF re-picks the moment the gun is loaded, or empty.)
            let loaded = h.cooldown < PEEK_LEAD;
            if self.relief && loaded != mem.peeking {
                mem.peeking = loaded;
                mem.think = 0.0;
            }
            mem.think -= dt;
            if mem.think <= 0.0 {
                mem.think = acfg::THINK;
                let mates: Vec<Vec3> = view.hulls.iter().filter(|o| o.e != h.e).map(|o| o.pos).collect();
                if self.front.is_some() {
                    // The FRONT sets every goal (below).
                } else if self.spiral {
                    // Along the company's motive map, bent by the ground
                    // in contact, minding mates.
                    let mut v = self.flow.at(pos.xz());
                    if let Some((g, base, radius, lo, hi, slot, zone)) = &line {
                        // This hull's stretch of the arc, swept back and forth.
                        let n = slot.len().max(1) as f32;
                        let i = slot.get(&h.e).copied().unwrap_or(idx) as f32;
                        let width = (hi - lo) / n;
                        let sweep = (self.now * PATROL_RATE + i * 1.3).sin() * 0.5 * width;
                        let a = base + lo + (i + 0.5) * width + sweep;
                        let spot = *g + Vec2::new(a.cos(), a.sin()) * *radius;
                        // Of the slot and a few spots round it, one with a
                        // view of his zone's nearest edge.
                        let edge_pt = zone.iter().copied().min_by(|p, q| p.distance_squared(spot).total_cmp(&q.distance_squared(spot))).unwrap_or(*g);
                        let edge_eye = Vec3::new(edge_pt.x, view.terrain.height_at(edge_pt.x, edge_pt.y) + tcfg::TURRET, edge_pt.y);
                        let sees = |q: Vec2| sight_clear(view.terrain, view.blocks, view.forest, Vec3::new(q.x, view.terrain.height_at(q.x, q.y) + tcfg::TURRET, q.y), edge_eye);
                        let mut best = spot;
                        if !sees(spot) {
                            for k in 0..6 {
                                let b = k as f32 * std::f32::consts::TAU / 6.0;
                                let q = spot + Vec2::new(b.cos(), b.sin()) * PATROL_LOOK;
                                if sees(q) {
                                    best = q;
                                    break;
                                }
                            }
                        }
                        v = (best - pos.xz()).normalize_or(v);
                    }
                    if self.relief && nearest_known.is_some() {
                        let up = uphill(view, pos.xz());
                        let w = RELIEF * (up.length() / RELIEF_SLOPE).min(1.0);
                        v += up.normalize_or_zero() * w * if loaded { 1.0 } else { -1.0 };
                    }
                    for m in &mates {
                        let d = pos.xz() - m.xz();
                        let l = d.length();
                        if l > 0.01 && l < acfg::SPACING {
                            v += d / l * (acfg::SPACING - l) / acfg::SPACING;
                        }
                    }
                    let v = if self.curl { edge_curl(v.normalize_or_zero(), pos.xz(), half) } else { v };
                    let v = v.normalize_or_zero() * 40.0;
                    let edge = half - 15.0;
                    mem.goal = Vec3::new((pos.x + v.x).clamp(-edge, edge), 0.0, (pos.z + v.y).clamp(-edge, edge));
                    // SPREAD SEARCH: nothing on the picture — each hull makes
                    // for its own bearing on a ring round the last sighting
                    // that widens and turns, so the company combs an area.
                    if let (true, true, Some(last)) = (self.close, known.is_empty(), self.flow_last) {
                        let n = view.hulls.len().max(1) as f32;
                        let a = std::f32::consts::TAU * idx as f32 / n + SEARCH_TURN * self.flow_quiet;
                        let rr = ORBIT_MIN + SEARCH_GROW * self.flow_quiet;
                        let p = last + Vec2::new(a.cos(), a.sin()) * rr;
                        mem.goal = Vec3::new(p.x.clamp(-edge, edge), 0.0, p.y.clamp(-edge, edge));
                    }
                } else {
                    mem.goal = field_step(view, h, idx, &mates, &known, nearest_known, press, self.hull_down, &mut mem.sweep_back);
                }
            }
            if let Some(g) = front_goals.as_ref().and_then(|g| g.get(&h.e)) {
                mem.goal = *g;
            }
            let cruise = self.cruise_fight || (mem.target.is_none() && nearest_known.is_none());
            orders.push((h.e, HullCmd { goal: mem.goal, cruise, track: mem.target, aim, fire, ..Default::default() }));
        }
        orders
    }
}

/// RELIEF: seconds before the gun is ready that a hull turns uphill (about
/// the climb to a crest); how hard the slope bends its way off the map's
/// (against the map's unit vector), at full strength from `RELIEF_SLOPE`
/// rise per metre; and the half-span (m) the slope is read over.
const PEEK_LEAD: f32 = 1.5;
const RELIEF: f32 = 0.8;
const RELIEF_SLOPE: f32 = 0.08;
const RELIEF_SPAN: f32 = 8.0;

/// RELIEF: the way uphill at `p` and how steep (rise per metre).
fn uphill(view: &TanksView, p: Vec2) -> Vec2 {
    let h = |x: f32, z: f32| view.terrain.height_at(x, z);
    let s = RELIEF_SPAN;
    Vec2::new(h(p.x + s, p.y) - h(p.x - s, p.y), h(p.x, p.y + s) - h(p.x, p.y - s)) / (2.0 * s)
}

/// One step of the energy descent for hull `h` (the `idx`th of the
/// company): the best of a ring of candidate spots round it.
#[allow(clippy::too_many_arguments)]
fn field_step(view: &TanksView, h: &super::OwnHull, idx: usize, mates: &[Vec3], known: &[Vec3], nearest_known: Option<Vec3>, press: f32, hull_down: bool, sweep_back: &mut bool) -> Vec3 {
    let pos = h.pos;
    let team = view.team as usize;
    let enemy = 1 - team;
    let half = view.half;
    let mauled = h.hp < tcfg::HP * 0.35;
    let reloading = h.cooldown > acfg::RELOAD * 0.4;
    let platoon: Vec<Vec3> = view.hulls.iter().filter(|o| o.e != h.e && o.platoon == h.platoon).map(|o| o.pos).collect();
    let centre = (!platoon.is_empty()).then(|| platoon.iter().sum::<Vec3>() / platoon.len() as f32);
    // The nearest few known enemies are the ones worth a sight check.
    let mut threats: Vec<Vec3> = known.to_vec();
    threats.sort_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos)));
    threats.truncate(3);
    // Nothing in the picture: SWEEP. The survivors spread across the
    // field's width in even lanes and comb it end to end and back —
    // everyone making for one last-contact point let a hidden hull 150m
    // off to the side outlast the clock. Lane 0 on the company's left,
    // as it formed up (measured along its own frontage: in world x, one
    // company's lanes crossed its whole line to get there).
    let span = half - 40.0;
    let left = -view.homes[team].z.signum();
    let lane_x = left * (span - 2.0 * span * (idx as f32 + 0.5) / view.hulls.len().max(1) as f32);
    let (far, near) = (view.homes[enemy].z, view.homes[team].z);
    let end = if *sweep_back { near } else { far };
    if (pos.z - end).abs() < 30.0 {
        *sweep_back = !*sweep_back;
    }
    let search = Vec3::new(lane_x, 0.0, end);
    let (t, b, f) = (view.terrain, view.blocks, view.forest);
    let energy = |p: Vec3| -> f32 {
        let mut u = 0.0;
        match nearest_known {
            Some(_) => {
                let dn = threats.iter().map(|e| e.distance(p)).fold(f32::INFINITY, f32::min);
                // PRESSURE closes the band (to ~35-75m) and makes being seen
                // cheaper: a stalemate gets broken, an edge in numbers used.
                let (lo, hi) = if mauled {
                    (acfg::BAND_MAX, acfg::BAND_MAX + 60.0)
                } else {
                    (acfg::BAND_MIN * (1.0 - 0.5 * press), acfg::BAND_MAX * (1.0 - 0.45 * press))
                };
                u += (dn - hi).max(0.0) * 0.8 + (lo - dn).max(0.0) * 1.2;
                let eye = p + Vec3::Y * tcfg::TURRET;
                let (mut full, mut turret_only) = (0.0f32, 0.0f32);
                for e in threats.iter().filter(|e| e.distance(p) < acfg::SIGHT_LIMIT) {
                    let from = *e + Vec3::Y * tcfg::TURRET;
                    if !sight_clear(t, b, f, from, eye) {
                        continue;
                    }
                    if hull_down && !sight_clear(t, b, f, from, p + Vec3::Y * 1.0) {
                        turret_only += 1.0;
                    } else {
                        full += 1.0;
                    }
                }
                let seen = full + turret_only * 0.6;
                if full == 0.0 && turret_only > 0.0 {
                    u -= 4.0;
                }
                let k = 14.0 * (1.0 - 0.5 * press);
                u += if mauled || reloading {
                    seen * k
                } else if seen < 0.5 {
                    7.0 * (1.0 - seen)
                } else {
                    (seen - 1.0).max(0.0) * k
                };
            }
            None => u += Vec2::new(search.x - p.x, search.z - p.z).length() * 0.5,
        }
        if let Some(c) = centre {
            u += (Vec2::new(c.x - p.x, c.z - p.z).length() - 35.0).max(0.0) * 0.6;
        }
        // Dispersion: a mate inside 25m is one round for two hulls (and
        // they bunched — a quarter of the time under 10m).
        for m in mates {
            let d = Vec2::new(m.x - p.x, m.z - p.z).length();
            u += (acfg::SPACING - d).max(0.0) * 1.5;
        }
        u
    };
    let open = |p: Vec3| p.x.abs() < half - 10.0 && p.z.abs() < half - 10.0 && nav::tank_drivable(t, b, p.x.floor() as i32, p.z.floor() as i32, 2);
    let mut best_p = pos;
    let mut best_u = energy(pos) - 2.0;
    for ring in [16.0f32, 32.0] {
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::TAU / 8.0 + ring * 0.05;
            let cand = pos + Vec3::new(a.cos(), 0.0, a.sin()) * ring;
            if !open(cand) {
                continue;
            }
            let u = energy(cand);
            if u < best_u {
                best_u = u;
                best_p = cand;
            }
        }
    }
    best_p
}

// ---------------------------------------------------------------- the front

/// FRONT: how long a spotter keeps evading after he last saw anyone (s);
/// how far round him he looks for cover (m); the retreat's WAVE — how far
/// either side of straight it curves (rad) and how long one full wave
/// takes (s); mates closer than `CLUMP` (m) push apart, harder the closer.
const EVADE_HOLD: f32 = 3.0;
const EVADE_LOOK: f32 = 40.0;
const WAVE: f32 = 0.52;
const WAVE_PERIOD: f32 = 6.0;
const CLUMP: f32 = 40.0;
const CLUMP_PUSH: f32 = 2.0;
/// FRONT: a spotter has been seen and probably hit — he holds off longer
/// the more he's taken (up to `EVADE_HURT` s more), then for `CAUTION` s
/// (plus the same again for damage) he works across the field rather than
/// in at them, letting mates lead.
const EVADE_HURT: f32 = 12.0;
const CAUTION: f32 = 10.0;
/// Off: sparred against the entrants it cost games against anvil (vs
/// both, 16 seeds x2 both ways: without 40-24 / 45-19, with 40-24 /
/// 39-24-1).
const CAUTIOUS: bool = false;
/// FRONT: once out of sight a spotter STRAFES the front — counting mates
/// within `STRAFE_LOOK` (m) each side to take the emptier one, kept
/// `SIDE_HOLD` s once picked.
const STRAFE_LOOK: f32 = 80.0;
const SIDE_HOLD: f32 = 4.0;

/// FRONT: no shape is imposed — every hull drives flat out (cruise) toward
/// the nearest enemy the company knows (his home before contact: straight
/// up the field), getting close enough to hit, with a PRESSURE AGAINST
/// CLUMPING (mates inside `CLUMP` push it away, harder the closer) that
/// spreads the company out. A hull whose own crew sees an enemy has been
/// seen: that SPOTTER evades (until `EVADE_HOLD` after his last sight) for
/// the spot round him out of their sight and farthest from them, its way
/// out curving in and out on a WAVE, while everyone's gun takes the
/// nearest enemy the company has.
#[derive(Default)]
struct Front {
    /// Hulls evading, and until when; hulls cautious after it, until when.
    evade: BTreeMap<Entity, f32>,
    wary: BTreeMap<Entity, f32>,
    /// A hidden spotter's strafing side, and until when he keeps it.
    side: BTreeMap<Entity, (f32, f32)>,
    now: f32,
    /// What it drew (for the minimap): each spotter's way out.
    ways: Vec<(Vec2, Vec2)>,
}

impl Front {
    fn plan(&mut self, view: &TanksView) -> BTreeMap<Entity, Vec3> {
        self.now += view.dt;
        let team = view.team as usize;
        let enemy = 1 - team;
        let f = (view.homes[enemy].z - view.homes[team].z).signum();
        let half = view.half;
        let edge = half - 15.0;
        let (t, b, fo) = (view.terrain, view.blocks, view.forest);
        let mut goals = BTreeMap::new();
        self.ways.clear();
        self.evade.retain(|e, _| view.hulls.iter().any(|h| h.e == *e));
        self.wary.retain(|e, _| view.hulls.iter().any(|h| h.e == *e));
        for (i, h) in view.hulls.iter().enumerate() {
            let seen: Vec<Vec3> = h.in_view.iter().filter(|v| v.area >= acfg::SEE).map(|v| v.pos).collect();
            if !seen.is_empty() {
                let hurt = if CAUTIOUS { 1.0 - (h.hp / tcfg::HP).clamp(0.0, 1.0) } else { 0.0 };
                let until = self.now + EVADE_HOLD + EVADE_HURT * hurt;
                self.evade.insert(h.e, until);
                if CAUTIOUS {
                    self.wary.insert(h.e, until + CAUTION * (1.0 + hurt));
                }
            }
            let evading = self.evade.get(&h.e).is_some_and(|until| *until > self.now);
            let p = h.pos.xz();
            // Pressure against clumping.
            let mut push = Vec2::ZERO;
            for o in view.hulls.iter().filter(|o| o.e != h.e) {
                let d = p - o.pos.xz();
                let l = d.length();
                if l > 0.01 && l < CLUMP {
                    push += d / l * (CLUMP - l) / CLUMP * CLUMP_PUSH;
                }
            }
            if evading && seen.is_empty() {
                // SPOTTER, OUT OF SIGHT: break direction and strafe the
                // front — across the line to the nearest known enemy, toward
                // the emptier stretch, by the spots that stay hidden.
                let threats: Vec<Vec3> = view.contacts.iter().filter(|s| s.pos.xz().distance(p) < SIGHT_LIMIT_FRONT).map(|s| s.pos).collect();
                if let Some(foe) = threats.iter().map(|e| e.xz()).min_by(|a, c| a.distance_squared(p).total_cmp(&c.distance_squared(p))) {
                    let axis = (foe - p).normalize_or(Vec2::new(0.0, f));
                    let across = Vec2::new(-axis.y, axis.x);
                    let side = match self.side.get(&h.e) {
                        Some((s0, until)) if *until > self.now => *s0,
                        _ => {
                            let crowd = |dir: f32| -> f32 {
                                let mut c = 0.0;
                                for o in view.hulls.iter().filter(|o| o.e != h.e) {
                                    let d = o.pos.xz() - p;
                                    if d.dot(across) * dir > 0.0 && d.length() < STRAFE_LOOK {
                                        c += 1.0 - d.length() / STRAFE_LOOK;
                                    }
                                }
                                let ahead = p + across * dir * STRAFE_LOOK * 0.5;
                                if ahead.x.abs() > edge || ahead.y.abs() > edge {
                                    c += 10.0;
                                }
                                c
                            };
                            let s0 = if crowd(1.0) <= crowd(-1.0) { 1.0 } else { -1.0 };
                            self.side.insert(h.e, (s0, self.now + SIDE_HOLD));
                            s0
                        }
                    };
                    let base = (across * side + push * 0.5).normalize_or(across * side);
                    let mut best = (f32::INFINITY, base);
                    for k in -3i32..=3 {
                        let (sn, cs) = (k as f32 * 0.26).sin_cos();
                        let w = Vec2::new(base.x * cs - base.y * sn, base.x * sn + base.y * cs);
                        let q = (p + w * EVADE_LOOK).clamp(Vec2::splat(-edge), Vec2::splat(edge));
                        let hull = Vec3::new(q.x, t.height_at(q.x, q.y) + 1.0, q.y);
                        let exposed = threats.iter().filter(|e| sight_clear(t, b, fo, **e + Vec3::Y * tcfg::TURRET, hull)).count() as f32;
                        let score = exposed * 10.0 + k.abs() as f32;
                        if score < best.0 {
                            best = (score, w);
                        }
                    }
                    let g = (p + best.1 * EVADE_LOOK).clamp(Vec2::splat(-edge), Vec2::splat(edge));
                    goals.insert(h.e, Vec3::new(g.x, 0.0, g.y));
                    self.ways.push((p, g));
                    continue;
                }
            }
            if !seen.is_empty() {
                self.side.remove(&h.e);
            }
            if evading {
                // SPOTTER, SEEN: out of their sight, as far from them as he can.
                let threats: Vec<Vec3> = if seen.is_empty() {
                    view.contacts.iter().filter(|s| s.pos.xz().distance(p) < SIGHT_LIMIT_FRONT).map(|s| s.pos).collect()
                } else {
                    seen
                };
                let mut best = (f32::INFINITY, p);
                for k in 0..12 {
                    let a = k as f32 * std::f32::consts::TAU / 12.0;
                    let q = (p + Vec2::new(a.cos(), a.sin()) * EVADE_LOOK).clamp(Vec2::splat(-edge), Vec2::splat(edge));
                    let hull = Vec3::new(q.x, t.height_at(q.x, q.y) + 1.0, q.y);
                    let exposed = threats.iter().filter(|e| sight_clear(t, b, fo, **e + Vec3::Y * tcfg::TURRET, hull)).count() as f32;
                    let near = threats.iter().map(|e| e.xz().distance(q)).fold(f32::INFINITY, f32::min);
                    let score = exposed * 1000.0 - near;
                    if score < best.0 {
                        best = (score, q);
                    }
                }
                // The wave: curving in and out either side of the way out
                // (each hull on its own phase).
                let way = (best.1 - p).normalize_or(Vec2::new(0.0, -f)) + push * 0.5;
                let way = way.normalize_or(Vec2::new(0.0, -f));
                let turn = WAVE * (std::f32::consts::TAU * self.now / WAVE_PERIOD + i as f32 * 1.7).sin();
                let (sn, cs) = turn.sin_cos();
                let way = Vec2::new(way.x * cs - way.y * sn, way.x * sn + way.y * cs);
                let g = (p + way * EVADE_LOOK).clamp(Vec2::splat(-edge), Vec2::splat(edge));
                goals.insert(h.e, Vec3::new(g.x, 0.0, g.y));
                self.ways.push((p, g));
                continue;
            }
            // ADVANCE: at the nearest known enemy (straight up the field
            // before contact), pressed apart from mates.
            let target = view.contacts.iter().map(|s| s.pos.xz()).min_by(|a, c| a.distance_squared(p).total_cmp(&c.distance_squared(p))).unwrap_or(Vec2::new(p.x, view.homes[enemy].z));
            let toward = (target - p).normalize_or(Vec2::new(0.0, f));
            // CAUTIOUS: across the field (and a little back), not in.
            let toward = if self.wary.get(&h.e).is_some_and(|until| *until > self.now) {
                let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                Vec2::new(-toward.y, toward.x) * side - toward * 0.3
            } else {
                toward
            };
            let way = (toward + push).normalize_or(Vec2::new(0.0, f));
            let g = (p + way * 40.0).clamp(Vec2::splat(-edge), Vec2::splat(edge));
            goals.insert(h.e, Vec3::new(g.x, 0.0, g.y));
        }
        goals
    }

    /// The front on the minimap: each spotter's way out (cyan).
    fn draw(&self, flow: &mut Overlay, half: f32) {
        flow.half = half;
        flow.field.clear();
        flow.lines.clear();
        for (a, b) in &self.ways {
            flow.lines.push((*a, *b, [120, 220, 255]));
        }
    }
}

/// FRONT: a spotter with nobody in his own sight now evades the known
/// enemies within this range (m).
const SIGHT_LIMIT_FRONT: f32 = 380.0;

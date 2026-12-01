//! A room's marker in TF2: laid on the map's floors (see `maps::drape`) and shown by its relay
//! as beams, which it keeps (showing them again before they fade), handed it whole whenever the
//! marker changes. A beam cannot be taken back, so a cleared marker goes within the relay's
//! refresh.

use std::sync::Arc;

use anyhow::{Result, bail};
use stvtf::relay::{Beam, Light, Note};

use super::Room;
use super::drawing::Kept;
use super::state::Inner;
use crate::maps::drape::{self, Drape, Ground, Piece};
use crate::rooms::people::People;
use crate::sync::lock;

/// The pages' inks for those who picked none (`app/room/telestrator.js`).
const INKS: [[u8; 3]; 6] =
    [[0xff, 0xd2, 0x3f], [0x4f, 0xd1, 0xc5], [0xf4, 0x72, 0xb6], [0xa3, 0xe6, 0x35], [0xfb, 0x92, 0x3c], [0xc0, 0x84, 0xfc]];
/// How wide the lines are, in units.
const WIDTH: f32 = 5.0;
/// Each line is a fence: the line on the floor, another this much above it, and posts between them
/// at every corner and at least this often.
const FENCE: f64 = 40.0;
const POST_EVERY: f64 = 64.0;
/// How fast the lines' texture runs toward the stroke's end, showing which way it goes.
const SCROLL: u8 = 20;
/// The arrowhead at a finished stroke's end: its wings' length and angle off the line.
pub(super) const HEAD: f64 = 96.0;
pub(super) const HEAD_ANGLE: f64 = 30.0;
/// The most beams of the marker shown in TF2: what the relay keeps up with, and what a client
/// takes.
const MAX_MARKER_BEAMS: usize = 1200;

/// The life given to the marker's beams: none, as the relay sets it and shows kept beams again
/// as they run out.
const KEPT_LIFE: f32 = 0.0;

/// `marker` as TF2 shows it, on `ground` (none while no TF2 clients are in to see it); refused
/// when it is more than TF2 shows.
pub(super) fn marker_in_tf2(ground: Option<&Ground>, marker: &[Kept], people: &People) -> Result<Option<Vec<Beam>>> {
    let Some(ground) = ground else { return Ok(None) };
    let all = marker_beams(ground, marker, people);
    if all.len() > MAX_MARKER_BEAMS {
        bail!("TF2 cannot show more marker: clear it first.");
    }
    Ok(Some(all))
}

/// `marker` as beams, each stroke in the ink it was drawn in, a finished one with its
/// arrowhead.
fn marker_beams(ground: &Ground, marker: &[Kept], people: &People) -> Vec<Beam> {
    let mut all = Vec::new();
    for k in marker {
        let ink = k.ink.as_deref().and_then(rgb).unwrap_or_else(|| ink_of(people, k.by));
        if let Some(arc) = &k.arc {
            all.extend(super::arc::arc_beams(arc, ink, KEPT_LIFE));
            continue;
        }
        if k.note.is_some() || k.light.is_some() {
            continue;
        }
        if let Some(center) = k.circle {
            all.extend(super::circle::circle_beams(center, ink, KEPT_LIFE));
            continue;
        }
        let pieces = Drape::new().push(ground, &k.points);
        all.extend(beams(&pieces, ink, KEPT_LIFE));
        if let Some(&[x, y, _]) = k.points.last().filter(|_| !k.open) {
            all.extend(heads(&ends(&pieces, [x, y]), ink, KEPT_LIFE));
        }
    }
    all
}

impl Room {
    /// Hands the relay the marker as it is now, once TF2 clients are in to see it; until then it
    /// waits.
    pub(super) fn keep_marker(&self) {
        // Read before the lock: it may read the map's geometry.
        let ground = self.ground_for_relay();
        let mut guard = self.inner();
        let inner = &mut *guard;
        let strokes = inner.marker.current();
        let beams = ground.map(|ground| {
            let mut all = marker_beams(&ground, strokes, &inner.people);
            // A marker from before TF2 clients came in can be more than they are shown.
            all.truncate(MAX_MARKER_BEAMS);
            all
        });
        let (notes, light) = (super::note::tf2_notes(strokes), super::light::tf2_light(strokes));
        inner.hand_marker(beams, notes, light);
    }

    /// Hands the relay the marker if it has changed since it last could.
    pub(super) fn keep_marker_if_changed(&self) {
        let dirty = self.inner().marker.dirty;
        if dirty {
            self.keep_marker();
        }
    }

    /// The map's floors, when TF2 clients are in the relay to show strokes to.
    pub(super) fn ground_for_relay(&self) -> Option<Arc<Ground>> {
        if self.relay_clients() == 0 {
            return None;
        }
        self.ground()
    }

    /// Where the maps' geometry is kept, for the floors the room draws on.
    pub(crate) fn set_maps(&self, cache: std::path::PathBuf) {
        let _ = self.maps.set(cache);
    }

    /// The floors of the map the room plays, once built.
    pub(super) fn ground(&self) -> Option<Arc<Ground>> {
        let maps = self.maps.get()?;
        let map = lock(&self.hub).map.clone()?;
        drape::ground(maps, &map)
    }

    /// The ink of person `by` now: the one they picked, or the one the pages give their number.
    pub(super) fn ink_now(&self, by: u32) -> [u8; 3] {
        ink_of(&self.inner().people, by)
    }
}

impl Inner {
    /// Hands the relay the marker's `beams`, or (None, or no relay yet) leaves it to hand over
    /// once it can.
    pub(super) fn hand_marker(&mut self, beams: Option<Vec<Beam>>, notes: Vec<Note>, light: Option<Light>) {
        self.marker.dirty = true;
        if let Some(beams) = beams
            && let Some(r) = &self.relay.current
        {
            r.keep(beams);
            r.keep_notes(notes);
            r.keep_light(light);
            self.marker.dirty = false;
        }
    }
}

/// The ink of person `by` among `people`: the one they picked, or the one the pages give their
/// number.
fn ink_of(people: &People, by: u32) -> [u8; 3] {
    people.ink_of(by).and_then(rgb).unwrap_or(INKS[(by.max(1) as usize - 1) % INKS.len()])
}

/// A beam of `ink` from `from` to `to`, shown for `life` seconds, its texture running at `speed`.
pub(super) fn beam(from: [f64; 3], to: [f64; 3], ink: [u8; 3], life: f32, speed: u8) -> Beam {
    Beam { from: from.map(|v| v as f32), to: to.map(|v| v as f32), rgb: ink, life, width: WIDTH, speed }
}

/// The pieces of `pieces` ending where the stroke does, at (x, y): one per floor it ends on.
fn ends(pieces: &[Piece], [x, y]: [f64; 2]) -> Vec<Piece> {
    pieces.iter().filter(|p| (p.to[0] - x).hypot(p.to[1] - y) < 1.0).copied().collect()
}

/// An arrowhead on the end of each of `ends`, as a fence: wings on the floor and above, and posts
/// at their tips.
pub(super) fn heads(ends: &[Piece], ink: [u8; 3], life: f32) -> Vec<Beam> {
    let mut out = Vec::new();
    for p in ends {
        let (dx, dy) = (p.to[0] - p.from[0], p.to[1] - p.from[1]);
        let len = dx.hypot(dy);
        if len < 1.0 {
            continue;
        }
        let (back_x, back_y) = (-dx / len, -dy / len);
        for side in [-1.0, 1.0] {
            let (s, c) = (side * HEAD_ANGLE).to_radians().sin_cos();
            let tip = [p.to[0] + (back_x * c - back_y * s) * HEAD, p.to[1] + (back_x * s + back_y * c) * HEAD, p.to[2]];
            out.push(beam(tip, p.to, ink, life, 0));
            out.push(beam(up(tip), up(p.to), ink, life, 0));
            out.push(beam(tip, up(tip), ink, life, 0));
        }
    }
    out
}

/// `pieces` as a fence of beams of `ink` (see [`FENCE`]), shown for `life` seconds: its lines'
/// texture running toward the stroke's end, its posts still.
fn beams(pieces: &[Piece], ink: [u8; 3], life: f32) -> Vec<Beam> {
    let beam = |from: [f64; 3], to: [f64; 3], speed: u8| beam(from, to, ink, life, speed);
    let mut out = Vec::new();
    for p in pieces {
        out.push(beam(p.from, p.to, SCROLL));
        out.push(beam(up(p.from), up(p.to), SCROLL));
    }
    out.extend(posts(pieces).into_iter().map(|p| beam(p, up(p), 0)));
    out
}

/// `p` at the fence's top.
fn up(p: [f64; 3]) -> [f64; 3] {
    [p[0], p[1], p[2] + FENCE]
}

/// Whether two points are the same (a piece starting where another ends).
fn same(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6)
}

/// Where the fence's posts stand: at each line's ends and every [`POST_EVERY`] along it (a line
/// being pieces each starting where the one before ends).
fn posts(pieces: &[Piece]) -> Vec<[f64; 3]> {
    let mut out: Vec<[f64; 3]> = Vec::new();
    let mut since = 0.0;
    for (i, p) in pieces.iter().enumerate() {
        if i == 0 || !same(pieces[i - 1].to, p.from) {
            out.push(p.from);
            since = 0.0;
        }
        let length = drape::dist(p.from, p.to);
        let mut at = POST_EVERY - since;
        while at < length {
            out.push([0, 1, 2].map(|k| p.from[k] + (p.to[k] - p.from[k]) * at / length));
            at += POST_EVERY;
        }
        since = (since + length) % POST_EVERY;
        if pieces.get(i + 1).is_none_or(|n| !same(n.from, p.to)) {
            out.push(p.to);
        }
    }
    out
}

/// `ink` as `#rrggbb`.
pub(super) fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// `#rrggbb` as its bytes.
pub(super) fn rgb(ink: &str) -> Option<[u8; 3]> {
    let hex = ink.strip_prefix('#').filter(|h| h.len() == 6)?;
    let at = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([at(0)?, at(2)?, at(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::float_cmp)] // whole numbers, exact
    fn a_line_is_a_fence_with_posts_at_its_ends_and_along() {
        let piece = |from, to| Piece { from, to, ms: 0.0 };
        let got = beams(&[piece([0.0, 0.0, 8.0], [100.0, 0.0, 8.0]), piece([100.0, 0.0, 8.0], [100.0, 50.0, 8.0])], [1, 2, 3], 4.0);
        let (rails, posts): (Vec<&Beam>, Vec<&Beam>) = got.iter().partition(|b| b.from[2] == b.to[2]);
        assert_eq!(rails.len(), 4, "the line and the one above it, per piece");
        assert!(rails.iter().any(|b| b.from == [0.0, 0.0, 48.0] && b.to == [100.0, 0.0, 48.0]));
        let feet: Vec<[f32; 3]> = posts.iter().map(|b| b.from).collect();
        assert_eq!(
            feet,
            [[0.0, 0.0, 8.0], [64.0, 0.0, 8.0], [100.0, 28.0, 8.0], [100.0, 50.0, 8.0]],
            "every 64 along the line, and its ends"
        );
        assert!(posts.iter().all(|b| b.to[2] - b.from[2] == 40.0));
    }

    #[test]
    #[allow(clippy::float_cmp)] // whole numbers and tenths rounded, exact
    fn a_stroke_ends_in_an_arrowhead_pointing_its_way() {
        let piece = |from, to| Piece { from, to, ms: 0.0 };
        let pieces = [piece([0.0, 0.0, 8.0], [100.0, 0.0, 8.0]), piece([0.0, 0.0, 200.0], [100.0, 0.0, 200.0])];
        let ends = ends(&pieces, [100.0, 0.0]);
        assert_eq!(ends.len(), 2, "on both floors it ends on");
        let head = heads(&ends[..1], [1, 2, 3], 4.0);
        assert_eq!(head.len(), 6, "two wings, each on the floor, above and a post");
        let tips: Vec<[f32; 3]> =
            head.iter().filter(|b| b.to == [100.0, 0.0, 8.0]).map(|b| b.from.map(|v| (v * 10.0).round() / 10.0)).collect();
        assert_eq!(tips, [[16.9, 48.0, 8.0], [16.9, -48.0, 8.0]], "back along the line, 30° off it");
        assert!(beams(&pieces[..1], [1, 2, 3], 4.0).iter().filter(|b| b.speed > 0).all(|b| b.to[0] > b.from[0]), "running its way");
    }

    #[test]
    fn inks_are_their_bytes() {
        assert_eq!(rgb("#ff8000"), Some([255, 128, 0]));
        assert_eq!(rgb("#ff80"), None);
        assert_eq!(rgb("ff8000"), None);
        assert_eq!(hex([255, 128, 0]), "#ff8000");
    }
}

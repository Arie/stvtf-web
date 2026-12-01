//! Drawing on a room's map: the marker's strokes, kept until cleared.

use std::sync::Arc;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::Room;
use super::beams::marker_in_tf2;
use super::note::MAX_NOTES;
use super::state::on_map;
use crate::matches::hub::send_keeping;

/// Most points in one drawing request.
pub(super) const MAX_POINTS: usize = 256;

/// A piece of a marker stroke: points in map coordinates, each with when it was drawn, in
/// milliseconds into the stroke, so pages draw it as it was drawn.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draw {
    pub(crate) stroke: u32,
    pub(crate) points: Vec<[f64; 3]>,
    /// The stroke's last piece: the pen was lifted (its points may be none).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) end: bool,
}

/// A marker stroke, as drawn so far.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Kept {
    pub(super) stroke: u32,
    pub(super) by: u32,
    pub(super) points: Vec<[f64; 3]>,
    /// The ink it was drawn in (`#rrggbb`); none in rooms saved before inks were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ink: Option<String>,
    /// Still being drawn: its end not come yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) open: bool,
    /// A jump arc's points, launch to landing (its `points` are then the two clicks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) arc: Option<Vec<[f64; 3]>>,
    /// A circle's centre, on the floor (its `points` are then the click).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) circle: Option<[f64; 3]>,
    /// A note's text and player (its `points` are then its spot, on the floor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) note: Option<super::note::Label>,
    /// The spotlight's spot, on the floor (its `points` are then the click).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) light: Option<[f64; 3]>,
}

/// Most marker points on a room's map.
pub(crate) const MAX_KEPT_POINTS: usize = 8000;

/// The longest a stroke's points can say it took, in milliseconds.
pub(super) const MAX_STROKE_MS: f64 = 600_000.0;

/// The marker line for pages that join, sent even when empty: a page that comes back after a
/// clear it missed then drops its strokes.
pub(super) fn kept_line(marker: &[Kept]) -> Arc<str> {
    serde_json::json!({ "type": "marker", "strokes": marker, "max": MAX_KEPT_POINTS }).to_string().into()
}

impl Room {
    /// Adds a piece of a stroke by `guest` to the marker, and passes it on to every page.
    pub(crate) fn draw(&self, d: &Draw, guest: &str) -> Result<()> {
        if (d.points.is_empty() && !d.end) || d.points.len() > MAX_POINTS {
            bail!("cannot draw: 1 to {MAX_POINTS} points, or none at a stroke's end");
        }
        if !d.points.iter().all(|&[x, y, t]| on_map(x) && on_map(y) && (0.0..=MAX_STROKE_MS).contains(&t)) {
            bail!("cannot draw points off the map or out of the stroke's time");
        }
        let by = self.id_of(guest);
        let mut line = serde_json::to_value(d)?;
        line["type"] = "draw".into();
        line["by"] = by.into();
        let line: Arc<str> = line.to_string().into();
        let ink = Some(super::beams::hex(self.ink_now(by)));
        self.change_marker(|marker| {
            if let Some(k) = marker.iter_mut().find(|k| k.stroke == d.stroke && k.by == by) {
                k.points.extend(&d.points);
                k.open = !d.end;
            } else if !d.points.is_empty() {
                marker.push(Kept {
                    stroke: d.stroke,
                    by,
                    points: d.points.clone(),
                    ink,
                    open: !d.end,
                    arc: None,
                    circle: None,
                    note: None,
                    light: None,
                });
            }
            line
        })
    }

    /// Changes the marker with `change`, which gives the line to tell the pages: refused, the
    /// marker as it was, when it then holds more points or notes than it may, or more than TF2
    /// shows.
    pub(super) fn change_marker(&self, change: impl FnOnce(&mut Vec<Kept>) -> Arc<str>) -> Result<()> {
        // Read before the lock: it may read the map's geometry.
        let ground = self.ground_for_relay();
        let mut guard = self.inner();
        let inner = &mut *guard;
        // The map the pages were told of, read under the lock: a move changes it there.
        let marker = inner.marker.strokes.entry(inner.marker.load).or_default();
        let before = marker.clone();
        let line = change(marker);
        if marker.iter().map(|k| k.points.len()).sum::<usize>() > MAX_KEPT_POINTS {
            *marker = before;
            bail!("The map is full of marker ({MAX_KEPT_POINTS} points): clear it first.");
        }
        if marker.iter().filter(|k| k.note.is_some()).count() > MAX_NOTES {
            *marker = before;
            bail!("At most {MAX_NOTES} notes: clear them first.");
        }
        let beams = marker_in_tf2(ground.as_deref(), marker, &inner.people).inspect_err(|_| *marker = before)?;
        send_keeping(&self.hub, &line, "marker", kept_line(marker));
        let (notes, light) = (super::note::tf2_notes(marker), super::light::tf2_light(marker));
        inner.hand_marker(beams, notes, light);
        drop(guard);
        self.stop_following_live();
        Ok(())
    }

    /// Admin `guest` wipes the marker.
    pub(crate) fn clear(&self, guest: &str) {
        let by = self.id_of(guest);
        let line = serde_json::json!({ "type": "clear", "by": by }).to_string().into();
        let mut inner = self.inner();
        let load = inner.marker.load;
        inner.marker.strokes.remove(&load);
        send_keeping(&self.hub, &line, "marker", kept_line(&[]));
        drop(inner);
        self.keep_marker();
        self.stop_following_live();
    }
}

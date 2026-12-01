//! A room's marker is kept per map: what was drawn on a map shows on it, and again when the room
//! comes back to it.

use std::collections::BTreeMap;

use super::Room;
use super::drawing::{Kept, kept_line};
use super::state::MarkerState;
use crate::matches::hub::announce;

/// The marker's strokes, by the number of the map (part) they were drawn on.
pub(crate) type Markers = BTreeMap<usize, Vec<Kept>>;

/// The markers in a marker file's `bytes`: strokes by part, or (saved before parts) a plain
/// list, which belongs to part `latest`. A file that cannot be read gives no strokes.
pub(crate) fn read_marker(bytes: &[u8], latest: usize) -> Markers {
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
        let list: Vec<Kept> = serde_json::from_slice(bytes).unwrap_or_default();
        return Markers::from([(latest, list)]);
    }
    serde_json::from_slice(bytes).unwrap_or_default()
}

impl MarkerState {
    /// The strokes of the map pages and the relay were last told.
    pub(super) fn current(&self) -> &[Kept] {
        self.strokes.get(&self.load).map_or(&[], Vec::as_slice)
    }
}

impl Room {
    /// The strokes of the map pages and the relay were last told.
    pub(super) fn current_marker(&self) -> Vec<Kept> {
        self.inner().marker.current().to_vec()
    }

    /// The room is on map `n`: its pages are told that map's marker, its relay is handed it.
    pub(super) fn show_marker(&self, n: usize) {
        let mut inner = self.inner();
        if std::mem::replace(&mut inner.marker.load, n) == n {
            return;
        }
        announce(&self.hub, "marker", &kept_line(inner.marker.current()));
        drop(inner);
        self.keep_marker();
    }

    /// Drops the markers of the maps the recording's trim dropped (the oldest go first).
    pub(super) fn trim_markers(&self) {
        let Some(first) = self.recording.parts().first().map(|p| p.load) else { return };
        let all = &mut self.inner().marker.strokes;
        if all.keys().next().is_some_and(|n| *n < first) {
            all.retain(|n, _| *n >= first);
        }
    }
}

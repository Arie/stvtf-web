//! What is done every so often: saving, sweeping and stopping what nobody watches.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::app::{App, Matches, ROOM_LINGER};
use super::matches::sessions::Sessions;

/// How often the sessions and rooms are reaped: one housekeeping round.
pub(super) const HOUSEKEEPING: Duration = Duration::from_millis(250);

/// Rounds between saves of the matches: five seconds.
pub(super) const PERSIST_ROUNDS: u64 = 20;

/// Rounds between saves of the rooms: a second.
pub(super) const ROOM_PERSIST_ROUNDS: u64 = 4;

/// Rounds between saves of the voice held.
pub(super) const VOICE_ROUNDS: u64 = (super::voice::hold::SAVED_EVERY.as_millis() / HOUSEKEEPING.as_millis()) as u64;

/// Rounds between sweeps of old files: five minutes.
pub(super) const SWEEP_ROUNDS: u64 = 1200;

/// The ids of the matches whose recordings and demos are in use: the sweep leaves them.
pub(super) fn live_ids(matches: &Matches) -> std::collections::HashSet<String> {
    let Matches::Many(sessions) = matches else { return std::collections::HashSet::new() };
    sessions.recorded()
}

/// See [`catch_up`](super::matches::live_demos::catch_up): on its own thread.
fn catch_up_comms(sessions: &Sessions) {
    if let Some(store) = &sessions.store {
        let dir = store.dir.clone();
        std::thread::spawn(move || super::matches::live_demos::catch_up(&dir));
    }
}

/// What a process told to stop does before it exits.
pub(super) fn stop_cleanly(app: &App, sessions: &Sessions) {
    // Done first, so that what is saved is the state at the stop; the rooms play on meanwhile.
    sessions.finish_giving();
    // The feed up to now, and the voice held, for the process that takes over.
    sessions.persist();
    sessions.save_voice(true);
    app.rooms.persist();
    // The recordings were waited for above: not once more.
    sessions.disconnect_all();
}

/// Stops idle matches and saves the running ones, and on Ctrl-C disconnects them all cleanly
/// before exiting.
pub(super) fn keep_house(app: Arc<App>, stop: &'static AtomicBool) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Matches::Many(sessions) = &app.matches else { return };
        catch_up_comms(sessions);
        for round in 0u64.. {
            if stop.load(Ordering::Relaxed) {
                stop_cleanly(&app, sessions);
                return;
            }
            sessions.reap(app.linger);
            app.rooms.reap(ROOM_LINGER);
            // What a deploy's next container picks up, feed included.
            if round % PERSIST_ROUNDS == 0 {
                sessions.persist();
            }
            // Saves where each room is, every second. Also picks up the relayed rooms the
            // previous process let go of, and the voice it held.
            if round % ROOM_PERSIST_ROUNDS == 0 {
                app.rooms.persist();
                app.rooms.pick_up_relayed(sessions);
                sessions.adopt_voice();
            }
            if round % VOICE_ROUNDS == 0 {
                sessions.save_voice(false);
            }
            // Old files of rooms, demos and live matches.
            if round % SWEEP_ROUNDS == 0 {
                app.rooms.sweep(&live_ids(&app.matches));
                app.throttle.forget_idle();
            }
            std::thread::sleep(HOUSEKEEPING);
        }
    })
}

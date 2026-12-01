//! Live top-down web viewer for a TF2 match, fed by stvtf.
//!
//! Given a server, one `SourceTV` connection fanned out to every browser over Server-Sent
//! Events; without one, a page to start watching any server, each match at its own link.
//! Map geometry comes from the map's BSP on fastdl.

mod app;
mod asking;
mod cameras;
mod cli;
mod files;
mod housekeeping;
mod leagues;
mod log;
mod maps;
mod matches;
mod relays;
mod replicated;
mod report;
mod rooms;
mod start;
mod sync;
mod voice;
mod web;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use stvtf::watch;

use self::app::{App, Matches};
use self::housekeeping::{keep_house, live_ids};
use self::start::{keep_log, matches, prompt, relay_process, serve_until_stopped, warm, who_is_who};
use crate::cli::Options;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

fn main() -> Result<()> {
    static STOP: AtomicBool = AtomicBool::new(false);
    let options = Options::parse_from(std::env::args().skip(1)).unwrap_or_else(|e| e.exit());
    let _told = report::start(if options.relay_daemon.is_some() { "relay" } else { "web" }, options.region.as_deref());
    watch::stop_on_ctrl_c(&STOP)?;
    keep_log(&options);
    if let Some(served) = relay_process(&options, &STOP) {
        return served;
    }
    let keys = options.token_key.as_deref().map(|k| web::token::Keys::from_hex(k).map(Arc::new)).transpose()?;
    let admin_key = start::admin_key(&options, keys.is_some())?;
    let console_prompt = keys.is_none() && std::io::IsTerminal::is_terminal(&std::io::stdin());
    let matches = matches(&options, keys.as_ref(), &STOP)?;
    let store = if let Matches::Many(sessions) = &matches { sessions.store.clone() } else { None };
    let relays = start::relays(&options, store.is_some())?;
    let voice_key = options.voice_key.clone();
    let voice_who = who_is_who(&options, keys.as_ref(), voice_key.as_deref());
    let app = Arc::new(App {
        matches,
        linger: options.linger,
        cache: options.cache.clone(),
        offline: options.offline,
        backpack: options.backpack.clone(),
        maps: Mutex::default(),
        overviews: Mutex::new(()),
        base: options.base_path.clone(),
        leagues: start::leagues(&options, keys.as_ref()),
        cameras: start::cameras(&options, voice_key.as_deref()),
        // No site's key: one made up now seals the cookie of whoever has the organiser's.
        keys: if admin_key.is_some() { Some(Arc::new(web::token::Keys::random())) } else { keys },
        admin_key,
        home: options.home.clone(),
        proxied: options.behind_proxy,
        streams: Arc::default(),
        throttle: web::throttle::Throttle::new(options.people_per_address),
        ending: tokio_util::sync::CancellationToken::new(),
        rooms: rooms::registry::Rooms::new(store, relays).with_maps(options.cache.clone()).with_comms_budget(options.comms_budget),
        voice: voice::VoiceSetup {
            key: voice_key.clone(),
            links: voice::links::Links::new(options.sessions.as_deref(), options.discord.clone()),
            bot: options.voice_bot.clone(),
            mumble_changes: voice::mumble::Changes::default(),
            mumble_anywhere: options.mumble_anywhere,
            who: voice_who,
        },
    });
    app.voice.who.keep_up();
    app.cameras.keep_up();
    app.rooms.sweep(&live_ids(&app.matches));
    let mut keeper = None;
    if let Matches::Many(_) = app.matches {
        keeper = Some(keep_house(app.clone(), &STOP));
        if !options.no_warm && !options.offline {
            let warming = app.clone();
            std::thread::spawn(move || warm(&warming));
        }
        if console_prompt {
            let (console, url) = (app.clone(), format!("http://{}{}", options.listen, app.base));
            std::thread::spawn(move || prompt(&console, &url));
        }
    }
    serve_until_stopped(&options.listen, app, keeper, &STOP)
}

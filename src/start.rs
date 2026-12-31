//! Starting up: the matches, maps, logs and relays the command line asks for, then serving.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};

use super::app::{App, Matches, is_name};
use super::sync::lock;
use crate::cli::{DEFAULT_TV_PASSWORD, Options};
use crate::maps::cache::{MapFrom, demostf_maps, map_geometry_gzip, overview, warm_maps};
use crate::matches::hub::{SharedHub, watch_into};
use crate::matches::replay::replay;
use crate::matches::sessions::Sessions;
use crate::relays::pool::{Pool, Relays};
use crate::voice::keys::VoiceKeys;

/// Fetches demos.tf's overviews and builds the most played maps, so their first viewer does not
/// wait.
pub(super) fn warm(app: &App) {
    let known = {
        let _one_at_a_time = lock(&app.overviews);
        demostf_maps(&app.cache, false)
    };
    for map in known {
        let _one_at_a_time = lock(&app.overviews);
        if let Err(e) = overview(&app.cache, &format!("{map}.webp"), false) {
            tracing::info!("overview of {map}: {e}");
        }
    }
    for name in warm_maps() {
        let map_lock = app.map_lock(name);
        let _one_at_a_time = lock(&map_lock);
        // Gzipped too: browsers take that, and the JSON is made on the way.
        if let Err(e) = map_geometry_gzip(&app.cache, name, MapFrom::Fastdl) {
            tracing::info!("{name}: {e}");
        }
    }
}

/// Any number of matches: the hub's options, the matches a previous process left, the demos.
pub(super) fn many(options: &Options, keys: Option<&Arc<super::web::token::Keys>>) -> Result<Sessions> {
    let mut sessions = Sessions::new(options.public, options.max_matches, options.hz);
    if let Some(dir) = &options.sessions {
        sessions.store = Some(super::matches::sessions::Store { dir: dir.clone(), keys: keys.cloned() });
        // Before matches are picked up, so they record as the new ones do.
        sessions.demos = options.relays.is_some() || options.relay_socket.is_some();
        sessions.saved_kept = sessions.saved_kept.max(options.linger);
        let restored = sessions.restore();
        if restored > 0 {
            tracing::info!("picked up {restored} running matches");
        }
    }
    if let Some(file) = &options.demo {
        pin_demo(&sessions, "demo", file.clone());
    }
    if let Some(dir) = &options.demos {
        for (id, file) in demo_files(dir)? {
            pin_demo(&sessions, &id, file);
        }
    }
    Ok(sessions)
}

/// A fixed match at `/w/<id>/` playing a saved `stvtf` output on a loop while someone watches.
pub(super) fn pin_demo(sessions: &Sessions, id: &str, file: PathBuf) {
    let name = id.to_string();
    sessions.pin(id, move |s| {
        s.set_file(file.clone());
        if let Err(e) = replay(&s.hub, &file, &|| s.watched()) {
            eprintln!("{name}: {e:#}");
        }
    });
}

/// The recordings in a folder of demos (`NAME.jsonl` or `NAME.jsonl.gz`, NAME of letters, digits,
/// `_` and `-`), by NAME, sorted.
pub(super) fn demo_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot read --demos {}", dir.display()))? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(id) = name.strip_suffix(".jsonl.gz").or_else(|| name.strip_suffix(".jsonl")) else { continue };
        if is_name(id, b"_-") {
            found.push((id.to_string(), path));
        }
    }
    found.sort();
    Ok(found)
}

/// A connect string pasted in the terminal works like one pasted on the page.
pub(super) fn prompt(app: &App, url: &str) {
    let Matches::Many(sessions) = &app.matches else { return };
    let stdin = std::io::stdin();
    loop {
        eprint!("Paste a SourceTV connect string (connect HOST:PORT; password \"...\"), or open {url}/ : ");
        let mut line = String::new();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line.trim().is_empty() {
            continue;
        }
        match sessions.open(&line, None, None) {
            Ok(m) => eprintln!("watching: {url}/w/{}/  (overlay: {url}/w/{}/overlay)", m.id, m.id),
            Err(e) => eprintln!("{e:#}"),
        }
    }
}

/// What the options ask to watch: a saved match, one server, or any number of them.
pub(super) fn matches(options: &Options, keys: Option<&Arc<super::web::token::Keys>>, stop: &'static AtomicBool) -> Result<Matches> {
    let hub = SharedHub::default();
    let fed = hub.clone();
    if let Some(file) = options.replay.clone() {
        std::thread::spawn(move || {
            if let Err(e) = replay(&fed, &file, &|| true) {
                eprintln!("replay: {e}");
            }
        });
    } else if let Some((target, password)) = options.connect.clone() {
        let password = options.password.clone().or(password).unwrap_or_else(|| DEFAULT_TV_PASSWORD.to_string());
        let hz = options.hz;
        std::thread::spawn(move || {
            if let Err(e) = watch_into(&fed, &target, &password, hz, None, stop) {
                tracing::info!("{e}");
            }
            if stop.load(Ordering::Relaxed) {
                std::process::exit(0);
            }
        });
    } else {
        return Ok(Matches::Many(many(options, keys)?));
    }
    Ok(Matches::One(hub))
}

/// The keys of the voice bot and of the other regions, as the options give them.
pub(super) fn voice_keys(options: &Options) -> VoiceKeys {
    VoiceKeys { bot: options.bot_key.clone(), peer: options.peer_key.clone(), shared: options.voice_key.clone() }
}

/// Who is who in a team's voice channel. The list is kept in the store, and kept the same as the
/// one on the stv.tf that holds it for all regions (`--voice-home`, unset on that one itself),
/// asked with the regions' key. Where voice is taken in and the sites share a key, the sites are
/// asked who a Discord user is
/// (`--link-sites`, each as `--home`; else `--home` itself).
pub(super) fn who_is_who(
    options: &Options,
    keys: Option<&Arc<super::web::token::Keys>>,
    voice_keys: &VoiceKeys,
) -> super::voice::who::WhoIsWho {
    let sites: Vec<_> = match (keys, voice_keys.on()) {
        (Some(keys), true) => options.link_sites.iter().map(|s| super::web::voice::who_sync::site(s, keys.clone())).collect(),
        _ => Vec::new(),
    };
    super::voice::who::WhoIsWho::new(options.sessions.as_deref(), options.voice_home.as_deref().zip(voice_keys.to_home()), sites)
}

/// The cameras casters placed on maps: kept in the store, and kept the same as those on the
/// stv.tf that holds who is who (`--voice-home`).
pub(super) fn cameras(options: &Options, voice_keys: &VoiceKeys) -> super::cameras::Cameras {
    super::cameras::Cameras::new(options.sessions.as_deref(), options.voice_home.as_deref().zip(voice_keys.to_home()))
}

/// The sites asked for their league's names of players: the same sites that are asked who a
/// Discord user is.
pub(super) fn leagues(options: &Options, keys: Option<&Arc<super::web::token::Keys>>) -> super::leagues::Leagues {
    let Some(keys) = keys else { return super::leagues::Leagues::default() };
    super::leagues::Leagues::new(options.link_sites.iter().map(|s| super::leagues::site(s, keys.clone())).collect())
}

/// The organiser's key (`--admin-key`): only where no site signs people in (`site_keyed`). On
/// the internet (`--public`) there is one key or the other: with neither, anyone who opens the
/// page starts matches, uploads and lists the recordings.
pub(super) fn admin_key(options: &Options, site_keyed: bool) -> Result<Option<String>> {
    if site_keyed && options.admin_key.is_some() {
        anyhow::bail!("cannot use STVTF_ADMIN_KEY with STVTF_TOKEN_KEY: the site signs people in");
    }
    if options.public && !site_keyed && options.admin_key.is_none() {
        anyhow::bail!("cannot start --public without a key: set STVTF_TOKEN_KEY (shared with the site) or STVTF_ADMIN_KEY");
    }
    Ok(options.admin_key.clone())
}

/// The rooms' relays the options ask for: here, or in the relay process. They play what a store
/// keeps (`stored`).
pub(super) fn relays(options: &Options, stored: bool) -> Result<Option<Arc<Pool>>> {
    Ok(match (&options.relays, &options.relay_socket) {
        (Some(_), _) | (_, Some(_)) if !stored => anyhow::bail!("cannot relay rooms without --sessions"),
        (Some((host, ports)), _) => Some(Arc::new(Pool::Local(Relays::new(host, ports.clone())))),
        (None, Some(socket)) => Some(Arc::new(Pool::Remote(super::relays::daemon::Remote::new(socket)))),
        (None, None) => None,
    })
}

/// Logs to stderr and, with `--logs`, to files per process; and to the collector, if there is one.
pub(super) fn keep_log(options: &Options) -> super::log::Collected {
    super::log::start(options.logs.as_deref(), if options.relay_daemon.is_some() { "relay" } else { "web" }, options.region.as_deref())
}

/// Runs the relay process if `options` ask for it (`--relay-daemon`): it serves only the relays,
/// until told to `stop`. With `--relay-clients`, asks the running relay process for its TF2
/// clients instead. None when `options` ask for neither.
pub(super) fn relay_process(options: &Options, stop: &'static AtomicBool) -> Option<Result<()>> {
    if let Some(socket) = &options.relay_clients {
        return Some(super::relays::daemon::clients(socket).and_then(|answer| {
            println!("{}", serde_json::to_string(&answer)?);
            Ok(())
        }));
    }
    let (Some(socket), Some((host, ports))) = (&options.relay_daemon, &options.relays) else { return None };
    tracing::info!("relays on {host}, ports {}-{}", ports.start(), ports.end());
    Some(super::relays::daemon::serve(socket, &Relays::new(host, ports.clone()), super::relays::daemon::LEASE, stop))
}

/// Serves until stopped, then lets `keeper` save for the next process.
pub(super) fn serve_until_stopped(
    listen: &str,
    app: Arc<App>,
    keeper: Option<std::thread::JoinHandle<()>>,
    stop: &'static AtomicBool,
) -> Result<()> {
    super::web::server::run(listen, app, stop)?;
    if let Some(keeper) = keeper {
        let _ = keeper.join();
    }
    Ok(())
}

//! A Mumble channel wanted for a match (there may be a few: each team's): where the voice bot is to
//! sit, asked for on the match's page by whoever has a say (see `web::voice::mumble`). The bot asks
//! what is wanted and says how it goes. Kept with the match, so a restart does not send the bot
//! away.

use std::num::NonZeroU32;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use governor::clock::{Clock, DefaultClock};
use governor::{Quota, RateLimiter};
use serde::{Deserialize, Serialize};

use crate::sync::lock;
use crate::voice::ChannelState;

/// Mumble's default port.
pub(crate) const DEFAULT_PORT: u16 = 64738;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct MumbleJob {
    pub(crate) host: String,
    pub(crate) port: u16,
    /// The server's password, if it has one: for the bot only.
    pub(crate) password: String,
    /// The channel's name.
    pub(crate) channel: String,
    /// How far the match's stream is behind the game, in seconds.
    pub(crate) delay: f64,
    /// How it goes, as the bot last said.
    #[serde(default)]
    pub(crate) status: String,
    /// Where the bot is in it; none in a job saved before states were kept: its status then says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) state: Option<ChannelState>,
    /// Counts each time the bot is asked to join: a new number, and it joins anew.
    #[serde(default)]
    pub(crate) asked: u64,
    /// Which of the match's jobs it is: its number, from 1, kept while it is moved.
    #[serde(default)]
    pub(crate) id: u32,
    /// What the bot calls its channel when it says who is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) roster: Option<String>,
    /// When the bot last said how it goes; none for a saved job until the bot says so again.
    #[serde(skip)]
    pub(crate) said: Option<Said>,
}

/// When the bot said something of a job: not part of what the job is, so it never makes two jobs
/// differ.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Said(pub(crate) Instant);

impl PartialEq for Said {
    fn eq(&self, _: &Said) -> bool {
        true
    }
}

/// How long the bot's word that it is in a channel stands: it says so every 10 s while it is.
pub(crate) const SAID_FOR: Duration = Duration::from_secs(45);

/// The most channels wanted for one match.
pub(crate) const MAX_JOBS: usize = 4;

/// How often the bot is asked into a channel for one match: 8 at once (each team's channel, and
/// a typing mistake in each), then 4 a minute. Each asking makes the bot connect to a server
/// someone named.
pub(crate) struct Asks(governor::DefaultDirectRateLimiter);

impl Default for Asks {
    fn default() -> Self {
        const PER_MINUTE: NonZeroU32 = NonZeroU32::new(4).unwrap();
        const AT_ONCE: NonZeroU32 = NonZeroU32::new(8).unwrap();
        Asks(RateLimiter::direct(Quota::per_minute(PER_MINUTE).allow_burst(AT_ONCE)))
    }
}

impl Asks {
    /// Whether the bot may be asked once more, else how long until it may.
    pub(crate) fn take(&self) -> Result<(), Duration> {
        self.0.check().map_err(|not| not.wait_time_from(DefaultClock::default().now()))
    }
}

/// A match's channels as they were saved: a list, or as it was before, one or none.
pub(crate) fn saved<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<MumbleJob>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Many(Vec<MumbleJob>),
        One(Option<MumbleJob>),
    }
    let mut jobs = match Saved::deserialize(d)? {
        Saved::Many(jobs) => jobs,
        Saved::One(job) => job.into_iter().collect(),
    };
    for (n, job) in jobs.iter_mut().enumerate() {
        if job.id == 0 {
            job.id = n as u32 + 1;
        }
    }
    Ok(jobs)
}

impl MumbleJob {
    /// Where the bot is in the channel, as it last said. In it only while it keeps saying so:
    /// after [`SAID_FOR`] without (the bot is down), it is on its way in again.
    pub(crate) fn state(&self) -> ChannelState {
        let state = self.state.unwrap_or_else(|| ChannelState::of_status(&self.status));
        let silent = self.said.is_none_or(|Said(at)| at.elapsed() > SAID_FOR);
        if state == ChannelState::In && silent { ChannelState::Connecting } else { state }
    }

    /// Whether the bot sits in the channel, as it last said.
    pub(crate) fn is_in(&self) -> bool {
        self.state() == ChannelState::In
    }
}

/// How long the bot is kept waiting for a change before it is answered anyway.
const WAIT: Duration = Duration::from_secs(25);

/// How often what is wanted changed, and the signal that it did: the bot waits on it, so it hears
/// of a channel asked for at once.
#[derive(Default)]
pub(crate) struct Changes(Mutex<u64>, Condvar);

impl Changes {
    pub(crate) fn changed(&self) {
        *lock(&self.0) += 1;
        self.1.notify_all();
    }

    /// How often it changed, once that is not `since` (or the wait is over).
    pub(crate) fn wait(&self, since: Option<u64>) -> u64 {
        let waited = self.1.wait_timeout_while(lock(&self.0), WAIT, |v| Some(*v) == since);
        *waited.unwrap_or_else(std::sync::PoisonError::into_inner).0
    }
}

/// A server's name or address, out on the internet: nothing of a link, a path or a port, and
/// not this machine or a network of its own. Only by how it is written: what a name leads to is
/// for the voice bot to check before it connects (its `mumble/address.mjs`).
/// `anywhere`, on that network too: for a stv.tf and its bot run at a LAN.
pub(crate) fn is_host(host: &str, anywhere: bool) -> bool {
    if host.is_empty() || host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return false;
    }
    if anywhere {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        let own =
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast();
        return !(own || (a == 100 && (64..128).contains(&b)) || (a == 198 && (18..20).contains(&b)) || a == 0 || a >= 240);
    }
    let name = host.to_ascii_lowercase();
    name.contains('.') && !name.ends_with('.') && ![".local", ".internal", ".localhost", ".lan"].iter().any(|own| name.ends_with(own))
}

/// Puts `job` among those `wanted`: in the place of the one `at`, moved (those said to be in its
/// channel are `gone`; only a new delay for where it sits is no joining anew), or as one more.
/// Not when there are as many as a match may have.
pub(crate) fn place(wanted: &mut Vec<MumbleJob>, at: Option<usize>, mut job: MumbleJob, gone: &dyn Fn(&MumbleJob)) -> bool {
    let Some(at) = at else {
        if wanted.len() >= MAX_JOBS {
            return false;
        }
        wanted.push(job);
        return true;
    };
    let had = &wanted[at];
    let there = (&had.host, had.port, &had.password, &had.channel) == (&job.host, job.port, &job.password, &job.channel);
    if there && had.is_in() && had.delay.total_cmp(&job.delay).is_ne() {
        job = MumbleJob { delay: job.delay, ..had.clone() };
    } else {
        // Joined anew: who was there before is told again once it is in.
        gone(had);
        (job.id, job.asked) = (had.id, had.asked + 1);
    }
    wanted[at] = job;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_saved_without_a_state_loads_and_its_status_says_where_the_bot_is() {
        #[derive(Deserialize)]
        struct Saved {
            #[serde(deserialize_with = "saved")]
            mumble: Vec<MumbleJob>,
        }
        let old = r#"{"mumble":[{"host":"m.example","port":64738,"password":"","channel":"B","delay":90.0,"status":"Left: kicked"}]}"#;
        let jobs = serde_json::from_str::<Saved>(old).unwrap().mumble;
        assert_eq!((jobs[0].state, jobs[0].state()), (None, ChannelState::Left));
        assert!(!serde_json::to_string(&jobs[0]).unwrap().contains("state"), "written as it was read");
    }

    #[test]
    fn the_bot_is_in_a_channel_only_while_it_keeps_saying_so() {
        let job = |state, ago: u64| MumbleJob {
            host: "m.example".into(),
            port: DEFAULT_PORT,
            password: String::new(),
            channel: "B".into(),
            delay: 90.0,
            status: "B · 2".into(),
            state: Some(state),
            asked: 1,
            id: 1,
            roster: None,
            said: Instant::now().checked_sub(Duration::from_secs(ago)).map(Said),
        };
        assert_eq!(job(ChannelState::In, 5).state(), ChannelState::In);
        assert_eq!(job(ChannelState::In, 50).state(), ChannelState::Connecting, "the bot is down");
        assert_eq!(job(ChannelState::Failed, 50).state(), ChannelState::Failed, "it said why, and that stands");
        let saved = MumbleJob { said: None, ..job(ChannelState::In, 0) };
        assert_eq!(saved.state(), ChannelState::Connecting, "picked up by the next process: till the bot says");
    }
}

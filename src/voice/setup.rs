//! How voice is set up for a match: its channels, the bot going to them, and its comms.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::voice::feed::VoiceFeed;
use crate::voice::mumble::MumbleJob;

/// Where the voice bot is in a channel brought into a match.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ChannelState {
    /// Asked in, and not there yet.
    Connecting,
    In,
    /// It could not get in.
    Failed,
    /// It left, or was sent out.
    Left,
}

impl ChannelState {
    /// The state the bot says (`in`, `failed`, `left`); else, from a bot that says none or one
    /// not known here, what its status text says.
    pub(crate) fn said(state: Option<&str>, status: &str) -> ChannelState {
        match state {
            Some("in") => ChannelState::In,
            Some("failed") => ChannelState::Failed,
            Some("left") => ChannelState::Left,
            _ => ChannelState::of_status(status),
        }
    }

    /// What a status text says: as this site and the bot word them.
    pub(crate) fn of_status(status: &str) -> ChannelState {
        if status == "connecting" {
            ChannelState::Connecting
        } else if status.starts_with("Could not join") {
            ChannelState::Failed
        } else if status.starts_with("Left") {
            ChannelState::Left
        } else {
            ChannelState::In
        }
    }
}

/// How it goes in a Discord channel the voice bot is in for a match.
#[derive(Clone, Debug)]
pub(crate) struct DiscordGoing {
    pub(crate) status: String,
    pub(crate) state: ChannelState,
    /// When the bot last said.
    pub(crate) at: Instant,
}

/// The most posts of voice remembered by their ids.
const MAX_POSTED: usize = 512;

/// The ids of the latest posts of voice, and whether each was taken yet: the bot sends one again,
/// with the id it had, when its answer was long in coming.
#[derive(Default)]
pub(crate) struct Posted(Mutex<(HashMap<String, bool>, VecDeque<String>)>);

/// What a post's id says of it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    First,
    Taken,
    /// The post that first had the id is still being taken in.
    InHand,
}

impl Posted {
    /// What post `id` is; it is remembered from now on.
    pub(crate) fn see(&self, id: &str) -> Seen {
        let mut posted = crate::sync::lock(&self.0);
        if let Some(&taken) = posted.0.get(id) {
            return if taken { Seen::Taken } else { Seen::InHand };
        }
        posted.0.insert(id.to_string(), false);
        posted.1.push_back(id.to_string());
        if posted.1.len() > MAX_POSTED
            && let Some(oldest) = posted.1.pop_front()
        {
            posted.0.remove(&oldest);
        }
        Seen::First
    }

    /// Post `id` was taken: sent again, it is not taken twice.
    pub(crate) fn taken(&self, id: &str) {
        if let Some(taken) = crate::sync::lock(&self.0).0.get_mut(id) {
            *taken = true;
        }
    }

    /// Post `id` was not taken after all: sent again, it is.
    pub(crate) fn forget(&self, id: &str) {
        let mut posted = crate::sync::lock(&self.0);
        if posted.0.remove(id).is_some() {
            posted.1.retain(|p| p != id);
        }
    }
}

/// A match's team voice comms.
#[derive(Default)]
pub(crate) struct MatchComms {
    /// Voice from outside the match (a team's Discord, Mumble), and whether a thread tends it.
    pub(crate) feed: VoiceFeed,
    pub(crate) tended: AtomicBool,
    /// The posts of voice taken lately, by their ids.
    pub(crate) posted: Posted,
    /// What a Discord channel's voice comes in with: given to whoever started the match, and to
    /// the site's streamers, to pass on with the bot's command.
    pub(crate) invite: OnceLock<String>,
    /// The Mumble channels the voice bot is wanted in for it, and how often it may be asked.
    pub(crate) mumble: Mutex<Vec<MumbleJob>>,
    pub(crate) mumble_asks: super::mumble::Asks,
    /// How it goes in each Discord channel the voice bot is in for it, and when it last said.
    pub(crate) discord: Mutex<BTreeMap<String, DiscordGoing>>,
}

/// What the server's voice comms are set up with.
#[derive(Default)]
pub(crate) struct VoiceSetup {
    /// The keys the voice bot and the other regions come with; without the bot's no voice is
    /// taken in.
    pub(crate) keys: super::keys::VoiceKeys,
    /// Discord users and the Steam accounts linked to them, for voice from Discord.
    pub(crate) links: super::links::Links,
    /// Where the voice bot is added to a Discord server (`STVTF_VOICE_BOT`), for the invite.
    pub(crate) bot: Option<String>,
    /// What the voice bot waits on to hear of Mumble channels asked for.
    pub(crate) mumble_changes: super::mumble::Changes,
    /// Whether a Mumble server may be on this machine or its network (`STVTF_MUMBLE_ANYWHERE=1`):
    /// at a LAN.
    pub(crate) mumble_anywhere: bool,
    /// Whom people in voice channels were said to be, from one match to the next.
    pub(crate) who: super::who::WhoIsWho,
}

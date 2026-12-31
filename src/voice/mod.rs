//! Team voice comms: a team's Discord or Mumble brought into a match, and who is who in it.

pub(crate) mod feed;
pub(crate) mod hold;
pub(crate) mod ids;
pub(crate) mod keys;
pub(crate) mod links;
pub(crate) mod mumble;
pub(crate) mod who;

mod setup;

pub(crate) use self::setup::{ChannelState, DiscordGoing, MatchComms, Seen, VoiceSetup};

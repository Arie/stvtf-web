//! The keys voice comes in with. Two roles, each with a key of its own: the voice bot's
//! (`STVTF_BOT_KEY`: voice, a channel's status, the Mumble channels wanted, who a Discord user
//! is), and the other regions' (`STVTF_PEER_KEY`: who is who and the cameras, kept on one stv.tf
//! for all). Neither key does the other's work. The key from before there were two
//! (`STVTF_VOICE_KEY`) does both, for as long as it is set.

/// Whether `given` is the key, compared without stopping at the first difference.
pub(crate) fn is_key(key: &str, given: Option<&str>) -> bool {
    let Some(given) = given else { return false };
    key.len() == given.len() && key.bytes().zip(given.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

/// The keys this server was started with.
#[derive(Default)]
pub(crate) struct VoiceKeys {
    /// The voice bot's, for this region (`STVTF_BOT_KEY`).
    pub(crate) bot: Option<String>,
    /// The regions' among each other (`STVTF_PEER_KEY`).
    pub(crate) peer: Option<String>,
    /// The one key of before, for both (`STVTF_VOICE_KEY`).
    pub(crate) shared: Option<String>,
}

impl VoiceKeys {
    /// Whether voice is taken in: the bot has a key to post it with.
    pub(crate) fn on(&self) -> bool {
        self.bot.is_some() || self.shared.is_some()
    }

    /// Whether another region has a key to ask with.
    pub(crate) fn peered(&self) -> bool {
        self.peer.is_some() || self.shared.is_some()
    }

    /// Whether `given` is the voice bot's key.
    pub(crate) fn is_bot(&self, given: Option<&str>) -> bool {
        either(self.bot.as_deref(), self.shared.as_deref(), given)
    }

    /// Whether `given` is another region's key.
    pub(crate) fn is_peer(&self, given: Option<&str>) -> bool {
        either(self.peer.as_deref(), self.shared.as_deref(), given)
    }

    /// The key the stv.tf that holds who is who is asked with.
    pub(crate) fn to_home(&self) -> Option<&str> {
        self.peer.as_deref().or(self.shared.as_deref())
    }
}

/// Whether `given` is one of two keys; both are compared, whichever it is.
fn either(own: Option<&str>, shared: Option<&str>, given: Option<&str>) -> bool {
    let is = |key: Option<&str>| key.is_some_and(|k| is_key(k, given));
    is(own) | is(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(bot: Option<&str>, peer: Option<&str>, shared: Option<&str>) -> VoiceKeys {
        VoiceKeys { bot: bot.map(Into::into), peer: peer.map(Into::into), shared: shared.map(Into::into) }
    }

    #[test]
    fn each_key_does_its_own_work_and_the_one_of_before_does_both() {
        let split = keys(Some("b"), Some("p"), None);
        assert!(split.is_bot(Some("b")) && !split.is_bot(Some("p")) && !split.is_bot(None));
        assert!(split.is_peer(Some("p")) && !split.is_peer(Some("b")) && !split.is_peer(Some("")));
        assert_eq!((split.on(), split.peered(), split.to_home()), (true, true, Some("p")));
        // While it is rolled out: the new keys, and the old one still.
        let both = keys(Some("b"), Some("p"), Some("old"));
        assert!(both.is_bot(Some("b")) && both.is_bot(Some("old")) && !both.is_bot(Some("p")));
        assert!(both.is_peer(Some("p")) && both.is_peer(Some("old")) && !both.is_peer(Some("b")));
        assert_eq!(both.to_home(), Some("p"));
        // As before: one key.
        let old = keys(None, None, Some("old"));
        assert!(old.is_bot(Some("old")) && old.is_peer(Some("old")) && !old.is_bot(Some("ol")));
        assert_eq!((old.on(), old.peered(), old.to_home()), (true, true, Some("old")));
    }

    #[test]
    fn without_a_key_there_is_nothing_to_have() {
        let none = keys(None, None, None);
        assert!(!none.on() && !none.peered() && !none.is_bot(Some("")) && !none.is_peer(None));
        assert_eq!(none.to_home(), None);
        // The bot's key alone: voice comes in, no region is answered or asked.
        let bot = keys(Some("b"), None, None);
        assert!(bot.on() && !bot.peered() && !bot.is_peer(Some("b")));
        assert_eq!(bot.to_home(), None);
        let peer = keys(None, Some("p"), None);
        assert!(!peer.on() && peer.peered() && !peer.is_bot(Some("p")));
    }
}

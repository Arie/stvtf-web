//! Erasing someone from the list of who is who, at their own asking (`POST /voice/forget`), so
//! that it holds in every region and does not come back.
//!
//! The stv.tf that holds the list puts a mark in their place: their id, with no name and no
//! `SteamID`. The others take it over as any change, over what they have of them, said there and
//! not yet told included. While the mark stands:
//!
//! - what a region said before it had the mark is not taken (`take_from_region`, by the version
//!   the region says it had);
//! - their link at a site is not taken in again, and the sites are not asked about them.
//!
//! What is said of them on a page afterwards takes the mark's place, as it would anything.

use super::{ERASED, WhoIsWho};
use crate::sync::lock;

impl WhoIsWho {
    /// Whether this stv.tf holds the list for all: only there is someone erased.
    pub(crate) fn is_home(&self) -> bool {
        self.0.home.is_none()
    }

    pub(super) fn is_erased(&self, who: &str) -> bool {
        self.0.kept.lock().known.get(who).is_some_and(super::Known::erased)
    }

    /// Erases what is known of `who`. Returns whether it did: not when the list is full and
    /// has nothing of them.
    pub(crate) fn erase(&self, who: &str) -> bool {
        let mut kept = self.0.kept.lock();
        if !self.put(&mut kept, who, None, "", "", ERASED) {
            return false;
        }
        self.save(&kept);
        drop(kept);
        lock(&self.0.looked).remove(who);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::tests::away;
    use super::super::{FILE, Recalled, WhoIsWho};
    use crate::testing::TempDir;

    #[test]
    fn someone_erased_is_gone_in_every_region_and_stays_gone() {
        let dir = TempDir::new("voicewho-erase");
        let home = WhoIsWho::new(Some(&dir), None, Vec::new());
        let down = Arc::new(Mutex::new(false));
        let (na, au) = (away(&home, &down), away(&home, &down));
        na.remember("77", Some("[U:1:5]"), "gummy", true);
        na.sync().unwrap();
        au.sync().unwrap();
        // Said in au too, and not told yet when they are erased.
        au.remember("77", Some("[U:1:6]"), "gummy", true);
        assert!(home.is_home() && !na.is_home());
        assert!(home.erase("77"));
        assert_eq!(home.recall("77"), None);
        let file = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!file.contains("gummy") && !file.contains("[U:1:5]"), "neither name nor SteamID is kept: {file}");
        assert_eq!(WhoIsWho::new(Some(&dir), None, Vec::new()).recall("77"), None, "nor after a restart");
        // au tells what it had from before: not taken, and gone there too once it asks.
        au.sync().unwrap();
        na.sync().unwrap();
        assert_eq!((home.recall("77"), na.recall("77"), au.recall("77")), (None, None, None));
        au.sync().unwrap();
        na.sync().unwrap();
        assert_eq!((home.recall("77"), na.recall("77"), au.recall("77")), (None, None, None), "nothing brings them back");
        // Their link at a site is not taken in again, anywhere.
        assert!(
            !home.take_site_answer("77", Some(("serveme.tf", "[U:1:5]"))) && !na.take_site_answer("77", Some(("serveme.tf", "[U:1:5]")))
        );
        // Said anew on a page, by someone who had heard of the erasing: known again, everywhere.
        na.remember("77", Some("[U:1:7]"), "gummy", true);
        na.sync().unwrap();
        au.sync().unwrap();
        let again = Some(Recalled::Player { steamid: "[U:1:7]".into(), sure: true });
        assert_eq!((home.recall("77"), au.recall("77")), (again.clone(), again));
    }

    #[test]
    fn someone_nothing_is_known_of_here_is_erased_too_for_a_region_that_knows_them() {
        let (home, down) = (WhoIsWho::default(), Arc::new(Mutex::new(false)));
        let na = away(&home, &down);
        na.remember("mumble:cert:abc", Some("[U:1:5]"), "arie", true);
        assert!(home.erase("mumble:cert:abc"));
        na.sync().unwrap();
        assert_eq!((home.recall("mumble:cert:abc"), na.recall("mumble:cert:abc")), (None, None));
    }
}

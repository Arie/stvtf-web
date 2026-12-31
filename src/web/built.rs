//! Demos with their comms written in, built when asked for. One is built in memory, so only so
//! many at a time; one asked for again meanwhile or soon after is the same one.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;

use crate::sync::lock;

/// How long a demo built stays at hand for the next to ask for it.
const BUILT_FOR: Duration = Duration::from_secs(60);
/// The most demos built or being built at a time.
const MAX_BUILT: usize = 4;

/// A demo with its comms written in: what to call it, and the demo, which every download of it
/// shares.
pub(super) struct CommsDemo {
    pub(super) name: String,
    pub(super) bytes: Bytes,
}

/// Why there is no demo: none could be built, or as many are being built as may be.
#[derive(Debug, PartialEq)]
pub(super) enum NotBuilt {
    None,
    Busy,
}

/// Where a demo is once built: whoever asks meanwhile waits for it there.
type Slot = Arc<OnceLock<Option<Arc<CommsDemo>>>>;

/// A demo built or being built, by its key, and since when.
struct Built {
    key: String,
    at: Instant,
    demo: Slot,
}

/// The demos built or being built.
pub(super) struct Demos {
    built: Mutex<Vec<Built>>,
    keep: Duration,
}

pub(super) static DEMOS: Demos = Demos::new(BUILT_FOR);

impl Demos {
    const fn new(keep: Duration) -> Demos {
        Demos { built: Mutex::new(Vec::new()), keep }
    }

    /// Demo `key`, built by `build` once for all who ask at a time or soon after. Not locked while
    /// it is built: others are built and given meanwhile.
    pub(super) fn once(&'static self, key: &str, build: impl FnOnce() -> Option<CommsDemo>) -> Result<Arc<CommsDemo>, NotBuilt> {
        let slot = self.slot(key).ok_or(NotBuilt::Busy)?;
        let mut ours = false;
        let demo = slot.get_or_init(|| {
            ours = true;
            // A panic leaves no demo, not a slot taken for good.
            catch_unwind(AssertUnwindSafe(build)).ok().flatten().map(Arc::new)
        });
        if ours {
            self.settle(&slot);
        }
        demo.clone().ok_or(NotBuilt::None)
    }

    /// Forgets the demos built longer ago than they are kept.
    fn sweep(&self) {
        lock(&self.built).retain(|b| b.demo.get().is_none() || b.at.elapsed() < self.keep);
    }

    /// Where demo `key` is or will be; with all places taken, in that of the one built longest
    /// ago. None while all are still being built.
    fn slot(&self, key: &str) -> Option<Slot> {
        self.sweep();
        let mut built = lock(&self.built);
        if let Some(b) = built.iter().find(|b| b.key == key) {
            return Some(b.demo.clone());
        }
        if built.len() >= MAX_BUILT {
            let oldest = (0..built.len()).filter(|&i| built[i].demo.get().is_some()).min_by_key(|&i| built[i].at)?;
            built.swap_remove(oldest);
        }
        let demo = Slot::default();
        built.push(Built { key: key.to_string(), at: Instant::now(), demo: demo.clone() });
        Some(demo)
    }

    /// The demo at `slot` is built, or there is none: kept from now on, or forgotten.
    fn settle(&'static self, slot: &Slot) {
        let mut built = lock(&self.built);
        let Some(at) = built.iter().position(|b| Arc::ptr_eq(&b.demo, slot)) else { return };
        if !matches!(slot.get(), Some(Some(_))) {
            built.swap_remove(at);
            return;
        }
        built[at].at = Instant::now();
        // Not kept in memory once nobody asks any more.
        std::thread::spawn(move || {
            std::thread::sleep(self.keep);
            self.sweep();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    fn demos(keep: Duration) -> &'static Demos {
        Box::leak(Box::new(Demos::new(keep)))
    }

    /// Builds an empty demo.
    const DEMO: fn() -> Option<CommsDemo> = || Some(CommsDemo { name: String::new(), bytes: Bytes::new() });

    #[test]
    fn one_being_built_holds_up_no_other_and_is_the_same_for_all_who_ask() {
        let demos = demos(BUILT_FOR);
        let ((begun, begins), (go, goes)) = (channel(), channel::<()>());
        let slow = std::thread::spawn(move || {
            demos.once("slow", || {
                begun.send(()).unwrap();
                goes.recv().unwrap();
                DEMO()
            })
        });
        begins.recv().unwrap();
        let other = demos.once("other", DEMO).unwrap();
        assert!(Arc::ptr_eq(&other, &demos.once("other", || panic!("built already")).unwrap()));
        let waits = std::thread::spawn(move || demos.once("slow", || panic!("being built")));
        go.send(()).unwrap();
        assert!(Arc::ptr_eq(&slow.join().unwrap().unwrap(), &waits.join().unwrap().unwrap()));
    }

    #[test]
    fn only_so_many_are_built_at_a_time_and_a_new_one_takes_the_place_of_the_oldest() {
        let demos = demos(BUILT_FOR);
        let ((begun, begins), (go, goes)) = (channel(), channel::<()>());
        let goes = Arc::new(Mutex::new(goes));
        let building: Vec<_> = (0..MAX_BUILT)
            .map(|n| {
                let (begun, goes) = (begun.clone(), goes.clone());
                std::thread::spawn(move || {
                    demos.once(&n.to_string(), || {
                        begun.send(()).unwrap();
                        lock(&goes).recv().unwrap();
                        DEMO()
                    })
                })
            })
            .collect();
        (0..MAX_BUILT).for_each(|_| begins.recv().unwrap());
        assert_eq!(demos.once("more", DEMO).err(), Some(NotBuilt::Busy));
        (0..MAX_BUILT).for_each(|_| go.send(()).unwrap());
        assert!(building.into_iter().all(|b| b.join().unwrap().is_ok()));
        assert!(demos.once("more", DEMO).is_ok());
        let kept = lock(&demos.built).iter().filter(|b| b.key != "more").count();
        assert_eq!(kept, MAX_BUILT - 1, "one made room");
    }

    #[test]
    fn what_could_not_be_built_takes_no_place_and_one_built_is_forgotten_in_time() {
        let demos = demos(Duration::from_millis(20));
        assert_eq!(demos.once("none", || None).err(), Some(NotBuilt::None));
        assert_eq!(demos.once("panics", || panic!("a test's panic")).err(), Some(NotBuilt::None));
        assert!(lock(&demos.built).is_empty());
        demos.once("kept", DEMO).unwrap();
        assert_eq!(lock(&demos.built).len(), 1);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !lock(&demos.built).is_empty() {
            assert!(Instant::now() < deadline, "never forgotten");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

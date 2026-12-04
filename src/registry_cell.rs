// registry_cell.rs — a process-wide registry cell: lock-free reads of one
// immutable, intentionally-leaked generation, a mutex-serialized rebuild,
// and a test-only reset that starts the next generation fresh.
//
// `breg()` and the modded item table sit on hot paths, so the published
// pointer is read with a single `Acquire` load — no lock, no refcount, no
// per-call allocation. Once published a generation is never freed, so every
// `&'static T` a borrower holds stays valid across resets; `reset` only
// unlinks the cell so the next read rebuilds from the current authority.
//
// The rebuild is serialized by `init`: racing first readers wait for one
// builder instead of each constructing a copy of the table, and because
// `reset` takes the same mutex, a build that read the previous authority can
// never publish after a reset — publication is always mutex-ordered before
// the reset's store or fully after it, never interleaved.
//
// This module is the only place the crate hand-rolls `Box::into_raw` +
// `AtomicPtr` publication; `tools/registry_cell_guard.py` fails on the
// pattern anywhere else, so the aliasing/lifetime invariant below stays
// reviewed in exactly one spot.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

/// Shared state behind the `RegistryCell`/`OptRegistryCell` wrappers.
struct CellCore<T> {
    /// `null` = no generation published yet, `missing` = the published
    /// "absent" answer, anything else = a leaked `Box<T>` that is never
    /// freed.
    ptr: AtomicPtr<T>,
    /// Serializes the slow-path build against itself and against `reset`,
    /// so exactly one generation is built per reset epoch and no in-flight
    /// build can publish across a reset.
    init: Mutex<()>,
    /// Address stored for the absent answer — never a valid heap address,
    /// never dereferenced — or `0` when the cell has no absent state.
    missing: usize,
    /// The cell only ever shares `T` as `&'static T`, so it is `Sync`
    /// exactly when `T` is.
    _marker: PhantomData<T>,
}

impl<T> CellCore<T> {
    const fn new(missing: usize) -> Self {
        Self {
            ptr: AtomicPtr::new(std::ptr::null_mut()),
            init: Mutex::new(()),
            missing,
            _marker: PhantomData,
        }
    }

    /// The published pointer: a leaked `Box<T>` or the `missing` sentinel.
    /// `null` only while no generation has ever been published.
    fn ensure(&self, load: impl FnOnce() -> Option<Box<T>>) -> *mut T {
        let current = self.ptr.load(Ordering::Acquire);
        if !current.is_null() {
            return current;
        }
        let _init = self.init.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.ptr.load(Ordering::Acquire);
        if !current.is_null() {
            return current;
        }
        let next = match load() {
            Some(b) => Box::into_raw(b),
            None => {
                debug_assert!(
                    self.missing != 0,
                    "a cell with no absent sentinel cannot publish one"
                );
                self.missing as *mut T
            }
        };
        self.ptr.store(next, Ordering::Release);
        next
    }

    /// Dereference a published pointer known not to be the `missing`
    /// sentinel.
    fn live(&self, published: *mut T) -> &'static T {
        debug_assert!(
            !published.is_null() && published as usize != self.missing,
            "live() requires a published generation, not the absent sentinel"
        );
        // SAFETY: `published` is a pointer `ensure` stored: either a
        // `Box::into_raw` allocation that is never freed and never mutated
        // after publication, or — rejected by the assert above and by every
        // caller — the `missing` sentinel. The referent therefore lives for
        // the rest of the process, so the shared borrow is 'static.
        unsafe { &*published }
    }

    /// Split a published pointer into the absent answer or a live
    /// generation.
    fn classify(&self, published: *mut T) -> Option<&'static T> {
        if published as usize == self.missing {
            return None;
        }
        Some(self.live(published))
    }
}

/// A cell whose load always produces a value: reads answer `&'static T`
/// and the cell has no absent state.
#[cfg(feature = "mod-suite")]
pub(crate) struct RegistryCell<T> {
    core: CellCore<T>,
}

#[cfg(feature = "mod-suite")]
impl<T> RegistryCell<T> {
    /// `missing` is always `0`: this cell cannot publish an absent answer.
    pub(crate) const fn new() -> Self {
        Self {
            core: CellCore::new(0),
        }
    }

    /// The current generation, building it under `init` when none is
    /// published. `load` runs at most once per reset epoch.
    pub(crate) fn get_or_init(&self, load: impl FnOnce() -> Box<T>) -> &'static T {
        // `load` cannot answer absent and this cell has no sentinel, so
        // `ensure` always publishes a live generation for `live` to read.
        self.core.live(self.core.ensure(move || Some(load())))
    }
}

/// A cell whose load may answer "absent": reads answer
/// `Option<&'static T>`, with the absent answer latched until `reset`.
pub(crate) struct OptRegistryCell<T> {
    core: CellCore<T>,
}

impl<T> OptRegistryCell<T> {
    /// `missing` is the sentinel address published for the absent answer:
    /// nonzero and never a valid heap address. The aligned-dangling
    /// convention applies — `align_of::<T>()` is the usual choice.
    pub(crate) const fn new(missing: usize) -> Self {
        Self {
            core: CellCore::new(missing),
        }
    }

    /// The current generation — `None` for a published absent answer —
    /// building it under `init` when none is published.
    pub(crate) fn get_or_init(&self, load: impl FnOnce() -> Option<Box<T>>) -> Option<&'static T> {
        self.core.classify(self.core.ensure(load))
    }
}

/// Test-only generation resets. `cfg_fork_audit` keeps `cfg(test)` off
/// production items, so the resets live here as inherent impls — the
/// `.reset()` call syntax at the test-support sites is unchanged.
#[cfg(test)]
mod test_support {
    #[cfg(feature = "mod-suite")]
    use super::RegistryCell;
    use super::{CellCore, OptRegistryCell};
    use std::sync::atomic::Ordering;

    impl<T> CellCore<T> {
        /// Unlink the current generation so the next read rebuilds.
        /// Serialized against in-flight builds by `init`: a build that
        /// already published finishes first, then this store makes its
        /// generation unreachable.
        pub(crate) fn reset(&self) {
            let _init = self.init.lock().unwrap_or_else(|e| e.into_inner());
            self.ptr.store(std::ptr::null_mut(), Ordering::Release);
        }
    }

    impl<T> OptRegistryCell<T> {
        /// Test-only: start the next generation.
        pub(crate) fn reset(&self) {
            self.core.reset();
        }
    }

    #[cfg(feature = "mod-suite")]
    impl<T> RegistryCell<T> {
        /// Test-only: start the next generation.
        pub(crate) fn reset(&self) {
            self.core.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OptRegistryCell;
    #[cfg(feature = "mod-suite")]
    use super::RegistryCell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[cfg(feature = "mod-suite")]
    use std::sync::mpsc;
    #[cfg(feature = "mod-suite")]
    use std::thread;

    /// The absent answer latches: once published it is served without
    /// rebuilding until `reset` swaps in a load that can answer.
    #[test]
    fn opt_cell_latches_absent_until_reset() {
        let cell = OptRegistryCell::<u64>::new(std::mem::align_of::<u64>());
        let builds = AtomicUsize::new(0);
        let absent = || -> Option<Box<u64>> {
            builds.fetch_add(1, Ordering::AcqRel);
            None
        };

        assert!(cell.get_or_init(&absent).is_none());
        assert!(cell.get_or_init(&absent).is_none());
        assert_eq!(
            builds.load(Ordering::Acquire),
            1,
            "a published absent answer must not rebuild on every read"
        );

        cell.reset();
        let present = || -> Option<Box<u64>> { Some(Box::new(42)) };
        assert_eq!(cell.get_or_init(&present).copied(), Some(42));
    }

    /// Racing first readers must share one build: the serialized init is the
    /// property the raw-CAS shape could not promise (every racer used to
    /// construct its own copy and leak all but one).
    #[test]
    #[cfg(feature = "mod-suite")]
    fn infallible_cell_builds_once_for_racing_readers() {
        let cell = RegistryCell::<u64>::new();
        let builds = AtomicUsize::new(0);
        let barrier = std::sync::Barrier::new(8);
        let answers = std::sync::Mutex::new(Vec::new());
        thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    barrier.wait();
                    let r = cell.get_or_init(|| {
                        builds.fetch_add(1, Ordering::AcqRel);
                        // Widen the unbuilt window so a lock-free design
                        // would let several readers into `load` at once.
                        thread::sleep(std::time::Duration::from_millis(2));
                        Box::new(7)
                    });
                    assert_eq!(*r, 7);
                    answers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(r as *const u64 as usize);
                });
            }
        });
        assert_eq!(
            builds.load(Ordering::Acquire),
            1,
            "racing readers must wait for one build, not each build their own"
        );
        let ptrs = answers.into_inner().unwrap_or_else(|e| e.into_inner());
        assert!(ptrs.iter().all(|&p| p == ptrs[0]));
    }

    /// A reset unlinks the generation; the next read rebuilds, and the old
    /// `&'static` stays valid because published generations are never freed.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn reset_unlinks_generation_and_old_reference_stays_valid() {
        let cell = RegistryCell::<u64>::new();
        let builds = AtomicUsize::new(0);
        let next = || Box::new(builds.fetch_add(1, Ordering::AcqRel) as u64 + 1);

        let gen1 = cell.get_or_init(&next);
        let gen1_ptr = gen1 as *const u64;
        assert_eq!(*gen1, 1);

        cell.reset();
        let gen2 = cell.get_or_init(&next);
        assert_eq!(*gen2, 2);
        assert_ne!(gen2 as *const u64, gen1_ptr);
        assert_eq!(*gen1, 1, "the leaked generation must stay readable");
    }

    /// Provenance of the reset generation: a build already inside `load`
    /// when `reset` runs must publish *before* the reset's store, never
    /// after — otherwise the pre-reset generation would survive as current.
    /// Channel handshakes make the interleaving deterministic: without the
    /// init mutex the in-flight build's publish lands after the reset and
    /// the final read returns the stale generation.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn reset_is_serialized_after_an_in_flight_build() {
        let cell = RegistryCell::<u64>::new();
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        // `Receiver` is !Sync, so the builder takes ownership of the gate and
        // start channels; `cell` is shared as a Copy reference instead.
        let cell_ref = &cell;
        thread::scope(|s| {
            let builder = s.spawn(move || {
                cell_ref.get_or_init(|| {
                    let _ = started_tx.send(());
                    let _ = gate_rx.recv();
                    Box::new(1)
                })
            });
            // The builder is inside `load`, holding the init mutex.
            started_rx.recv().unwrap();
            s.spawn(move || {
                cell_ref.reset();
                let _ = done_tx.send(());
            });
            gate_tx.send(()).unwrap();
            let gen_a = builder.join().unwrap();
            // The reset completed only after the in-flight publish.
            done_rx.recv().unwrap();

            let gen_b = cell.get_or_init(|| Box::new(2));
            assert_eq!(*gen_b, 2, "the post-reset read must rebuild");
            assert_eq!(*gen_a, 1, "the pre-reset generation stays valid");
            assert_ne!(gen_a as *const u64, gen_b as *const u64);
        });
    }

    /// Bounded race smoke: resets and readers interleave freely; every
    /// answer must be a live leaked generation — readable, never freed.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn concurrent_reset_and_readers_share_only_live_generations() {
        let cell = RegistryCell::<u64>::new();
        let builds = AtomicUsize::new(0);
        thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    for _ in 0..500 {
                        let r = cell.get_or_init(|| {
                            Box::new(builds.fetch_add(1, Ordering::AcqRel) as u64 + 1)
                        });
                        let v = *r;
                        let total = builds.load(Ordering::Acquire) as u64;
                        assert!(
                            (1..=total).contains(&v),
                            "generation {v} outside the published range 1..={total}"
                        );
                    }
                });
            }
            s.spawn(|| {
                for _ in 0..10 {
                    cell.reset();
                    for _ in 0..50 {
                        let r = cell.get_or_init(|| {
                            Box::new(builds.fetch_add(1, Ordering::AcqRel) as u64 + 1)
                        });
                        let v = *r;
                        let total = builds.load(Ordering::Acquire) as u64;
                        assert!(
                            (1..=total).contains(&v),
                            "generation {v} outside the published range 1..={total}"
                        );
                    }
                }
            });
        });
    }
}

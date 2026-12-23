//! Where an engine's tuning is kept, and when it is made anew.
//!
//! Burn picks its kernels by speed, and the pick stays on disk even if the
//! kernel turns out to be wrong or not to run (D163 to D165).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::worker::panic_text;
use crate::{EngineKind, EngineSpec, Error, Result};

/// How often a failed tuning is made anew before the engine is refused.
const RETRIES: u32 = 2;

/// The tuning of one engine, model and window.
pub struct Tuning {
    cache: PathBuf,
    name: String,
}

impl Tuning {
    /// `None` for an engine that is not tuned.
    pub fn new(cache: &Path, spec: EngineSpec) -> Option<Self> {
        let kind = match spec.kind {
            EngineKind::Cuda => "cuda",
            EngineKind::Vulkan => "vulkan",
            EngineKind::Cpu => return None,
        };
        Some(Self {
            cache: cache.to_owned(),
            name: format!("{kind}-{}-{}", spec.model.name(), spec.window),
        })
    }

    /// Has Burn use this tuning from now on, as it is on disk.
    pub fn select(&self) {
        static GENERATION: AtomicU32 = AtomicU32::new(0);
        let _generation = GENERATION.fetch_add(1, Ordering::Relaxed);
        #[cfg(any(feature = "cuda", feature = "vulkan"))]
        burn_cubecl::set_tune_scope(&self.name, _generation);
    }

    /// Runs `start` until it succeeds or the retries are used up. The number of
    /// retries is kept on disk until a start succeeds, so that a card that
    /// really calculates wrongly is not tuned again at every start.
    pub fn run<T>(&self, mut start: impl FnMut() -> Result<T>) -> Result<T> {
        let mut retries = self.retries();
        loop {
            self.select();
            let result = catch_unwind(AssertUnwindSafe(&mut start))
                .unwrap_or_else(|panic| Err(Error::from_panic(&panic_text(&*panic))));
            let error = match result {
                Ok(started) => {
                    if retries > 0 {
                        let _ = std::fs::remove_file(self.record());
                    }
                    return Ok(started);
                }
                Err(error) => error,
            };
            let tuning = matches!(error, Error::SelfTest(_) | Error::Engine(_));
            if !tuning || retries >= RETRIES {
                return Err(error);
            }
            retries += 1;
            log::warn!(
                "{}: {error}; tuning again, {retries} of {RETRIES}",
                self.name
            );
            // Without the record, every start would tune again.
            if let Err(e) = self.keep(retries).and_then(|()| self.discard()) {
                log::warn!("{}: the tuning cannot be discarded: {e}", self.name);
                return Err(error);
            }
        }
    }

    fn record(&self) -> PathBuf {
        self.cache.join("retunes").join(&self.name)
    }

    fn retries(&self) -> u32 {
        let text = std::fs::read_to_string(self.record());
        text.ok().and_then(|text| text.parse().ok()).unwrap_or(0)
    }

    fn keep(&self, retries: u32) -> Result<()> {
        std::fs::create_dir_all(self.cache.join("retunes"))?;
        Ok(std::fs::write(self.record(), retries.to_string())?)
    }

    /// CubeCL keeps it in `autotune/<version>/<device>/<name>`. The compiled
    /// kernels stay, which makes the next tuning a matter of seconds.
    fn discard(&self) -> Result<()> {
        let folders = |path: &Path| {
            let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
            entries.map(|entry| entry.path()).collect::<Vec<_>>()
        };
        let versions = folders(&self.cache.join("autotune"));
        for device in versions.iter().flat_map(|version| folders(version)) {
            let tuning = device.join(&self.name);
            if tuning.is_dir() {
                std::fs::remove_dir_all(tuning)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::{Model, WINDOWS};

    /// A cache with a tuning for each of two windows and an older one for none.
    struct Cache(PathBuf);

    impl Cache {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let cache = Self(std::env::temp_dir().join(format!("oxitone-tuning-{id}-{name}")));
            for window in &WINDOWS[..2] {
                cache.tune(*window);
            }
            std::fs::write(cache.device().join("matmul.json.log"), "old").unwrap();
            cache
        }

        fn device(&self) -> PathBuf {
            self.0.join("autotune/0.9.0/device-0-0-cuda")
        }

        fn file(&self, window: usize) -> PathBuf {
            let folder = self.device().join(&self.tuning(window).name);
            folder.join("matmul.json.log")
        }

        fn tune(&self, window: usize) {
            let file = self.file(window);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "tuned").unwrap();
        }

        fn tuning(&self, window: usize) -> Tuning {
            let spec = EngineSpec {
                kind: EngineKind::Cuda,
                model: Model::SixStems,
                window,
            };
            Tuning::new(&self.0, spec).unwrap()
        }

        /// Starts an engine whose attempts end as `outcome` says. Returns the
        /// number of attempts too.
        fn start(&self, outcome: impl Fn(u32) -> Result<()>) -> (Result<()>, u32) {
            let attempts = Cell::new(0);
            let result = self.tuning(WINDOWS[0]).run(|| {
                attempts.set(attempts.get() + 1);
                // The first attempt finds the stored tuning, later ones none.
                assert_eq!(self.file(WINDOWS[0]).exists(), attempts.get() == 1);
                let result = outcome(attempts.get());
                if attempts.get() > RETRIES {
                    self.tune(WINDOWS[0]);
                }
                result
            });
            (result, attempts.get())
        }
    }

    impl Drop for Cache {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_bad_tuning_is_discarded_and_only_that_one() {
        let cache = Cache::new("discard");
        let (result, attempts) = cache.start(|attempt| match attempt {
            1 => Err(Error::SelfTest(0.02)),
            2 => panic!("Should run when selected by autotune."),
            _ => Ok(()),
        });
        assert!(result.is_ok());
        assert_eq!(attempts, 3);
        assert!(cache.file(WINDOWS[1]).exists());
        assert!(cache.device().join("matmul.json.log").exists());
        // The next bad tuning gets its retries again.
        assert_eq!(cache.tuning(WINDOWS[0]).retries(), 0);
    }

    #[test]
    fn a_card_that_calculates_wrongly_stays_refused() {
        let cache = Cache::new("refuse");
        let wrong = |_| Err(Error::SelfTest(0.02));
        let (result, attempts) = cache.start(wrong);
        assert!(matches!(result, Err(Error::SelfTest(_))));
        assert_eq!(attempts, 1 + RETRIES);
        let (result, attempts) = cache.start(wrong);
        assert!(matches!(result, Err(Error::SelfTest(_))));
        assert_eq!(attempts, 1, "tuned again at a later start");
    }

    #[test]
    fn other_failures_keep_the_tuning() {
        let cache = Cache::new("keep");
        let (result, attempts) = cache.start(|_| panic!("can't allocate buffer of size: 7"));
        assert!(matches!(result, Err(Error::CardMemory)));
        assert_eq!(attempts, 1);
        let (result, attempts) = cache.start(|_| Err(Error::NoModel));
        assert!(matches!(result, Err(Error::NoModel)));
        assert_eq!(attempts, 1);
        assert!(cache.file(WINDOWS[0]).exists());
    }
}

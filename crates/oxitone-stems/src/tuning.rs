//! Where an engine's tuning is kept, and when it is made anew.
//!
//! Burn picks its kernels by speed, and the pick stays on disk even if the
//! kernel turns out to be wrong or not to run (D163 to D165).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::worker::panic_text;
use crate::{Card, EngineKind, EngineSpec, Error, Result};

/// How often a failed tuning is made anew before the engine is refused.
const RETRIES: u32 = 2;

/// The tuning of one engine, model and window, and for Vulkan of one card.
pub struct Tuning {
    cache: PathBuf,
    name: String,
}

impl Tuning {
    /// `None` for an engine that is not tuned. CubeCL numbers the cards, so
    /// without `card` another one in its place would inherit the tuning.
    pub fn new(cache: &Path, spec: EngineSpec, card: Option<&Card>) -> Option<Self> {
        let mut kind = match spec.kind {
            EngineKind::Cuda => "cuda".to_owned(),
            EngineKind::Vulkan => "vulkan".to_owned(),
            EngineKind::Cpu => return None,
        };
        if let Some(card) = card {
            kind = format!("{kind}-{}", card.id());
        }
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

    /// The compiled kernels stay, which makes the next tuning a matter of seconds.
    fn discard(&self) -> Result<()> {
        for folder in self.folders() {
            std::fs::remove_dir_all(folder)?;
        }
        Ok(())
    }

    /// CubeCL keeps it in `autotune/<version>/<device>/<name>`.
    fn folders(&self) -> Vec<PathBuf> {
        let versions = entries(&self.cache.join("autotune"));
        let devices = versions.iter().flat_map(|version| entries(version));
        let tunings = devices.map(|device| device.join(&self.name));
        tunings.filter(|tuning| tuning.is_dir()).collect()
    }

    /// Every kernel chosen so far. This is where to look for one that calculates
    /// wrongly (D127, D163).
    pub fn choices(&self) -> Vec<Choice> {
        let files = self.folders().into_iter().flat_map(|path| entries(&path));
        let mut choices: Vec<_> = files
            .flat_map(|file| {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let name = name.trim_start_matches("burn_cubecl-kernel-");
                let name = name.trim_end_matches(".json.log").to_owned();
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                let lines = text.lines().filter_map(|line| choice(&name, line));
                lines.collect::<Vec<_>>()
            })
            .collect();
        choices.sort_by(|a, b| a.operation.cmp(&b.operation));
        choices
    }
}

/// One pick of Burn's autotune.
#[derive(Debug)]
pub struct Choice {
    /// What had to be calculated, sizes included.
    pub operation: String,
    pub kernel: String,
    /// Its median time as it was tuned.
    pub ms: f64,
    /// How many others did not run. Most of them do not apply to the size.
    pub failed: usize,
}

fn entries(path: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

/// One line of CubeCL's file.
fn choice(operation: &str, line: &str) -> Option<Choice> {
    let entry: serde_json::Value = serde_json::from_str(line).ok()?;
    let key = entry["key"]["key"].to_string().replace(['"', '{', '}'], "");
    let results = entry["value"]["results"].as_array()?;
    let kernels = results.iter().map(|result| &result["outcome"]["Ok"]);
    let (ran, failed): (Vec<_>, Vec<_>) = kernels.partition(|kernel| !kernel.is_null());
    let fastest = &entry["value"]["fastest_index"];
    let chosen = ran.iter().find(|kernel| kernel["index"] == *fastest)?;
    let median = &chosen["computation"]["median"];
    Some(Choice {
        operation: format!("{operation} [{key}]"),
        kernel: chosen["name"].as_str()?.to_owned(),
        ms: median["secs"].as_f64()? * 1e3 + median["nanos"].as_f64()? / 1e6,
        failed: failed.len(),
    })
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
            Tuning::new(&self.0, spec, None).unwrap()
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
    fn the_choices_of_a_tuning_can_be_read() {
        let cache = Cache::new("choices");
        let kernel = |name: &str, index: u32| {
            format!(
                r#"{{"outcome":{{"Ok":{{"name":"{name}","index":{index},"computation":{{"median":{{"secs":0,"nanos":83968}}}}}}}}}}"#
            )
        };
        let failed = r#"{"outcome":{"Err":{"Unknown":"too large"}}}"#;
        let line = format!(
            r#"{{"key":{{"key":{{"m":64,"n":8}},"checksum":"0"}},"value":{{"fastest_index":3,"results":[{},{},{failed}]}}}}"#,
            kernel("naive", 1),
            kernel("simple", 3)
        );
        std::fs::write(cache.file(WINDOWS[0]), format!("{line}\nhalf a li")).unwrap();
        let [choice] = &cache.tuning(WINDOWS[0]).choices()[..] else {
            panic!("one complete line")
        };
        assert_eq!(choice.operation, "matmul [m:64,n:8]");
        assert_eq!((choice.kernel.as_str(), choice.failed), ("simple", 1));
        assert!((choice.ms - 0.083968).abs() < 1e-9);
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

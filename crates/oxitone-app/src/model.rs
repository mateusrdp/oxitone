//! The separation models: where they are kept, and their downloads. They are
//! never shipped, because their licence is unclear.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use oxitone_stems::Model;
use sha2::{Digest, Sha256};

/// The author's file at a fixed revision.
pub struct Source {
    url: &'static str,
    hash: &'static str,
    pub size: u64,
}

pub fn source(model: Model) -> Source {
    match model {
        Model::SixStems => Source {
            url: "https://huggingface.co/adefossez/HTDemucs-6s/resolve/\
                  3c5ee475be622df764938de97e4281a7b07ffa58/5c90dfd2.safetensors",
            hash: "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411",
            size: 54_885_744,
        },
        Model::FourStems => Source {
            url: "https://huggingface.co/adefossez/HTDemucs/resolve/\
                  cbc8a9b1a87023b7fd74e7b3412e6321c0eab003/955717e8.safetensors",
            hash: "d9fa14133cfcc034a6758923bb3a8ca9f8dfd0b582134643bbf83f72c17576dd",
            size: 84_025_440,
        },
    }
}

/// Where each model is or will be.
pub fn paths(data: &Path) -> HashMap<Model, PathBuf> {
    let path = |model: Model| data.join(format!("oxitone/models/{}.safetensors", model.name()));
    Model::ALL.map(|model| (model, path(model))).into()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Percent(u8),
    Done,
    Cancelled,
    Failed(String),
}

/// Runs on a thread of its own until it ends or is dropped.
pub struct Download(Arc<AtomicBool>);

impl Drop for Download {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Download {
    pub fn start(
        source: Source,
        target: PathBuf,
        report: impl Fn(Progress) + Send + 'static,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let run = move || {
            let end = match fetch(&source, &target, &cancelled, &report) {
                Ok(true) => Progress::Done,
                Ok(false) => Progress::Cancelled,
                Err(error) => Progress::Failed(error),
            };
            log::info!("download of {}: {end:?}", target.display());
            report(end);
        };
        std::thread::Builder::new()
            .name("oxitone-model".into())
            .spawn(run)
            .expect("spawning the download thread");
        Download(cancel)
    }
}

/// Whether it was completed, not cancelled.
fn fetch(
    source: &Source,
    target: &Path,
    cancelled: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<bool, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into();
    let response = agent.get(source.url).call().map_err(|e| e.to_string())?;
    let body = response.into_body().into_reader();
    save(body, target, (source.size, source.hash), cancelled, report)
}

/// Writes `body` next to `target`, and gives it that name only once its size
/// and hash are right.
fn save(
    mut body: impl Read,
    target: &Path,
    (size, hash): (u64, &str),
    cancelled: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<bool, String> {
    let folder = target.parent().ok_or("no folder for the model")?;
    let part = target.with_extension("part");
    let result = (|| -> std::io::Result<Option<bool>> {
        fs::create_dir_all(folder)?;
        let mut file = File::create(&part)?;
        let (mut hasher, mut buffer) = (Sha256::new(), vec![0; 1 << 16]);
        let (mut done, mut told) = (0, None);
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let read = body.read(&mut buffer)?;
            done += read as u64;
            if read == 0 || done > size {
                break;
            }
            file.write_all(&buffer[..read])?;
            hasher.update(&buffer[..read]);
            let percent = (done * 100 / size) as u8;
            if told != Some(percent) {
                told = Some(percent);
                report(Progress::Percent(percent));
            }
        }
        let found: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if done != size || found != hash {
            return Ok(Some(false));
        }
        file.sync_all()?;
        fs::rename(&part, target)?;
        Ok(Some(true))
    })();
    if !matches!(result, Ok(Some(true))) {
        let _ = fs::remove_file(&part);
    }
    match result {
        Ok(Some(true)) => Ok(true),
        Ok(Some(false)) => Err("the file is not the expected one".into()),
        Ok(None) => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn only_the_right_file_gets_the_name() {
        let folder = std::env::temp_dir().join(format!("oxitone-model-{}", std::process::id()));
        let target = &paths(&folder)[&Model::FourStems];
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        let run =
            |body: &[u8], cancelled: &AtomicBool| save(body, target, (3, ABC), cancelled, &|_| {});
        assert!(run(b"abd", &go).is_err());
        assert!(run(b"ab", &go).is_err());
        assert!(run(b"abcd", &go).is_err());
        assert_eq!(run(b"abc", &stop), Ok(false));
        assert!(
            fs::read_dir(target.parent().unwrap())
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(run(b"abc", &go), Ok(true));
        assert_eq!(fs::read(target).unwrap(), b"abc");
        fs::remove_dir_all(folder).unwrap();
    }
}

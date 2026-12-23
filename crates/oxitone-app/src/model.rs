//! The separation model: where it is kept, and its download. It is never
//! shipped, because its licence is unclear.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

/// The author's file at a fixed revision.
const URL: &str = "https://huggingface.co/adefossez/HTDemucs-6s/resolve/\
3c5ee475be622df764938de97e4281a7b07ffa58/5c90dfd2.safetensors";
const HASH: &str = "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411";
const SIZE: u64 = 54_885_744;

pub fn path(data: &Path) -> PathBuf {
    data.join("oxitone/models/htdemucs_6s.safetensors")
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
    pub fn start(target: PathBuf, report: impl Fn(Progress) + Send + 'static) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let run = move || {
            let end = match fetch(&target, &cancelled, &report) {
                Ok(true) => Progress::Done,
                Ok(false) => Progress::Cancelled,
                Err(error) => Progress::Failed(error),
            };
            log::info!("model download: {end:?}");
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
fn fetch(target: &Path, cancelled: &AtomicBool, report: &dyn Fn(Progress)) -> Result<bool, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into();
    let response = agent.get(URL).call().map_err(|e| e.to_string())?;
    let body = response.into_body().into_reader();
    save(body, target, (SIZE, HASH), cancelled, report)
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
        let target = path(&folder);
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        let run =
            |body: &[u8], cancelled: &AtomicBool| save(body, &target, (3, ABC), cancelled, &|_| {});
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
        assert_eq!(fs::read(&target).unwrap(), b"abc");
        fs::remove_dir_all(folder).unwrap();
    }
}

use std::fmt::Display;
use std::sync::{Arc, PoisonError, RwLock};

use cubecl::{CubeTuneId, Runtime, client::ComputeClient};

static SCOPE: RwLock<Option<Scope>> = RwLock::new(None);

#[derive(Clone, PartialEq, Eq, Hash)]
struct Scope {
    folder: Arc<str>,
    generation: u32,
}

/// Keeps the tuning of everything that runs from now on in a folder of its own.
/// Keys are rounded, so what was tuned for one network may not run in another.
/// A new `generation` forgets what is in memory and reads the folder again.
pub fn set_tune_scope(folder: &str, generation: u32) {
    let scope = Scope {
        folder: folder.into(),
        generation,
    };
    *SCOPE.write().unwrap_or_else(PoisonError::into_inner) = Some(scope);
}

/// Tells tuners apart by device and scope.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ScopedTuneId {
    device: CubeTuneId,
    scope: Option<Scope>,
}

impl ScopedTuneId {
    pub fn new<R: Runtime>(client: &ComputeClient<R>, device: &R::Device) -> Self {
        Self {
            device: CubeTuneId::new(client, device),
            scope: SCOPE
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }
}

/// The folder of the tuning.
impl Display for ScopedTuneId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.device.fmt(f)?;
        match &self.scope {
            Some(scope) => write!(f, "/{}", scope.folder),
            None => Ok(()),
        }
    }
}

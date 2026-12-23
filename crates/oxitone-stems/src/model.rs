//! The two models on offer, and which stems each has.

use demucs_core::model::metadata::{HTDEMUCS, HTDEMUCS_6S, ModelInfo};
use serde::{Deserialize, Serialize};

use crate::STEMS;

/// The networks on offer, under their official names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Model {
    #[default]
    #[serde(rename = "htdemucs_6s")]
    SixStems,
    /// Guitar and piano are part of its other.
    #[serde(rename = "htdemucs")]
    FourStems,
}

impl Model {
    pub const ALL: [Self; 2] = [Self::SixStems, Self::FourStems];

    pub fn name(self) -> &'static str {
        self.info().id
    }

    /// The model's outputs, in order.
    pub fn stems(self) -> &'static [&'static str] {
        &STEMS[..self.info().stems.len()]
    }

    pub(crate) fn info(self) -> &'static ModelInfo {
        match self {
            Self::SixStems => &HTDEMUCS_6S,
            Self::FourStems => &HTDEMUCS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_models_stems_are_the_first_of_all() {
        for model in Model::ALL {
            let official = model.info().stems.iter().map(|stem| stem.as_str());
            assert!(official.eq(model.stems().iter().copied()), "{model:?}");
            let json = serde_json::to_value(model).unwrap();
            assert_eq!(json, model.name());
        }
    }
}

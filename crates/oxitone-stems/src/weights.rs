//! Reads the weights as the model's author publishes them.

use std::collections::HashMap;

use safetensors::SafeTensors;
use safetensors::tensor::TensorView;

use crate::{Error, Result};

/// Upstream stores plain tensor names, one model per file. `demucs-core`
/// expects each name prefixed with the model's signature.
pub fn with_signature(bytes: &[u8], signature: &str) -> Result<Vec<u8>> {
    let error = |e: safetensors::SafeTensorError| Error::Weights(e.to_string());
    let tensors = SafeTensors::deserialize(bytes).map_err(error)?;
    let prefix = format!("{signature}.");
    let named: HashMap<String, TensorView<'_>> = tensors
        .iter()
        .map(|(name, view)| match name.starts_with(&prefix) {
            true => (name.to_owned(), view),
            false => (format!("{prefix}{name}"), view),
        })
        .collect();
    safetensors::serialize(&named, &None).map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use safetensors::Dtype;

    #[test]
    fn plain_names_gain_the_signature_and_prefixed_ones_stay() {
        let data = 1.0f32.to_le_bytes();
        let view = || TensorView::new(Dtype::F32, vec![1], &data).unwrap();
        let file =
            safetensors::serialize([("a.weight", view()), ("sig.b", view())], &None).unwrap();
        let mapped = with_signature(&file, "sig").unwrap();
        let mapped = SafeTensors::deserialize(&mapped).unwrap();
        let mut names = mapped.names();
        names.sort();
        assert_eq!(names, ["sig.a.weight", "sig.b"]);
    }
}

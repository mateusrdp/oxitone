//! Reads the weights as the model's author publishes them.

use std::collections::HashMap;

use safetensors::tensor::TensorView;
use safetensors::{Dtype, SafeTensors};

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

/// The data section of a safetensors file of f16 values, each as an f32. This is
/// where the exported ONNX networks look for their weights.
pub fn as_f32(bytes: &[u8]) -> Result<Vec<u8>> {
    let error = |e: safetensors::SafeTensorError| Error::Weights(e.to_string());
    let (header, metadata) = SafeTensors::read_metadata(bytes).map_err(error)?;
    if metadata.tensors().values().any(|t| t.dtype != Dtype::F16) {
        return Err(Error::Weights("expected 16-bit values".into()));
    }
    // Before the data come its header and the header's length.
    let data = bytes.get(8 + header..).unwrap_or_default();
    let values = data.as_chunks::<2>().0.iter();
    Ok(values
        .flat_map(|value| half::f16::from_le_bytes(*value).to_f32().to_le_bytes())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_precision_values_keep_their_order() {
        let values = [1.5f32, -0.25];
        let data: Vec<u8> = values
            .iter()
            .flat_map(|v| half::f16::from_f32(*v).to_le_bytes())
            .collect();
        let view = TensorView::new(Dtype::F16, vec![2], &data).unwrap();
        let file = safetensors::serialize([("a", view)], &None).unwrap();
        let expected: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(as_f32(&file).unwrap(), expected);
    }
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

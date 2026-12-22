//! Empty on purpose (D145): Cargo locks Burn's optional backends even when they
//! are off, and the real crate brings in a `zip` with known vulnerabilities.

compile_error!("Burn's Candle backend is not available here, see D145 in docs/decisions.md");

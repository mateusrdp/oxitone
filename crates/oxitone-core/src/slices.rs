//! Reusable tables of channel slices, so code on the audio thread can build
//! the `&mut [&mut [f32]]` that [`Processor::process`] takes without
//! allocating.
//!
//! [`Processor::process`]: crate::Processor::process

/// Storage for one table of channel slices, kept between cycles.
pub struct SliceTable {
    storage: Vec<&'static mut [f32]>,
}

impl SliceTable {
    /// A table that holds up to `channels` slices without allocating.
    pub fn with_capacity(channels: usize) -> Self {
        SliceTable {
            storage: Vec::with_capacity(channels),
        }
    }

    /// An empty table borrowing this storage.
    pub fn take<'a>(&mut self) -> Vec<&'a mut [f32]> {
        recycle(std::mem::take(&mut self.storage))
    }

    /// Returns a table's storage for the next cycle.
    pub fn put_back(&mut self, table: Vec<&mut [f32]>) {
        self.storage = recycle(table);
    }
}

/// Reuses an emptied vector's allocation for a different slice lifetime.
fn recycle<'b>(mut v: Vec<&mut [f32]>) -> Vec<&'b mut [f32]> {
    v.clear();
    let mut v = std::mem::ManuallyDrop::new(v);
    // SAFETY: the vector is empty and both element types differ only in
    // lifetime, so size, alignment and allocation are identical.
    unsafe { Vec::from_raw_parts(v.as_mut_ptr().cast(), 0, v.capacity()) }
}

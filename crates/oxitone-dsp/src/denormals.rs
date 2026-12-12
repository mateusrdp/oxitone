//! Flush-to-zero / denormals-are-zero for the real-time thread.
//!
//! Decaying IIR state produces subnormal numbers after the input goes
//! silent, and subnormal arithmetic is up to ~100× slower on x86. Setting the
//! FTZ/DAZ bits once on the audio thread removes that cliff for both f32 and
//! f64 SSE/AVX arithmetic.

/// Enables flush-to-zero and denormals-are-zero on the calling thread.
/// Cheap and idempotent, so it can run at the start of every callback.
#[inline]
pub fn enable_flush_to_zero() {
    #[cfg(target_arch = "x86_64")]
    {
        const FTZ: u32 = 1 << 15;
        const DAZ: u32 = 1 << 6;
        let mut csr: u32 = 0;
        // SAFETY: MXCSR access only changes this thread's float behaviour.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack, preserves_flags));
        }
        if csr & (FTZ | DAZ) != FTZ | DAZ {
            csr |= FTZ | DAZ;
            // SAFETY: as above.
            unsafe {
                std::arch::asm!("ldmxcsr [{}]", in(reg) &csr, options(nostack, preserves_flags));
            }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        const FZ: u64 = 1 << 24;
        let mut fpcr: u64;
        // SAFETY: FPCR access only changes this thread's float behaviour.
        unsafe {
            std::arch::asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags));
        }
        if fpcr & FZ == 0 {
            fpcr |= FZ;
            // SAFETY: as above.
            unsafe {
                std::arch::asm!("msr fpcr, {}", in(reg) fpcr, options(nomem, nostack, preserves_flags));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn subnormals_flush_to_zero() {
        std::thread::spawn(|| {
            enable_flush_to_zero();
            let tiny = std::hint::black_box(f32::MIN_POSITIVE);
            assert_eq!(tiny * std::hint::black_box(0.5), 0.0);
        })
        .join()
        .unwrap();
    }
}

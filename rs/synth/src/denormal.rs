//! Flush-to-zero / denormals-are-zero scope guard.
//!
//! Recursive filters, resonators and envelopes decay toward zero and, without FTZ/DAZ,
//! their states eventually become subnormal floats, which are 10-100x slower on most
//! x86 CPUs. Rendering inside a [`DenormalGuard`] sets FTZ+DAZ (x86_64 MXCSR) or FZ
//! (aarch64 FPCR) and restores the previous mode on drop. Only values below the smallest
//! normal number (|x| < 1.2e-38 for f32, 2.2e-308 for f64) are affected. Other targets
//! (e.g. wasm) are unchanged.

/// Sets flush-to-zero for the current thread until dropped.
pub struct DenormalGuard {
    #[allow(dead_code)]
    old: usize,
}

#[cfg(target_arch = "x86_64")]
const X86_FTZ_DAZ: u32 = 0x8040; // bit 15 FTZ, bit 6 DAZ

impl DenormalGuard {
    #[inline]
    pub fn new() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            let mut old: u32 = 0;
            // SAFETY: stmxcsr/ldmxcsr only touch the SSE control register of this thread.
            // FTZ and DAZ exist on every x86_64 CPU.
            unsafe {
                core::arch::asm!("stmxcsr [{}]", in(reg) &mut old, options(nostack, preserves_flags));
                let new = old | X86_FTZ_DAZ;
                if new != old {
                    core::arch::asm!("ldmxcsr [{}]", in(reg) &new, options(nostack, preserves_flags, readonly));
                }
            }
            Self { old: old as usize }
        }
        #[cfg(target_arch = "aarch64")]
        {
            let old: u64;
            // SAFETY: FPCR.FZ (bit 24) only changes subnormal handling of this thread.
            unsafe {
                core::arch::asm!("mrs {}, fpcr", out(reg) old, options(nomem, nostack, preserves_flags));
                let new = old | (1 << 24);
                if new != old {
                    core::arch::asm!("msr fpcr, {}", in(reg) new, options(nomem, nostack, preserves_flags));
                }
            }
            Self { old: old as usize }
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            Self { old: 0 }
        }
    }
}

impl Default for DenormalGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DenormalGuard {
    #[inline]
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            let old = self.old as u32;
            if old & X86_FTZ_DAZ != X86_FTZ_DAZ {
                core::arch::asm!("ldmxcsr [{}]", in(reg) &old, options(nostack, preserves_flags, readonly));
            }
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            let old = self.old as u64;
            if old & (1 << 24) == 0 {
                core::arch::asm!("msr fpcr, {}", in(reg) old, options(nomem, nostack, preserves_flags));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DenormalGuard;
    #[test]
    fn flushes_inside_and_restores_after() {
        let tiny = std::hint::black_box(1e-30f32);
        let scale = std::hint::black_box(1e-10f32);
        assert!(tiny * scale != 0.0, "subnormal results are kept by default");
        {
            let _g = DenormalGuard::new();
            let r = std::hint::black_box(tiny) * std::hint::black_box(scale);
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            assert_eq!(r, 0.0);
            let _ = r;
            {
                let _nested = DenormalGuard::new();
            }
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            assert_eq!(
                std::hint::black_box(tiny) * std::hint::black_box(scale),
                0.0
            );
        }
        assert!(std::hint::black_box(tiny) * std::hint::black_box(scale) != 0.0);
    }
}

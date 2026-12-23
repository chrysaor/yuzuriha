//! Independent result checks for the reviewed compute.ts recurrence only.
#[derive(Clone, Copy)]
pub enum Check {
    Reference(u32),
    Timed(u32),
    Affine { scale: u64, offset: u64 },
}

const MODULUS: u64 = 1_000_003;

impl Check {
    pub fn affine(rounds: u32) -> Self {
        // After i steps the result is (scale * input + offset) mod MODULUS.
        // Start with the identity and compose one step at a time.
        let (mut scale, mut offset) = (1, 0);
        for i in 0..rounds {
            scale = scale * 31 % MODULUS;
            offset = (offset * 31 + u64::from(i)) % MODULUS;
        }
        Self::Affine { scale, offset }
    }

    pub fn timed(self) -> bool {
        !matches!(self, Self::Reference(_))
    }

    pub fn expected(self, input: u32) -> u32 {
        match self {
            Self::Reference(rounds) | Self::Timed(rounds) => {
                (0..rounds).fold(input, |v, i| (v * 31 + i) % 1_000_003)
            }
            Self::Affine { scale, offset } => {
                ((scale * u64::from(input) + offset) % MODULUS) as u32
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_iterative_check_across_trace_and_modulus_boundaries() {
        for rounds in [64, 2048, 8192] {
            let reference = Check::Timed(rounds);
            let fast = Check::affine(rounds);
            for value in (0..960_000).step_by(997).chain([
                1, 59_999, 60_000, 959_999, 1_000_002, 1_000_003, 1_000_004, 54_059_999,
            ]) {
                assert_eq!(fast.expected(value), reference.expected(value));
            }
        }
    }
}

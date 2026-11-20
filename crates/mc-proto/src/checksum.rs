//! The checksum lyra's cloud channel appends to every packet.
//!
//! It is plain Adler-32: two running sums modulo 65521, with `a` seeded to 1 and
//! the result laid out as `(b << 16) | a`. The vendor's own client computes it
//! the same way, so a packet built here verifies there and vice versa.

/// Adler-32 modulus.
const MOD_ADLER: u32 = 65_521;

/// Computes Adler-32 over `input`.
#[must_use]
pub fn adler32(input: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    // Chunking keeps the sums from overflowing before the modulo; 5552 is the
    // largest run that is safe for 32-bit arithmetic.
    for chunk in input.chunks(5552) {
        for byte in chunk {
            a += u32::from(*byte);
            b += a;
        }
        a %= MOD_ADLER;
        b %= MOD_ADLER;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical Adler-32 test vectors.
    #[test]
    fn known_vectors() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"a"), 0x0062_0062);
        assert_eq!(adler32(b"abc"), 0x024D_0127);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn handles_input_longer_than_one_chunk() {
        let data = vec![0xFF_u8; 10_000];
        // Must not panic and must match an incremental computation.
        let mut a: u64 = 1;
        let mut b: u64 = 0;
        for byte in &data {
            a = (a + u64::from(*byte)) % u64::from(MOD_ADLER);
            b = (b + a) % u64::from(MOD_ADLER);
        }
        let expected = (u32::try_from(b).expect("fits") << 16) | u32::try_from(a).expect("fits");
        assert_eq!(adler32(&data), expected);
    }
}

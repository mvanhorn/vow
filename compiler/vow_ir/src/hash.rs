/// Vow's string hash mixes UTF-8 bytes in order, then the byte length.
pub(crate) fn string(bytes: &[u8], seed: i64) -> i64 {
    const PRIME: i64 = 1_099_511_628_211;
    let mut state = seed;
    for &byte in bytes {
        state = (state ^ i64::from(byte)).wrapping_mul(PRIME);
    }
    (state ^ bytes.len() as i64).wrapping_mul(PRIME)
}

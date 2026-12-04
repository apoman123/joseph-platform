// SPDX-License-Identifier: AGPL-3.0-only
//! UUIDv7 event and trace identifiers, matching the Python `ids.uuid7` format.

use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Per-process counter that keeps identifiers unique within a millisecond.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns random bits chosen once per process, so restarts never reuse IDs.
fn process_seed() -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    *SEED.get_or_init(|| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.finish()
    })
}

/// Returns a version 7 UUID whose time prefix is the UTC epoch `now_ms`.
///
/// The 74 random bits combine a per-process seed with a counter, which keeps
/// identifiers unique in this process and unpredictable across restarts.
pub fn uuid7(now_ms: u64) -> String {
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(process_seed() ^ count);
    let noise = hasher.finish();
    let time = now_ms & 0xFFFF_FFFF_FFFF;
    let rand_a = (count & 0x0FFF) as u16;
    let rand_b = noise & 0x3FFF_FFFF_FFFF_FFFF;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        time >> 16,
        time & 0xFFFF,
        0x7000 | rand_a,
        0x8000 | (rand_b >> 48) as u16,
        rand_b & 0xFFFF_FFFF_FFFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the version and variant nibbles, the time prefix and uniqueness.
    #[test]
    fn formats_unique_version_seven_ids() {
        let first = uuid7(1_795_277_410_000);
        let second = uuid7(1_795_277_410_000);
        assert_ne!(first, second);
        assert_eq!(first.len(), 36);
        assert_eq!(&first[14..15], "7");
        assert!(matches!(&first[19..20], "8" | "9" | "a" | "b"));
        let high = u64::from_str_radix(&first[..8], 16).unwrap();
        let low = u64::from_str_radix(&first[9..13], 16).unwrap();
        assert_eq!(high << 16 | low, 1_795_277_410_000);
    }
}

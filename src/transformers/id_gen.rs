//! Random id generator for Responses API outputs.
//!
//! Uses CSPRNG (rand::thread_rng) to avoid leaking wall-clock or
//! a global request counter across responses.

use rand::RngCore;

/// Returns a 24-hex-char random id (12 bytes of entropy).
pub fn random_id() -> String {
    let mut buf = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut buf);
    use std::fmt::Write;
    buf.iter().fold(String::with_capacity(24), |mut s, b| {
        write!(s, "{:02x}", b).unwrap();
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn random_id_unique_and_correct_length() {
        let ids: HashSet<String> = (0..1000).map(|_| random_id()).collect();
        assert_eq!(ids.len(), 1000, "all 1000 ids must be unique");
        for id in &ids {
            assert_eq!(id.len(), 24, "each id must be 24 hex chars, got: {id}");
            assert!(
                id.chars().all(|c| c.is_ascii_hexdigit()),
                "id must be hex: {id}"
            );
        }
    }
}

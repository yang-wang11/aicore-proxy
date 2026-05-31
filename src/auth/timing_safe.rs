use subtle::ConstantTimeEq;

/// Constant-time equality for API keys. Returns `true` only when bytes match
/// AND lengths match. Uses `subtle::ConstantTimeEq` to avoid early-exit timing
/// leaks on byte mismatch.
pub fn keys_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// Find a matching key in the pool with constant time *per comparison*.
/// We still iterate sequentially — leaking the count of valid keys is
/// acceptable; leaking which byte differed is not.
pub fn pool_contains(pool_keys: impl Iterator<Item = impl AsRef<str>>, candidate: &str) -> bool {
    let mut found = false;
    for k in pool_keys {
        // Always run the compare even after a hit to keep timing flat.
        if keys_equal(k.as_ref(), candidate) {
            found = true;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_strings_match() {
        assert!(keys_equal("sk-foo", "sk-foo"));
    }

    #[test]
    fn differing_strings_do_not_match() {
        assert!(!keys_equal("sk-foo", "sk-bar"));
    }

    #[test]
    fn different_lengths_do_not_match() {
        assert!(!keys_equal("short", "muchlonger"));
    }

    #[test]
    fn pool_lookup_works() {
        let keys = ["sk-a", "sk-b", "sk-c"];
        assert!(pool_contains(keys.iter(), "sk-b"));
        assert!(!pool_contains(keys.iter(), "sk-x"));
    }
}

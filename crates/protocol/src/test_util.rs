//! Deterministic keys and ids for tests, named by short strings.
//!
//! `pk` and `id` keep the order of their names: `pk("a") < pk("b")` and
//! `id("p1") < id("p2")`, so tests that depend on key or id order read as before.

pub use crate::{BlobHash, Id, Pubkey, Signature};

/// A valid public key whose bytes start with `name` (at most 28 bytes).
pub fn pk(name: &str) -> Pubkey {
    let name = name.as_bytes();
    assert!(name.len() <= 28, "test key name too long");
    let mut bytes = [0u8; 32];
    bytes[..name.len()].copy_from_slice(name);
    // About half of all 32-byte strings are curve points.
    for counter in 0u32.. {
        bytes[28..].copy_from_slice(&counter.to_be_bytes());
        if let Ok(key) = Pubkey::try_from(bytes) {
            return key;
        }
    }
    unreachable!()
}

/// The id whose bytes are `name` padded with zeros (at most 16 bytes).
pub fn id(name: &str) -> Id {
    let name = name.as_bytes();
    assert!(name.len() <= Id::LEN, "test id name too long");
    let mut bytes = [0u8; Id::LEN];
    bytes[..name.len()].copy_from_slice(name);
    Id::from(bytes)
}

/// A placeholder signature for rows that storage does not verify.
pub fn sig() -> Signature {
    Signature::default()
}

/// The public key of the secret key `[seed; 32]`.
pub fn seeded_pk(seed: u8) -> Pubkey {
    Pubkey::from(iroh::SecretKey::from_bytes(&[seed; 32]).public())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_their_order() {
        assert!(pk("a") < pk("b"));
        assert!(pk("peer_a") < pk("peer_b"));
        assert!(id("p1") < id("p2"));
        assert!(id("p1") < id("p10"));
        assert_eq!(pk("me"), pk("me"));
    }
}

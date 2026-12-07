//! The encoding of everything peers send each other (stream frames, requests, responses,
//! gossip messages) and of the byte strings that signatures and post ids cover: postcard.
//!
//! Postcard writes struct fields in declaration order without names, and enum variants
//! by their index, so the order of fields and variants is part of the protocol. The
//! discovery server's HTTP API is JSON and does not use this module.

use serde::Serialize;
use serde::de::DeserializeOwned;

pub use postcard::Error as WireError;

/// Encode `value`.
pub fn to_wire<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, WireError> {
    postcard::to_stdvec(value)
}

/// Decode a `T` that fills all of `bytes`. Bytes after the value are an error, so one
/// value has one encoding.
pub fn from_wire<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WireError> {
    let (value, rest) = postcard::take_from_bytes(bytes)?;
    if !rest.is_empty() {
        return Err(WireError::DeserializeBadEncoding);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_bytes_are_refused() {
        let mut bytes = to_wire(&(7u64, "seven")).unwrap();
        assert_eq!(
            from_wire::<(u64, String)>(&bytes).unwrap(),
            (7, "seven".into())
        );
        bytes.push(0);
        assert!(from_wire::<(u64, String)>(&bytes).is_err());
        assert!(from_wire::<(u64, String)>(&bytes[..2]).is_err());
    }
}

//! Keys, ids, signatures and blob hashes.
//!
//! Each type is written as lowercase hex by `Display` and read only from that form by
//! `FromStr`, so a value has one string form and string equality is value equality. On
//! the wire (postcard) a value is its raw bytes; in JSON and in SQLite (with the `sqlx`
//! feature) it is the hex string.

use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::ser::{SerializeTuple, Serializer};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Number of hex digits `fmt_short` writes.
const SHORT_HEX_LEN: usize = 8;

/// Error of parsing a key, id, signature or hash from a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

/// Parse exactly `2 * N` lowercase hex digits.
fn parse_hex<const N: usize>(what: &str, s: &str) -> Result<[u8; N], ParseError> {
    if s.len() != 2 * N {
        return Err(ParseError(format!(
            "invalid {what}: {} hex digits, expected {}",
            s.len(),
            2 * N
        )));
    }
    if !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(ParseError(format!("invalid {what}: not lowercase hex")));
    }
    let mut bytes = [0u8; N];
    hex::decode_to_slice(s, &mut bytes).map_err(|e| ParseError(format!("invalid {what}: {e}")))?;
    Ok(bytes)
}

fn serialize_array<S: Serializer, const N: usize>(
    bytes: &[u8; N],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut tuple = serializer.serialize_tuple(N)?;
    for byte in bytes {
        tuple.serialize_element(byte)?;
    }
    tuple.end()
}

fn deserialize_array<'de, D: Deserializer<'de>, const N: usize>(
    deserializer: D,
) -> Result<[u8; N], D::Error> {
    struct ArrayVisitor<const N: usize>;

    impl<'de, const N: usize> Visitor<'de> for ArrayVisitor<N> {
        type Value = [u8; N];

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{N} bytes")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<[u8; N], A::Error> {
            let mut bytes = [0u8; N];
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(i, &self))?;
            }
            Ok(bytes)
        }
    }

    deserializer.deserialize_tuple(N, ArrayVisitor::<N>)
}

/// A value written as its hex string in human-readable formats and as raw bytes otherwise.
fn serialize_hex_or_bytes<S: Serializer, T: fmt::Display, const N: usize>(
    value: &T,
    bytes: &[u8; N],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() {
        serializer.collect_str(value)
    } else {
        serialize_array(bytes, serializer)
    }
}

/// Implements `Display`, `Debug`, `fmt_short`, serde and (with the `sqlx` feature) SQLite
/// TEXT for a type with `as_bytes(&self) -> &[u8; N]`, `FromStr` and `TryFrom<[u8; N]>`.
macro_rules! hex_type_impls {
    ($name:ident, $len:expr) => {
        impl $name {
            /// The first hex digits, for logs and labels.
            pub fn fmt_short(&self) -> String {
                let mut hex = self.to_string();
                hex.truncate(SHORT_HEX_LEN);
                hex
            }
        }

        impl PartialEq<&$name> for $name {
            fn eq(&self, other: &&$name) -> bool {
                self == *other
            }
        }

        impl PartialEq<$name> for &$name {
            fn eq(&self, other: &$name) -> bool {
                *self == other
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&hex::encode(self.as_bytes()))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serialize_hex_or_bytes(self, self.as_bytes(), serializer)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                if deserializer.is_human_readable() {
                    let s = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                    s.parse().map_err(de::Error::custom)
                } else {
                    let bytes = deserialize_array::<D, $len>(deserializer)?;
                    $name::try_from(bytes).map_err(de::Error::custom)
                }
            }
        }

        #[cfg(feature = "sqlx")]
        impl sqlx::Type<sqlx::Sqlite> for $name {
            fn type_info() -> sqlx::sqlite::SqliteTypeInfo {
                <String as sqlx::Type<sqlx::Sqlite>>::type_info()
            }

            fn compatible(ty: &sqlx::sqlite::SqliteTypeInfo) -> bool {
                <String as sqlx::Type<sqlx::Sqlite>>::compatible(ty)
            }
        }

        #[cfg(feature = "sqlx")]
        impl sqlx::Encode<'_, sqlx::Sqlite> for $name {
            fn encode_by_ref(
                &self,
                buf: &mut <sqlx::Sqlite as sqlx::Database>::ArgumentBuffer,
            ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
                <String as sqlx::Encode<sqlx::Sqlite>>::encode(self.to_string(), buf)
            }
        }

        #[cfg(feature = "sqlx")]
        impl<'r> sqlx::Decode<'r, sqlx::Sqlite> for $name {
            fn decode(
                value: <sqlx::Sqlite as sqlx::Database>::ValueRef<'r>,
            ) -> Result<Self, sqlx::error::BoxDynError> {
                let s = <&str as sqlx::Decode<sqlx::Sqlite>>::decode(value)?;
                Ok(s.parse()?)
            }
        }
    };
}

/// Implements a newtype over `[u8; N]` that every byte string is a valid value of.
macro_rules! byte_array_type {
    ($(#[$doc:meta])* $name:ident, $len:expr, $what:expr) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; $len]);

        impl $name {
            pub const LEN: usize = $len;

            pub const fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }

            pub const fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }

        impl Default for $name {
            /// All zero bytes: a placeholder until the value is computed.
            fn default() -> Self {
                Self([0; $len])
            }
        }

        impl From<[u8; $len]> for $name {
            fn from(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }
        }

        impl FromStr for $name {
            type Err = ParseError;

            fn from_str(s: &str) -> Result<Self, ParseError> {
                parse_hex::<$len>($what, s).map(Self)
            }
        }

        hex_type_impls!($name, $len);
    };
}

byte_array_type!(
    /// Id of a post, interaction, direct message, stage or call: 16 bytes. Post ids are
    /// derived from the post; the others are random.
    Id,
    16,
    "id"
);

byte_array_type!(
    /// An Ed25519 signature.
    Signature,
    64,
    "signature"
);

byte_array_type!(
    /// The BLAKE3 hash of a blob.
    BlobHash,
    32,
    "blob hash"
);

impl Id {
    /// A random id.
    pub fn random() -> Self {
        let mut bytes = [0u8; Self::LEN];
        getrandom::fill(&mut bytes).expect("the system random number generator is available");
        Self(bytes)
    }
}

impl From<iroh::Signature> for Signature {
    fn from(signature: iroh::Signature) -> Self {
        Self(signature.to_bytes())
    }
}

impl From<&Signature> for iroh::Signature {
    fn from(signature: &Signature) -> Self {
        iroh::Signature::from_bytes(&signature.0)
    }
}

/// An Ed25519 public key: a user's master key or a device's transport key (NodeId).
/// Only keys whose bytes decode to a curve point are values of this type.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pubkey(iroh::PublicKey);

impl Pubkey {
    pub const LEN: usize = 32;

    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }

    /// The key as iroh's type, for verifying and dialing.
    pub fn key(&self) -> &iroh::PublicKey {
        &self.0
    }

    /// Verify that `signature` over `message` was made by this key.
    pub fn verify(&self, message: &[u8], signature: &Signature) -> bool {
        self.0.verify(message, &signature.into()).is_ok()
    }
}

impl From<iroh::PublicKey> for Pubkey {
    fn from(key: iroh::PublicKey) -> Self {
        Self(key)
    }
}

impl From<&iroh::PublicKey> for Pubkey {
    fn from(key: &iroh::PublicKey) -> Self {
        Self(*key)
    }
}

impl From<Pubkey> for iroh::PublicKey {
    fn from(key: Pubkey) -> Self {
        key.0
    }
}

impl From<&Pubkey> for iroh::PublicKey {
    fn from(key: &Pubkey) -> Self {
        key.0
    }
}

impl TryFrom<[u8; 32]> for Pubkey {
    type Error = ParseError;

    fn try_from(bytes: [u8; 32]) -> Result<Self, ParseError> {
        iroh::PublicKey::from_bytes(&bytes)
            .map(Self)
            .map_err(|_| ParseError("invalid public key: not a curve point".to_string()))
    }
}

impl FromStr for Pubkey {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        Self::try_from(parse_hex::<32>("public key", s)?)
    }
}

hex_type_impls!(Pubkey, 32);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{from_wire, to_wire};

    fn key(seed: u8) -> Pubkey {
        iroh::SecretKey::from_bytes(&[seed; 32]).public().into()
    }

    #[test]
    fn wire_form_is_the_raw_bytes() {
        let id = Id::from_bytes([7; 16]);
        assert_eq!(to_wire(&id).unwrap(), vec![7; 16]);
        assert_eq!(from_wire::<Id>(&[7; 16]).unwrap(), id);
        let pubkey = key(1);
        assert_eq!(to_wire(&pubkey).unwrap(), pubkey.as_bytes().to_vec());
        assert_eq!(from_wire::<Pubkey>(pubkey.as_bytes()).unwrap(), pubkey);
        let signature = Signature::from_bytes([9; 64]);
        assert_eq!(to_wire(&signature).unwrap().len(), 64);
        assert_eq!(
            from_wire::<Signature>(&to_wire(&signature).unwrap()).unwrap(),
            signature
        );
    }

    #[test]
    fn json_form_is_the_hex_string() {
        let pubkey = key(1);
        let json = serde_json::to_string(&pubkey).unwrap();
        assert_eq!(json, format!("\"{pubkey}\""));
        assert_eq!(serde_json::from_str::<Pubkey>(&json).unwrap(), pubkey);
        let id: Id = "000102030405060708090a0b0c0d0e0f".parse().unwrap();
        assert_eq!(
            serde_json::to_string(&id).unwrap(),
            "\"000102030405060708090a0b0c0d0e0f\""
        );
    }

    #[test]
    fn only_lowercase_hex_of_the_exact_length_parses() {
        assert!("000102030405060708090a0b0c0d0e0f".parse::<Id>().is_ok());
        assert!("000102030405060708090A0B0C0D0E0F".parse::<Id>().is_err());
        assert!("000102030405060708090a0b0c0d0e".parse::<Id>().is_err());
        assert!("zz0102030405060708090a0b0c0d0e0f".parse::<Id>().is_err());
        let pubkey = key(1);
        assert!(pubkey.to_string().to_uppercase().parse::<Pubkey>().is_err());
        // iroh also reads 52-character base32; this type does not.
        assert!("a".repeat(52).parse::<Pubkey>().is_err());
    }

    #[test]
    fn a_non_point_is_not_a_key() {
        // About half of all y-coordinates do not decompress to a curve point.
        let bytes = (0..=255u8)
            .map(|y| {
                let mut bytes = [0u8; 32];
                bytes[0] = y;
                bytes
            })
            .find(|bytes| iroh::PublicKey::from_bytes(bytes).is_err())
            .expect("a y-coordinate off the curve");
        assert!(Pubkey::try_from(bytes).is_err());
        assert!(from_wire::<Pubkey>(&bytes).is_err());
        assert!(hex::encode(bytes).parse::<Pubkey>().is_err());
    }

    #[test]
    fn order_is_the_order_of_the_hex_strings() {
        let a = Signature::from_bytes([0x0f; 64]);
        let b = Signature::from_bytes([0x10; 64]);
        assert!(a < b);
        assert!(a.to_string() < b.to_string());
    }

    #[test]
    fn signatures_verify_through_the_newtypes() {
        let secret = iroh::SecretKey::from_bytes(&[3; 32]);
        let pubkey = Pubkey::from(secret.public());
        let signature = Signature::from(secret.sign(b"message"));
        assert!(pubkey.verify(b"message", &signature));
        assert!(!pubkey.verify(b"other", &signature));
    }
}

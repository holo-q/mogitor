//! Stable identity for worktrees and repos.
//!
//! `WtId`/`RepoId` are 8-byte truncations of `Blake3(canonical_path_bytes)`.
//! Cheap to compare, stable across runs, friendly in JSONL as 16-char hex.
//!
//! Construction does **not** canonicalize the path — that would be I/O.
//! Canonicalize at the call site (in `mogitor-watch`) before constructing.

use core::fmt;
use core::str::FromStr;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! id_newtype {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u64);

        impl $name {
            /// Hash the path bytes. Caller is responsible for canonicalization.
            pub fn from_path(path: &Path) -> Self {
                let bytes = path.as_os_str().as_encoded_bytes();
                Self::from_bytes(bytes)
            }

            /// Hash arbitrary bytes (e.g. for tests, or for a logical id).
            pub fn from_bytes(bytes: &[u8]) -> Self {
                let h = blake3::hash(bytes);
                let mut buf = [0u8; 8];
                buf.copy_from_slice(&h.as_bytes()[..8]);
                Self(u64::from_be_bytes(buf))
            }

            /// Raw u64 view. Avoid using as a stable wire format — the hex form is the wire format.
            pub fn raw(self) -> u64 {
                self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:016x})", stringify!($name), self.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{:016x}", self.0)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                if s.len() != 16 {
                    return Err(IdParseError::Length(s.len()));
                }
                let v = u64::from_str_radix(s, 16).map_err(|_| IdParseError::NotHex)?;
                Ok(Self(v))
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
                ser.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
                let s = <&str>::deserialize(de)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

id_newtype!(WtId,   "Stable identity for a worktree.");
id_newtype!(RepoId, "Stable identity for a repository (the directory containing the common gitdir).");

#[derive(Debug)]
pub enum IdParseError {
    Length(usize),
    NotHex,
}

impl fmt::Display for IdParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdParseError::Length(n) => write!(f, "id must be 16 hex chars, got {n}"),
            IdParseError::NotHex => write!(f, "id must be lowercase hex"),
        }
    }
}

impl core::error::Error for IdParseError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_round_trip() {
        let id = WtId::from_path(Path::new("/home/me/repo"));
        let s = id.to_string();
        assert_eq!(s.len(), 16);
        let parsed: WtId = s.parse().unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn distinct_paths_distinct_ids() {
        let a = WtId::from_path(Path::new("/a"));
        let b = WtId::from_path(Path::new("/b"));
        assert_ne!(a, b);
    }

    #[test]
    fn rejects_bad_input() {
        assert!("zz".parse::<WtId>().is_err());
        assert!("0123456789abcdefg".parse::<WtId>().is_err());
    }
}

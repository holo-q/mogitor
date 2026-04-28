//! Git object hash. Validated as 40-char (SHA-1) or 64-char (SHA-256) lowercase hex.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Sha(String);

impl Sha {
    /// Construct from a string, validating it as lowercase git-hex.
    pub fn new(s: impl Into<String>) -> Result<Self, ShaParseError> {
        let s = s.into();
        Self::validate(&s)?;
        Ok(Self(s))
    }

    /// First 7 chars — convenient for display.
    pub fn short(&self) -> &str {
        &self.0[..7.min(self.0.len())]
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn validate(s: &str) -> Result<(), ShaParseError> {
        match s.len() {
            40 | 64 => {}
            n => return Err(ShaParseError::Length(n)),
        }
        if !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(ShaParseError::NotHex);
        }
        Ok(())
    }
}

impl fmt::Debug for Sha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha({})", self.short())
    }
}

impl fmt::Display for Sha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Sha {
    type Err = ShaParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s.to_owned())
    }
}

impl Serialize for Sha {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sha {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let s = String::deserialize(de)?;
        Sha::new(s).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaParseError {
    Length(usize),
    NotHex,
}

impl fmt::Display for ShaParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShaParseError::Length(n) => write!(f, "sha must be 40 or 64 hex chars, got {n}"),
            ShaParseError::NotHex    => write!(f, "sha must be lowercase hex"),
        }
    }
}

impl core::error::Error for ShaParseError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_sha1() {
        let s = Sha::new("abcdef0123456789abcdef0123456789abcdef01").unwrap();
        assert_eq!(s.short(), "abcdef0");
    }

    #[test]
    fn accepts_sha256() {
        Sha::new("a".repeat(64)).unwrap();
    }

    #[test]
    fn rejects_uppercase() {
        assert!(Sha::new("ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_string()).is_err());
    }

    #[test]
    fn rejects_wrong_length() {
        assert!(Sha::new("abc").is_err());
    }
}

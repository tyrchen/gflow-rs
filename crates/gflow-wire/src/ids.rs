//! Validated identifiers Flow hands out (hyphenated UUIDs).

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// An identifier that is not a hyphenated UUID.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{kind} must be a hyphenated UUID, got {len} bytes")]
pub struct IdError {
    kind: &'static str,
    len: usize,
}

/// Whether `s` is a hyphenated UUID (`8-4-4-4-12` hex digits), the form Flow uses for ids.
///
/// ```
/// assert!(gflow_wire::is_uuid("11111111-1111-4111-8111-111111111111"));
/// assert!(!gflow_wire::is_uuid("11111111111141118111111111111111"));
/// ```
#[must_use]
pub fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// The id as Flow writes it.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = IdError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                if is_uuid(s) {
                    Ok(Self(s.to_ascii_lowercase()))
                } else {
                    Err(IdError { kind: $kind, len: s.len() })
                }
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;

            fn try_from(s: String) -> Result<Self, Self::Error> {
                s.parse()
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

uuid_id!(
    /// A Flow project id.
    ProjectId,
    "project id"
);
uuid_id!(
    /// A media id (one image or clip inside a project).
    MediaId,
    "media id"
);
uuid_id!(
    /// A workflow id: the generation that produced a media item; status polls key on it.
    WorkflowId,
    "workflow id"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_accept_and_lowercase_hyphenated_uuid() {
        let id: ProjectId = "AAAAAAAA-1111-4111-8111-111111111111"
            .parse()
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(id.as_str(), "aaaaaaaa-1111-4111-8111-111111111111");
    }

    #[test]
    fn test_should_reject_non_uuid() {
        assert!("../etc/passwd".parse::<MediaId>().is_err());
        assert!(
            "11111111-1111-4111-8111-11111111111g"
                .parse::<MediaId>()
                .is_err()
        );
    }
}

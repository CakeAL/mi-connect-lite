//! Trust levels carried in lyra frames and service registrations.
//!
//! The vendor stack logs the numeric level with a name every time a channel is
//! registered or a frame is sent:
//!
//! ```text
//! ChannelImpl::RegisterChannelListener:125 service_name=com.aios.osbot:assistantFile,
//!     options=Server {trust_level=16,...}
//! ConnectionAuthRemote::SendRawData:395 send to device=1A2B3C4D,
//!     frame: trust_level=16, has_sync=1(data.len=2219,0), has_auth=1, has_ack=0
//! ```
//!
//! Observed values and the names the log pairs them with:
//!
//! | value | logged name | confidence |
//! | ----- | ----------- | ---------- |
//! | 10 | `same account` | confirmed |
//! | 16 | *(none logged)* | inferred as a peer-bound trust |
//! | 28 | `shared` | confirmed |
//! | 30 | `every one` | confirmed |
//!
//! Value 16 is the level this Mac's services are registered at and the level the
//! frames to the phone carry, so it is the common case; its exact semantics are
//! still inferred, which is why it is named [`TrustLevel::Peer`] rather than
//! after a guess at its definition.

/// How much a peer is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrustLevel {
    /// Same Xiaomi account (`trust_level=10`). Logged as `same account`.
    SameAccount,
    /// A peer bound to this device (`trust_level=16`).
    Peer,
    /// A device in the same sharing group (`trust_level=28`). Logged as `shared`.
    Shared,
    /// Any device that can reach us (`trust_level=30`). Logged as `every one`.
    Everyone,
    /// A value this build does not classify.
    Other(u8),
}

impl TrustLevel {
    /// Classifies a raw level byte.
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            10 => Self::SameAccount,
            16 => Self::Peer,
            28 => Self::Shared,
            30 => Self::Everyone,
            other => Self::Other(other),
        }
    }

    /// The raw byte this level is encoded as.
    #[must_use]
    pub const fn to_raw(self) -> u8 {
        match self {
            Self::SameAccount => 10,
            Self::Peer => 16,
            Self::Shared => 28,
            Self::Everyone => 30,
            Self::Other(other) => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_values_round_trip() {
        for raw in [10_u8, 16, 28, 30, 0, 1, 42, 255] {
            assert_eq!(TrustLevel::from_raw(raw).to_raw(), raw);
        }
    }

    #[test]
    fn named_levels_are_classified() {
        assert_eq!(TrustLevel::from_raw(10), TrustLevel::SameAccount);
        assert_eq!(TrustLevel::from_raw(16), TrustLevel::Peer);
        assert_eq!(TrustLevel::from_raw(28), TrustLevel::Shared);
        assert_eq!(TrustLevel::from_raw(30), TrustLevel::Everyone);
        assert_eq!(TrustLevel::from_raw(7), TrustLevel::Other(7));
    }

    #[test]
    fn levels_are_ordered_by_permissiveness() {
        assert!(TrustLevel::SameAccount < TrustLevel::Peer);
        assert!(TrustLevel::Peer < TrustLevel::Shared);
        assert!(TrustLevel::Shared < TrustLevel::Everyone);
    }
}

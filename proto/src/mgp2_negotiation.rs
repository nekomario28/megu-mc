// SPDX-License-Identifier: LGPL-3.0-or-later

//! Gate P4: Sans-IO `MGP2` opt-in protocol negotiation, fail-closed Pure Vanilla 767 fallback,
//! and bounded untrusted-input frame verification.
//!
//! Pure Vanilla 1.21.1 (Protocol 767) is always the default transport. `MGP2` channels activate
//! ONLY when both peers explicitly advertise support via `minecraft:register`, local policy
//! allows `MGP2`, schema versions match exactly, and every received frame satisfies strict
//! magic, version, CRC32, size, and per-second rate budgets. Any malformed, truncated,
//! oversized, unknown-version, or policy-disallowed frame fails closed to Pure Vanilla 767
//! (or disconnects on repeated budget violation) without ever panicking.

use megu_core::wire_envelope::{decode_envelope, encode_envelope, EnvelopeError, EnvelopeSpec};

/// Canonical opt-in `MGP2` channel identifiers (all default OFF).
pub const MGP2_CHANNEL_CHUNK_DIFF: &str = "megu:chunk_diff_v2";
pub const MGP2_CHANNEL_LOD_DELTA: &str = "megu:lod_delta_v2";
pub const MGP2_CHANNEL_KINETIC: &str = "megu:kinetic_v2";
pub const MGP2_CHANNEL_SUBWORLD: &str = "megu:subworld_v2";
pub const MGP2_CHANNEL_PACK_CAS: &str = "megu:pack_cas_v1";

pub const MGP2_ALL_CHANNELS: &[&str] = &[
    MGP2_CHANNEL_CHUNK_DIFF,
    MGP2_CHANNEL_LOD_DELTA,
    MGP2_CHANNEL_KINETIC,
    MGP2_CHANNEL_SUBWORLD,
    MGP2_CHANNEL_PACK_CAS,
];

/// Wire envelope specification for `MGP2` capability handshake payloads.
pub const MGP2_HELLO_SPEC: EnvelopeSpec = EnvelopeSpec {
    magic: *b"MGP2",
    schema_version: 1,
    max_payload_bytes: 4096,
};

/// Hard ceiling on `minecraft:register` channel list entries accepted from an untrusted peer.
pub const MAX_REGISTER_CHANNELS: usize = 64;
/// Hard ceiling on a single channel identifier byte length.
pub const MAX_CHANNEL_NAME_BYTES: usize = 128;
/// Default max `MGP2` control frames per second from an untrusted peer before fail-closed drop.
pub const DEFAULT_MAX_FRAMES_PER_SEC: u32 = 256;

/// Negotiated feature bitmask (zero = Pure Vanilla 767).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Mgp2Features(pub u8);

impl Mgp2Features {
    pub const NONE: Self = Self(0);
    pub const CHUNK_DIFF: u8 = 1 << 0;
    pub const LOD_DELTA: u8 = 1 << 1;
    pub const KINETIC: u8 = 1 << 2;
    pub const SUBWORLD: u8 = 1 << 3;
    pub const PACK_CAS: u8 = 1 << 4;
    pub const ALL: Self = Self(
        Self::CHUNK_DIFF | Self::LOD_DELTA | Self::KINETIC | Self::SUBWORLD | Self::PACK_CAS,
    );

    #[inline]
    pub const fn is_pure_vanilla(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[inline]
    pub const fn contains(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }
}

/// Local operator policy governing `MGP2` opt-in negotiation (default OFF = Pure Vanilla 767).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Mgp2Policy {
    pub enabled: bool,
    pub allowed_features: Mgp2Features,
    pub protocol_version: u16,
    pub max_frames_per_sec: u32,
}

impl Default for Mgp2Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed_features: Mgp2Features::NONE,
            protocol_version: MGP2_HELLO_SPEC.schema_version,
            max_frames_per_sec: DEFAULT_MAX_FRAMES_PER_SEC,
        }
    }
}

/// Outcome of negotiating `MGP2` against an untrusted peer's `minecraft:register` + hello payload.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NegotiationOutcome {
    /// Fail-closed fallback to 100% Pure Vanilla 767 (zero custom frames emitted).
    PureVanilla767 { reason: FallbackReason },
    /// Mutual opt-in negotiated subset of features.
    Active {
        features: Mgp2Features,
        version: u16,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    LocalPolicyDisabled,
    PeerDidNotAdvertise,
    RegisterListInvalidOrOversized,
    HelloEnvelopeInvalid,
    VersionMismatch,
    EmptyFeatureIntersection,
    RateBudgetExceeded,
}

/// Parse a NUL-separated `minecraft:register` payload from an untrusted peer into `Mgp2Features`.
/// Rejects oversized lists, non-ASCII/control chars, or overly long names (fail-closed).
pub fn parse_register_channels(raw: &[u8]) -> Result<Mgp2Features, FallbackReason> {
    if raw.is_empty() {
        return Ok(Mgp2Features::NONE);
    }
    if raw.len() > MAX_REGISTER_CHANNELS * (MAX_CHANNEL_NAME_BYTES + 1) {
        return Err(FallbackReason::RegisterListInvalidOrOversized);
    }
    let mut mask: u8 = 0;
    let mut count: usize = 0;
    for part in raw.split(|&b| b == 0) {
        if part.is_empty() {
            continue;
        }
        count += 1;
        if count > MAX_REGISTER_CHANNELS || part.len() > MAX_CHANNEL_NAME_BYTES {
            return Err(FallbackReason::RegisterListInvalidOrOversized);
        }
        if !part
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'_' | b'-' | b'/' | b'.'))
        {
            return Err(FallbackReason::RegisterListInvalidOrOversized);
        }
        let Ok(name) = core::str::from_utf8(part) else {
            return Err(FallbackReason::RegisterListInvalidOrOversized);
        };
        match name {
            MGP2_CHANNEL_CHUNK_DIFF => mask |= Mgp2Features::CHUNK_DIFF,
            MGP2_CHANNEL_LOD_DELTA => mask |= Mgp2Features::LOD_DELTA,
            MGP2_CHANNEL_KINETIC => mask |= Mgp2Features::KINETIC,
            MGP2_CHANNEL_SUBWORLD => mask |= Mgp2Features::SUBWORLD,
            MGP2_CHANNEL_PACK_CAS => mask |= Mgp2Features::PACK_CAS,
            _ => {}
        }
    }
    Ok(Mgp2Features(mask))
}

/// Encode a bounded `MGP2` hello payload wrapped in canonical `WireEnvelope` (magic + ver + len + CRC32).
pub fn encode_mgp2_hello(version: u16, features: Mgp2Features, worldgen_epoch_hash: [u8; 8]) -> Result<Vec<u8>, EnvelopeError> {
    let mut payload = Vec::with_capacity(11);
    payload.extend_from_slice(&version.to_be_bytes());
    payload.push(features.0);
    payload.extend_from_slice(&worldgen_epoch_hash);
    encode_envelope(MGP2_HELLO_SPEC, &payload)
}

/// Decode and validate an untrusted `MGP2` hello frame.
pub fn decode_mgp2_hello(frame: &[u8]) -> Result<(u16, Mgp2Features, [u8; 8]), FallbackReason> {
    let payload = decode_envelope(MGP2_HELLO_SPEC, frame).map_err(|_| FallbackReason::HelloEnvelopeInvalid)?;
    if payload.len() != 11 {
        return Err(FallbackReason::HelloEnvelopeInvalid);
    }
    let version = u16::from_be_bytes([payload[0], payload[1]]);
    let raw_bits = payload[2];
    // Reject reserved/unknown high feature bits fail-closed
    if (raw_bits & !Mgp2Features::ALL.0) != 0 {
        return Err(FallbackReason::HelloEnvelopeInvalid);
    }
    let mut epoch_hash = [0u8; 8];
    epoch_hash.copy_from_slice(&payload[3..11]);
    Ok((version, Mgp2Features(raw_bits), epoch_hash))
}

/// Negotiate `MGP2` from local policy, peer `minecraft:register` bytes, and optional peer hello frame.
/// Always fails closed to `NegotiationOutcome::PureVanilla767`.
pub fn negotiate_mgp2(
    policy: Mgp2Policy,
    peer_register_raw: &[u8],
    peer_hello_frame: Option<&[u8]>,
    local_epoch_hash: [u8; 8],
    frames_in_window: u32,
) -> NegotiationOutcome {
    if !policy.enabled || policy.allowed_features.is_pure_vanilla() {
        return NegotiationOutcome::PureVanilla767 {
            reason: FallbackReason::LocalPolicyDisabled,
        };
    }
    if frames_in_window >= policy.max_frames_per_sec {
        return NegotiationOutcome::PureVanilla767 {
            reason: FallbackReason::RateBudgetExceeded,
        };
    }
    let reg_features = match parse_register_channels(peer_register_raw) {
        Ok(f) => f,
        Err(reason) => return NegotiationOutcome::PureVanilla767 { reason },
    };
    if reg_features.is_pure_vanilla() {
        return NegotiationOutcome::PureVanilla767 {
            reason: FallbackReason::PeerDidNotAdvertise,
        };
    }
    let Some(hello_bytes) = peer_hello_frame else {
        return NegotiationOutcome::PureVanilla767 {
            reason: FallbackReason::PeerDidNotAdvertise,
        };
    };
    let (peer_ver, hello_features, peer_epoch) = match decode_mgp2_hello(hello_bytes) {
        Ok(v) => v,
        Err(reason) => return NegotiationOutcome::PureVanilla767 { reason },
    };
    if peer_ver != policy.protocol_version {
        return NegotiationOutcome::PureVanilla767 {
            reason: FallbackReason::VersionMismatch,
        };
    }
    // Chunk diff requires exact worldgen_epoch hash match; strip CHUNK_DIFF if mismatched
    let mut effective = policy
        .allowed_features
        .intersect(reg_features)
        .intersect(hello_features);
    if peer_epoch != local_epoch_hash {
        effective = Mgp2Features(effective.0 & !Mgp2Features::CHUNK_DIFF);
    }
    if effective.is_pure_vanilla() {
        return NegotiationOutcome::PureVanilla767 {
            reason: FallbackReason::EmptyFeatureIntersection,
        };
    }
    NegotiationOutcome::Active {
        features: effective,
        version: peer_ver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt_in_policy() -> Mgp2Policy {
        Mgp2Policy {
            enabled: true,
            allowed_features: Mgp2Features::ALL,
            protocol_version: 1,
            max_frames_per_sec: DEFAULT_MAX_FRAMES_PER_SEC,
        }
    }

    #[test]
    fn default_policy_is_strict_pure_vanilla_767() {
        let reg = b"megu:chunk_diff_v2\0megu:lod_delta_v2";
        let hello = encode_mgp2_hello(1, Mgp2Features::ALL, [1; 8]).unwrap();
        let out = negotiate_mgp2(Mgp2Policy::default(), reg, Some(&hello), [1; 8], 0);
        assert_eq!(
            out,
            NegotiationOutcome::PureVanilla767 {
                reason: FallbackReason::LocalPolicyDisabled
            }
        );
    }

    #[test]
    fn vanilla_peer_without_mgp2_channels_falls_back_cleanly() {
        let reg = b"minecraft:brand\0fabric:registry/sync";
        let out = negotiate_mgp2(opt_in_policy(), reg, None, [7; 8], 0);
        assert_eq!(
            out,
            NegotiationOutcome::PureVanilla767 {
                reason: FallbackReason::PeerDidNotAdvertise
            }
        );
    }

    #[test]
    fn mutual_opt_in_and_epoch_mismatch_strips_chunk_diff_safely() {
        let reg = b"megu:chunk_diff_v2\0megu:kinetic_v2";
        let hello = encode_mgp2_hello(1, Mgp2Features::ALL, [9; 8]).unwrap();
        // Matching epoch -> both active
        assert_eq!(
            negotiate_mgp2(opt_in_policy(), reg, Some(&hello), [9; 8], 0),
            NegotiationOutcome::Active {
                features: Mgp2Features(Mgp2Features::CHUNK_DIFF | Mgp2Features::KINETIC),
                version: 1,
            }
        );
        // Mismatched epoch -> CHUNK_DIFF stripped fail-closed, KINETIC kept
        assert_eq!(
            negotiate_mgp2(opt_in_policy(), reg, Some(&hello), [8; 8], 0),
            NegotiationOutcome::Active {
                features: Mgp2Features(Mgp2Features::KINETIC),
                version: 1,
            }
        );
    }

    #[test]
    fn version_mismatch_and_rate_budget_fail_closed() {
        let reg = b"megu:chunk_diff_v2";
        let bad_ver = encode_mgp2_hello(99, Mgp2Features::ALL, [1; 8]).unwrap();
        assert_eq!(
            negotiate_mgp2(opt_in_policy(), reg, Some(&bad_ver), [1; 8], 0),
            NegotiationOutcome::PureVanilla767 {
                reason: FallbackReason::VersionMismatch
            }
        );
        let ok_hello = encode_mgp2_hello(1, Mgp2Features::ALL, [1; 8]).unwrap();
        assert_eq!(
            negotiate_mgp2(opt_in_policy(), reg, Some(&ok_hello), [1; 8], DEFAULT_MAX_FRAMES_PER_SEC),
            NegotiationOutcome::PureVanilla767 {
                reason: FallbackReason::RateBudgetExceeded
            }
        );
    }

    #[test]
    fn deterministic_untrusted_input_fuzz_never_panics_and_fails_closed() {
        let pol = opt_in_policy();
        let valid_reg = b"megu:chunk_diff_v2";
        let valid_hello = encode_mgp2_hello(1, Mgp2Features::ALL, [3; 8]).unwrap();

        // 1. Every truncation of valid hello fails closed
        for cut in 0..valid_hello.len() {
            assert_eq!(
                negotiate_mgp2(pol, valid_reg, Some(&valid_hello[..cut]), [3; 8], 0),
                NegotiationOutcome::PureVanilla767 {
                    reason: FallbackReason::HelloEnvelopeInvalid
                }
            );
        }
        // 2. Every single-bit flip in valid hello fails closed (CRC32 / magic / payload bounds)
        for byte_idx in 0..valid_hello.len() {
            let mut mutated = valid_hello.clone();
            mutated[byte_idx] ^= 0x01;
            let res = negotiate_mgp2(pol, valid_reg, Some(&mutated), [3; 8], 0);
            assert!(
                matches!(res, NegotiationOutcome::PureVanilla767 { .. }),
                "bit-flip at byte {byte_idx} unexpectedly negotiated: {res:?}"
            );
        }
        // 3. Oversized register list (>64 channels) & control-byte injection fail closed
        let mut huge_reg = Vec::new();
        for i in 0..(MAX_REGISTER_CHANNELS + 5) {
            huge_reg.extend_from_slice(format!("megu:c{i}\0").as_bytes());
        }
        assert_eq!(
            negotiate_mgp2(pol, &huge_reg, Some(&valid_hello), [3; 8], 0),
            NegotiationOutcome::PureVanilla767 {
                reason: FallbackReason::RegisterListInvalidOrOversized
            }
        );
        assert_eq!(
            negotiate_mgp2(pol, b"megu:chunk_diff_v2\nBAD", Some(&valid_hello), [3; 8], 0),
            NegotiationOutcome::PureVanilla767 {
                reason: FallbackReason::RegisterListInvalidOrOversized
            }
        );
        // 4. 512 deterministic PRNG garbage frames never panic and always fail closed
        let mut state: u64 = 0x5EED_CAFE_BABE_1211;
        for iter in 0..512usize {
            let len = (iter * 17) % 128;
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                buf.push((state >> 56) as u8);
            }
            let _ = parse_register_channels(&buf);
            let res = negotiate_mgp2(pol, valid_reg, Some(&buf), [3; 8], 0);
            assert!(matches!(res, NegotiationOutcome::PureVanilla767 { .. }));
        }
    }
}

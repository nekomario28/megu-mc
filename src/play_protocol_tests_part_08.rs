// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod serverbound_interact_tests {
    use super::*;

    fn frame(target: i32, action: i64, payload: &[u8]) -> Vec<u8> {
        let mut p = Vec::new();
        write_varint(&mut p, i64::from(target));
        write_varint(&mut p, action);
        p.extend_from_slice(payload);
        p
    }

    /// Action ordinals come from `ahd$b.<clinit>` (`iconst_3`, fields a/b/c):
    /// 0 INTERACT, 1 ATTACK, 2 INTERACT_AT, each followed by the packet's one
    /// trailing `usingSecondaryAction` byte.
    #[test]
    fn interact_hand_and_secondary_action_decode_in_jar_order() {
        let mut payload = Vec::new();
        write_varint(&mut payload, 1); // hand: off hand
        payload.push(1); // usingSecondaryAction
        assert_eq!(
            decode_serverbound_interact(&frame(42, 0, &payload)),
            Some(ServerboundInteract::Interact {
                target: 42,
                hand: 1,
                using_secondary_action: true,
            })
        );

        assert_eq!(
            decode_serverbound_interact(&frame(42, 1, &[1])),
            Some(ServerboundInteract::Attack {
                target: 42,
                using_secondary_action: true,
            })
        );
    }

    /// `ahd$e`: three `f32` hit-point components, then the hand VarInt, then the
    /// one trailing byte. This is the payload the old `sl.get(12..)` skip threw
    /// away.
    #[test]
    fn interact_at_carries_the_hit_point_and_hand() {
        let mut payload = Vec::new();
        for value in [1.5f32, 64.25, -3.0] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        write_varint(&mut payload, 0); // hand: main hand
        payload.push(0);
        assert_eq!(
            decode_serverbound_interact(&frame(7, 2, &payload)),
            Some(ServerboundInteract::InteractAt {
                target: 7,
                at: [1.5, 64.25, -3.0],
                hand: 0,
                using_secondary_action: false,
            })
        );
        // Byte-for-byte agreement with the client's `encode_interact_at`
        // (entityId, action, x, y, z, hand, sneaking): `client-app/src/protocol.rs`
        // writes exactly this, so the two ends cannot disagree about the packet.
        let mut client = Vec::new();
        write_varint(&mut client, 7);
        write_varint(&mut client, 2);
        client.extend_from_slice(&1.5f32.to_be_bytes());
        client.extend_from_slice(&64.25f32.to_be_bytes());
        client.extend_from_slice(&(-3.0f32).to_be_bytes());
        write_varint(&mut client, 0);
        client.push(0);
        assert_eq!(frame(7, 2, &payload), client);
    }

    #[test]
    fn interact_rejects_unrepresentable_frames() {
        // Unknown action ordinal (`ahd$b` has three values).
        assert_eq!(decode_serverbound_interact(&frame(1, 3, &[0])), None);
        // Hand outside `InteractionHand`.
        assert_eq!(decode_serverbound_interact(&frame(1, 0, &[2, 0])), None);
        // Truncated hit point.
        let mut short = Vec::new();
        short.extend_from_slice(&1.0f32.to_be_bytes());
        assert_eq!(decode_serverbound_interact(&frame(1, 2, &short)), None);
        // Missing trailing `usingSecondaryAction`.
        let mut no_flag = Vec::new();
        for value in [0.0f32, 0.0, 0.0] {
            no_flag.extend_from_slice(&value.to_be_bytes());
        }
        write_varint(&mut no_flag, 0);
        assert_eq!(decode_serverbound_interact(&frame(1, 2, &no_flag)), None);
        // Trailing bytes after the flag.
        let mut extra = Vec::new();
        write_varint(&mut extra, 0);
        extra.extend_from_slice(&[0, 0]);
        assert_eq!(decode_serverbound_interact(&frame(1, 0, &extra)), None);
        // Empty frame.
        assert_eq!(decode_serverbound_interact(&[]), None);
    }
}


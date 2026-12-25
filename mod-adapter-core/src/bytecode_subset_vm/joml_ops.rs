// SPDX-License-Identifier: LGPL-3.0-or-later
//! `JomlMathOp` resolution and stack effects for the bounded pure JOML matrix/vector math.

use super::*;

impl JomlMathOp {
    pub(super) fn stack_effect(self) -> (usize, i32) {
        match self {
            Self::AbsF
            | Self::AbsI
            | Self::SinF
            | Self::CosF
            | Self::TanF
            | Self::AsinF
            | Self::AcosF
            | Self::SafeAsinF
            | Self::SafeAcosF
            | Self::SqrtF
            | Self::InvSqrtF
            | Self::FloorF
            | Self::CeilF
            | Self::RoundF
            | Self::RoundHalfDownF
            | Self::RoundHalfEvenF
            | Self::RoundHalfUpF
            | Self::ToRadiansF
            | Self::SignumF
            | Self::SignumI
            | Self::IsFiniteF
            | Self::AbsEqualsOneF => (1, 0),
            Self::AbsD
            | Self::SinD
            | Self::CosD
            | Self::TanD
            | Self::AsinD
            | Self::AcosD
            | Self::SafeAsinD
            | Self::SafeAcosD
            | Self::SqrtD
            | Self::InvSqrtD
            | Self::FloorD
            | Self::CeilD
            | Self::RoundD
            | Self::ToRadiansD
            | Self::ToDegreesD
            | Self::ExpD
            | Self::SignumD => (2, 0),
            Self::RoundHalfDownD
            | Self::RoundHalfEvenD
            | Self::RoundHalfUpD
            | Self::SignumJ
            | Self::IsFiniteD
            | Self::AbsEqualsOneD
            | Self::MinF
            | Self::MinI
            | Self::MaxF
            | Self::MaxI
            | Self::CosFromSinF
            | Self::Atan2F
            | Self::RoundUsingF => (2, -1),
            Self::RoundUsingD
            | Self::ClampF
            | Self::ClampI
            | Self::FmaF
            | Self::LerpF => (3, -2),
            Self::MinD | Self::MaxD | Self::CosFromSinD | Self::Atan2D => (4, -2),
            Self::ClampD | Self::FmaD | Self::LerpD => (6, -4),
        }
    }

    pub(super) fn elem_effect(self) -> (usize, i32) {
        match self {
            Self::MinF
            | Self::MinD
            | Self::MinI
            | Self::MaxF
            | Self::MaxD
            | Self::MaxI
            | Self::CosFromSinF
            | Self::CosFromSinD
            | Self::Atan2F
            | Self::Atan2D
            | Self::RoundUsingF
            | Self::RoundUsingD => (2, -1),
            Self::ClampF
            | Self::ClampD
            | Self::ClampI
            | Self::FmaF
            | Self::FmaD
            | Self::LerpF
            | Self::LerpD => (3, -2),
            _ => (1, 0),
        }
    }
}

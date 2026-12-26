// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla `NoteBlockInstrument` codec shared by the server host and the
//! pure redstone engine.

/// Vanilla `NoteBlockInstrument` (1.21.1 `dud`), in the pinned `instrument`
/// state-property order: the 16 tunable instruments, six mob heads, then
/// `custom_head` for player heads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteBlockInstrument {
    Harp,
    Basedrum,
    Snare,
    Hat,
    Bass,
    Flute,
    Bell,
    Guitar,
    Chime,
    Xylophone,
    IronXylophone,
    CowBell,
    Didgeridoo,
    Bit,
    Banjo,
    Pling,
    Zombie,
    Skeleton,
    Creeper,
    Dragon,
    WitherSkeleton,
    Piglin,
    CustomHead,
}

impl NoteBlockInstrument {
    /// `note_block[instrument=...]` state value.
    pub fn state_name(self) -> &'static str {
        match self {
            NoteBlockInstrument::Harp => "harp",
            NoteBlockInstrument::Basedrum => "basedrum",
            NoteBlockInstrument::Snare => "snare",
            NoteBlockInstrument::Hat => "hat",
            NoteBlockInstrument::Bass => "bass",
            NoteBlockInstrument::Flute => "flute",
            NoteBlockInstrument::Bell => "bell",
            NoteBlockInstrument::Guitar => "guitar",
            NoteBlockInstrument::Chime => "chime",
            NoteBlockInstrument::Xylophone => "xylophone",
            NoteBlockInstrument::IronXylophone => "iron_xylophone",
            NoteBlockInstrument::CowBell => "cow_bell",
            NoteBlockInstrument::Didgeridoo => "didgeridoo",
            NoteBlockInstrument::Bit => "bit",
            NoteBlockInstrument::Banjo => "banjo",
            NoteBlockInstrument::Pling => "pling",
            NoteBlockInstrument::Zombie => "zombie",
            NoteBlockInstrument::Skeleton => "skeleton",
            NoteBlockInstrument::Creeper => "creeper",
            NoteBlockInstrument::Dragon => "dragon",
            NoteBlockInstrument::WitherSkeleton => "wither_skeleton",
            NoteBlockInstrument::Piglin => "piglin",
            NoteBlockInstrument::CustomHead => "custom_head",
        }
    }

    /// Every instrument, in vanilla's declaration order. The enum's own members: the
    /// per-block membership lives in `assets/block_behaviour_facts_1211.json`, this is
    /// only the name <-> variant codec `state_name` is the other half of.
    const ALL: [NoteBlockInstrument; 23] = [
        NoteBlockInstrument::Harp,
        NoteBlockInstrument::Basedrum,
        NoteBlockInstrument::Snare,
        NoteBlockInstrument::Hat,
        NoteBlockInstrument::Bass,
        NoteBlockInstrument::Flute,
        NoteBlockInstrument::Bell,
        NoteBlockInstrument::Guitar,
        NoteBlockInstrument::Chime,
        NoteBlockInstrument::Xylophone,
        NoteBlockInstrument::IronXylophone,
        NoteBlockInstrument::CowBell,
        NoteBlockInstrument::Didgeridoo,
        NoteBlockInstrument::Bit,
        NoteBlockInstrument::Banjo,
        NoteBlockInstrument::Pling,
        NoteBlockInstrument::Zombie,
        NoteBlockInstrument::Skeleton,
        NoteBlockInstrument::Creeper,
        NoteBlockInstrument::Dragon,
        NoteBlockInstrument::WitherSkeleton,
        NoteBlockInstrument::Piglin,
        NoteBlockInstrument::CustomHead,
    ];

    /// The inverse of [`Self::state_name`], matching vanilla's serialized enum names.
    pub fn from_state_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|instrument| instrument.state_name() == name)
    }

    /// `NoteBlockInstrument.worksAboveNoteBlock()`: head instruments play the
    /// skull's ambient sound from the mob head sitting on the note block; the
    /// note block itself does not play a pitched note for them.
    pub fn works_above_note_block(self) -> bool {
        matches!(
            self,
            NoteBlockInstrument::Zombie
                | NoteBlockInstrument::Skeleton
                | NoteBlockInstrument::Creeper
                | NoteBlockInstrument::Dragon
                | NoteBlockInstrument::WitherSkeleton
                | NoteBlockInstrument::Piglin
                | NoteBlockInstrument::CustomHead
        )
    }

    /// `NoteBlockInstrument.isTunable()`: the sixteen player-tunable
    /// instruments — exactly the non-head instruments.
    pub fn is_tunable(self) -> bool {
        !self.works_above_note_block()
    }
}

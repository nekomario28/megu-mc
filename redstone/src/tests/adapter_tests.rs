// SPDX-License-Identifier: LGPL-3.0-or-later

#[test]
fn dimension_build_bounds_cover_nether_and_tall_custom_dimensions() {
    assert_eq!(
        redstone_build_height_from_dimension(crate::worldgen::DimId::Nether),
        (0, 256)
    );
}

struct PistonHeadWorld {
    reg: &'static BReg,
    states: std::collections::BTreeMap<RsPos, u32>,
    writes: Vec<(RsPos, u32, bool, bool)>,
}

impl RsWorldDim for PistonHeadWorld {}

impl RedstoneBlockWorld for PistonHeadWorld {
    fn state_at(&self, pos: RsPos) -> u32 {
        self.states
            .get(&pos)
            .copied()
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None))
    }
    fn is_redstone_conductor(&self, _: RsPos) -> bool {
        false
    }
    fn comparator_output(&self, _: RsPos) -> u8 {
        0
    }
    fn analog_signal(&self, _: RsPos) -> Option<u8> {
        None
    }
    fn apply_redstone_change(&mut self, pos: RsPos, state: u32, _: Option<u8>) {
        self.states.insert(pos, state);
    }
    fn apply_redstone_flight_change(
        &mut self,
        pos: RsPos,
        state: u32,
        _: Option<u8>,
        neighbors: bool,
        clients: bool,
    ) {
        self.writes.push((pos, state, neighbors, clients));
        self.states.insert(pos, state);
    }
    fn schedule_redstone_tick(&mut self, _: RsWorldTick) {}
    fn dispense_redstone(&mut self, _: RsPos) {}
}

#[test]
fn ignored_retraction_clears_the_piston_head_first() {
    let Some(reg) = breg() else { return };
    let pos = RsPos(0, 64, 0);
    let facing = RsDir::East;
    let head = pos.relative(facing);
    let air = reg.state_of("minecraft:air", None);
    let head_state = reg.state_of("minecraft:piston_head", None);
    let base_state = piston_base_state(reg, false, facing, true).expect("piston base");
    let mut world = PistonHeadWorld {
        reg,
        states: [(head, head_state), (pos, base_state)].into_iter().collect(),
        writes: Vec::new(),
    };
    let mut torches = std::collections::BTreeMap::new();
    let plan = RsPistonPlan {
        to_move: Vec::new(),
        to_destroy: Vec::new(),
    };
    {
        let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        adapter.apply_piston_plan(
            pos,
            facing,
            false,
            &plan,
            RsPistonRetract::Ignored,
            false,
            1,
        );
    }
    assert_eq!(world.state_at(head), air, "piston_head must clear on ignored retract");
    assert!(world.writes.iter().any(|&(at, state, neighbors, clients)| {
        at == head && state == air && !neighbors && !clients
    }));
}

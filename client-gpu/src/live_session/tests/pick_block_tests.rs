// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::pick_block_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

fn table() -> &'static megu_proto::ProtocolTable {
    static TABLE: OnceLock<megu_proto::ProtocolTable> = OnceLock::new();
    TABLE.get_or_init(megu_proto::ProtocolTable::v767_builtin)
}

fn item_id(name: &str) -> i32 {
    let id = table()
        .registry("minecraft:item")
        .and_then(|items| items.id(name))
        .unwrap_or_else(|| panic!("{name} is a protocol-767 item"));
    i32::try_from(id).expect("item ids fit i32")
}

fn session(game_mode: i32) -> (LiveSession, Receiver<WorkerCommand>) {
    let (_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(64);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.player_entity_id = Some(11);
    live.game_mode = game_mode;
    live.hud.game_mode = game_mode;
    (live, rx)
}

fn stack(item_id: i32, count: i32) -> ItemStackComponents {
    ItemStackComponents {
        count,
        item_id,
        added: Vec::new(),
        removed: Vec::new(),
    }
}

#[test]
fn clone_item_follows_the_vanilla_block_overrides() {
    for (block, item) in [
        ("minecraft:stone", "minecraft:stone"),
        ("minecraft:oak_planks", "minecraft:oak_planks"),
        // `WallTorchBlock`: the standing block is what the player gets.
        ("minecraft:wall_torch", "minecraft:torch"),
        ("minecraft:soul_wall_torch", "minecraft:soul_torch"),
        ("minecraft:oak_wall_sign", "minecraft:oak_sign"),
        (
            "minecraft:oak_wall_hanging_sign",
            "minecraft:oak_hanging_sign",
        ),
        ("minecraft:black_wall_banner", "minecraft:black_banner"),
        // `RedStoneWireBlock` / `TripWireBlock` clone their placing item.
        ("minecraft:redstone_wire", "minecraft:redstone"),
        ("minecraft:tripwire", "minecraft:string"),
        // `CropBlock#getCloneItemStack` → `getBaseSeedId()`.
        ("minecraft:wheat", "minecraft:wheat_seeds"),
        ("minecraft:carrots", "minecraft:carrot"),
        ("minecraft:potatoes", "minecraft:potato"),
        ("minecraft:beetroots", "minecraft:beetroot_seeds"),
    ] {
        assert_eq!(
            clone_item_for_block(table(), block),
            Some(item_id(item)),
            "{block} clones {item}"
        );
    }
    // A block with no item is a vanilla no-op pick, not an invented stack.
    for block in ["minecraft:water", "minecraft:lava", "minecraft:fire"] {
        assert_eq!(clone_item_for_block(table(), block), None, "{block}");
    }
}

#[test]
fn clone_item_follows_the_vanilla_entity_pick_results() {
    for (entity, item) in [
        // `LivingEntity#getPickResult` → the mob's spawn egg.
        ("minecraft:zombie", "minecraft:zombie_spawn_egg"),
        ("minecraft:cow", "minecraft:cow_spawn_egg"),
        // Entities that are also items.
        ("minecraft:painting", "minecraft:painting"),
        ("minecraft:item_frame", "minecraft:item_frame"),
        ("minecraft:glow_item_frame", "minecraft:glow_item_frame"),
        ("minecraft:armor_stand", "minecraft:armor_stand"),
        ("minecraft:end_crystal", "minecraft:end_crystal"),
        // `AbstractMinecart` subtypes.
        ("minecraft:minecart", "minecraft:minecart"),
        ("minecraft:chest_minecart", "minecraft:chest_minecart"),
        ("minecraft:hopper_minecart", "minecraft:hopper_minecart"),
        // `Boat#getPickResult` for the default `OAK` variant.
        ("minecraft:boat", "minecraft:oak_boat"),
        ("minecraft:chest_boat", "minecraft:oak_chest_boat"),
        // `LeashFenceKnotEntity#getPickResult`.
        ("minecraft:leash_knot", "minecraft:lead"),
    ] {
        assert_eq!(
            clone_item_for_entity(table(), entity),
            Some(item_id(item)),
            "{entity} clones {item}"
        );
    }
    assert_eq!(
        clone_item_for_entity(table(), "minecraft:lightning_bolt"),
        None
    );
}

#[test]
fn survival_pick_selects_asks_and_stops() {
    let (mut live, rx) = session(0);
    let sword = item_id("minecraft:iron_sword");
    live.player_inventory.insert(38, stack(sword, 1));

    assert!(live.pick_item(sword));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::SetCarriedItem { slot: 2 })
    ));

    let dirt = item_id("minecraft:dirt");
    live.player_inventory.insert(12, stack(dirt, 64));
    assert!(live.pick_item(dirt));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::PickItem { slot: 12 })
    ));

    // Not owned: survival has no creative-create arm.
    assert!(!live.pick_item(item_id("minecraft:diamond")));
    assert!(rx.try_recv().is_err());
    // The wire encodes "no stack" as item id 0, which is never a pick.
    assert!(!live.pick_item(0));
}

#[test]
fn creative_pick_swaps_then_creates() {
    let (mut live, rx) = session(GAME_MODE_CREATIVE);
    live.hud.selected_slot = 3;
    let diamond = item_id("minecraft:diamond");
    live.player_inventory.insert(20, stack(diamond, 5));

    assert!(live.pick_item(diamond));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::CreativeModeSlot {
            slot: 39,
            item_id: id,
            count: 5,
        }) if id == diamond
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::CreativeModeSlot {
            slot: 20,
            item_id: 0,
            count: 0,
        })
    ));

    // Slot 36 is the one free hotbar slot: creative creates there.
    let emerald = item_id("minecraft:emerald");
    for slot in 36..=44 {
        if slot != 36 {
            live.player_inventory.insert(slot, stack(diamond, 1));
        }
    }
    assert!(live.pick_item(emerald));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::SetCarriedItem { slot: 0 })
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::CreativeModeSlot {
            slot: 36,
            item_id: id,
            count: 1,
        }) if id == emerald
    ));

    // Every hotbar slot occupied: overwrite the selected one (36 + 0, since
    // picking emerald selected hotbar slot 0).
    live.player_inventory.insert(36, stack(diamond, 1));
    assert!(live.pick_item(item_id("minecraft:gold_ingot")));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::CreativeModeSlot { slot: 36, .. })
    ));
}

#[test]
fn ctrl_pick_queries_block_entity_nbt_once() {
    let (mut live, rx) = session(GAME_MODE_CREATIVE);
    assert!(live.query_block_entity_tag([3, 64, -2]));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::BlockEntityTagQuery {
            transaction_id: 1,
            pos: [3, 64, -2],
        })
    ));
    // The reply has not arrived yet: the pick carries no NBT and the join
    // slot is consumed, so a second take cannot invent one.
    assert_eq!(live.take_picked_block_entity_tag([3, 64, -2]), None);
    assert_eq!(live.take_picked_block_entity_tag([3, 64, -2]), None);

    // A server answer keyed by the issued transaction id is what the pick
    // reads back, and only for the position that asked.
    assert!(live.query_block_entity_tag([3, 64, -2]));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::BlockEntityTagQuery {
            transaction_id: 2,
            ..
        })
    ));
    live.world.tag_query_responses.push_back((
        2,
        Some(NbtValue::String("{\"id\":\"minecraft:chest\"}".to_owned())),
    ));
    assert_eq!(
        live.take_picked_block_entity_tag([3, 64, -2]),
        Some(NbtValue::String("{\"id\":\"minecraft:chest\"}".to_owned()))
    );
    assert_eq!(live.take_picked_block_entity_tag([3, 64, -2]), None);
    assert_eq!(live.take_picked_block_entity_tag([0, 0, 0]), None);
}

#[test]
fn adventure_can_attack_while_spectator_cannot() {
    for (mode, expected) in [
        (0, true),
        (GAME_MODE_CREATIVE, true),
        (GAME_MODE_ADVENTURE, true),
        (GAME_MODE_SPECTATOR, false),
    ] {
        let (live, _rx) = session(mode);
        assert_eq!(live.game_mode, mode);
        assert_eq!(live.can_attack(), expected, "game mode {mode} can_attack");
        assert_eq!(live.is_spectator(), mode == GAME_MODE_SPECTATOR);
    }
    assert_eq!(GAME_MODE_ADVENTURE, 2);
    assert_eq!(GAME_MODE_SPECTATOR, 3);
}

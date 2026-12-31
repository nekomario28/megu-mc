// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_part_08.rs ===

/// `StructureBlockEntity.saveStructure`: capture blocks in `[pos+offset .. pos+offset+size)`
/// (skipping `minecraft:structure_void`), serialize Vanilla 1.21.1 structure template NBT,
/// and write gzipped `.nbt` to `<world>/generated/<ns>/structures/<name>.nbt`.
fn structure_block_save_area(
    dim: DimId,
    pos: BlockPos,
    block: &StructureBlock,
    reg: &crate::block_registry::BReg,
) -> Result<usize, String> {
    let (ns, path) = structure_block_parse_id(&block.name)
        .ok_or_else(|| format!("invalid structure name '{}'", block.name))?;
    let (sx, sy, sz) = block.size;
    if sx <= 0 || sy <= 0 || sz <= 0 {
        return Err("empty structure size".to_owned());
    }
    let origin = (
        pos.0 + block.offset.0,
        pos.1 + block.offset.1,
        pos.2 + block.offset.2,
    );
    let be_facts = crate::block_registry::block_entity_facts();

    let mut palette_index: HashMap<u32, i32> = HashMap::new();
    let mut palette_tags: Vec<Tag> = Vec::new();
    let mut block_tags: Vec<Tag> = Vec::new();

    for dy in 0..sy {
        for dx in 0..sx {
            for dz in 0..sz {
                let (wx, wy, wz) = (origin.0 + dx, origin.1 + dy, origin.2 + dz);
                if check_modification_bounds(dim, (wx, wy, wz)).is_err() {
                    continue;
                }
                let state = block_at_dim(dim, wx, wy, wz);
                if reg.name_of(state) == "minecraft:structure_void" {
                    continue;
                }
                let p_idx = if let Some(&idx) = palette_index.get(&state) {
                    idx
                } else {
                    let idx = palette_tags.len() as i32;
                    palette_index.insert(state, idx);
                    let mut entry = BTreeMap::new();
                    entry.insert(
                        crate::nbt::NbtString::text("Name"),
                        Tag::String(crate::nbt::NbtString::text(reg.name_of(state))),
                    );
                    if let Some(props) = reg.properties_of(state) {
                        if !props.is_empty() {
                            let mut prop_map = BTreeMap::new();
                            for (k, v) in props {
                                prop_map.insert(
                                    crate::nbt::NbtString::text(&k),
                                    Tag::String(crate::nbt::NbtString::text(&v)),
                                );
                            }
                            entry.insert(
                                crate::nbt::NbtString::text("Properties"),
                                Tag::Compound(prop_map),
                            );
                        }
                    }
                    palette_tags.push(Tag::Compound(entry));
                    idx
                };

                let mut b_entry = BTreeMap::new();
                b_entry.insert(
                    crate::nbt::NbtString::text("pos"),
                    Tag::List(3, vec![Tag::Int(dx), Tag::Int(dy), Tag::Int(dz)]),
                );
                b_entry.insert(crate::nbt::NbtString::text("state"), Tag::Int(p_idx));

                let has_be = be_facts.is_some_and(|f| f.state_entry(state).is_some());
                if has_be {
                    if let Some((_, Tag::Compound(mut be_fields))) =
                        live_block_entity_snapshot((dim, wx, wy, wz))
                    {
                        be_fields.remove(&crate::nbt::NbtString::text("x"));
                        be_fields.remove(&crate::nbt::NbtString::text("y"));
                        be_fields.remove(&crate::nbt::NbtString::text("z"));
                        b_entry.insert(
                            crate::nbt::NbtString::text("nbt"),
                            Tag::Compound(be_fields),
                        );
                    }
                }
                block_tags.push(Tag::Compound(b_entry));
            }
        }
    }

    let mut root_fields = BTreeMap::new();
    root_fields.insert(
        crate::nbt::NbtString::text("DataVersion"),
        Tag::Int(megu_core::version::TargetVersion::V1_21_1.data_version()),
    );
    root_fields.insert(
        crate::nbt::NbtString::text("size"),
        Tag::List(3, vec![Tag::Int(sx), Tag::Int(sy), Tag::Int(sz)]),
    );
    root_fields.insert(
        crate::nbt::NbtString::text("palette"),
        Tag::List(if palette_tags.is_empty() { 0 } else { 10 }, palette_tags),
    );
    let saved_count = block_tags.len();
    root_fields.insert(
        crate::nbt::NbtString::text("blocks"),
        Tag::List(if block_tags.is_empty() { 0 } else { 10 }, block_tags),
    );
    root_fields.insert(crate::nbt::NbtString::text("entities"), Tag::List(0, Vec::new()));

    let raw_nbt = crate::nbt::write_named(
        &crate::nbt::NbtString::text(""),
        &Tag::Compound(root_fields),
    )
    .map_err(|e| format!("serialize structure NBT: {e}"))?;

    let gz_bytes = {
        use std::io::Write;
        let mut encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&raw_nbt)
            .map_err(|e| format!("gzip structure NBT: {e}"))?;
        encoder
            .finish()
            .map_err(|e| format!("finish gzip structure NBT: {e}"))?
    };

    let disk_path = structure_template_disk_path(&ns, &path);
    if let Some(parent) = disk_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create structure dir {}: {e}", parent.display()))?;
    }
    std::fs::write(&disk_path, &gz_bytes)
        .map_err(|e| format!("write structure file {}: {e}", disk_path.display()))?;
    Ok(saved_count)
}

/// Restore a template block's NBT compound onto a placed cell, filling `"id"` from
/// the placed block state when the template omitted it.
fn restore_template_block_nbt(
    dim: DimId,
    pos: BlockPos,
    state: u32,
    nbt: &Tag,
    reg: &crate::block_registry::BReg,
) {
    let Tag::Compound(mut fields) = nbt.clone() else {
        return;
    };
    if !fields.contains_key(&crate::nbt::NbtString::text("id")) {
        if let Some(id) = live_block_entity_id(reg.name_of(state)) {
            block_entity_put(&mut fields, "id", block_entity_string(id));
        }
    }
    let _ = restore_live_block_entity((dim, pos.0, pos.1, pos.2), &Tag::Compound(fields));
}

/// `StructureBlockEntity.loadStructure`: load from `<world>/generated/<ns>/structures/<name>.nbt`
/// first, falling back to vanilla/datapack `structure/<id>.nbt`, apply rotation/mirror/integrity,
/// place blocks at `pos + offset`, and broadcast block updates to viewers.
fn structure_block_load_area(
    dim: DimId,
    pos: BlockPos,
    block: &StructureBlock,
    reg: &crate::block_registry::BReg,
) -> Result<((i32, i32, i32), usize), String> {
    let (ns, path) = structure_block_parse_id(&block.name)
        .ok_or_else(|| format!("invalid structure name '{}'", block.name))?;
    let canonical_id = format!("{ns}:{path}");
    let disk_path = structure_template_disk_path(&ns, &path);
    let bytes = if disk_path.is_file() {
        std::fs::read(&disk_path)
            .map_err(|e| format!("read structure file {}: {e}", disk_path.display()))?
    } else {
        worldgen::Gen::dp_resource("structure", &canonical_id, "nbt")
            .ok_or_else(|| format!("no such structure template '{canonical_id}'"))?
    };

    let (_, root) = crate::nbt::read_gzip(&bytes, 16 * 1024 * 1024)
        .map_err(|e| format!("read structure NBT '{canonical_id}': {e}"))?;
    let template = crate::structure_template::Template::load(&root, reg)
        .map_err(|e| format!("load structure template '{canonical_id}': {e}"))?;
    let tpl_size = template.size;
    if template.palettes.first().is_none_or(Vec::is_empty) {
        return Ok((tpl_size, 0));
    }

    let placement = TemplatePlacement {
        rotation: structure_block_rotation(&block.rotation),
        mirror: structure_block_mirror(&block.mirror),
        integrity: block.integrity.clamp(0.0, 1.0),
        seed: block.seed,
    };
    let blocks = template
        .transformed_blocks(0, placement.mirror, placement.rotation, (0, 0, 0), (0, 0, 0))
        .map_err(|e| format!("transform structure template '{canonical_id}': {e}"))?;
    let anchor = (
        pos.0 + block.offset.0,
        pos.1 + block.offset.1,
        pos.2 + block.offset.2,
    );

    let audience = client_snapshot();
    let mut placed_updates: Vec<(BlockPos, u32)> = Vec::new();
    with_save_guard(|| {
        for info in blocks {
            if !placement.keeps(info.pos) {
                continue;
            }
            let target = (
                anchor.0 + info.pos.0,
                anchor.1 + info.pos.1,
                anchor.2 + info.pos.2,
            );
            if check_modification_bounds(dim, target).is_err() {
                continue;
            }
            if reg.name_of(info.state) == "minecraft:structure_void" {
                continue;
            }
            place_block_dim(dim, target.0, target.1, target.2, info.state);
            if let Some(nbt) = info.nbt.as_ref() {
                restore_template_block_nbt(dim, target, info.state, nbt, reg);
            }
            placed_updates.push((target, info.state));
        }
    });
    for &(target, state) in &placed_updates {
        broadcast_block_update_dim(&audience, dim, target, state);
    }
    Ok((tpl_size, placed_updates.len()))
}

/// `StructureBlockEntity.detectSize`: scan `CORNER` structure blocks with matching
/// `name` within `±80` blocks of `pos` on each axis and compute the enclosed interior
/// `(offset, size)`.
fn structure_block_scan_area(
    dim: DimId,
    pos: BlockPos,
    name: &str,
) -> Option<(BlockPos, BlockPos)> {
    if name.is_empty() {
        return None;
    }
    let corners: Vec<BlockPos> = {
        let store = unified_block_entities()
            .lock_unpoison();
        store
            .iter()
            .filter_map(|(&(c_dim, cx, cy, cz), entity)| {
                if c_dim != dim {
                    return None;
                }
                if (cx - pos.0).abs() > STRUCTURE_BLOCK_SCAN_RANGE
                    || (cy - pos.1).abs() > STRUCTURE_BLOCK_SCAN_RANGE
                    || (cz - pos.2).abs() > STRUCTURE_BLOCK_SCAN_RANGE
                {
                    return None;
                }
                let BlockEntity::StructureBlock(sb) = entity else {
                    return None;
                };
                if sb.mode == "CORNER" && sb.name == name {
                    Some((cx, cy, cz))
                } else {
                    None
                }
            })
            .collect()
    };
    if corners.len() < 2 {
        return None;
    }
    let (mut min_x, mut min_y, mut min_z) = corners[0];
    let (mut max_x, mut max_y, mut max_z) = corners[0];
    for &(cx, cy, cz) in &corners[1..] {
        min_x = min_x.min(cx);
        min_y = min_y.min(cy);
        min_z = min_z.min(cz);
        max_x = max_x.max(cx);
        max_y = max_y.max(cy);
        max_z = max_z.max(cz);
    }
    let span_x = max_x - min_x;
    let span_y = max_y - min_y;
    let span_z = max_z - min_z;
    if span_x <= 1 || span_y <= 1 || span_z <= 1 {
        return None;
    }
    let offset = (
        (min_x - pos.0 + 1).clamp(-STRUCTURE_BLOCK_MAX_OFFSET, STRUCTURE_BLOCK_MAX_OFFSET),
        (min_y - pos.1 + 1).clamp(-STRUCTURE_BLOCK_MAX_OFFSET, STRUCTURE_BLOCK_MAX_OFFSET),
        (min_z - pos.2 + 1).clamp(-STRUCTURE_BLOCK_MAX_OFFSET, STRUCTURE_BLOCK_MAX_OFFSET),
    );
    let size = (
        (span_x - 1).clamp(0, STRUCTURE_BLOCK_MAX_SIZE),
        (span_y - 1).clamp(0, STRUCTURE_BLOCK_MAX_SIZE),
        (span_z - 1).clamp(0, STRUCTURE_BLOCK_MAX_SIZE),
    );
    Some((offset, size))
}

/// `ServerGamePacketListenerImpl.handleJigsawGenerate` -> `JigsawBlockEntity.generate`:
/// reads the live `minecraft:jigsaw` block entity at `pos`, clamps `levels` to `0..=20`,
/// expands pieces from `pos + front_facing`, places them into live chunks, and broadcasts
/// `0x09` block updates to chunk viewers.
fn apply_jigsaw_generate(
    dim: DimId,
    pos: BlockPos,
    levels: i64,
    keep_jigsaws: bool,
) -> usize {
    let clamped_levels = levels.clamp(0, 20);
    jigsaw_generate_requests()
        .lock_unpoison()
        .insert((dim, pos.0, pos.1, pos.2), (clamped_levels, keep_jigsaws));

    if !block_cell_carries_block_entity(dim, pos, JIGSAW_BLOCK_ENTITY_TYPE) {
        return 0;
    }
    let Some(reg) = breg() else {
        return 0;
    };
    let Some((state, tag)) = live_block_entity_snapshot((dim, pos.0, pos.1, pos.2)) else {
        return 0;
    };
    let jigsaw = JigsawBlock::from_nbt(&tag);
    if jigsaw.pool.is_empty() || jigsaw.pool == "minecraft:empty" {
        return 0;
    }

    let front = crate::feature::jigsaw_block_front_offset(state, reg);
    let start_pos = (pos.0 + front.0, pos.1 + front.1, pos.2 + front.2);
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let seed = (tick as i64)
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(i64::from(pos.0).wrapping_mul(341_873_128_712))
        .wrapping_add(i64::from(pos.1).wrapping_mul(132_897_987_541))
        .wrapping_add(i64::from(pos.2).wrapping_mul(42_317_861))
        .wrapping_add(clamped_levels);

    let placed = match crate::feature::expand_jigsaw_block_live(
        &jigsaw.pool,
        &jigsaw.target,
        start_pos,
        clamped_levels as i32,
        keep_jigsaws,
        seed,
        dim.min_y(),
        dim.min_y() + dim.height(),
        reg,
    ) {
        Ok(blocks) => blocks,
        Err(reason) => {
            eprintln!("[spine] jigsaw generate at ({dim:?}, {pos:?}) failed: {reason}");
            return 0;
        }
    };

    let audience = client_snapshot();
    let mut updates: Vec<(BlockPos, u32)> = Vec::with_capacity(placed.len());
    with_save_guard(|| {
        for entry in placed {
            if check_modification_bounds(dim, entry.pos).is_err() {
                continue;
            }
            place_block_dim(dim, entry.pos.0, entry.pos.1, entry.pos.2, entry.state);
            if let Some(nbt) = entry.nbt.as_ref() {
                restore_template_block_nbt(dim, entry.pos, entry.state, nbt, reg);
            }
            updates.push((entry.pos, entry.state));
        }
    });
    for &(target, st) in &updates {
        broadcast_block_update_dim(&audience, dim, target, st);
    }
    updates.len()
}
/// `ServerboundSetStructureBlockPacket`'s flags byte: `0x01` ignoreEntities,
/// `0x02` showAir, `0x04` showBoundingBox.
const STRUCTURE_BLOCK_FLAG_IGNORE_ENTITIES: u8 = 0x01;
const STRUCTURE_BLOCK_FLAG_SHOW_AIR: u8 = 0x02;
const STRUCTURE_BLOCK_FLAG_SHOW_BOUNDING_BOX: u8 = 0x04;

/// The `StructureBlockEntity` payload one edit writes. `author` and `powered`
/// are not on the wire, so the cell keeps what it holds; every other field is
/// the packet's, with the enum ordinals spelled the way
/// `saveAdditional`/`valueOf` agree on.
fn structure_block_payload(key: DimBlockPos, update: &StructureBlockUpdate) -> Tag {
    let mut block = live_block_entity_snapshot(key)
        .map(|(_, tag)| StructureBlock::from_nbt(&tag))
        .unwrap_or_default();
    block.name = update.name.clone();
    block.metadata = update.data.clone();
    block.offset = update.offset;
    block.size = update.size;
    block.rotation = STRUCTURE_BLOCK_ROTATIONS[update.rotation as usize].to_string();
    block.mirror = STRUCTURE_BLOCK_MIRRORS[update.mirror as usize].to_string();
    block.mode = STRUCTURE_BLOCK_MODES[update.mode as usize].to_string();
    block.ignore_entities = update.flags & STRUCTURE_BLOCK_FLAG_IGNORE_ENTITIES != 0;
    block.show_air = update.flags & STRUCTURE_BLOCK_FLAG_SHOW_AIR != 0;
    block.show_bounding_box = update.flags & STRUCTURE_BLOCK_FLAG_SHOW_BOUNDING_BOX != 0;
    block.integrity = update.integrity;
    block.seed = update.seed;
    block.to_nbt()
}

/// Write one editor packet's owning payload into the cell's live block entity —
/// the `level.getBlockEntity(pos)` half of `handleSetJigsawBlock` and
/// `handleSetStructureBlock`. `restore_live_block_entity` matches the payload's
/// vanilla `id` key against the type the cell's state names, so the payload is
/// completed with the type the gate already verified.
fn store_edited_block_entity(key: DimBlockPos, id: &str, payload: Tag) {
    let Tag::Compound(mut fields) = payload else {
        eprintln!("[spine] {id} payload at {key:?} is not a compound");
        return;
    };
    block_entity_put(&mut fields, "id", block_entity_string(id));
    if !restore_live_block_entity(key, &Tag::Compound(fields)) {
        eprintln!("[spine] the {id} payload at {key:?} did not load back");
    }
}

/// `ClientboundTagQueryPacket` (S2C 0x6e): transaction VarInt + one anonymous
/// NBT payload; a bare TAG_End when the target has no NBT answers the query
/// with the same "missing" vanilla sends for an unregistered entity.
fn tag_query_reply(tx_id: i32, nbt: Option<Tag>) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(tx_id));
    match nbt {
        Some(tag) => p.extend_from_slice(
            &crate::nbt::write_network_nbt(&tag).unwrap_or_else(|_| vec![0]),
        ),
        None => p.push(0),
    }
    p
}

/// Minimal living-entity NBT for `entity_tag_query`: `id`, `Pos`, `Rotation` —
/// the head of `Entity#saveWithoutId`. Players report as `minecraft:player`,
/// mobs by their 1.21.1 registry name.
fn entity_tag_nbt(entity_id: i32) -> Option<Tag> {
    // Snapshot before touching per-client locks: `clients()` must never be
    // held across another mutex acquisition (W12 lock-order audit).
    for c in client_snapshot().iter() {
        if c.eid == entity_id {
            let (x, y, z, yaw, pitch, _) =
                *c.pos_guard();
            return Some(entity_tag_compound("minecraft:player", [x, y, z], [yaw, pitch]));
        }
    }
    for m in mobs().lock_unpoison().iter() {
        if m.eid == entity_id {
            let (x, y, z, yaw, pitch) = *m.pos.lock_unpoison();
            let name = entity_spec_by_id(m.etype)
                .map(|s| s.name)
                .unwrap_or("minecraft:pig");
            return Some(entity_tag_compound(name, [x, y, z], [yaw, pitch]));
        }
    }
    None
}
fn entity_tag_compound(id: &str, pos: [f64; 3], rot: [f32; 2]) -> Tag {
    let mut fields = BlockEntityNbtFields::new();
    block_entity_put(&mut fields, "id", block_entity_string(id));
    block_entity_put(
        &mut fields,
        "Pos",
        Tag::List(6, pos.iter().map(|v| Tag::Double(v.to_bits())).collect()),
    );
    block_entity_put(
        &mut fields,
        "Rotation",
        Tag::List(5, rot.iter().map(|v| Tag::Float(v.to_bits())).collect()),
    );
    Tag::Compound(fields)
}

/// `container_slot_state_changed` apply: the `Crafter` block entity the
/// sender's open menu anchors to takes the slot's disabled bit, then the
/// viewer gets the `container_set_data` property vanilla's `CrafterMenu`
/// `setSlotStatus` pushes.
fn c2s_apply_container_slot_state(me: &Arc<Client>, slot_id: i64, window_id: i64, new_state: bool) {
    let Some(connection) = live_menu_connection(me) else {
        return;
    };
    let (session_id, anchor) = {
        let active = connection.active.lock_unpoison();
        let Some(session) = active.as_ref() else { return };
        if !matches!(session.menu, LiveMenu::Crafter) || i64::from(session.id) != window_id {
            return;
        }
        (session.id, session.anchor)
    };
    let Some(key @ (dim, x, y, z)) = anchor else { return };
    let disabled = !new_state;
    let applied = with_save_guard(|| {
        let Some(reg) = crate::block_registry::breg() else {
            return false;
        };
        let state = block_at_dim(dim, x, y, z);
        if live_block_entity_id(reg.name_of(state)) != Some("minecraft:crafter") {
            return false;
        }
        let mut store = unified_block_entities().lock_unpoison();
        let Some(BlockEntity::Crafter(entry)) = store.at(reg, key, state) else {
            return false;
        };
        entry.crafter.set_slot_disabled(slot_id as usize, disabled)
    });
    if applied {
        let mut p = vec![session_id];
        p.extend_from_slice(&(slot_id as i16).to_be_bytes());
        p.extend_from_slice(&(disabled as i16).to_be_bytes());
        let _ = send_packet(&mut me.sock.lock_unpoison(), 0x14, p);
        wake_comparator_output_signal(dim, (x, y, z));
    }
}

/// `minecraft:writable_book_content` (component 33): a `Filterable<String>`
/// page list — raw string + "no filtered form" flag.
fn writable_book_content_payload(pages: &[String]) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, pages.len() as i64);
    for page in pages {
        write_str(&mut p, page);
        p.push(0);
    }
    p
}

/// `minecraft:written_book_content` (component 34): `Filterable<String>` title,
/// author, generation, `Filterable<Component>` pages, resolved flag — the
/// shape vanilla `WrittenBookContent` signs into.
fn written_book_content_payload(title: &str, author: &str, pages: &[String]) -> Vec<u8> {
    let mut p = Vec::new();
    write_str(&mut p, title);
    p.push(0); // no filtered title
    write_str(&mut p, author);
    write_varint(&mut p, 0); // generation 0 = original
    write_varint(&mut p, pages.len() as i64);
    for page in pages {
        p.extend_from_slice(&chat_nbt(page)); // anonymous {"text":...} compound
        p.push(0); // no filtered form
    }
    p.push(1); // resolved
    p
}

/// `edit_book` apply: the named slot must hold a `writable_book` (a signed
/// `written_book` is immutable in vanilla); pages replace
/// `writable_book_content`, a title signs the stack into `written_book` with
/// the sender as author.
fn c2s_apply_edit_book(me: &Client, book: &EditBookUpdate) {
    // Vanilla raw inventory indices: 0..8 hotbar -> window 36..44, 9..35 main
    // -> window 9..35, 36..39 armor -> window 5..8, 40 offhand -> 45.
    let wslot = match book.slot {
        0..=8 => hotbar_menu_index(book.slot as i16),
        9..=35 => Some(book.slot as i16),
        36..=39 => Some(44 - book.slot as i16),
        40 => Some(45),
        _ => None,
    };
    let Some(wslot) = wslot else { return };
    let st = {
        let mut inv = me.inv_guard();
        let Some((item, count, _)) = inv.get(&wslot).cloned() else {
            return;
        };
        if item != 1091 {
            // writable_book
            return;
        }
        let clean_pages: Vec<String> = book
            .pages
            .iter()
            .map(|p| strip_book_formatting(p, true))
            .collect();
        let st = match &book.title {
            Some(title) => {
                let clean_title = strip_book_formatting(title, false);
                (
                    1092i64,
                    count,
                    vec![(34i64, written_book_content_payload(&clean_title, &me.name, &clean_pages))],
                )
            }
            None => (
                item,
                count,
                vec![(33i64, writable_book_content_payload(&clean_pages))],
            ),
        };
        inv.insert(wslot, st.clone());
        st
    };
    resync_slot(me, 0, wslot, &st);
}

fn abilities_for_gamemode(gm: u8) -> (u8, f32, f32) {
    let flags = match gm {
        1 => 0x0d,
        3 => 0x07,
        _ => 0x00,
    };
    (flags, 0.05, 0.1)
}

fn player_abilities_payload(gm: u8, was_flying: bool) -> Vec<u8> {
    let (mut flags, fly_speed, fov_modifier) = abilities_for_gamemode(gm);
    if gm == 1 && was_flying {
        flags |= 0x02;
    }
    let mut packet = vec![flags];
    packet.extend_from_slice(&fly_speed.to_be_bytes());
    packet.extend_from_slice(&fov_modifier.to_be_bytes());
    packet
}

fn sync_player_flying(eid: i32, gm: u8, requested: Option<bool>) -> Vec<u8> {
    let mut states = client_abilities_flying();
    let flying = states.entry(eid).or_default();
    let packet = player_abilities_payload(gm, requested.unwrap_or(*flying));
    *flying = packet[0] & 0x02 != 0;
    packet
}

/// Honor a client's flying toggle only in Creative. Spectator stays flying.
fn c2s_apply_player_abilities(me: &Client, flags: u8) {
    let gm = me.gm.get();
    let packet = sync_player_flying(me.eid, gm, Some(flags & 0x02 != 0));
    let _ = send_packet(&mut me.sock.lock_unpoison(), 0x38, packet);
}

/// `lock_difficulty` apply: OP>=2 only, then the `ChangeDifficulty` broadcast
/// every client gets — `difficulty` byte plus the new `difficultyLocked` flag.
fn c2s_apply_lock_difficulty(me: &Client, locked: bool) -> bool {
    if client_permission_level(me) < 2 {
        return false;
    }
    DIFFICULTY_LOCKED.store(locked as u8, Ordering::Relaxed);
    let packet = vec![DIFFICULTY.load(Ordering::Relaxed), locked as u8];
    broadcast_packet(-1, 0x0b, &packet);
    true
}

/// `teleport_to_entity` target resolution: players and mobs both count (the
/// packet is `/spectate`'s wire form), and a cross-dimension target rides the
/// same respawn path a portal takes.
fn c2s_spectate_teleport(me: &Arc<Client>, uuid: &[u8; 16]) {
    let target = {
        let players = clients().lock_unpoison();
        let found = players.iter().find(|c| &c.uuid == uuid).cloned();
        drop(players);
        found.map(|c| {
            let (x, y, z, yaw, pitch, _) =
                *c.pos_guard();
            (*c.dim_guard(), x, y, z, yaw, pitch)
        })
    }
    .or_else(|| {
        mobs().lock_unpoison().iter()
            .find(|m| &m.uuid == uuid)
            .map(|m| {
                let (x, y, z, yaw, pitch) = *m.pos.lock_unpoison();
                (m.dim, x, y, z, yaw, pitch)
            })
    });
    let Some((dim, x, y, z, yaw, pitch)) = target else {
        return;
    };
    if dim != *me.dim_guard() {
        let view = me.view.get();
        switch_client_dimension(me, dim, (x, y, z, yaw, pitch), view);
        return;
    }
    let mut sock = me.sock.lock_unpoison();
    teleport_in_dimension(me, &mut sock, (x, y, z, yaw, pitch));
}

/// `spectatorsGenerateChunks`: a spectator may only stream chunks that are
/// already generated (`pop_done`, the FEATURES-layer completion mark); the
/// worldgen-disabled flat world passes everything, matching vanilla where the
/// gate only withholds on-demand generation.
fn spectator_chunk_allowed(dim: DimId, cx: i32, cz: i32) -> bool {
    if world()
        .read(&(dim, cx, cz))
        .get(&(dim, cx, cz))
        .is_some_and(|cells| !cells.is_empty())
        || band_for(dim, cx, cz).is_some()
        || {
            let store = section_store();
            store_is_current(store)
                && store
                    .map
                    .read(&(dim, cx, cz))
                    .get(&(dim, cx, cz))
                    .is_some_and(|sections| sections.iter().any(Option::is_some))
        }
    {
        return true;
    }
    worldgen::try_with_gen_dim(dim, |g| g.pop_done.contains(&(cx, cz))).unwrap_or(true)
}

/// `EndPortalBlock.getOrCreatePortal`'s `block.end_portal.spawn` global level
/// event: every online player hears it when `globalSoundEvents` is on, only
/// same-dimension listeners inside the vanilla 64-block level-event radius
/// when it is off.
///
/// The sound and its particles are the level event's own payload — vanilla
/// sends `globalLevelEvent(LevelEvent.SOUND_END_PORTAL_SPAWN = 1038, pos, 0)`
/// and never a `sound_effect` packet, and the client resolves the event
/// through `assets/level_event_sounds_1211.json`. [`sync_world_event`] owns the
/// `globalSoundEvents` audience split that used to be duplicated here.
fn end_portal_spawn_sound(dim: DimId, x: f64, y: f64, z: f64) {
    sync_world_event(
        dim,
        x.floor() as i32,
        y.floor() as i32,
        z.floor() as i32,
        1038,
        0,
    );
}

/// `reducedDebugInfo` transitions land in `command_gamerules()` from a command
/// path this module cannot hook, so the tick watches the live value and
/// replays vanilla `sendGameRulesToPlayer` for every client — entity event 22
/// (reduced F3 debug) or 23 (full), addressed to the recipient's own entity.
fn gamerule_watch_tick() {
    // `main.rs` orders this play-protocol stage after `aeronautics_sync` in
    // the consolidated game tick. The portal drain therefore runs in the same
    // tick the physics pass produced it, while this file remains the owner of
    // the player/protocol commit seam.
    #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
    {
        aeronautics_portal_transfer_tick();
        aeronautics_portal_straddle_tick();
    }
    let now = gamerule_live_value("reducedDebugInfo") != 0;
    let last = REDUCED_DEBUG_INFO_LAST.swap(now as i32, Ordering::Relaxed);
    if last < 0 || (last != 0) == now {
        return;
    }
    broadcast_reduced_debug_info_packets(now);
}

static REDUCED_DEBUG_INFO_LAST: AtomicI32 = AtomicI32::new(-1);

fn broadcast_reduced_debug_info_packets(enabled: bool) {
    let status: i8 = if enabled { 22 } else { 23 };
    for c in client_snapshot() {
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x1f, entity_event_pkt(c.eid, status));
        }
    }
}

fn broadcast_reduced_debug_info(enabled: bool) {
    REDUCED_DEBUG_INFO_LAST.store(i32::from(enabled), Ordering::Relaxed);
    broadcast_reduced_debug_info_packets(enabled);
}

/// One finished tick's `TICK_TIME` sample to every
/// `debug_sample_subscription` subscriber as `ClientboundDebugSamplePacket`
/// (0x1b) — a VarInt length and that many i64 samples, nanoseconds.
fn push_debug_tick_sample(tick_us: u32) {
    let subs: HashSet<i32> = debug_sample_subscribers()
        .keys()
        .copied()
        .collect();
    if subs.is_empty() {
        return;
    }
    let mut p = Vec::new();
    write_varint(&mut p, 1);
    p.extend_from_slice(&(i64::from(tick_us) * 1000).to_be_bytes());
    for c in client_snapshot() {
        if !subs.contains(&c.eid) {
            continue;
        }
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x1b, p.clone());
        }
    }
}

/// `BuiltInRegistries.BLOCK_ENTITY_TYPE` ids for the `live_block_entity_id`
/// families, read from the pinned `block_entity_facts` table — the same
/// registry order `sign_entity_pkt` (sign=7) and
/// `generated_spawner_chunk_entities` (mob_spawner=9) already agree with.
fn live_block_entity_wire_id(id: &str) -> Option<i64> {
    crate::block_registry::block_entity_facts()
        .and_then(|facts| facts.type_id_of(id))
        .map(i64::from)
}

/// Chunk block-entity NBT is visible to clients before the container menu is
/// opened. Keep loot generation data, private server metadata and inventories
/// out of the unsolicited chunk payload.
fn block_entity_client_fields(mut fields: BlockEntityNbtFields) -> BlockEntityNbtFields {
    for key in ["LootTable", "LootTableSeed", "server_data", "Items"] {
        fields.remove(&NbtString::text(key));
    }
    fields
}

/// A block entity enclosed on every face cannot render in the chunk view.
/// Preserve the old behaviour when no block-state registry is available.
fn block_entity_fully_buried(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)]
        .iter()
        .all(|&(dx, dy, dz)| {
            reg.is_solid_render(
                block_at_loaded_dim(dim, x + dx, y + dy, z + dz).unwrap_or(0),
            )
        })
}

/// The live block entities a 0x27 chunk packet must carry for `(dim, cx, cz)`:
/// each is encoded as `ChunkBlockEntity` (position, type id, network NBT with
/// `x`/`y`/`z`/`id` — the same payload `live_block_entity_snapshot` produces).
/// Intentionally does NOT acquire `SAVE_LOCK`: callers hold per-client chunk
/// send locks (`seen -> ack -> chunks_state`), and `unified_block_entities()`
/// already serializes store access without inverting `SAVE_LOCK <-> Client`.
fn live_chunk_block_entities(dim: DimId, cx: i32, cz: i32) -> Vec<ChunkBlockEntity> {
    let Some(reg) = crate::block_registry::breg() else {
        return Vec::new();
    };
    let mut store = unified_block_entities().lock_unpoison();
    store.discover(reg);
    let mut entities: Vec<ChunkBlockEntity> = Vec::new();
    for (pos @ (_, x, y, z), entity) in store.iter_in_chunk(dim, cx, cz) {
        if !entity.is_live_be_family() {
            continue;
        }
        // The entry only reaches the client while the block it describes is
        // still in place.
        let state = block_at_loaded_dim(dim, x, y, z).unwrap_or(0);
        if let Some(block) = store.block_id_of(pos) {
            if reg.block_id_of(state) != Some(block) {
                continue;
            }
        }
        if block_entity_fully_buried(dim, x, y, z) {
            continue;
        }
        let Some(id) = live_block_entity_id(reg.name_of(state)) else {
            continue;
        };
        if entity.vanilla_id() != id {
            continue;
        }
        let Some(wire_id) = live_block_entity_wire_id(id) else {
            continue;
        };
        let Tag::Compound(fields) = entity.to_payload_nbt() else {
            continue;
        };
        let mut fields = block_entity_client_fields(fields);
        for (field, value) in [("x", x), ("y", y), ("z", z)] {
            block_entity_put(&mut fields, field, Tag::Int(value));
        }
        block_entity_put(&mut fields, "id", block_entity_string(id));
        let Some(nbt) = crate::nbt::write_network_nbt(&Tag::Compound(fields)).ok() else {
            continue;
        };
        entities.push(((x, y, z), wire_id, nbt));
    }
    entities
}

/// Merge `extra` block-entity entries into an assembled 0x27 payload. The
/// section sits between the chunk section data and the light masks, so it is
/// located by walking the heightmaps compound and the section byte count
/// rather than assuming an offset; a malformed packet is left untouched.
fn splice_chunk_block_entities(packet: &mut Vec<u8>, extra: Vec<ChunkBlockEntity>) {
    if extra.is_empty() {
        return;
    }
    let mut pos = 8usize;
    if packet.len() < pos || !nbt_wire_skip(packet, &mut pos, 0) {
        return;
    }
    // data length varint + the block-states/biomes payload it counts
    {
        let mut rest = &packet[pos..];
        let Some(len) = read_varint(&mut rest) else {
            return;
        };
        pos = packet.len() - rest.len();
        if len < 0 {
            return;
        }
        let Some(end) = pos.checked_add(len as usize) else {
            return;
        };
        if end > packet.len() {
            return;
        }
        pos = end;
    }
    // block-entity count varint, then existing entries
    let count_pos = pos;
    let mut rest = &packet[pos..];
    let Some(existing) = read_varint(&mut rest) else {
        return;
    };
    if !(0..=4096).contains(&existing) {
        return;
    }
    let entries_start = packet.len() - rest.len();
    let mut p = entries_start;
    for _ in 0..existing {
        if p + 3 > packet.len() {
            return;
        }
        p += 3; // packed section-local x/z byte + i16 y
        {
            let mut r = &packet[p..];
            if read_varint(&mut r).is_none() {
                return;
            }
            p = packet.len() - r.len();
        }
        if !nbt_wire_skip(packet, &mut p, 0) {
            return;
        }
    }
    let tail = packet.split_off(p);
    let entries = packet.split_off(entries_start);
    packet.truncate(count_pos);
    write_varint(packet, existing + extra.len() as i64);
    packet.extend_from_slice(&entries);
    for ((x, y, z), wire_id, nbt) in extra {
        packet.push(((x & 15) as u8) << 4 | (z & 15) as u8);
        packet.extend_from_slice(&(y as i16).to_be_bytes());
        write_varint(packet, wire_id);
        packet.extend_from_slice(&nbt);
    }
    packet.extend_from_slice(&tail);
}

/// `minecraft:mob_effect` 0-indexed registry ids (Protocol 767 / 1.21.1
/// `ServerboundSetBeaconPacket` via `MobEffect.STREAM_CODEC`) for the six
/// effects a beacon offers.
fn beacon_effect_from_wire(id: i64) -> Option<BeaconEffect> {
    let target = i32::try_from(id).ok()?;
    BeaconEffect::IDS
        .iter()
        .find(|&&(_, name)| name_to_effect(name) == Some(target))
        .map(|&(effect, _)| effect)
}

// The beacon block a player last used without sneaking, keyed by entity id —
// the slot a real beacon menu would own. Eids are never reused, so entries
// are simply dropped with the client's own teardown.

/// The beacon a `set_beacon_effect` refers to. The anchor recorded when the
/// beacon was used wins (a real client sends this packet while its beacon menu
/// is open); without one, the nearest beacon still standing in interaction
/// range stands in for it.
fn live_beacon_anchor(me: &Client, dim: DimId) -> Option<DimBlockPos> {
    let reg = crate::block_registry::breg()?;
    let is_beacon = |x: i32, y: i32, z: i32| {
        live_block_entity_id(reg.name_of(block_at_dim(dim, x, y, z)))
            == Some("minecraft:beacon")
    };
    if let Some(&(adim, x, y, z)) = beacon_menu_anchors().get(&me.eid) {
        if adim == dim && is_beacon(x, y, z) {
            return Some((adim, x, y, z));
        }
    }
    let (px, py, pz, ..) = *me.pos_guard();
    unified_block_entities()
        .lock_unpoison()
        .iter()
        .filter(|(&(edim, x, y, z), entity)| {
            edim == dim && matches!(entity, BlockEntity::Beacon(_)) && is_beacon(x, y, z)
        })
        .map(|(&key, _)| {
            let (_, x, y, z) = key;
            (
                (x as f64 + 0.5 - px).powi(2)
                    + (y as f64 + 0.5 - py).powi(2)
                    + (z as f64 + 0.5 - pz).powi(2),
                key,
            )
        })
        .filter(|(d2, _)| *d2 <= 64.0)
        .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, key)| key)
}

/// The anti-xray lane a player belongs in right now. Pure: the caller's
/// `currently_revealed` carries the hysteresis.
///
/// * `false` (revealed, real chunks) whenever the feature is off, the
///   dimension has no skylight (Nether/End: open cavities are normal), or the
///   player is a spectator.
/// * A still-occluded player reveals once they are under Y=48, or more than 8
///   blocks under their column's surface — long before the masked ceiling is
///   within the 16 blocks around them.
/// * A revealed player re-occludes only once clearly back on the surface
///   (Y>=60 and within 2 of the local surface), so bobbing across the reveal
///   line never flaps the lane.
fn should_occlude_underground(
    dim: DimId,
    player_y: f64,
    local_surface_y: i32,
    gamemode: u8,
    currently_revealed: bool,
) -> bool {
    if !ac_underground_occlusion_enabled() || !dim.has_skylight() || gamemode == 3 {
        return false;
    }
    if currently_revealed {
        player_y >= 60.0 && player_y >= local_surface_y as f64 - 2.0
    } else {
        !(player_y < 48.0 || player_y < local_surface_y as f64 - 8.0)
    }
}

/// Re-send every chunk the client currently holds in the other lane, nearest
/// first so the reveal reaches the area around the player before anything 16
/// blocks away can be seen. A re-sent `0x27` just replaces the client's copy.
fn resend_loaded_chunks(me: &Client, occluded: bool) {
    let (dim, px, _py, pz, ..) = client_dim_pos(me);
    let (pcx, pcz) = (spatial_chunk_coord(px), spatial_chunk_coord(pz));
    let mut ordered: Vec<(i32, i32)> = me.chunks_state.lock_unpoison().chunks.iter().copied().collect();
    ordered.sort_by_key(|&(cx, cz)| {
        let (dx, dz) = (cx - pcx, cz - pcz);
        dx * dx + dz * dz
    });
    let compression = socket_compression(&me.sock.lock_unpoison());
    // Both `gen_sources` and `sock` are taken only around one frame each so
    // the connection's own pump/sends interleave between chunks instead of
    // waiting behind the whole resend.
    for (cx, cz) in ordered {
        if *me.dim_guard() != dim {
            return;
        }
        let frame = {
            let mut gen = me.gen_sources_guard();
            cached_chunk_frame(compression, &mut gen, dim, cx, cz, occluded)
        };
        let mut sock = me.sock.lock_unpoison();
        if *me.dim_guard() != dim {
            return;
        }
        if write_shared_frame_arc(&mut sock, frame).is_err() {
            return;
        }
    }
}

/// The lane decision once a surface height is known. Flipping the lane
/// re-sends every held chunk in the new lane so the transition is seamless
/// both ways (descend: caves and strongholds appear; resurface: anti-cave-xray
/// re-arms).
fn apply_underground_lane(me: &Client, dim: DimId, py: f64, surface: i32, gm: u8) -> bool {
    let revealed = me.underground_revealed.load(Ordering::Relaxed);
    let occluded = should_occlude_underground(dim, py, surface, gm, revealed);
    if occluded == !revealed {
        return occluded;
    }
    me.underground_revealed.store(!occluded, Ordering::Relaxed);
    run_or_queue_lane_work(me, LaneWork::Resend(occluded));
    occluded
}

/// One unit of lane work: `Probe` re-reads the surface height for the
/// player's current position, `Resend` streams the held set in the given lane
/// after a flip. The worker absorbs the chunk-column build / generation-lock
/// wait / re-encode so packet dispatch never does.
enum LaneWork {
    Probe,
    Resend(bool),
}

/// The lane worker's shared state: a per-lane `VecDeque` plus its `Condvar`.
type LaneProbeQueue = (
    Mutex<std::collections::VecDeque<(i32, LaneWork)>>,
    std::sync::Condvar,
);

fn lane_probe_queue() -> &'static LaneProbeQueue {
    static Q: OnceLock<LaneProbeQueue> = OnceLock::new();
    Q.get_or_init(|| {
        (
            Mutex::new(std::collections::VecDeque::new()),
            std::sync::Condvar::new(),
        )
    })
}

/// Dispatch one lane job. Connected clients go through the `spine-lane` worker
/// so the packet-dispatch path never stalls; a `Client` that is not in the
/// global client list (test fixtures, pre-registration logins) runs the work
/// inline because the worker could never resolve its entity id.
fn run_or_queue_lane_work(me: &Client, work: LaneWork) {
    if client_snapshot().into_iter().any(|c| c.eid == me.eid) {
        queue_lane_work(me.eid, work);
    } else {
        match work {
            LaneWork::Probe => evaluate_underground_lane(me),
            LaneWork::Resend(occluded) => resend_loaded_chunks(me, occluded),
        }
    }
}

fn queue_lane_work(eid: i32, work: LaneWork) {
    static WORKER: OnceLock<()> = OnceLock::new();
    WORKER.get_or_init(|| {
        let _ = thread::Builder::new()
            .name("spine-lane".into())
            .spawn(lane_probe_loop);
    });
    let (q, cv) = lane_probe_queue();
    let mut g = q.lock_unpoison();
    let dup_probe = matches!(work, LaneWork::Probe)
        && g.iter().any(|&(e, ref w)| e == eid && matches!(w, LaneWork::Probe));
    if !dup_probe {
        g.push_back((eid, work));
        cv.notify_one();
    }
}

fn lane_probe_loop() {
    let (q, cv) = lane_probe_queue();
    let mut g = q.lock_unpoison();
    loop {
        let (eid, work) = loop {
            if let Some(work) = g.pop_front() {
                break work;
            }
            g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
        };
        drop(g);
        if let Some(me) = client_snapshot().into_iter().find(|c| c.eid == eid) {
            match work {
                LaneWork::Probe => evaluate_underground_lane(&me),
                LaneWork::Resend(occluded) => resend_loaded_chunks(&me, occluded),
            }
        }
        g = q.lock_unpoison();
    }
}

/// The full lane evaluation with a real surface height; only the probe worker
/// calls it, since `height_at_dim` can build a chunk column behind the
/// generation lock.
fn evaluate_underground_lane(me: &Client) {
    let (dim, px, py, pz, ..) = client_dim_pos(me);
    let gm = me.gm.get();
    let surface = height_at_dim(dim, px.floor() as i32, pz.floor() as i32);
    apply_underground_lane(me, dim, py, surface, gm);
}

/// Evaluate the player's occlusion lane after a position or game-mode change.
/// Returns the lane to stream in; on a flip it also re-sends every held chunk
/// in the new lane so the transition is seamless both ways (descend: caves and
/// strongholds appear; resurface: anti-cave-xray re-arms). When the column's
/// surface height cannot be read without contending the generation lock, the
/// real evaluation runs on the `spine-lane` probe thread and this returns the
/// lane as last decided.
fn update_underground_lane(me: &Client) -> bool {
    let (dim, px, py, pz, ..) = client_dim_pos(me);
    let gm = me.gm.get();
    if !ac_underground_occlusion_enabled() || !dim.has_skylight() || gm == 3 {
        // `should_occlude_underground`'s own early-outs, hoisted: the surface
        // read is the only expensive input and the lane never engages without
        // these, so an occluded player still gets the real-lane resend.
        return apply_underground_lane(me, dim, py, 0, gm);
    }
    let (x, z) = (px.floor() as i32, pz.floor() as i32);
    let surface = if dim != DimId::Overworld {
        match worldgen::custom_surface_height(dim) {
            Some(h) => Some(h),
            None if !worldgen::enabled() => Some(dim.min_y()),
            None => None,
        }
    } else if worldgen::enabled() {
        match worldgen::peek_cols_dim(dim, x >> 4, z >> 4) {
            worldgen::PeekCols::Ready(cols) => {
                Some(cols.surface((x & 15) as usize, (z & 15) as usize))
            }
            // Unbuilt or contended columns never block the tick thread:
            // `spine-lane` probes surface height asynchronously off-tick.
            worldgen::PeekCols::Absent | worldgen::PeekCols::Contended => None,
        }
    } else {
        Some(height_at_dim(dim, x, z))
    };
    let Some(surface) = surface else {
        run_or_queue_lane_work(me, LaneWork::Probe);
        return !me.underground_revealed.load(Ordering::Relaxed);
    };
    apply_underground_lane(me, dim, py, surface, gm)
}

fn pump_client_chunks(client: &Client, announce_center: bool) -> bool {
    chunk_send_for_client(client, announce_center)
}

/// Vanilla `MinecraftServer.tickChildren`'s "send chunks" phase calls
/// `PlayerChunkSender.sendNextChunks` for every player every tick. The port
/// splits that into a warm pass — queue frame builds for everything the
/// sender may pick — and a locked select+send that only writes frames the
/// shared cache already holds, so a send never waits on a build and the
/// connection thread only ever owns writes.
fn chunk_send_tick() {
    for client in client_snapshot() {
        chunk_send_for_client(&client, false);
    }
}

fn chunk_send_for_client(client: &Client, announce_center: bool) -> bool {
    let __t = Instant::now();
    let occluded = update_underground_lane(client);
    let __t0 = __t.elapsed();
    // Same-dimension teleports also hold the writer while changing position.
    // Read it before the batch guards: `client_dim_pos` takes `dim`/`pos`,
    // and holding `chunks`/`gen` across that acquisition would invert the
    // `dim → chunks` order other readers use.
    let (dim, x, _, z, ..) = client_dim_pos(client);
    let (lx, _, lz) = *client.lastp_guard();
    let view = client.view.get();
    let window = ChunkWindow::at(x, z, view);
    let player = (x, z);
    let allow_generate =
        !client.is_spectator() || gamerule_live_value("spectatorsGenerateChunks") != 0;
    let mut window_unsent: megu_core::coords::CoordSet<(i32, i32)> =
        megu_core::coords::CoordSet::default();
    let ready_frames = warm_chunk_frames(
        client,
        dim,
        window,
        occluded,
        allow_generate,
        (x - lx, z - lz),
        &mut window_unsent,
    );
    // `seen` precedes `ack` here for the same reason `switch_client_dimension`
    // takes it first: entity pairing inside the batch mutates `seen`, and the
    // interest sweep holds `seen → chunks`.
    let mut seen = client.seen.lock_unpoison();
    let mut ack = client.chunk_ack.lock_unpoison();
    // Re-check `dim` under `seen -> ack` (same lock order as `switch_client_dimension`,
    // before acquiring `chunks`/`gen`): if a dimension switch (`0x47` Respawn) completed
    // while `warm_chunk_frames` ran unlocked, abort this pass so old-dimension chunks
    // (with the previous dimension's section count) are never written after `0x47`.
    if *client.dim_guard() != dim {
        return true;
    }
    let mut cs = client.chunks_state.lock_unpoison();
    let ClientChunks {
        chunks,
        gen_sources: gen,
        ..
    } = &mut *cs;
    let __t1 = __t.elapsed();
    // `client.sock` is deliberately NOT held here: sends lock it per wire
    // operation so a delivery wait on `SAVE_LOCK`/worldgen never parks the
    // mutex a tick-side block-entity send needs.
    let mut csock = ChunkSock::Locked(&client.sock);
    let pending = chunk_send_pass_locked(
        client,
        &mut csock,
        &mut seen,
        &mut ack,
        chunks,
        gen,
        dim,
        window,
        occluded,
        allow_generate,
        announce_center,
        player,
        view,
        &ready_frames,
        &window_unsent,
    );
    let __t2 = __t.elapsed();
    if conn_prof() && __t2 > Duration::from_millis(50) {
        eprintln!(
            "[conn-prof] pump stages lane={__t0:?} locks={:?} stream={:?}",
            __t1 - __t0,
            __t2 - __t1
        );
    }
    pending
}

/// Vanilla `ChunkMap.updateChunkTracking`'s FULL marking, run ahead of
/// `sendNextChunks`: for the nearest unsent window chunks and the one-chunk halo
/// their light reads, queue a delivery-pool frame build and — once it lands —
/// record the chunk's own emitters in `gen`.
///
/// Runs without the sender locks and never waits on a build: `chunk_frame_pool`
/// and `stream_gen` dedup repeat requests, `chunk_warm` remembers which columns
/// already have a build in flight, and `Ticket::poll` harvests `own_emitters`. A
/// build that resolves `Uncached` cached no frame and a cache `Hit` proves only
/// that the frame is stored *now*, so both re-arm the column's probe until it
/// leaves the warm set: an eviction before first send rebuilds instead of
/// stranding the chunk pending in `select_batch`.
fn warm_chunk_frames(
    client: &Client,
    dim: DimId,
    window: ChunkWindow,
    occluded: bool,
    allow_generate: bool,
    vel: (f64, f64),
    // Filled with the window's unsent chunks for the send pass that follows, so
    // the window is scanned once per player per tick rather than again under the
    // sender locks.
    in_window: &mut megu_core::coords::CoordSet<(i32, i32)>,
) -> megu_core::coords::CoordMap<(i32, i32), Arc<[u8]>> {
    let tick = TICK_IDX.load(Ordering::Relaxed);
    // Released before `gen`/`chunk_warm` are taken: the send pass holds
    // `chunks → gen`, so nesting them the other way could deadlock.
    let sent = client.chunks_guard();
    in_window.clear();
    let mut warm = megu_core::coords::CoordSet::<(i32, i32)>::default();
    // Modest forward lead (in chunks, capped at 2) only during rapid motion;
    // `vel` arrives in blocks/tick, so convert to chunks before scaling.
    // Immediate ring around `window.center` (Chebyshev <= 3) ALWAYS sorts in
    // tier 0 ahead of velocity-led outer chunks so near ground never starves.
    let speed = vel.0.hypot(vel.1);
    let (lead_x4, lead_z4) = if speed >= 0.5 {
        let lead = (speed / 16.0 * 10.0).min(2.0).min((window.radius / 2).max(1) as f64);
        (
            ((vel.0 / speed) * lead * 4.0).round() as i64,
            ((vel.1 / speed) * lead * 4.0).round() as i64,
        )
    } else {
        (0, 0)
    };
    let anchor_x4 = i64::from(window.center.0) * 4 + lead_x4;
    let anchor_z4 = i64::from(window.center.1) * 4 + lead_z4;
    // Tier 0 = immediate ±3 chunk ring around the player's actual center
    // (pure squared distance from `window.center`), Tier 1 = outer window
    // ordered around the modestly velocity-led anchor.
    let warm_key = |c: &(i32, i32)| {
        let (cx, cz) = *c;
        let cdx = i64::from(cx) - i64::from(window.center.0);
        let cdz = i64::from(cz) - i64::from(window.center.1);
        let near_ring = cdx.abs().max(cdz.abs()) <= 3;
        if near_ring {
            (0u8, (cdx * cdx + cdz * cdz) * 16, cx, cz)
        } else {
            let dx = i64::from(cx) * 4 - anchor_x4;
            let dz = i64::from(cz) * 4 - anchor_z4;
            (1u8, dx * dx + dz * dz, cx, cz)
        }
    };
    // `in_window` still takes every unsent column — the sender's pending feed and
    // stall accounting read the whole window — but only the
    // `WARM_NEAREST_COLUMNS` nearest are warmed: the 3x3 halo costs nine inserts
    // per column, so warming a view-16 window whole spent the delivery budget on
    // the far rim while the player stood on unbuilt ground.
    let mut near_unsent: Vec<(i32, i32)> = Vec::new();
    for c in window.unsent(&sent) {
        in_window.insert(c);
        near_unsent.push(c);
    }
    if near_unsent.len() > WARM_NEAREST_COLUMNS {
        near_unsent.select_nth_unstable_by_key(WARM_NEAREST_COLUMNS, warm_key);
        near_unsent.truncate(WARM_NEAREST_COLUMNS);
    }
    for &(cx, cz) in &near_unsent {
        // The halo is the 3x3 emitter neighbourhood the light pass reads: a
        // chunk's light is final only once every contributor has emitters.
        for n in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (cx + dx, cz + dz))) {
            if allow_generate || spectator_chunk_allowed(dim, n.0, n.1) {
                warm.insert(n);
            }
        }
    }
    drop(sent);
    let mut cs = client.chunks_state.lock_unpoison();
    let ClientChunks {
        chunk_warm: warm_state,
        gen_sources: gen,
        ..
    } = &mut *cs;
    // Drop leftovers from a previous dimension so a `0x47` Respawn can never
    // leak old-dimension section counts.
    warm_state.retain(|_, e| e.dim == dim);
    let compression = with_sock(&client.sock, |s| socket_compression(s));
    // Harvest resolved builds first: `Uncached` carries the chunk's own emitters
    // — the same insert the send loop performs — while `Cached` also carries the
    // framed wire bytes, so `select_batch` can deliver them without blocking if a
    // live tick bumps `chunk_versions_3x3`.
    #[allow(clippy::type_complexity)]
    let resolved: Vec<((i32, i32), Option<Arc<FrameOutcome>>)> = warm_state
        .iter()
        .filter_map(|(c, e)| {
            e.ticket
                .as_ref()
                .and_then(|t| t.poll())
                .map(|outcome| (*c, outcome))
        })
        .collect();
    for (c, outcome) in resolved {
        warm_state.remove(&c);
        if let Some(outcome) = outcome {
            harvest_warm_outcome(warm_state, gen, dim, c, &outcome, tick);
            let ready_frame = match outcome.as_ref() {
                FrameOutcome::Cached { frame, .. } => Some(Arc::clone(frame)),
                FrameOutcome::Uncached { packet, .. } => Some(
                    connection_limits::ChunkPacketCache::frame_uncached(packet, compression),
                ),
            };
            if let Some(frame) = ready_frame {
                warm_state
                    .entry(c)
                    .and_modify(|e| {
                        e.dim = dim;
                        e.ready = Some(Arc::clone(&frame));
                    })
                    .or_insert(ChunkWarmEntry {
                        dim,
                        attempted: Some(tick),
                        ticket: None,
                        gen_ticket: None,
                        ready: Some(frame),
                    });
            }
        }
    }
    // Bound the state map to the live warm set; a returning column re-probes.
    let before_retain = warm_state.len();
    warm_state.retain(|c, _| warm.contains(c));
    if warm_state.len() < before_retain {
        chunk_frame_pool().prune_cancelled();
    }
    if warm.is_empty() {
        return megu_core::coords::CoordMap::default();
    }
    // Key each column once: `sort_by_cached_key` probes `chunk_warm` per column,
    // not per comparison.
    let mut warm_ordered: Vec<(i32, i32)> = warm.iter().copied().collect();
    warm_ordered.sort_by_cached_key(|c| {
        let ready = warm_state.get(c).is_some_and(|e| e.ready.is_some());
        let (ring, dist, cx, cz) = warm_key(c);
        (ready, ring, dist, cx, cz)
    });
    // Seed `gen` from already-cached frames (boot spawn prewarm, peer joins)
    // only for near columns still missing part of their 3x3 emitter halo;
    // already-covered columns need no cache-lock probe storm each tick.
    let seed_targets: Vec<(i32, i32)> = near_unsent
        .iter()
        .copied()
        .filter(|&(cx, cz)| {
            (-1..=1).any(|dx| (-1..=1).any(|dz| !gen.contains_key(&(cx + dx, cz + dz))))
        })
        .collect();
    if !seed_targets.is_empty() {
        chunk_packet_cache()
            .lock_unpoison()
            .seed_emitters(current_gen_seq(), dim, occluded, &seed_targets, gen);
    }
    // For unoccluded worldgen, also seed `gen` from emitters harvested on the
    // `stream_gen` workers, so 3x3 neighbour light settles without throwaway
    // preliminary frames or outer-halo wire packets.
    let stream_emitters_mode = worldgen::enabled() && !occluded && allow_generate;
    if stream_emitters_mode {
        crate::seed_published_emitters(dim, &warm_ordered, gen);
        for (&c, e) in warm_state.iter_mut() {
            if gen.contains_key(&c) || e.gen_ticket.as_ref().is_some_and(|t| t.peek().is_some()) {
                e.gen_ticket = None;
            }
        }
    }
    // Keep worker pools saturated without stuffing 100+ far chunks into the
    // FIFO queue ahead of newly-needed near chunks when the player moves.
    const WARM_MAX_INFLIGHT: usize = 48;
    const GEN_MAX_INFLIGHT: usize = 32;
    let mut in_flight = warm_state
        .values()
        .filter(|e| e.ticket.is_some())
        .count();
    let mut gen_in_flight = warm_state
        .values()
        .filter(|e| e.gen_ticket.as_ref().is_some_and(|gt| gt.peek().is_none()))
        .count();
    let center = window.center;
    let ensure_gen_in_flight = |warm_state: &mut HashMap<(i32, i32), ChunkWarmEntry>,
                                gen_in_flight: &mut usize,
                                nx: i32,
                                nz: i32|
     -> bool {
        if let Some(e) = warm_state.get(&(nx, nz)) {
            if e.gen_ticket.as_ref().is_some_and(|gt| gt.peek().is_none()) {
                return true;
            }
        }
        if *gen_in_flight >= GEN_MAX_INFLIGHT {
            return true;
        }
        if let Some(gt) = stream_gen::request_near(dim, nx, nz, center) {
            if gt.peek().is_none() {
                *gen_in_flight += 1;
                warm_state
                    .entry((nx, nz))
                    .and_modify(|e| {
                        e.dim = dim;
                        e.gen_ticket = Some(gt.clone());
                    })
                    .or_insert(ChunkWarmEntry {
                        dim,
                        attempted: None,
                        ticket: None,
                        gen_ticket: Some(gt),
                        ready: None,
                    });
                return true;
            }
        }
        false
    };
    for &(cx, cz) in &warm_ordered {
        if stream_emitters_mode {
            if !in_window.contains(&(cx, cz)) {
                if gen.contains_key(&(cx, cz)) {
                    continue;
                }
                if ensure_gen_in_flight(warm_state, &mut gen_in_flight, cx, cz) {
                    continue;
                }
            } else if !chunk_light_settled(dim, cx, cz, gen, allow_generate) {
                let mut waiting_on_gen = false;
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        let (nx, nz) = (cx + dx, cz + dz);
                        if gen.contains_key(&(nx, nz)) {
                            continue;
                        }
                        if ensure_gen_in_flight(warm_state, &mut gen_in_flight, nx, nz) {
                            waiting_on_gen = true;
                        }
                    }
                }
                if waiting_on_gen {
                    continue;
                }
            }
        }
        if in_flight >= WARM_MAX_INFLIGHT {
            if !stream_emitters_mode || gen_in_flight >= GEN_MAX_INFLIGHT {
                // `warm_ordered` is sorted closest-first: once both budgets are
                // full, stop probing farther uncached columns on the tick thread.
                break;
            }
            continue;
        }
        if !warm_probe_due(warm_state.get(&(cx, cz)), tick) {
            continue;
        }
        match chunk_frame_lookup(compression, gen, dim, cx, cz, occluded) {
            ChunkFrameLookup::Hit(frame) => {
                rearm_warm_recheck(warm_state, dim, (cx, cz), tick);
                if let Some(entry) = warm_state.get_mut(&(cx, cz)) {
                    entry.ready = Some(frame);
                }
            }
            ChunkFrameLookup::Miss(plan) => {
                let prev_ready = warm_state.get(&(cx, cz)).and_then(|e| e.ready.clone());
                let prev_gen_ticket = warm_state.get(&(cx, cz)).and_then(|e| e.gen_ticket.clone());
                let gen_ticket = (allow_generate
                    && !(stream_emitters_mode && gen.contains_key(&(cx, cz))))
                    .then(|| stream_gen::request_near(dim, cx, cz, center))
                    .flatten();
                let revision = plan.revision;
                let job = FrameJob {
                    plan: *plan,
                    gen: gen_neighborhood(gen, cx, cz),
                    compression,
                    gen_ticket,
                };
                let ticket =
                    chunk_frame_pool().request((dim, cx, cz, occluded, revision), job);
                if ticket.is_some() {
                    in_flight += 1;
                }
                warm_state.insert(
                    (cx, cz),
                    ChunkWarmEntry {
                        dim,
                        attempted: Some(tick),
                        ticket,
                        gen_ticket: prev_gen_ticket,
                        ready: prev_ready,
                    },
                );
            }
        }
    }
    warm_state
        .iter()
        .filter_map(|(&c, e)| e.ready.as_ref().map(|f| (c, Arc::clone(f))))
        .collect()
}

/// Whether the warm pass owes column `(cx, cz)` a frame-cache probe this tick.
/// An in-flight build always defers; anything else waits out `WARM_RETRY_TICKS`
/// since the last probe, and a column with NO warm record is always due: `gen`
/// emitters are recorded on hits and builds and outlive the cache entry they
/// were read from, so "covered" must not stand in for "resolved" — an eviction
/// before first send re-arms a build instead of stranding the column.
fn warm_probe_due(entry: Option<&ChunkWarmEntry>, tick: u64) -> bool {
    match entry {
        Some(entry) => {
            entry.ticket.is_none()
                && entry
                    .attempted
                    .is_none_or(|a| tick.saturating_sub(a) >= WARM_RETRY_TICKS)
        }
        None => true,
    }
}

/// Re-arm column `c`'s frame probe on the `WARM_RETRY_TICKS` cadence without
/// a build in flight — the shape a cache `Hit` leaves (the frame verified
/// cached *now*) and the shape an `Uncached` harvest or a declined pool
/// request leaves (resolved without caching). `attempted` is the tick the
/// next re-validation falls due; `ticket: None` is what lets
/// `warm_probe_due` reopen the probe.
fn rearm_warm_recheck(
    warm_state: &mut HashMap<(i32, i32), ChunkWarmEntry>,
    dim: DimId,
    c: (i32, i32),
    tick: u64,
) {
    let prev_ready = warm_state
        .get(&c)
        .filter(|e| e.dim == dim)
        .and_then(|e| e.ready.clone());
    let prev_gen_ticket = warm_state
        .get(&c)
        .filter(|e| e.dim == dim)
        .and_then(|e| e.gen_ticket.clone());
    warm_state.insert(
        c,
        ChunkWarmEntry {
            dim,
            attempted: Some(tick),
            ticket: None,
            gen_ticket: prev_gen_ticket,
            ready: prev_ready,
        },
    );
}

/// Record one resolved warm build. `Cached` needs nothing — the shared cache
/// already holds the frame the sender's own lookup will hit, and the column
/// re-probes on the next pass to re-verify it. `Uncached` carries emitters
/// but stored no frame: `gen` learns them (neighbour light reads them) AND
/// the column re-arms on the retry cadence, so the request loop probes the
/// cache again instead of stranding the chunk pending.
fn harvest_warm_outcome(
    warm_state: &mut HashMap<(i32, i32), ChunkWarmEntry>,
    gen: &mut GenSources,
    dim: DimId,
    c: (i32, i32),
    outcome: &FrameOutcome,
    tick: u64,
) {
    match outcome {
        FrameOutcome::Cached { own_emitters, .. } => {
            gen.insert(c, own_emitters.clone());
        }
        FrameOutcome::Uncached { own_emitters, .. } => {
            gen.insert(c, own_emitters.clone());
            rearm_warm_recheck(warm_state, dim, c, tick);
        }
    }
}


// === Consolidated from play_protocol_part_09.rs ===

/// Ticks a column may stay owed inside a player's negotiated window before the
/// sender calls it stalled. Set high enough (10 s) that initial singleplayer
/// worldgen bursts stay on background workers instead of stalling the 20 Hz
/// tick thread in an inline feedback spiral.
const CHUNK_STALL_TICKS: u64 = 200;

/// Stalled columns the sender forces an inline build for in one pass. Kept at
/// one so last-resort recovery never freezes the server tick thread.
const CHUNK_STALL_FORCED_PER_PASS: usize = 1;

/// Individual stall lines one episode may print before it collapses into a
/// count, so a full-window stall cannot flood the log.
const CHUNK_STALL_LOG_LIMIT: usize = 8;

/// Chunk columns reported as stalled past [`CHUNK_STALL_TICKS`].
static CHUNK_STALL_REPORTED: AtomicU64 = AtomicU64::new(0);

/// Frames built inline because the bounded wait expired — the observable
/// last-resort path, never the normal one.
static CHUNK_STALL_FORCED: AtomicU64 = AtomicU64::new(0);

/// One owed column's stall record.
#[derive(Clone, Copy)]
struct ChunkStallMark {
    /// The tick the sender first found the column owed and unsent.
    since: u64,
    /// The stall was already reported, so the episode logs once.
    reported: bool,
}

/// Per-connection stall marks keyed by `(eid, chunkX, chunkZ)`. Entries live
/// only while their column is owed: [`chunk_stall_sweep`] prunes everything the
/// sender no longer owes, so the map holds at most one window per connection.
fn chunk_stall_marks() -> &'static Mutex<HashMap<(i32, i32, i32), ChunkStallMark>> {
    &server_stores_root().chunk_stall_marks
}

/// Age this connection's unresolvable columns and return the ones past
/// [`CHUNK_STALL_TICKS`]. Only columns the sender already picked and could not
/// resolve are tracked ([`chunk_stall_note_unresolved`]), so the cost is the
/// stalled set, not the window. A column that reaches the threshold is logged
/// once per episode; the return value is what lets the send pass escalate it to
/// an inline build, so a chunk can never be silently withheld from a player
/// standing next to it.
fn chunk_stall_sweep(
    eid: i32,
    owed: &megu_core::coords::CoordSet<(i32, i32)>,
    tick: u64,
) -> HashSet<(i32, i32)> {
    let mut marks = chunk_stall_marks()
        .lock_unpoison();
    // A column that was delivered or left the window closes its episode, so a
    // later stall starts from a fresh `since` and reports again.
    marks.retain(|&(e, cx, cz), _| e != eid || owed.contains(&(cx, cz)));
    let mut stalled: HashSet<(i32, i32)> = HashSet::new();
    let mut fresh: Vec<(i32, i32, u64)> = Vec::new();
    for (&(e, cx, cz), mark) in marks.iter_mut() {
        if e != eid {
            continue;
        }
        let waited = tick.saturating_sub(mark.since);
        if waited < CHUNK_STALL_TICKS {
            continue;
        }
        stalled.insert((cx, cz));
        if !mark.reported {
            mark.reported = true;
            fresh.push((cx, cz, waited));
        }
    }
    if fresh.is_empty() {
        return stalled;
    }
    CHUNK_STALL_REPORTED.fetch_add(fresh.len() as u64, Ordering::Relaxed);
    // Deterministic order so a repeated stall logs the same columns.
    fresh.sort_unstable();
    for (cx, cz, waited) in fresh.iter().take(CHUNK_STALL_LOG_LIMIT) {
        eprintln!(
            "[chunk-stall] player={eid} chunk=({cx},{cz}) has been picked and undeliverable for \
             {waited} ticks; escalating to an inline frame build"
        );
    }
    if fresh.len() > CHUNK_STALL_LOG_LIMIT {
        eprintln!(
            "[chunk-stall] player={eid} {} more columns stalled past {CHUNK_STALL_TICKS} ticks",
            fresh.len() - CHUNK_STALL_LOG_LIMIT
        );
    }
    stalled
}

/// Open a stall episode for every column the sender picked and could not
/// resolve, so the next pass ages it toward [`CHUNK_STALL_TICKS`]. An existing
/// episode keeps its original tick: the wait is measured from the first failed
/// pick, not the latest. One lock per pass rather than per chunk.
fn chunk_stall_note_unresolved(eid: i32, unresolved: &[(i32, i32)], tick: u64) {
    if unresolved.is_empty() {
        return;
    }
    let mut marks = chunk_stall_marks()
        .lock_unpoison();
    for &c in unresolved {
        marks.entry((eid, c.0, c.1)).or_insert(ChunkStallMark {
            since: tick,
            reported: false,
        });
    }
}


// === Consolidated from play_protocol_part_10.rs ===

/// The locked half of `sendNextChunks`: window reconcile, pending feed,
/// vanilla quota selection, and the batch write. `resolve` inside
/// `select_batch` is the port's `ChunkMap.getChunk` — a cache `Hit` is a
/// `LevelChunk` that can go out now, a `Miss` stays pending exactly like a
/// chunk that has not reached FULL.
#[allow(clippy::too_many_arguments)]
fn chunk_send_pass_locked(
    client: &Client,
    sock: &mut ChunkSock<'_>,
    seen: &mut EntityIntSet,
    ack: &mut ChunkFeedback,
    sent: &mut HashSet<(i32, i32)>,
    gen: &mut GenSources,
    dim: DimId,
    window: ChunkWindow,
    occluded: bool,
    allow_generate: bool,
    announce_center: bool,
    // Entity pairing reads both while the sender locks are held; they are
    // sampled before the locks so the pass never nests `pos`/`view` inside
    // `seen → ack → chunks → gen`.
    player: (f64, f64),
    view: i32,
    ready_frames: &megu_core::coords::CoordMap<(i32, i32), Arc<[u8]>>,
    // The window's unsent chunks as `warm_chunk_frames` resolved them this
    // tick. Only `sent` can change between that read and this pass, and it only
    // grows (the unloads below drop chunks the window does not contain), so
    // membership is re-checked against `sent` rather than rescanning the box.
    window_unsent: &megu_core::coords::CoordSet<(i32, i32)>,
) -> bool {
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let compression = sock.with(|s| socket_compression(s));
    // Latch vanilla's `PlayerConnection.isMemoryConnection()` input from the
    // peer address once per connection (a respawn rebuilds `ack`, so it
    // re-latches next pass): a loopback peer is this process's own player, which
    // banks quota at its own ramp instead of the seeded nine chunks a tick.
    if !ack.local_known() {
        let local = sock.with(|s| s.peer_addr().is_ok_and(|a| a.ip().is_loopback()));
        ack.set_local(local);
    }
    let previous = sock
        .with(|s| with_play_wire(s, |play| play.chunk_delivery.note_window(window)))
        .flatten();
    // Chunks leaving the window get an explicit unload — vanilla keeps client
    // memory bounded and the set now means exactly "chunks the client holds".
    for c in window.leaving(previous, sent) {
        let mut p = Vec::with_capacity(8);
        p.extend_from_slice(&c.1.to_be_bytes()); // wire order: chunkZ, chunkX
        p.extend_from_slice(&c.0.to_be_bytes());
        if sock.with(|s| send_packet(s, 0x21, p)).is_err() {
            return true;
        }
        sent.remove(&c);
    }
    // `gen` keeps the window plus a one-chunk halo: a held chunk's light still
    // reads neighbour emitters after that neighbour leaves the send window.
    let keep = i64::from(window.radius) + 2;
    let (wx, wz) = (i64::from(window.center.0), i64::from(window.center.1));
    gen.retain(|&(x, z), _| (i64::from(x) - wx).abs() <= keep && (i64::from(z) - wz).abs() <= keep);
    // Defense-in-depth bound: `sent` may never hold more than one window bounding
    // box; the prune above enforces it, this retain is the invariant.
    if sent.len() > sent_chunks_bound(window.radius) {
        sent.retain(|&c| window.contains(c));
    }
    // The centre update is not part of a batch, but it is the answer a view
    // request waits for even when nothing new is sent.
    if (announce_center || previous.is_some_and(|old| old.center != window.center))
        && !announce_chunk_cache_center(sock, window.center)
    {
        return true;
    }
    // Feed `pendingChunks`: vanilla's `ChunkMap.updateChunkTracking` marks a
    // chunk pending the moment it reaches `FULL` — the column exists for this
    // client — and `sendNextChunks` resolves each entry through
    // `ChunkMap.getChunk`, keeping the ones that are not there yet. Admission
    // therefore asks about the *column*, never the connection-local `gen`: gating
    // it on `chunk_light_settled` silently withheld a generated chunk the frame
    // builder can light on demand, so a join streamed the login burst and then
    // starved. A column worldgen has not reached yet is admitted under
    // `allow_generate`; without it only generated columns are tracked.
    for &c in window_unsent {
        if ack.pending_contains(c) {
            continue;
        }
        if !allow_generate && !spectator_chunk_allowed(dim, c.0, c.1) {
            continue;
        }
        ack.mark_pending(c);
    }
    ack.retain_pending(|c| window.contains(c) && !sent.contains(&c));
    ack.retain_gated_sent(|c| window.contains(c));
    // Observable stall accounting: a column the sender picked and still cannot
    // resolve past `CHUNK_STALL_TICKS` is reported once and escalated inline.
    let stalled = chunk_stall_sweep(client.eid, window_unsent, tick);
    let mut forced_builds = 0usize;
    // Columns an escalated inline build produced: their light may predate a
    // neighbour's emitters, so they stay out of the gated-sent relight skip.
    let mut forced_chunks: HashSet<(i32, i32)> = HashSet::new();
    // Picks this pass could not resolve; the next pass ages their stall episode.
    let mut unresolved: Vec<(i32, i32)> = Vec::new();
    let tx_budget = sock.with(|s| socket_chunk_send_budget(s));
    let mut batch_bytes = 0usize;
    let mut budget_hit = false;
    let batch = if tx_budget == 0 {
        Vec::new()
    } else {
        ack.select_batch(window.center, tick, |c| {
            if budget_hit {
                return None;
            }
            let frame = match chunk_frame_lookup(compression, gen, dim, c.0, c.1, occluded) {
                ChunkFrameLookup::Hit(frame) => Some(frame),
                // If live fluid/block ticks bumped `chunk_versions_3x3` between
                // worker completion and send lookup, deliver the already-built
                // background frame without blocking the connection thread.
                ChunkFrameLookup::Miss(plan) => match ready_frames.get(&c) {
                    Some(frame) => Some(Arc::clone(frame)),
                    // Bounded wait exhausted: settle the 3x3 emitters the frame's
                    // light reads from the shared cache and build inline. This is
                    // the last resort that keeps `pendingChunks` draining when a
                    // neighbour's emitters never land in `gen`, and it is counted
                    // and logged rather than silent.
                    None if stalled.contains(&c) && forced_builds < CHUNK_STALL_FORCED_PER_PASS => {
                        forced_builds += 1;
                        forced_chunks.insert(c);
                        CHUNK_STALL_FORCED.fetch_add(1, Ordering::Relaxed);
                        chunk_packet_cache()
                            .lock_unpoison()
                            .seed_emitters(current_gen_seq(), dim, occluded, &[c], gen);
                        Some(build_chunk_frame_inline(*plan, gen, compression))
                    }
                    None => {
                        unresolved.push(c);
                        None
                    }
                },
            }?;
            if batch_bytes > 0 && batch_bytes.saturating_add(frame.len()) > tx_budget {
                budget_hit = true;
                return None;
            }
            batch_bytes = batch_bytes.saturating_add(frame.len());
            Some(frame)
        })
    };
    chunk_stall_note_unresolved(client.eid, &unresolved, tick);
    if !batch.is_empty() {
        if sock.with(|s| send_packet(s, 0x0d, vec![])).is_err() {
            return true;
        }
        let player_chunk = (spatial_chunk_coord(player.0), spatial_chunk_coord(player.1));
        // One snapshot read per batch — the interest sweep republishes it
        // every tick, and pairing must not re-lock per chunk.
        let interest = server_stores_root().interest_snapshot.lock_unpoison().clone();
        // Chunks delivered with settled light encode it, so their neighbours
        // already had the emitters recorded and the resend would repeat
        // identical bytes; `note_chunk_delivered` still collects dirty
        // neighbours for the ungated sends (pre-play initial stream, lane
        // resends) and for frames the bounded-wait fallback built early.
        let mut dirty: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        let mut delivered = 0usize;
        for ((cx, cz), frame) in &batch {
            if sock
                .with(|s| write_shared_frame_arc(s, frame.clone()))
                .is_err()
            {
                return true;
            }
            delivered += 1;
            note_chunk_delivered(sock, sent, gen, &mut dirty, dim, *cx, *cz);
            if !forced_chunks.contains(&(*cx, *cz)) {
                ack.mark_gated_sent((*cx, *cz));
            }
            // Vanilla `ServerEntity.sendPairingData`: entities whose chunk
            // just went out spawn in the same batch, spawn + data +
            // equipment bundled, instead of waiting for the interest sweep.
            pair_chunk_entities(
                client,
                seen,
                sock,
                dim,
                *cx,
                *cz,
                player,
                player_chunk,
                view,
                interest.as_deref(),
            );
        }
        // A neighbour lit before this batch could not see the emitters
        // generated now, so its light is recomputed and re-sent — but only
        // for chunks that were NOT themselves sent under the settled gate:
        // a gated chunk's neighbours already had its emitters recorded when
        // they went out, so resending them would repeat identical bytes.
        for (cx, cz) in dirty {
            if !sent.contains(&(cx, cz)) || ack.gated_sent_contains((cx, cz)) {
                continue;
            }
            let __t = chunkprof::enabled().then(std::time::Instant::now);
            let pkt = update_light_packet_lane(
                dim,
                cx,
                cz,
                gen,
                occluded
                    .then(|| underground_occlude_ceil(dim, cx, cz))
                    .flatten(),
            );
            if let Some(t) = __t {
                use std::sync::atomic::Ordering;
                chunkprof::add(&chunkprof::RE_LIGHT, t);
                chunkprof::RE_LIGHT_N.fetch_add(1, Ordering::Relaxed);
            }
            if sock.with(|s| send_packet(s, 0x2a, pkt)).is_err() {
                return true;
            }
        }
        if sock.with(|s| send_packet(s, 0x0c, encode_chunk_batch_finished(delivered))).is_ok() {
            ack.sent_batch(Instant::now(), delivered);
        }
    }
    ack.has_pending() || window_unsent.iter().any(|c| !sent.contains(c))
}

/// Whether the light a column's frame would encode is already final — the
/// port's `FULL`. Vanilla reaches that state when the chunk and its
/// neighbourhood are generated and lit; here the proofs are:
///
/// - the live-light engine holds a settled, version-current result for it, or
/// - every chunk in its 3x3 emitter neighbourhood already has recorded
///   emitters in `gen` — or can never produce any for this client (an
///   ungenerated neighbour under `spectatorsGenerateChunks=off` legitimately
///   contributes nothing).
///
/// `gen` is checked before `settled_live_light` because the common case is
/// the cheap hashmap scan; the settled lookup is the fallback for chunks the
/// live engine already owns.
///
/// This answers a *scheduling* question, owned by `warm_chunk_frames`: whether
/// to spend delivery-pool and generation budget on the column now. It is not
/// the delivery admission test — that one is the column's own availability (see
/// `chunk_send_pass_locked`). The frame builder settles light on demand through
/// `stored_gen_sky_light` / `stored_gen_block_light`, so a neighbour whose
/// emitters are not cached yet must never withhold a generated chunk.
fn chunk_light_settled(
    dim: DimId,
    cx: i32,
    cz: i32,
    gen: &GenSources,
    allow_generate: bool,
) -> bool {
    let mut gen_complete = true;
    for dx in -1..=1 {
        for dz in -1..=1 {
            let (nx, nz) = (cx + dx, cz + dz);
            if gen.contains_key(&(nx, nz)) {
                continue;
            }
            if allow_generate || spectator_chunk_allowed(dim, nx, nz) {
                gen_complete = false;
                break;
            }
        }
        if !gen_complete {
            break;
        }
    }
    gen_complete || settled_live_light(dim, cx, cz).is_some()
}

/// The entity interest snapshot `interest_tick` publishes for chunk
/// pairing: vanilla's `ServerEntity.sendPairingData` fires when the chunk is
/// sent, which is earlier than the next interest sweep. Global, not
/// thread-local: the tick thread publishes it and both the tick sender and
/// connection-thread pumps read it.
struct InterestSnapshot {
    ents: Vec<TrackedSpawn>,
    index: InterestChunkIndex,
}

#[allow(clippy::too_many_arguments)]
fn pair_chunk_entities(
    client: &Client,
    seen: &mut EntityIntSet,
    sock: &mut ChunkSock<'_>,
    dim: DimId,
    cx: i32,
    cz: i32,
    player: (f64, f64),
    player_chunk: (i32, i32),
    view: i32,
    snapshot: Option<&InterestSnapshot>,
) {
    let Some(snapshot) = snapshot else {
        return;
    };
    let Some(&(start, end)) = snapshot.index.ranges.get(&(dim, cx, cz)) else {
        return;
    };
    for &entity_index in &snapshot.index.order[start..end] {
        let entity = &snapshot.ents[entity_index];
        let eid = entity.eid;
        if seen.contains(&eid)
            || !interest_entity_eligible(client, entity, dim, player, player_chunk, view)
        {
            continue;
        }
        // The same bundle `sync_entity_interest_indexed_inner` emits:
        // spawn + data + equipment inside one bundle delimiter pair.
        let packets = entity.spawn.packets();
        let bundled = packets.len() > 1;
        let mut delivered = true;
        sock.with(|s| {
            if bundled && send_packet(s, 0x00, encode_play_bundle_delimiter().1).is_err() {
                delivered = false;
                return;
            }
            for (id, body) in packets {
                if id == 0x01 {
                    with_play_wire(s, |play| play.remember_spawn(&body));
                }
                if send_packet(s, id, body).is_err() {
                    delivered = false;
                    return;
                }
            }
            if bundled && send_packet(s, 0x00, encode_play_bundle_delimiter().1).is_err() {
                delivered = false;
            }
        });
        if delivered {
            seen.insert(eid);
        }
    }
}

/// Skip one **unnamed-root** network NBT value (the shape carried inside a
/// `minecraft:dimension_type` registry entry) starting at `*p`. Returns false on any
/// truncation or absurd length, so a corrupt `config_packets.bin` fails closed rather than
/// handing out a wrong dimension id.
fn nbt_wire_skip(data: &[u8], p: &mut usize, depth: usize) -> bool {
    if depth > 32 || *p >= data.len() {
        return false;
    }
    let tag = data[*p];
    *p += 1;
    nbt_wire_value(data, p, tag, depth)
}
/// Skip the *payload* of a value whose tag byte has already been consumed.
/// Delegates to `megu_core::nbt_wire` — the canonical iterative, allocation-
/// free skipper — so hostile shapes fail closed under `NbtWireLimits` instead
/// of looping: `TAG_List(TAG_End, 1 << 20)` is a list of zero-byte elements
/// that used to burn ~1M iterations per frame, and `elem == 0 && n != 0` is
/// rejected outright as `InvalidEmptyElementList`.
fn nbt_wire_value(data: &[u8], p: &mut usize, tag: u8, _depth: usize) -> bool {
    if *p > data.len() {
        return false;
    }
    let Ok(consumed) = megu_core::nbt_wire::skip_nbt_payload(
        tag,
        &data[*p..],
        megu_core::nbt_wire::NbtWireLimits::default(),
    ) else {
        return false;
    };
    *p += consumed;
    true
}

/// The `dimension_type` registry ids from the exchange stream actually sent,
/// indexed by `DimId::index()`.
///
/// The registry order is a property of that stream, not of this port's slot order:
/// `Overworld = 0`, `End = 2`, `Nether = 3` (slot 1 is `overworld_caves`, which the server
/// never sends a player to). Reading the blob keeps the wire id and the 0x2b/0x47 payload in
/// agreement if the blob is ever regenerated with a different order.
fn parse_dim_type_wire_ids() -> Option<[i32; 3]> {
    for (id, packet) in load_config_packets() {
        if id != 0x07 {
            continue;
        }
        let (name, body) = config_registry_header(&packet)?;
        if name != "minecraft:dimension_type" {
            continue;
        }
        return dim_wire_ids_from_entries(registry_wire_entries(body)?);
    }
    None
}

/// Map `dimension_type` registry entry names to their wire ids, indexed by
/// `DimId::index()`. A datapack dimension can register a slot >= 3 whose
/// canonical id also appears as a registry entry name; the pinned table only
/// has room for the three vanilla ids, so out-of-range slots are skipped
/// rather than indexing past the array.
fn dim_wire_ids_from_entries(entries: Vec<(&str, &[u8])>) -> Option<[i32; 3]> {
    let mut ids = [-1i32; 3];
    for (index, (entry, _)) in entries.into_iter().enumerate() {
        if let Some(dim) = DimId::parse_dimension_id(entry) {
            if dim.index() < ids.len() {
                ids[dim.index()] = index as i32;
            }
        }
    }
    ids.iter().all(|&id| id >= 0).then_some(ids)
}

static DIM_WIRE_IDS: OnceLock<Option<[i32; 3]>> = OnceLock::new();
/// Fallback for a server started without a readable `config_packets.bin`: the ids in the
/// pinned blob this crate ships. The unit test asserts these are the values actually parsed.
const DIM_WIRE_IDS_FALLBACK: [i32; 3] = [0, 3, 2];
fn dim_type_wire_ids() -> [i32; 3] {
    *DIM_WIRE_IDS
        .get_or_init(parse_dim_type_wire_ids)
        .as_ref()
        .unwrap_or(&DIM_WIRE_IDS_FALLBACK)
}
fn dim_type_wire_id(dim: DimId) -> i32 {
    if dim.is_vanilla() {
        return dim_type_wire_ids()[dim.index()];
    }
    // A custom dimension answers the index its `dimension_type` holds in the merged
    // registry — where its datapack's type file landed or where
    // `append_custom_dimension_types` appended it — never a slot number.
    let Some(spec) = worldgen::dimension_spec(dim) else {
        return dim_type_wire_ids()[0];
    };
    let found = dim_type_entry_ids()
        .lock_unpoison()
        .get(spec.type_key)
        .copied();
    found.unwrap_or_else(|| dim_type_wire_ids()[0])
}

/// 0x2b Join Game. Every dimension type the client can be moved into is declared so a
/// later 0x47 Respawn can name one the client already knows; the spawn info carries the
/// dimension the player actually starts in.
fn hardcore_enabled() -> bool {
    std::env::var("MEGU_HARDCORE")
        .ok()
        .as_deref()
        .and_then(ops_bool_str)
        .unwrap_or(false)
}

fn join_game(dim: DimId, gm: u8, eid: i32) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&eid.to_be_bytes());
    p.push(u8::from(hardcore_enabled()));
    let dimensions = DimId::all_registered();
    write_varint(&mut p, dimensions.len() as i64);
    for d in dimensions {
        write_str(&mut p, d.dimension_id());
    }
    write_varint(&mut p, live_max_players() as i64);
    write_varint(&mut p, i64::from(live_view_distance()));
    write_varint(&mut p, i64::from(live_simulation_distance()));
    p.push(0);
    p.push(1);
    p.push(0);
    p.extend_from_slice(&spawn_info_dim(dim, gm));
    p.push(0); // secure chat off
    p
}

/// The spawn-info sub-struct shared by 0x2b Join Game and 0x47 Respawn. `dim_type` is the
/// registry id from `config_packets.bin` (NOT `DimId::index()`), and the name is the
/// dimension's resource id.
fn spawn_info_dim(dim: DimId, gm: u8) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, dim_type_wire_id(dim) as i64);
    write_str(&mut p, dim.dimension_id());
    // `hashedSeed` is `BiomeManager.obfuscateSeed(levelSeed)`: the client's
    // biome zoom reads it, so a zero here shifts every biome-blend boundary.
    p.extend_from_slice(
        &crate::generation_math::biome_zoom_seed(WORLD_SEED.load(Ordering::Relaxed)).to_be_bytes(),
    );
    p.push(gm);
    p.push(255); // prev -1

    // `isDebug`/`isFlat` are level-data flags — `PrimaryLevelData`'s worldgen
    // type — so every dimension's spawn info answers the world's overworld
    // preset, not the dimension's own generator.
    let (is_debug, is_flat) = worldgen::world_spawn_flags();
    p.push(u8::from(is_debug));
    p.push(u8::from(is_flat));
    p.push(0); // no death loc
    write_varint(&mut p, 0);
    p
}


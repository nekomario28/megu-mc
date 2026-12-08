// EXPLODE-OWNER fixtures: one `Level.explode` owner, and the four verified
// mechanic defects it fixes, plus the mod-facing entry's parity with TNT.
//
// Every fixture writes its own explicit overlay cells so the blast ray, the
// exposure rays and the assertions read the same world, and `OwnerWorld`
// restores every shared store on `Drop` so a failed assertion cannot leave the
// next test a half-destroyed world.
use super::*;
    use std::io::Read;

    /// Save/restore for every shared store these fixtures touch. Restored on
    /// `Drop`.
    struct OwnerWorld {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        primed: Vec<Primed>,
        drops: Vec<Drop>,
        xps: Vec<Xp>,
        queue: std::collections::VecDeque<MegaBlastJob>,
        clients: Vec<Arc<Client>>,
        mobs: Vec<Arc<Mob>>,
        hurt_amounts: HashMap<i32, f32>,
        extras: HashMap<String, ExecTag>,
        rng: u64,
        tile_drops: u8,
        difficulty: u8,
    }

    impl OwnerWorld {
        fn take() -> Self {
            let tile_drops = GR_DO_TILE_DROPS.swap(1, Ordering::Relaxed);
            // The blast damage is paid at the normal-difficulty factor, so a
            // fixture never depends on the ambient server difficulty.
            let difficulty = DIFFICULTY.swap(2, Ordering::Relaxed);
            // One store per statement: each guard is released before the next
            // store is locked, so the fixture never holds two at once.
            let world = world().take_all();
            let primed = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
            let drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
            let xps = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
            let queue =
                std::mem::take(&mut *mega_blast_queue().lock().unwrap_or_else(|e| e.into_inner()));
            let clients = std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
            let mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
            let hurt_amounts =
                std::mem::take(&mut *mob_last_hurt_amount().lock().unwrap_or_else(|e| e.into_inner()));
            let extras = std::mem::take(
                &mut *data_entity_extras()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            );
            let rng = world_rng::saved_state();
            Self {
                world,
                primed,
                drops,
                xps,
                queue,
                clients,
                mobs,
                hurt_amounts,
                extras,
                rng,
                tile_drops,
                difficulty,
            }
        }
    }

    impl std::ops::Drop for OwnerWorld {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *lk(primed()) = std::mem::take(&mut self.primed);
            *lk(drops()) = std::mem::take(&mut self.drops);
            *lk(xps()) = std::mem::take(&mut self.xps);
            *lk(mega_blast_queue()) = std::mem::take(&mut self.queue);
            *lk(clients()) = std::mem::take(&mut self.clients);
            *lk(mobs()) = std::mem::take(&mut self.mobs);
            *lk(mob_last_hurt_amount()) = std::mem::take(&mut self.hurt_amounts);
            *data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.extras);
            world_rng::restore(self.rng);
            GR_DO_TILE_DROPS.store(self.tile_drops, Ordering::Relaxed);
            DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
        }
    }

    /// The registry id of a vanilla entity, read from the same data table the
    /// production paths use.
    fn etype_named(name: &str) -> i64 {
        (0..2048i64)
            .find(|id| entity_spec_by_id(*id).is_some_and(|spec| spec.name == name))
            .unwrap_or_else(|| panic!("the entity registry has {name}"))
    }

    fn live_mob_at(eid: i32, etype: i64, dim: DimId, pos: [f64; 3]) -> Arc<Mob> {
        let past = Instant::now() - Duration::from_secs(10);
        let mob = Arc::new(Mob {
            dim,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((pos[0], pos[1], pos[2], 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(past),
            hurt_at: Mutex::new(past),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        });
        lk(mobs()).push(Arc::clone(&mob));
        mob
    }

    /// Write `st` into every cell of the `(2*half+1)^3` cube centred on `at`,
    /// bypassing `set_block` so explicit air stays in the overlay and the blast
    /// never evaluates worldgen inside its own bounds.
    fn fill_cube(dim: DimId, at: (i32, i32, i32), half: i32, st: u32) {
        let mut w = world().write_all();
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                let c = w.entry((dim, x >> 4, z >> 4)).or_default();
                for y in at.1 - half..=at.1 + half {
                    c.insert(local_idx(x, y, z), st);
                }
            }
        }
    }

    /// The cells of the cube that the blast cleared (pre-state `st`, now air).
    fn cleared_cells(dim: DimId, at: (i32, i32, i32), half: i32, st: u32) -> Vec<[i32; 3]> {
        let mut out = Vec::new();
        for x in at.0 - half..=at.0 + half {
            for y in at.1 - half..=at.1 + half {
                for z in at.2 - half..=at.2 + half {
                    let now = block_at_dim(dim, x, y, z);
                    if now == 0 && st != 0 {
                        out.push([x, y, z]);
                    }
                }
            }
        }
        out
    }

    /// The cleared cells of one horizontal `st` layer: `(2*half+1)^2` cells at
    /// `at`'s y. A blast crater's radius shows up here without counting unwritten
    /// worldgen cells the way a cube scan would.
    fn cleared_layer(dim: DimId, at: (i32, i32, i32), half: i32) -> Vec<[i32; 3]> {
        let mut out = Vec::new();
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                if block_at_dim(dim, x, at.1, z) == 0 {
                    out.push([x, at.1, z]);
                }
            }
        }
        out
    }

    fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }

    /// `Explosion.hurtEntities` reaches mobs, not only players, and pays the
    /// vanilla exposure arithmetic: an unobstructed blast costs the mob the
    /// impact formula's amount while a wall between them costs nothing.
    #[test]
    fn explosion_damage_reaches_mobs_with_vanilla_exposure_math() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = OwnerWorld::take();
        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        // Use skeleton (0 natural armor) so the test measures raw exposure math
        // without Zombie's 2 natural armor points reducing the blast damage.
        let skeleton = etype_named("minecraft:skeleton");
        let dim = DimId::Overworld;
        let at = (830_000, 100, -830_000);
        let half = 14;
        fill_cube(dim, at, half, 0);
        // A stone shelf exactly one block under the blast's centre line: every
        // exposure ray from the mob box to the centre runs through open air.
        for x in at.0 - half..=at.0 + half {
            for z in at.2 - half..=at.2 + half {
                set_block_dim(dim, x, at.1 - 1, z, stone);
            }
        }
        let origin = [f64::from(at.0) + 0.5, f64::from(at.1) + 0.5, f64::from(at.2) + 0.5];
        let mob_pos = [f64::from(at.0) + 6.5, f64::from(at.1), f64::from(at.2) + 0.5];
        let mob = live_mob_at(950_001, skeleton, dim, mob_pos);
        let spec = entity_spec_by_id(skeleton).unwrap();
        let exposure = seen_percent(origin, mob_explosion_aabb(spec, mob_pos[0], mob_pos[1], mob_pos[2]), dim);
        assert_eq!(exposure, 1.0, "the fixture must leave the mob fully exposed");
        // Vanilla `Explosion.explode` (`dco.c` offsets 790..806) passes the
        // unscaled `getEntityDamageAmount` to `LivingEntity.hurt`; only
        // `Player.hurt` scales explosion damage by difficulty.
        let expected = explosion_damage_value(
            4.0,
            distance(origin, mob_pos),
            exposure,
        );
        assert!(expected > 1.0 && expected < 20.0, "fixture damage {expected} must not kill");

        explode_tnt(dim, origin, 4.0);

        let lost = 20.0 - *lk(&mob.hp);
        assert!(
            (lost - expected).abs() < 1e-3,
            "a blast at power 4 six blocks away must pay {expected} to the mob, not {lost}"
        );

        // A wall between the blast and the mob blocks every exposure ray: no
        // damage, and the mob keeps the health it has.
        let hp_before = *lk(&mob.hp);
        let wall = at.0 + 3;
        for dy in -2..=3 {
            for dz in -2..=2 {
                set_block_dim(dim, wall, at.1 + dy, at.2 + dz, stone);
            }
        }
        explode_tnt(dim, origin, 4.0);
        assert_eq!(
            *lk(&mob.hp),
            hp_before,
            "a fully occluded blast pays nothing to the mob behind the wall"
        );
    }

    /// `Creeper.explodeCreeper`: the radius doubles when the creeper's
    /// `powered` entity-data slot is set, so the same fixture loses twice the
    /// blast volume for a charged creeper as for an ordinary one.
    #[test]
    fn charged_creeper_power_doubles_normal() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = OwnerWorld::take();
        assert_eq!(creeper_explosion_power(false), 3.0);
        assert_eq!(creeper_explosion_power(true), 6.0);
        // `powered` is vanilla's entity-data byte: unset reads false, and the
        // `/data` NBT shape the creeper reads back flips it.
        assert!(!creeper_powered(960_001));
        let mut reader = brigadier::StringReader::new("{powered:1b}");
        let tag = execute_read_snbt(&mut reader, 0).expect("the powered byte parses");
        data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("e:960001".to_owned(), tag);
        assert!(creeper_powered(960_001));

        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        let dim = DimId::Overworld;
        let creeper = etype_named("minecraft:creeper");
        let ordinary = (862_000, 100, -862_000);
        let charged = (884_000, 100, -884_000);
        let mut destroyed = Vec::new();
        for (eid, at) in [(960_002, ordinary), (960_001, charged)] {
            fill_cube(dim, at, 12, stone);
            let origin = [
                f64::from(at.0) + 0.5,
                f64::from(at.1) + 0.5,
                f64::from(at.2) + 0.5,
            ];
            live_mob_at(eid, creeper, dim, [origin[0], origin[1] - 1.0, origin[2]]);
            // Same blast-ray seed for both fixtures.
            world_rng::seed(0x5eed_c4ee);
            explode_creeper(dim, origin, eid);
            destroyed.push(cleared_cells(dim, at, 20, stone).len());
        }
        assert!(
            destroyed[0] > 0,
            "an ordinary creeper must destroy its own blast volume"
        );
        assert!(
            destroyed[1] > destroyed[0],
            "a charged creeper's power 6 must clear more than power 3 ({destroyed:?})"
        );
    }

    /// `EndCrystal.hurt` detonates a struck crystal at power 6, and a crystal
    /// destroyed *by* a blast does not re-enter it — the `IS_EXPLOSION`
    /// exclusion, which is what keeps a crystal field from chain-detonating.
    #[test]
    fn destroying_an_end_crystal_detonates_and_blast_death_does_not_chain() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = OwnerWorld::take();
        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        let dim = DimId::Overworld;
        let crystal = etype_named("minecraft:end_crystal");

        // 1) A direct hit detonates: the stone mass around the crystal opens up.
        let hit_at = (910_000, 100, -910_000);
        fill_cube(dim, hit_at, 10, stone);
        let centre = [
            f64::from(hit_at.0) + 0.5,
            f64::from(hit_at.1) + 0.5,
            f64::from(hit_at.2) + 0.5,
        ];
        live_mob_at(970_001, crystal, dim, centre);
        kill_mob(970_001, crystal, centre[0], centre[1], centre[2]);
        let direct = cleared_cells(dim, hit_at, 14, stone).len();
        assert!(
            direct > 100,
            "a destroyed end crystal must detonate at power 6 and clear its volume ({direct} cells)"
        );

        // 2) Blast death does not detonate: a power-4 TNT three blocks from a
        // crystal kills it, and no second power-6 crater appears beyond the
        // first blast's own radius. The fixture is open air over a stone floor,
        // so the exposure rays reach both the crystal and the blast centre and
        // the floor's cleared radius measures each crater.
        let blast_at = (930_000, 100, -930_000);
        let half = 20;
        fill_cube(dim, blast_at, half, 0);
        for x in blast_at.0 - half..=blast_at.0 + half {
            for z in blast_at.2 - half..=blast_at.2 + half {
                set_block_dim(dim, x, blast_at.1 - 1, z, stone);
            }
        }
        let origin = [
            f64::from(blast_at.0) + 0.5,
            f64::from(blast_at.1) + 0.5,
            f64::from(blast_at.2) + 0.5,
        ];
        let crystal_pos = [origin[0] + 3.0, origin[1], origin[2]];
        live_mob_at(970_002, crystal, dim, crystal_pos);
        explode_tnt(dim, origin, 4.0);
        assert!(
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .all(|mob| mob.eid != 970_002),
            "the blast must destroy the crystal"
        );
        let reach = 4.0 * 2.0 + 1.0;
        let floor = (blast_at.0, blast_at.1 - 1, blast_at.2);
        let beyond: Vec<[i32; 3]> = cleared_layer(dim, floor, half)
            .into_iter()
            .filter(|cell| {
                distance(
                    origin,
                    [
                        f64::from(cell[0]) + 0.5,
                        f64::from(cell[1]) + 0.5,
                        f64::from(cell[2]) + 0.5,
                    ],
                ) > reach
            })
            .collect();
        assert!(
            beyond.is_empty(),
            "a crystal destroyed by a blast must not detonate a second crater: {beyond:?}"
        );
    }

    /// The explosion knockback is vanilla's `push` impulse — an addition the
    /// client makes to its own delta movement — so it travels inside the
    /// explosion packet and the owner never sends a velocity replacement.
    #[test]
    fn explosion_knockback_is_an_additive_push_impulse_in_the_packet() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = OwnerWorld::take();
        // Direction and strength: `(1 - d) * exposure * (1 - resistance)` along
        // the normalized eye delta, in blocks per tick.
        assert_eq!(
            explosion_knockback_impulse([2.0, 0.0, 0.0], 0.5, 1.0, 0.0),
            [0.5, 0.0, 0.0]
        );
        assert_eq!(
            explosion_knockback_impulse([0.0, 4.0, 0.0], 0.75, 1.0, 0.0),
            [0.0, 0.25, 0.0]
        );
        assert_eq!(
            explosion_knockback_impulse([1.0, 0.0, 0.0], 0.5, 1.0, 1.0),
            [0.0; 3],
            "full blast resistance leaves the player where they stand"
        );
        assert_eq!(
            explosion_knockback_impulse([f64::NAN, 0.0, 0.0], 0.5, 1.0, 0.0),
            [0.0; 3],
            "a non-finite delta cannot launch a player"
        );

        // End to end: the impulse is what the explode packet carries, and no
        // 0x5a velocity packet arrives to replace the player's motion.
        let dim = DimId::Overworld;
        let at = (950_000, 100, -950_000);
        fill_cube(dim, at, 12, 0);
        let origin = [f64::from(at.0) + 0.5, f64::from(at.1) + 0.5, f64::from(at.2) + 0.5];
        let (mut client, mut peer) = crate::effect_tests::client_pair();
        client.eid = 980_001;
        *lk(&client.pos) = (origin[0] + 5.0, origin[1], origin[2], 0.0, 0.0, true);
        *lk(&client.dim) = dim;
        let client = Arc::new(client);
        lk(clients()).push(Arc::clone(&client));
        let (px, py, pz, ..) = *lk(&client.pos);
        let eye_y = client_eye_y(&client, dim, px, py, pz);
        let expected = explosion_knockback_impulse(
            [px - origin[0], eye_y - origin[1], pz - origin[2]],
            distance(origin, [px, py, pz]) / 8.0,
            1.0,
            0.0,
        );

        explode_tnt(dim, origin, 4.0);

        peer.set_read_timeout(Some(Duration::from_millis(80))).unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match peer.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        let frames = frame_ids(&buf);
        assert!(
            frames.iter().any(|(id, _)| *id == 0x20),
            "the blast must send the explode packet ({frames:?})"
        );
        assert!(
            !frames.iter().any(|(id, _)| *id == 0x5a),
            "explosion knockback is additive: no velocity packet may replace the player's motion"
        );
        let (_, body) = frames
            .iter()
            .find(|(id, _)| *id == 0x20)
            .expect("explode packet");
        let decoded = explode_packet_knockback(body);
        for axis in 0..3 {
            assert!(
                (decoded[axis] - expected[axis] as f32).abs() < 1e-6,
                "the packet must carry the vanilla impulse {expected:?}, got {decoded:?}"
            );
        }
        drop(peer);
    }

    /// A mod's explosive is the same machinery as vanilla TNT: at the same
    /// power the two produce the identical destroyed set and the identical mob
    /// damage, because both enter through `explode_level`.
    #[test]
    fn mod_explode_matches_vanilla_tnt_at_the_same_power() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = OwnerWorld::take();
        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        let dim = DimId::Overworld;
        let zombie = etype_named("minecraft:zombie");
        let mut outcomes = Vec::new();
        for (index, via_mod) in [false, true].into_iter().enumerate() {
            let at = (972_000 + index as i32 * 64, 100, -972_000);
            fill_cube(dim, at, 14, stone);
            let origin = [
                f64::from(at.0) + 0.5,
                f64::from(at.1) + 0.5,
                f64::from(at.2) + 0.5,
            ];
            let mob = live_mob_at(
                990_001 + index as i32,
                zombie,
                dim,
                [origin[0] + 5.0, origin[1], origin[2]],
            );
            world_rng::seed(0x5eed_7a17);
            let ran = if via_mod {
                live_mod_explode(LiveModExplosion {
                    dim: dim.raw(),
                    x: origin[0],
                    y: origin[1],
                    z: origin[2],
                    power: 4.0,
                    fire: false,
                    interaction: "tnt",
                    owner: None,
                    direct: None,
                    damage_type: "explosion",
                })
            } else {
                explode_tnt(dim, origin, 4.0);
                true
            };
            assert!(ran, "the blast must run");
            outcomes.push((cleared_cells(dim, at, 20, stone).len(), 20.0 - *lk(&mob.hp)));
        }
        assert!(outcomes[0].0 > 0, "the TNT fixture must destroy cells");
        assert_eq!(
            outcomes[0], outcomes[1],
            "a mod explosive at power 4 must match vanilla TNT's blocks and damage"
        );

        // A cause a mod invents is refused, and the world is untouched.
        let at = (980_000, 100, -980_000);
        fill_cube(dim, at, 8, stone);
        let before = cleared_cells(dim, at, 12, stone).len();
        assert!(!live_mod_explode(LiveModExplosion {
            dim: dim.raw(),
            x: f64::from(at.0) + 0.5,
            y: f64::from(at.1) + 0.5,
            z: f64::from(at.2) + 0.5,
            power: 4.0,
            fire: true,
            interaction: "block_with_decay",
            owner: None,
            direct: None,
            damage_type: "explosion",
        }));
        assert_eq!(
            cleared_cells(dim, at, 12, stone).len(),
            before,
            "a refused interaction must not mutate the world"
        );
    }

    /// `(id, payload)` for every uncompressed frame in `buf`:
    /// `VarInt length`, `VarInt id`, payload.
    fn frame_ids(buf: &[u8]) -> Vec<(i64, Vec<u8>)> {
        let mut frames = Vec::new();
        let mut at = 0usize;
        while at < buf.len() {
            let Some((len, body_at)) = varint_at(buf, at) else {
                break;
            };
            let end = body_at + len as usize;
            if end > buf.len() {
                break;
            }
            let Some((id, after_id)) = varint_at(&buf[..end], body_at) else {
                break;
            };
            frames.push((id, buf[after_id..end].to_vec()));
            at = end;
        }
        frames
    }

    fn varint_at(buf: &[u8], at: usize) -> Option<(i64, usize)> {
        let mut value = 0i64;
        let mut shift = 0u32;
        let mut i = at;
        while i < buf.len() && shift <= 35 {
            let byte = buf[i];
            value |= i64::from(byte & 0x7f) << shift;
            i += 1;
            if byte & 0x80 == 0 {
                return Some((value, i));
            }
            shift += 7;
        }
        None
    }

    /// The per-viewer knockback `ClientboundExplodePacket` carries, read out of
    /// the encoded payload: `x/y/z` doubles, `power` float, the cell list, then
    /// the three knockback floats.
    fn explode_packet_knockback(payload: &[u8]) -> [f32; 3] {
        let mut at = 8 * 3 + 4;
        let (count, next) = varint_at(payload, at).expect("cell count");
        at = next + count as usize * 3;
        [
            f32::from_be_bytes(payload[at..at + 4].try_into().unwrap()),
            f32::from_be_bytes(payload[at + 4..at + 8].try_into().unwrap()),
            f32::from_be_bytes(payload[at + 8..at + 12].try_into().unwrap()),
        ]
    }

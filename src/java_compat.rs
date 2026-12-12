//! One JVM owner and guarded Rust world ABI for pinned Fabric and NeoForge operations.
use crate::landing_types::{Loader, Request, Trample};
#[cfg(any(test, feature = "neoforge-events"))]
use crate::landing_types::{
    MutationOp, S1EventOutcome, FIRST_MOD_BLOCK_STATE_ID, ModRegistrySnapshot,
};
#[cfg(feature = "neoforge-events")]
use crate::landing_types::decode_mutation_batch;
#[cfg(test)]
use crate::landing_types::{FIRST_MOD_ITEM_ID, ModRegistry, ModRegistryEntry};
#[cfg(feature = "neoforge-events")]
use crate::landing_types::{
    decode_s3_response_batch, encode_s3_request_batch, S3BatchOp, S3TickRequest, S3_CAPACITY,
    S3_MAX_RECORDS,
};
#[cfg(feature = "neoforge-events")]
use crate::landing_types::{
    decode_s4_payload_batch, encode_s4_payload_batch, CustomPayloadEnvelope, S4_MAX_CHANNEL,
    S4_MAX_PAYLOAD, S4_PAYLOAD_CAPACITY,
};
#[cfg(all(test, feature = "neoforge-events"))]
use crate::landing_types::{S4ContainerOp, S4ContainerOutcome, S4ContainerSnapshot};
#[cfg(all(test, feature = "neoforge-events"))]
use jni::objects::JIntArray;
#[cfg(feature = "neoforge-events")]
use jni::{
    objects::{AutoLocal, JByteArray, JByteBuffer, JObjectArray, JStaticMethodID},
    signature::{Primitive, ReturnType},
};
use jni::{
    objects::{JClass, JObject, JString, JValue},
    sys::{jboolean, jint},
    InitArgsBuilder, JNIEnv, JNIVersion, JavaVM, NativeMethod,
};
#[cfg(feature = "neoforge-events")]
use std::sync::atomic::{AtomicU32, Ordering};
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::OnceLock,
    thread::{self, ThreadId},
};

#[cfg(all(unix, feature = "neoforge-events"))]
use std::os::unix::fs::DirBuilderExt;

static TRAMPLE: OnceLock<bool> = OnceLock::new();
static OWNER: OnceLock<ThreadId> = OnceLock::new();
static SERVER: OnceLock<bool> = OnceLock::new();
static COMMITTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ACTIVE: std::sync::Mutex<Option<Trample>> = std::sync::Mutex::new(None);

/// Java method invocations actually issued through the dispatch layer. JVM
/// lifecycle/bootstrap calls are excluded; the counter tracks the per-call
/// S1/S3/S4 and trample surface so tests can prove the idle path — a frozen
/// bootstrap that reported zero registered callbacks — never reaches JNI.
static JNI_DISPATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn note_jni_dispatch() {
    JNI_DISPATCHES.fetch_add(1, super::Ordering::Relaxed);
}

/// Dispatched Java invocations so far. The zero-callback fast path must
/// never move this counter.
#[cfg(test)]
pub(crate) fn jni_dispatch_count() -> u64 {
    JNI_DISPATCHES.load(super::Ordering::Relaxed)
}

#[cfg(any(test, feature = "neoforge-events"))]
const S1_MAX_FRAME_BYTES: usize = 256 * 1024;
#[cfg(any(test, feature = "neoforge-events"))]
const S1_MAX_MUTATIONS: usize = 4096;
#[cfg(any(test, feature = "neoforge-events"))]
const S1_MAX_MESSAGE_BYTES: usize = 4096;

#[cfg(any(test, feature = "neoforge-events"))]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchCommitReport {
    pub(crate) applied_blocks: usize,
    pub(crate) skipped_cas_blocks: usize,
    pub(crate) system_messages: Vec<(i32, String)>,
    pub(crate) registered_commands: Vec<String>,
}

#[cfg(any(test, feature = "neoforge-events"))]
fn validate_s1_state(state: u32) -> Result<(), String> {
    if state < FIRST_MOD_BLOCK_STATE_ID {
        if super::breg().is_some_and(|registry| (state as usize) < registry.state_count()) {
            return Ok(());
        }
    } else {
        #[cfg(feature = "neoforge-events")]
        if NEOFORGE.get().is_some_and(|runtime| {
            runtime.registry.entries().iter().any(|entry| {
                entry.registry == crate::landing_types::ModRegistry::Block
                    && entry.runtime_id == state
            })
        }) {
            return Ok(());
        }
    }
    Err(format!("invalid S1 block state {state}"))
}

#[cfg(any(test, feature = "neoforge-events"))]
fn validate_s1_outcome(outcome: &S1EventOutcome) -> Result<(), String> {
    if outcome.mutations.len() > S1_MAX_MUTATIONS {
        return Err("S1 mutation count exceeds limit".into());
    }
    if outcome.canceled
        && (!outcome.mutations.is_empty()
            || outcome.break_exp.is_some()
            || outcome.chat_message.is_some())
    {
        return Err("canceled S1 event has staged changes".into());
    }
    let mut bytes = outcome.chat_message.as_ref().map_or(0, String::len);
    if bytes > S1_MAX_MESSAGE_BYTES {
        return Err("S1 chat message exceeds limit".into());
    }
    for mutation in &outcome.mutations {
        match mutation {
            MutationOp::SetBlockIf {
                dim,
                pos,
                new_state,
                expected_state,
            } => {
                let dim = super::DimId::ALL
                    .get(usize::from(*dim))
                    .ok_or_else(|| format!("invalid S1 dimension slot {dim}"))?;
                super::check_modification_bounds(*dim, *pos)?;
                validate_s1_state(*new_state)?;
                if let Some(expected) = expected_state {
                    validate_s1_state(*expected)?;
                }
            }
            MutationOp::SendSystemMessage { message, .. } => {
                if message.len() > S1_MAX_MESSAGE_BYTES {
                    return Err("S1 system message exceeds limit".into());
                }
                bytes = bytes.saturating_add(message.len());
            }
            MutationOp::RegisterCommand { literal } => {
                if literal.len() > 32767 {
                    return Err("S1 command literal exceeds limit".into());
                }
                bytes = bytes.saturating_add(literal.len());
            }
        }
        if bytes > S1_MAX_FRAME_BYTES {
            return Err("S1 staged payload exceeds limit".into());
        }
    }
    Ok(())
}

/// Validate the entire ordered CAS sequence before committing any world edit.
/// The save guard encloses both phases, including cross-dimension writes.
/// The caller delivers side effects only after a successful commit.
#[cfg(any(test, feature = "neoforge-events"))]
pub(crate) fn apply_s1_outcome(outcome: S1EventOutcome) -> Result<BatchCommitReport, String> {
    validate_s1_outcome(&outcome)?;
    if outcome.canceled {
        return Ok(BatchCommitReport::default());
    }
    super::with_save_guard(|| {
        let mut staged = std::collections::HashMap::new();
        for mutation in &outcome.mutations {
            if let MutationOp::SetBlockIf {
                dim,
                pos: (x, y, z),
                new_state,
                expected_state,
            } = mutation
            {
                let dimension = super::DimId::ALL[usize::from(*dim)];
                let position = (dimension, *x, *y, *z);
                let current = *staged
                    .entry(position)
                    .or_insert_with(|| super::block_at_dim(dimension, *x, *y, *z));
                if expected_state.is_some_and(|expected| expected != current) {
                    return Err(format!(
                        "S1 CAS precondition failed at {dimension:?} ({x}, {y}, {z})"
                    ));
                }
                staged.insert(position, *new_state);
            }
        }
        let mut report = BatchCommitReport::default();
        for mutation in outcome.mutations {
            match mutation {
                MutationOp::SetBlockIf {
                    dim,
                    pos: (x, y, z),
                    new_state,
                    expected_state: _,
                } => {
                    let dim = super::DimId::ALL[usize::from(dim)];
                    // Every ordered CAS has already passed preflight under the
                    // save guard. Block callbacks may edit a later CAS target,
                    // so rechecking mid-commit could leave a partial batch.
                    // All validated positions are writable with no second CAS.
                    super::set_block_if_dim(dim, x, y, z, new_state, None);
                    super::note_block_update_dim(dim, x, y, z, super::block_at_dim(dim, x, y, z));
                    report.applied_blocks += 1;
                }
                MutationOp::SendSystemMessage {
                    player_eid,
                    message,
                } => {
                    report.system_messages.push((player_eid, message));
                }
                MutationOp::RegisterCommand { literal } => report.registered_commands.push(literal),
            }
        }
        Ok(report)
    })
}

#[cfg(feature = "neoforge-events")]
pub(crate) enum S1Event<T> {
    BlockBreak {
        dim: u8,
        pos: (i32, i32, i32),
        state: u32,
        player: (i32, T),
        exp_to_drop: i32,
    },
    BlockPlace {
        dim: u8,
        pos: (i32, i32, i32),
        replaced: u32,
        placed: u32,
        against: u32,
        player: (i32, T),
    },
    PlayerLogin(i32, T),
    PlayerLogout(i32, T),
    ServerChat {
        player: (i32, T),
        raw_text: T,
    },
    Command {
        dim: u8,
        pos: (i32, i32, i32),
        name: T,
        literal: T,
    },
    RegisterCommands,
    RightClickBlock {
        dim: u8,
        pos: (i32, i32, i32),
        state: u32,
        face: i32,
        hand: i32,
        player: (i32, T),
    },
    LivingDeath,
    EntityJoinLevel {
        dim: u8,
        loaded_from_disk: bool,
    },
}

/// Dispatch a NeoForge S1 event on the JVM owner. This is staging only. A
/// Java exception or an invalid wire batch returns no outcome to commit.
#[cfg(feature = "neoforge-events")]
pub(crate) fn dispatch_s1_event(
    env: &mut JNIEnv,
    hooks: &JClass,
    event: S1Event<impl AsRef<str>>,
) -> Result<S1EventOutcome, String> {
    if OWNER.get() != Some(&thread::current().id()) {
        return Err("S1 dispatch requires the JVM owner thread".into());
    }
    note_jni_dispatch();
    let wire = env.with_local_frame(16, |env| -> jni::errors::Result<String> {
        // Java's int carries the same 32 bits as each u32 block state ID.
        let result = match event {
            S1Event::BlockBreak {
                dim,
                pos: (x, y, z),
                state,
                player: (eid, name),
                exp_to_drop,
            } => {
                let name = env.new_string(name.as_ref())?;
                env.call_static_method(
                    hooks,
                    "dispatchBlockBreakEncoded",
                    "(IIIIIILjava/lang/String;I)Ljava/lang/String;",
                    &[
                        JValue::Int(i32::from(dim)),
                        JValue::Int(x),
                        JValue::Int(y),
                        JValue::Int(z),
                        JValue::Int(state as i32),
                        JValue::Int(eid),
                        JValue::Object(&name),
                        JValue::Int(exp_to_drop),
                    ],
                )
            }
            S1Event::BlockPlace {
                dim,
                pos: (x, y, z),
                replaced,
                placed,
                against,
                player: (eid, name),
            } => {
                let name = env.new_string(name.as_ref())?;
                env.call_static_method(
                    hooks,
                    "dispatchBlockPlaceEncoded",
                    "(IIIIIIIILjava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Int(i32::from(dim)),
                        JValue::Int(x),
                        JValue::Int(y),
                        JValue::Int(z),
                        JValue::Int(replaced as i32),
                        JValue::Int(placed as i32),
                        JValue::Int(against as i32),
                        JValue::Int(eid),
                        JValue::Object(&name),
                    ],
                )
            }
            S1Event::PlayerLogin(eid, ref name) | S1Event::PlayerLogout(eid, ref name) => {
                let name = env.new_string(name.as_ref())?;
                let method = if matches!(event, S1Event::PlayerLogin(..)) {
                    "dispatchPlayerLoginEncoded"
                } else {
                    "dispatchPlayerLogoutEncoded"
                };
                env.call_static_method(
                    hooks,
                    method,
                    "(ILjava/lang/String;)Ljava/lang/String;",
                    &[JValue::Int(eid), JValue::Object(&name)],
                )
            }
            S1Event::ServerChat {
                player: (eid, name),
                raw_text,
            } => {
                let name = env.new_string(name.as_ref())?;
                let raw_text = env.new_string(raw_text.as_ref())?;
                env.call_static_method(
                    hooks,
                    "dispatchServerChatEncoded",
                    "(ILjava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Int(eid),
                        JValue::Object(&name),
                        JValue::Object(&raw_text),
                    ],
                )
            }
            S1Event::Command {
                dim,
                pos: (x, y, z),
                name,
                literal,
            } => {
                let name = env.new_string(name.as_ref())?;
                let literal = env.new_string(literal.as_ref())?;
                env.call_static_method(
                    hooks,
                    "dispatchCommandEncoded",
                    "(IIIILjava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Int(i32::from(dim)),
                        JValue::Int(x),
                        JValue::Int(y),
                        JValue::Int(z),
                        JValue::Object(&name),
                        JValue::Object(&literal),
                    ],
                )
            }
            S1Event::RegisterCommands => env.call_static_method(
                hooks,
                "dispatchRegisterCommandsEncoded",
                "()Ljava/lang/String;",
                &[],
            ),
            S1Event::RightClickBlock {
                dim,
                pos: (x, y, z),
                state,
                face,
                hand,
                player: (eid, name),
            } => {
                let name = env.new_string(name.as_ref())?;
                env.call_static_method(
                    hooks,
                    "dispatchRightClickBlockEncoded",
                    "(IIIIIIIILjava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Int(i32::from(dim)),
                        JValue::Int(x),
                        JValue::Int(y),
                        JValue::Int(z),
                        JValue::Int(state as i32),
                        JValue::Int(face),
                        JValue::Int(hand),
                        JValue::Int(eid),
                        JValue::Object(&name),
                    ],
                )
            }
            S1Event::LivingDeath => env.call_static_method(
                hooks,
                "dispatchLivingDeathEncoded",
                "()Ljava/lang/String;",
                &[],
            ),
            S1Event::EntityJoinLevel {
                dim,
                loaded_from_disk,
            } => env.call_static_method(
                hooks,
                "dispatchEntityJoinLevelEncoded",
                "(IZ)Ljava/lang/String;",
                &[
                    JValue::Int(i32::from(dim)),
                    JValue::Bool(loaded_from_disk.into()),
                ],
            ),
        }?;
        let encoded = JString::from(result.l()?);
        let wire = env.get_string(&encoded)?.into();
        Ok(wire)
    });
    let wire = wire.map_err(|error| java_error(env, error))?;
    if wire.len() > S1_MAX_FRAME_BYTES {
        return Err("S1 wire frame exceeds limit".into());
    }
    let outcome = decode_mutation_batch(&wire)?;
    validate_s1_outcome(&outcome)?;
    Ok(outcome)
}

#[cfg(feature = "neoforge-events")]
pub(crate) fn fetch_registry_snapshot(env: &mut JNIEnv) -> Result<ModRegistrySnapshot, String> {
    if OWNER.get() != Some(&thread::current().id()) {
        return Err("S2 registry snapshot requires the JVM owner thread".into());
    }
    note_jni_dispatch();
    let wire = env.with_local_frame(4, |env| -> jni::errors::Result<String> {
        let encoded = env
            .call_static_method(
                "net/megu/neoforge/Bootstrap",
                "frozenRegistryEncoded",
                "()Ljava/lang/String;",
                &[],
            )?
            .l()?;
        let encoded = JString::from(encoded);
        let wire = env.get_string(&encoded)?.into();
        Ok(wire)
    });
    ModRegistrySnapshot::from_wire(&wire.map_err(|error| java_error(env, error))?)
}

/// Frozen SR1 registration census from `Bootstrap.registrationCensusEncoded()`.
/// The host decodes it against its own registry roster; this layer only carries
/// the wire so a default build (no `mod-suite`) never pays for the decode.
#[cfg(feature = "neoforge-events")]
pub(crate) fn fetch_registration_census(env: &mut JNIEnv) -> Result<String, String> {
    if OWNER.get() != Some(&thread::current().id()) {
        return Err("SR1 registration census requires the JVM owner thread".into());
    }
    note_jni_dispatch();
    let wire = env.with_local_frame(4, |env| -> jni::errors::Result<String> {
        let encoded = env
            .call_static_method(
                "net/megu/neoforge/Bootstrap",
                "registrationCensusEncoded",
                "()Ljava/lang/String;",
                &[],
            )?
            .l()?;
        let encoded = JString::from(encoded);
        let wire = env.get_string(&encoded)?.into();
        Ok(wire)
    });
    wire.map_err(|error| java_error(env, error))
}

/// Call one host dispatch entry point on the JVM owner and return its wire.
/// Every `dispatch*Encoded` entry has the same contract: stage mutations into
/// `MutationBuffer` and answer the S1 batch text, so the caller can decode it
/// with `decode_mutation_batch`.
#[cfg(feature = "neoforge-events")]
fn call_hooks_wire(
    env: &mut JNIEnv,
    hooks: &JClass,
    method: &str,
    signature: &str,
    args: &[JValue],
) -> Result<String, String> {
    if OWNER.get() != Some(&thread::current().id()) {
        return Err("Host dispatch requires the JVM owner thread".into());
    }
    note_jni_dispatch();
    let wire = env.with_local_frame(8, |env| -> jni::errors::Result<String> {
        let result = env.call_static_method(hooks, method, signature, args)?;
        let encoded = JString::from(result.l()?);
        let text: String = env.get_string(&encoded)?.into();
        Ok(text)
    });
    wire.map_err(|error| java_error(env, error))
}

/// An S1 batch that staged nothing — the answer of every host dispatch whose
/// frozen listener census is empty, without a JNI crossing.
#[cfg(feature = "neoforge-events")]
fn idle_s1_batch() -> S1EventOutcome {
    S1EventOutcome {
        canceled: false,
        break_exp: None,
        chat_message: None,
        mutations: Vec::new(),
    }
}

/// Frozen Java-callback census taken once at bootstrap. `false` means the
/// adapter proved no game-bus listeners and no S3/S4 registrations exist, so
/// every post-freeze dispatch is a deterministic no-op the host shortcuts
/// without JNI while Rust alone owns Tick, World and persistence.
#[cfg(feature = "neoforge-events")]
fn fetch_java_callbacks(env: &mut JNIEnv) -> Result<bool, String> {
    if OWNER.get() != Some(&thread::current().id()) {
        return Err("Java callback census requires the JVM owner thread".into());
    }
    note_jni_dispatch();
    let count = env
        .with_local_frame(4, |env| -> jni::errors::Result<jint> {
            env.call_static_method("net/megu/neoforge/Bootstrap", "javaCallbacks", "()I", &[])?
                .i()
        })
        .map_err(|error| java_error(env, error))?;
    if count < 0 {
        return Err(format!("invalid Java callback census {count}"));
    }
    Ok(count > 0)
}

#[cfg(feature = "neoforge-events")]
pub(crate) const JAVA_EVENT_SERVER_TICK_PRE: u32 = 1 << 0;
#[cfg(feature = "neoforge-events")]
pub(crate) const JAVA_EVENT_SERVER_TICK_POST: u32 = 1 << 1;
#[cfg(feature = "neoforge-events")]
pub(crate) const JAVA_EVENT_LIVING_DAMAGE_PRE: u32 = 1 << 2;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_BLOCK_BREAK: u32 = 1 << 3;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_BLOCK_PLACE: u32 = 1 << 4;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_PLAYER_LOGIN: u32 = 1 << 5;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_PLAYER_LOGOUT: u32 = 1 << 6;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_SERVER_CHAT: u32 = 1 << 7;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_COMMAND: u32 = 1 << 8;
#[cfg(feature = "neoforge-events")]
pub(crate) const JAVA_EVENT_PLAYER_TICKS: u32 = 1 << 9;
#[cfg(feature = "neoforge-events")]
pub(crate) const JAVA_EVENT_PAYLOAD: u32 = 1 << 10;
#[cfg(feature = "neoforge-events")]
const JAVA_EVENT_FARMLAND_TRAMPLE: u32 = 1 << 11;
const JAVA_EVENT_RIGHT_CLICK_BLOCK: u32 = 1 << 12;
const JAVA_EVENT_LIVING_DEATH: u32 = 1 << 13;
const JAVA_EVENT_ENTITY_JOIN_LEVEL: u32 = 1 << 14;

#[cfg(feature = "neoforge-events")]
fn s1_event_mask_bit<T>(event: &S1Event<T>) -> Option<u32> {
    match event {
        S1Event::BlockBreak { .. } => Some(JAVA_EVENT_BLOCK_BREAK),
        S1Event::BlockPlace { .. } => Some(JAVA_EVENT_BLOCK_PLACE),
        S1Event::PlayerLogin(_, _) => Some(JAVA_EVENT_PLAYER_LOGIN),
        S1Event::PlayerLogout(_, _) => Some(JAVA_EVENT_PLAYER_LOGOUT),
        S1Event::ServerChat { .. } => Some(JAVA_EVENT_SERVER_CHAT),
        S1Event::Command { .. } => Some(JAVA_EVENT_COMMAND),
        S1Event::RegisterCommands => None,
        S1Event::RightClickBlock { .. } => Some(JAVA_EVENT_RIGHT_CLICK_BLOCK),
        S1Event::LivingDeath => Some(JAVA_EVENT_LIVING_DEATH),
        S1Event::EntityJoinLevel { .. } => Some(JAVA_EVENT_ENTITY_JOIN_LEVEL),
    }
}

#[cfg(feature = "neoforge-events")]
fn event_bus_has_listeners(env: &mut JNIEnv, bus: &JObject, event_class: &str) -> bool {
    let probe = env.with_local_frame(8, |env| -> jni::errors::Result<bool> {
        let cls = env.find_class(event_class)?;
        let list = env
            .call_method(
                bus,
                "getListenerList",
                "(Ljava/lang/Class;)Lnet/neoforged/bus/ListenerList;",
                &[JValue::Object(&cls)],
            )?
            .l()?;
        let arr = env
            .call_method(
                &list,
                "getListeners",
                "()[Lnet/neoforged/bus/api/EventListener;",
                &[],
            )?
            .l()?;
        let listeners = JObjectArray::from(arr);
        Ok(env.get_array_length(&listeners)? > 0)
    });
    match probe {
        Ok(has_listeners) => has_listeners,
        Err(_) => {
            let _ = env.exception_clear();
            true
        }
    }
}

/// Frozen per-event subscriber bitmask probed once at bootstrap. Only events
/// whose bit is set cross JNI, eliminating 20 Hz tick crossings when loaded
/// mods only subscribe to non-tick events. Any probe failure fails
/// conservatively (bit set) so callbacks are never silently dropped.
#[cfg(feature = "neoforge-events")]
fn fetch_java_event_mask(env: &mut JNIEnv, java_callbacks: bool) -> u32 {
    if !java_callbacks {
        return 0;
    }
    const BUS_EVENTS: &[(&str, u32)] = &[
        (
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
            JAVA_EVENT_SERVER_TICK_PRE,
        ),
        (
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Post",
            JAVA_EVENT_SERVER_TICK_POST,
        ),
        (
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
            JAVA_EVENT_LIVING_DAMAGE_PRE,
        ),
        (
            "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
            JAVA_EVENT_BLOCK_BREAK,
        ),
        (
            "net/neoforged/neoforge/event/level/BlockEvent$EntityPlaceEvent",
            JAVA_EVENT_BLOCK_PLACE,
        ),
        (
            "net/neoforged/neoforge/event/entity/player/PlayerEvent$PlayerLoggedInEvent",
            JAVA_EVENT_PLAYER_LOGIN,
        ),
        (
            "net/neoforged/neoforge/event/entity/player/PlayerEvent$PlayerLoggedOutEvent",
            JAVA_EVENT_PLAYER_LOGOUT,
        ),
        (
            "net/neoforged/neoforge/event/ServerChatEvent",
            JAVA_EVENT_SERVER_CHAT,
        ),
        (
            "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent",
            JAVA_EVENT_FARMLAND_TRAMPLE,
        ),
        (
            "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
            JAVA_EVENT_RIGHT_CLICK_BLOCK,
        ),
        (
            "net/neoforged/neoforge/event/entity/living/LivingDeathEvent",
            JAVA_EVENT_LIVING_DEATH,
        ),
        (
            "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
            JAVA_EVENT_ENTITY_JOIN_LEVEL,
        ),
    ];

    let mut mask = 0u32;
    let bus_result = env.with_local_frame(8, |env| -> jni::errors::Result<u32> {
        let bus = env
            .get_static_field(
                "net/neoforged/neoforge/common/NeoForge",
                "EVENT_BUS",
                "Lnet/neoforged/bus/api/IEventBus;",
            )?
            .l()?;
        let mut bus_mask = 0u32;
        for &(class_name, bit) in BUS_EVENTS {
            if event_bus_has_listeners(env, &bus, class_name) {
                bus_mask |= bit;
            }
        }
        Ok(bus_mask)
    });
    match bus_result {
        Ok(bus_mask) => mask |= bus_mask,
        Err(_) => {
            let _ = env.exception_clear();
            for &(_, bit) in BUS_EVENTS {
                mask |= bit;
            }
        }
    }

    let s3_active = env
        .with_local_frame(4, |env| -> jni::errors::Result<bool> {
            Ok(env
                .call_static_method(
                    "net/megu/neoforge/DirectBatchBridge",
                    "callbackCount",
                    "()I",
                    &[],
                )?
                .i()?
                > 0)
        })
        .unwrap_or_else(|_| {
            let _ = env.exception_clear();
            true
        });
    if s3_active {
        mask |= JAVA_EVENT_PLAYER_TICKS;
    }

    let s4_active = env
        .with_local_frame(4, |env| -> jni::errors::Result<bool> {
            Ok(env
                .call_static_method(
                    "net/megu/neoforge/S4NetworkBridge",
                    "registeredChannelCount",
                    "()I",
                    &[],
                )?
                .i()?
                > 0)
        })
        .unwrap_or_else(|_| {
            let _ = env.exception_clear();
            true
        });
    if s4_active {
        mask |= JAVA_EVENT_PAYLOAD;
        let wire = env
            .with_local_frame(4, |env| -> jni::errors::Result<String> {
                let obj = env
                    .call_static_method(
                        "net/megu/neoforge/S4NetworkBridge",
                        "registeredPlayChannelsWire",
                        "()Ljava/lang/String;",
                        &[],
                    )?
                    .l()?;
                if obj.is_null() {
                    return Ok(String::new());
                }
                Ok(env.get_string(&JString::from(obj))?.into())
            })
            .unwrap_or_else(|_| {
                let _ = env.exception_clear();
                String::new()
            });
        let parsed: Vec<(String, String)> = wire
            .lines()
            .filter_map(|line| {
                let (ch, ver) = line.split_once('\t')?;
                if ch.is_empty() || ver.is_empty() {
                    return None;
                }
                Some((ch.to_owned(), ver.to_owned()))
            })
            .collect();
        let _ = NEOFORGE_S4_PLAY_CHANNELS.set(parsed);
    }

    mask
}

#[cfg(feature = "neoforge-events")]
struct S3DirectBuffer<'local> {
    java: AutoLocal<'local, JByteBuffer<'local>>,
    bytes: Vec<u8>,
}

#[cfg(feature = "neoforge-events")]
impl<'local> S3DirectBuffer<'local> {
    fn bind(env: &mut JNIEnv<'local>) -> jni::errors::Result<Self> {
        let mut bytes = vec![0; S3_CAPACITY];
        // The private Java entry point borrows these views synchronously. It
        // clears the response view from all callback state before returning.
        // The allocation is never resized, and the Java reference drops first.
        let java = unsafe { env.new_direct_byte_buffer(bytes.as_mut_ptr(), S3_CAPACITY)? };
        Ok(Self {
            java: env.auto_local(java),
            bytes,
        })
    }
}

/// One reusable request/response slot on the attached NeoForge JVM owner.
#[cfg(feature = "neoforge-events")]
pub(crate) struct S3BatchBridge<'local> {
    class: AutoLocal<'local, JClass<'local>>,
    dispatch: JStaticMethodID,
    request: S3DirectBuffer<'local>,
    response: S3DirectBuffer<'local>,
    sequence: u64,
    #[cfg(test)]
    jni_crossings: usize,
}

#[cfg(feature = "neoforge-events")]
impl<'local> S3BatchBridge<'local> {
    pub(crate) fn bind(env: &mut JNIEnv<'local>) -> Result<Self, String> {
        if OWNER.get() != Some(&thread::current().id()) {
            return Err("S3 bridge requires the JVM owner thread".into());
        }
        let bind = (|| -> jni::errors::Result<Self> {
            let class = env.find_class("net/megu/neoforge/DirectBatchBridge")?;
            let class = env.auto_local(class);
            let dispatch = env.get_static_method_id(
                &*class,
                "dispatch",
                "(Ljava/nio/ByteBuffer;ILjava/nio/ByteBuffer;)I",
            )?;
            Ok(Self {
                class,
                dispatch,
                request: S3DirectBuffer::bind(env)?,
                response: S3DirectBuffer::bind(env)?,
                sequence: 0,
                #[cfg(test)]
                jni_crossings: 0,
            })
        })();
        bind.map_err(|error| java_error(env, error))
    }

    pub(crate) fn dispatch<'wire>(
        &'wire mut self,
        env: &mut JNIEnv<'local>,
        requests: &[S3TickRequest],
    ) -> Result<impl ExactSizeIterator<Item = S3BatchOp<'wire>> + 'wire, String> {
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or("S3 sequence exhausted")?;
        let request = self.request.bytes.as_mut_ptr();
        // Rust only writes to the request before calling Java. No Rust slice
        // into either buffer lives across the call.
        let request = unsafe { std::slice::from_raw_parts_mut(request, S3_CAPACITY) };
        let len = encode_s3_request_batch(request, sequence, requests)?;
        self.sequence = sequence;
        let len = self.invoke(env, len as jint)?;
        let len = usize::try_from(len)
            .ok()
            .filter(|&len| len <= S3_CAPACITY)
            .ok_or("invalid S3 response size")?;
        // The Java writer has returned. This borrow prevents reuse while
        // decoded operations still reference the response bytes.
        let response = unsafe { std::slice::from_raw_parts(self.response.bytes.as_ptr(), len) };
        decode_s3_response_batch(response, sequence, requests).map_err(str::to_owned)
    }

    fn invoke(&mut self, env: &mut JNIEnv<'local>, len: jint) -> Result<jint, String> {
        let args = [
            JValue::Object(&*self.request.java).as_jni(),
            JValue::Int(len).as_jni(),
            JValue::Object(&*self.response.java).as_jni(),
        ];
        #[cfg(test)]
        {
            self.jni_crossings += 1;
        }
        note_jni_dispatch();
        // bind resolves this exact signature against the retained class. The
        // two direct buffers and the Int argument match that signature.
        let result = unsafe {
            env.call_static_method_unchecked(
                &*self.class,
                self.dispatch,
                ReturnType::Primitive(Primitive::Int),
                &args,
            )
        };
        result
            .and_then(|value| value.i())
            .map_err(|error| java_error(env, error))
    }
}

#[cfg(feature = "neoforge-events")]
fn require_s4_owner() -> Result<(), String> {
    if OWNER.get() != Some(&thread::current().id()) {
        return Err("S4 requires the JVM owner thread".into());
    }
    Ok(())
}

/// Dispatch one C2S payload and return its entire S2C batch in one Java invocation.
#[cfg(feature = "neoforge-events")]
pub(crate) fn dispatch_s4_payload(
    env: &mut JNIEnv,
    player_eid: i32,
    player_name: &str,
    inbound: &CustomPayloadEnvelope,
) -> Result<Vec<CustomPayloadEnvelope>, String> {
    if inbound.target_eid.is_some() {
        return Err("S4 C2S payload has a target".into());
    }
    let frame = encode_s4_payload_batch(std::slice::from_ref(inbound))?;
    dispatch_s4_payload_frame(env, player_eid, player_name, &frame)
}

#[cfg(feature = "neoforge-events")]
fn dispatch_s4_payload_frame(
    env: &mut JNIEnv,
    player_eid: i32,
    player_name: &str,
    frame: &[u8],
) -> Result<Vec<CustomPayloadEnvelope>, String> {
    require_s4_owner()?;
    validate_s4_inbound_frame(frame)?;
    note_jni_dispatch();
    let result = env
        .with_local_frame(8, |env| -> jni::errors::Result<_> {
            let input = env.byte_array_from_slice(frame)?;
            let name = env.new_string(player_name)?;
            let out = env
                .call_static_method(
                    "net/megu/neoforge/S4NetworkBridge",
                    "dispatch",
                    "([BILjava/lang/String;)[B",
                    &[
                        JValue::Object(&input),
                        JValue::Int(player_eid),
                        JValue::Object(&name),
                    ],
                )?
                .l()?;
            let out = JByteArray::from(out);
            if env.get_array_length(&out)? as usize > S4_PAYLOAD_CAPACITY {
                return Ok(None);
            }
            Ok(Some(env.convert_byte_array(&out)?))
        })
        .map_err(|error| java_error(env, error))?;
    let wire = result.ok_or("oversized S4 outbound frame")?;
    decode_s4_payload_batch(&wire).map_err(str::to_owned)
}

#[cfg(feature = "neoforge-events")]
fn validate_s4_inbound_frame(frame: &[u8]) -> Result<(), String> {
    if frame.len() > 13 + S4_MAX_CHANNEL + S4_MAX_PAYLOAD {
        return Err("oversized S4 inbound frame".into());
    }
    let inbound = decode_s4_payload_batch(frame).map_err(|error| match error {
        // Keep the existing host diagnostic when a frame advertises a
        // payload beyond the S4 wire limit.
        "oversized S4 payload" => "oversized S4 payload frame".to_owned(),
        _ => error.to_owned(),
    })?;
    if inbound.len() != 1 || inbound[0].target_eid.is_some() {
        return Err("S4 C2S must contain exactly one targetless payload".into());
    }
    Ok(())
}

#[cfg(all(test, feature = "neoforge-events"))]
pub(crate) fn query_s4_block_items(
    env: &mut JNIEnv,
    snapshot: &S4ContainerSnapshot,
    ops: &[S4ContainerOp],
) -> Result<Option<S4ContainerOutcome>, String> {
    require_s4_owner()?;
    note_jni_dispatch();
    let input = snapshot.encode_query(ops)?;
    let expected = snapshot.response_len(ops);
    let result = env
        .with_local_frame(8, |env| -> jni::errors::Result<_> {
            let frame = env.new_int_array(input.len() as i32)?;
            env.set_int_array_region(&frame, 0, &input)?;
            let out = env
                .call_static_method(
                    "net/megu/neoforge/S4CapabilityBridge",
                    "query",
                    "([I)[I",
                    &[JValue::Object(&frame)],
                )?
                .l()?;
            let out = JIntArray::from(out);
            let len = env.get_array_length(&out)? as usize;
            if len == 0 {
                return Ok(Some(Vec::new()));
            }
            if len != expected {
                return Ok(None);
            }
            let mut wire = vec![0; len];
            env.get_int_array_region(&out, 0, &mut wire)?;
            Ok(Some(wire))
        })
        .map_err(|error| java_error(env, error))?;
    let wire = result.ok_or("invalid S4 capability response size")?;
    snapshot.decode_response(ops, &wire).map_err(str::to_owned)
}

fn java_error(env: &mut JNIEnv, error: jni::errors::Error) -> String {
    let exception = env.exception_occurred();
    if let Err(clear_error) = env.exception_clear() {
        return format!("{error}; could not clear Java exception: {clear_error}");
    }
    let Ok(exception) = exception else {
        return error.to_string();
    };
    if exception.is_null() {
        return error.to_string();
    }
    let exception = env.auto_local(exception);
    let description = env.with_local_frame(4, |env| -> jni::errors::Result<String> {
        let text = env.call_method(&exception, "toString", "()Ljava/lang/String;", &[])?;
        let text = JString::from(text.l()?);
        let description = env.get_string(&text)?.into();
        Ok(description)
    });
    // Throwable.toString itself can throw. Keep the owner usable in that case.
    if description.is_err() {
        let _ = env.exception_clear();
    }
    description.unwrap_or_else(|_| error.to_string())
}

fn on_owner(env: &mut JNIEnv) -> bool {
    if OWNER.get() == Some(&thread::current().id()) {
        return true;
    }
    let _ = env.throw_new(
        "java/lang/IllegalStateException",
        "World access requires the owning thread",
    );
    false
}
fn valid_position(x: jint, y: jint, z: jint) -> bool {
    (x, y, z) == (8, 70, 8)
}
extern "system" fn set_block(
    mut env: JNIEnv,
    _class: JClass,
    x: jint,
    y: jint,
    z: jint,
    state: jint,
) -> jboolean {
    if !on_owner(&mut env) {
        return 0;
    }
    let valid_state = if TRAMPLE.get() == Some(&true) {
        state == 10 || state == 4286
    } else {
        (1..=2).contains(&state)
    };
    if SERVER.get() == Some(&true) {
        let active = *ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = active {
            if active.position == (x, y, z) && state == 10 {
                let dim = super::DimId::ALL
                    .get(usize::from(active.dim))
                    .copied()
                    .unwrap_or(super::DimId::Overworld);
                return match catch_unwind(AssertUnwindSafe(|| {
                    super::set_block_if_dim(dim, x, y, z, 10, Some(active.state))
                })) {
                    Ok(changed) => {
                        COMMITTED.store(changed, super::Ordering::Relaxed);
                        changed as u8
                    }
                    Err(_) => {
                        let _ = env.throw_new(
                            "java/lang/IllegalStateException",
                            "Rust world mutation failed",
                        );
                        0
                    }
                };
            }
        }
        let _ = env.throw_new(
            "java/lang/IllegalStateException",
            "No matching native landing operation",
        );
        return 0;
    }
    if !valid_position(x, y, z) || !valid_state {
        let _ = env.throw_new(
            "java/lang/IllegalArgumentException",
            "Position or state outside the scoped diagnostic ABI",
        );
        return 0;
    }
    match catch_unwind(AssertUnwindSafe(|| super::set_block(x, y, z, state as u32))) {
        Ok(()) => 1,
        Err(_) => {
            let _ = env.throw_new(
                "java/lang/IllegalStateException",
                "Rust world mutation failed",
            );
            0
        }
    }
}
extern "system" fn get_block(mut env: JNIEnv, _class: JClass, x: jint, y: jint, z: jint) -> jint {
    if !on_owner(&mut env) {
        return -1;
    }
    let active_dim = if SERVER.get() == Some(&true) {
        let active = *ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        match active {
            Some(a) if a.position == (x, y, z) => Some(
                super::DimId::ALL
                    .get(usize::from(a.dim))
                    .copied()
                    .unwrap_or(super::DimId::Overworld),
            ),
            _ => None,
        }
    } else if valid_position(x, y, z) {
        Some(super::DimId::Overworld)
    } else {
        None
    };
    let Some(dim) = active_dim else {
        let _ = env.throw_new(
            "java/lang/IllegalArgumentException",
            "Position outside diagnostic ABI",
        );
        return -1;
    };
    match catch_unwind(AssertUnwindSafe(|| super::block_at_dim(dim, x, y, z))) {
        Ok(state) => state as jint,
        Err(_) => {
            let _ = env.throw_new("java/lang/IllegalStateException", "Rust world read failed");
            -1
        }
    }
}

/// The Overworld overlay this diagnostic reads and writes: the production base
/// (`world_save_dir`) joined by the production namer (`dim_overlay_path`), so the probe and the
/// server can never disagree about which file is "the world". With neither `MEGU_OVERLAY_DIR` nor a
/// test build in play that base is `WORLD_FILE`'s own parent, so this stays the cwd-relative
/// `world_overlay.bin` the diagnostic has always written; a pinned dir moves the probe with the
/// server instead of leaving the probe looking at the cwd.
#[cfg(feature = "fabric-probe")]
fn world_overlay_path() -> std::path::PathBuf {
    super::dim_overlay_path(&super::world_save_dir(), super::DimId::Overworld)
}

#[cfg(feature = "fabric-probe")]
pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let trample = args[0].starts_with("--fabric-trample");
    let valid_expected = |state: u32| {
        if trample {
            state == 10 || state == 4286
        } else {
            (1..=2).contains(&state)
        }
    };
    if args[0] == "--fabric-probe-reload" || args[0] == "--fabric-trample-reload" {
        if args.len() != 2 {
            return Err("usage: --fabric-probe-reload <expected-state>".into());
        }
        let expected: u32 = args[1].parse()?;
        if !valid_expected(expected) || !world_overlay_path().is_file() {
            return Err("Missing diagnostic world or invalid expected state".into());
        }
        super::load_world()?;
        let actual = super::block_at(8, 70, 8);
        if actual != expected {
            return Err(format!("Reload mismatch: {actual} != {expected}").into());
        }
        println!("{{\"reloaded_state\":{actual}}}");
        return Ok(());
    }
    if args[0] != "--fabric-probe" && args[0] != "--fabric-trample" {
        return Err("Unknown diagnostic command".into());
    }
    if args.len() != 3 {
        return Err("usage: --fabric-probe <classpath-file> <expected-state>".into());
    }
    let expected: u32 = args[2].parse()?;
    if !valid_expected(expected) {
        return Err("Expected state outside the selected contract".into());
    }
    if world_overlay_path().symlink_metadata().is_ok() {
        return Err("Refusing to overwrite an existing world".into());
    }
    if super::sibling_path(&world_overlay_path(), ".tmp")
        .symlink_metadata()
        .is_ok()
    {
        return Err("Refusing to overwrite an existing temporary world".into());
    }
    TRAMPLE
        .set(trample)
        .map_err(|_| "Probe already initialized")?;
    if trample {
        if super::name_to_state("farmland") != Some(4286)
            || super::name_to_state("dirt") != Some(10)
        {
            return Err("Native state IDs differ from the pinned contract".into());
        }
        super::set_block(8, 70, 8, 4286);
    }
    let classpath = std::fs::read_to_string(&args[1])?;
    let jvm = create_jvm(&classpath)?;
    let mut env = jvm.attach_current_thread()?;
    let result = (|| -> Result<bool, Box<dyn std::error::Error>> {
        initialize_fabric(&mut env, &classpath, trample)?;
        Ok(env
            .call_static_method("net/megu/probe/Bootstrap", "run", "()Z", &[])?
            .z()?)
    })();
    let changed = match result {
        Ok(value) => value,
        Err(error) => {
            if env.exception_check()? {
                env.exception_describe()?;
            }
            return Err(error);
        }
    };
    let actual = super::block_at(8, 70, 8);
    if actual != expected || changed != (expected == if trample { 10 } else { 2 }) {
        return Err(format!(
            "World/Mixin mismatch: state={actual}, changed={changed}, expected={expected}"
        )
        .into());
    }
    super::save_world();
    if !world_overlay_path().is_file() {
        return Err("World persistence failed".into());
    }
    println!("{{\"stored_state\":{actual},\"changed\":{changed}}}");
    Ok(())
}

/// Which JVM footprint the option builder targets, resolved from the operator's
/// environment before the VM is created.
///
/// This process creates its VM in-process (`JavaVM::new`), so the runtime image
/// is whatever `libjvm` the binary already links: there is no image path to
/// inspect and no "small image" to infer from a directory name. The compact set
/// is therefore an explicit switch, never a path heuristic.
#[derive(Clone, Debug, Default)]
pub(crate) struct JvmFootprintProfile {
    /// `MEGU_JVM_COMPACT=1`: serial GC, RAM-percentage heap, no perf data.
    compact: bool,
    /// `MEGU_JVM_MAX_HEAP_MB`, already bounded to `32..=4096`.
    max_heap_mb: Option<u32>,
    /// `MEGU_APPCDS_ARCHIVE`, validated non-empty with no NUL byte.
    appcds_archive: Option<PathBuf>,
    /// `MEGU_APPCDS_RECORD=1`: write the archive on the run that has none.
    appcds_record: bool,
}

/// The delegate heap window `tools/build_mini_jre.py` enforces, so the in-process
/// worker and the mini-JRE launcher cannot disagree about a safe bound.
const JVM_MIN_HEAP_MB: u32 = 32;
const JVM_MAX_HEAP_MB: u32 = 4096;

/// `MEGU_JVM_MAX_HEAP_MB` parsing, bounded. An out-of-range or non-numeric value
/// is refused rather than clamped: the operator asked for a heap the worker may
/// not take, and silently substituting another bound hides that.
fn parse_max_heap_mb(raw: &str) -> Result<u32, String> {
    let value = raw.trim();
    let mib: u32 = value
        .parse()
        .map_err(|_| format!("MEGU_JVM_MAX_HEAP_MB is not an integer: {value}"))?;
    if !(JVM_MIN_HEAP_MB..=JVM_MAX_HEAP_MB).contains(&mib) {
        return Err(format!(
            "MEGU_JVM_MAX_HEAP_MB must be within {JVM_MIN_HEAP_MB}..={JVM_MAX_HEAP_MB}: {mib}"
        ));
    }
    Ok(mib)
}

/// `MEGU_APPCDS_ARCHIVE` parsing. A NUL byte would truncate the option the VM
/// reads, so the path is refused rather than passed through.
fn parse_appcds_archive(raw: &std::ffi::OsStr) -> Result<PathBuf, String> {
    let path = PathBuf::from(raw);
    if path.as_os_str().is_empty() {
        return Err("MEGU_APPCDS_ARCHIVE must not be empty".into());
    }
    if path.to_string_lossy().contains('\0') {
        return Err("MEGU_APPCDS_ARCHIVE contains a NUL byte".into());
    }
    Ok(path)
}

/// The `MEGU_*` boolean spelling. Each module keeps its own copy
/// (`src/play_protocol.rs::env_flag`, `src/tick_workers.rs::env_flag`,
/// `src/landing.rs::flag_set`) because the module-layer policy allows only the
/// `landing -> java_compat` direction; importing landing's helper here would add
/// the reverse edge and close a dependency cycle.
fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

impl JvmFootprintProfile {
    /// Resolve the operator's footprint knobs. A value that is present but
    /// invalid is refused with a log line and the knob left at its pinned
    /// default — never passed to the VM as-is and never silently accepted.
    pub(crate) fn from_env() -> Self {
        let compact = env_flag("MEGU_JVM_COMPACT");
        let max_heap_mb = match std::env::var("MEGU_JVM_MAX_HEAP_MB") {
            Ok(raw) => match parse_max_heap_mb(&raw) {
                Ok(mib) => Some(mib),
                Err(error) => {
                    eprintln!("[java-compat] {error}; keeping the pinned heap");
                    None
                }
            },
            Err(_) => None,
        };
        let appcds_record = env_flag("MEGU_APPCDS_RECORD");
        let mut appcds_archive = match std::env::var_os("MEGU_APPCDS_ARCHIVE") {
            Some(raw) => match parse_appcds_archive(&raw) {
                Ok(path) => Some(path),
                Err(error) => {
                    eprintln!("[java-compat] {error}; AppCDS stays off");
                    None
                }
            },
            None => None,
        };
        // A configured archive that neither exists nor is being recorded can
        // never produce an option, so say why instead of staying quiet.
        if let Some(path) = &appcds_archive {
            if !path.is_file() && !appcds_record {
                eprintln!(
                    "[java-compat] MEGU_APPCDS_ARCHIVE names no existing archive ({}); \
                     AppCDS stays off (set MEGU_APPCDS_RECORD=1 to create it)",
                    path.display()
                );
                appcds_archive = None;
            }
        }
        Self {
            compact,
            max_heap_mb,
            appcds_archive,
            appcds_record,
        }
    }
}

/// The JVM option vector the owner boots with, in the order the VM reads it.
///
/// Order is semantic, not cosmetic: `-Xmx` overrides `-XX:MaxRAMPercentage` when
/// both are present, so an explicit heap is always appended last, and the compact
/// profile leaves the pinned `-Xmx` out so its RAM-percentage bound is the one
/// that applies. The pinned probe options (`-Xcheck:jni`, the headless flag and
/// the 16 MiB initial heap) survive every profile.
pub(crate) fn build_jvm_options(classpath: &str, profile: &JvmFootprintProfile) -> Vec<String> {
    let mut options = Vec::with_capacity(8);
    options.push("-Xms16m".to_owned());
    options.push("-Xcheck:jni".to_owned());
    options.push("-Djava.awt.headless=true".to_owned());
    if profile.compact {
        options.push("-XX:+UseSerialGC".to_owned());
        options.push("-XX:MaxRAMPercentage=15".to_owned());
        options.push("-XX:MinHeapFreeRatio=10".to_owned());
        options.push("-XX:MaxHeapFreeRatio=20".to_owned());
        options.push("-XX:-UsePerfData".to_owned());
    }
    // AppCDS: load the shared archive when it exists, otherwise record it on
    // this run when the operator asked for that. Neither case applies to an
    // archive that is missing and not being recorded, so it contributes nothing.
    if let Some(archive) = &profile.appcds_archive {
        if archive.is_file() {
            options.push("-Xshare:auto".to_owned());
            options.push(format!("-XX:SharedArchiveFile={}", archive.display()));
        } else if profile.appcds_record {
            options.push(format!("-XX:ArchiveClassesAtExit={}", archive.display()));
        }
    }
    match (profile.max_heap_mb, profile.compact) {
        (Some(mib), _) => options.push(format!("-Xmx{mib}m")),
        (None, false) => options.push("-Xmx128m".to_owned()),
        (None, true) => {}
    }
    options.push(format!("-Djava.class.path={}", classpath.trim()));
    options
}

fn create_jvm(classpath: &str) -> Result<JavaVM, Box<dyn std::error::Error>> {
    let game_jar = classpath
        .trim()
        .split(':')
        .next()
        .ok_or("Missing game JAR")?;
    if !Path::new(game_jar).is_absolute() {
        return Err("Classpath must contain absolute paths".into());
    }
    let profile = JvmFootprintProfile::from_env();
    let mut builder = InitArgsBuilder::new().version(JNIVersion::V8);
    for option in build_jvm_options(classpath, &profile) {
        builder = builder.option(option);
    }
    let init = builder.build()?;
    OWNER
        .set(thread::current().id())
        .map_err(|_| "JVM owner already initialized")?;
    Ok(JavaVM::new(init)?)
}
fn initialize_fabric(
    env: &mut JNIEnv,
    classpath: &str,
    trample: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let game_jar = classpath
        .trim()
        .split(':')
        .next()
        .ok_or("Missing game JAR")?;
    let directory = std::env::current_dir()?;
    let jar = JObject::from(env.new_string(game_jar)?);
    let dir = JObject::from(env.new_string(directory.to_string_lossy())?);
    let host = env
        .call_static_method(
            "net/megu/probe/Bootstrap",
            "initialize",
            "(Ljava/lang/String;Ljava/lang/String;Z)Ljava/lang/Class;",
            &[
                JValue::Object(&jar),
                JValue::Object(&dir),
                JValue::Bool(trample as u8),
            ],
        )?
        .l()?;
    register_host(env, host)?;
    Ok(())
}
pub fn serve(
    classpath_file: &str,
    loader: Loader,
    receive: std::sync::mpsc::Receiver<Request>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let started = (|| -> Result<(), Box<dyn std::error::Error>> {
        SERVER
            .set(true)
            .map_err(|_| "Fabric server already initialized")?;
        TRAMPLE
            .set(true)
            .map_err(|_| "Fabric contract already initialized")?;
        if super::name_to_state("farmland") != Some(4286)
            || super::name_to_state("dirt") != Some(10)
        {
            return Err("Native state IDs differ from the pinned contract".into());
        }
        let classpath = std::fs::read_to_string(classpath_file)?;
        let jvm = create_jvm(&classpath)?;
        let mut env = jvm.attach_current_thread()?;
        #[cfg(feature = "neoforge-events")]
        let staged = match loader {
            Loader::NeoForge => StagedMods::from_env()?,
            Loader::Fabric => None,
        };
        let setup = (|| -> Result<jni::objects::GlobalRef, Box<dyn std::error::Error>> {
            let bootstrap = match loader {
                Loader::Fabric => {
                    initialize_fabric(&mut env, &classpath, true)?;
                    "net/megu/probe/Bootstrap"
                }
                Loader::NeoForge => {
                    let version = env
                        .call_static_method(
                            "java/lang/Runtime",
                            "version",
                            "()Ljava/lang/Runtime$Version;",
                            &[],
                        )?
                        .l()?;
                    if env.call_method(&version, "feature", "()I", &[])?.i()? != 21 {
                        return Err("NeoForge requires Java 21".into());
                    }
                    let directory = std::env::current_dir()?;
                    #[cfg(feature = "neoforge-events")]
                    let directory = staged.as_ref().map_or(directory, |staged| staged.0.clone());
                    let directory = JObject::from(
                        env.new_string(
                            directory
                                .to_str()
                                .ok_or("Invalid NeoForge server directory")?,
                        )?,
                    );
                    let host = env
                        .call_static_method(
                            "net/megu/neoforge/Bootstrap",
                            "initialize",
                            "(Ljava/lang/String;)Ljava/lang/Class;",
                            &[JValue::Object(&directory)],
                        )?
                        .l()?;
                    register_host(&mut env, host)?;
                    "net/megu/neoforge/Bootstrap"
                }
            };
            let hooks = env
                .call_static_method(bootstrap, "initializeServer", "()Ljava/lang/Class;", &[])?
                .l()?;
            Ok(env.new_global_ref(hooks)?)
        })();
        let hooks = match setup {
            Ok(hooks) => hooks,
            Err(error) => {
                if env.exception_check()? {
                    env.exception_describe()?;
                }
                return Err(error);
            }
        };
        #[cfg(feature = "neoforge-events")]
        if matches!(loader, Loader::NeoForge) {
            return serve_neoforge(
                &mut env,
                <&JClass>::from(hooks.as_obj()),
                receive,
                &ready,
                staged,
            );
        }
        ready.send(Ok(())).map_err(|_| "Server startup abandoned")?;
        for request in receive {
            if !serve_trample(&mut env, <&JClass>::from(hooks.as_obj()), request) {
                return Err("Java callback failed; owner stopped".into());
            }
        }
        Ok(())
    })();
    if let Err(error) = started {
        let _ = ready.send(Err(error.to_string()));
        eprintln!("[mod-compatibility] {error}");
    }
}

fn serve_trample(env: &mut JNIEnv, hooks: &JClass, request: Request) -> bool {
    let input = request.trample;
    note_jni_dispatch();
    COMMITTED.store(false, super::Ordering::Relaxed);
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(input);
    let (x, y, z) = input.position;
    let outcome = env.with_local_frame(16, |env| {
        env.call_static_method(
            hooks,
            "land",
            "(IIIF)V",
            &[
                JValue::Int(x),
                JValue::Int(y),
                JValue::Int(z),
                JValue::Float(input.distance),
            ],
        )?;
        Ok::<(), jni::errors::Error>(())
    });
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let result = outcome
        .map(|()| COMMITTED.load(super::Ordering::Relaxed))
        .map_err(|error| java_error(env, error));
    let succeeded = result.is_ok();
    let _ = request.reply.send(result);
    succeeded
}

/// Zero-callback farmland trample for the NeoForge runtime. `javaCallbacks()
/// == 0` proves the `land` post runs zero listeners, so the event cannot be
/// canceled and Java would unconditionally call `Host.setBlock(x, y, z, 10)`.
/// Apply that exact commit in Rust with no JNI crossing and report the same
/// `changed` flag the native ABI would have committed.
#[cfg(feature = "neoforge-events")]
fn serve_trample_idle(request: Request) -> bool {
    let input = request.trample;
    let (x, y, z) = input.position;
    let dim = super::DimId::ALL
        .get(usize::from(input.dim))
        .copied()
        .unwrap_or(super::DimId::Overworld);
    let result = match catch_unwind(AssertUnwindSafe(|| {
        super::set_block_if_dim(dim, x, y, z, 10, Some(input.state))
    })) {
        Ok(changed) => Ok(changed),
        Err(_) => Err("java.lang.IllegalStateException: Rust world mutation failed".to_owned()),
    };
    let succeeded = result.is_ok();
    let _ = request.reply.send(result);
    succeeded
}

#[cfg(feature = "neoforge-events")]
struct StagedMods(std::path::PathBuf);

#[cfg(feature = "neoforge-events")]
impl StagedMods {
    fn from_env() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some(paths) = std::env::var_os("MEGU_NEOFORGE_MODS") else {
            return Ok(None);
        };
        let directory = std::env::temp_dir().join(format!("megu-mods-{}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&directory)?;
        let staged = Self(directory);
        let mods = staged.0.join("mods");
        std::fs::create_dir(&mods)?;
        if !paths.is_empty() {
            for path in std::env::split_paths(&paths) {
                let name = path.file_name().ok_or("Missing NeoForge mod JAR name")?;
                if path.extension().and_then(|ext| ext.to_str()) != Some("jar") || !path.is_file() {
                    return Err(format!("Invalid NeoForge mod JAR: {}", path.display()).into());
                }
                let mut source = std::fs::File::open(&path)?;
                let mut destination = std::fs::File::create_new(mods.join(name))?;
                std::io::copy(&mut source, &mut destination)?;
            }
        }
        Ok(Some(staged))
    }
}

#[cfg(feature = "neoforge-events")]
impl Drop for StagedMods {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("[mod-compatibility] Could not remove staged NeoForge JARs: {error}");
        }
    }
}

#[cfg(feature = "neoforge-events")]
type NeoForgeJob = Box<
    dyn for<'local> FnOnce(&mut JNIEnv<'local>, &JClass, &mut S3BatchBridge<'local>) -> bool + Send,
>;

#[cfg(feature = "neoforge-events")]
pub(crate) struct NeoForgeRuntime {
    pub(crate) registry: ModRegistrySnapshot,
    pub(crate) commands: Vec<String>,
    /// Frozen census from `Bootstrap.javaCallbacks()`. When false the
    /// bootstrap proved no post-freeze Java callback can run, so dispatch
    /// methods answer deterministically without queuing JNI work.
    java_callbacks: bool,
    /// Per-event subscriber bitmask (`JAVA_EVENT_*`), probed once at bootstrap
    /// so only subscribed events cross JNI.
    event_mask: AtomicU32,
    jobs: std::sync::mpsc::SyncSender<NeoForgeJob>,
    staged: std::sync::Mutex<Option<StagedMods>>,
    /// Frozen SR1 census: the serviced registries in canonical order and every
    /// name each one registered. The live bridge decodes it with the same
    /// roster, so a divergent adapter fails closed at startup.
    #[cfg(feature = "mod-suite")]
    registration_census: String,
}

#[cfg(feature = "neoforge-events")]
pub(crate) static NEOFORGE: OnceLock<NeoForgeRuntime> = OnceLock::new();

/// Process-wide relaxed atomic mirror of `NeoForgeRuntime::event_mask`.
/// Zero when no NeoForge runtime is mounted or no listeners registered, so
/// Pure Vanilla / 0-mod hot paths return after one relaxed load (~1 ns).
#[cfg(feature = "neoforge-events")]
static NEOFORGE_EVENT_MASK: AtomicU32 = AtomicU32::new(0);

/// Process-wide relaxed atomic flag set when `NeoForgeRuntime::registry`
/// holds at least one S2 custom block or item entry.
#[cfg(feature = "neoforge-events")]
static NEOFORGE_HAS_REGISTRY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "neoforge-events")]
static NEOFORGE_S4_PLAY_CHANNELS: std::sync::OnceLock<Vec<(String, String)>> =
    std::sync::OnceLock::new();

#[cfg(feature = "neoforge-events")]
pub(crate) fn s4_play_channels() -> &'static [(String, String)] {
    NEOFORGE_S4_PLAY_CHANNELS.get().map_or(&[], Vec::as_slice)
}

/// Single relaxed atomic check: `true` only when a NeoForge runtime is mounted
/// with at least one subscribed callback bit.
#[cfg(feature = "neoforge-events")]
#[inline]
pub(crate) fn has_callbacks() -> bool {
    NEOFORGE_EVENT_MASK.load(Ordering::Relaxed) != 0
}

/// Single relaxed atomic check for a specific `JAVA_EVENT_*` subscriber bit.
#[cfg(feature = "neoforge-events")]
#[inline]
pub(crate) fn has_event_bit(bit: u32) -> bool {
    NEOFORGE_EVENT_MASK.load(Ordering::Relaxed) & bit != 0
}

/// Single relaxed atomic check: `true` only when S2 registered custom blocks or
/// items that need Configuration Registry Data sync.
#[cfg(feature = "neoforge-events")]
#[inline]
pub(crate) fn has_registry_entries() -> bool {
    NEOFORGE_HAS_REGISTRY.load(Ordering::Relaxed)
}

/// Encode Protocol 767 Configuration Registry Data (`0x07`) packet bodies from
/// a frozen S2 `ModRegistrySnapshot`, in runtime-ID order with absent optional
/// NBT. Returns an empty `Vec` when no custom blocks or items exist.
#[cfg(any(test, feature = "neoforge-events"))]
pub(crate) fn encode_config_registry_sync_packets(
    snapshot: &ModRegistrySnapshot,
) -> Result<Vec<Vec<u8>>, &'static str> {
    let entries = snapshot.entries();
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let split = entries
        .partition_point(|entry| entry.registry == crate::landing_types::ModRegistry::Block);
    let (blocks, items) = entries.split_at(split);
    [("minecraft:block", blocks), ("minecraft:item", items)]
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(registry, list)| {
            let mut packet = vec![0x07];
            megu_core::varint::write_mc_string(registry, &mut packet);
            if list.len() > i32::MAX as usize {
                return Err("too many Configuration Registry Data entries");
            }
            megu_core::varint::write_varlong_i64(list.len() as i64, &mut packet);
            for entry in list {
                if entry.name.len() > 32767 {
                    return Err("oversized Configuration Registry Data entry name");
                }
                megu_core::varint::write_mc_string(&entry.name, &mut packet);
                packet.push(0);
            }
            Ok(packet)
        })
        .collect()
}

#[cfg(feature = "neoforge-events")]
impl NeoForgeRuntime {
    // Callers wait without holding world or socket locks. Java only stages
    // outcomes here, so normal Rust commits and packet writes stay on callers.
    fn call<T: Send + 'static>(
        &self,
        dispatch: impl for<'local> FnOnce(
                &mut JNIEnv<'local>,
                &JClass,
                &mut S3BatchBridge<'local>,
            ) -> Result<T, String>
            + Send
            + 'static,
    ) -> Result<T, String> {
        let (send, receive) = std::sync::mpsc::channel();
        self.jobs
            .send(Box::new(move |env, hooks, batch| {
                let _ = send.send(dispatch(env, hooks, batch));
                true
            }))
            .map_err(|_| "NeoForge JVM owner stopped")?;
        receive.recv().map_err(|_| "NeoForge callback terminated")?
    }

    /// Frozen `javaCallbacks()` census: `false` means the bootstrap proved no
    /// post-freeze Java listener can run, so dispatch answers from Rust with no
    /// JNI crossing. `landing::commit` reads it to count those commits as
    /// dormant shortcuts; the metric owner stays `landing` because only it
    /// knows whether the callback was answered natively or by an owner thread.
    pub(crate) fn java_callbacks(&self) -> bool {
        self.java_callbacks
    }

    pub(crate) fn cleanup_staged_mods(&self) {
        self.staged.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    /// Frozen SR1 registration census, for the live bridge's roster check.
    #[cfg(feature = "mod-suite")]
    pub(crate) fn registration_census(&self) -> &str {
        &self.registration_census
    }

    /// Protocol 767 Configuration Registry Data (`0x07`) packet bodies for the
    /// frozen S2 custom block/item registries.
    pub(crate) fn config_registry_sync_packets(&self) -> Result<Vec<Vec<u8>>, &'static str> {
        encode_config_registry_sync_packets(&self.registry)
    }

    /// Post `ServerTickEvent.Pre`/`Post` on the tick head/tail. The Rust tick
    /// owns the loop and the ordering; this only stages the listeners'
    /// mutations, which the caller applies through the shared S1 commit path.
    pub(crate) fn server_tick(&self, pre: bool, has_time: bool) -> Result<S1EventOutcome, String> {
        let bit = if pre {
            JAVA_EVENT_SERVER_TICK_PRE
        } else {
            JAVA_EVENT_SERVER_TICK_POST
        };
        if self.event_mask.load(Ordering::Relaxed) & bit == 0 {
            return Ok(idle_s1_batch());
        }
        let outcome = self.call(move |env, hooks, _| {
            let (method, signature) = if pre {
                ("dispatchServerTickPreEncoded", "(Z)Ljava/lang/String;")
            } else {
                ("dispatchServerTickPostEncoded", "(Z)Ljava/lang/String;")
            };
            let wire = call_hooks_wire(env, hooks, method, signature, &[JValue::Bool(has_time.into())])?;
            let outcome = decode_mutation_batch(&wire)?;
            validate_s1_outcome(&outcome)?;
            Ok(outcome)
        })?;
        validate_mod_block_states(&self.registry, &outcome)?;
        Ok(outcome)
    }

    /// Post `LivingDamageEvent.Pre` before the hurt pipeline absorbs the hit.
    /// Returns the amount the listeners settled on (already validated) plus the
    /// S1 batch they staged.
    pub(crate) fn living_damage_pre(
        &self,
        original_damage: f32,
        reduced_damage: f32,
    ) -> Result<(f32, S1EventOutcome), String> {
        if !original_damage.is_finite()
            || original_damage < 0.0
            || !reduced_damage.is_finite()
            || reduced_damage < 0.0
        {
            return Err("Invalid host damage amount".into());
        }
        if self.event_mask.load(Ordering::Relaxed) & JAVA_EVENT_LIVING_DAMAGE_PRE == 0 {
            return Ok((reduced_damage, idle_s1_batch()));
        }
        let (damage, outcome) = self.call(move |env, hooks, _| {
            let wire = call_hooks_wire(
                env,
                hooks,
                "dispatchLivingDamagePreEncoded",
                "(FF)Ljava/lang/String;",
                &[
                    JValue::Float(original_damage),
                    JValue::Float(reduced_damage),
                ],
            )?;
            // `D<tab><damage>\n<S1 batch>`: the rewritten amount first, then the
            // same batch every other entry point returns.
            let (damage, batch) = wire
                .split_once('\n')
                .ok_or_else(|| "malformed living-damage wire".to_string())?;
            let damage: f32 = damage
                .strip_prefix("D\t")
                .ok_or_else(|| "malformed living-damage header".to_string())?
                .parse()
                .map_err(|_| "invalid living-damage amount".to_string())?;
            if !damage.is_finite() || damage < 0.0 {
                return Err("invalid living-damage amount".to_string());
            }
            let outcome = decode_mutation_batch(batch)?;
            validate_s1_outcome(&outcome)?;
            Ok((damage, outcome))
        })?;
        validate_mod_block_states(&self.registry, &outcome)?;
        Ok((damage, outcome))
    }

    pub(crate) fn event(&self, event: S1Event<String>) -> Result<S1EventOutcome, String> {
        if let Some(bit) = s1_event_mask_bit(&event) {
            if self.event_mask.load(Ordering::Relaxed) & bit == 0 {
                return idle_s1_outcome(&event);
            }
        } else if !self.java_callbacks {
            return idle_s1_outcome(&event);
        }
        let outcome = self.call(move |env, hooks, _| dispatch_s1_event(env, hooks, event))?;
        validate_mod_block_states(&self.registry, &outcome)?;
        Ok(outcome)
    }

    /// Live player activations support guarded block writes and system messages.
    /// Scheduling and inventory proposals require a block owner and lifetime.
    pub(crate) fn player_ticks(
        &self,
        requests: Vec<S3TickRequest>,
    ) -> Result<S1EventOutcome, String> {
        if self.event_mask.load(Ordering::Relaxed) & JAVA_EVENT_PLAYER_TICKS == 0 {
            // Mirror the encode preflight: count and identity checks happen
            // before any Java call, and an empty callback registry yields an
            // empty response batch.
            if requests.len() > S3_MAX_RECORDS {
                return Err("S3 request exceeds capacity".into());
            }
            if requests
                .iter()
                .any(|request| request.dim > 2 || request.generation == 0)
            {
                return Err("invalid S3 request identity".into());
            }
            return Ok(S1EventOutcome {
                canceled: false,
                break_exp: None,
                chat_message: None,
                mutations: Vec::new(),
            });
        }
        let mutations = self.call(move |env, _, batch| {
            batch
                .dispatch(env, &requests)?
                .map(|op| match op {
                    S3BatchOp::SetBlockIf {
                        dim,
                        pos,
                        new_state,
                        expected_state,
                    } => Ok(MutationOp::SetBlockIf {
                        dim,
                        pos,
                        new_state,
                        expected_state: Some(expected_state),
                    }),
                    S3BatchOp::SendSystemMessage {
                        player_eid,
                        message,
                    } => Ok(MutationOp::SendSystemMessage {
                        player_eid,
                        message: message.into(),
                    }),
                    S3BatchOp::ScheduleTick { .. } | S3BatchOp::ContainerSlotDelta { .. } => Err(
                        "S3 player tick cannot schedule a block tick or write a container".into(),
                    ),
                })
                .collect::<Result<Vec<_>, String>>()
        })?;
        let outcome = S1EventOutcome {
            canceled: false,
            break_exp: None,
            chat_message: None,
            mutations,
        };
        validate_mod_block_states(&self.registry, &outcome)?;
        Ok(outcome)
    }

    pub(crate) fn payload(
        &self,
        eid: i32,
        name: String,
        payload: CustomPayloadEnvelope,
    ) -> Result<Vec<CustomPayloadEnvelope>, String> {
        if self.event_mask.load(Ordering::Relaxed) & JAVA_EVENT_PAYLOAD == 0 {
            // The frozen registration table is empty, so the dispatch-time
            // channel lookup still fails closed with the same diagnostic.
            if payload.target_eid.is_some() {
                return Err("S4 C2S payload has a target".into());
            }
            let frame = encode_s4_payload_batch(std::slice::from_ref(&payload))?;
            validate_s4_inbound_frame(&frame)?;
            return Err(format!(
                "java.lang.IllegalStateException: Unregistered S4 C2S channel {} in PLAY",
                payload.channel
            ));
        }
        self.call(move |env, _, _| dispatch_s4_payload(env, eid, &name, &payload))
    }
}

/// Deterministic S1 outcome when `javaCallbacks()` proved zero registered
/// callbacks: posting runs zero listeners, so the wire batch is the empty
/// uncanceled frame. The Java entry points validate the dimension slot
/// before posting, and an empty command registry rejects every literal —
/// both stay fail-closed with the identical diagnostics.
#[cfg(feature = "neoforge-events")]
fn idle_s1_outcome(event: &S1Event<String>) -> Result<S1EventOutcome, String> {
    match event {
        S1Event::BlockBreak { dim, .. }
        | S1Event::BlockPlace { dim, .. }
        | S1Event::RightClickBlock { dim, .. }
        | S1Event::EntityJoinLevel { dim, .. }
            if *dim > 2 =>
        {
            return Err(format!(
                "java.lang.IllegalArgumentException: Invalid S1 dimension slot {dim}"
            ));
        }
        S1Event::Command { dim, literal, .. } => {
            if *dim > 2 {
                return Err(format!(
                    "java.lang.IllegalArgumentException: Invalid S1 dimension slot {dim}"
                ));
            }
            return Err(format!(
                "java.lang.IllegalArgumentException: Unknown command: {literal}"
            ));
        }
        _ => {}
    }
    Ok(S1EventOutcome {
        canceled: false,
        break_exp: None,
        chat_message: None,
        mutations: Vec::new(),
    })
}

/// Valid dynamic registry names match the wire decoder and the adapter's
/// `ResourceLocation` facade: a non-reserved lowercase namespace and path.
#[cfg(test)]
fn valid_mod_registry_name(name: &str) -> bool {
    let common_char =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte);
    match name.split_once(':') {
        Some((namespace, path)) => {
            !namespace.is_empty()
                && namespace != "minecraft"
                && namespace.bytes().all(common_char)
                && !path.is_empty()
                && path.bytes().all(|byte| common_char(byte) || byte == b'/')
        }
        None => false,
    }
}

/// Rust mirror of the Java S2 `Open` → `Frozen` lifecycle enforced by
/// `RegisterEvent`/`DeferredRegister`: registrations are admitted only while
/// open, dynamic names and duplicate registry entries are rejected, and
/// `freeze` seals the table into the same sorted, contiguous wire snapshot
/// `ModRegistrySnapshot::from_wire` validates at bootstrap.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct ModRegistryBuilder {
    entries: Vec<ModRegistryEntry>,
    frozen: bool,
}

#[cfg(test)]
impl ModRegistryBuilder {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn frozen(&self) -> bool {
        self.frozen
    }

    pub(crate) fn register_block(&mut self, name: &str) -> Result<(), String> {
        self.register(ModRegistry::Block, name)
    }

    pub(crate) fn register_item(&mut self, name: &str) -> Result<(), String> {
        self.register(ModRegistry::Item, name)
    }

    fn register(&mut self, registry: ModRegistry, name: &str) -> Result<(), String> {
        if self.frozen {
            return Err("Registration outside the register phase".into());
        }
        if !valid_mod_registry_name(name) {
            return Err(format!("Invalid dynamic registry name: {name}"));
        }
        let key = match registry {
            ModRegistry::Block => "minecraft:block",
            ModRegistry::Item => "minecraft:item",
        };
        if self
            .entries
            .iter()
            .any(|entry| entry.registry == registry && entry.name == name)
        {
            return Err(format!("Duplicate registry entry {key} {name}"));
        }
        // Runtime IDs are only assigned in sorted order at freeze, so nothing
        // provisional escapes to a caller.
        self.entries.push(ModRegistryEntry {
            registry,
            name: name.into(),
            runtime_id: 0,
        });
        Ok(())
    }

    /// Seal the table. IDs are assigned in `namespace:path` order per
    /// registry, exactly like the sorted wire the adapter publishes.
    pub(crate) fn freeze(&mut self) {
        self.entries.sort_by(|first, second| {
            let (first_namespace, first_path) = first.name.split_once(':').unwrap();
            let (second_namespace, second_path) = second.name.split_once(':').unwrap();
            (
                first.registry,
                first_namespace,
                first_path,
                first.runtime_id,
            )
                .cmp(&(
                    second.registry,
                    second_namespace,
                    second_path,
                    second.runtime_id,
                ))
        });
        let mut next_block = FIRST_MOD_BLOCK_STATE_ID;
        let mut next_item = FIRST_MOD_ITEM_ID;
        for entry in &mut self.entries {
            let next = match entry.registry {
                ModRegistry::Block => &mut next_block,
                ModRegistry::Item => &mut next_item,
            };
            entry.runtime_id = *next;
            *next += 1;
        }
        self.frozen = true;
    }

    /// The exact S2 wire the owner publishes; open tables have no snapshot.
    pub(crate) fn to_wire(&self) -> Result<String, String> {
        if !self.frozen {
            return Err("Registration phase still open".into());
        }
        let mut wire = String::from("S2\n");
        for entry in &self.entries {
            let key = match entry.registry {
                ModRegistry::Block => "minecraft:block",
                ModRegistry::Item => "minecraft:item",
            };
            wire.push_str(&format!("{key}\t{}\t{}\n", entry.runtime_id, entry.name));
        }
        wire.push_str("end");
        Ok(wire)
    }
}

/// Deterministic cross-loader dispatch rank. `Loader` declares Fabric before
/// NeoForge, and the discriminant fixes the merge order of staged outcomes so
/// a remounted host set can never reorder the canonical CAS sequence.
#[cfg(test)]
fn dual_loader_rank(loader: Loader) -> u8 {
    loader as u8
}

/// Canonical game-bus event staged identically to every mounted loader host.
/// Each host returns only staged mutations; the host layer owns the world
/// commit, so the merged CAS sequence lands atomically through the single
/// Rust commit path with all-or-nothing rollback.
#[cfg(test)]
#[derive(Debug)]
pub(crate) enum DualLoaderEvent {
    BlockBreak {
        dim: u8,
        pos: (i32, i32, i32),
        state: u32,
        player_eid: i32,
        exp_to_drop: i32,
    },
    UseBlock {
        dim: u8,
        pos: (i32, i32, i32),
        state: u32,
        player_eid: i32,
    },
    ServerTick {
        tick: u64,
    },
}

#[cfg(test)]
impl DualLoaderEvent {
    /// Fail-closed dimension-slot preflight shared by the idle and live paths.
    fn validate(&self) -> Result<(), String> {
        let dim = match *self {
            DualLoaderEvent::BlockBreak { dim, .. } | DualLoaderEvent::UseBlock { dim, .. } => dim,
            DualLoaderEvent::ServerTick { .. } => return Ok(()),
        };
        if dim > 2 {
            return Err(format!("invalid dual-loader dimension slot {dim}"));
        }
        Ok(())
    }
}

/// Normalize a `#ns:path` / `ns:path` tag reference to `ns:path`. Both
/// loaders mount their own entries onto shared `#c:*` common tags, so a
/// NeoForge item and a Fabric item resolve inside one canonical tag set.
#[cfg(test)]
fn dual_loader_tag(tag: &str) -> Option<&str> {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    let (namespace, path) = tag.split_once(':')?;
    let common_char =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte);
    if namespace.is_empty()
        || !namespace.bytes().all(common_char)
        || path.is_empty()
        || !path.bytes().all(|byte| common_char(byte) || byte == b'/')
    {
        return None;
    }
    Some(tag)
}

/// Shared canonical registry every mounted loader registers into. Names are
/// validated and duplicate `(registry, name)` IDs are rejected fail-closed
/// across loaders — a Fabric host cannot steal `create:brass_ingot` — while
/// `#c:*` common tags merge both loaders' contents into one authoritative
/// set. The open/frozen lifecycle, sorted contiguous runtime IDs, and the
/// S2 wire contract are inherited verbatim from `ModRegistryBuilder`.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct DualLoaderRegistry {
    builder: ModRegistryBuilder,
    tags: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    owners: std::collections::BTreeMap<(ModRegistry, String), Loader>,
}

#[cfg(test)]
impl DualLoaderRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn entries(&self) -> &[ModRegistryEntry] {
        &self.builder.entries
    }

    /// Sorted member names of a `#c:*` common tag across every mounted loader.
    pub(crate) fn members(&self, tag: &str) -> Vec<&str> {
        dual_loader_tag(tag)
            .and_then(|tag| self.tags.get(tag))
            .map(|members| members.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    pub(crate) fn register(
        &mut self,
        loader: Loader,
        registry: ModRegistry,
        name: &str,
        tags: &[&str],
    ) -> Result<(), String> {
        if self.builder.frozen() {
            return Err("Registration outside the register phase".into());
        }
        if let Some(owner) = self.owners.get(&(registry, name.to_owned())) {
            return Err(format!("Duplicate registry entry {name} already owned by {owner:?}"));
        }
        // Tag validation completes before any table mutation, so a malformed
        // tag cannot leave a half-registered entry behind.
        let mut normalized = Vec::with_capacity(tags.len());
        for tag in tags {
            normalized.push(
                dual_loader_tag(tag)
                    .ok_or_else(|| format!("Invalid common tag {tag}"))?
                    .to_owned(),
            );
        }
        self.builder.register(registry, name)?;
        self.owners.insert((registry, name.to_owned()), loader);
        for tag in normalized {
            self.tags.entry(tag).or_default().insert(name.to_owned());
        }
        Ok(())
    }

    pub(crate) fn freeze(&mut self) {
        self.builder.freeze();
    }

    pub(crate) fn to_wire(&self) -> Result<String, String> {
        self.builder.to_wire()
    }
}

/// One isolated loader bus mounted on the shared host. `post` receives the
/// canonical event and returns only a staged `S1EventOutcome`; the host — not
/// the bus — owns the world commit, so callbacks never touch the world.
#[cfg(test)]
pub(crate) trait DualLoaderBus {
    /// Which loader this bus belongs to; the discriminant fixes dispatch order.
    fn loader(&self) -> Loader;
    /// Frozen listener census; 0 means every post is a deterministic no-op.
    fn callbacks(&self) -> usize;
    /// Stage the canonical event; must not mutate the world.
    fn post(&self, event: &DualLoaderEvent) -> Result<S1EventOutcome, String>;
}

/// Commit summary for one cross-loader dispatch. `report` is the atomic
/// `apply_s1_outcome` result; `break_exp`/`chat_message` are the merged
/// outcome fields where the later dispatcher in loader rank order wins.
#[cfg(test)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DualLoaderCommit {
    pub(crate) report: BatchCommitReport,
    pub(crate) break_exp: Option<i32>,
    pub(crate) chat_message: Option<String>,
}

#[cfg(test)]
mod dual_loader_host_support {
    use super::*;

    /// Rust-mediated dual-loader host: a NeoForge bus and a Fabric bus mount onto
    /// the single authoritative Rust world, registry, and CAS event bus — the
    /// deterministic alternative to single-classloader bytecode remapping.
    /// Events fan out to every live bus in `Loader` rank order; outcomes merge
    /// into one batch committed atomically by `apply_s1_outcome`, so a stale CAS
    /// or a cancellation on either bus rolls back every host's staging. When the
    /// frozen census proves `total_callbacks() == 0`, dispatch answers the
    /// deterministic empty outcome with zero host invocations and zero JNI calls.
    pub(crate) struct DualLoaderHost {
        registry: DualLoaderRegistry,
        hosts: Vec<Box<dyn DualLoaderBus>>,
    }

    impl DualLoaderHost {
    pub(crate) fn new(registry: DualLoaderRegistry) -> Self {
        Self {
            registry,
            hosts: Vec::new(),
        }
    }

    /// Mount a bus at its deterministic rank; equal loaders keep mount order.
    pub(crate) fn mount(&mut self, bus: Box<dyn DualLoaderBus>) {
        let rank = dual_loader_rank(bus.loader());
        let index = self
            .hosts
            .partition_point(|host| dual_loader_rank(host.loader()) <= rank);
        self.hosts.insert(index, bus);
    }

    pub(crate) fn total_callbacks(&self) -> usize {
        self.hosts.iter().map(|host| host.callbacks()).sum()
    }

    /// Fan `event` out to every live bus in loader rank order, merge the
    /// staged outcomes into one canonical batch, and commit it atomically.
    /// A cancellation on any bus revokes the whole cross-loader commit, and
    /// a stale CAS anywhere rejects the merged batch before one world write.
    pub(crate) fn dispatch(&self, event: &DualLoaderEvent) -> Result<DualLoaderCommit, String> {
        event.validate()?;
        if self.total_callbacks() == 0 {
            // The frozen census proved every mounted bus is empty: the merged
            // outcome is deterministically empty with zero host invocations.
            return Ok(DualLoaderCommit::default());
        }
        let mut merged = S1EventOutcome {
            canceled: false,
            break_exp: None,
            chat_message: None,
            mutations: Vec::new(),
        };
        for host in &self.hosts {
            // A frozen-empty bus posts a deterministic empty outcome; skipping
            // it is identical to dispatching it and pays no JNI crossing.
            if host.callbacks() == 0 {
                continue;
            }
            let outcome = host.post(event)?;
            // Mod block states must resolve in the shared cross-loader
            // registry — not just the posting loader's slice. Admission is
            // checked before generic wire validation so an unregistered state
            // gets the loader-aware diagnostic instead of the generic one.
            for mutation in &outcome.mutations {
                if let MutationOp::SetBlockIf { new_state, .. } = mutation {
                    if *new_state >= FIRST_MOD_BLOCK_STATE_ID
                        && !self.registry.entries().iter().any(|entry| {
                            entry.registry == ModRegistry::Block && entry.runtime_id == *new_state
                        })
                    {
                        return Err(format!("unknown dual-loader block state {new_state}"));
                    }
                }
            }
            validate_s1_outcome(&outcome)?;
            if outcome.canceled {
                // Cancellation on either bus revokes the entire cross-loader
                // commit; a canceled wire can carry no staged changes.
                return Ok(DualLoaderCommit::default());
            }
            if outcome.break_exp.is_some() {
                merged.break_exp = outcome.break_exp;
            }
            if outcome.chat_message.is_some() {
                merged.chat_message = outcome.chat_message;
            }
            merged.mutations.extend(outcome.mutations);
        }
        let commit = DualLoaderCommit {
            break_exp: merged.break_exp,
            chat_message: merged.chat_message.clone(),
            ..DualLoaderCommit::default()
        };
        let report = apply_s1_outcome(merged)?;
        Ok(DualLoaderCommit { report, ..commit })
    }
    }
}

#[cfg(feature = "neoforge-events")]
fn validate_mod_block_states(
    registry: &ModRegistrySnapshot,
    outcome: &S1EventOutcome,
) -> Result<(), String> {
    use crate::landing_types::{ModRegistry, FIRST_MOD_BLOCK_STATE_ID};
    for mutation in &outcome.mutations {
        if let MutationOp::SetBlockIf { new_state, .. } = mutation {
            if *new_state >= FIRST_MOD_BLOCK_STATE_ID
                && !registry.entries().iter().any(|entry| {
                    entry.registry == ModRegistry::Block && entry.runtime_id == *new_state
                })
            {
                return Err(format!("Unknown NeoForge block state {new_state}"));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "neoforge-events")]
fn serve_neoforge(
    env: &mut JNIEnv,
    hooks: &JClass,
    trample: std::sync::mpsc::Receiver<Request>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
    staged: Option<StagedMods>,
) -> Result<(), Box<dyn std::error::Error>> {
    let registry = fetch_registry_snapshot(env)?;
    let java_callbacks = fetch_java_callbacks(env)?;
    let mut event_mask = fetch_java_event_mask(env, java_callbacks);
    let registration_census = fetch_registration_census(env)?;
    let registry_lines = registration_census
        .lines()
        .filter(|line| line.starts_with("R\t"))
        .count();
    eprintln!(
        "[mod-compatibility] NeoForge registration census: {registry_lines} registry line(s)"
    );
    let outcome = dispatch_s1_event(env, hooks, S1Event::<&str>::RegisterCommands)?;
    validate_mod_block_states(&registry, &outcome)?;
    let mut commands = apply_s1_outcome(outcome)?.registered_commands;
    if commands.iter().any(|literal| {
        literal.is_empty()
            || literal.starts_with('/')
            || literal
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
            || literal.len() > 32767
    }) {
        return Err("Invalid S1 command literal".into());
    }
    super::exclude_native_neoforge_literals(&mut commands);
    commands.sort_unstable();
    commands.dedup();
    if !commands.is_empty() {
        event_mask |= JAVA_EVENT_COMMAND;
    }
    let mut batch = S3BatchBridge::bind(env)?;
    let (send, receive) = std::sync::mpsc::sync_channel::<NeoForgeJob>(64);

    // landing::initialize owns the legacy typed channel. Its relay joins the
    // same queue as Play callbacks so only this thread enters JNI.
    let trample_jobs = send.clone();
    thread::Builder::new()
        .name("neoforge-landing-relay".into())
        .spawn(move || {
            for request in trample {
                if trample_jobs
                    .send(Box::new(move |env, hooks, _| {
                        if event_mask & JAVA_EVENT_FARMLAND_TRAMPLE != 0 {
                            serve_trample(env, hooks, request)
                        } else {
                            serve_trample_idle(request)
                        }
                    }))
                    .is_err()
                {
                    break;
                }
            }
        })?;
    let has_registry = !registry.entries().is_empty();
    NEOFORGE
        .set(NeoForgeRuntime {
            registry,
            commands,
            java_callbacks,
            event_mask: AtomicU32::new(event_mask),
            jobs: send,
            staged: std::sync::Mutex::new(staged),
            #[cfg(feature = "mod-suite")]
            registration_census,
        })
        .map_err(|_| "NeoForge runtime already initialized")?;
    NEOFORGE_HAS_REGISTRY.store(has_registry, Ordering::Release);
    NEOFORGE_EVENT_MASK.store(event_mask, Ordering::Release);
    ready.send(Ok(())).map_err(|_| "Server startup abandoned")?;
    for job in receive {
        if !job(env, hooks, &mut batch) {
            return Err("Java callback failed; owner stopped".into());
        }
    }
    Ok(())
}

fn register_host(env: &mut JNIEnv, host: JObject) -> Result<(), jni::errors::Error> {
    env.register_native_methods(
        JClass::from(host),
        &[
            NativeMethod {
                name: "setBlock".into(),
                sig: "(IIII)Z".into(),
                fn_ptr: set_block as *mut c_void,
            },
            NativeMethod {
                name: "getBlock".into(),
                sig: "(III)I".into(),
                fn_ptr: get_block as *mut c_void,
            },
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::dual_loader_host_support::DualLoaderHost;
    use super::*;

    /// A scratch directory shaped like the rest of the suite's temp fixtures
    /// (`megu-<tag>-<pid>`), so parallel test binaries never collide.
    fn scratch_dir(tag: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("megu-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("scratch directory");
        directory
    }

    /// The default footprint is the pinned probe one, unchanged: a JVM created
    /// without any `MEGU_JVM_*` knob sees exactly the options it saw before the
    /// builder existed.
    #[test]
    fn default_footprint_keeps_the_pinned_probe_options() {
        let options = build_jvm_options(
            "/opt/mc/game.jar:/opt/mc/mods",
            &JvmFootprintProfile::default(),
        );
        assert_eq!(
            options,
            vec![
                "-Xms16m".to_owned(),
                "-Xcheck:jni".to_owned(),
                "-Djava.awt.headless=true".to_owned(),
                "-Xmx128m".to_owned(),
                "-Djava.class.path=/opt/mc/game.jar:/opt/mc/mods".to_owned(),
            ]
        );
        // The classpath is trimmed exactly as the old inline builder trimmed it.
        assert_eq!(
            build_jvm_options(" /opt/mc/game.jar\n", &JvmFootprintProfile::default())
                .last()
                .map(String::as_str),
            Some("-Djava.class.path=/opt/mc/game.jar")
        );
    }

    /// The compact footprint is exactly the low-RAM set, and it drops the pinned
    /// `-Xmx` so `-XX:MaxRAMPercentage` is the bound the VM actually reads.
    #[test]
    fn compact_footprint_bounds_the_heap_with_ram_percentage() {
        let profile = JvmFootprintProfile {
            compact: true,
            ..Default::default()
        };
        let options = build_jvm_options("/opt/mc/game.jar", &profile);
        for expected in [
            "-XX:+UseSerialGC",
            "-XX:MaxRAMPercentage=15",
            "-XX:MinHeapFreeRatio=10",
            "-XX:MaxHeapFreeRatio=20",
            "-XX:-UsePerfData",
        ] {
            assert!(
                options.iter().any(|option| option == expected),
                "{expected} missing from {options:?}"
            );
        }
        assert!(
            !options.iter().any(|option| option.starts_with("-Xmx")),
            "a fixed -Xmx would override the RAM percentage: {options:?}"
        );
        // The pinned probe options still hold.
        assert!(options.iter().any(|option| option == "-Xms16m"));
        assert!(options.iter().any(|option| option == "-Xcheck:jni"));
    }

    /// `MEGU_JVM_MAX_HEAP_MB` is bounded and, when set, is the last heap bound.
    #[test]
    fn explicit_heap_is_bounded_and_applied_last() {
        for (raw, expected) in [("32", 32), ("4096", 4096), (" 512 ", 512)] {
            assert_eq!(parse_max_heap_mb(raw), Ok(expected), "{raw:?}");
        }
        for raw in ["", "0", "31", "4097", "8192", "-1", "abc", "32m"] {
            assert!(parse_max_heap_mb(raw).is_err(), "{raw:?} must be refused");
        }

        let standard = JvmFootprintProfile {
            max_heap_mb: Some(512),
            ..Default::default()
        };
        let options = build_jvm_options("/opt/mc/game.jar", &standard);
        assert!(options.iter().any(|option| option == "-Xmx512m"));
        assert!(!options.iter().any(|option| option == "-Xmx128m"));

        // With the RAM percentage in play the explicit heap must still be the
        // value the VM reads last.
        let compact = JvmFootprintProfile {
            compact: true,
            max_heap_mb: Some(512),
            ..Default::default()
        };
        let options = build_jvm_options("/opt/mc/game.jar", &compact);
        let heap = options
            .iter()
            .position(|option| option == "-Xmx512m")
            .expect("explicit heap option");
        let percentage = options
            .iter()
            .position(|option| option == "-XX:MaxRAMPercentage=15")
            .expect("RAM percentage option");
        assert!(
            heap > percentage,
            "-Xmx must come after the RAM percentage: {options:?}"
        );
    }

    /// AppCDS loads an archive that exists, records one that does not when asked,
    /// and contributes nothing when neither applies.
    #[test]
    fn appcds_loads_an_existing_archive_and_records_a_missing_one() {
        let directory = scratch_dir("appcds");
        let archive = directory.join("megu.jsa");
        std::fs::write(&archive, b"archive").expect("archive file");

        let load = JvmFootprintProfile {
            appcds_archive: Some(archive.clone()),
            ..Default::default()
        };
        let options = build_jvm_options("/opt/mc/game.jar", &load);
        assert!(options.iter().any(|option| option == "-Xshare:auto"));
        let expected = format!("-XX:SharedArchiveFile={}", archive.display());
        assert!(
            options.iter().any(|option| *option == expected),
            "{options:?}"
        );
        assert!(!options
            .iter()
            .any(|option| option.starts_with("-XX:ArchiveClassesAtExit")));

        let missing = directory.join("fresh.jsa");
        let record = JvmFootprintProfile {
            appcds_archive: Some(missing.clone()),
            appcds_record: true,
            ..Default::default()
        };
        let options = build_jvm_options("/opt/mc/game.jar", &record);
        let expected = format!("-XX:ArchiveClassesAtExit={}", missing.display());
        assert!(
            options.iter().any(|option| *option == expected),
            "{options:?}"
        );
        assert!(!options.iter().any(|option| option == "-Xshare:auto"));

        let idle = JvmFootprintProfile {
            appcds_archive: Some(missing.clone()),
            ..Default::default()
        };
        assert!(!build_jvm_options("/opt/mc/game.jar", &idle)
            .iter()
            .any(|option| {
                option.starts_with("-Xshare")
                    || option.contains("ArchiveFile")
                    || option.contains("AtExit")
            }));

        std::fs::remove_file(&archive).expect("remove archive");
        std::fs::remove_dir_all(&directory).ok();
    }

    /// An AppCDS path that cannot be expressed as one option is refused instead
    /// of being handed to the VM.
    #[test]
    fn appcds_archive_parsing_fails_closed() {
        assert!(parse_appcds_archive(std::ffi::OsStr::new("")).is_err());
        assert!(parse_appcds_archive(std::ffi::OsStr::new("bad\0path")).is_err());
        assert_eq!(
            parse_appcds_archive(std::ffi::OsStr::new("/opt/mc/megu.jsa")),
            Ok(PathBuf::from("/opt/mc/megu.jsa"))
        );
    }

    #[cfg(feature = "neoforge-events")]
    #[test]
    fn s4_jni_fixture() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use crate::landing_types::build_config_registry_sync_packets;
        use crate::landing_types::{S4BlockSide, S4ItemStack, S4SlotMutation, S4SlotResult};

        let Some(directory) = std::env::var_os("MEGU_S4_FIXTURE") else {
            return;
        };
        let directory = Path::new(&directory);
        let classpath = std::fs::read_to_string(directory.join("classpath.txt")).unwrap();
        let jvm = create_jvm(&classpath).unwrap();
        let mut env = jvm.attach_current_thread().unwrap();
        let path = env.new_string(directory.to_str().unwrap()).unwrap();
        let initialized = env.call_static_method(
            "net/megu/neoforge/Bootstrap",
            "initialize",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&path)],
        );
        initialized.unwrap_or_else(|error| panic!("{}", java_error(&mut env, error)));

        let envelope = |channel: &str, bytes: Vec<u8>| CustomPayloadEnvelope {
            channel: format!("nf5_fixture:{channel}"),
            target_eid: None,
            bytes,
        };
        let dispatch = |env: &mut JNIEnv, channel, bytes| {
            dispatch_s4_payload(env, -1025, "Rust owner", &envelope(channel, bytes))
        };
        let expected = [
            CustomPayloadEnvelope {
                target_eid: Some(-1025),
                ..envelope("echo", vec![42, 17, 0])
            },
            envelope("out", vec![43, 17, 0]),
        ];
        assert_eq!(dispatch(&mut env, "in", vec![0, 17, 0]).unwrap(), expected);

        // An exactly 32 KiB packet can traverse both directions. The final
        // field has a three-byte VarInt prefix for its 32763-byte content.
        let mut max = vec![5, 0, 0xfb, 0xff, 0x01];
        max.resize(S4_MAX_PAYLOAD, 0x9b);
        assert_eq!(
            dispatch(&mut env, "echo", max.clone()).unwrap(),
            [CustomPayloadEnvelope {
                target_eid: Some(-1025),
                ..envelope("out", max)
            }]
        );
        println!("S4 targeted and broadcast payloads round-tripped");

        assert_eq!(dispatch(&mut env, "echo", vec![1, 4, 0]).unwrap().len(), 4);
        for (channel, bytes, reason) in [
            ("unknown", vec![0, 17, 0], "Unregistered S4 C2S"),
            ("out", vec![0, 17, 0], "Unregistered S4 C2S"),
            ("echo", vec![0, 17], "Truncated S4 payload"),
            ("echo", vec![0, 17, 0, 99], "Trailing S4 payload"),
            ("echo", vec![0; S4_MAX_PAYLOAD + 1], "oversized S4 payload"),
            ("echo", vec![1, 5, 0], "S4 payload dispatch failed"),
            ("echo", vec![2, 0, 0], "S4 payload dispatch failed"),
            ("echo", vec![3, 0, 0], "Oversized S4 payload"),
            ("echo", vec![4, 0, 0], "batch record limit"),
            ("echo", vec![6, 0, 0], "Unregistered S4 S2C"),
            ("echo", vec![7, 0, 0], "batch capacity"),
        ] {
            let error = dispatch(&mut env, channel, bytes).unwrap_err();
            assert!(
                error.contains(reason),
                "{channel} expected {reason:?}: {error}"
            );
            assert_eq!(
                dispatch(&mut env, "echo", vec![0, 17, 0]).unwrap(),
                expected
            );
        }

        let frame = encode_s4_payload_batch(&[envelope("echo", vec![0, 17, 0])]).unwrap();
        for len in 0..frame.len() {
            assert!(dispatch_s4_payload_frame(&mut env, 1, "Rust owner", &frame[..len]).is_err());
        }
        let mut oversized =
            encode_s4_payload_batch(&[envelope("echo", vec![0; S4_MAX_PAYLOAD])]).unwrap();
        let header = oversized.len() - S4_MAX_PAYLOAD;
        oversized[header - 4..header].copy_from_slice(&((S4_MAX_PAYLOAD + 1) as u32).to_le_bytes());
        oversized.push(0);
        assert!(
            dispatch_s4_payload_frame(&mut env, 1, "Rust owner", &oversized)
                .unwrap_err()
                .contains("oversized S4 payload frame")
        );
        println!("S4 invalid, oversized and depth-five payloads rejected");

        let item = |count| S4ItemStack {
            item_id: 1333,
            count,
        };
        let vanilla = S4ItemStack {
            item_id: 1,
            count: 3,
        };
        let mut snapshot = S4ContainerSnapshot {
            dim: 2,
            pos: (-28, 65, 42),
            state: 26685,
            side: Some(S4BlockSide::Up),
            slot_limit: 16,
            slots: vec![item(12), vanilla, S4ItemStack::EMPTY],
        };
        let read = S4ContainerOp::Read { slot: 0 };
        let simulate = [
            S4ContainerOp::Insert {
                slot: 0,
                stack: item(7),
                simulate: true,
            },
            S4ContainerOp::Extract {
                slot: 0,
                amount: 8,
                simulate: true,
            },
            read,
        ];
        let result = query_s4_block_items(&mut env, &snapshot, &simulate)
            .unwrap()
            .unwrap();
        assert_eq!(result.handler_slots, 3);
        assert_eq!(
            result.results,
            [item(3), item(8), item(12)].map(|stack| S4SlotResult { limit: 16, stack })
        );
        assert!(result.mutations.is_empty());

        let ops = [
            S4ContainerOp::Insert {
                slot: 0,
                stack: item(7),
                simulate: false,
            },
            S4ContainerOp::Insert {
                slot: 1,
                stack: item(5),
                simulate: false,
            },
            S4ContainerOp::Extract {
                slot: 0,
                amount: 6,
                simulate: false,
            },
            read,
            S4ContainerOp::Read { slot: 2 },
            S4ContainerOp::Extract {
                slot: 1,
                amount: 100,
                simulate: false,
            },
        ];
        let result = query_s4_block_items(&mut env, &snapshot, &ops)
            .unwrap()
            .unwrap();
        assert_eq!(
            result.results,
            [
                item(3),
                item(5),
                item(6),
                item(10),
                S4ItemStack::EMPTY,
                vanilla
            ]
            .map(|stack| S4SlotResult { limit: 16, stack })
        );
        assert_eq!(
            result.mutations,
            [
                S4SlotMutation {
                    dim: 2,
                    pos: snapshot.pos,
                    slot: 0,
                    expected_state: 26685,
                    expected: item(12),
                    replacement: item(10)
                },
                S4SlotMutation {
                    dim: 2,
                    pos: snapshot.pos,
                    slot: 1,
                    expected_state: 26685,
                    expected: vanilla,
                    replacement: S4ItemStack::EMPTY
                },
            ]
        );
        // A caller applies the proposals separately. Reusing the pre-call
        // snapshot must return the original stack, including after a failure.
        let mut invalid = ops.to_vec();
        invalid.push(S4ContainerOp::Read { slot: 99 });
        assert!(query_s4_block_items(&mut env, &snapshot, &invalid).is_err());
        let result = query_s4_block_items(&mut env, &snapshot, &[read])
            .unwrap()
            .unwrap();
        assert_eq!(result.results[0].stack, item(12));
        snapshot.side = Some(S4BlockSide::Down);
        assert!(query_s4_block_items(&mut env, &snapshot, &[read])
            .unwrap()
            .is_none());
        snapshot.side = None;
        snapshot.state = 26684;
        assert!(query_s4_block_items(&mut env, &snapshot, &[read])
            .unwrap()
            .is_none());
        println!("S4 capability results and conditional mutations verified");

        let registry = fetch_registry_snapshot(&mut env).unwrap();
        let packets = build_config_registry_sync_packets(&registry).unwrap();
        assert_eq!(packets, [
            b"\x07\x0fminecraft:block\x02\x13nf5_fixture:a_other\x00\x17nf5_fixture:z_container\x00".to_vec(),
            b"\x07\x0eminecraft:item\x02\x12nf5_fixture:a_item\x00\x12nf5_fixture:z_item\x00".to_vec(),
        ]);
        assert_eq!(
            packets,
            build_config_registry_sync_packets(&fetch_registry_snapshot(&mut env).unwrap())
                .unwrap()
        );
        println!("S4 deterministic Registry Data packet bodies verified");
    }

    #[cfg(feature = "neoforge-events")]
    #[test]
    fn s3_direct_jni_fixture() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use crate::landing_types::S3Activation::*;

        // The Python suite builds and supplies the audited mod and Java 21 classpath.
        let Some(directory) = std::env::var_os("MEGU_S3_FIXTURE") else {
            return;
        };
        let directory = Path::new(&directory);
        let classpath = std::fs::read_to_string(directory.join("classpath.txt")).unwrap();
        let jvm = create_jvm(&classpath).unwrap();
        let mut env = jvm.attach_current_thread().unwrap();
        let path = JObject::from(env.new_string(directory.to_str().unwrap()).unwrap());
        let host = env.call_static_method(
            "net/megu/neoforge/Bootstrap",
            "initialize",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&path)],
        );
        let host = host.unwrap_or_else(|error| panic!("{}", java_error(&mut env, error)));
        register_host(&mut env, host.l().unwrap()).unwrap();
        let mut bridge = S3BatchBridge::bind(&mut env).unwrap();

        let request = |activation, kind, x| S3TickRequest {
            activation,
            dim: (x % 3) as u8,
            kind,
            id: x - 512,
            generation: 0x8000_0000 + x as u32,
            pos: (x, 64 + x, -x),
            state: 0xfedc_0000 + x as u32,
        };
        let require_rollback = |bridge: &S3BatchBridge<'_>| {
            // The Java entry point revokes the previous frame before it writes any operations.
            let header = unsafe { std::slice::from_raw_parts(bridge.response.bytes.as_ptr(), 4) };
            assert_eq!(header, [0; 4]);
        };
        let mode = std::env::var("MEGU_S3_MODE").unwrap();
        match mode.as_str() {
            "stress" => {
                let blocks: Vec<_> = (0..1024).map(|i| request(BlockEntityTick, 7, i)).collect();
                let ops = bridge.dispatch(&mut env, &blocks).unwrap();
                assert_eq!(ops.len(), 1024);
                assert!(ops.eq(blocks.iter().map(|r| S3BatchOp::SetBlockIf {
                    dim: r.dim,
                    pos: r.pos,
                    new_state: r.state + 1,
                    expected_state: r.state,
                })));
                assert_eq!(bridge.jni_crossings, 1);
                println!("validated=1024 jni_crossings={}", bridge.jni_crossings);

                // Reuse the same direct views for a batch with every activation and opcode.
                let requests: Vec<_> = (0..1024)
                    .map(|i| {
                        request(
                            [BlockEntityTick, ScheduledBlockTick, Container, EntityTick][i % 4],
                            7,
                            i as i32,
                        )
                    })
                    .collect();
                let ops = bridge.dispatch(&mut env, &requests).unwrap();
                assert_eq!(ops.len(), 1024);
                for (r, actual) in requests.iter().zip(ops) {
                    let x = r.pos.0;
                    let message = format!("更新 📦 {x}");
                    let expected = match r.activation {
                        BlockEntityTick => S3BatchOp::SetBlockIf {
                            dim: r.dim,
                            pos: r.pos,
                            new_state: r.state + 1,
                            expected_state: r.state,
                        },
                        ScheduledBlockTick => S3BatchOp::ScheduleTick {
                            dim: r.dim,
                            pos: r.pos,
                            delay: x * 4,
                            priority: (x % 7 - 3) as i8,
                        },
                        Container => S3BatchOp::ContainerSlotDelta {
                            dim: r.dim,
                            pos: r.pos,
                            slot: x as u16,
                            item_id: 1400 + x as u32,
                            count: (x % 99 + 1) as u8,
                        },
                        EntityTick => S3BatchOp::SendSystemMessage {
                            player_eid: r.id,
                            message: &message,
                        },
                    };
                    assert_eq!(actual, expected);
                }
                assert_eq!(bridge.jni_crossings, 2);
            }
            "lifetime" => {
                for activation in [BlockEntityTick, EntityTick] {
                    let keep = request(activation, 11, 0);
                    let access = S3TickRequest {
                        generation: 1,
                        pos: (1, 64, 0),
                        ..keep
                    };
                    // Writing in the first activation succeeds, then use of the earlier
                    // handle from the next generation invalidates all of those writes.
                    let error = bridge.dispatch(&mut env, &[keep, access]).err().unwrap();
                    assert!(
                        error.contains("IllegalStateException: S3 batch failed"),
                        "{error}"
                    );
                    require_rollback(&bridge);
                    // The prior-generation handle must stay expired when a new, exact
                    // copy of the original tuple is active in a different batch.
                    assert_eq!(bridge.dispatch(&mut env, &[keep]).unwrap().len(), 1);
                    let same_identity = S3TickRequest {
                        generation: keep.generation,
                        ..access
                    };
                    let error = bridge.dispatch(&mut env, &[same_identity]).err().unwrap();
                    assert!(
                        error.contains("IllegalStateException: S3 batch failed"),
                        "{error}"
                    );
                    require_rollback(&bridge);
                }
                println!("expired entity and block entity handles rolled back");
            }
            "reentrancy" => {
                let at_depth_four = request(BlockEntityTick, 12, 4);
                let at_depth_five = request(BlockEntityTick, 12, 5);
                let ops = bridge.dispatch(&mut env, &[at_depth_four]).unwrap();
                assert!(ops.eq((1..=4).map(|delay| S3BatchOp::ScheduleTick {
                    dim: at_depth_four.dim,
                    pos: at_depth_four.pos,
                    delay,
                    priority: 0,
                })));
                let error = bridge
                    .dispatch(&mut env, &[at_depth_four, at_depth_five])
                    .err()
                    .unwrap();
                assert!(
                    error.contains("IllegalStateException: S3 batch failed"),
                    "{error}"
                );
                require_rollback(&bridge);
                println!("depth 4 committed and depth 5 rolled back");
            }
            "bounds" => {
                for (kind, x, error_text) in [
                    (13, 65, "oversized S3 UTF-8 message"),
                    (14, 4097, "response capacity exceeded"),
                    (15, 0, "Invalid S3 tick delay or priority"),
                    (16, 0, "Invalid S3 container slot or stack"),
                    (17, 0, "Invalid or oversized S3 UTF-8 message"),
                    (
                        18,
                        0,
                        "Legacy native world access is unavailable during S3 dispatch",
                    ),
                ] {
                    let valid = request(BlockEntityTick, 7, 3);
                    assert_eq!(bridge.dispatch(&mut env, &[valid]).unwrap().len(), 1);
                    let error = bridge
                        .dispatch(&mut env, &[valid, request(BlockEntityTick, kind, x)])
                        .err()
                        .unwrap();
                    assert!(error.contains(error_text), "{error}");
                    require_rollback(&bridge);
                }

                let requests = [
                    request(BlockEntityTick, 20, 0),
                    request(BlockEntityTick, 20, 1),
                ];
                let pointer = bridge.request.bytes.as_mut_ptr();
                let encode = |out: &mut [u8]| encode_s3_request_batch(out, 9, &requests).unwrap();
                let len = encode(unsafe { std::slice::from_raw_parts_mut(pointer, S3_CAPACITY) });
                for (len, error_text) in [
                    (len - 1, "count or size"),
                    (len + 1, "count or size"),
                    (S3_CAPACITY + 1, "buffer or length"),
                ] {
                    let error = bridge.invoke(&mut env, len as jint).unwrap_err();
                    assert!(error.contains(error_text), "{error}");
                    require_rollback(&bridge);
                }
                for (offset, bytes, error_text) in [
                    (2, &[2][..], "request header"),
                    (44, &[0xff][..], "activation identity"),
                    (45, &[3][..], "activation identity"),
                    (52, &[0; 4][..], "activation identity"),
                ] {
                    let out = unsafe { std::slice::from_raw_parts_mut(pointer, S3_CAPACITY) };
                    encode(out);
                    out[offset..offset + bytes.len()].copy_from_slice(bytes);
                    let error = bridge.invoke(&mut env, len as jint).unwrap_err();
                    assert!(error.contains(error_text), "{error}");
                    require_rollback(&bridge);
                }
                println!("malformed input and invalid or oversized output rejected");
            }
            _ => panic!("unknown S3 fixture mode {mode}"),
        }
        assert_eq!(bridge.dispatch(&mut env, &[]).unwrap().len(), 0);
        assert_eq!(
            bridge
                .dispatch(&mut env, &[request(BlockEntityTick, 7, 3)])
                .unwrap()
                .len(),
            1
        );
        env.call_static_method("net/megu/neoforge/Bootstrap", "close", "()V", &[])
            .unwrap();
        let error = bridge.dispatch(&mut env, &[]).err().unwrap();
        assert!(
            error.contains("S3 dispatch requires the bootstrap owner"),
            "{error}"
        );
        require_rollback(&bridge);
    }

    #[test]
    fn s1_commit_rolls_back_cancellation_and_rechecks_each_cas() {
        let _world = super::super::world_guard();
        let (x, y, z) = (3203, 88, -3207);
        let end = super::super::DimId::End;
        let nether = super::super::DimId::Nether;
        let state = |dim| super::super::block_at_dim(dim, x, y, z);
        let end_before = state(end);
        let nether_before = state(nether);
        let first = if end_before == 1 { 2 } else { 1 };
        let final_state = 10;
        let nether_state = if nether_before == 1 { 2 } else { 1 };
        let block = |dim, new_state, expected_state| MutationOp::SetBlockIf {
            dim,
            pos: (x, y, z),
            new_state,
            expected_state,
        };
        let batch = |canceled| S1EventOutcome {
            canceled,
            break_exp: None,
            chat_message: None,
            mutations: vec![
                block(2, first, Some(end_before)),
                block(2, 11, Some(end_before)), // stale after the first write
                block(2, final_state, Some(first)),
                block(1, nether_state, None),
                MutationOp::SendSystemMessage {
                    player_eid: 42,
                    message: "updated".into(),
                },
                MutationOp::RegisterCommand {
                    literal: "greet".into(),
                },
            ],
        };

        let mut canceled = batch(true);
        canceled.mutations.clear();
        assert_eq!(apply_s1_outcome(canceled), Ok(BatchCommitReport::default()));
        assert_eq!((state(end), state(nether)), (end_before, nether_before));

        let mut invalid = batch(false);
        invalid.mutations.push(block(3, 1, None));
        assert!(apply_s1_outcome(invalid).is_err());
        assert_eq!((state(end), state(nether)), (end_before, nether_before));

        assert!(apply_s1_outcome(batch(false))
            .unwrap_err()
            .contains("CAS precondition"));
        assert_eq!((state(end), state(nether)), (end_before, nether_before));

        let mut valid = batch(false);
        valid.mutations.remove(1);
        assert_eq!(
            apply_s1_outcome(valid),
            Ok(BatchCommitReport {
                applied_blocks: 3,
                skipped_cas_blocks: 0,
                system_messages: vec![(42, "updated".into())],
                registered_commands: vec!["greet".into()],
            })
        );
        assert_eq!((state(end), state(nether)), (final_state, nether_state));
        assert!(super::super::set_block_if_dim(
            end,
            x,
            y,
            z,
            end_before,
            Some(final_state)
        ));
        assert!(super::super::set_block_if_dim(
            nether,
            x,
            y,
            z,
            nether_before,
            Some(nether_state)
        ));
    }

    #[test]
    fn s1_cross_dimension_failed_last_cas_is_atomic() {
        let _world = super::super::world_guard();
        let pos = (3209, 85, -3206);
        let dim = [
            super::super::DimId::Overworld,
            super::super::DimId::Nether,
            super::super::DimId::End,
        ];
        let previous = dim.map(|d| super::super::block_at_dim(d, pos.0, pos.1, pos.2));
        let mutations = dim
            .iter()
            .enumerate()
            .map(|(i, _)| MutationOp::SetBlockIf {
                dim: i as u8,
                pos,
                new_state: if previous[i] == 1 { 2 } else { 1 },
                expected_state: Some(if i == 2 { u32::MAX } else { previous[i] }),
            })
            .collect();
        let failure = S1EventOutcome {
            canceled: false,
            break_exp: None,
            chat_message: None,
            mutations,
        };
        // The invalid final CAS must reject the whole batch before the
        // Overworld or Nether can acquire even a transient edit.
        assert!(apply_s1_outcome(failure).is_err());
        assert_eq!(
            dim.map(|d| super::super::block_at_dim(d, pos.0, pos.1, pos.2)),
            previous
        );

        let mutations = dim
            .iter()
            .enumerate()
            .map(|(i, _)| MutationOp::SetBlockIf {
                dim: i as u8,
                pos,
                new_state: if previous[i] == 1 { 2 } else { 1 },
                expected_state: Some(if i == 2 { 0 } else { previous[i] }),
            })
            .collect();
        // A valid but stale final expected state must also roll back all dimensions.
        let mut stale = S1EventOutcome {
            canceled: false,
            break_exp: None,
            chat_message: None,
            mutations,
        };
        let stale_state = if previous[2] == 0 { 1 } else { 0 };
        if let MutationOp::SetBlockIf { expected_state, .. } = &mut stale.mutations[2] {
            *expected_state = Some(stale_state);
        }
        assert!(apply_s1_outcome(stale)
            .unwrap_err()
            .contains("CAS precondition"));
        assert_eq!(
            dim.map(|d| super::super::block_at_dim(d, pos.0, pos.1, pos.2)),
            previous
        );
    }

    #[test]
    fn s1_invalid_bounds_states_counts_and_canceled_outcomes_fail_closed() {
        let _world = super::super::world_guard();
        let pos = (3214, 80, -3212);
        let end = super::super::DimId::End;
        let before = super::super::block_at_dim(end, pos.0, pos.1, pos.2);
        let good = || MutationOp::SetBlockIf {
            dim: 2,
            pos,
            new_state: 1,
            expected_state: Some(before),
        };
        let check = |mutation: MutationOp| {
            let outcome = S1EventOutcome {
                canceled: false,
                break_exp: None,
                chat_message: None,
                mutations: vec![good(), mutation],
            };
            assert!(apply_s1_outcome(outcome).is_err());
            assert_eq!(super::super::block_at_dim(end, pos.0, pos.1, pos.2), before);
        };
        for (dim, y) in [
            (0, -65),
            (0, 320),
            (1, -1),
            (1, 256),
            (2, -1),
            (2, 256),
            (3, 80),
            (u8::MAX, 80),
        ] {
            check(MutationOp::SetBlockIf {
                dim,
                pos: (pos.0, y, pos.2),
                new_state: 1,
                expected_state: None,
            });
        }
        for (new_state, expected_state) in [(u32::MAX, None), (1, Some(u32::MAX))] {
            check(MutationOp::SetBlockIf {
                dim: 2,
                pos,
                new_state,
                expected_state,
            });
        }
        assert!(apply_s1_outcome(S1EventOutcome {
            canceled: true,
            break_exp: None,
            chat_message: None,
            mutations: vec![good()]
        })
        .is_err());
        assert_eq!(super::super::block_at_dim(end, pos.0, pos.1, pos.2), before);
        let mut mutations = (0..S1_MAX_MUTATIONS)
            .map(|_| MutationOp::SendSystemMessage {
                player_eid: 1,
                message: "x".into(),
            })
            .collect::<Vec<_>>();
        mutations.insert(0, good());
        let outcome = S1EventOutcome {
            canceled: false,
            break_exp: None,
            chat_message: None,
            mutations,
        };
        assert!(apply_s1_outcome(outcome).is_err());
        assert_eq!(super::super::block_at_dim(end, pos.0, pos.1, pos.2), before);
    }

    #[cfg(feature = "neoforge-events")]
    #[test]
    fn s3_s4_host_rejects_oversized_and_multiple_payloads() {
        use crate::landing_types::{S3Activation, S3TickRequest, S3_MAX_RECORDS};

        let request = S3TickRequest {
            activation: S3Activation::BlockEntityTick,
            dim: 0,
            kind: 1,
            id: 1,
            generation: 1,
            pos: (0, 64, 0),
            state: 1,
        };
        let mut buf = vec![0; S3_CAPACITY];
        assert!(encode_s3_request_batch(&mut buf, 1, &vec![request; S3_MAX_RECORDS + 1]).is_err());
        let mut response = vec![b'S', b'3', 1, 1];
        response.extend_from_slice(&((S3_MAX_RECORDS + 1) as u32).to_le_bytes());
        response.extend_from_slice(&1u64.to_le_bytes());
        assert!(decode_s3_response_batch(&response, 1, &[request]).is_err());

        let envelope = CustomPayloadEnvelope {
            channel: "test:hello".into(),
            target_eid: None,
            bytes: vec![1, 2],
        };
        let valid = encode_s4_payload_batch(std::slice::from_ref(&envelope)).unwrap();
        assert!(validate_s4_inbound_frame(&valid).is_ok());
        assert!(validate_s4_inbound_frame(&valid[..valid.len() - 1]).is_err());
        let double = encode_s4_payload_batch(&[envelope.clone(), envelope.clone()]).unwrap();
        assert!(validate_s4_inbound_frame(&double).is_err());
        let targeted = encode_s4_payload_batch(&[CustomPayloadEnvelope {
            target_eid: Some(42),
            ..envelope.clone()
        }])
        .unwrap();
        assert!(validate_s4_inbound_frame(&targeted).is_err());
        let mut oversized_header = valid.clone();
        let payload_offset = oversized_header.len() - envelope.bytes.len();
        oversized_header[payload_offset - 4..payload_offset]
            .copy_from_slice(&((S4_MAX_PAYLOAD + 1) as u32).to_le_bytes());
        assert!(validate_s4_inbound_frame(&oversized_header)
            .unwrap_err()
            .contains("oversized S4 payload frame"));
        let too_many = vec![envelope; 65];
        assert!(encode_s4_payload_batch(&too_many).is_err());
        let oversized = vec![0; S4_MAX_PAYLOAD + 1];
        assert!(encode_s4_payload_batch(&[CustomPayloadEnvelope {
            channel: "test:hello".into(),
            target_eid: None,
            bytes: oversized,
        }])
        .is_err());
    }

    /// S2 Open → Frozen lifecycle: post-freeze and duplicate or
    /// reserved-namespace registrations fail closed, and the sealed table
    /// round-trips through the production wire decoder.
    #[test]
    fn jni_contract_registry_open_to_frozen() {
        use crate::landing_types::ModRegistry;

        let mut registry = ModRegistryBuilder::new();
        assert!(!registry.frozen());
        assert!(registry.to_wire().is_err());
        registry.register_block("beta:zeta").unwrap();
        registry.register_block("alpha:stone").unwrap();
        registry.register_item("alpha:gem").unwrap();

        for name in [
            "minecraft:stone",
            "Alpha:bad",
            "nonsense",
            "mod:",
            ":path",
            "mod name:x",
            "mod:bad path",
        ] {
            assert!(registry.register_block(name).is_err(), "{name} admitted");
            assert!(registry.register_item(name).is_err(), "{name} admitted");
        }
        assert!(registry
            .register_block("beta:zeta")
            .unwrap_err()
            .contains("Duplicate registry entry minecraft:block beta:zeta"));
        // The same name in another registry is a distinct entry, not a collision.
        registry.register_item("beta:zeta").unwrap();
        assert!(registry
            .register_item("beta:zeta")
            .unwrap_err()
            .contains("Duplicate registry entry minecraft:item beta:zeta"));

        registry.freeze();
        assert!(registry.frozen());
        for name in ["late:block"] {
            let error = registry.register_block(name).unwrap_err();
            assert!(error.contains("outside the register phase"), "{error}");
        }
        assert_eq!(
            registry.to_wire().unwrap(),
            "S2\nminecraft:block\t26684\talpha:stone\nminecraft:block\t26685\tbeta:zeta\nminecraft:item\t1333\talpha:gem\nminecraft:item\t1334\tbeta:zeta\nend"
        );
        // The frozen snapshot is exactly what ModRegistrySnapshot::from_wire accepts.
        let snapshot = ModRegistrySnapshot::from_wire(&registry.to_wire().unwrap()).unwrap();
        assert_eq!(
            snapshot
                .entries()
                .iter()
                .map(|entry| (entry.registry, entry.name.as_str(), entry.runtime_id))
                .collect::<Vec<_>>(),
            vec![
                (ModRegistry::Block, "alpha:stone", FIRST_MOD_BLOCK_STATE_ID),
                (ModRegistry::Block, "beta:zeta", FIRST_MOD_BLOCK_STATE_ID + 1),
                (ModRegistry::Item, "alpha:gem", FIRST_MOD_ITEM_ID),
                (ModRegistry::Item, "beta:zeta", FIRST_MOD_ITEM_ID + 1),
            ]
        );
    }

    /// Java→Rust world commit consistency: a Java-staged batch is validated
    /// and committed atomically by Rust, while canceled or CAS-violating
    /// batches leave every dimension untouched.
    #[test]
    fn jni_contract_world_commit_atomic_consistency() {
        let _world = super::super::world_guard();
        let dim = super::super::DimId::Overworld;
        let pos = (3317, 84, -3321);
        let before = super::super::block_at_dim(dim, pos.0, pos.1, pos.2);
        let replacement = if before == 1 { 2 } else { 1 };

        // A canceled Java outcome must not stage any world mutation.
        let report = apply_s1_outcome(S1EventOutcome {
            canceled: true,
            break_exp: None,
            chat_message: None,
            mutations: Vec::new(),
        })
        .unwrap();
        assert_eq!(report, super::BatchCommitReport::default());
        assert_eq!(super::super::block_at_dim(dim, pos.0, pos.1, pos.2), before);

        // A staged CAS that matches commits exactly once.
        let report = apply_s1_outcome(S1EventOutcome {
            canceled: false,
            break_exp: Some(3),
            chat_message: None,
            mutations: vec![
                MutationOp::SetBlockIf {
                    dim: 0,
                    pos,
                    new_state: replacement,
                    expected_state: Some(before),
                },
                MutationOp::SendSystemMessage {
                    player_eid: 9,
                    message: "committed".into(),
                },
            ],
        })
        .unwrap();
        assert_eq!(report.applied_blocks, 1);
        assert_eq!(report.system_messages, vec![(9, "committed".to_owned())]);
        assert_eq!(
            super::super::block_at_dim(dim, pos.0, pos.1, pos.2),
            replacement
        );

        // A stale CAS anywhere in the batch rejects it wholesale — including
        // the already-staged earlier entries.
        let stale = if replacement == 1 { 2 } else { 1 };
        let neighbor_before =
            super::super::block_at_dim(dim, pos.0 + 1, pos.1, pos.2);
        let neighbor_stale = if neighbor_before == 1 { 2 } else { 1 };
        assert!(apply_s1_outcome(S1EventOutcome {
            canceled: false,
            break_exp: None,
            chat_message: None,
            mutations: vec![
                MutationOp::SetBlockIf {
                    dim: 0,
                    pos,
                    new_state: stale,
                    expected_state: Some(replacement),
                },
                MutationOp::SetBlockIf {
                    dim: 0,
                    pos: (pos.0 + 1, pos.1, pos.2),
                    new_state: 1,
                    expected_state: Some(neighbor_stale),
                },
            ],
        })
        .unwrap_err()
        .contains("CAS precondition"));
        assert_eq!(
            super::super::block_at_dim(dim, pos.0, pos.1, pos.2),
            replacement
        );
    }

    /// Zero registered callbacks: 1,000 dispatches across every entry point
    /// must execute exactly 0 Java invocations. `java_callbacks == false`
    /// mirrors `Bootstrap.javaCallbacks() == 0`, so dispatch answers
    /// deterministically in Rust and never queues a job for the JVM owner.
    #[cfg(feature = "neoforge-events")]
    #[test]
    fn jni_contract_zero_listeners_makes_zero_jvm_calls() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use crate::landing_types::S3Activation;

        let (send, receive) = std::sync::mpsc::sync_channel::<NeoForgeJob>(1024);
        let runtime = NeoForgeRuntime {
            registry: ModRegistrySnapshot::from_wire("S2\nend").unwrap(),
            commands: Vec::new(),
            java_callbacks: false,
            event_mask: AtomicU32::new(0),
            jobs: send,
            staged: std::sync::Mutex::new(None),
            #[cfg(feature = "mod-suite")]
            registration_census: "SR1\nend".to_string(),
        };
        let baseline = jni_dispatch_count();
        for i in 0..1_000 {
            let event = match i % 3 {
                0 => S1Event::PlayerLogout(7, "Alex".to_string()),
                1 => S1Event::ServerChat {
                    player: (7, "Alex".to_string()),
                    raw_text: "hello".to_string(),
                },
                _ => S1Event::BlockBreak {
                    dim: 0,
                    pos: (i as i32, 70, -i as i32),
                    state: 1,
                    player: (7, "Alex".to_string()),
                    exp_to_drop: 0,
                },
            };
            let outcome = runtime.event(event).unwrap();
            assert!(!outcome.canceled && outcome.mutations.is_empty());
            let ticks = runtime
                .player_ticks(vec![S3TickRequest {
                    activation: S3Activation::EntityTick,
                    dim: 0,
                    kind: 7,
                    id: i as i32,
                    generation: 1,
                    pos: (i as i32, 64, -i as i32),
                    state: 5,
                }])
                .unwrap();
            assert!(ticks.mutations.is_empty());
        }
        // Idle dispatch still fails closed exactly like the empty Java side.
        assert_eq!(
            runtime
                .event(S1Event::Command {
                    dim: 0,
                    pos: (0, 0, 0),
                    name: "Alex".into(),
                    literal: "greet".into(),
                })
                .unwrap_err(),
            "java.lang.IllegalArgumentException: Unknown command: greet"
        );
        assert_eq!(
            runtime
                .event(S1Event::BlockBreak {
                    dim: 3,
                    pos: (0, 70, 0),
                    state: 1,
                    player: (7, "Alex".to_string()),
                    exp_to_drop: 0,
                })
                .unwrap_err(),
            "java.lang.IllegalArgumentException: Invalid S1 dimension slot 3"
        );
        assert!(runtime
            .player_ticks(vec![S3TickRequest {
                activation: S3Activation::EntityTick,
                dim: 0,
                kind: 1,
                id: 1,
                generation: 0,
                pos: (0, 64, 0),
                state: 1,
            }])
            .unwrap_err()
            .contains("invalid S3 request identity"));
        assert_eq!(
            runtime
                .payload(
                    7,
                    "Alex".into(),
                    CustomPayloadEnvelope {
                        channel: "fixture:probe".into(),
                        target_eid: Some(3),
                        bytes: vec![1],
                    },
                )
                .unwrap_err(),
            "S4 C2S payload has a target"
        );
        assert_eq!(
            runtime
                .payload(
                    7,
                    "Alex".into(),
                    CustomPayloadEnvelope {
                        channel: "fixture:probe".into(),
                        target_eid: None,
                        bytes: vec![1],
                    },
                )
                .unwrap_err(),
            "java.lang.IllegalStateException: Unregistered S4 C2S channel fixture:probe in PLAY"
        );
        // Counter-proven idle: no Java dispatch ran and no job ever reached
        // the JVM owner's queue.
        assert_eq!(jni_dispatch_count() - baseline, 0);
        assert!(matches!(
            receive.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));

        // With callbacks present the same methods must take the JNI path;
        // a dead owner channel proves the flag routes the call to Java.
        let (dead_send, dead_receive) = std::sync::mpsc::sync_channel::<NeoForgeJob>(4);
        drop(dead_receive);
        let subscribed = NeoForgeRuntime {
            registry: ModRegistrySnapshot::from_wire("S2\nend").unwrap(),
            commands: Vec::new(),
            java_callbacks: true,
            event_mask: AtomicU32::new(u32::MAX),
            jobs: dead_send,
            staged: std::sync::Mutex::new(None),
            #[cfg(feature = "mod-suite")]
            registration_census: "SR1\nend".to_string(),
        };
        for result in [
            subscribed
                .event(S1Event::PlayerLogout(7, "Alex".into()))
                .unwrap_err(),
            subscribed
                .player_ticks(vec![S3TickRequest {
                    activation: S3Activation::EntityTick,
                    dim: 0,
                    kind: 1,
                    id: 1,
                    generation: 1,
                    pos: (0, 64, 0),
                    state: 1,
                }])
                .unwrap_err(),
            subscribed
                .payload(
                    7,
                    "Alex".into(),
                    CustomPayloadEnvelope {
                        channel: "fixture:probe".into(),
                        target_eid: None,
                        bytes: vec![1],
                    },
                )
                .unwrap_err(),
        ] {
            assert_eq!(result, "NeoForge JVM owner stopped");
        }
    }

    /// The zero-callback trample shortcut applies `Host.setBlock(x,y,z,10)`
    /// semantics in Rust: a matching CAS commits once and reports the same
    /// `changed` flag with zero dispatches.
    #[cfg(feature = "neoforge-events")]
    #[test]
    fn jni_contract_idle_trample_commits_without_jni() {
        let _world = super::super::world_guard();
        let dim = super::super::DimId::Overworld;
        let pos = (3401, 83, -3407);
        let farmland = 4286;
        assert!(super::super::set_block_if_dim(dim, pos.0, pos.1, pos.2, farmland, None));
        let baseline = jni_dispatch_count();

        let (reply, receive) = std::sync::mpsc::sync_channel(1);
        let served = serve_trample_idle(Request {
            trample: Trample {
                dim: 0,
                position: pos,
                state: farmland,
                distance: 3.5,
            },
            reply,
        });
        assert!(served);
        assert_eq!(receive.recv().unwrap(), Ok(true));
        assert_eq!(super::super::block_at_dim(dim, pos.0, pos.1, pos.2), 10);
        assert_eq!(jni_dispatch_count() - baseline, 0);

        // A stale expected state fails the CAS the same way the native
        // setBlock ABI reports no commit.
        let (reply, receive) = std::sync::mpsc::sync_channel(1);
        let served = serve_trample_idle(Request {
            trample: Trample {
                dim: 0,
                position: pos,
                state: 1,
                distance: 3.5,
            },
            reply,
        });
        assert!(served);
        assert_eq!(receive.recv().unwrap(), Ok(false));
        assert_eq!(super::super::block_at_dim(dim, pos.0, pos.1, pos.2), 10);
        assert_eq!(jni_dispatch_count() - baseline, 0);
    }

    /// The frozen-callback census the host consumes from `Bootstrap` must
    /// agree with what the bootstrap actually registered.
    #[cfg(feature = "neoforge-events")]
    #[test]
    fn jni_contract_callback_census_matches_fixture() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (Some(directory), Some(expected)) = (
            std::env::var_os("MEGU_JNI_FIXTURE"),
            std::env::var_os("MEGU_JNI_EXPECT_CALLBACKS"),
        ) else {
            return;
        };
        let directory = Path::new(&directory);
        let classpath = std::fs::read_to_string(directory.join("classpath.txt")).unwrap();
        let jvm = create_jvm(&classpath).unwrap();
        let mut env = jvm.attach_current_thread().unwrap();
        let path = JObject::from(env.new_string(directory.to_str().unwrap()).unwrap());
        let host = env.call_static_method(
            "net/megu/neoforge/Bootstrap",
            "initialize",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&path)],
        );
        let host = host.unwrap_or_else(|error| panic!("{}", java_error(&mut env, error)));
        register_host(&mut env, host.l().unwrap()).unwrap();
        assert_eq!(
            fetch_java_callbacks(&mut env).unwrap(),
            expected.to_string_lossy() == "1",
            "javaCallbacks() disagrees with fixture mod set"
        );
    }

    /// 10,000 consecutive dispatch invocations through bounded local frames:
    /// an unbounded frame would overflow the JVM local reference table, Java
    /// exceptions must clear into `Err` without poisoning `JNIEnv`, and
    /// scoped thread attachment must never detach an owner or leak.
    #[cfg(feature = "neoforge-events")]
    #[test]
    fn jni_contract_10k_localref_exception_and_thread_attach_stress() {
        // The Python suite supplies the audited fixture dir (classpath.txt +
        // mods/) and runs this test alone: one JavaVM per process.
        let Some(directory) = std::env::var_os("MEGU_JNI_FIXTURE") else {
            return;
        };
        let directory = Path::new(&directory);
        let classpath = std::fs::read_to_string(directory.join("classpath.txt")).unwrap();
        let jvm = create_jvm(&classpath).unwrap();
        let mut env = jvm.attach_current_thread().unwrap();
        let path = JObject::from(env.new_string(directory.to_str().unwrap()).unwrap());
        let host = env.call_static_method(
            "net/megu/neoforge/Bootstrap",
            "initialize",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&path)],
        );
        let host = host.unwrap_or_else(|error| panic!("{}", java_error(&mut env, error)));
        register_host(&mut env, host.l().unwrap()).unwrap();
        let hooks = env
            .call_static_method(
                "net/megu/neoforge/Bootstrap",
                "initializeServer",
                "()Ljava/lang/Class;",
                &[],
            )
            .unwrap_or_else(|error| panic!("{}", java_error(&mut env, error)))
            .l()
            .unwrap();
        let hooks = <&JClass>::from(&hooks);
        assert!(fetch_java_callbacks(&mut env).unwrap(), "fixture has listeners");

        let mut exceptions = 0u64;
        let baseline = jni_dispatch_count();
        for i in 0..10_000i32 {
            let outcome = dispatch_s1_event(
                &mut env,
                hooks,
                S1Event::ServerChat {
                    player: (i, "Alex"),
                    raw_text: "hi",
                },
            )
            .unwrap_or_else(|error| panic!("dispatch {i}: {error}"));
            assert!(!outcome.canceled);
            if i % 500 == 499 {
                // A Java exception must surface as a clean Err and leave the
                // owner able to keep dispatching.
                let error = dispatch_s1_event(
                    &mut env,
                    hooks,
                    S1Event::Command {
                        dim: 0,
                        pos: (0, 0, 0),
                        name: "Alex",
                        literal: "not-a-command",
                    },
                )
                .unwrap_err();
                assert!(error.contains("java.lang.IllegalArgumentException"), "{error}");
                exceptions += 1;
            }
        }
        assert_eq!(jni_dispatch_count() - baseline, 10_000 + exceptions);

        // Scoped attach on the already-attached owner is a no-op: it must not
        // detach the pre-existing attachment when the guard drops.
        let attached = jvm.threads_attached();
        {
            let _nested = jvm.attach_current_thread().unwrap();
            assert_eq!(jvm.threads_attached(), attached);
            assert!(jvm.get_env().is_ok());
        }
        assert!(jvm.get_env().is_ok(), "nested attach detached the owner");
        assert_eq!(jvm.threads_attached(), attached);

        // A worker attaches for scoped JNI work and the guard detaches it.
        let vm = &jvm;
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(vm.get_env().is_err());
                    {
                        let _guard = vm.attach_current_thread().unwrap();
                        assert!(vm.get_env().is_ok());
                        assert_eq!(vm.threads_attached(), attached + 1);
                    }
                    assert!(vm.get_env().is_err(), "worker survived guard drop");
                    assert_eq!(vm.threads_attached(), attached);
                })
                .join()
                .unwrap();
        });
        println!(
            "PASS 10000 local-frame dispatches, {exceptions} exception clears, scoped attach/detach"
        );
    }

    /// Counting stub bus: `post` is the only JNI-relevant crossing, so the
    /// invocation cell proves exactly which hosts the dispatch layer reached.
    struct StubBus {
        loader: Loader,
        callbacks: usize,
        invocations: std::rc::Rc<std::cell::Cell<usize>>,
        respond: Box<dyn Fn(&DualLoaderEvent) -> Result<S1EventOutcome, String>>,
    }

    impl DualLoaderBus for StubBus {
        fn loader(&self) -> Loader {
            self.loader
        }
        fn callbacks(&self) -> usize {
            self.callbacks
        }
        fn post(&self, event: &DualLoaderEvent) -> Result<S1EventOutcome, String> {
            self.invocations.set(self.invocations.get() + 1);
            (self.respond)(event)
        }
    }

    fn stub_bus(
        loader: Loader,
        callbacks: usize,
        invocations: &std::rc::Rc<std::cell::Cell<usize>>,
        respond: impl Fn(&DualLoaderEvent) -> Result<S1EventOutcome, String> + 'static,
    ) -> StubBus {
        StubBus {
            loader,
            callbacks,
            invocations: invocations.clone(),
            respond: Box::new(respond),
        }
    }

    /// The deterministic Sinytra-free bridge: NeoForge `create:brass_ingot`
    /// and Fabric `my_fabric:brass_gear` register into one canonical table,
    /// share `#c:*` common tags, reject cross-loader duplicate IDs, and merge
    /// staged CAS mutations in loader rank order onto the one Rust world.
    #[test]
    fn dual_loader_neoforge_and_fabric_share_registry_tags_and_commit_cas_atomically() {
        let _world = super::super::world_guard();
        let dim = super::super::DimId::Overworld;
        let pos = (3511, 91, -3512);
        let neighbor = (3512, 91, -3512);
        let before = super::super::block_at_dim(dim, pos.0, pos.1, pos.2);
        let neighbor_before = super::super::block_at_dim(dim, neighbor.0, neighbor.1, neighbor.2);

        let mut registry = DualLoaderRegistry::new();
        registry
            .register(
                Loader::NeoForge,
                ModRegistry::Item,
                "create:brass_ingot",
                &["c:ingots/brass"],
            )
            .unwrap();
        registry
            .register(
                Loader::Fabric,
                ModRegistry::Item,
                "my_fabric:brass_gear",
                &["#c:ingots/brass"],
            )
            .unwrap();
        registry
            .register(
                Loader::NeoForge,
                ModRegistry::Block,
                "create:brass_block",
                &["c:storage_blocks/brass"],
            )
            .unwrap();

        // Cross-loader duplicate IDs fail closed no matter which bus retries.
        let error = registry
            .register(Loader::Fabric, ModRegistry::Item, "create:brass_ingot", &[])
            .unwrap_err();
        assert!(
            error.contains("Duplicate registry entry create:brass_ingot"),
            "{error}"
        );
        assert!(registry
            .register(Loader::NeoForge, ModRegistry::Item, "my_fabric:brass_gear", &[])
            .is_err());
        // The same name in another registry stays a distinct entry.
        registry
            .register(Loader::Fabric, ModRegistry::Block, "my_fabric:brass_gear", &[])
            .unwrap();
        for (loader, name, tags) in [
            (Loader::NeoForge, "minecraft:brass", &[][..]),
            (Loader::Fabric, "UPPER:name", &[][..]),
            (Loader::Fabric, "x:ok_name", &["not a tag"][..]),
        ] {
            assert!(
                registry
                    .register(loader, ModRegistry::Item, name, tags)
                    .is_err(),
                "{name} admitted"
            );
        }

        // Both loaders merge into the shared `#c:*` common-tag view.
        for tag in ["c:ingots/brass", "#c:ingots/brass"] {
            assert_eq!(
                registry.members(tag),
                ["create:brass_ingot", "my_fabric:brass_gear"]
            );
        }
        assert_eq!(
            registry.members("c:storage_blocks/brass"),
            ["create:brass_block"]
        );
        assert!(registry.members("c:missing/tag").is_empty());

        registry.freeze();
        assert!(registry
            .register(Loader::NeoForge, ModRegistry::Item, "late:item", &[])
            .unwrap_err()
            .contains("outside the register phase"));
        // The shared table still produces the exact S2 wire contract.
        let snapshot = ModRegistrySnapshot::from_wire(&registry.to_wire().unwrap()).unwrap();
        assert_eq!(
            snapshot
                .entries()
                .iter()
                .map(|entry| (entry.registry, entry.name.as_str()))
                .collect::<Vec<_>>(),
            [
                (ModRegistry::Block, "create:brass_block"),
                (ModRegistry::Block, "my_fabric:brass_gear"),
                (ModRegistry::Item, "create:brass_ingot"),
                (ModRegistry::Item, "my_fabric:brass_gear"),
            ]
        );

        // Mount out of rank order on purpose: Fabric must still dispatch
        // first, so its staged write is the state NeoForge's CAS expects.
        let mid = if before == 1 { 2 } else { 1 };
        let end_state = 10;
        let event = DualLoaderEvent::BlockBreak {
            dim: 0,
            pos,
            state: before,
            player_eid: 7,
            exp_to_drop: 0,
        };
        let neo_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let fab_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut host = DualLoaderHost::new(registry);
        host.mount(Box::new(stub_bus(Loader::NeoForge, 1, &neo_invocations, move |event| {
            assert!(matches!(event, DualLoaderEvent::BlockBreak { .. }));
            Ok(S1EventOutcome {
                canceled: false,
                break_exp: Some(4),
                chat_message: None,
                mutations: vec![
                    MutationOp::SetBlockIf {
                        dim: 0,
                        pos,
                        new_state: end_state,
                        expected_state: Some(mid),
                    },
                    MutationOp::SendSystemMessage {
                        player_eid: 7,
                        message: "neoforge".into(),
                    },
                    MutationOp::RegisterCommand {
                        literal: "nf_greet".into(),
                    },
                ],
            })
        })));
        host.mount(Box::new(stub_bus(Loader::Fabric, 1, &fab_invocations, move |event| {
            assert!(matches!(event, DualLoaderEvent::BlockBreak { .. }));
            Ok(S1EventOutcome {
                canceled: false,
                break_exp: Some(2),
                chat_message: Some("fabric".into()),
                mutations: vec![
                    MutationOp::SetBlockIf {
                        dim: 0,
                        pos,
                        new_state: mid,
                        expected_state: Some(before),
                    },
                    MutationOp::SetBlockIf {
                        dim: 0,
                        pos: neighbor,
                        new_state: 10,
                        expected_state: Some(neighbor_before),
                    },
                    MutationOp::SendSystemMessage {
                        player_eid: 7,
                        message: "fabric".into(),
                    },
                ],
            })
        })));
        assert_eq!(host.total_callbacks(), 2);

        let commit = host.dispatch(&event).unwrap();
        assert_eq!(fab_invocations.get(), 1);
        assert_eq!(neo_invocations.get(), 1);
        // Deterministic order: Fabric's staged write landed first, so
        // NeoForge's CAS on expected=mid validated inside one atomic batch,
        // and the later dispatcher's break_exp won the merge.
        assert_eq!(
            commit.report,
            BatchCommitReport {
                applied_blocks: 3,
                skipped_cas_blocks: 0,
                system_messages: vec![(7, "fabric".into()), (7, "neoforge".into())],
                registered_commands: vec!["nf_greet".into()],
            }
        );
        assert_eq!(commit.break_exp, Some(4));
        assert_eq!(commit.chat_message.as_deref(), Some("fabric"));
        assert_eq!(super::super::block_at_dim(dim, pos.0, pos.1, pos.2), end_state);
        assert_eq!(
            super::super::block_at_dim(dim, neighbor.0, neighbor.1, neighbor.2),
            10
        );

        // A stale CAS anywhere in the merged batch rejects every host's
        // staging before a single world write lands.
        let stale_pos = (3513, 91, -3512);
        let stale_before = super::super::block_at_dim(dim, stale_pos.0, stale_pos.1, stale_pos.2);
        let neo_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let fab_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut registry = DualLoaderRegistry::new();
        registry.freeze();
        let mut host = DualLoaderHost::new(registry);
        host.mount(Box::new(stub_bus(Loader::NeoForge, 1, &neo_invocations, move |_| {
            Ok(S1EventOutcome {
                canceled: false,
                break_exp: None,
                chat_message: None,
                mutations: vec![MutationOp::SetBlockIf {
                    dim: 0,
                    pos: stale_pos,
                    new_state: 10,
                    // Stale after Fabric's staged write: the merged batch must
                    // roll back before either host's edit reaches the world.
                    expected_state: Some(stale_before),
                }],
            })
        })));
        host.mount(Box::new(stub_bus(Loader::Fabric, 1, &fab_invocations, move |_| {
            Ok(S1EventOutcome {
                canceled: false,
                break_exp: None,
                chat_message: None,
                mutations: vec![MutationOp::SetBlockIf {
                    dim: 0,
                    pos: stale_pos,
                    new_state: if stale_before == 1 { 2 } else { 1 },
                    expected_state: Some(stale_before),
                }],
            })
        })));
        let stale_event = DualLoaderEvent::UseBlock {
            dim: 0,
            pos: stale_pos,
            state: stale_before,
            player_eid: 7,
        };
        let error = host.dispatch(&stale_event).unwrap_err();
        assert!(error.contains("CAS precondition"), "{error}");
        assert_eq!(fab_invocations.get(), 1);
        assert_eq!(neo_invocations.get(), 1);
        assert_eq!(
            super::super::block_at_dim(dim, stale_pos.0, stale_pos.1, stale_pos.2),
            stale_before
        );

        // Cancellation on either bus revokes the entire cross-loader commit:
        // Fabric's earlier staging must not reach the world.
        let canceled_pos = (3514, 91, -3512);
        let canceled_before =
            super::super::block_at_dim(dim, canceled_pos.0, canceled_pos.1, canceled_pos.2);
        let mut registry = DualLoaderRegistry::new();
        registry.freeze();
        let mut host = DualLoaderHost::new(registry);
        host.mount(Box::new(stub_bus(
            Loader::NeoForge,
            1,
            &std::rc::Rc::new(std::cell::Cell::new(0)),
            |_| {
                Ok(S1EventOutcome {
                    canceled: true,
                    break_exp: None,
                    chat_message: None,
                    mutations: Vec::new(),
                })
            },
        )));
        host.mount(Box::new(stub_bus(
            Loader::Fabric,
            1,
            &std::rc::Rc::new(std::cell::Cell::new(0)),
            move |_| {
                Ok(S1EventOutcome {
                    canceled: false,
                    break_exp: None,
                    chat_message: None,
                    mutations: vec![MutationOp::SetBlockIf {
                        dim: 0,
                        pos: canceled_pos,
                        new_state: 10,
                        expected_state: Some(canceled_before),
                    }],
                })
            },
        )));
        let commit = host
            .dispatch(&DualLoaderEvent::UseBlock {
                dim: 0,
                pos: canceled_pos,
                state: canceled_before,
                player_eid: 7,
            })
            .unwrap();
        assert_eq!(commit, DualLoaderCommit::default());
        assert_eq!(
            super::super::block_at_dim(dim, canceled_pos.0, canceled_pos.1, canceled_pos.2),
            canceled_before
        );

        // A mod block state must resolve in the shared cross-loader registry,
        // not only in the posting loader's own slice: an ID absent from the
        // shared table fails closed at the dual-loader gate, while a
        // registered ID clears that gate and is then left to the mounted
        // runtime contract inside `apply_s1_outcome` (none is mounted in a
        // standalone host, so the world-commit layer still rejects it).
        for (pos, new_state, reason) in [
            (
                (3515, 91, -3512),
                FIRST_MOD_BLOCK_STATE_ID,
                "invalid S1 block state",
            ),
            (
                (3516, 91, -3512),
                FIRST_MOD_BLOCK_STATE_ID + 40,
                "unknown dual-loader block state",
            ),
        ] {
            let mut registry = DualLoaderRegistry::new();
            registry
                .register(Loader::NeoForge, ModRegistry::Block, "create:brass_block", &[])
                .unwrap();
            registry.freeze();
            assert_eq!(
                registry.entries()[0].runtime_id,
                FIRST_MOD_BLOCK_STATE_ID
            );
            let mut host = DualLoaderHost::new(registry);
            host.mount(Box::new(stub_bus(
                Loader::Fabric,
                1,
                &std::rc::Rc::new(std::cell::Cell::new(0)),
                move |_| {
                    Ok(S1EventOutcome {
                        canceled: false,
                        break_exp: None,
                        chat_message: None,
                        mutations: vec![MutationOp::SetBlockIf {
                            dim: 0,
                            pos,
                            new_state,
                            expected_state: None,
                        }],
                    })
                },
            )));
            let error = host
                .dispatch(&DualLoaderEvent::UseBlock {
                    dim: 0,
                    pos,
                    state: 1,
                    player_eid: 7,
                })
                .unwrap_err();
            assert!(error.contains(reason), "{new_state}: {error}");
        }
    }

    /// `total_callbacks() == 0` proves every mounted bus is frozen-empty:
    /// dispatch answers the deterministic empty outcome with zero host
    /// invocations and zero JNI crossings — the idle fast path is preserved.
    #[test]
    fn dual_loader_idle_zero_callbacks_makes_zero_calls() {
        let _world = super::super::world_guard();
        let mut registry = DualLoaderRegistry::new();
        registry
            .register(
                Loader::NeoForge,
                ModRegistry::Item,
                "create:brass_ingot",
                &["c:ingots/brass"],
            )
            .unwrap();
        registry
            .register(
                Loader::Fabric,
                ModRegistry::Item,
                "my_fabric:brass_gear",
                &["c:ingots/brass"],
            )
            .unwrap();
        registry.freeze();

        let neo_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let fab_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut host = DualLoaderHost::new(registry);
        host.mount(Box::new(stub_bus(Loader::NeoForge, 0, &neo_invocations, |_| {
            panic!("idle bus must never be posted")
        })));
        host.mount(Box::new(stub_bus(Loader::Fabric, 0, &fab_invocations, |_| {
            panic!("idle bus must never be posted")
        })));
        assert_eq!(host.total_callbacks(), 0);
        let baseline = jni_dispatch_count();

        for event in [
            DualLoaderEvent::BlockBreak {
                dim: 0,
                pos: (3601, 92, -3601),
                state: 1,
                player_eid: 7,
                exp_to_drop: 0,
            },
            DualLoaderEvent::UseBlock {
                dim: 1,
                pos: (3601, 92, -3601),
                state: 1,
                player_eid: 7,
            },
            DualLoaderEvent::ServerTick { tick: 42 },
        ] {
            assert_eq!(host.dispatch(&event).unwrap(), DualLoaderCommit::default());
        }
        // Counter-proven idle: no host post and no Java dispatch ever ran.
        assert_eq!(neo_invocations.get(), 0);
        assert_eq!(fab_invocations.get(), 0);
        assert_eq!(jni_dispatch_count() - baseline, 0);

        // Fail-closed dimension validation still runs on the idle path.
        assert!(host
            .dispatch(&DualLoaderEvent::BlockBreak {
                dim: 3,
                pos: (0, 64, 0),
                state: 1,
                player_eid: 7,
                exp_to_drop: 0,
            })
            .unwrap_err()
            .contains("invalid dual-loader dimension slot 3"));
        assert_eq!(neo_invocations.get(), 0);
        assert_eq!(fab_invocations.get(), 0);
        assert_eq!(jni_dispatch_count() - baseline, 0);

        // With a live bus mounted, the same event must reach exactly that
        // host — the census flag routes the call, never the fast path.
        let neo_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let fab_invocations = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut host = DualLoaderHost::new(DualLoaderRegistry::new());
        host.mount(Box::new(stub_bus(Loader::NeoForge, 1, &neo_invocations, |_| {
            Ok(S1EventOutcome {
                canceled: false,
                break_exp: None,
                chat_message: None,
                mutations: Vec::new(),
            })
        })));
        host.mount(Box::new(stub_bus(Loader::Fabric, 0, &fab_invocations, |_| {
            panic!("empty bus must be skipped")
        })));
        assert_eq!(host.total_callbacks(), 1);
        let commit = host
            .dispatch(&DualLoaderEvent::ServerTick { tick: 7 })
            .unwrap();
        assert_eq!(commit, DualLoaderCommit::default());
        assert_eq!(neo_invocations.get(), 1);
        assert_eq!(fab_invocations.get(), 0);
    }
}

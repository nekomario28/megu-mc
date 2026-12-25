// SPDX-License-Identifier: LGPL-3.0-or-later

/// Ticks a column may stay owed inside a player's negotiated window before the
/// sender calls it stalled. Vanilla reaches `FULL` and streams a tracked chunk
/// within a tick or two, so a second of no progress is already worth escalating.
const CHUNK_STALL_TICKS: u64 = 20;

/// Stalled columns the sender forces an inline build for in one pass. The
/// delivery pool is the normal path; a handful keeps a view-16 window draining
/// without parking the connection thread on a long build chain.
const CHUNK_STALL_FORCED_PER_PASS: usize = 4;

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
    static MARKS: OnceLock<Mutex<HashMap<(i32, i32, i32), ChunkStallMark>>> = OnceLock::new();
    MARKS.get_or_init(Mutex::default)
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
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &c in unresolved {
        marks.entry((eid, c.0, c.1)).or_insert(ChunkStallMark {
            since: tick,
            reported: false,
        });
    }
}


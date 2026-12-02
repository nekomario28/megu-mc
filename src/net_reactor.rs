//! Thread-free ingress and a bounded, reused worker pool for the game listener.
//!
//! Why this exists: `main` used to `thread::spawn` one OS thread per accepted
//! socket and refuse past 64 live handler threads, so connection capacity *was*
//! thread count. A peer that connected and then stayed quiet — a slowloris, a
//! bare TCP probe, a status client that opens and never writes — held one of
//! those 64 slots for the whole login timeout, and a few dozen of them locked
//! real players out long before any OS thread limit was reached.
//!
//! The listener is one readiness loop now:
//!
//! - **Ingress is thread-free.** `serve` accepts without blocking, keeps each
//!   new socket in a `poll(2)` set (`#[cfg(unix)]`; a peeking tick loop where
//!   `poll(2)` does not exist) until its first bytes arrive or its handshake
//!   deadline passes, and drops it *there* — never on a worker. Capacity is
//!   `MEGU_MAX_CONNECTIONS` (256, clamped `1..=4096`), not the OS thread count.
//! - **Gates answer before a worker exists.** The total cap and the caller's
//!   per-IP admission both run at accept time, so one address cannot fill the
//!   capacity with pre-handshake sockets and a refusal costs no thread at all.
//! - **Service is a fixed, reused pool.** Only a socket the reactor has seen
//!   carry data reaches the `MEGU_NET_WORKERS` workers
//!   (`clamp(available_parallelism, 4, 32)`), each running the caller's
//!   blocking `handle(TcpStream)` under `catch_unwind`. A Protocol 767 session
//!   is blocking by construction — login, configuration and play all read on
//!   the session thread — so a *live* session holds one worker for its lifetime.
//!   What the reactor removes is the thread-per-*socket* coupling that let idle
//!   peers starve live ones; `MEGU_NET_WORKERS` is therefore the knob for
//!   simultaneously *served* sessions.
//! - **Every reservation is RAII.** `Lease` releases the admitted slot and the
//!   caller's peer guard on every exit path, including a panicking handler, and
//!   a connection never causes a thread to be created.
//! - **Shutdown drains.** `serve` checks the shared shutdown flag on every
//!   tick, stops accepting, closes the queue and releases the pre-handshake
//!   sockets; workers exit once the queue is empty.
//!
//! The module knows nothing about the protocol: it owns sockets, deadlines and
//! threads, and calls the injected `handle`. That is also what makes it
//! testable over loopback with a stub handler.
//!
//! | env | default | meaning |
//! |---|---|---|
//! | `MEGU_MAX_CONNECTIONS` | 256 | admitted connections (pre-handshake, queued and live), `1..=4096` |
//! | `MEGU_NET_WORKERS` | `clamp(available_parallelism, 4, 32)` | worker threads, and so simultaneously served sessions |
//! | `MEGU_NET_HANDSHAKE_TIMEOUT_SECS` | the login timeout | wall-clock budget before a silent socket is evicted |
//! | `MEGU_NET_DISPATCH_TIMEOUT_SECS` | the handshake timeout | longest a ready socket may wait for a free worker |

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Admitted connections (pre-handshake, queued and live) when the operator
/// says nothing. 256 replaces the old 64 threaded slots with room for bursts.
const DEFAULT_MAX_CONNECTIONS: usize = 256;
/// Absolute ceiling for `MEGU_MAX_CONNECTIONS`; past this one reactor wakeup
/// would have to poll more descriptors than a listener can usefully hold.
const MAX_CONNECTIONS_CEILING: usize = 4096;
/// Worker threads are only useful while they fit in the host's cores; the
/// lower bound keeps a small host able to serve a status ping and a player at
/// the same time.
const MIN_WORKERS: usize = 4;
const MAX_WORKERS: usize = 32;
/// The reactor's longest sleep. It bounds shutdown latency and the eviction
/// resolution of the handshake deadlines.
const POLL_TICK: Duration = Duration::from_millis(100);
/// The portable fallback cannot be told about readiness, so it probes on a
/// short tick instead.
#[cfg(not(unix))]
const FALLBACK_TICK: Duration = Duration::from_millis(20);

// --------------------------------------------------------------------- config

/// Resolved listener policy, once per process.
#[derive(Debug, Clone)]
pub struct Config {
    /// Connections admitted at once, across every state.
    pub max_connections: usize,
    /// Worker threads, and so simultaneously served sessions.
    pub workers: usize,
    /// Budget before a socket that has sent nothing is evicted.
    pub handshake_timeout: Duration,
    /// Longest a ready socket may wait for a free worker.
    pub dispatch_timeout: Duration,
    /// Longest reactor sleep, i.e. the shutdown latency bound.
    pub poll_tick: Duration,
}

impl Config {
    /// Read the knobs from the environment. `login_timeout` is the session's
    /// own handshake budget (`MEGU_LOGIN_TIMEOUT_SECS`); the ingress deadline
    /// defaults to it so a socket is never evicted before `handle` would have
    /// given up on it, and never later either.
    pub fn from_env(login_timeout: Duration) -> Self {
        let max_connections = resolve_usize(
            env_value("MEGU_MAX_CONNECTIONS").as_deref(),
            DEFAULT_MAX_CONNECTIONS,
            1,
            MAX_CONNECTIONS_CEILING,
        );
        let workers = resolve_usize(
            env_value("MEGU_NET_WORKERS").as_deref(),
            default_workers(),
            1,
            max_connections,
        );
        let handshake_timeout = resolve_timeout(
            env_value("MEGU_NET_HANDSHAKE_TIMEOUT_SECS").as_deref(),
            login_timeout,
        );
        let dispatch_timeout = resolve_timeout(
            env_value("MEGU_NET_DISPATCH_TIMEOUT_SECS").as_deref(),
            handshake_timeout,
        );
        Config {
            max_connections,
            workers,
            handshake_timeout,
            dispatch_timeout,
            poll_tick: POLL_TICK,
        }
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Parse-and-clamp one count. A malformed value keeps the default instead of
/// aborting boot: an operator typo must not decide whether the server listens.
fn resolve_usize(raw: Option<&str>, default: usize, low: usize, high: usize) -> usize {
    let high = high.max(low);
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map_or(default.clamp(low, high), |value| value.clamp(low, high))
}

fn resolve_timeout(raw: Option<&str>, default: Duration) -> Duration {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map_or(default, Duration::from_secs)
}

fn default_workers() -> usize {
    thread::available_parallelism()
        .map_or(MIN_WORKERS, |cores| cores.get())
        .clamp(MIN_WORKERS, MAX_WORKERS)
}

// ---------------------------------------------------------------------- stats

/// Live counters for one reactor. They exist for the operator's shutdown line
/// and for the tests that pin the pool's shape; nothing in the accept path
/// depends on them.
#[derive(Debug, Default)]
pub struct Stats {
    admitted: AtomicUsize,
    pending: AtomicUsize,
    active: AtomicUsize,
    peak_active: AtomicUsize,
    served: AtomicUsize,
    workers: AtomicUsize,
    spawned_workers: AtomicUsize,
    expired: AtomicUsize,
    panicked: AtomicUsize,
}

impl Stats {
    /// Connections holding an admitted slot right now.
    pub fn admitted(&self) -> usize {
        self.admitted.load(Ordering::SeqCst)
    }
    /// Sockets waiting in the reactor for their first bytes.
    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::SeqCst)
    }
    /// Handlers running right now.
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
    /// Highest number of handlers that ever ran at once: this is the proof a
    /// connection never gets a thread of its own.
    pub fn peak_active(&self) -> usize {
        self.peak_active.load(Ordering::SeqCst)
    }
    /// Connections whose handler returned or unwound.
    pub fn served(&self) -> usize {
        self.served.load(Ordering::SeqCst)
    }
    /// Worker threads alive right now.
    pub fn live_workers(&self) -> usize {
        self.workers.load(Ordering::SeqCst)
    }
    /// Worker threads ever created.
    pub fn spawned_workers(&self) -> usize {
        self.spawned_workers.load(Ordering::SeqCst)
    }
    /// Sockets evicted for sending nothing before the handshake deadline.
    pub fn expired(&self) -> usize {
        self.expired.load(Ordering::SeqCst)
    }
    /// Handlers that panicked and were isolated.
    pub fn panicked(&self) -> usize {
        self.panicked.load(Ordering::SeqCst)
    }

    fn summary_line(&self) -> String {
        let admitted = self.admitted();
        let pending = self.pending();
        let active = self.active();
        let peak_active = self.peak_active();
        let served = self.served();
        let workers = self.live_workers();
        let spawned = self.spawned_workers();
        let expired = self.expired();
        let panicked = self.panicked();
        format!(
            "admitted={admitted} pending={pending} active={active} peak_active={peak_active} \
             served={served} workers={workers}/{spawned} expired={expired} panicked={panicked}"
        )
    }
}

// ------------------------------------------------------------------ injection

/// The caller's admission policy for one peer address, evaluated before the
/// socket is tracked at all. `Some(guard)` admits it and the guard's `Drop`
/// releases whatever the policy reserved; `None` refuses the peer. The listener
/// side of the old `main` accept loop is exactly this shape: a per-IP slot.
pub trait PeerAdmission: Send + Sync {
    fn admit(&self, ip: IpAddr) -> Option<Box<dyn Send>>;
}

/// Any closure of that shape is a policy, so the caller does not need a type.
impl<F> PeerAdmission for F
where
    F: Fn(IpAddr) -> Option<Box<dyn Send>> + Send + Sync,
{
    fn admit(&self, ip: IpAddr) -> Option<Box<dyn Send>> {
        self(ip)
    }
}

/// One blocking session handler: the caller's `handle(TcpStream)`.
pub type Handler = Arc<dyn Fn(TcpStream) + Send + Sync>;
/// Called once per admitted connection, before it can reach a worker.
pub type AcceptHook = Arc<dyn Fn() + Send + Sync>;
/// `(peer, why)` for every refused or evicted connection and every handler that
/// escaped its own isolation. Rate limiting belongs to the caller.
pub type RefusalHook = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Everything the reactor calls back into, plus the counters the caller may
/// read while it runs.
pub struct Runtime {
    pub handler: Handler,
    pub gate: Arc<dyn PeerAdmission>,
    pub on_accept: AcceptHook,
    pub on_refusal: RefusalHook,
    pub stats: Arc<Stats>,
}

impl Runtime {
    pub fn new(
        handler: Handler,
        gate: Arc<dyn PeerAdmission>,
        on_accept: AcceptHook,
        on_refusal: RefusalHook,
    ) -> Self {
        Runtime {
            handler,
            gate,
            on_accept,
            on_refusal,
            stats: Arc::new(Stats::default()),
        }
    }
}

// ---------------------------------------------------------------- reservations

/// One admitted connection's reservation: the total-cap slot and the caller's
/// peer guard. Dropped exactly once, on every path — served, refused, evicted,
/// panicked or shutdown — so neither a counter nor a per-IP slot can leak.
struct Lease {
    stats: Arc<Stats>,
    /// The caller's peer reservation. Held for the connection's whole life and
    /// released by this struct's `Drop`, never read: the guard exists for its
    /// side effect.
    _peer_guard: Option<Box<dyn Send>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.stats.admitted.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A socket waiting in the reactor for its first bytes.
struct Pending {
    stream: TcpStream,
    lease: Lease,
    peer: String,
    deadline: Instant,
}

/// A ready socket handed to the pool.
struct Job {
    stream: TcpStream,
    lease: Lease,
    peer: String,
    queued_at: Instant,
}

// --------------------------------------------------------------------- the pool

/// The shared bounded queue plus everything a worker needs.
struct Pool {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
    closed: AtomicBool,
    handler: Handler,
    refusal: RefusalHook,
    stats: Arc<Stats>,
    dispatch_timeout: Duration,
}

impl Pool {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        // Taking the lock serialises with a worker between its empty check and
        // its wait, so no worker can miss the wakeup and sleep forever.
        drop(self.jobs.lock().unwrap_or_else(|e| e.into_inner()));
        self.ready.notify_all();
    }
}

/// Start one worker and report whether the OS gave it a thread.
fn spawn_worker(pool: &Arc<Pool>) -> bool {
    let worker = Arc::clone(pool);
    match thread::Builder::new()
        .name("megu-net".to_string())
        .spawn(move || worker_loop(worker))
    {
        Ok(_) => true,
        Err(error) => {
            eprintln!("[net] could not start a connection worker: {error}");
            false
        }
    }
}

/// One worker: take the next ready connection, run the caller's handler to
/// completion under isolation, release its reservation, repeat.
fn worker_loop(pool: Arc<Pool>) {
    pool.stats.spawned_workers.fetch_add(1, Ordering::SeqCst);
    pool.stats.workers.fetch_add(1, Ordering::SeqCst);
    loop {
        let job = {
            let mut jobs = pool.jobs.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = jobs.pop_front() {
                    break Some(job);
                }
                if pool.closed.load(Ordering::Acquire) {
                    break None;
                }
                jobs = pool.ready.wait(jobs).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(Job {
            stream,
            lease,
            peer,
            queued_at,
        }) = job
        else {
            break;
        };
        // A saturated pool must not hold a ready socket forever: past the
        // dispatch budget the peer is refused and the slot goes back.
        if Instant::now().saturating_duration_since(queued_at) > pool.dispatch_timeout {
            (pool.refusal)(&peer, "connection backlog: every connection worker is busy");
            drop(lease);
            continue;
        }
        let active = pool.stats.active.fetch_add(1, Ordering::SeqCst) + 1;
        pool.stats.peak_active.fetch_max(active, Ordering::SeqCst);
        // `handle` isolates its own panics; this belt catches anything that
        // escaped before that wrapper armed, so one connection can never take
        // down the pool or leak its reservation.
        let handler = Arc::clone(&pool.handler);
        if catch_unwind(AssertUnwindSafe(move || handler(stream))).is_err() {
            pool.stats.panicked.fetch_add(1, Ordering::SeqCst);
            eprintln!("[spine] connection '{peer}' escaped its isolation: handler panicked");
        }
        pool.stats.active.fetch_sub(1, Ordering::SeqCst);
        pool.stats.served.fetch_add(1, Ordering::SeqCst);
        drop(lease);
    }
    pool.stats.workers.fetch_sub(1, Ordering::SeqCst);
}

// ------------------------------------------------------------------ readiness

/// `poll(2)`, unmodified: the one syscall this module needs to wait on a
/// listener and a growing socket set at the same time.
#[cfg(unix)]
const POLLIN: std::os::raw::c_short = 0x001;
#[cfg(unix)]
const POLLERR: std::os::raw::c_short = 0x008;
#[cfg(unix)]
const POLLHUP: std::os::raw::c_short = 0x010;
#[cfg(unix)]
const POLLNVAL: std::os::raw::c_short = 0x020;
/// Longest single wait, so shutdown and deadlines are re-checked often.
#[cfg(unix)]
const MAX_WAIT_MS: u128 = 60_000;

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: std::os::raw::c_int,
    events: std::os::raw::c_short,
    revents: std::os::raw::c_short,
}

#[cfg(all(unix, target_os = "macos"))]
type PollNfds = u32;
#[cfg(all(unix, not(target_os = "macos")))]
type PollNfds = std::os::raw::c_ulong;

#[cfg(unix)]
extern "C" {
    fn poll(fds: *mut PollFd, nfds: PollNfds, timeout: std::os::raw::c_int) -> std::os::raw::c_int;
}

/// A descriptor reports ready on data, an error, a hangup or an invalid fd.
/// Handing the socket on in every case keeps the decision in one place: the
/// handler reads, sees the EOF and closes, exactly as it did on its own thread.
#[cfg(unix)]
fn signalled(revents: std::os::raw::c_short) -> bool {
    revents & (POLLIN | POLLERR | POLLHUP | POLLNVAL) != 0
}

/// Fill `flags` with one entry per pending socket (index-aligned) and return
/// whether the listener has an accept waiting.
#[cfg(unix)]
fn wait_ready(
    listener: &TcpListener,
    pending: &[Pending],
    timeout: Duration,
    flags: &mut Vec<bool>,
) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    use std::os::raw::c_int;

    let mut fds: Vec<PollFd> = Vec::with_capacity(pending.len() + 1);
    fds.push(PollFd {
        fd: listener.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    });
    for entry in pending {
        fds.push(PollFd {
            fd: entry.stream.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        });
    }
    let millis = timeout.as_millis().clamp(1, MAX_WAIT_MS) as c_int;
    // SAFETY: `fds` is a valid contiguous buffer of `fds.len()` initialized
    // `PollFd` entries owned by this stack frame for the duration of the
    // `poll(2)` syscall, and every raw fd comes from a live `TcpListener` or
    // `TcpStream` borrowed for the entire call.
    let ready = unsafe { poll(fds.as_mut_ptr(), fds.len() as PollNfds, millis) };
    flags.clear();
    flags.resize(pending.len(), false);
    if ready < 0 {
        // EINTR (a signal) or a transient invalid set. Yielding once keeps a
        // pathological error from turning into a busy spin.
        thread::sleep(timeout.min(Duration::from_millis(1)));
        return Ok(false);
    }
    if ready == 0 {
        return Ok(false);
    }
    for (flag, fd) in flags.iter_mut().zip(fds.iter().skip(1)) {
        *flag = signalled(fd.revents);
    }
    Ok(signalled(fds[0].revents))
}

/// No `poll(2)`: sleep a short tick and probe every nonblocking socket with a
/// one-byte peek (`Ok(0)` is a closed peer, which counts as ready so the handler
/// observes the EOF). A listener cannot be peeked, so `true` is returned and
/// the accept path above runs every tick, stopping at `WouldBlock`.
#[cfg(not(unix))]
fn wait_ready(
    _listener: &TcpListener,
    pending: &[Pending],
    timeout: Duration,
    flags: &mut Vec<bool>,
) -> io::Result<bool> {
    use std::io::Read;

    thread::sleep(timeout.min(FALLBACK_TICK));
    flags.clear();
    for entry in pending {
        let mut probe = [0u8; 1];
        let ready = match entry.stream.peek(&mut probe) {
            Ok(_) => true,
            Err(error) => error.kind() != io::ErrorKind::WouldBlock,
        };
        flags.push(ready);
    }
    Ok(true)
}

// -------------------------------------------------------------------- reactor

/// The ingress half: pending sockets, their deadlines and the gates.
struct Reactor {
    config: Config,
    gate: Arc<dyn PeerAdmission>,
    on_accept: AcceptHook,
    on_refusal: RefusalHook,
    stats: Arc<Stats>,
    pool: Arc<Pool>,
    pending: Vec<Pending>,
    flags: Vec<bool>,
}

impl Reactor {
    /// Evict every socket that has not sent its handshake in time. This is the
    /// slowloris defence: the eviction happens in the reactor, so it costs no
    /// worker and no thread.
    fn expire(&mut self, now: Instant) {
        let stats = Arc::clone(&self.stats);
        let refusal = Arc::clone(&self.on_refusal);
        self.pending.retain_mut(|entry| {
            if now < entry.deadline {
                return true;
            }
            refusal(
                &entry.peer,
                "handshake timeout: no complete handshake arrived",
            );
            stats.expired.fetch_add(1, Ordering::SeqCst);
            false
        });
    }

    /// Longest wait that still honours the earliest deadline.
    fn next_timeout(&self, now: Instant) -> Duration {
        self.pending
            .iter()
            .map(|entry| entry.deadline)
            .min()
            .map_or(self.config.poll_tick, |deadline| {
                self.config
                    .poll_tick
                    .min(deadline.saturating_duration_since(now))
            })
    }

    /// Move every socket the readiness set flagged onto the pool. Runs before
    /// the accept step so `flags` stays index-aligned with `pending`.
    fn dispatch_ready(&mut self) {
        if self.pending.is_empty() {
            self.flags.clear();
            return;
        }
        let waiting = std::mem::take(&mut self.pending);
        let mut keep: Vec<Pending> = Vec::with_capacity(waiting.len());
        for (index, entry) in waiting.into_iter().enumerate() {
            if self.flags.get(index).copied().unwrap_or(false) {
                self.dispatch(entry);
            } else {
                keep.push(entry);
            }
        }
        self.pending = keep;
        self.flags.clear();
    }

    /// Hand one ready socket to the pool. The session handler is blocking, so
    /// the socket leaves non-blocking mode here.
    fn dispatch(&mut self, entry: Pending) {
        let Pending {
            stream,
            lease,
            peer,
            deadline: _,
        } = entry;
        if let Err(error) = stream.set_nonblocking(false) {
            (self.on_refusal)(&peer, &format!("could not restore blocking reads: {error}"));
            return;
        }
        let job = Job {
            stream,
            lease,
            peer,
            queued_at: Instant::now(),
        };
        self.pool
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(job);
        self.pool.ready.notify_one();
    }

    /// Drain the accept backlog. Every socket answers both gates before it is
    /// tracked, so a refusal never allocates a thread or a worker.
    fn accept_ready(&mut self, listener: &TcpListener) {
        loop {
            match listener.accept() {
                Ok((stream, addr)) => self.admit(stream, addr, Instant::now()),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                // A signal interrupted the call: try the next socket.
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    // A refused accept (EMFILE/ENFILE) leaves the listener
                    // readable, so returning straight to `poll` would spin:
                    // back off one tick and let the operator read the reason.
                    (self.on_refusal)("listener", &format!("accept failed: {error}"));
                    thread::sleep(self.config.poll_tick);
                    return;
                }
            }
        }
    }

    fn admit(&mut self, stream: TcpStream, addr: SocketAddr, now: Instant) {
        let peer = addr.ip().to_string();
        let admitted = self.stats.admitted.fetch_add(1, Ordering::SeqCst);
        let cap = self.config.max_connections;
        if admitted >= cap {
            self.stats.admitted.fetch_sub(1, Ordering::SeqCst);
            (self.on_refusal)(&peer, &format!("server connection cap ({cap}) reached"));
            return;
        }
        let Some(peer_guard) = self.gate.admit(addr.ip()) else {
            self.stats.admitted.fetch_sub(1, Ordering::SeqCst);
            (self.on_refusal)(&peer, "per-IP connection limit reached");
            return;
        };
        if let Err(error) = stream.set_nonblocking(true) {
            self.stats.admitted.fetch_sub(1, Ordering::SeqCst);
            (self.on_refusal)(
                &peer,
                &format!("could not set the socket non-blocking: {error}"),
            );
            return;
        }
        (self.on_accept)();
        self.pending.push(Pending {
            stream,
            lease: Lease {
                stats: Arc::clone(&self.stats),
                _peer_guard: Some(peer_guard),
            },
            peer,
            deadline: now + self.config.handshake_timeout,
        });
    }
}

/// Serve the game listener until `shutdown` is set. Runs the readiness loop on
/// the calling thread; every accepted connection is handled by the pool.
pub fn serve(
    listener: TcpListener,
    config: Config,
    runtime: Runtime,
    shutdown: &AtomicBool,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let Runtime {
        handler,
        gate,
        on_accept,
        on_refusal,
        stats,
    } = runtime;
    let pool = Arc::new(Pool {
        jobs: Mutex::new(VecDeque::new()),
        ready: Condvar::new(),
        closed: AtomicBool::new(false),
        handler,
        refusal: Arc::clone(&on_refusal),
        stats: Arc::clone(&stats),
        dispatch_timeout: config.dispatch_timeout,
    });
    let mut started = 0;
    while started < config.workers && spawn_worker(&pool) {
        started += 1;
    }
    if started == 0 {
        return Err(io::Error::other(
            "no connection worker could be started; refusing to hold sockets without service",
        ));
    }
    let workers = config.workers;
    if started < workers {
        eprintln!("[net] only {started}/{workers} connection workers started");
    }
    let mut reactor = Reactor {
        config,
        gate,
        on_accept,
        on_refusal,
        stats: Arc::clone(&stats),
        pool: Arc::clone(&pool),
        pending: Vec::new(),
        flags: Vec::new(),
    };
    while !shutdown.load(Ordering::Acquire) {
        let now = Instant::now();
        reactor.expire(now);
        stats
            .pending
            .store(reactor.pending.len(), Ordering::Relaxed);
        let timeout = reactor.next_timeout(now);
        let listener_ready = wait_ready(&listener, &reactor.pending, timeout, &mut reactor.flags)?;
        reactor.dispatch_ready();
        if listener_ready {
            reactor.accept_ready(&listener);
        }
    }
    pool.close();
    // Dropping the pending sockets releases their leases, their per-IP slots
    // and their descriptors.
    reactor.pending.clear();
    reactor.flags.clear();
    stats.pending.store(0, Ordering::Relaxed);
    let summary = stats.summary_line();
    eprintln!("[net] game listener stopped ({summary})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::sync::mpsc;

    /// Generous: every wait below is an eventual condition, never a sleep, so a
    /// loaded host slows the loop down instead of failing the assertion.
    const WAIT: Duration = Duration::from_secs(20);

    fn config_for(workers: usize, max_connections: usize) -> Config {
        Config {
            max_connections,
            workers,
            handshake_timeout: Duration::from_secs(5),
            dispatch_timeout: Duration::from_secs(5),
            poll_tick: Duration::from_millis(10),
        }
    }

    fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if condition() {
                return true;
            }
            assert!(
                Instant::now() < deadline,
                "condition never held within {limit:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn echo_handler() -> Handler {
        Arc::new(|mut stream: TcpStream| {
            let mut probe = [0u8; 1];
            if stream.read_exact(&mut probe).is_err() {
                return;
            }
            let _ = stream.write_all(&probe);
        })
    }

    /// Admits every peer, so a test can isolate one gate at a time.
    fn always_admit() -> Arc<dyn PeerAdmission> {
        Arc::new(|_ip: IpAddr| -> Option<Box<dyn Send>> { Some(Box::new(())) })
    }

    /// Per-IP cap that keeps its held slots observable, the way the real
    /// `IpConnections` table does.
    fn capped_admit(
        limit: usize,
        held: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ) -> Arc<dyn PeerAdmission> {
        Arc::new(move |ip: IpAddr| -> Option<Box<dyn Send>> {
            {
                let mut counts = held.lock().unwrap_or_else(|e| e.into_inner());
                let count = counts.entry(ip).or_insert(0);
                if *count >= limit {
                    return None;
                }
                *count += 1;
            }
            Some(Box::new(HeldSlot {
                held: Arc::clone(&held),
                ip,
            }))
        })
    }

    struct HeldSlot {
        held: Arc<Mutex<HashMap<IpAddr, usize>>>,
        ip: IpAddr,
    }

    impl Drop for HeldSlot {
        fn drop(&mut self) {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(count) = held.get_mut(&self.ip) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    held.remove(&self.ip);
                }
            }
        }
    }

    /// One reactor on its own thread and port, shut down on drop so a failing
    /// assertion cannot leave a listening socket behind.
    struct Harness {
        addr: SocketAddr,
        shutdown: Arc<AtomicBool>,
        stats: Arc<Stats>,
        refusals: Arc<Mutex<Vec<String>>>,
        exited: mpsc::Receiver<()>,
        join: Option<thread::JoinHandle<io::Result<()>>>,
    }

    impl Harness {
        fn start(config: Config, gate: Arc<dyn PeerAdmission>, handler: Handler) -> Harness {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the test listener");
            let addr = listener.local_addr().expect("test listener address");
            let refusals: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let on_refusal: RefusalHook = {
                let refusals = Arc::clone(&refusals);
                Arc::new(move |peer: &str, why: &str| {
                    refusals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(format!("{peer}: {why}"));
                })
            };
            let runtime = Runtime::new(handler, gate, Arc::new(|| {}), on_refusal);
            let stats = Arc::clone(&runtime.stats);
            let shutdown = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&shutdown);
            let (done, exited) = mpsc::channel();
            let join = thread::spawn(move || {
                let outcome = serve(listener, config, runtime, &flag);
                let _ = done.send(());
                outcome
            });
            Harness {
                addr,
                shutdown,
                stats,
                refusals,
                exited,
                join: Some(join),
            }
        }

        fn connect(&self) -> TcpStream {
            let stream = TcpStream::connect(self.addr).expect("connect to the test reactor");
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(WAIT));
            let _ = stream.set_write_timeout(Some(WAIT));
            stream
        }

        fn refusal_log(&self) -> Vec<String> {
            self.refusals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        /// Request shutdown and prove the reactor left its loop in time.
        fn stop(&mut self) -> Vec<String> {
            self.shutdown.store(true, Ordering::SeqCst);
            let exited = self.exited.recv_timeout(WAIT).is_ok();
            assert!(exited, "the reactor must exit once shutdown is requested");
            if let Some(join) = self.join.take() {
                match join.join() {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => panic!("the reactor failed: {error}"),
                    Err(_) => panic!("the reactor thread panicked"),
                }
            }
            self.refusal_log()
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    #[test]
    fn connection_and_worker_knobs_clamp_to_safe_ranges() {
        let ceiling = MAX_CONNECTIONS_CEILING;
        assert_eq!(
            resolve_usize(None, DEFAULT_MAX_CONNECTIONS, 1, ceiling),
            256
        );
        assert_eq!(
            resolve_usize(Some("0"), DEFAULT_MAX_CONNECTIONS, 1, ceiling),
            1,
            "zero cannot disable the listener"
        );
        assert_eq!(resolve_usize(Some("999999"), 256, 1, ceiling), 4096);
        assert_eq!(resolve_usize(Some(" 64 "), 256, 1, ceiling), 64);
        assert_eq!(
            resolve_usize(Some("nonsense"), 256, 1, ceiling),
            256,
            "a typo keeps the default"
        );
        assert_eq!(
            resolve_usize(Some("0"), 4, 8, 4),
            8,
            "an inverted range clamps instead of panicking"
        );

        assert_eq!(
            resolve_timeout(None, Duration::from_secs(15)),
            Duration::from_secs(15)
        );
        assert_eq!(
            resolve_timeout(Some("0"), Duration::from_secs(15)),
            Duration::from_secs(15),
            "zero seconds would evict every handshake"
        );
        assert_eq!(
            resolve_timeout(Some("2"), Duration::from_secs(15)),
            Duration::from_secs(2)
        );

        let config = Config::from_env(Duration::from_secs(15));
        assert!((1..=ceiling).contains(&config.max_connections));
        assert!((1..=config.max_connections).contains(&config.workers));
        assert!(config.handshake_timeout >= Duration::from_secs(1));
        assert!(config.dispatch_timeout >= Duration::from_secs(1));
        assert!(config.poll_tick > Duration::ZERO);
    }

    #[test]
    fn bounded_worker_pool_serves_more_connections_than_workers() {
        let mut harness = Harness::start(config_for(4, 128), always_admit(), echo_handler());
        assert!(wait_until(WAIT, || harness.stats.live_workers() == 4));

        // 80 sockets are open at once — well past the old 64-connection ceiling
        // and 20x the worker count.
        let mut clients: Vec<TcpStream> = (0..80).map(|_| harness.connect()).collect();
        for client in clients.iter_mut() {
            client.write_all(b"x").expect("send the probe byte");
        }
        for client in clients.iter_mut() {
            let mut echo = [0u8; 1];
            client
                .read_exact(&mut echo)
                .expect("the pool must serve every connection");
            assert_eq!(echo[0], b'x');
        }

        assert!(wait_until(WAIT, || harness.stats.served() == 80));
        assert!(
            harness.stats.peak_active() <= 4,
            "the pool never ran more handlers than workers: {}",
            harness.stats.peak_active()
        );
        assert_eq!(
            harness.stats.spawned_workers(),
            4,
            "80 connections must not buy 80 threads"
        );
        assert!(wait_until(WAIT, || harness.stats.admitted() == 0));
        let refusals = harness.stop();
        assert!(
            refusals.is_empty(),
            "nothing should be refused: {refusals:?}"
        );
    }

    #[test]
    fn silent_sockets_are_evicted_without_taking_a_worker() {
        let mut config = config_for(2, 16);
        config.handshake_timeout = Duration::from_secs(1);
        config.poll_tick = Duration::from_millis(10);
        let mut harness = Harness::start(config, always_admit(), echo_handler());
        assert!(wait_until(WAIT, || harness.stats.live_workers() == 2));

        // Six peers that never speak: the shape of a slowloris or a bare probe.
        let silent: Vec<TcpStream> = (0..6).map(|_| harness.connect()).collect();
        assert!(
            wait_until(WAIT, || harness.stats.pending() == 6),
            "all six silent sockets are tracked"
        );
        assert_eq!(
            harness.stats.served(),
            0,
            "a socket that sent nothing never reaches a worker"
        );
        assert_eq!(harness.stats.active(), 0);

        // A peer that talks is served while the silent ones are still hanging.
        let mut talker = harness.connect();
        talker.write_all(b"a").expect("send the probe byte");
        let mut echo = [0u8; 1];
        talker
            .read_exact(&mut echo)
            .expect("a talking peer is served");
        assert_eq!(echo[0], b'a');
        assert!(wait_until(WAIT, || harness.stats.served() == 1));

        // ...and the silent ones are evicted by the reactor's deadline.
        assert!(
            wait_until(WAIT, || harness.stats.expired() >= 6),
            "the handshake deadline evicts them"
        );
        assert!(wait_until(WAIT, || harness.stats.pending() == 0));
        assert_eq!(harness.stats.served(), 1, "eviction costs no handler");
        assert_eq!(harness.stats.spawned_workers(), 2);
        drop(silent);
        let refusals = harness.stop();
        assert!(
            refusals
                .iter()
                .all(|line| line.contains("handshake timeout")),
            "evictions are reported as timeouts: {refusals:?}"
        );
    }

    #[test]
    fn per_ip_gate_refuses_excess_peers_and_releases_slots() {
        // Hold both admitted slots open so the cap is observable, then release
        // them to prove the gate forgets the peers.
        let release = Arc::new(AtomicBool::new(false));
        let handler: Handler = {
            let release = Arc::clone(&release);
            Arc::new(move |mut stream: TcpStream| {
                let mut probe = [0u8; 1];
                if stream.read_exact(&mut probe).is_err() {
                    return;
                }
                while !release.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(1));
                }
                let _ = stream.write_all(&probe);
            })
        };
        let held: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let gate = capped_admit(2, Arc::clone(&held));
        let mut harness = Harness::start(config_for(4, 16), gate, handler);
        assert!(wait_until(WAIT, || harness.stats.live_workers() == 4));

        let mut first = harness.connect();
        first.write_all(b"1").expect("send the probe byte");
        assert!(wait_until(WAIT, || harness.stats.active() == 1));
        let mut second = harness.connect();
        second.write_all(b"2").expect("send the probe byte");
        assert!(wait_until(WAIT, || harness.stats.active() == 2));

        // Both slots are held: the next peers are refused before any worker.
        let mut third = harness.connect();
        let _ = third.write_all(b"3");
        let mut fourth = harness.connect();
        let _ = fourth.write_all(b"4");
        let mut echo = [0u8; 1];
        assert!(
            third.read_exact(&mut echo).is_err(),
            "the third peer is refused"
        );
        assert!(
            fourth.read_exact(&mut echo).is_err(),
            "the fourth peer is refused"
        );
        assert!(
            wait_until(WAIT, || harness.refusal_log().len() >= 2),
            "both refusals are reported"
        );
        assert!(
            harness
                .refusal_log()
                .iter()
                .all(|line| line.contains("per-IP connection limit reached")),
            "the refusals name the per-IP gate: {:?}",
            harness.refusal_log()
        );

        // Releasing the handlers releases the slots and admits new peers.
        release.store(true, Ordering::SeqCst);
        first
            .read_exact(&mut echo)
            .expect("the first peer is served");
        second
            .read_exact(&mut echo)
            .expect("the second peer is served");
        assert!(wait_until(WAIT, || harness.stats.active() == 0));
        assert!(
            wait_until(WAIT, || held
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()),
            "the gate slots are released when the connection ends"
        );
        let mut fifth = harness.connect();
        fifth.write_all(b"5").expect("send the probe byte");
        fifth
            .read_exact(&mut echo)
            .expect("a released slot admits a new peer");
        assert_eq!(echo[0], b'5');
        harness.stop();
    }

    #[test]
    fn panicking_handler_is_isolated_and_releases_its_slot() {
        let handler: Handler = Arc::new(|mut stream: TcpStream| {
            let mut probe = [0u8; 1];
            if stream.read_exact(&mut probe).is_err() {
                return;
            }
            assert_ne!(probe[0], b'p', "deliberate handler panic");
            let _ = stream.write_all(&probe);
        });
        let mut harness = Harness::start(config_for(2, 16), always_admit(), handler);
        assert!(wait_until(WAIT, || harness.stats.live_workers() == 2));

        let mut bomb = harness.connect();
        bomb.write_all(b"p").expect("send the probe byte");
        let mut closed = [0u8; 1];
        assert!(
            bomb.read_exact(&mut closed).is_err(),
            "a panicking connection is closed"
        );
        assert!(wait_until(WAIT, || harness.stats.panicked() == 1));
        assert_eq!(
            harness.stats.live_workers(),
            2,
            "the pool keeps both workers after a panic"
        );
        assert_eq!(
            harness.stats.spawned_workers(),
            2,
            "a panicking handler never replaces a worker"
        );

        // Both slots still serve, and the dead connection's lease is released.
        let mut echoes: Vec<TcpStream> = (0..4).map(|_| harness.connect()).collect();
        for client in echoes.iter_mut() {
            client.write_all(b"e").expect("send the probe byte");
        }
        for client in echoes.iter_mut() {
            let mut echo = [0u8; 1];
            client
                .read_exact(&mut echo)
                .expect("a panic does not cost a worker");
            assert_eq!(echo[0], b'e');
        }
        assert!(
            wait_until(WAIT, || harness.stats.admitted() == 0),
            "the panicked connection released its slot"
        );
        harness.stop();
    }

    #[test]
    fn shutdown_exits_the_reactor_and_releases_pending_sockets() {
        let mut config = config_for(2, 8);
        // Long enough that eviction cannot be what ends the pending socket.
        config.handshake_timeout = Duration::from_secs(600);
        let mut harness = Harness::start(config, always_admit(), echo_handler());
        assert!(wait_until(WAIT, || harness.stats.live_workers() == 2));
        let idle = harness.connect();
        assert!(wait_until(WAIT, || harness.stats.pending() == 1));

        let started = Instant::now();
        harness.stop();
        assert!(
            started.elapsed() < WAIT,
            "shutdown must not wait for the handshake deadline"
        );
        assert_eq!(
            harness.stats.pending(),
            0,
            "pending sockets are released on shutdown"
        );
        assert_eq!(
            harness.stats.admitted(),
            0,
            "every lease is released on shutdown"
        );
        drop(idle);
    }
}

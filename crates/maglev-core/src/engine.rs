//! The Maglev engine: one tokio runtime (2 workers) and one librqbit `Session`.
//!
//! Every public method here is blocking and is meant to be called from a Kotlin `Dispatchers.IO` thread.
//! Torrent ids are lower case 40 character hex info hashes. Queue, seed-limit and governance decisions
//! come from the pure planner in `scheduler.rs`; this file only gathers facts and applies actions.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures::StreamExt;
use librqbit::api::{Api, TorrentIdOrHash};
use librqbit::dht::{DhtPersistenceConfig, Id20};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, DhtSessionConfig,
    ListenerMode, ListenerOptions, ManagedTorrent, PeerConnectionOptions, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStats, TorrentStatsState,
};
use parking_lot::Mutex;
use serde::Serialize;
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tracing::warn;

use crate::activity::{ActivitySnapshot, ResolveRegistry};
use crate::config::{blocklist_status, count_plain_rules, BlocklistStatus, NativeConfig};
use crate::error::{classify_add_error, classify_runtime_error, EngineError, ErrorCode};
use crate::debrid::client::{Client as DebridClient, ReqwestTransport};
use crate::debrid::host::EngineHost;
use crate::debrid::jobs::{now_ms as debrid_now_ms, DebridJobs, NotCached, Settings as DebridSettings};
use crate::debrid::signin::SignIn;
use crate::http_dl::{AddedDownload, Downloads, ProbeResult};
use crate::file_health::{
    bitfield_complete, classify_files, folder_scannable, health_change, lost_while_closed, may_have_had_data,
    refresh_mtimes, rollup, scan_owns,
    settle_recheck, snapshot_step, stat_path, FileProbe, FileStamp, FileState, HealthChange, HealthStore, OnDisk,
    SnapshotStep, StartFile,
};
use crate::meta::{write_atomic, MetaStore, PendingAdd, TorrentMeta};
use crate::priority::{
    include_set_changed, order_from_first, parse_priorities, plan_priorities, plan_removal,
    priority_of_file, PriorityPlan, PriorityStore, ReannounceLimiter, REANNOUNCE_MIN_INTERVAL,
};
use crate::scheduler::{
    accumulate_seed_ms, carry_resolving_since, derive_state, finished_is_real, is_health_tag, is_waiting_for_peers,
    no_peers_due, peer_timeout_ms, pending_view, plan, resolving_secs, stall_step, StallInputs, uploaded_total, Action, RqState, StateInputs, TorrentFacts, TorrentState, HEALTH_FILES_CHANGED, HEALTH_FILES_FOREIGN, HEALTH_FILES_MISSING, HEALTH_NO_PEERS,
    HEALTH_STORAGE_FULL, HEALTH_STORAGE_UNAVAILABLE, PAUSED_BY_SEED_LIMIT, PAUSED_BY_USER,
};
use crate::readiness::{file_readiness, have_piece, torrent_bytes, FileBytes};
use crate::relocate::{
    check_destination, destination_folder, execute_moves, move_error, plan_moves, probe_writable,
    remove_empty_dirs, rollback, MoveProgress,
};
use crate::simd::{downsample_bitfield, MATRIX_SIZE};
use crate::source::{check_supported, parse_source, Source};
use crate::streaming::{mime_for_extension, stream_active, StreamServer};
use crate::timing::{gained, Timing};
use crate::torrent_limits::{parse_limits, LimitsStore, TorrentLimits};
use crate::trackers::{
    announce_urls_from_torrent, apply_edits, build_torrent_file, check_export_path, find_tracker, parse_url_list, plan_add,
    TrackerStore, validate_tracker_url,
};
use crate::types::{
    can_open_for_write, choose_torrent_dir, foreign_file_in, subfolder_for, AddOptions, Detail, ErrorInfo, FileDetail, FileEntry, Metadata, PeerDetail,
    Snapshot, TrackerDetail,
};

type Handle20 = Arc<ManagedTorrent>;

const OP_TIMEOUT: Duration = Duration::from_secs(20);
const DELETE_TIMEOUT: Duration = Duration::from_secs(90);
/// How long Recheck waits for librqbit to check every piece before it hands the torrent back.
/// Shorter than `DELETE_TIMEOUT`, so a slow check on a big torrent never turns Recheck into an error.
const RECHECK_SETTLE: Duration = Duration::from_secs(45);
const SOFT_SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// Meta entries with no torrent behind them are dropped after this long.
const ORPHAN_GRACE_SECS: i64 = 180;
/// The file health scan runs every this many one-second passes.
const FILE_SCAN_EVERY_PASSES: u64 = 30;

/// Clears the "a scan is running" flag when the scan ends, however it ends.
struct ScanReset<'a>(&'a AtomicBool);

impl Drop for ScanReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Held until Kotlin has run its first governance pass after `nativeInit`, so no restored
/// torrent or link download runs before the rules (VPN, Wi-Fi only, battery, schedule) have been judged. Kotlin
/// releases it with `nativeSetTransfersAllowed(true, "startup")`. It is in memory only: every new engine adds it.
pub const STARTUP_HOLD: &str = "startup";

/// The next session is built without DHT, the listening socket, local discovery and
/// trackers. librqbit cannot stop those on a live session, so Kotlin sets this and cycles the session (shutdown, then
/// `nativeInit`) when the VPN rule starts or stops blocking. Process-wide because `nativeInit` has no spare argument.
static NETWORK_OFF: AtomicBool = AtomicBool::new(false);

pub fn set_network_off(off: bool) {
    NETWORK_OFF.store(off, Ordering::SeqCst);
}

/// The governance reasons that pause torrents. The `offline` tag is for URL downloads only.
fn torrent_blocked(blocked: &[String]) -> Vec<String> {
    blocked.iter().filter(|r| r.as_str() != "offline").cloned().collect()
}

#[cfg(test)]
mod offline_filter_tests {
    use super::torrent_blocked;

    #[test]
    fn offline_never_pauses_torrents() {
        let b = vec!["offline".to_string(), "wifi_only".to_string()];
        assert_eq!(torrent_blocked(&b), vec!["wifi_only".to_string()]);
        assert!(torrent_blocked(&["offline".to_string()]).is_empty());
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Sum of the lengths of the included, non-padding files.
fn included_bytes(h: &Handle20) -> u64 {
    let only: Option<HashSet<usize>> = h.only_files().map(|o| o.into_iter().collect());
    h.with_metadata(|md| {
        md.file_infos
            .iter()
            .enumerate()
            .filter(|(i, fi)| {
                !fi.attrs.padding && only.as_ref().map(|o| o.contains(i)).unwrap_or(true)
            })
            .map(|(_, fi)| fi.len)
            .sum::<u64>()
    })
    .unwrap_or(0)
}

/// The largest included, non-padding file's name, last path part only.
fn main_file(h: &Handle20) -> Option<String> {
    let only: Option<HashSet<usize>> = h.only_files().map(|o| o.into_iter().collect());
    h.with_metadata(|md| {
        largest_file_name(md.file_infos.iter().enumerate().filter_map(|(i, fi)| {
            let included = !fi.attrs.padding && only.as_ref().map(|o| o.contains(&i)).unwrap_or(true);
            included.then(|| (fi.relative_filename.as_path(), fi.len))
        }))
    })
    .ok()
    .flatten()
}

/// Pure: the name of the largest file; the first one wins a tie. None for no files.
fn largest_file_name<'a>(files: impl Iterator<Item = (&'a Path, u64)>) -> Option<String> {
    let mut best: Option<(&Path, u64)> = None;
    for (p, len) in files {
        if best.map(|(_, b)| len > b).unwrap_or(true) {
            best = Some((p, len));
        }
    }
    best.and_then(|(p, _)| p.file_name()).map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod main_file_tests {
    use super::largest_file_name;
    use std::path::Path;

    #[test]
    fn picks_the_largest_and_keeps_only_the_name() {
        let files = [
            (Path::new("Big Buck Bunny/Big Buck Bunny.en.srt"), 140u64),
            (Path::new("Big Buck Bunny/Big Buck Bunny.mp4"), 276_134_947),
            (Path::new("Big Buck Bunny/poster.jpg"), 310_380),
        ];
        assert_eq!(largest_file_name(files.into_iter()).as_deref(), Some("Big Buck Bunny.mp4"));
    }

    #[test]
    fn first_wins_a_tie_and_none_for_no_files() {
        let files = [(Path::new("a.mkv"), 5u64), (Path::new("b.txt"), 5)];
        assert_eq!(largest_file_name(files.into_iter()).as_deref(), Some("a.mkv"));
        assert_eq!(largest_file_name(std::iter::empty()), None);
    }
}

/// `stats` with `finished` cleared when it only means "librqbit could not read the chunk tracker"
/// (a live torrent with selected total 0 although files are included). See `finished_is_real`.
fn real_finished(h: &Handle20, stats: &TorrentStats) -> bool {
    if stats.finished && stats.total_bytes == 0 {
        return finished_is_real(true, 0, included_bytes(h));
    }
    stats.finished
}

/// True when librqbit stopped the torrent because the disk is full.
fn is_disk_full_stop(stats: &TorrentStats) -> bool {
    rq_state(stats) == RqState::Error
        && stats
            .error
            .as_deref()
            .map(|e| classify_runtime_error(e).0 == ErrorCode::DiskFull)
            .unwrap_or(false)
}

fn nonzero_bps(v: u64) -> Option<NonZeroU32> {
    NonZeroU32::new(v.min(u32::MAX as u64) as u32)
}

/// Download and upload speed in bytes per second since the previous sample `(fetched, uploaded, taken_at)`.
/// `(0, 0)` without a sample or when it is under 200 ms old.
fn rates_since(previous: Option<&(u64, u64, Instant)>, now: Instant, fetched: u64, uploaded: u64) -> (u64, u64) {
    match previous {
        Some((pf, pu, at)) => {
            let dt = now.duration_since(*at).as_secs_f64();
            if dt >= 0.2 {
                (
                    (fetched.saturating_sub(*pf) as f64 / dt) as u64,
                    (uploaded.saturating_sub(*pu) as f64 / dt) as u64,
                )
            } else {
                (0, 0)
            }
        }
        None => (0, 0),
    }
}

/// The host (and port, if any) of a web seed URL, for the peers list. Falls back to the whole string.
fn web_seed_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        url.to_string()
    } else {
        host.to_string()
    }
}

/// A stored per-torrent limit as librqbit's config. 0 becomes `None` (no limit).
fn limits_config(l: TorrentLimits) -> LimitsConfig {
    LimitsConfig {
        download_bps: nonzero_bps(l.down_bps),
        upload_bps: nonzero_bps(l.up_bps),
    }
}

/// What the snapshot builder needs to show a torrent while its files are moving.
struct MoveEntry {
    progress: Arc<MoveProgress>,
    name: String,
    total_bytes: u64,
    progress_bytes: u64,
    finished: bool,
    folder: String,
}

/// Everything the move task needs, gathered while the call is still synchronous.
struct MoveJob {
    id: String,
    hash: Id20,
    torrent_bytes: Bytes,
    only_files: Option<Vec<usize>>,
    old_folder: PathBuf,
    new_folder: PathBuf,
    own_folder: bool,
    rels: Vec<PathBuf>,
    moves: Vec<crate::relocate::FileMove>,
    progress: Arc<MoveProgress>,
}

/// Removes a torrent's "moving" marker when the move task ends, even if it panics.
struct MoveGuard {
    engine: Arc<MaglevEngine>,
    id: String,
}

impl Drop for MoveGuard {
    fn drop(&mut self) {
        self.engine.moves.lock().remove(&self.id);
    }
}

/// librqbit reads blocklists through URLs; a `file://` URL makes it read the local file.
pub fn file_url(path: &str) -> String {
    let mut out = String::from("file://");
    for c in path.chars() {
        match c {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            ' ' => out.push_str("%20"),
            c => out.push(c),
        }
    }
    out
}

fn rq_state(stats: &TorrentStats) -> RqState {
    match stats.state {
        TorrentStatsState::Initializing { paused } => RqState::Initializing { paused },
        TorrentStatsState::Live => RqState::Live,
        TorrentStatsState::Paused => RqState::Paused,
        TorrentStatsState::Error => RqState::Error,
    }
}

fn is_running(rq: RqState) -> bool {
    matches!(
        rq,
        RqState::Live | RqState::Initializing { paused: false }
    )
}

/// True when the saved config says "Stop waiting for peers after: Never".
fn peer_timeout_is_never(cfg: &NativeConfig) -> bool {
    cfg.peer_timeout_secs == 0
}

fn default_meta(h: &Handle20, now: i64) -> TorrentMeta {
    TorrentMeta {
        added_at: now,
        // A torrent librqbit restored as paused, with no record of why, is treated as user-paused.
        paused_by: if h.is_paused() {
            Some(PAUSED_BY_USER.to_string())
        } else {
            None
        },
        timing: Timing::new(),
        ..Default::default()
    }
}

struct Resolved {
    info_hash: String,
    name: String,
    file_count: usize,
    total_bytes: u64,
    files: Vec<FileEntry>,
    torrent_bytes: Bytes,
}

/// What `add_resolved` did with a resolved torrent.
#[derive(Debug, PartialEq)]
enum AddOutcome {
    /// In the session. The type folder it was sorted into, and whether sorting fell back to the root.
    Added { sorted_into: Option<String>, sort_fallback: bool },
    /// Held for the user's folder choice (`hold_for_choice`): an earlier install's files are in its folder,
    /// and nothing was added to the session.
    Held,
}

#[derive(Serialize)]
pub struct AddResult {
    pub id: String,
    pub info_hash: String,
    /// `files_foreign` when the torrent's folder holds its files from an earlier install: it waits for the
    /// user's folder choice and nothing was added to the session. Missing otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_choice: Option<String>,
}

/// Answer of `nativeAddTrackers`.
#[derive(Serialize)]
pub struct TrackersAdded {
    /// Addresses that were new to the torrent.
    pub added: usize,
    /// Addresses it already had.
    pub skipped: usize,
    /// True when the torrent was restarted so the new trackers are asked at once.
    pub announced: bool,
}

/// Answer of `nativeRemoveTracker`.
#[derive(Serialize)]
pub struct TrackerRemoved {
    pub announced: bool,
}

/// Answer of `nativeExportTorrent`.
#[derive(Serialize)]
pub struct TorrentExported {
    pub path: String,
    pub bytes: u64,
    pub trackers: usize,
}

/// One included file in the answer of `nativeFileHealth`.
#[derive(Serialize)]
pub struct FileHealthEntry {
    pub index: u32,
    pub state: FileState,
}

/// Answer of `nativeFileHealth`.
#[derive(Serialize)]
pub struct FileHealthReport {
    pub files: Vec<FileHealthEntry>,
}

/// Answer of `nativeScanFileHealth`.
#[derive(Serialize)]
pub struct ScanResult {
    /// Torrents whose health tag the scan set or cleared.
    pub changed: usize,
}

#[derive(Serialize)]
pub struct ApplyConfigResult {
    pub restart_required: bool,
}

#[derive(Serialize)]
pub struct EffectiveConfig {
    #[serde(flatten)]
    pub config: NativeConfig,
    /// The saved config differs from the running session in a restart-required field.
    pub restart_pending: bool,
    pub blocklist: BlocklistStatus,
}

#[derive(Serialize)]
pub struct InitResult {
    pub stream_port: u16,
    pub torrents: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_warning: Option<String>,
}

/// (path, file size, mtime, counted rules). See `MaglevEngine::blocklist_count_cache`.
type BlocklistCountEntry = (String, u64, Option<SystemTime>, Option<usize>);

pub struct MaglevEngine {
    runtime: Mutex<Option<Runtime>>,
    /// Where the session, the meta file and held `.torrent` files live.
    session_dir: PathBuf,
    handle: Handle,
    session: Arc<Session>,
    api: Api,
    meta: Mutex<MetaStore>,
    config: Mutex<NativeConfig>,
    /// The config this session was built with. `restart_pending` compares it with `config`.
    session_config: NativeConfig,
    blocked: Mutex<Vec<String>>,
    /// Rule count of a blocklist file the session did not load, keyed by (path, size, mtime) so a settings screen
    /// that polls `effective_config` does not decode a tens-of-MB list each time. Leaf lock: never held across I/O.
    blocklist_count_cache: Mutex<Option<BlocklistCountEntry>>,
    tick_lock: tokio::sync::Mutex<()>,
    last_save: Mutex<Instant>,
    stream: StreamServer,
    default_dir: PathBuf,
    peer_cache: Mutex<HashMap<String, (u64, u64, Instant)>>,
    pending_tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    tick_task: Mutex<Option<JoinHandle<()>>>,
    shutting_down: AtomicBool,
    config_warning: Mutex<Option<String>>,
    last_seed_tick: Mutex<Instant>,
    /// "Download first" choices, persisted in `maglev-priorities.json`.
    priorities: Mutex<PriorityStore>,
    reannounce_limiter: Mutex<ReannounceLimiter>,
    /// Per-torrent speed limits, persisted in `maglev-limits.json`.
    limits: Mutex<LimitsStore>,
    /// Trackers the user added or removed, persisted in `maglev-trackers.json`.
    trackers: Mutex<TrackerStore>,
    /// Torrents whose files are being moved right now (state `MOVING`).
    moves: Mutex<HashMap<String, Arc<MoveEntry>>>,
    /// Magnet resolves in progress: peers seen on the DHT and the cancel signal.
    resolves: Arc<ResolveRegistry>,
    /// File size and time snapshots taken when a torrent finishes, `maglev-filehealth.json`.
    filehealth: Mutex<HealthStore>,
    /// True while a file health scan runs, so scans never overlap.
    scanning: AtomicBool,
    /// Downloads from http(s) links, persisted in `maglev-downloads.json`.
    downloads: Arc<Downloads>,
    /// Torrents sent to a debrid service, persisted in `maglev-debrid.json`.
    pub(crate) debrid: Arc<DebridJobs>,
    pub(crate) debrid_signin: SignIn,
    debrid_task: Mutex<Option<JoinHandle<()>>>,
    /// The active network is metered (mobile data), as Kotlin last said. False when unknown.
    network_metered: AtomicBool,
    /// Last progress reading per torrent, to count downloaded bytes between passes. Not persisted: bytes already on
    /// disk at a restart are never counted.
    progress_seen: Mutex<HashMap<String, Option<u64>>>,
    /// When each torrent that cannot get data last wrote its reachability line to logcat.
    peer_diag: Mutex<crate::peer_diag::PeerDiagLog>,
}

fn debrid_settings(cfg: &NativeConfig) -> DebridSettings {
    DebridSettings {
        not_cached: NotCached::parse(&cfg.debrid_not_cached).unwrap_or(NotCached::Ask),
        remove_done: cfg.debrid_remove_done,
    }
}

/// Keeps a registry entry and its peer-counting task alive for one magnet resolve. Dropping it (any
/// outcome, including a panic) aborts the task and removes the entry.
struct ResolveGuard {
    registry: Arc<ResolveRegistry>,
    key: String,
    generation: u64,
    cancel: Arc<tokio::sync::Notify>,
    task: Option<JoinHandle<()>>,
}

impl Drop for ResolveGuard {
    fn drop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.registry.end(&self.key, self.generation);
    }
}

/// True when a session start error means the listening port is taken by another app.
fn is_addr_in_use(raw: &str) -> bool {
    raw.to_ascii_lowercase().contains("address already in use")
}

/// The error shown when the session can't start.
fn session_start_error(raw: &str) -> EngineError {
    if is_addr_in_use(raw) {
        EngineError::new(
            ErrorCode::EngineUnavailable,
            "The connection port is already in use. Pick another port in Settings.",
        )
    } else {
        EngineError::new(
            ErrorCode::EngineUnavailable,
            "The download engine couldn't start",
        )
    }
}

/// The saved config with `listen_port = 0` (the system picks a free port). Nothing else changes.
fn free_port_config(cfg: &NativeConfig) -> NativeConfig {
    let mut c = cfg.clone();
    c.listen_port = 0;
    c
}

/// Shown when the saved port is busy and the engine picked a free one (issue #76).
fn busy_port_warning(port: u16) -> String {
    format!(
        "Port {port} is used by another app, so Maglev picked a free port for now. Change it in Settings > Network > Incoming port if you need a fixed one."
    )
}

fn join_warnings(existing: Option<String>, new: String) -> String {
    match existing {
        Some(e) if !e.is_empty() => format!("{e} {new}"),
        _ => new,
    }
}

/// How long an outgoing peer connect may take before the slot goes to the next address. librqbit's default is 10 s
/// (the rqbit CLI uses 2 s). In a swarm where most addresses sit behind carrier NAT, a dead address holds a slot for the
/// whole timeout, so 10 s let 40 slots try about 4 addresses a second: 3,000 addresses took over 12 minutes. A real
/// peer answers a SYN in well under a second even on mobile data; 4 s still leaves room for one lost SYN (Linux resends
/// after 1 s) and for uTP, which starts 1 s after TCP.
pub const PEER_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);

/// The listener: TCP and uTP on one port. Many home and mobile peers only answer uTP (UDP gets through NATs that drop
/// unsolicited TCP), and outgoing connects race TCP first, then uTP after 1 s or as soon as TCP fails. With a proxy,
/// TCP only: uTP would send peer traffic around the proxy.
fn listener_mode(cfg: &NativeConfig) -> ListenerMode {
    if cfg.proxy_url.as_deref().map(str::trim).unwrap_or("").is_empty() {
        ListenerMode::TcpAndUtp
    } else {
        ListenerMode::TcpOnly
    }
}

/// `ipv6` listens on `[::]` (dual stack: IPv4 peers arrive as mapped addresses), connects to IPv6 peers and runs the
/// IPv6 DHT next to the IPv4 one. On a network without IPv6 a v6 connect fails at once (no route), so it costs no time.
/// False is the old IPv4-only setup, kept for a device that cannot open IPv6 sockets at all.
fn build_options(cfg: &NativeConfig, session_dir: &Path, network_off: bool, ipv6: bool, hold: &HashSet<Id20>) -> SessionOptions {
    // Network off: no DHT, no listening socket, no UPnP, no local discovery, no trackers. The
    // torrents are all held by the VPN rule; the session only exists so the list, settings and files keep working.
    let dht = if cfg.enable_dht && !network_off {
        Some(DhtSessionConfig {
            bootstrap_addrs: None,
            port: None,
            // librqbit's default DHT file location needs a home directory, which Android lacks.
            persistence: Some(DhtPersistenceConfig {
                dump_interval: None,
                config_filename: Some(session_dir.join("dht.json")),
            }),
        })
    } else {
        None
    };

    // A blocklist that cannot be read would make the whole session fail to start; skip it instead.
    let blocklist_url = cfg.ip_filter_path.as_ref().and_then(|p| {
        match std::fs::metadata(p) {
            Ok(m) if m.is_file() && m.len() >= 2 => Some(file_url(p)),
            _ => {
                warn!("ip filter file is missing or empty, ignoring it");
                None
            }
        }
    });

    SessionOptions {
        dht,
        fastresume: true,
        persistence: Some(SessionPersistenceConfig::Json {
            folder: Some(session_dir.to_path_buf()),
        }),
        listen: if network_off {
            None
        } else {
            Some(ListenerOptions {
                mode: listener_mode(cfg),
                listen_addr: if ipv6 {
                    (Ipv6Addr::UNSPECIFIED, cfg.listen_port).into()
                } else {
                    (Ipv4Addr::UNSPECIFIED, cfg.listen_port).into()
                },
                enable_upnp_port_forwarding: cfg.enable_upnp,
                ipv4_only: !ipv6,
                ..Default::default()
            })
        },
        disable_trackers: network_off,
        connect: Some(ConnectionOptions {
            proxy_url: cfg.proxy_url.clone(),
            enable_tcp: true,
            peer_opts: Some(PeerConnectionOptions {
                connect_timeout: Some(PEER_CONNECT_TIMEOUT),
                ..Default::default()
            }),
        }),
        ratelimits: LimitsConfig {
            upload_bps: nonzero_bps(cfg.upload_limit_bps),
            download_bps: nonzero_bps(cfg.download_limit_bps),
        },
        peer_limit: if cfg.max_connections_per_torrent > 0 {
            Some(cfg.max_connections_per_torrent as usize)
        } else {
            None
        },
        disable_local_service_discovery: !cfg.enable_lsd || network_off,
        ipv4_only: !ipv6,
        blocklist_url,
        hold_on_restore: hold.clone(),
        ..Default::default()
    }
}

/// Where a torrent held for the user's folder choice keeps its `.torrent` until it is added.
fn held_torrent_path(session_dir: &Path, id: &str) -> PathBuf {
    session_dir.join("held").join(format!("{id}.torrent"))
}

/// Deletes saved `.torrent` copies under `held/` that no record's pending add reads any more. A held
/// torrent that was added, removed, or lost its record in a crash between the two writes would
/// otherwise leave its copy behind for good.
fn sweep_held_torrents(session_dir: &Path, meta: &MetaStore) {
    let Ok(entries) = std::fs::read_dir(session_dir.join("held")) else { return };
    // Matched by file name, not full path: the same data folder can be spelled two ways on Android
    // (`/data/user/0/…` and `/data/data/…`), and a copy still in use must never be deleted.
    let used: HashSet<std::ffi::OsString> = meta
        .data
        .torrents
        .values()
        .filter_map(|m| m.pending.as_ref())
        .filter_map(|p| Path::new(&p.source).file_name().map(|n| n.to_os_string()))
        .collect();
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().is_some_and(|x| x == "torrent") && !used.contains(&e.file_name()) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// How many files the start-up check looks at one by one across all torrents before it switches to
/// one look per torrent. It runs before the session starts, so a big library must not stall the start.
const START_CHECK_STAT_BUDGET: usize = 2_000;

/// The persisted torrents whose files with verified pieces are gone from disk, with those file indices.
/// Read from librqbit's own files (`session.json`, `<hash>.torrent`, `<hash>.bitv`) before the session
/// starts, because starting it opens every included file and would make the deleted ones again, empty,
/// and the torrent would start over from zero. Only torrents with verified data are looked at, and a
/// folder that can't be read (an unmounted card) is skipped: "can't look" never reads as deleted.
///
/// Kept cheap because it runs before anything else: only included files that had verified data are
/// looked at; a deleted torrent folder settles the whole torrent with one look; and once
/// `START_CHECK_STAT_BUDGET` looks are spent, a torrent whose first such file is still there is taken
/// as fine (the running checks catch the rest later).
fn lost_while_closed_all(session_dir: &Path, meta: &MetaStore) -> Vec<(String, Id20, Vec<u32>)> {
    let Ok(raw) = std::fs::read(session_dir.join("session.json")) else { return Vec::new() };
    let Ok(db) = serde_json::from_slice::<serde_json::Value>(&raw) else { return Vec::new() };
    let Some(torrents) = db.get("torrents").and_then(|t| t.as_object()) else { return Vec::new() };
    let mut out = Vec::new();
    let mut stats_left = START_CHECK_STAT_BUDGET;
    for st in torrents.values() {
        let Some(id) = st.get("info_hash").and_then(|v| v.as_str()).map(str::to_ascii_lowercase) else { continue };
        let Ok(hash) = Id20::from_str(&id) else { continue };
        let Some(m) = meta.get(&id) else { continue };
        let known_missing = m.health.as_deref() == Some(HEALTH_FILES_MISSING);
        if m.max_progress_bytes == 0 && !known_missing {
            continue;
        }
        let Some(folder) = st.get("output_folder").and_then(|v| v.as_str()).map(PathBuf::from) else { continue };
        if !folder_scannable(&folder) {
            continue;
        }
        let only: Option<Vec<usize>> = st.get("only_files").and_then(|v| serde_json::from_value(v.clone()).ok());
        let Ok(bytes) = std::fs::read(session_dir.join(format!("{id}.torrent"))) else { continue };
        let bitfield = std::fs::read(session_dir.join(format!("{id}.bitv"))).unwrap_or_default();
        let Ok(t) = librqbit::torrent_from_bytes(&bytes) else { continue };
        let Ok(info) = t.info.data.validate() else { continue };
        let num_pieces = info.iter_file_details_ext().map(|fd| fd.pieces.end).max().unwrap_or(0);
        let bitfield_ok = bitfield_complete(&bitfield, num_pieces);
        // Included files that may have lost data, as (index, pieces, path). Files that never had a verified
        // piece are never looked at: their first write makes them, and nothing is lost.
        let candidates: Vec<(u32, std::ops::Range<u32>, PathBuf)> = info
            .iter_file_details_ext()
            .enumerate()
            .filter(|(i, fd)| {
                !fd.details.attrs().padding && fd.details.len > 0 && only.as_ref().is_none_or(|o| o.contains(i))
            })
            .filter(|(i, fd)| {
                may_have_had_data(&bitfield, bitfield_ok, fd.pieces.clone())
                    || (known_missing && m.lost_files.contains(&(*i as u32)))
            })
            .map(|(i, fd)| (i as u32, fd.pieces.clone(), folder.join(fd.details.filename.to_pathbuf())))
            .collect();
        if candidates.is_empty() {
            continue;
        }
        // The usual case after a delete in a file manager: the torrent's whole folder is gone.
        let folder_gone = matches!(std::fs::metadata(&folder), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        let mut files: Vec<StartFile> = Vec::with_capacity(candidates.len());
        for (n, (index, pieces, path)) in candidates.into_iter().enumerate() {
            let on_disk = if folder_gone {
                OnDisk::Absent
            } else if n > 0 && stats_left == 0 && files.first().is_some_and(|f| f.on_disk != OnDisk::Absent) {
                // Over budget and the first file is there: no more looks for this torrent.
                break;
            } else {
                stats_left = stats_left.saturating_sub(1);
                stat_path(&path)
            };
            files.push(StartFile { index, pieces, on_disk });
        }
        let mut lost = lost_while_closed(&files, &bitfield, bitfield_ok);
        // Files an earlier run already found gone had their pieces cleared by that run's check, so the
        // bitfield no longer shows them; they are still gone until the user chooses.
        if known_missing {
            for i in &m.lost_files {
                let absent = files.iter().any(|f| f.index == *i && f.on_disk == OnDisk::Absent);
                if absent && !lost.contains(i) {
                    lost.push(*i);
                }
            }
        }
        if !lost.is_empty() {
            lost.sort_unstable();
            out.push((id, hash, lost));
        }
    }
    out
}

/// The folder the user picked, as an absolute path.
fn picked_dir(dir: &str) -> Result<PathBuf, EngineError> {
    let d = dir.trim();
    let p = PathBuf::from(d);
    if d.is_empty() || !p.is_absolute() {
        return Err(EngineError::new(ErrorCode::InvalidArgument, "Pick a folder"));
    }
    Ok(p)
}

/// The answer when the folder the user picked holds the torrent's files from an earlier install.
fn foreign_folder_error() -> EngineError {
    EngineError::new(
        ErrorCode::Permission,
        "Files from an earlier install are in that folder. Maglev can't write to them.",
    )
}

/// `(name, file count, relative paths of the included non-padding files)` of a held torrent's `.torrent`.
/// "Included" is worked out as `add_resolved` does: per-file choices win over `only_files`, so files the
/// user skipped are never counted (they are never opened, so they can't make a folder unusable).
fn torrent_files(bytes: &[u8], pending: &PendingAdd) -> Result<(String, usize, Vec<String>), EngineError> {
    let bad = || EngineError::internal("This torrent's info couldn't be read. Remove it and add it again.");
    let t = librqbit::torrent_from_bytes(bytes).map_err(|_| bad())?;
    let info = t.info.data.validate().map_err(|_| bad())?;
    let name = info.name().map(|n| n.into_owned()).unwrap_or_default();
    let all: Vec<(usize, bool, String)> = info
        .iter_file_details()
        .enumerate()
        .map(|(i, d)| (i, d.attrs().padding, d.filename.to_string()))
        .collect();
    let count = all.len();
    let included: Option<HashSet<usize>> = match &pending.file_priorities {
        Some(entries) => {
            let valid: Vec<usize> = all.iter().filter(|(_, pad, _)| !pad).map(|(i, _, _)| *i).collect();
            Some(plan_priorities(entries, &valid, count)?.included)
        }
        None => pending.only_files.as_ref().map(|o| o.iter().map(|i| *i as usize).collect()),
    };
    let rel = all
        .into_iter()
        .filter(|(i, pad, _)| !pad && included.as_ref().is_none_or(|inc| inc.contains(i)))
        .map(|(_, _, path)| path)
        .collect();
    Ok((name, count, rel))
}

/// The old folder a "Pick a folder" answer left behind, while it is still there.
fn old_folder_of(m: &TorrentMeta) -> Option<String> {
    m.old_folder.clone().filter(|f| Path::new(f).is_dir())
}

impl MaglevEngine {
    pub fn new(
        config_json: &str,
        session_dir: &str,
        default_download_dir: &str,
    ) -> Result<Arc<Self>, EngineError> {
        let session_dir = PathBuf::from(session_dir);
        let default_dir = PathBuf::from(default_download_dir);
        std::fs::create_dir_all(&session_dir).map_err(|_| {
            EngineError::new(
                ErrorCode::EngineUnavailable,
                "Maglev can't use its data folder",
            )
        })?;
        // The default folder may be unavailable (permission not granted yet); torrents carry their own folder.
        let _ = std::fs::create_dir_all(&default_dir);

        // Half-written temp files of Maglev's own atomic writes that a kill left behind, once they are a day old.
        crate::meta::sweep_stale_tmp(&session_dir, std::time::Duration::from_secs(24 * 60 * 60));
        let mut meta = MetaStore::load(&session_dir);
        let priorities = PriorityStore::load(&session_dir);
        let limits = LimitsStore::load(&session_dir);
        let trackers = TrackerStore::load(&session_dir);
        let filehealth = HealthStore::load(&session_dir);
        let trimmed = config_json.trim();
        let mut config_warning: Option<String> = None;
        let cfg = if trimmed.is_empty() || trimmed == "null" {
            meta.data.config.clone().unwrap_or_default()
        } else {
            match NativeConfig::from_json(trimmed) {
                Ok(c) => c,
                Err(e) => {
                    // A bad config must never leave the engine unavailable.
                    config_warning = Some(format!(
                        "{}. Using your last saved settings instead.",
                        e.message.trim_end_matches('.')
                    ));
                    meta.data.config.clone().unwrap_or_default()
                }
            }
        };
        meta.data.config = Some(cfg.clone());
        sweep_held_torrents(&session_dir, &meta);
        // Files deleted while Maglev was closed: the torrent stops in Needs your choice, and librqbit is told
        // not to make the files again when it restores the session.
        let mut hold: HashSet<Id20> = HashSet::new();
        let lost = lost_while_closed_all(&session_dir, &meta);
        for (id, hash, files) in &lost {
            hold.insert(*hash);
            meta.update(id, |m| {
                m.health = Some(HEALTH_FILES_MISSING.to_string());
                m.lost_files = files.clone();
                if m.paused_by.is_none() {
                    m.paused_by = Some(HEALTH_FILES_MISSING.to_string());
                }
                m.queued = false;
            });
        }
        if !lost.is_empty() {
            if let Err(e) = meta.save() {
                warn!("could not save maglev meta: {e}");
            }
        }
        // Nothing runs until Kotlin's first governance pass has released this hold.
        let mut blocked = meta.data.blocked.clone();
        if !blocked.iter().any(|r| r == STARTUP_HOLD) {
            blocked.push(STARTUP_HOLD.to_string());
            blocked.sort();
        }
        let network_off = NETWORK_OFF.load(Ordering::SeqCst);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("maglev-rt")
            .enable_all()
            .build()
            .map_err(|_| {
                EngineError::new(
                    ErrorCode::EngineUnavailable,
                    "The download engine couldn't start",
                )
            })?;
        let handle = runtime.handle().clone();

        let _ = librqbit::try_increase_nofile_limit();

        let start = |c: &NativeConfig, ipv6: bool| {
            runtime.block_on(Session::new_with_opts(
                default_dir.clone(),
                build_options(c, &session_dir, network_off, ipv6, &hold),
            ))
        };
        let mut ipv6 = true;
        let mut first = start(&cfg, true);
        if let Err(e) = &first {
            // A kernel without IPv6 sockets fails the `[::]` binds. Start the old IPv4-only way instead of not at all.
            // A busy port is not an IPv6 problem; the retry below handles it.
            if !is_addr_in_use(&format!("{e:#}")) {
                warn!("session start with IPv6 failed, starting IPv4 only: {e:#}");
                ipv6 = false;
                first = start(&cfg, false);
            }
        }
        let session = match first {
            Ok(s) => s,
            Err(e) => {
                warn!("session start failed: {e:#}");
                let raw = format!("{e:#}");
                if cfg.listen_port != 0 && is_addr_in_use(&raw) {
                    // Another app holds the port (issue #76). Retry once on a free port. The saved
                    // setting keeps the user's port; only this run uses a different one.
                    let retry_cfg = free_port_config(&cfg);
                    match start(&retry_cfg, ipv6) {
                        Ok(s) => {
                            warn!(
                                "port {} is busy, listening on {:?} instead",
                                cfg.listen_port,
                                s.listen_addr()
                            );
                            let w = busy_port_warning(cfg.listen_port);
                            config_warning = Some(join_warnings(config_warning.take(), w));
                            s
                        }
                        Err(e2) => {
                            warn!("session retry on a free port failed: {e2:#}");
                            return Err(session_start_error(&format!("{e2:#}")));
                        }
                    }
                } else {
                    return Err(session_start_error(&raw));
                }
            }
        };

        let stream = runtime
            .block_on(StreamServer::start(session.clone()))
            .map_err(|_| {
                EngineError::new(
                    ErrorCode::EngineUnavailable,
                    "The video streaming helper couldn't start",
                )
            })?;

        let downloads = Downloads::new(
            handle.clone(),
            session.clone(),
            &session_dir,
            &default_dir,
            cfg.proxy_url.clone(),
            blocked.clone(),
        );
        downloads.set_max_active(cfg.max_active_downloads);
        downloads.set_sort_config(cfg.sort_by_type.clone());

        let debrid_host = Arc::new(EngineHost::new(downloads.clone()));
        let debrid_client = Arc::new(DebridClient::new(Arc::new(ReqwestTransport::new().map_err(|_| {
            EngineError::new(ErrorCode::EngineUnavailable, "The download engine couldn't start")
        })?)));
        let debrid = DebridJobs::load(
            &session_dir,
            &default_dir,
            debrid_host.clone(),
            debrid_client.clone(),
            &crate::debrid::tokens::TOKENS,
            debrid_settings(&cfg),
            now_secs(),
        );

        let engine = Arc::new(MaglevEngine {
            runtime: Mutex::new(Some(runtime)),
            session_dir: session_dir.clone(),
            handle,
            api: Api::new(session.clone(), None),
            session,
            meta: Mutex::new(meta),
            session_config: cfg.clone(),
            config: Mutex::new(cfg),
            blocked: Mutex::new(blocked),
            blocklist_count_cache: Mutex::new(None),
            tick_lock: tokio::sync::Mutex::new(()),
            last_save: Mutex::new(Instant::now()),
            stream,
            default_dir,
            peer_cache: Mutex::new(HashMap::new()),
            pending_tasks: Mutex::new(HashMap::new()),
            tick_task: Mutex::new(None),
            shutting_down: AtomicBool::new(false),
            config_warning: Mutex::new(config_warning),
            last_seed_tick: Mutex::new(Instant::now()),
            priorities: Mutex::new(priorities),
            reannounce_limiter: Mutex::new(ReannounceLimiter::new(REANNOUNCE_MIN_INTERVAL)),
            limits: Mutex::new(limits),
            trackers: Mutex::new(trackers),
            moves: Mutex::new(HashMap::new()),
            resolves: Arc::new(ResolveRegistry::new()),
            filehealth: Mutex::new(filehealth),
            scanning: AtomicBool::new(false),
            downloads,
            debrid,
            debrid_signin: SignIn::new(debrid_client),
            debrid_task: Mutex::new(None),
            network_metered: AtomicBool::new(false),
            progress_seen: Mutex::new(HashMap::new()),
            peer_diag: Mutex::new(Default::default()),
        });

        let _ = debrid_host.engine.set(Arc::downgrade(&engine));
        engine.start_debrid_loop();
        engine.restore_priorities();
        engine.restore_limits();
        engine.restore_trackers();
        engine.resume_pending_adds();
        engine.start_tick_loop();
        // Apply queue and governance rules once before the first list call.
        let _ = engine.run(OP_TIMEOUT, engine.tick());
        Ok(engine)
    }

    pub fn init_result(&self) -> InitResult {
        InitResult {
            stream_port: self.stream.port,
            config_warning: self.config_warning.lock().clone(),
            torrents: self.handles().len(),
        }
    }

    // ---- plumbing -------------------------------------------------------------------------------

    pub(crate) fn run<T>(&self, limit: Duration, fut: impl Future<Output = T>) -> Result<T, EngineError> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(EngineError::not_initialized());
        }
        self.handle
            .block_on(async { tokio::time::timeout(limit, fut).await })
            .map_err(|_| EngineError::internal("That took too long. Try again."))
    }

    fn handles(&self) -> Vec<Handle20> {
        self.session
            .with_torrents(|it| it.map(|(_, h)| h.clone()).collect())
    }

    pub(crate) fn parse_id(id: &str) -> Result<(String, Id20), EngineError> {
        let id = id.trim().to_ascii_lowercase();
        if id.len() != 40 {
            return Err(EngineError::not_found());
        }
        let hash = Id20::from_str(&id).map_err(|_| EngineError::not_found())?;
        Ok((id, hash))
    }

    fn find(&self, hash: Id20) -> Option<Handle20> {
        self.session.get(TorrentIdOrHash::Hash(hash))
    }

    fn save_meta(&self) {
        let mut m = self.meta.lock();
        if let Err(e) = m.save() {
            warn!("could not save maglev meta: {e}");
        }
        *self.last_save.lock() = Instant::now();
    }

    // ---- snapshots ------------------------------------------------------------------------------

    fn snapshot(&self, id: &str, h: &Handle20, m: &TorrentMeta, stats: &TorrentStats) -> Snapshot {
        let finished = real_finished(h, stats);
        let rq = rq_state(stats);
        let error = if let Some(e) = &m.last_error {
            Some(e.clone())
        } else if rq == RqState::Error && m.health.as_deref() != Some(HEALTH_STORAGE_FULL) {
            // A full disk is a health state, not an error.
            let (code, message) = classify_runtime_error(stats.error.as_deref().unwrap_or(""));
            Some(ErrorInfo { code, message })
        } else {
            None
        };
        let state = derive_state(StateInputs {
            rq,
            finished,
            paused_by: m.paused_by.as_deref(),
            queued: m.queued,
            has_error: error.is_some(),
            resolving: false,
        });
        let (down_bps, up_bps, peers_live, peers_seen, seeds_live) = match &stats.live {
            Some(l) => (
                l.download_speed.as_bytes(),
                l.upload_speed.as_bytes(),
                l.snapshot.peer_stats.live,
                l.snapshot.peer_stats.seen,
                Some(l.snapshot.peer_stats.live_seeders),
            ),
            None => (0, 0, 0, 0, None),
        };
        // Byte totals from the per-file counts (exact), not librqbit's piece-sized totals, which read
        // "128 KB of 1.6 KB" for a small file kept out of a torrent with big pieces. While librqbit has
        // no per-file counts (still checking), its totals stand, with progress kept under the total.
        let only: Option<HashSet<usize>> = h.only_files().map(|o| o.into_iter().collect());
        let exact = if stats.file_progress.is_empty() {
            None
        } else {
            h.with_metadata(|md| {
                torrent_bytes(md.file_infos.iter().enumerate().map(|(i, fi)| FileBytes {
                    len: fi.len,
                    padding: fi.attrs.padding,
                    included: only.as_ref().map(|o| o.contains(&i)).unwrap_or(true),
                    have: stats.file_progress.get(i).copied().unwrap_or(0),
                }))
            })
            .ok()
        };
        let (total_bytes, progress_bytes, held_bytes) = match exact {
            Some(b) => (b.total, b.progress, b.held),
            None => {
                let p = stats.progress_bytes.min(stats.total_bytes);
                (stats.total_bytes, p, p)
            }
        };
        let remaining = total_bytes.saturating_sub(progress_bytes);
        let eta_secs = if finished || down_bps == 0 || remaining == 0 {
            -1
        } else {
            (remaining / down_bps) as i64
        };
        let (uploaded, _, _) = uploaded_total(m.uploaded_base, m.last_uploaded_seen, stats.uploaded_bytes);
        let ratio = if progress_bytes == 0 {
            0.0
        } else {
            uploaded as f64 / progress_bytes as f64
        };
        let (down_limit_bps, up_limit_bps) = self.limit_pair(id);
        // MOVING is set by the engine and wins over everything librqbit says.
        let moving = self.moves.lock().get(id).cloned();
        let state = if moving.is_some() {
            TorrentState::Moving
        } else {
            state
        };
        let error = if moving.is_some() { None } else { error };
        Snapshot {
            id: id.to_string(),
            name: h.name().unwrap_or_else(|| "Unnamed torrent".to_string()),
            state,
            paused_by: m.paused_by.clone(),
            // The finished edge never fires while files are missing.
            finished: finished && m.health.as_deref() != Some(HEALTH_FILES_MISSING),
            progress_bytes,
            total_bytes,
            held_bytes,
            uploaded_bytes: uploaded,
            down_bps,
            up_bps,
            peers_live,
            peers_seen: Some(peers_seen),
            seeds_live,
            web_seeds: u32::try_from(h.web_seeds().len()).unwrap_or(u32::MAX),
            eta_secs,
            ratio,
            seeding_secs: (m.seeding_ms / 1000) as i64,
            added_at: m.added_at,
            output_folder: h.output_folder().to_string_lossy().into_owned(),
            error,
            down_limit_bps,
            up_limit_bps,
            move_progress: moving.map(|e| e.progress.fraction()),
            health: m.health.clone(),
            old_folder: old_folder_of(m),
            included_bytes: if exact.is_some() { total_bytes } else { included_bytes(h) },
            main_file: main_file(h),
            resolving_secs: None,
            stalled_secs: m.stalled_since_ms.map(|since| resolving_secs(since, now_ms())),
            allowed_anyway: m.allowed_anyway,
            active_secs: m.timing.active_secs(),
            finished_at: m.timing.finished_at,
            session_bytes: m.timing.session_bytes,
            bytes_wifi: m.timing.bytes_wifi,
            bytes_mobile: m.timing.bytes_mobile,
            sorted_into: m.sorted_into.clone(),
            sort_fallback: m.sort_fallback,
        }
    }

    /// The stored per-torrent limits as `(down, up)`; `(0, 0)` when there are none.
    fn limit_pair(&self, id: &str) -> (u64, u64) {
        match self.limits.lock().get(id) {
            Some(l) => (l.down_bps, l.up_bps),
            None => (0, 0),
        }
    }

    /// A torrent that is mid-move and has no librqbit handle for a moment (between forget and re-add).
    fn moving_snapshot(&self, id: &str, m: &TorrentMeta, e: &MoveEntry) -> Snapshot {
        let (down_limit_bps, up_limit_bps) = self.limit_pair(id);
        Snapshot {
            id: id.to_string(),
            name: e.name.clone(),
            state: TorrentState::Moving,
            paused_by: m.paused_by.clone(),
            finished: e.finished,
            progress_bytes: e.progress_bytes,
            total_bytes: e.total_bytes,
            held_bytes: e.progress_bytes,
            uploaded_bytes: m.uploaded_base.saturating_add(m.last_uploaded_seen),
            down_bps: 0,
            up_bps: 0,
            peers_live: 0,
            peers_seen: Some(0),
            seeds_live: None,
            web_seeds: 0,
            eta_secs: -1,
            ratio: if e.progress_bytes == 0 {
                0.0
            } else {
                m.uploaded_base.saturating_add(m.last_uploaded_seen) as f64 / e.progress_bytes as f64
            },
            seeding_secs: (m.seeding_ms / 1000) as i64,
            added_at: m.added_at,
            output_folder: e.folder.clone(),
            error: None,
            down_limit_bps,
            up_limit_bps,
            move_progress: Some(e.progress.fraction()),
            health: m.health.clone(),
            old_folder: old_folder_of(m),
            included_bytes: e.total_bytes,
            main_file: None,
            resolving_secs: None,
            stalled_secs: None,
            allowed_anyway: m.allowed_anyway,
            active_secs: m.timing.active_secs(),
            finished_at: m.timing.finished_at,
            session_bytes: m.timing.session_bytes,
            bytes_wifi: m.timing.bytes_wifi,
            bytes_mobile: m.timing.bytes_mobile,
            sorted_into: m.sorted_into.clone(),
            sort_fallback: m.sort_fallback,
        }
    }

    fn pending_snapshot(&self, id: &str, m: &TorrentMeta, p: &PendingAdd) -> Snapshot {
        let (down_limit_bps, up_limit_bps) = self.limit_pair(id);
        // A magnet that gave up shows as PAUSED with `no_peers`, one the user paused as PAUSED with `user`,
        // and one that still looks as INITIALIZING.
        let (state, paused_by, resolving) = pending_view(
            m.health.as_deref(),
            m.paused_by.as_deref(),
            p.error.is_some(),
            m.resolving_since_ms,
            now_ms(),
        );
        Snapshot {
            id: id.to_string(),
            name: p
                .name
                .clone()
                .unwrap_or_else(|| "Getting torrent info".to_string()),
            state,
            paused_by,
            finished: false,
            progress_bytes: 0,
            total_bytes: p.total_bytes,
            held_bytes: 0,
            uploaded_bytes: 0,
            down_bps: 0,
            up_bps: 0,
            peers_live: 0,
            // Counted by the lookup `run_pending` registers for a magnet. No lookup, no number.
            peers_seen: self.resolves.snapshot(id).map(|a| a.peers_found),
            seeds_live: None,
            web_seeds: 0,
            eta_secs: -1,
            ratio: 0.0,
            seeding_secs: 0,
            added_at: m.added_at,
            output_folder: p
                .output_folder
                .clone()
                .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned()),
            error: p.error.clone(),
            down_limit_bps,
            up_limit_bps,
            move_progress: None,
            health: m.health.clone(),
            old_folder: old_folder_of(m),
            included_bytes: 0,
            main_file: None,
            resolving_secs: resolving,
            stalled_secs: None,
            allowed_anyway: false,
            active_secs: m.timing.active_secs(),
            finished_at: m.timing.finished_at,
            session_bytes: m.timing.session_bytes,
            bytes_wifi: m.timing.bytes_wifi,
            bytes_mobile: m.timing.bytes_mobile,
            sorted_into: m.sorted_into.clone(),
            sort_fallback: m.sort_fallback,
        }
    }

    pub fn list(&self) -> Result<serde_json::Value, EngineError> {
        // The debrid part first, with no engine lock held: a hand-over to the torrent engine holds the job store while
        // it waits for `meta`, so reading the jobs under `meta` would deadlock against it.
        let debrid_jobs = self.debrid.snapshots(debrid_now_ms());
        let debrid_accounts = self.debrid.account_states();
        let handles = self.handles();
        let meta = self.meta.lock();
        let now = now_secs();
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Snapshot> = Vec::with_capacity(handles.len());
        for h in &handles {
            let id = h.info_hash().as_string();
            let stats = h.stats();
            let m = meta
                .get(&id)
                .cloned()
                .unwrap_or_else(|| default_meta(h, now));
            out.push(self.snapshot(&id, h, &m, &stats));
            seen.insert(id);
        }
        for (id, m) in meta.data.torrents.iter() {
            if seen.contains(id) {
                continue;
            }
            if let Some(p) = &m.pending {
                out.push(self.pending_snapshot(id, m, p));
            }
        }
        // A torrent between forget and re-add has no handle for a moment; keep showing it.
        let moving: Vec<(String, Arc<MoveEntry>)> = self
            .moves
            .lock()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (id, e) in moving {
            if seen.contains(&id) {
                continue;
            }
            if let Some(m) = meta.get(&id) {
                out.push(self.moving_snapshot(&id, m, &e));
            }
        }
        out.sort_by(|a, b| a.added_at.cmp(&b.added_at).then_with(|| a.id.cmp(&b.id)));
        Ok(serde_json::json!({
            "torrents": out,
            "streaming": stream_active(),
            "downloads": self.downloads.snapshots(),
            "debrid_jobs": debrid_jobs,
            "debrid_accounts": debrid_accounts,
        }))
    }

    pub fn detail(&self, id: &str) -> Result<Detail, EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        let h = match self.find(hash) {
            Some(h) => h,
            None => {
                let meta = self.meta.lock();
                let m = meta.get(&id).ok_or_else(EngineError::not_found)?;
                let moving = self.moves.lock().get(&id).cloned();
                if let Some(e) = moving {
                    return Ok(Detail {
                        snapshot: self.moving_snapshot(&id, m, &e),
                        files: vec![],
                        peers: vec![],
                        trackers: vec![],
                        piece_count: 0,
                        piece_length: 0,
                    });
                }
                let p = m.pending.as_ref().ok_or_else(EngineError::not_found)?;
                return Ok(Detail {
                    snapshot: self.pending_snapshot(&id, m, p),
                    files: vec![],
                    peers: vec![],
                    trackers: vec![],
                    piece_count: 0,
                    piece_length: 0,
                });
            }
        };
        let stats = h.stats();
        let m = self
            .meta
            .lock()
            .get(&id)
            .cloned()
            .unwrap_or_else(|| default_meta(&h, now_secs()));
        let snapshot = self.snapshot(&id, &h, &m, &stats);

        let only = h.only_files();
        let first: Vec<u32> = self
            .priorities
            .lock()
            .get(&id)
            .map(|f| f.to_vec())
            .unwrap_or_default();
        // The piece bitfield, for stream readiness. Empty while the torrent is still checking.
        let have_raw: Vec<u8> = self
            .api
            .api_dump_haves(TorrentIdOrHash::Hash(hash))
            .map(|(bf, _)| bf.as_raw_slice().to_vec())
            .unwrap_or_default();
        let detail_folder = h.output_folder().to_path_buf();
        let files: Vec<FileDetail> = h
            .with_metadata(|md| {
                let piece_length = md.lengths().default_piece_length() as u64;
                md.file_infos
                    .iter()
                    .enumerate()
                    .filter(|(_, fi)| !fi.attrs.padding)
                    .map(|(i, fi)| {
                        let included = only.as_ref().map(|o| o.contains(&i)).unwrap_or(true);
                        let ready = file_readiness(fi.offset_in_torrent, fi.len, piece_length, |p| {
                            have_piece(&have_raw, p)
                        });
                        FileDetail {
                            index: i as u32,
                            path: fi.relative_filename.to_string_lossy().into_owned(),
                            length: fi.len,
                            progress_bytes: stats.file_progress.get(i).copied().unwrap_or(0),
                            // Only skipped files are looked up: they can still hold preallocated or
                            // partial data that Remove deletes.
                            on_disk_bytes: if included {
                                0
                            } else {
                                match stat_path(&detail_folder.join(&fi.relative_filename)) {
                                    OnDisk::Present(s) => s.size,
                                    _ => 0,
                                }
                            },
                            included,
                            priority: priority_of_file(i as u32, included, &first),
                            stream_ready_bytes: ready.stream_ready_bytes,
                            tail_ready: ready.tail_ready,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (piece_count, piece_length) = h
            .with_metadata(|md| {
                (
                    md.lengths().total_pieces(),
                    md.lengths().default_piece_length() as u32,
                )
            })
            .unwrap_or((0, 0));

        let trackers: Vec<TrackerDetail> = h
            .trackers()
            .into_iter()
            .map(|url| TrackerDetail {
                url,
                // librqbit does not expose per-tracker status.
                status: "unknown".to_string(),
                message: None,
            })
            .collect();

        let mut peers: Vec<PeerDetail> = Vec::new();
        if let Ok(ps) = self
            .api
            .api_peer_stats(TorrentIdOrHash::Hash(hash), Default::default())
        {
            let now = Instant::now();
            let mut cache = self.peer_cache.lock();
            let prefix = format!("{id}|");
            let previous: HashMap<String, (u64, u64, Instant)> = cache
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            cache.retain(|k, _| !k.starts_with(&prefix));
            for (addr, p) in ps.peers.iter() {
                let key = format!("{prefix}{addr}");
                let fetched = p.counters.fetched_bytes;
                let uploaded = p.counters.uploaded_bytes;
                let (down_bps, up_bps) = rates_since(previous.get(&key), now, fetched, uploaded);
                cache.insert(key, (fetched, uploaded, now));
                peers.push(PeerDetail {
                    addr: addr.to_string(),
                    client: p
                        .client_name
                        .clone()
                        .unwrap_or_else(|| "Unknown".to_string()),
                    down_bps,
                    up_bps,
                    // librqbit does not expose a peer's progress.
                    progress: 0.0,
                });
            }
            // Web seeds are not librqbit peers: one row per configured web seed.
            for w in h.web_seeds() {
                let key = format!("{prefix}ws|{}", w.url);
                let fetched = w.downloaded_bytes;
                let (down_bps, _) = rates_since(previous.get(&key), now, fetched, 0);
                cache.insert(key, (fetched, 0, now));
                peers.push(PeerDetail {
                    addr: web_seed_host(&w.url),
                    client: "Web seed".to_string(),
                    down_bps,
                    up_bps: 0,
                    progress: 0.0,
                });
            }
            peers.sort_by(|a, b| b.down_bps.cmp(&a.down_bps).then_with(|| a.addr.cmp(&b.addr)));
            peers.truncate(100);
        }

        Ok(Detail {
            snapshot,
            files,
            peers,
            trackers,
            piece_count,
            piece_length,
        })
    }

    /// Fills the 16x16 grid. Returns false when the torrent does not exist.
    pub fn piece_bitfield(&self, id: &str, out: &mut [u8; MATRIX_SIZE]) -> bool {
        let (_, hash) = match Self::parse_id(id) {
            Ok(x) => x,
            Err(_) => return false,
        };
        if self.find(hash).is_none() {
            return false;
        }
        match self.api.api_dump_haves(TorrentIdOrHash::Hash(hash)) {
            Ok((bf, total)) => downsample_bitfield(bf.as_raw_slice(), total as usize, out),
            // Still checking files: nothing is verified yet.
            Err(_) => out.fill(0),
        }
        true
    }

    pub fn stream_url(&self, id: &str, file_index: i32) -> Result<serde_json::Value, EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        let idx = usize::try_from(file_index).map_err(|_| EngineError::not_found())?;
        // (is a padding file, MIME type from the extension); None when the index is out of range.
        let file: Option<(bool, &'static str)> = h
            .with_metadata(|m| {
                m.file_infos.get(idx).map(|fi| {
                    (
                        fi.attrs.padding,
                        fi.relative_filename
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(mime_for_extension)
                            .unwrap_or("application/octet-stream"),
                    )
                })
            })
            .map_err(|_| EngineError::not_found())?;
        let (padding, mime) = file.ok_or_else(EngineError::not_found)?;
        let included = h.only_files().map(|o| o.contains(&idx)).unwrap_or(true);
        if padding || !included {
            return Err(EngineError::new(
                ErrorCode::Unsupported,
                "This file is skipped. Include it to play it.",
            ));
        }
        Ok(serde_json::json!({ "url": self.stream.url(&id, idx as u32), "mime": mime }))
    }

    // ---- adding ---------------------------------------------------------------------------------

    async fn resolve_source(
        &self,
        src: &Source,
        raw: &str,
        limit: Option<Duration>,
    ) -> Result<Resolved, EngineError> {
        check_supported(src)?;
        let add = match src {
            Source::Magnet(_) | Source::Url(_) => AddTorrent::from_url(raw.trim().to_string()),
            Source::File(path) => {
                let bytes = std::fs::read(path).map_err(|e| match e.kind() {
                    std::io::ErrorKind::PermissionDenied => EngineError::new(
                        ErrorCode::Permission,
                        "Maglev can't open that file. Check the file permission.",
                    ),
                    _ => EngineError::new(
                        ErrorCode::InvalidSource,
                        "Couldn't open that .torrent file",
                    ),
                })?;
                AddTorrent::from_bytes(bytes)
            }
        };
        let opts = AddTorrentOptions {
            list_only: true,
            ..Default::default()
        };
        let fut = self.session.add_torrent(add, Some(opts));
        let res = match limit {
            Some(d) => tokio::time::timeout(d, fut).await.map_err(|_| {
                EngineError::new(
                    ErrorCode::MetadataTimeout,
                    "Couldn't find this torrent's info in time",
                )
            })?,
            None => fut.await,
        };
        match res {
            Ok(AddTorrentResponse::ListOnly(r)) => {
                let name = r
                    .info
                    .name()
                    .map(|n| n.into_owned())
                    .unwrap_or_else(|| "Unnamed torrent".to_string());
                let mut files = Vec::new();
                let mut count = 0usize;
                for (i, d) in r.info.iter_file_details().enumerate() {
                    count += 1;
                    if d.attrs().padding {
                        continue;
                    }
                    files.push(FileEntry {
                        index: i as u32,
                        path: d.filename.to_string(),
                        length: d.len,
                    });
                }
                Ok(Resolved {
                    info_hash: r.info_hash.as_string(),
                    name,
                    file_count: count,
                    total_bytes: r.info.lengths().total_length(),
                    files,
                    torrent_bytes: r.torrent_bytes,
                })
            }
            Ok(_) => Err(EngineError::internal("Unexpected answer while reading the torrent")),
            Err(e) => Err(classify_add_error(&format!("{e:#}"))),
        }
    }

    /// Registers a magnet resolve and starts the side task that counts unique DHT peer addresses.
    fn begin_resolve(&self, info_hash: &str) -> Result<ResolveGuard, EngineError> {
        let hash = Id20::from_str(info_hash)
            .map_err(|_| EngineError::new(ErrorCode::InvalidSource, "This magnet link has an info hash that isn't valid"))?;
        let dht_on = self.session.get_dht().is_some();
        let started = self.resolves.begin(info_hash, dht_on);
        let task = if dht_on {
            let registry = self.resolves.clone();
            let session = self.session.clone();
            let key = info_hash.to_string();
            let generation = started.generation;
            Some(self.handle.spawn(async move {
                // Same call librqbit makes for a magnet (session.rs make_peer_rx): a stream of SocketAddr.
                let stream = session
                    .get_dht()
                    .map(|dht| dht.get_peers(hash, None));
                if let Some(mut stream) = stream {
                    while let Some(addr) = stream.next().await {
                        registry.record_peer(&key, generation, addr);
                    }
                }
            }))
        } else {
            None
        };
        Ok(ResolveGuard {
            registry: self.resolves.clone(),
            key: info_hash.to_string(),
            generation: started.generation,
            cancel: started.cancel,
            task,
        })
    }

    pub fn resolve_metadata(&self, source: &str, timeout_ms: i64) -> Result<Metadata, EngineError> {
        let src = parse_source(source)?;
        let limit = Duration::from_millis(timeout_ms.clamp(1_000, 600_000) as u64);
        // Only magnets have activity to report and can be cancelled.
        let guard = match &src {
            Source::Magnet(m) => Some(self.begin_resolve(&m.info_hash)?),
            _ => None,
        };
        let cancel = guard.as_ref().map(|g| g.cancel.clone());
        let resolving = self.resolve_source(&src, source, Some(limit));
        // The inner timeout produces METADATA_TIMEOUT; the outer one is only a safety net.
        let r = self.run(limit + Duration::from_secs(5), async move {
            match cancel {
                Some(c) => tokio::select! {
                    r = resolving => r,
                    _ = c.notified() => Err(EngineError::new(
                        ErrorCode::Cancelled,
                        "Cancelled",
                    )),
                },
                None => resolving.await,
            }
        })??;
        drop(guard);
        Ok(Metadata {
            info_hash: r.info_hash,
            name: r.name,
            total_bytes: r.total_bytes,
            files: r.files,
        })
    }

    /// Peers found so far for a magnet that is resolving right now.
    pub fn resolve_activity(&self, info_hash: &str) -> Result<ActivitySnapshot, EngineError> {
        let (id, _) = Self::parse_id(info_hash)?;
        self.resolves.snapshot(&id).ok_or_else(EngineError::not_found)
    }

    /// Stops a running magnet resolve. `nativeResolveMetadata` then answers `CANCELLED`.
    pub fn cancel_resolve(&self, info_hash: &str) -> Result<(), EngineError> {
        let (id, _) = Self::parse_id(info_hash)?;
        if self.resolves.cancel(&id) {
            Ok(())
        } else {
            Err(EngineError::not_found())
        }
    }

    /// Adds a resolved torrent to the session, or holds it for the user's folder choice (see `hold_for_choice`).
    async fn add_resolved(&self, r: &Resolved, opts: &AddOptions) -> Result<AddOutcome, EngineError> {
        // Per-file choices replace `only_files` when both are given.
        let planned: Option<PriorityPlan> = match &opts.file_priorities {
            Some(entries) => {
                let valid: Vec<usize> = r.files.iter().map(|f| f.index as usize).collect();
                Some(plan_priorities(entries, &valid, r.file_count)?)
            }
            None => None,
        };
        let only_files: Option<Vec<usize>> = match &planned {
            Some(p) => Some(p.included.iter().copied().collect()),
            None => opts
                .only_files
                .as_ref()
                .map(|v| v.iter().map(|i| *i as usize).collect()),
        };
        let sort_cfg = self.config.lock().sort_by_type.clone();
        // A folder the user picked for a held torrent is used as it is: no type folder, no `<name>` subfolder.
        let should_sort = !opts.folder_exact && opts.sort.unwrap_or(sort_cfg.enabled);
        // Names frozen at Add win over the current config, so a rename in between changes nothing.
        let sort_folders = opts.sort_folders.clone().unwrap_or_else(|| sort_cfg.folders.clone());
        let explicit_root = opts.output_folder.as_deref().map(str::trim).filter(|f| !f.is_empty());
        let (base_dir, sorted_into, sort_fallback) = if should_sort {
            let root = explicit_root.map(PathBuf::from).unwrap_or_else(|| self.default_dir.clone());
            let included_files: Vec<crate::sort::PreviewFile> = r
                .files
                .iter()
                .filter(|f| {
                    only_files
                        .as_ref()
                        .map(|inc| inc.contains(&(f.index as usize)))
                        .unwrap_or(true)
                })
                .map(|f| crate::sort::PreviewFile {
                    name: f.path.clone(),
                    size: f.length,
                })
                .collect();
            let chosen_type = pick_type_folder(&sort_folders, opts.category.as_deref(), &included_files);
            match chosen_type {
                Some(ref folder_name) => {
                    let (dir, into, fb) = crate::relocate::resolve_type_subfolder(&root, folder_name)
                        .map_err(|e| {
                            let (code, msg) = classify_runtime_error(&format!("{e:#}"));
                            EngineError::new(code, msg)
                        })?;
                    (Some(dir), into, fb)
                }
                None => (explicit_root.map(PathBuf::from), None, false),
            }
        } else {
            (explicit_root.map(PathBuf::from), None, false)
        };
        let output_folder = match base_dir {
            Some(base) => {
                let dir = match subfolder_for(&r.name, r.file_count) {
                    Some(s) if !opts.folder_exact => base.join(s),
                    _ => base,
                };
                // Files left by an earlier install belong to another UID (Android 11+) and can't be opened
                // for writing. The torrent waits for the user's choice; it never moves to another folder or
                // starts over on its own. Skipped files are never opened, so they don't count.
                let rel: Vec<String> = r
                    .files
                    .iter()
                    .filter(|f| only_files.as_ref().is_none_or(|o| o.contains(&(f.index as usize))))
                    .map(|f| f.path.clone())
                    .collect();
                if foreign_file_in(&dir, &rel, &can_open_for_write) {
                    self.hold_for_choice(r, opts, &dir, sorted_into, sort_fallback)?;
                    return Ok(AddOutcome::Held);
                }
                Some(dir.to_string_lossy().into_owned())
            }
            None => None,
        };
        let add_opts = AddTorrentOptions {
            // Always added paused; the planner starts it when a slot is free.
            paused: true,
            // Reuse files that are already on disk instead of failing.
            overwrite: true,
            only_files,
            output_folder,
            ..Default::default()
        };
        match self
            .session
            .add_torrent(AddTorrent::from_bytes(r.torrent_bytes.clone()), Some(add_opts))
            .await
        {
            Ok(AddTorrentResponse::Added(_, handle)) => {
                if let Some(p) = planned {
                    handle.set_file_priority_order(p.order);
                    self.remember_first_files(&r.info_hash, p.first);
                }
                if opts.down_limit_bps.is_some() || opts.up_limit_bps.is_some() {
                    self.remember_limits(
                        &r.info_hash,
                        TorrentLimits::new(
                            opts.down_limit_bps.unwrap_or(0),
                            opts.up_limit_bps.unwrap_or(0),
                        ),
                    );
                }
                // Covers limits given with the add and limits stored while a magnet was still resolving.
                self.apply_saved_limits(&r.info_hash, &handle);
                Ok(AddOutcome::Added { sorted_into, sort_fallback })
            }
            Ok(AddTorrentResponse::AlreadyManaged(_, _)) => {
                Err(EngineError::duplicate(r.info_hash.clone()))
            }
            Ok(AddTorrentResponse::ListOnly(_)) => {
                Err(EngineError::internal("Unexpected answer while adding the torrent"))
            }
            Err(e) => Err(classify_add_error(&format!("{e:#}"))),
        }
    }

    /// Keeps a torrent out of the session until the user chooses a folder, because `dir` holds its files
    /// from an earlier install. Its `.torrent` is saved under `<sessionDir>/held/` and its record becomes a
    /// pending entry tagged `files_foreign`, stopped. Nothing in `dir` is opened, created or moved.
    /// The type folder it was sorted into is recorded now, because the add that follows the user's choice
    /// uses the folder as it is and doesn't sort again; the copy to a picked storage folder still needs it.
    /// Lock order: the meta lock only, released before `save_meta` writes the file.
    fn hold_for_choice(
        &self,
        r: &Resolved,
        opts: &AddOptions,
        dir: &Path,
        sorted_into: Option<String>,
        sort_fallback: bool,
    ) -> Result<(), EngineError> {
        let id = r.info_hash.to_ascii_lowercase();
        let path = held_torrent_path(&self.session_dir, &id);
        write_atomic(&path, &r.torrent_bytes)
            .map_err(|_| EngineError::internal("Maglev couldn't save this torrent. Try again."))?;
        let pending = PendingAdd {
            source: path.to_string_lossy().into_owned(),
            name: Some(r.name.clone()),
            only_files: opts.only_files.clone(),
            output_folder: Some(dir.to_string_lossy().into_owned()),
            sequential: opts.sequential,
            file_priorities: opts.file_priorities.clone(),
            error: None,
            // The folder is already decided (type folder included); sorting again would change it.
            sort: Some(false),
            category: None,
            sort_folders: None,
            folder_exact: true,
            total_bytes: r.total_bytes,
        };
        {
            let mut meta = self.meta.lock();
            if !meta.contains(&id) {
                meta.insert(&id, TorrentMeta { added_at: now_secs(), timing: Timing::new(), ..Default::default() });
            }
            meta.update(&id, |m| {
                m.pending = Some(pending);
                m.health = Some(HEALTH_FILES_FOREIGN.to_string());
                m.paused_by = Some(HEALTH_FILES_FOREIGN.to_string());
                m.queued = false;
                m.resolving_since_ms = None;
                m.sorted_into = sorted_into;
                m.sort_fallback = sort_fallback;
            });
        }
        if opts.down_limit_bps.is_some() || opts.up_limit_bps.is_some() {
            self.remember_limits(
                &id,
                TorrentLimits::new(opts.down_limit_bps.unwrap_or(0), opts.up_limit_bps.unwrap_or(0)),
            );
        }
        self.save_meta();
        Ok(())
    }

    pub(crate) fn is_known(&self, id: &str, hash: Id20) -> bool {
        self.find(hash).is_some() || self.meta.lock().contains(id)
    }

    /// Add from the app. A torrent a debrid job already fetches is refused: two copies of the same download would
    /// fight for the same files.
    pub fn add_torrent(
        self: &Arc<Self>,
        source: &str,
        options_json: &str,
    ) -> Result<AddResult, EngineError> {
        crate::debrid::host::refuse_if_debrid_owns(&self.debrid, source)?;
        self.add_torrent_with(source, options_json, true)
    }

    /// The add itself, without the debrid check: "Download with Maglev instead" hands a job's own torrent over while
    /// that job still holds the hash.
    pub(crate) fn add_torrent_unchecked(
        self: &Arc<Self>,
        source: &str,
        options_json: &str,
    ) -> Result<AddResult, EngineError> {
        self.add_torrent_with(source, options_json, false)
    }

    /// `check_debrid`: a .torrent file or web address shows its hash only once read, so the debrid check for those
    /// runs here, after the metainfo is parsed (a magnet's hash was checked before).
    fn add_torrent_with(
        self: &Arc<Self>,
        source: &str,
        options_json: &str,
        check_debrid: bool,
    ) -> Result<AddResult, EngineError> {
        let mut opts: AddOptions = if options_json.trim().is_empty() || options_json.trim() == "null" {
            AddOptions::default()
        } else {
            serde_json::from_str(options_json)
                .map_err(|_| EngineError::internal("The download options couldn't be read"))?
        };
        if opts.sort.is_none() {
            opts.sort = Some(self.config.lock().sort_by_type.enabled);
        }
        let src = parse_source(source)?;
        let now = now_secs();

        let initial_meta = |pending: Option<PendingAdd>| TorrentMeta {
            // A magnet starts its metadata lookup now.
            resolving_since_ms: pending.as_ref().map(|_| now_ms()),
            added_at: now,
            paused_by: if opts.paused {
                Some(PAUSED_BY_USER.to_string())
            } else {
                None
            },
            queued: !opts.paused,
            sequential: opts.sequential,
            pending,
            timing: Timing::new(),
            ..Default::default()
        };

        match &src {
            Source::Magnet(m) => {
                let (id, hash) = Self::parse_id(&m.info_hash)?;
                if self.is_known(&id, hash) {
                    let merged = self.merge_duplicate_trackers(&id, &m.trackers);
                    return Err(EngineError::duplicate_merged(id, merged));
                }
                let pending = PendingAdd {
                    source: source.trim().to_string(),
                    name: m.name.clone(),
                    only_files: opts.only_files.clone(),
                    output_folder: opts.output_folder.clone(),
                    sequential: opts.sequential,
                    file_priorities: opts.file_priorities.clone(),
                    error: None,
                    sort: opts.sort,
                    category: opts.category.clone(),
                    sort_folders: (opts.sort == Some(true))
                        .then(|| self.config.lock().sort_by_type.folders.clone()),
                    folder_exact: false,
                    total_bytes: 0,
                };
                self.meta.lock().insert(&id, initial_meta(Some(pending.clone())));
                self.save_meta();
                if opts.down_limit_bps.is_some() || opts.up_limit_bps.is_some() {
                    self.remember_limits(
                        &id,
                        TorrentLimits::new(
                            opts.down_limit_bps.unwrap_or(0),
                            opts.up_limit_bps.unwrap_or(0),
                        ),
                    );
                }
                self.spawn_pending(id.clone(), pending);
                Ok(AddResult {
                    info_hash: id.clone(),
                    id,
                    needs_choice: None,
                })
            }
            Source::Url(_) | Source::File(_) => {
                let resolved = self.run(
                    Duration::from_secs(50),
                    self.resolve_source(&src, source, Some(Duration::from_secs(45))),
                )??;
                let (id, hash) = Self::parse_id(&resolved.info_hash)?;
                if check_debrid && self.debrid.has_hash(&id) {
                    return Err(EngineError::duplicate_in_debrid(id));
                }
                if self.is_known(&id, hash) {
                    let urls = announce_urls_from_torrent(&resolved.torrent_bytes);
                    let merged = self.merge_duplicate_trackers(&id, &urls);
                    return Err(EngineError::duplicate_merged(id, merged));
                }
                self.meta.lock().insert(&id, initial_meta(None));
                self.save_meta();
                let added = self
                    .run(Duration::from_secs(60), self.add_resolved(&resolved, &opts))
                    .and_then(|r| r);
                let held = match added {
                    Ok(AddOutcome::Added { sorted_into, sort_fallback }) => {
                        self.meta.lock().update(&id, |m| {
                            m.sorted_into = sorted_into;
                            m.sort_fallback = sort_fallback;
                        });
                        self.save_meta();
                        false
                    }
                    Ok(AddOutcome::Held) => true,
                    Err(e) => {
                        self.meta.lock().remove(&id);
                        self.save_meta();
                        return Err(e);
                    }
                };
                let _ = self.run(OP_TIMEOUT, self.tick_soon());
                Ok(AddResult {
                    info_hash: id.clone(),
                    id,
                    needs_choice: held.then(|| HEALTH_FILES_FOREIGN.to_string()),
                })
            }
        }
    }

    /// The task is spawned and registered under the `pending_tasks` lock, so `delete` either finds it and
    /// aborts it or ran before it and removed the record, which `run_pending` checks for. The task's own
    /// clean-up waits for the same lock, so it can't run before the registration it undoes.
    fn spawn_pending(self: &Arc<Self>, id: String, pending: PendingAdd) {
        let me = self.clone();
        let task_id = id.clone();
        let mut tasks = self.pending_tasks.lock();
        let jh = self.handle.spawn(async move {
            me.run_pending(id, pending).await;
        });
        tasks.insert(task_id, jh);
    }

    /// True while the record still waits for this very add: removed (the user deleted it) or given another
    /// source or folder means this run is stale and must not add anything.
    fn pending_still_wanted(&self, id: &str, pending: &PendingAdd) -> bool {
        self.meta.lock().get(id).and_then(|m| m.pending.as_ref()).is_some_and(|p| {
            p.source == pending.source
                && p.output_folder == pending.output_folder
                && p.folder_exact == pending.folder_exact
        })
    }

    async fn run_pending(self: Arc<Self>, id: String, pending: PendingAdd) {
        let outcome: Result<AddOutcome, EngineError> = async {
            let src = parse_source(&pending.source)?;
            // Counts the peers the DHT returns, so the pending row can say how many it has found.
            // Dropped when the lookup ends or the task is aborted. Keyed by the pending id (the normalised hex
            // hash), which is what the pending row looks the count up by; a base32 magnet's own hash differs.
            let _lookup = match &src {
                Source::Magnet(_) => Some(self.begin_resolve(&id)?),
                _ => None,
            };
            // No time limit: DHT and trackers keep looking until the user deletes the entry.
            let resolved = self.resolve_source(&src, &pending.source, None).await?;
            let opts = AddOptions {
                only_files: pending.only_files.clone(),
                paused: false,
                output_folder: pending.output_folder.clone(),
                sequential: pending.sequential,
                file_priorities: pending.file_priorities.clone(),
                // Limits for a magnet were saved to the sidecar when it was added.
                down_limit_bps: None,
                up_limit_bps: None,
                sort: pending.sort,
                category: pending.category.clone(),
                sort_folders: pending.sort_folders.clone(),
                folder_exact: pending.folder_exact,
            };
            // Removed, or answered differently, while the metadata was being read: add nothing.
            if !self.pending_still_wanted(&id, &pending) {
                return Err(EngineError::not_found());
            }
            self.add_resolved(&resolved, &opts).await
        }
        .await;
        let mut held_copy: Option<PathBuf> = None;
        {
            let mut meta = self.meta.lock();
            match outcome {
                // Held for the user's folder choice: `hold_for_choice` already wrote the record.
                Ok(AddOutcome::Held) => {}
                Ok(AddOutcome::Added { sorted_into, sort_fallback }) => {
                    meta.update(&id, |m| {
                        m.pending = None;
                        m.resolving_since_ms = None;
                        m.health = None;
                        // A folder the user picked for a held torrent isn't sorted again; the type folder
                        // recorded when it was held stays, so the copy to a storage folder still uses it.
                        if !pending.folder_exact {
                            m.sorted_into = sorted_into;
                            m.sort_fallback = sort_fallback;
                        }
                    });
                    // A torrent that was held is in the session now; its saved copy is no longer needed.
                    let held = held_torrent_path(&self.session_dir, &id);
                    if Path::new(&pending.source) == held.as_path() {
                        held_copy = Some(held);
                    }
                }
                Err(e) if e.code == ErrorCode::Duplicate => {
                    meta.update(&id, |m| {
                        m.pending = None;
                        m.resolving_since_ms = None;
                    });
                }
                Err(e) => {
                    meta.update(&id, |m| {
                        // Only the add this run was for gets its error; a stale run leaves the record alone.
                        let same = |p: &PendingAdd| p.source == pending.source && p.output_folder == pending.output_folder;
                        if let Some(p) = m.pending.as_mut().filter(|p| same(p)) {
                            p.error = Some(ErrorInfo {
                                code: e.code,
                                message: e.message.clone(),
                            });
                        }
                    });
                }
            }
        }
        // File work only once the meta lock is released.
        if let Some(held) = held_copy {
            let _ = std::fs::remove_file(&held);
        }
        self.save_meta();
        // Only this task's own entry: a folder answer may already have started the next add under this id.
        let me = tokio::task::try_id();
        let mut tasks = self.pending_tasks.lock();
        if tasks.get(&id).is_some_and(|t| Some(t.id()) == me) {
            tasks.remove(&id);
        }
    }

    fn resume_pending_adds(self: &Arc<Self>) {
        let todo: Vec<(String, PendingAdd)> = {
            let meta = self.meta.lock();
            meta.data
                .torrents
                .iter()
                .filter_map(|(id, m)| m.pending.clone().map(|p| (id.clone(), p)))
                .collect()
        };
        for (id, mut p) in todo {
            let in_session = Self::parse_id(&id)
                .ok()
                .and_then(|(_, h)| self.find(h))
                .is_some();
            if in_session {
                self.meta.lock().update(&id, |m| {
                    m.pending = None;
                    m.resolving_since_ms = None;
                });
                continue;
            }
            // Held for the user's folder choice: it waits, untouched, until the user answers.
            let held = self
                .meta
                .lock()
                .get(&id)
                .map(|m| m.health.as_deref() == Some(HEALTH_FILES_FOREIGN))
                .unwrap_or(false);
            if held {
                continue;
            }
            p.error = None;
            // The lookup starts over, so its clock does too. A magnet that had given up (`no_peers`)
            // stays quiet until the user or the hourly retry asks again.
            let given_up = self
                .meta
                .lock()
                .get(&id)
                .map(|m| m.health.as_deref() == Some(HEALTH_NO_PEERS))
                .unwrap_or(false);
            // A restart inside the ten minute window keeps the clock; otherwise a magnet on a phone whose
            // engine restarts every few minutes would never reach `no_peers`.
            let timeout_secs = self.config.lock().peer_timeout_secs;
            self.meta.lock().update(&id, |m| {
                m.pending = Some(p.clone());
                if !given_up {
                    m.resolving_since_ms = Some(carry_resolving_since(
                        m.resolving_since_ms,
                        now_ms(),
                        peer_timeout_ms(timeout_secs),
                    ));
                }
            });
            if !given_up {
                self.spawn_pending(id, p);
            }
        }
    }

    // ---- user actions ---------------------------------------------------------------------------

    pub fn pause(&self, id: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash);
        {
            let mut meta = self.meta.lock();
            if let Some(hh) = &h {
                if !meta.contains(&id) {
                    meta.insert(&id, default_meta(hh, now_secs()));
                }
            }
            let found = meta
                .update(&id, |m| {
                    // A torrent held for the user's folder choice is already stopped, and its tag is what
                    // lets Pick a folder start it. Marking it user-paused would leave it stopped after that.
                    let held = m.health.as_deref() == Some(HEALTH_FILES_FOREIGN) && m.pending.is_some();
                    if !held {
                        m.paused_by = Some(PAUSED_BY_USER.to_string());
                    }
                    m.queued = false;
                    // A pause by the user ends "Resume anyway".
                    m.allowed_anyway = false;
                    m.allowed_anyway_seeding = false;
                    m.user_gen = m.user_gen.wrapping_add(1);
                })
                .is_some();
            if !found {
                return Err(EngineError::not_found());
            }
        }
        self.save_meta();
        if let Some(h) = h {
            self.run(OP_TIMEOUT, self.ensure_paused(&h))?;
        }
        Ok(())
    }

    pub fn resume(&self, id: &str) -> Result<(), EngineError> {
        self.resume_with(id, false)
    }

    /// "Resume anyway": resume, and exempt the torrent from the rule tags until it finishes,
    /// is removed or the user pauses it.
    pub fn resume_anyway(&self, id: &str) -> Result<(), EngineError> {
        self.resume_with(id, true)
    }

    fn resume_with(&self, id: &str, allow: bool) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash);
        // A torrent in librqbit's error state is restarted below. Hold the tick lock from clearing
        // its health until the restart: a tick in between still sees the disk-full error, tags it
        // storage_full again and then pauses it, so the user would have to resume twice.
        let restart_lock = match &h {
            Some(hh) if rq_state(&hh.stats()) == RqState::Error => {
                Some(self.run(OP_TIMEOUT, self.tick_lock.lock())?)
            }
            _ => None,
        };
        if restart_lock.is_some() {
            self.reject_if_moving(&id)?;
        }
        // A health tag keeps a torrent stopped. Resume does not override it, except a
        // full disk: the user freed space, and a new write error puts the tag back.
        let health = self.meta.lock().get(&id).and_then(|m| m.health.clone());
        match health.as_deref() {
            None => {}
            Some(HEALTH_STORAGE_FULL) => {
                self.meta.lock().update(&id, |m| m.health = None);
            }
            Some(HEALTH_FILES_MISSING) => {
                return Err(EngineError::new(
                    ErrorCode::FilesMissing,
                    "Some files are missing. Choose what to do with them first.",
                ))
            }
            Some(HEALTH_FILES_CHANGED) => {
                return Err(EngineError::new(
                    ErrorCode::Unsupported,
                    "Files were changed after downloading. Recheck them first.",
                ))
            }
            Some(HEALTH_FILES_FOREIGN) => {
                return Err(EngineError::new(
                    ErrorCode::Unsupported,
                    "Files from an earlier install are in this folder. Choose a folder first.",
                ))
            }
            Some(HEALTH_STORAGE_UNAVAILABLE) => {
                return Err(EngineError::new(
                    ErrorCode::Unsupported,
                    "The SD card isn't there.",
                ))
            }
            Some(_) => {
                return Err(EngineError::new(
                    ErrorCode::Unsupported,
                    "No one is sharing this yet. Tap Keep trying.",
                ))
            }
        }
        if let Some(hh) = &h {
            if let Some(err) = self.files_missing(&id, hh) {
                // Needs your choice: stopped, nothing made again, until the user picks what to do.
                self.meta.lock().update(&id, |m| {
                    m.health = Some(HEALTH_FILES_MISSING.to_string());
                    m.queued = false;
                });
                self.save_meta();
                return Err(EngineError::new(err.code, err.message));
            }
        }
        {
            let mut meta = self.meta.lock();
            if let Some(hh) = &h {
                if !meta.contains(&id) {
                    meta.insert(&id, default_meta(hh, now_secs()));
                }
            }
            let finished_now = h.as_ref().map(|hh| real_finished(hh, &hh.stats())).unwrap_or(false);
            let found = meta
                .update(&id, |m| {
                    if allow {
                        m.allowed_anyway = true;
                        m.allowed_anyway_seeding = finished_now;
                    }
                    if m.paused_by.as_deref() == Some(PAUSED_BY_SEED_LIMIT) {
                        m.limits_waived = true;
                    }
                    m.paused_by = None;
                    m.last_error = None;
                    // Released into the queue; the planner decides whether it starts now.
                    m.queued = true;
                    m.user_gen = m.user_gen.wrapping_add(1);
                })
                .is_some();
            if !found {
                return Err(EngineError::not_found());
            }
        }
        self.save_meta();
        if let Some(h) = h {
            self.run(OP_TIMEOUT, async {
                // A torrent in librqbit's error state needs a restart before the planner can see it as paused.
                let stats = h.stats();
                if rq_state(&stats) == RqState::Error {
                    if let Err(e) = self.session.unpause(&h).await {
                        let (code, message) = classify_runtime_error(&format!("{e:#}"));
                        return Err(EngineError::new(code, message));
                    }
                    self.repause_if_user_paused(&id, &h).await;
                }
                Ok(())
            })??;
            // tick_soon takes the tick lock itself.
            drop(restart_lock);
            self.run(OP_TIMEOUT, self.tick_soon())?;
        }
        Ok(())
    }

    /// Adds a torrent back (paused, reusing the files on disk) after a forget, and gives the new handle
    /// the saved download order and speed limits. Shared by Recheck and Move. The caller holds the tick lock.
    async fn readd_at(
        &self,
        id: &str,
        bytes: Bytes,
        only_files: Option<Vec<usize>>,
        folder: String,
    ) -> Result<(), EngineError> {
        let opts = AddTorrentOptions {
            paused: true,
            overwrite: true,
            only_files,
            output_folder: Some(folder),
            ..Default::default()
        };
        match self
            .session
            .add_torrent(AddTorrent::from_bytes(bytes), Some(opts))
            .await
        {
            Ok(AddTorrentResponse::Added(_, new_handle)) => {
                // The re-added torrent is a new handle; give it its saved settings back.
                self.apply_saved_order(id, &new_handle);
                self.apply_saved_limits(id, &new_handle);
                self.apply_saved_trackers(id, &new_handle);
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(e) => Err(classify_add_error(&format!("{e:#}"))),
        }
    }

    /// User actions are refused while a torrent's files are moving.
    ///
    /// A move holds the tick lock only to pause the torrent and to swap it to the new folder; the copy in
    /// between runs without it. So a caller that takes the tick lock and then touches a torrent's handle must
    /// call this again after the lock is taken: a check made before the wait can be stale by then, and an
    /// unpause or re-add during the copy would start the torrent writing to files that are being moved.
    fn reject_if_moving(&self, id: &str) -> Result<(), EngineError> {
        if self.moves.lock().contains_key(id) {
            return Err(EngineError::new(
                ErrorCode::Unsupported,
                "This torrent is moving. Wait for the move to finish.",
            ));
        }
        Ok(())
    }

    /// A governance pass for callers that just changed something.
    async fn tick_soon(&self) {
        self.tick().await;
    }

    pub fn recheck(&self, id: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        self.run(DELETE_TIMEOUT, self.recheck_async(&id, hash, &h, None))??;
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(())
    }

    /// Forget the torrent and add it back (paused, reusing the files on disk), so librqbit checks every
    /// piece again. `folder` re-points the torrent at another output folder (the "Pick folder" fix);
    /// `None` keeps the current one. The file snapshot is dropped: a new one is taken when
    /// the torrent finishes again.
    async fn recheck_async(
        &self,
        id: &str,
        hash: Id20,
        h: &Handle20,
        folder: Option<String>,
    ) -> Result<(), EngineError> {
        let bytes = h
            .with_metadata(|m| m.torrent_bytes.clone())
            .map_err(|_| EngineError::internal("This torrent has no info to check yet"))?;
        let only_files = h.only_files();
        let folder = folder.unwrap_or_else(|| h.output_folder().to_string_lossy().into_owned());
        let added = {
            // Holding the tick lock keeps the governance pass (and its stale-entry sweep) away from
            // this torrent between the delete and the re-add, so its Maglev metadata survives.
            let _tick = self.tick_lock.lock().await;
            self.reject_if_moving(id)?;
            self.session
                .delete(TorrentIdOrHash::Hash(hash), false)
                .await
                .map_err(|e| {
                    let (code, message) = classify_runtime_error(&format!("{e:#}"));
                    EngineError::new(code, message)
                })?;
            let added = self.readd_at(id, bytes, only_files, folder).await;
            // added_at, paused_by, uploaded totals and seeding time are kept; only error state resets.
            self.meta.lock().update(id, |m| {
                m.last_error = None;
                m.max_progress_bytes = 0;
                m.queued = m.paused_by.is_none();
            });
            added
        };
        self.forget_file_snapshot(id);
        if added.is_ok() {
            self.settle_after_check(id, hash).await;
        }
        self.save_meta();
        added
    }

    /// The end of a Recheck. The health tag still holds the torrent paused, so the planner
    /// cannot start it yet. Wait for librqbit to check every piece; when they are all valid take the file
    /// snapshot now, then clear the health tag and the pause it left behind. If the check takes longer than
    /// `RECHECK_SETTLE` the callers clear the tag as before, and the tick takes the snapshot once the
    /// torrent has finished.
    async fn settle_after_check(&self, id: &str, hash: Id20) {
        let Some(h) = self.find(hash) else { return };
        match tokio::time::timeout(RECHECK_SETTLE, h.wait_until_initialized()).await {
            Ok(Ok(())) => {}
            _ => return,
        }
        let stats = h.stats();
        if !matches!(rq_state(&stats), RqState::Live | RqState::Paused) {
            return;
        }
        let finished = real_finished(&h, &stats);
        if finished {
            self.snapshot_files(id, &h);
        }
        self.meta.lock().update(id, |m| {
            settle_recheck(m, finished);
        });
    }

    pub fn delete(&self, id: &str, delete_files: bool) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        if let Some(t) = self.pending_tasks.lock().remove(&id) {
            t.abort();
        }
        let had_handle = self.find(hash).is_some();
        if had_handle {
            self.run(DELETE_TIMEOUT, async {
                self.session
                    .delete(TorrentIdOrHash::Hash(hash), delete_files)
                    .await
                    .map_err(|e| {
                        let raw = format!("{e:#}");
                        if raw.contains("could not delete files") {
                            EngineError::new(
                                ErrorCode::Permission,
                                "The torrent was removed, but some files couldn't be deleted",
                            )
                        } else {
                            let (code, message) = classify_runtime_error(&raw);
                            EngineError::new(code, message)
                        }
                    })
            })??;
        }
        let in_meta = self.meta.lock().remove(&id).is_some();
        let _ = std::fs::remove_file(held_torrent_path(&self.session_dir, &id));
        self.forget_priorities(&id);
        self.forget_limits(&id);
        self.forget_trackers(&id);
        self.forget_file_snapshot(&id);
        self.reannounce_limiter.lock().release(&id);
        self.peer_cache.lock().retain(|k, _| !k.starts_with(&format!("{id}|")));
        self.save_meta();
        if !had_handle && !in_meta {
            return Err(EngineError::not_found());
        }
        Ok(())
    }

    pub fn set_included_files(&self, id: &str, indices_json: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        let indices: Vec<u32> = serde_json::from_str(indices_json)
            .map_err(|_| EngineError::internal("The file selection couldn't be read"))?;
        let set: HashSet<usize> = indices.into_iter().map(|i| i as usize).collect();
        self.run(OP_TIMEOUT, async {
            self.session.update_only_files(&h, &set).await.map_err(|e| {
                let raw = format!("{e:#}");
                if raw.contains("invalid value") {
                    EngineError::new(ErrorCode::NotFound, "One of those files isn't in the torrent")
                } else {
                    EngineError::internal("Couldn't change the file selection right now. Try again in a moment.")
                }
            })
        })??;
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(())
    }

    // ---- file priority ----------------------------------------------------------------------------

    /// Saves the `first` files of a torrent to the sidecar.
    fn remember_first_files(&self, id: &str, first: Vec<u32>) {
        let mut store = self.priorities.lock();
        store.set(id, first);
        if let Err(e) = store.save() {
            warn!("could not save file priorities: {e}");
        }
    }

    fn forget_priorities(&self, id: &str) {
        let mut store = self.priorities.lock();
        if store.remove(id) {
            if let Err(e) = store.save() {
                warn!("could not save file priorities: {e}");
            }
        }
    }

    /// Gives a handle the download order saved for `id`, if there is one.
    fn apply_saved_order(&self, id: &str, h: &Handle20) {
        let first: Option<Vec<u32>> = self.priorities.lock().get(id).map(|f| f.to_vec());
        let Some(first) = first else { return };
        let file_count = h.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
        if file_count > 0 {
            h.set_file_priority_order(order_from_first(&first, file_count));
        }
    }

    /// Run once at start: torrents that librqbit restored get their saved order.
    fn restore_priorities(&self) {
        for h in self.handles() {
            let id = h.info_hash().as_string();
            self.apply_saved_order(&id, &h);
        }
    }

    /// `nativeSetFilePriorities`: the include set and the download order change together.
    pub fn set_file_priorities(&self, id: &str, json: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        let entries = parse_priorities(json)?;
        let (valid, file_count): (Vec<usize>, usize) = h
            .with_metadata(|m| {
                (
                    m.file_infos
                        .iter()
                        .enumerate()
                        .filter(|(_, fi)| !fi.attrs.padding)
                        .map(|(i, _)| i)
                        .collect::<Vec<usize>>(),
                    m.file_infos.len(),
                )
            })
            .map_err(|_| EngineError::not_found())?;
        // Nothing is changed until the whole list has been checked.
        let plan = plan_priorities(&entries, &valid, file_count)?;

        let current = h.only_files();
        if include_set_changed(current.as_deref(), &valid, &plan.included) {
            self.run(OP_TIMEOUT, async {
                self.session
                    .update_only_files(&h, &plan.included)
                    .await
                    .map_err(|e| {
                        let raw = format!("{e:#}");
                        if raw.contains("invalid value") {
                            EngineError::new(
                                ErrorCode::InvalidSource,
                                "One of those files isn't in the torrent",
                            )
                        } else {
                            EngineError::internal(
                                "Couldn't change the file selection right now. Try again in a moment.",
                            )
                        }
                    })
            })??;
        }
        // Only reached when the include set is in place, so the two never disagree.
        h.set_file_priority_order(plan.order);
        self.remember_first_files(&id, plan.first);
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(())
    }

    // ---- remove a file's data -----------------------------------------------------------------------

    /// `nativeRemoveFiles`: the files stop downloading, their data is deleted
    /// from disk and the pieces that overlap them lose their have bits. Returns the verified bytes freed.
    ///
    /// librqbit can only rewrite the chunk tracker and delete files safely while the torrent is paused, so a
    /// live torrent is paused first and started again afterwards. The tick lock is held for the whole round
    /// trip, as in `reannounce`, so the governance pass never sees the torrent paused. `paused_by`, `queued`
    /// and `added_at` are not touched. A torrent that is checking or in error is refused with `UNSUPPORTED`.
    pub fn remove_files(&self, id: &str, indices_json: &str) -> Result<serde_json::Value, EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        let indices: Vec<u32> = serde_json::from_str(indices_json)
            .map_err(|_| EngineError::new(ErrorCode::InvalidSource, "The file choices couldn't be read"))?;
        let (valid, file_count): (Vec<usize>, usize) = h
            .with_metadata(|m| {
                (
                    m.file_infos
                        .iter()
                        .enumerate()
                        .filter(|(_, fi)| !fi.attrs.padding)
                        .map(|(i, _)| i)
                        .collect::<Vec<usize>>(),
                    m.file_infos.len(),
                )
            })
            .map_err(|_| EngineError::not_found())?;
        // Nothing is changed until the whole request has been checked.
        let current = h.only_files();
        let remove = plan_removal(&indices, &valid, current.as_deref())?;
        // What the files take on disk now. A skipped file can hold preallocated bytes that no verified
        // piece accounts for, and "Freed" should count them.
        let folder = h.output_folder().to_path_buf();
        let on_disk: u64 = h
            .with_metadata(|md| {
                remove
                    .iter()
                    .filter_map(|i| md.file_infos.get(*i))
                    .map(|fi| match stat_path(&folder.join(&fi.relative_filename)) {
                        OnDisk::Present(s) => s.size,
                        _ => 0,
                    })
                    .sum::<u64>()
            })
            .unwrap_or(0);

        let busy = || {
            EngineError::new(
                ErrorCode::Unsupported,
                "Wait until the torrent has been checked, then remove files",
            )
        };
        let freed = self.run(DELETE_TIMEOUT, async {
            let _tick = self.tick_lock.lock().await;
            // The state may have changed while this call waited for the lock.
            self.reject_if_moving(&id)?;
            let was_live = match h.stats().state {
                TorrentStatsState::Live => true,
                TorrentStatsState::Paused => false,
                _ => return Err(busy()),
            };
            if was_live {
                // librqbit restarts its upload counter when a torrent goes live again.
                // Fold what it has counted so far into the saved total first.
                let uploaded_now = h.stats().uploaded_bytes;
                self.meta.lock().update(&id, |m| {
                    let (_, base, last) =
                        uploaded_total(m.uploaded_base, m.last_uploaded_seen, uploaded_now);
                    m.uploaded_base = base;
                    m.last_uploaded_seen = last;
                });
                self.session.pause(&h).await.map_err(|e| {
                    let (code, message) = classify_runtime_error(&format!("{e:#}"));
                    EngineError::new(code, message)
                })?;
            }
            let removed = self.session.remove_files_data(&h, &remove).await;
            if was_live {
                if let Err(e) = self.session.unpause(&h).await {
                    warn!("remove_files could not restart the torrent: {e:#}");
                    // Leave it for the planner to start again instead of stuck paused.
                    self.meta.lock().update(&id, |m| {
                        if m.paused_by.is_none() {
                            m.queued = true;
                        }
                    });
                } else {
                    self.repause_if_user_paused(&id, &h).await;
                }
            }
            removed.map_err(|e| {
                let raw = format!("{e:#}");
                if raw.contains("must be paused") {
                    return busy();
                }
                if raw.contains("invalid value") || raw.contains("no file to download") {
                    return EngineError::new(ErrorCode::InvalidSource, "Keep at least one file in the torrent");
                }
                let (code, message) = classify_runtime_error(&raw);
                if code == ErrorCode::Internal {
                    EngineError::new(code, "Couldn't delete those files. Try again in a moment.")
                } else {
                    EngineError::new(code, message)
                }
            })
        })??;

        // The files are skipped now; forget them in the "download first" list too.
        let first: Vec<u32> = self.priorities.lock().get(&id).map(|f| f.to_vec()).unwrap_or_default();
        let pruned: Vec<u32> = first
            .iter()
            .copied()
            .filter(|i| !remove.contains(&(*i as usize)))
            .collect();
        if pruned.len() != first.len() {
            h.set_file_priority_order(order_from_first(&pruned, file_count));
            self.remember_first_files(&id, pruned);
        }
        // Progress went down on purpose: the files_missing check must not read that as lost data.
        self.meta.lock().update(&id, |m| {
            m.max_progress_bytes = 0;
        });
        self.save_meta();
        self.refresh_file_snapshot(&id, &h);
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(serde_json::json!({ "freed_bytes": freed.max(on_disk) }))
    }

    // ---- reannounce -------------------------------------------------------------------------------

    /// True while the torrent shows as DOWNLOADING or SEEDING.
    fn is_active_transfer(&self, id: &str, h: &Handle20) -> bool {
        let stats = h.stats();
        let m = self
            .meta
            .lock()
            .get(id)
            .cloned()
            .unwrap_or_else(|| default_meta(h, now_secs()));
        matches!(
            self.snapshot(id, h, &m, &stats).state,
            TorrentState::Downloading | TorrentState::Seeding
        )
    }

    /// Pauses and unpauses the same handle so trackers, DHT and LSD are asked again. Only valid while
    /// the torrent is DOWNLOADING or SEEDING (`UNSUPPORTED` otherwise).
    ///
    /// The tick lock is held for the whole round trip, so the governance pass never sees the
    /// torrent paused. `paused_by`, `queued`, `added_at` and the seeding clock are not touched.
    async fn restart_peer_sources(&self, id: &str, h: &Handle20) -> Result<(), EngineError> {
        let not_running = || {
            EngineError::new(
                ErrorCode::Unsupported,
                "Find more peers only works while a torrent is downloading or seeding",
            )
        };
        let _tick = self.tick_lock.lock().await;
        // The state may have changed while this call waited for the lock.
        self.reject_if_moving(id)?;
        if !self.is_active_transfer(id, h) {
            return Err(not_running());
        }
        // librqbit restarts its upload counter when a torrent goes live again.
        // Fold what it has counted so far into the saved total first.
        let uploaded_now = h.stats().uploaded_bytes;
        self.meta.lock().update(id, |m| {
            let (_, base, last) = uploaded_total(m.uploaded_base, m.last_uploaded_seen, uploaded_now);
            m.uploaded_base = base;
            m.last_uploaded_seen = last;
        });
        self.session.pause(h).await.map_err(|e| {
            let (code, message) = classify_runtime_error(&format!("{e:#}"));
            EngineError::new(code, message)
        })?;
        if let Err(e) = self.session.unpause(h).await {
            warn!("reannounce could not restart the torrent: {e:#}");
            // Leave it for the planner to start again instead of stuck paused.
            self.meta.lock().update(id, |m| {
                if m.paused_by.is_none() {
                    m.queued = true;
                }
            });
            let (code, message) = classify_runtime_error(&format!("{e:#}"));
            return Err(EngineError::new(code, message));
        }
        self.repause_if_user_paused(id, h).await;
        Ok(())
    }

    /// `nativeReannounce`: pause and unpause the same handle so trackers, DHT and LSD are asked again.
    ///
    /// The tick lock is held for the whole round trip, so the governance pass never sees the
    /// torrent paused. `paused_by`, `queued`, `added_at` and the seeding clock are not touched.
    pub fn reannounce(&self, id: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        let not_running = || {
            EngineError::new(
                ErrorCode::Unsupported,
                "Find more peers only works while a torrent is downloading or seeding",
            )
        };
        if !self.is_active_transfer(&id, &h) {
            return Err(not_running());
        }
        if let Err(secs) = self.reannounce_limiter.lock().try_acquire(&id, Instant::now()) {
            return Err(EngineError::retry_later(
                format!("Try again in {secs} seconds"),
                secs,
            ));
        }
        let outcome = self
            .run(OP_TIMEOUT, self.restart_peer_sources(&id, &h))
            .and_then(|r| r);
        if outcome.is_err() {
            // A call that did not reach the trackers must not use up the minute.
            self.reannounce_limiter.lock().release(&id);
        }
        outcome
    }

    // ---- trackers and .torrent export ---------------------------------------

    fn save_trackers(&self, change: impl FnOnce(&mut TrackerStore)) {
        let mut store = self.trackers.lock();
        change(&mut store);
        if let Err(e) = store.save() {
            warn!("could not save tracker changes: {e}");
        }
    }

    fn forget_trackers(&self, id: &str) {
        let mut store = self.trackers.lock();
        if store.forget(id) {
            if let Err(e) = store.save() {
                warn!("could not save tracker changes: {e}");
            }
        }
    }

    /// Gives a handle the tracker edits saved for `id`. True when its list changed.
    fn apply_saved_trackers(&self, id: &str, h: &Handle20) -> bool {
        let saved = self.trackers.lock().get(id);
        let Some(edits) = saved else { return false };
        let current = h.trackers();
        let next = apply_edits(&current, &edits);
        if next == current {
            return false;
        }
        h.set_trackers(next);
        true
    }

    /// Run once at start: torrents that librqbit restored get their tracker edits back. A torrent that
    /// is already running restarts its peer sources so a removed tracker is not asked again.
    fn restore_trackers(&self) {
        for h in self.handles() {
            let id = h.info_hash().as_string();
            if self.apply_saved_trackers(&id, &h) && self.is_active_transfer(&id, &h) {
                let _ = self.run(OP_TIMEOUT, self.restart_peer_sources(&id, &h));
            }
        }
    }

    /// The handle a tracker or export call works on. A magnet that is still resolving has none (`NOT_READY`).
    fn handle_with_metadata(&self, id: &str) -> Result<(String, Handle20), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        self.reject_if_moving(&id)?;
        match self.find(hash) {
            Some(h) => Ok((id, h)),
            None => {
                let pending = self
                    .meta
                    .lock()
                    .get(&id)
                    .map(|m| m.pending.is_some())
                    .unwrap_or(false);
                if pending {
                    Err(EngineError::new(
                        ErrorCode::NotReady,
                        "Maglev is still getting this torrent's details. Try again in a moment.",
                    ))
                } else {
                    Err(EngineError::not_found())
                }
            }
        }
    }

    /// Private torrents use only the tracker they came with, and librqbit keeps just one of several.
    fn reject_if_private(h: &Handle20) -> Result<(), EngineError> {
        if h.with_metadata(|m| m.info.info().private).unwrap_or(false) {
            return Err(EngineError::new(
                ErrorCode::Unsupported,
                "Private torrents only use the trackers they came with.",
            ));
        }
        Ok(())
    }

    /// Restarts the peer sources after a tracker change so the new list is used now. Best effort:
    /// a torrent that is not running picks the list up the next time it starts.
    fn announce_after_tracker_change(&self, id: &str, h: &Handle20) -> bool {
        if !self.is_active_transfer(id, h) {
            return false;
        }
        match self
            .run(OP_TIMEOUT, self.restart_peer_sources(id, h))
            .and_then(|r| r)
        {
            Ok(()) => true,
            Err(e) => {
                warn!("trackers changed but the torrent could not announce yet: {e}");
                false
            }
        }
    }

    /// `nativeAddTrackers`: `urls_json` is a JSON array of announce URLs. Nothing changes unless every one is valid.
    pub fn add_trackers(&self, id: &str, urls_json: &str) -> Result<TrackersAdded, EngineError> {
        let urls = parse_url_list(urls_json)?;
        let (id, h) = self.handle_with_metadata(id)?;
        Self::reject_if_private(&h)?;
        let current = h.trackers();
        let (fresh, skipped) = plan_add(&current, &urls);
        if fresh.is_empty() {
            return Ok(TrackersAdded {
                added: 0,
                skipped,
                announced: false,
            });
        }
        let mut next = current;
        next.extend(fresh.iter().cloned());
        next.sort();
        h.set_trackers(next);
        self.save_trackers(|s| s.record_added(&id, &fresh));
        let announced = self.announce_after_tracker_change(&id, &h);
        Ok(TrackersAdded {
            added: fresh.len(),
            skipped,
            announced,
        })
    }

    /// A duplicate add brings its trackers to the torrent that already exists. Returns how many
    /// were new. Private torrents, torrents still resolving, invalid addresses and any failure give 0 or skip.
    fn merge_duplicate_trackers(&self, id: &str, urls: &[String]) -> usize {
        let valid: Vec<String> = urls
            .iter()
            .filter_map(|u| validate_tracker_url(u).ok())
            .collect();
        if valid.is_empty() {
            return 0;
        }
        let Ok(json) = serde_json::to_string(&valid) else {
            return 0;
        };
        match self.add_trackers(id, &json) {
            Ok(r) => r.added,
            Err(_) => 0,
        }
    }

    /// `nativeRemoveTracker`: drops one announce URL. Removing the last one is allowed (DHT and PEX still work).
    pub fn remove_tracker(&self, id: &str, url: &str) -> Result<TrackerRemoved, EngineError> {
        let wanted = url.trim();
        if wanted.is_empty() {
            return Err(EngineError::new(
                ErrorCode::InvalidArgument,
                "Choose which tracker to remove",
            ));
        }
        let (id, h) = self.handle_with_metadata(id)?;
        Self::reject_if_private(&h)?;
        let current = h.trackers();
        let found = find_tracker(&current, wanted).ok_or_else(|| {
            EngineError::new(ErrorCode::NotFound, "That tracker isn't in the list")
        })?;
        let next: Vec<String> = current.into_iter().filter(|u| *u != found).collect();
        h.set_trackers(next);
        self.save_trackers(|s| s.record_removed(&id, &found));
        let announced = self.announce_after_tracker_change(&id, &h);
        Ok(TrackerRemoved { announced })
    }

    /// `nativeExportTorrent`: writes the original info dictionary and the current tracker list to `dest_path`
    /// (an absolute path ending in `.torrent`). The info-hash of the file equals the torrent's.
    pub fn export_torrent(&self, id: &str, dest_path: &str) -> Result<TorrentExported, EngineError> {
        let dest = check_export_path(dest_path)?;
        let (_, h) = self.handle_with_metadata(id)?;
        let info_bytes = h.with_metadata(|m| m.info_bytes.clone()).map_err(|_| {
            EngineError::new(
                ErrorCode::NotReady,
                "Maglev is still getting this torrent's details. Try again in a moment.",
            )
        })?;
        let trackers = h.trackers();
        let bytes = build_torrent_file(&info_bytes, &trackers);
        write_atomic(&dest, &bytes).map_err(|e| {
            warn!("could not write the .torrent file: {e}");
            let (code, message) = classify_runtime_error(&e.to_string());
            match code {
                ErrorCode::DiskFull | ErrorCode::Permission => EngineError::new(code, message),
                _ => EngineError::internal("Couldn't save the .torrent file. Try again."),
            }
        })?;
        Ok(TorrentExported {
            path: dest.to_string_lossy().into_owned(),
            bytes: bytes.len() as u64,
            trackers: trackers.len(),
        })
    }

    // ---- per-torrent speed limits -------------------------------------------------------------------

    /// Saves a torrent's limits to the sidecar. "No limit" in both directions removes the entry.
    fn remember_limits(&self, id: &str, l: TorrentLimits) {
        let mut store = self.limits.lock();
        store.set(id, l);
        if let Err(e) = store.save() {
            warn!("could not save torrent limits: {e}");
        }
    }

    fn forget_limits(&self, id: &str) {
        let mut store = self.limits.lock();
        if store.remove(id) {
            if let Err(e) = store.save() {
                warn!("could not save torrent limits: {e}");
            }
        }
    }

    /// Gives a handle the limits saved for `id`, if there are any.
    fn apply_saved_limits(&self, id: &str, h: &Handle20) {
        let saved: Option<TorrentLimits> = self.limits.lock().get(id);
        if let Some(l) = saved {
            h.set_ratelimits(limits_config(l));
        }
    }

    /// Run once at start: torrents that librqbit restored get their saved limits.
    fn restore_limits(&self) {
        for h in self.handles() {
            let id = h.info_hash().as_string();
            self.apply_saved_limits(&id, &h);
        }
    }

    /// `nativeSetTorrentLimits`: `{"down_bps":u64,"up_bps":u64}`, 0 = no limit. The session-wide limits still apply.
    pub fn set_torrent_limits(&self, id: &str, json: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        let limits = parse_limits(json)?;
        let handle = self.find(hash);
        if handle.is_none() {
            // A magnet that is still looking for its info has no handle yet; the limit is applied once it has.
            let pending = self
                .meta
                .lock()
                .get(&id)
                .map(|m| m.pending.is_some())
                .unwrap_or(false);
            if !pending {
                return Err(EngineError::not_found());
            }
        }
        self.remember_limits(&id, limits);
        if let Some(h) = handle {
            h.set_ratelimits(limits_config(limits));
        }
        Ok(())
    }

    // ---- move storage ---------------------------------------------------------------------------------

    /// `nativeMoveStorage`: checks the request, then moves the files on a background thread and returns at once.
    pub fn move_storage(self: &Arc<Self>, id: &str, dest_dir: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        let h = match self.find(hash) {
            Some(h) => h,
            None => {
                let pending = self
                    .meta
                    .lock()
                    .get(&id)
                    .map(|m| m.pending.is_some())
                    .unwrap_or(false);
                return Err(if pending {
                    EngineError::new(
                        ErrorCode::Unsupported,
                        "Wait until this torrent has its info, then move it",
                    )
                } else {
                    EngineError::not_found()
                });
            }
        };
        self.reject_if_moving(&id)?;
        let state = {
            let stats = h.stats();
            let m = self
                .meta
                .lock()
                .get(&id)
                .cloned()
                .unwrap_or_else(|| default_meta(&h, now_secs()));
            self.snapshot(&id, &h, &m, &stats)
        };
        if matches!(state.state, TorrentState::Checking | TorrentState::Initializing) {
            return Err(EngineError::new(
                ErrorCode::Unsupported,
                "Wait until the torrent has been checked, then move it",
            ));
        }
        let dest = dest_dir.trim();
        if dest.is_empty() {
            return Err(EngineError::new(
                ErrorCode::InvalidSource,
                "Pick a folder to move this torrent to",
            ));
        }
        let dest = PathBuf::from(dest);

        let (name, file_count, rels, torrent_bytes) = h
            .with_metadata(|md| {
                (
                    h.name().unwrap_or_default(),
                    md.file_infos.len(),
                    md.file_infos
                        .iter()
                        .filter(|fi| !fi.attrs.padding)
                        .map(|fi| fi.relative_filename.clone())
                        .collect::<Vec<PathBuf>>(),
                    md.torrent_bytes.clone(),
                )
            })
            .map_err(|_| EngineError::internal("This torrent has no info to move yet"))?;
        let old_folder = h.output_folder().to_path_buf();
        let new_folder = destination_folder(&dest, &name, file_count);
        let own_folder = subfolder_for(&name, file_count).is_some();
        check_destination(&dest, &old_folder, &new_folder, own_folder)?;

        // Only files that exist move. A destination file with the same name is never overwritten.
        let moves: Vec<crate::relocate::FileMove> = plan_moves(&old_folder, &new_folder, &rels)
            .into_iter()
            .filter(|m| m.from.is_file())
            .collect();
        if moves.iter().any(|m| m.to.exists()) {
            return Err(EngineError::new(
                ErrorCode::Unsupported,
                "That folder already has files with the same names",
            ));
        }
        probe_writable(&new_folder).map_err(|e| {
            let (code, message) = move_error(&e);
            EngineError::new(code, message)
        })?;
        let total: u64 = moves
            .iter()
            .filter_map(|m| std::fs::metadata(&m.from).ok())
            .map(|md| md.len())
            .sum();

        let progress = Arc::new(MoveProgress::new(total));
        let entry = Arc::new(MoveEntry {
            progress: progress.clone(),
            name: if name.is_empty() {
                "Unnamed torrent".to_string()
            } else {
                name
            },
            total_bytes: state.total_bytes,
            progress_bytes: state.progress_bytes,
            finished: state.finished,
            folder: old_folder.to_string_lossy().into_owned(),
        });
        {
            let mut mv = self.moves.lock();
            if mv.contains_key(&id) {
                return Err(EngineError::new(
                    ErrorCode::Unsupported,
                    "This torrent is moving. Wait for the move to finish.",
                ));
            }
            mv.insert(id.clone(), entry);
        }
        // A failed earlier move leaves an error on the torrent; a new attempt starts clean.
        self.meta.lock().update(&id, |m| m.last_error = None);

        let job = MoveJob {
            id: id.clone(),
            hash,
            only_files: h.only_files(),
            torrent_bytes,
            old_folder,
            new_folder,
            own_folder,
            rels,
            moves,
            progress,
        };
        let me = self.clone();
        // A blocking thread: the copy is long blocking I/O, and the task never needs to be `Send`.
        self.handle.spawn_blocking(move || {
            let _guard = MoveGuard {
                engine: me.clone(),
                id: job.id.clone(),
            };
            me.handle.block_on(me.run_move(job));
        });
        Ok(())
    }

    /// Runs the move and records the outcome in the torrent's metadata.
    async fn run_move(&self, job: MoveJob) {
        let outcome = self.do_move(&job).await;
        {
            let mut meta = self.meta.lock();
            match &outcome {
                Ok(()) => {
                    meta.update(&job.id, |m| {
                        m.last_error = None;
                        m.max_progress_bytes = 0;
                        m.queued = m.paused_by.is_none();
                        m.sorted_into = None;
                        m.sort_fallback = false;
                    });
                }
                Err(e) => {
                    meta.update(&job.id, |m| {
                        m.last_error = Some(ErrorInfo {
                            code: e.code,
                            message: e.message.clone(),
                        });
                        m.queued = false;
                    });
                }
            }
        }
        self.save_meta();
        match outcome {
            Ok(()) => {
                // The files are in the new folder: take their size and time again.
                if let Some(h) = self.find(job.hash) {
                    self.refresh_file_snapshot(&job.id, &h);
                }
            }
            Err(e) => warn!("move failed: {e}"),
        }
        // The MOVING marker is removed when the guard drops, after the outcome is saved.
    }

    /// Moves the torrent's files and re-adds it at the new folder: pause, rename each file (copy and remove across
    /// volumes), forget and re-add, then check. A failure moves the files back. `tick_lock` is held only around
    /// the initial pause and the session delete/re-add swap — never across the blocking copy or rollback — so
    /// rule changes keep reaching other torrents right away.
    async fn do_move(&self, job: &MoveJob) -> Result<(), EngineError> {
        let old = job.old_folder.to_string_lossy().into_owned();
        let new = job.new_folder.to_string_lossy().into_owned();
        {
            let _tick = self.tick_lock.lock().await;
            // The user-visible state (paused_by, queued) stays in the metadata; only the handle is stopped.
            // A Recheck between the start of the move and this lock replaces the handle, so pause the one
            // the session holds now, not the one saved when the move started.
            match self.find(job.hash) {
                Some(h) => self.ensure_paused(&h).await,
                None => return Err(EngineError::not_found()),
            }
        }
        let only_files = job.only_files.clone();

        let done = match execute_moves(&job.moves, &job.progress) {
            Ok(done) => done,
            Err(fail) => {
                warn!("move stopped: {}", fail.error);
                let (code, message) = move_error(&fail.error);
                rollback(&fail.done);
                remove_empty_dirs(&job.new_folder, &job.rels, job.own_folder);
                return Err(EngineError::new(code, message));
            }
        };

        // Same path as Recheck: forget the torrent, then add it back at the new folder.
        let swap_err = {
            let _tick = self.tick_lock.lock().await;
            match self.session.delete(TorrentIdOrHash::Hash(job.hash), false).await {
                Err(e) => {
                    let (code, message) = classify_runtime_error(&format!("{e:#}"));
                    Some((true, EngineError::new(code, message)))
                }
                Ok(()) => match self
                    .readd_at(&job.id, job.torrent_bytes.clone(), only_files.clone(), new)
                    .await
                {
                    Ok(()) => None,
                    Err(e) => Some((false, e)),
                },
            }
        };
        if let Some((delete_failed, err)) = swap_err {
            rollback(&done);
            remove_empty_dirs(&job.new_folder, &job.rels, job.own_folder);
            if delete_failed {
                return Err(err);
            }
            {
                let _tick = self.tick_lock.lock().await;
                if let Err(back) = self
                    .readd_at(&job.id, job.torrent_bytes.clone(), only_files, old)
                    .await
                {
                    warn!("could not add the torrent back after a failed move: {back}");
                }
            }
            let (code, message) = match err.code {
                ErrorCode::DiskFull | ErrorCode::Permission => (err.code, err.message),
                _ => (
                    ErrorCode::Internal,
                    "Couldn't move the files. Try again.".to_string(),
                ),
            };
            return Err(EngineError::new(code, message));
        }
        // The files are at the new folder and the torrent points there. Tidy up the old one.
        remove_empty_dirs(&job.old_folder, &job.rels, job.own_folder);
        Ok(())
    }

    // ---- settings and governance ----------------------------------------------------------------

    fn apply_limits(&self, down: u64, up: u64) {
        self.session.ratelimits.set_download_bps(nonzero_bps(down));
        self.session.ratelimits.set_upload_bps(nonzero_bps(up));
    }

    pub fn set_global_limits(&self, down_bps: i64, up_bps: i64) -> Result<(), EngineError> {
        let down = down_bps.max(0) as u64;
        let up = up_bps.max(0) as u64;
        self.apply_limits(down, up);
        let snapshot = {
            let mut c = self.config.lock();
            c.download_limit_bps = down;
            c.upload_limit_bps = up;
            c.clone()
        };
        self.meta.lock().data.config = Some(snapshot);
        self.meta.lock().mark_dirty();
        self.save_meta();
        Ok(())
    }

    pub fn apply_config(self: &Arc<Self>, config_json: &str) -> Result<ApplyConfigResult, EngineError> {
        let new = NativeConfig::from_json(config_json)?;
        let old = self.config.lock().clone();
        let restart_required = old.restart_required(&new);
        self.apply_limits(new.download_limit_bps, new.upload_limit_bps);
        self.downloads.set_proxy(new.proxy_url.clone());
        self.downloads.set_max_active(new.max_active_downloads);
        self.debrid.set_settings(debrid_settings(&new));
        self.downloads.set_sort_config(new.sort_by_type.clone());
        *self.config.lock() = new.clone();
        {
            let mut m = self.meta.lock();
            m.data.config = Some(new);
            m.mark_dirty();
        }
        self.save_meta();
        // Never: a torrent that gave up waiting for peers is released at once. Clearing
        // the tag the same way Keep trying does lets the planner resume it (or restarts a magnet's lookup).
        if peer_timeout_is_never(&self.config.lock()) {
            let gave_up: Vec<String> = self
                .meta
                .lock()
                .data
                .torrents
                .iter()
                .filter(|(_, m)| m.health.as_deref() == Some(HEALTH_NO_PEERS))
                .map(|(id, _)| id.clone())
                .collect();
            for id in gave_up {
                let _ = self.set_health(&id, "");
            }
        }
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(ApplyConfigResult { restart_required })
    }

    pub fn effective_config(&self) -> EffectiveConfig {
        let config = self.config.lock().clone();
        let restart_pending = self.session_config.restart_required(&config);
        let blocklist = self.blocklist_status_for(&config);
        EffectiveConfig { config, restart_pending, blocklist }
    }

    pub fn sort_folders(&self) -> crate::config::SortByTypeFolders {
        self.config.lock().sort_by_type.folders.clone()
    }

    /// The running session knows how many rules it loaded; a file chosen after the session
    /// started (a restart is pending) is counted from its text.
    fn blocklist_status_for(&self, cfg: &NativeConfig) -> BlocklistStatus {
        let path = match cfg.ip_filter_path.as_deref() {
            Some(p) => p,
            None => return blocklist_status(false, false, None),
        };
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file() && m.len() >= 2);
        let usable = meta.is_some();
        let rules = match meta {
            None => None,
            Some(m) => {
                let loaded_here = self.session_config.ip_filter_path.as_deref() == Some(path);
                // The session tried this path at start: its count is the truth, and 0 means it parsed nothing
                // (a corrupt gzip included), so the file is unreadable. Never re-read and guess "on".
                if loaded_here {
                    Some(self.session.blocklist.len())
                } else {
                    let key = (path.to_string(), m.len(), m.modified().ok());
                    let hit = self
                        .blocklist_count_cache
                        .lock()
                        .as_ref()
                        .filter(|e| e.0 == key.0 && e.1 == key.1 && e.2 == key.2)
                        .map(|e| e.3);
                    match hit {
                        Some(n) => n,
                        None => {
                            // Chosen after the session started: count its text once per file version.
                            let n = match std::fs::read(path) {
                                Ok(bytes) => count_plain_rules(&bytes),
                                Err(_) => Some(0),
                            };
                            *self.blocklist_count_cache.lock() = Some((key.0, key.1, key.2, n));
                            n
                        }
                    }
                }
            }
        };
        blocklist_status(true, usable, rules)
    }

    pub fn set_transfers_allowed(&self, allowed: bool, reason: &str) -> Result<(), EngineError> {
        let reason = reason.trim().to_string();
        {
            let mut b = self.blocked.lock();
            if allowed {
                b.retain(|r| *r != reason);
            } else if !b.contains(&reason) {
                b.push(reason);
                b.sort();
            }
            let mut m = self.meta.lock();
            m.data.blocked = b.clone();
            m.mark_dirty();
        }
        self.save_meta();
        self.run(OP_TIMEOUT, self.tick_soon())?;
        Ok(())
    }

    /// Kotlin's word on the active network: metered (mobile data) or not. Used only to split the bytes an item moved
    /// by network. It never pauses anything. Unknown counts as unmetered, so Kotlin sends false then.
    pub fn set_network_metered(&self, metered: bool) {
        self.network_metered.store(metered, Ordering::Relaxed);
        self.downloads.set_metered(metered);
    }

    /// Kotlin's word that the default network changed to another live one: link downloads
    /// reconnect on it. Torrents are untouched (the BitTorrent session finds the new route itself).
    pub fn network_changed(&self) {
        self.downloads.network_changed();
    }

    // ---- governance tick ------------------------------------------------------------------------

    /// The debrid poller: every 5 seconds, one step for each job. A job waits for the network rules like a link probe.
    fn start_debrid_loop(self: &Arc<Self>) {
        let me = self.clone();
        let jh = self.handle.spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(5));
            iv.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                iv.tick().await;
                let e = me.clone();
                // A panic in one round must not stop the poller.
                let _ = tokio::spawn(async move { e.debrid.tick(debrid_now_ms()).await }).await;
            }
        });
        *self.debrid_task.lock() = Some(jh);
    }

    /// Writes `peer_diag`'s line for each stuck torrent whose 30 s are up. Holds no engine lock while it reads librqbit.
    fn log_peer_reach(&self, stuck: &[String], by_id: &HashMap<String, Handle20>) {
        let due = self.peer_diag.lock().due(Instant::now(), stuck);
        if due.is_empty() {
            return;
        }
        let incoming = self.session.maglev_incoming_diag();
        for id in due {
            let Some(live) = by_id.get(&id).and_then(|h| h.live()) else { continue };
            let d = live.maglev_connect_diag();
            tracing::info!("{}", crate::peer_diag::format_line(&id, &d, &incoming));
        }
    }

    fn start_tick_loop(self: &Arc<Self>) {
        let me = self.clone();
        let jh = self.handle.spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(1));
            iv.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut passes: u64 = 0;
            loop {
                iv.tick().await;
                passes += 1;
                let e = me.clone();
                // A panic in one tick must not stop the loop.
                let _ = tokio::spawn(async move { e.tick().await }).await;
                // The file health scan runs on its own task, outside the tick lock,
                // because fixing a torrent can mean a recheck.
                if passes % FILE_SCAN_EVERY_PASSES == 0 {
                    let e = me.clone();
                    tokio::spawn(async move {
                        e.scan_file_health().await;
                    });
                }
            }
        });
        *self.tick_task.lock() = Some(jh);
    }

    /// Output folder join of every included, non-padding file; true when one is gone from disk
    /// although the torrent had verified data before.
    fn files_missing(&self, id: &str, h: &Handle20) -> Option<ErrorInfo> {
        let had_progress = self
            .meta
            .lock()
            .get(id)
            .map(|m| m.max_progress_bytes > 0)
            .unwrap_or(false);
        let lost = self.lost_files(id);
        if !had_progress && lost.is_empty() {
            return None;
        }
        let only = h.only_files();
        let folder = h.output_folder().to_path_buf();
        // Per-file verified bytes; empty while the torrent is checking or in error. A file with no
        // verified bytes is not "missing": it is made again by its first write.
        let progress = h.stats().file_progress;
        let missing = h
            .with_metadata(|m| {
                m.file_infos.iter().enumerate().any(|(i, fi)| {
                    !fi.attrs.padding
                        && fi.len > 0
                        && only.as_ref().map(|o| o.contains(&i)).unwrap_or(true)
                        && (progress.is_empty()
                            || progress.get(i).copied().unwrap_or(0) > 0
                            || lost.contains(&(i as u32)))
                        && !folder.join(&fi.relative_filename).exists()
                })
            })
            .unwrap_or(false);
        if missing {
            Some(ErrorInfo {
                code: ErrorCode::FilesMissing,
                message: "Some downloaded files are missing. Recheck to download them again."
                    .to_string(),
            })
        } else {
            None
        }
    }

    async fn ensure_paused(&self, h: &Handle20) {
        let rq = rq_state(&h.stats());
        if is_running(rq) {
            if let Err(e) = self.session.pause(h).await {
                warn!("pause failed: {e:#}");
            }
        }
    }

    /// Call after unpausing a torrent. `pause` doesn't take the tick lock, and `ensure_paused` does
    /// nothing to a torrent that isn't running, so a pause tapped while the torrent was briefly
    /// paused (or in error) by the engine left librqbit alone; the unpause has started it since.
    /// Stop it again. A pause tapped after this read sees it running and pauses it itself.
    async fn repause_if_user_paused(&self, id: &str, h: &Handle20) {
        let user_paused = self
            .meta
            .lock()
            .get(id)
            .map(|m| m.paused_by.as_deref() == Some(PAUSED_BY_USER))
            .unwrap_or(false);
        if user_paused {
            self.ensure_paused(h).await;
        }
    }

    async fn ensure_running(&self, id: &str, h: &Handle20) {
        let rq = rq_state(&h.stats());
        if rq == RqState::Paused || rq == (RqState::Initializing { paused: true }) {
            if rq == RqState::Paused {
                // A file deleted from outside keeps a handle to the deleted file; drop it so the next
                // write makes the file again.
                self.close_absent_handles(h);
            }
            if let Err(e) = self.session.unpause(h).await {
                let (code, message) = classify_runtime_error(&format!("{e:#}"));
                warn!("resume failed: {e:#}");
                self.meta.lock().update(id, |m| {
                    // A pause tapped while the unpause was in flight stands: the torrent didn't
                    // start, and the planner leaves a user pause alone.
                    if m.paused_by.as_deref() == Some(PAUSED_BY_USER) {
                        return;
                    }
                    if code == ErrorCode::DiskFull {
                        // A full disk is a health state, not an error.
                        m.health = Some(HEALTH_STORAGE_FULL.to_string());
                        m.paused_by = Some(HEALTH_STORAGE_FULL.to_string());
                    } else {
                        m.last_error = Some(ErrorInfo { code, message });
                    }
                    m.queued = false;
                });
            }
        }
    }

    async fn apply_action(
        &self,
        a: Action,
        by_id: &HashMap<String, Handle20>,
        snap_gen: &HashMap<String, u64>,
    ) {
        let id = a.id().to_string();
        let expected = snap_gen.get(&id).copied().unwrap_or(0);
        match &a {
            Action::Pause { .. } | Action::Queue { .. } | Action::Park { .. } => {
                let mut applied = false;
                self.meta.lock().update(&id, |m| {
                    applied = apply_meta_action(m, expected, &a);
                });
                if !applied {
                    return;
                }
                if let Some(h) = by_id.get(&id) {
                    self.ensure_paused(h).await;
                }
            }
            Action::Resume { .. } => {
                if let Some(h) = by_id.get(&id) {
                    let stale = self
                        .meta
                        .lock()
                        .get(&id)
                        .map(|m| m.user_gen != expected)
                        .unwrap_or(true);
                    if stale {
                        return;
                    }
                    // Files gone: Needs your choice, never a silent restart that makes them again.
                    if self.files_missing(&id, h).is_some() {
                        self.meta.lock().update(&id, |m| {
                            if m.user_gen == expected {
                                m.health = Some(HEALTH_FILES_MISSING.to_string());
                                m.queued = false;
                            }
                        });
                        return;
                    }
                    let mut applied = false;
                    self.meta.lock().update(&id, |m| {
                        applied = apply_meta_action(m, expected, &a);
                    });
                    if !applied {
                        return;
                    }
                    self.ensure_running(&id, h).await;
                    self.repause_if_user_paused(&id, h).await;
                }
            }
        }
    }

    /// One governance pass: refresh counters, plan, apply, persist.
    pub async fn tick(&self) {
        let _guard = self.tick_lock.lock().await;
        // Wall-clock time since the previous pass, however it was triggered.
        let elapsed = {
            let mut last = self.last_seed_tick.lock();
            let d = last.elapsed();
            *last = Instant::now();
            d
        };
        let handles = self.handles();
        let now = now_secs();
        let cfg = self.config.lock().clone();
        let blocked = self.blocked.lock().clone();
        // URL downloads follow the same governance reasons as torrents.
        self.downloads.set_blocked(&blocked);
        let metered = self.network_metered.load(Ordering::Relaxed);
        self.downloads.account(elapsed, metered);
        let mut facts: Vec<TorrentFacts> = Vec::with_capacity(handles.len());
        let mut by_id: HashMap<String, Handle20> = HashMap::with_capacity(handles.len());
        let mut snap_gen: HashMap<String, u64> = HashMap::with_capacity(handles.len());
        // Torrents being moved are not startable, not counted against the queue and never touched.
        let moving: HashSet<String> = self.moves.lock().keys().cloned().collect();
        // Finished torrents with no file snapshot yet and magnets that gave up.
        let mut to_snapshot: Vec<(String, Handle20)> = Vec::new();
        let mut to_unsnapshot: Vec<String> = Vec::new();
        let mut gave_up: Vec<String> = Vec::new();
        // Downloading torrents with no peer or no byte yet: candidates for the reachability log line.
        let mut stuck: Vec<String> = Vec::new();

        {
            let mut meta = self.meta.lock();
            for h in &handles {
                let id = h.info_hash().as_string();
                if moving.contains(&id) {
                    // Kept in `by_id` so its metadata is not swept as stale; kept out of `facts`.
                    by_id.insert(id, h.clone());
                    continue;
                }
                if !meta.contains(&id) {
                    meta.insert(&id, default_meta(h, now));
                }
                let mut stats = h.stats();
                stats.finished = real_finished(h, &stats);
                let rq = rq_state(&stats);
                let running = is_running(rq);
                let mut changed = false;
                let Some(m) = meta.get_mut(&id) else { continue };
                let before = m.clone();
                // "Resume anyway" ends when the download finishes.
                if m.allowed_anyway && stats.finished && !m.allowed_anyway_seeding {
                    m.allowed_anyway = false;
                }

                let prev_uploaded = m.uploaded_base.saturating_add(m.last_uploaded_seen);
                let (uploaded, base, last) =
                    uploaded_total(m.uploaded_base, m.last_uploaded_seen, stats.uploaded_bytes);
                m.uploaded_base = base;
                m.last_uploaded_seen = last;
                if stats.progress_bytes > m.max_progress_bytes {
                    m.max_progress_bytes = stats.progress_bytes;
                }
                // A full disk stops a torrent with a write error. Show it as a health state, not an error:
                // the planner keeps it stopped until the space is back.
                if m.health.is_none()
                    && m.last_error.is_none()
                    && !matches!(
                        m.paused_by.as_deref(),
                        Some(PAUSED_BY_USER) | Some(PAUSED_BY_SEED_LIMIT)
                    )
                    && is_disk_full_stop(&stats)
                {
                    m.health = Some(HEALTH_STORAGE_FULL.to_string());
                    m.paused_by = Some(HEALTH_STORAGE_FULL.to_string());
                    m.queued = false;
                }
                let errored = m.last_error.is_some()
                    || (rq == RqState::Error && m.health.as_deref() != Some(HEALTH_STORAGE_FULL));
                if matches!(rq, RqState::Live | RqState::Paused) {
                    let has_snapshot = self.filehealth.lock().has(&id);
                    match snapshot_step(has_snapshot, stats.finished, m.health.is_none()) {
                        SnapshotStep::Take => to_snapshot.push((id.clone(), h.clone())),
                        SnapshotStep::Drop => to_unsnapshot.push(id.clone()),
                        SnapshotStep::Keep => {}
                    }
                }
                let state = derive_state(StateInputs {
                    rq,
                    finished: stats.finished,
                    paused_by: m.paused_by.as_deref(),
                    queued: m.queued,
                    has_error: errored,
                    resolving: false,
                });
                m.seeding_ms = accumulate_seed_ms(
                    m.seeding_ms,
                    elapsed,
                    state == TorrentState::Seeding,
                );
                // Active time, bytes by network, the finish edge. Only a torrent that is downloading
                // counts; uploads count in any state.
                {
                    let downloading = state == TorrentState::Downloading;
                    m.timing.tick(elapsed, downloading);
                    let got = {
                        let mut seen = self.progress_seen.lock();
                        let base = seen.entry(id.clone()).or_insert(None);
                        gained(base, downloading, stats.progress_bytes)
                    };
                    m.timing.add_down(got, metered);
                    m.timing.add_up(uploaded.saturating_sub(prev_uploaded), metered);
                    m.timing.observe_finished(stats.finished, now);
                }
                let ratio = if stats.progress_bytes == 0 {
                    0.0
                } else {
                    uploaded as f64 / stats.progress_bytes as f64
                };
                // A torrent with metadata that never began: no peer, no byte, for the whole timeout.
                // It gets `no_peers` like a magnet that found no one, so the planner
                // frees its slot. Peers, bytes or any pause reset the clock; Never never runs it.
                let (peers_now, fetched) = match &stats.live {
                    Some(l) => (
                        l.snapshot.peer_stats.live as u64,
                        l.snapshot.fetched_bytes,
                    ),
                    None => (0, 0),
                };
                if state == TorrentState::Downloading && (peers_now == 0 || fetched == 0) {
                    stuck.push(id.clone());
                }
                let held = stats.file_progress.iter().sum::<u64>().max(stats.progress_bytes);
                let waiting = is_waiting_for_peers(&StallInputs {
                    live: rq == RqState::Live,
                    finished: stats.finished,
                    queued: m.queued,
                    paused_by: m.paused_by.as_deref(),
                    health: m.health.as_deref(),
                    errored,
                    peers_live: peers_now,
                    held_bytes: held,
                    max_progress_bytes: m.max_progress_bytes,
                    fetched_bytes: fetched,
                });
                let (stalled_since, give_up) = stall_step(
                    m.stalled_since_ms,
                    waiting,
                    now_ms(),
                    peer_timeout_ms(cfg.peer_timeout_secs),
                );
                m.stalled_since_ms = stalled_since;
                if give_up {
                    m.health = Some(HEALTH_NO_PEERS.to_string());
                    m.stalled_since_ms = None;
                }
                facts.push(TorrentFacts {
                    id: id.clone(),
                    added_at: m.added_at,
                    finished: stats.finished,
                    running,
                    paused_by: m.paused_by.clone(),
                    queued: m.queued,
                    errored,
                    ratio,
                    seeding_secs: (m.seeding_ms / 1000) as i64,
                    limits_waived: m.limits_waived,
                    health: m.health.clone(),
                    exempt: m.allowed_anyway,
                });
                snap_gen.insert(id.clone(), m.user_gen);
                if *m != before {
                    changed = true;
                }
                if changed {
                    meta.mark_dirty();
                }
                by_id.insert(id, h.clone());
            }

            // Drop entries whose torrent is gone (for example removed by a failed restore).
            let stale: Vec<String> = meta
                .data
                .torrents
                .iter()
                .filter(|(id, m)| {
                    !by_id.contains_key(*id)
                        && !moving.contains(*id)
                        && m.pending.is_none()
                        && now - m.added_at > ORPHAN_GRACE_SECS
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in stale {
                meta.remove(&id);
            }
            self.progress_seen.lock().retain(|k, _| by_id.contains_key(k));

            // A magnet that found no one for ten minutes stops looking and shows `no_peers`, so it
            // holds no work and the service can stop. A user pause is left alone.
            let now_ms = now_ms();
            let timeout_ms = peer_timeout_ms(cfg.peer_timeout_secs);
            for (id, m) in meta.data.torrents.iter_mut() {
                let looking = m.pending.as_ref().map(|p| p.error.is_none()).unwrap_or(false);
                if !looking
                    || m.health.is_some()
                    || m.paused_by.as_deref() == Some(PAUSED_BY_USER)
                    || by_id.contains_key(id)
                {
                    continue;
                }
                if let Some(since) = m.resolving_since_ms {
                    if no_peers_due(since, now_ms, timeout_ms) {
                        m.health = Some(HEALTH_NO_PEERS.to_string());
                        gave_up.push(id.clone());
                    }
                }
            }
            if !gave_up.is_empty() {
                meta.mark_dirty();
            }
        }
        // After the meta lock: the diag log takes its own lock only to pick ids, then reads librqbit without it.
        self.log_peer_reach(&stuck, &by_id);
        for id in &gave_up {
            if let Some(t) = self.pending_tasks.lock().remove(id) {
                t.abort();
            }
        }

        // `offline` pauses URL downloads only; torrents wait for peers on their own.
        let actions = plan(&facts, &cfg.scheduler(), &torrent_blocked(&blocked));
        let structural = !actions.is_empty() || !gave_up.is_empty();
        for a in actions {
            self.apply_action(a, &by_id, &snap_gen).await;
        }
        for id in &to_unsnapshot {
            self.forget_file_snapshot(id);
        }
        for (id, h) in &to_snapshot {
            self.snapshot_files(id, h);
        }

        let should_save = {
            let meta = self.meta.lock();
            meta.is_dirty() && (structural || self.last_save.lock().elapsed() >= SOFT_SAVE_INTERVAL)
        };
        if should_save {
            self.save_meta();
        }
    }

    // ---- health: files, storage, no peers ----------------------------

    /// What the torrent knows about each file and what is on disk. A skipped or padding file is never
    /// looked up on disk.
    fn probe_files(&self, h: &Handle20, stats: &TorrentStats) -> Vec<FileProbe> {
        let folder = h.output_folder().to_path_buf();
        let only: Option<HashSet<usize>> = h.only_files().map(|o| o.into_iter().collect());
        h.with_metadata(|md| {
            md.file_infos
                .iter()
                .enumerate()
                .map(|(i, fi)| {
                    let included = only.as_ref().map(|o| o.contains(&i)).unwrap_or(true);
                    let on_disk = if included && !fi.attrs.padding {
                        stat_path(&folder.join(&fi.relative_filename))
                    } else {
                        OnDisk::Unknown
                    };
                    FileProbe {
                        index: i as u32,
                        included,
                        padding: fi.attrs.padding,
                        had_data: stats.file_progress.get(i).copied().unwrap_or(0) > 0,
                        on_disk,
                    }
                })
                .collect::<Vec<FileProbe>>()
        })
        .unwrap_or_default()
    }

    /// The probes and the per-file states of a torrent, or `None` when it can't be judged right now:
    /// it is still checking, has no verified data yet, or its folder can't be read.
    fn judge_files(
        &self,
        id: &str,
        h: &Handle20,
        stats: &TorrentStats,
    ) -> Option<(Vec<FileProbe>, Vec<(u32, FileState)>)> {
        if !matches!(rq_state(stats), RqState::Live | RqState::Paused) || stats.file_progress.is_empty() {
            return None;
        }
        let had_progress = self
            .meta
            .lock()
            .get(id)
            .map(|m| m.max_progress_bytes > 0)
            .unwrap_or(false);
        // Files found gone when the engine started have no verified bytes left in librqbit's count, but
        // they did have data: they stay missing until the user chooses.
        let lost = self.lost_files(id);
        if !had_progress && stats.progress_bytes == 0 && lost.is_empty() {
            return None;
        }
        if !folder_scannable(h.output_folder()) {
            return None;
        }
        let mut probes = self.probe_files(h, stats);
        for p in probes.iter_mut().filter(|p| lost.contains(&p.index)) {
            p.had_data = true;
        }
        let mut snapshot = self.filehealth.lock().get(id).map(|s| s.by_index());
        // Only a size change counts as changed. A file that kept its size but got a new
        // modified time (media scanner, file manager, player) gets its stamp refreshed in this pass.
        if let Some(snap) = snapshot.as_ref() {
            if let Some(next) = refresh_mtimes(&probes, stats.finished, snap) {
                let mut store = self.filehealth.lock();
                store.set(id, &next);
                if let Err(e) = store.save() {
                    warn!("could not save the file snapshot: {e}");
                }
                snapshot = Some(next);
            }
        }
        let states = classify_files(&probes, stats.finished, snapshot.as_ref());
        Some((probes, states))
    }

    /// Drops the open handle of every included file that is gone from disk, so the next write makes
    /// the file again instead of writing into the deleted file.
    fn close_absent_handles(&self, h: &Handle20) {
        let stats = h.stats();
        for p in self.probe_files(h, &stats) {
            if p.included && !p.padding && p.on_disk == OnDisk::Absent {
                if let Err(e) = h.close_file(p.index as usize) {
                    warn!("could not close the handle of file {}: {e:#}", p.index);
                }
            }
        }
    }

    /// Takes the size and time of every included file that exists and stores them in the sidecar.
    fn snapshot_files(&self, id: &str, h: &Handle20) {
        let folder = h.output_folder().to_path_buf();
        let only: Option<HashSet<usize>> = h.only_files().map(|o| o.into_iter().collect());
        let stamps: BTreeMap<u32, FileStamp> = h
            .with_metadata(|md| {
                md.file_infos
                    .iter()
                    .enumerate()
                    .filter(|(i, fi)| {
                        !fi.attrs.padding && only.as_ref().map(|o| o.contains(i)).unwrap_or(true)
                    })
                    .filter_map(|(i, fi)| match stat_path(&folder.join(&fi.relative_filename)) {
                        OnDisk::Present(stamp) => Some((i as u32, stamp)),
                        _ => None,
                    })
                    .collect::<BTreeMap<u32, FileStamp>>()
            })
            .unwrap_or_default();
        let mut store = self.filehealth.lock();
        store.set(id, &stamps);
        if let Err(e) = store.save() {
            warn!("could not save the file snapshot: {e}");
        }
    }

    /// Brings the snapshot in line after Maglev changed files itself (Remove file or Move), but only for
    /// a torrent that already has one. A snapshot describes a finished torrent: when the change left it
    /// unfinished (removing a file clears the pieces it shares with its neighbours, so the neighbours
    /// are downloaded and rewritten again) the snapshot is dropped, and the tick takes a new one on the
    /// next finished edge. Otherwise our own rewrites would show up as "Files changed".
    fn refresh_file_snapshot(&self, id: &str, h: &Handle20) {
        let has = self.filehealth.lock().has(id);
        if !has {
            return;
        }
        let stats = h.stats();
        if real_finished(h, &stats) && matches!(rq_state(&stats), RqState::Live | RqState::Paused) {
            self.snapshot_files(id, h);
        } else {
            self.forget_file_snapshot(id);
        }
    }

    fn forget_file_snapshot(&self, id: &str) {
        let mut store = self.filehealth.lock();
        if store.remove(id) {
            if let Err(e) = store.save() {
                warn!("could not save the file snapshot: {e}");
            }
        }
    }

    fn set_meta_health(&self, id: &str, tag: Option<&str>) {
        self.meta.lock().update(id, |m| {
            m.health = tag.map(str::to_string);
            if tag != Some(HEALTH_FILES_MISSING) {
                m.lost_files.clear();
            }
        });
        self.save_meta();
    }

    /// A scan's verdict, written only if it still describes the torrent. A Recheck or Pick a folder forgets
    /// the torrent and adds it back (a new handle) under the tick lock, then clears the tag; a verdict on the
    /// old handle would undo that. Holding the tick lock here, the handle is either still the one judged (no
    /// re-add has started) or a new one (the verdict is dropped). The tag must also be the one the scan read.
    /// Lock order: tick lock, then the session's handle lookup, then the meta lock; no file work.
    async fn set_health_if_current(
        &self,
        id: &str,
        judged: &Handle20,
        read: Option<&str>,
        tag: Option<&str>,
    ) -> bool {
        let _tick = self.tick_lock.lock().await;
        let same_handle = self.find(judged.info_hash()).is_some_and(|cur| Arc::ptr_eq(&cur, judged));
        if !same_handle {
            return false;
        }
        let mut written = false;
        self.meta.lock().update(id, |m| {
            if m.health.as_deref() != read {
                return;
            }
            m.health = tag.map(str::to_string);
            if tag != Some(HEALTH_FILES_MISSING) {
                m.lost_files.clear();
            }
            written = true;
        });
        drop(_tick);
        if written {
            self.save_meta();
        }
        written
    }

    /// The files found gone at engine start, while the torrent still waits for the user's choice.
    fn lost_files(&self, id: &str) -> Vec<u32> {
        self.meta
            .lock()
            .get(id)
            .filter(|m| m.health.as_deref() == Some(HEALTH_FILES_MISSING))
            .map(|m| m.lost_files.clone())
            .unwrap_or_default()
    }

    /// `scan_file_health()`: looks at the files of every torrent and sets or clears
    /// `files_missing` and `files_changed`. Returns how many torrents changed. Scans never overlap.
    pub async fn scan_file_health(&self) -> usize {
        if self.scanning.swap(true, Ordering::SeqCst) {
            return 0;
        }
        let _reset = ScanReset(&self.scanning);
        let mut changed = 0;
        for h in self.handles() {
            if self.shutting_down.load(Ordering::SeqCst) {
                break;
            }
            let id = h.info_hash().as_string();
            if self.scan_one(&id, &h).await {
                changed += 1;
            }
        }
        changed
    }

    async fn scan_one(&self, id: &str, h: &Handle20) -> bool {
        if self.moves.lock().contains_key(id) {
            return false;
        }
        let health = match self.meta.lock().get(id) {
            Some(m) => m.health.clone(),
            None => return false,
        };
        // Storage and no-peers tags belong to other owners.
        if !scan_owns(health.as_deref()) {
            return false;
        }
        let stats = h.stats();
        let Some((probes, states)) = self.judge_files(id, h, &stats) else {
            return false;
        };
        for p in probes
            .iter()
            .filter(|p| p.included && !p.padding && p.on_disk == OnDisk::Absent)
        {
            if let Err(e) = h.close_file(p.index as usize) {
                warn!("could not close the handle of file {}: {e:#}", p.index);
            }
        }
        match health_change(health.as_deref(), rollup(&states)) {
            HealthChange::Keep => false,
            HealthChange::Set(tag) => {
                if !self.set_health_if_current(id, h, health.as_deref(), Some(tag)).await {
                    return false;
                }
                self.tick_soon().await;
                true
            }
            HealthChange::ClearChanged => {
                if !self.set_health_if_current(id, h, health.as_deref(), None).await {
                    return false;
                }
                self.tick_soon().await;
                true
            }
            HealthChange::ClearMissing => {
                // Every missing file is back. Check the torrent again, then let the planner resume it.
                let rechecked =
                    tokio::time::timeout(DELETE_TIMEOUT, self.recheck_async(id, h.info_hash(), h, None)).await;
                match rechecked {
                    Ok(Ok(())) => {
                        self.set_meta_health(id, None);
                        self.tick_soon().await;
                        true
                    }
                    _ => {
                        warn!("could not recheck {id} after its files came back");
                        false
                    }
                }
            }
        }
    }

    /// `nativeScanFileHealth`: one scan now (Kotlin calls it when the app comes to the front).
    pub fn scan_file_health_now(&self) -> Result<ScanResult, EngineError> {
        let changed = self.run(DELETE_TIMEOUT, self.scan_file_health())?;
        Ok(ScanResult { changed })
    }

    /// `nativeFileHealth`: the state of every included file. A torrent that can't be judged right now
    /// (checking, nothing downloaded yet, folder not readable) reports every file `ok`.
    pub fn file_health(&self, id: &str) -> Result<FileHealthReport, EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        let h = self.find(hash).ok_or_else(EngineError::not_found)?;
        if self.moves.lock().contains_key(&id) {
            return Err(EngineError::new(
                ErrorCode::InvalidState,
                "This torrent is moving. Wait for the move to finish.",
            ));
        }
        let stats = h.stats();
        let states: Vec<(u32, FileState)> = match self.judge_files(&id, &h, &stats) {
            Some((_, states)) => states,
            None => self
                .probe_files(&h, &stats)
                .iter()
                .filter(|p| p.included && !p.padding)
                .map(|p| (p.index, FileState::Ok))
                .collect(),
        };
        Ok(FileHealthReport {
            files: states
                .into_iter()
                .map(|(index, state)| FileHealthEntry { index, state })
                .collect(),
        })
    }

    /// `nativeSetHealth`: `tag` is a health tag, or `""` to clear it.
    pub fn set_health(self: &Arc<Self>, id: &str, tag: &str) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        // A moving torrent is paused by the move and its files are being copied. Clearing a full disk
        // here would restart it in the middle of the copy (the copy frees space on the source).
        self.reject_if_moving(&id)?;
        let tag = tag.trim();
        if !tag.is_empty() && !is_health_tag(tag) {
            return Err(EngineError::new(
                ErrorCode::InvalidArgument,
                "That isn't a known health state",
            ));
        }
        let h = self.find(hash);
        {
            let mut meta = self.meta.lock();
            if !meta.contains(&id) {
                match &h {
                    Some(hh) => meta.insert(&id, default_meta(hh, now_secs())),
                    None => return Err(EngineError::not_found()),
                }
            }
        }
        // Clearing a full disk restarts a torrent in librqbit's error state. Hold the tick lock from
        // clearing the tag until that restart: a tick in between still sees the disk-full error and
        // tags the torrent storage_full again, and the restart would be undone.
        let restart_lock = match &h {
            Some(hh) if tag.is_empty() && rq_state(&hh.stats()) == RqState::Error => {
                Some(self.run(OP_TIMEOUT, self.tick_lock.lock())?)
            }
            _ => None,
        };
        if restart_lock.is_some() {
            self.reject_if_moving(&id)?;
        }
        let previous: Option<String> = self
            .meta
            .lock()
            .update(&id, |m| {
                let before = m.health.take();
                m.health = if tag.is_empty() { None } else { Some(tag.to_string()) };
                // Keep trying (and any health change) starts the stall clock over.
                m.stalled_since_ms = None;
                before
            })
            .flatten();

        if tag.is_empty() {
            match previous.as_deref() {
                Some(HEALTH_FILES_MISSING) | Some(HEALTH_STORAGE_UNAVAILABLE) => {
                    // The files_missing check runs before the torrent may resume: if files are still
                    // gone the torrent stays stopped, now under the files_missing tag.
                    if let Some(hh) = &h {
                        if self.files_missing(&id, hh).is_some() {
                            self.meta
                                .lock()
                                .update(&id, |m| m.health = Some(HEALTH_FILES_MISSING.to_string()));
                        }
                    }
                }
                Some(HEALTH_NO_PEERS) => self.restart_lookup(&id),
                Some(HEALTH_STORAGE_FULL) => {
                    if let Some(hh) = &h {
                        self.restart_after_disk_full(&id, hh)?;
                    }
                }
                _ => {}
            }
        } else if tag == HEALTH_NO_PEERS {
            if let Some(t) = self.pending_tasks.lock().remove(&id) {
                t.abort();
            }
        }
        self.save_meta();
        // tick_soon takes the tick lock itself.
        drop(restart_lock);
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(())
    }

    /// `nativeReleaseToHealth`: hands a user-paused torrent with a storage health tag (SD card gone, disk full)
    /// back to that tag without starting it. Storage coming back then starts it by itself, as if the user had
    /// never paused it. A plain resume can't do this: it refuses while the card is gone, and it treats a full
    /// disk as freed. Any other torrent is left as it is. The value says whether the torrent was handed back.
    pub fn release_to_health(&self, id: &str) -> Result<bool, EngineError> {
        let (id, _) = Self::parse_id(id)?;
        let released = self
            .meta
            .lock()
            .update(&id, |m| {
                let storage = matches!(
                    m.health.as_deref(),
                    Some(HEALTH_STORAGE_FULL) | Some(HEALTH_STORAGE_UNAVAILABLE)
                );
                if storage && m.paused_by.as_deref() == Some(PAUSED_BY_USER) {
                    m.paused_by = m.health.clone();
                    m.queued = false;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if released {
            self.save_meta();
            let _ = self.run(OP_TIMEOUT, self.tick_soon());
        }
        Ok(released)
    }

    /// Starts a magnet's metadata lookup again with a fresh ten minute clock.
    fn restart_lookup(self: &Arc<Self>, id: &str) {
        let pending = self
            .meta
            .lock()
            .update(id, |m| {
                m.resolving_since_ms = Some(now_ms());
                if let Some(p) = m.pending.as_mut() {
                    p.error = None;
                }
                m.pending.clone()
            })
            .flatten();
        if let Some(p) = pending {
            let running = self.pending_tasks.lock().contains_key(id);
            if !running {
                self.spawn_pending(id.to_string(), p);
            }
        }
    }

    /// A torrent that librqbit stopped with a write error needs a restart once the space is back.
    /// A user-paused one stays as it is until the user resumes it.
    fn restart_after_disk_full(&self, id: &str, h: &Handle20) -> Result<(), EngineError> {
        let user_paused = self
            .meta
            .lock()
            .get(id)
            .map(|m| m.paused_by.as_deref() == Some(PAUSED_BY_USER))
            .unwrap_or(false);
        // A move owns the torrent until it ends; the move's re-add starts it again.
        let moving = self.moves.lock().contains_key(id);
        if rq_state(&h.stats()) != RqState::Error || user_paused || moving {
            return Ok(());
        }
        let restarted = self.run(OP_TIMEOUT, async {
            let r = self.session.unpause(h).await;
            if r.is_ok() {
                self.repause_if_user_paused(id, h).await;
            }
            r
        })?;
        if let Err(e) = restarted {
            let (code, message) = classify_runtime_error(&format!("{e:#}"));
            warn!("could not restart {id} after the disk had space again: {e:#}");
            self.meta.lock().update(id, |m| {
                if code == ErrorCode::DiskFull {
                    m.health = Some(HEALTH_STORAGE_FULL.to_string());
                } else {
                    m.last_error = Some(ErrorInfo { code, message });
                }
            });
        }
        Ok(())
    }

    /// Runs `op` on a torrent while it is paused. A live torrent is paused first and started again
    /// afterwards, under the tick lock, as `remove_files` does. A torrent that is checking or in error
    /// is `INVALID_STATE`.
    async fn with_paused<T, E: std::fmt::Display>(
        &self,
        id: &str,
        h: &Handle20,
        op: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, EngineError> {
        let _tick = self.tick_lock.lock().await;
        self.reject_if_moving(id)?;
        let was_live = match h.stats().state {
            TorrentStatsState::Live => true,
            TorrentStatsState::Paused => false,
            _ => {
                return Err(EngineError::new(
                    ErrorCode::InvalidState,
                    "Wait until the torrent has been checked.",
                ))
            }
        };
        if was_live {
            // librqbit restarts its upload counter when a torrent goes live again.
            let uploaded_now = h.stats().uploaded_bytes;
            self.meta.lock().update(id, |m| {
                let (_, base, last) = uploaded_total(m.uploaded_base, m.last_uploaded_seen, uploaded_now);
                m.uploaded_base = base;
                m.last_uploaded_seen = last;
            });
            self.session.pause(h).await.map_err(|e| {
                let (code, message) = classify_runtime_error(&format!("{e:#}"));
                EngineError::new(code, message)
            })?;
        }
        let result = op();
        if was_live {
            if let Err(e) = self.session.unpause(h).await {
                warn!("could not restart the torrent: {e:#}");
                self.meta.lock().update(id, |m| {
                    if m.paused_by.is_none() {
                        m.queued = true;
                    }
                });
            } else {
                self.repause_if_user_paused(id, h).await;
            }
        }
        result.map_err(|e| {
            let (code, message) = classify_runtime_error(&format!("{e:#}"));
            if code == ErrorCode::Internal {
                EngineError::internal("Couldn't change those files. Try again in a moment.")
            } else {
                EngineError::new(code, message)
            }
        })
    }

    /// `nativeResolveFiles`: what the user chose for files that went missing or changed, and the
    /// Needs your choice answers. `stop`, `again` (Use same folder), `folder` (Pick a folder) and
    /// `recheck` (for changed files). A torrent held before it was added takes only `folder`.
    pub fn resolve_files(
        self: &Arc<Self>,
        id: &str,
        action: &str,
        indices_json: &str,
        dir: &str,
    ) -> Result<(), EngineError> {
        let (id, hash) = Self::parse_id(id)?;
        let Some(h) = self.find(hash) else {
            return self.resolve_held(&id, action, dir);
        };
        let busy = |why: &str| EngineError::new(ErrorCode::InvalidState, why);
        if self.moves.lock().contains_key(&id) {
            return Err(busy("This torrent is moving. Wait for the move to finish."));
        }
        if matches!(rq_state(&h.stats()), RqState::Initializing { .. }) {
            return Err(busy("Wait until the torrent has been checked."));
        }
        let bad_indices = || EngineError::new(ErrorCode::InvalidArgument, "The file choices couldn't be read");
        let parse_indices = || -> Result<Vec<u32>, EngineError> {
            let v: Vec<u32> = serde_json::from_str(indices_json).map_err(|_| bad_indices())?;
            if v.is_empty() {
                return Err(EngineError::new(ErrorCode::InvalidArgument, "Pick at least one file"));
            }
            Ok(v)
        };
        match action {
            "stop" => {
                // The remove-file path; a file that is already gone is not an error.
                let indices = parse_indices()?;
                let json = serde_json::to_string(&indices).map_err(|_| bad_indices())?;
                self.remove_files(&id, &json)?;
                let stats = h.stats();
                let found = self
                    .judge_files(&id, &h, &stats)
                    .and_then(|(_, states)| rollup(&states));
                self.set_meta_health(&id, found);
            }
            "again" => {
                let indices = parse_indices()?;
                let set = self.valid_file_set(&h, &indices)?;
                self.run(DELETE_TIMEOUT, self.with_paused(&id, &h, || h.forget_files_data(&set)))??;
                // Progress went down on purpose; the snapshot of those files is stale.
                // A resume that found the files gone left a FILES_MISSING error behind; the planner
                // never restarts an errored torrent, so it would stay stopped after "Download again".
                self.meta.lock().update(&id, |m| {
                    m.max_progress_bytes = 0;
                    if m.last_error.as_ref().map(|e| e.code) == Some(ErrorCode::FilesMissing) {
                        m.last_error = None;
                    }
                });
                self.forget_file_snapshot(&id);
                self.set_meta_health(&id, None);
            }
            "folder" => {
                self.refuse_folder_change_if_debrid_owns(&id)?;
                let picked = picked_dir(dir)?;
                let current = h.output_folder().to_path_buf();
                let only: Option<HashSet<usize>> = h.only_files().map(|o| o.into_iter().collect());
                let (file_count, rel) = h
                    .with_metadata(|md| {
                        let rel: Vec<String> = md
                            .file_infos
                            .iter()
                            .enumerate()
                            .filter(|(i, fi)| !fi.attrs.padding && only.as_ref().is_none_or(|o| o.contains(i)))
                            .map(|(_, fi)| fi.relative_filename.to_string_lossy().into_owned())
                            .collect();
                        (md.file_infos.len(), rel)
                    })
                    .map_err(|_| busy("Wait until the torrent has been checked."))?;
                let name = h.name().unwrap_or_default();
                let target = choose_torrent_dir(&picked, &name, file_count, &rel, &|p| p.exists());
                if target == current {
                    // The same folder helps only once the files are back; otherwise the choice stays open.
                    let stats = h.stats();
                    let still_gone = self
                        .judge_files(&id, &h, &stats)
                        .map(|(_, states)| states.iter().any(|(_, s)| *s == FileState::Missing))
                        .unwrap_or(true);
                    if still_gone {
                        return Err(EngineError::new(
                            ErrorCode::FilesMissing,
                            "Those files still aren't in that folder.",
                        ));
                    }
                    self.run(DELETE_TIMEOUT, self.recheck_async(&id, hash, &h, None))??;
                } else {
                    // Checked like an add: never write into an earlier install's files or a folder Maglev
                    // can't write, so the torrent is never left without a folder.
                    if foreign_file_in(&target, &rel, &can_open_for_write) {
                        return Err(foreign_folder_error());
                    }
                    probe_writable(&target).map_err(|_| {
                        EngineError::new(ErrorCode::Permission, "Maglev can't write to that folder. Pick another one.")
                    })?;
                    // Same as Move without copying: add the torrent back at the new folder and check it, so
                    // pieces already there are kept. The old files stay where they are.
                    self.run(
                        DELETE_TIMEOUT,
                        self.recheck_async(&id, hash, &h, Some(target.to_string_lossy().into_owned())),
                    )??;
                    let old = current.to_string_lossy().into_owned();
                    self.meta.lock().update(&id, |m| m.old_folder = Some(old));
                }
                self.set_meta_health(&id, None);
            }
            "recheck" => {
                self.run(DELETE_TIMEOUT, self.recheck_async(&id, hash, &h, None))??;
                self.set_meta_health(&id, None);
            }
            _ => {
                return Err(EngineError::new(
                    ErrorCode::InvalidArgument,
                    "That isn't something Maglev can do with these files",
                ))
            }
        }
        let _ = self.run(OP_TIMEOUT, self.tick_soon());
        Ok(())
    }

    /// Pick a folder for a torrent held before it was added (`files_foreign`). The chosen folder is
    /// checked like an add: the same folder again, or an earlier install's files there, keep it held and
    /// answer `PERMISSION`, so the dialog can come back. Otherwise the torrent is added there and checked;
    /// the earlier install's files stay where they are.
    ///
    /// Lock order: the debrid store is asked first with no engine lock held; the meta lock is taken twice,
    /// briefly, and never across disk work. The second section re-checks that the torrent is still held with
    /// the same `.torrent` before it switches it, so two answers at once can't both add it.
    fn resolve_held(self: &Arc<Self>, id: &str, action: &str, dir: &str) -> Result<(), EngineError> {
        self.refuse_folder_change_if_debrid_owns(id)?;
        let pending = {
            let meta = self.meta.lock();
            let m = meta.get(id).ok_or_else(EngineError::not_found)?;
            if m.health.as_deref() != Some(HEALTH_FILES_FOREIGN) {
                // Still known but no longer held: an earlier answer already gave it a folder and its add is
                // under way (it isn't in the session yet, so it came here).
                if m.pending.as_ref().is_some_and(|p| p.folder_exact) {
                    return Err(EngineError::new(ErrorCode::InvalidState, "This torrent already has a folder."));
                }
                return Err(EngineError::not_found());
            }
            m.pending.clone().ok_or_else(EngineError::not_found)?
        };
        if action != "folder" {
            return Err(EngineError::new(ErrorCode::InvalidArgument, "Pick a folder for this torrent first."));
        }
        let picked = picked_dir(dir)?;
        let bytes = std::fs::read(&pending.source)
            .map_err(|_| EngineError::internal("This torrent's info is gone. Remove it and add it again."))?;
        let (name, file_count, rel) = torrent_files(&bytes, &pending)?;
        let target = choose_torrent_dir(&picked, &name, file_count, &rel, &|p| p.exists());
        let old = pending.output_folder.clone().unwrap_or_default();
        // Picking the folder that holds the old files, or its parent (which lands in the same `<name>`
        // folder), would only meet the same files again.
        if target.as_path() == Path::new(&old) {
            return Err(EngineError::new(
                ErrorCode::Permission,
                "That folder holds the old files. Pick a different folder.",
            ));
        }
        if foreign_file_in(&target, &rel, &can_open_for_write) {
            return Err(foreign_folder_error());
        }
        probe_writable(&target)
            .map_err(|_| EngineError::new(ErrorCode::Permission, "Maglev can't write to that folder. Pick another one."))?;
        let source = pending.source.clone();
        let mut next = pending;
        next.output_folder = Some(target.to_string_lossy().into_owned());
        next.folder_exact = true;
        next.error = None;
        let mut switched = false;
        self.meta.lock().update(id, |m| {
            let still_held = m.health.as_deref() == Some(HEALTH_FILES_FOREIGN)
                && m.pending.as_ref().is_some_and(|p| p.source == source);
            if !still_held {
                return;
            }
            switched = true;
            m.pending = Some(next.clone());
            m.health = None;
            if m.paused_by.as_deref() == Some(HEALTH_FILES_FOREIGN) {
                m.paused_by = None;
            }
            m.queued = true;
            m.old_folder = (!old.is_empty()).then(|| old.clone());
        });
        if !switched {
            return Err(EngineError::new(ErrorCode::InvalidState, "This torrent already has a folder."));
        }
        self.save_meta();
        self.spawn_pending(id.to_string(), next);
        Ok(())
    }

    /// A torrent a debrid job still fetches keeps its folder: the job's own downloads write there. A job that
    /// handed the torrent over ("Download directly") no longer counts, so a torrent held at that hand-over can
    /// still be given a folder. Asked with no engine lock held, because the debrid store takes its own lock and
    /// may call back into the engine.
    fn refuse_folder_change_if_debrid_owns(&self, id: &str) -> Result<(), EngineError> {
        if self.debrid.owns_hash(id) {
            return Err(EngineError::new(
                ErrorCode::InvalidState,
                "A debrid service is downloading this torrent. Its folder can't change.",
            ));
        }
        Ok(())
    }

    /// The indices as a set, checked against the torrent's real (non-padding) files.
    fn valid_file_set(&self, h: &Handle20, indices: &[u32]) -> Result<HashSet<usize>, EngineError> {
        let valid: HashSet<usize> = h
            .with_metadata(|md| {
                md.file_infos
                    .iter()
                    .enumerate()
                    .filter(|(_, fi)| !fi.attrs.padding)
                    .map(|(i, _)| i)
                    .collect::<HashSet<usize>>()
            })
            .map_err(|_| EngineError::not_found())?;
        let mut set = HashSet::with_capacity(indices.len());
        for i in indices {
            let idx = *i as usize;
            if !valid.contains(&idx) {
                return Err(EngineError::new(
                    ErrorCode::InvalidArgument,
                    "One of those files isn't in the torrent",
                ));
            }
            set.insert(idx);
        }
        Ok(set)
    }

    // ---- shutdown -------------------------------------------------------------------------------

    pub fn shutdown(&self) -> Result<(), EngineError> {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(t) = self.tick_task.lock().take() {
            t.abort();
        }
        if let Some(t) = self.debrid_task.lock().take() {
            t.abort();
        }
        for (_, t) in self.pending_tasks.lock().drain() {
            t.abort();
        }
        self.stream.stop();
        self.downloads.shutdown();
        self.save_meta();
        let rt = self.runtime.lock().take();
        if let Some(rt) = rt {
            // Session::stop pauses every torrent, cancels all tasks and waits a second for them to end.
            let _ = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(8), self.session.stop()).await
            });
            rt.shutdown_timeout(Duration::from_secs(3));
        }
        Ok(())
    }

    // ---- URL downloads -------------------------------------------------------------

    /// `Range: bytes=0-0` probe of a link for the add sheet. Nothing is stored.
    pub fn probe_url(&self, url: &str, options_json: &str, timeout_ms: i64) -> Result<ProbeResult, EngineError> {
        let limit = Duration::from_millis(timeout_ms.clamp(1_000, 60_000) as u64);
        self.run(limit, self.downloads.probe_url(url, options_json))?
    }

    /// Reads an HLS or DASH link for the add sheet: qualities, audio tracks, estimates. Nothing is stored.
    pub fn probe_stream(
        &self,
        url: &str,
        options_json: &str,
        timeout_ms: i64,
    ) -> Result<crate::http_dl::stream::plan::StreamProbe, EngineError> {
        let limit = Duration::from_millis(timeout_ms.clamp(1_000, 60_000) as u64);
        self.run(limit, self.downloads.probe_stream(url, options_json))?
    }

    /// Kotlin joined (or failed to join) the video and audio parts of a stream download. An empty `message` is none.
    pub fn finish_mux(&self, id: &str, ok: bool, message: &str) -> Result<(), EngineError> {
        self.downloads.finish_mux(id, ok, if message.is_empty() { None } else { Some(message) })
    }

    /// Kotlin's progress of a sound conversion, in thousandths (negative = unknown).
    pub fn set_mux_progress(&self, id: &str, permille: i32) -> Result<(), EngineError> {
        self.downloads.set_mux_progress(id, permille)
    }

    pub fn add_download(&self, url: &str, options_json: &str) -> Result<AddedDownload, EngineError> {
        match self.downloads.add(url, options_json) {
            // The same link pasted again while that download waits for a new link (after a restart the saved link
            // has no signed query): refresh it instead of adding a second one.
            Err(e) if e.code == ErrorCode::Duplicate && e.id.as_deref().is_some_and(|id| self.downloads.is_needs_link(id)) => {
                let id = e.id.clone().unwrap_or_default();
                self.run(Duration::from_secs(60), self.downloads.refresh_url(&id, url, options_json))??;
                Ok(AddedDownload { id })
            }
            other => other,
        }
    }

    /// The user allows the typed host of a download that failed with `LAN_ADDRESS`. The caller retries afterwards.
    pub fn allow_lan_host(&self, id: &str) -> Result<(), EngineError> {
        self.run(Duration::from_secs(15), self.downloads.allow_lan_host(id))?
    }

    pub fn pause_download(&self, id: &str) -> Result<(), EngineError> {
        self.downloads.pause(id)
    }

    pub fn resume_download(&self, id: &str) -> Result<(), EngineError> {
        self.downloads.resume(id)
    }

    pub fn resume_download_anyway(&self, id: &str) -> Result<(), EngineError> {
        self.downloads.resume_anyway(id)
    }

    pub fn retry_download(&self, id: &str) -> Result<(), EngineError> {
        self.downloads.retry(id)
    }

    pub fn remove_download(&self, id: &str, delete_files: bool) -> Result<(), EngineError> {
        self.downloads.remove(id, delete_files)
    }

    pub fn refresh_download_url(&self, id: &str, url: &str, options_json: &str) -> Result<(), EngineError> {
        self.run(Duration::from_secs(60), self.downloads.refresh_url(id, url, options_json))?
    }

    pub fn set_download_limits(&self, id: &str, json: &str) -> Result<(), EngineError> {
        self.downloads.set_limits(id, json)
    }

    pub fn version() -> String {
        serde_json::json!({ "engine": "librqbit", "version": librqbit::version() }).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_in_use_is_detected_case_insensitively() {
        assert!(is_addr_in_use("error starting TCP listener: Address already in use (os error 98)"));
        assert!(is_addr_in_use("address already in use"));
        assert!(!is_addr_in_use("permission denied"));
    }

    #[test]
    fn busy_port_warning_matches_the_contract() {
        assert_eq!(
            busy_port_warning(6881),
            "Port 6881 is used by another app, so Maglev picked a free port for now. Change it in Settings > Network > Incoming port if you need a fixed one."
        );
    }

    #[test]
    fn warnings_join_with_a_space() {
        assert_eq!(join_warnings(None, "b".into()), "b");
        assert_eq!(join_warnings(Some("a.".into()), "b".into()), "a. b");
    }

    #[test]
    fn free_port_config_changes_only_the_port() {
        let mut cfg = NativeConfig::default();
        cfg.listen_port = 6881;
        cfg.enable_upnp = !cfg.enable_upnp;
        cfg.download_limit_bps = 1234;
        let retry = free_port_config(&cfg);
        assert_eq!(retry.listen_port, 0);
        let mut expect = cfg.clone();
        expect.listen_port = 0;
        assert_eq!(retry, expect);
        assert_eq!(cfg.listen_port, 6881);
    }

    #[test]
    fn session_start_error_keeps_the_busy_port_message_when_retry_fails() {
        let e = session_start_error("Address already in use");
        assert!(e.message.contains("already in use"));
        assert!(session_start_error("boom").message.contains("couldn't start"));
    }

    #[test]
    fn file_urls_escape_url_syntax_characters() {
        assert_eq!(file_url("/a/b.txt"), "file:///a/b.txt");
        assert_eq!(file_url("/a b/c#d?e%f"), "file:///a%20b/c%23d%3Fe%25f");
    }

    #[test]
    fn web_seed_host_drops_scheme_path_and_credentials() {
        assert_eq!(web_seed_host("https://mirror.example.org/pub/x.iso"), "mirror.example.org");
        assert_eq!(web_seed_host("http://u:p@host.test:8080/a?b=1"), "host.test:8080");
        assert_eq!(web_seed_host("http://[::1]:80/"), "[::1]:80");
        assert_eq!(web_seed_host("http://host.test"), "host.test");
    }

    #[test]
    fn rates_need_a_sample_at_least_200ms_old() {
        let t0 = Instant::now();
        assert_eq!(rates_since(None, t0, 100, 50), (0, 0));
        assert_eq!(rates_since(Some(&(0, 0, t0)), t0, 100, 50), (0, 0));
        let later = t0 + Duration::from_secs(2);
        assert_eq!(rates_since(Some(&(100, 0, t0)), later, 300, 40), (100, 20));
    }

    #[test]
    fn bps_zero_means_unlimited_and_large_values_clamp() {
        assert!(nonzero_bps(0).is_none());
        assert_eq!(nonzero_bps(1000).unwrap().get(), 1000);
        assert_eq!(nonzero_bps(u64::MAX).unwrap().get(), u32::MAX);
    }

    #[test]
    fn apply_meta_action_skips_when_user_gen_changed() {
        let mut m = TorrentMeta::default();
        m.paused_by = Some(PAUSED_BY_USER.to_string());
        m.user_gen = 2;
        // Stale snapshot (gen 1) must not relabel a user pause as wifi_only or resume it.
        assert!(!apply_meta_action(
            &mut m,
            1,
            &Action::Pause { id: "a".into(), reason: "wifi_only".into() }
        ));
        assert_eq!(m.paused_by.as_deref(), Some(PAUSED_BY_USER));
        assert!(!apply_meta_action(&mut m, 1, &Action::Resume { id: "a".into() }));
        assert_eq!(m.paused_by.as_deref(), Some(PAUSED_BY_USER));
        assert!(!apply_meta_action(&mut m, 1, &Action::Queue { id: "a".into() }));
        assert!(!m.queued);
        assert!(!apply_meta_action(&mut m, 1, &Action::Park { id: "a".into() }));
        assert_eq!(m.paused_by.as_deref(), Some(PAUSED_BY_USER));

        // Matching generation applies cleanly.
        assert!(apply_meta_action(&mut m, 2, &Action::Queue { id: "a".into() }));
        assert_eq!(m.paused_by, None);
        assert!(m.queued);
        assert!(apply_meta_action(
            &mut m,
            2,
            &Action::Pause { id: "a".into(), reason: "wifi_only".into() }
        ));
        assert_eq!(m.paused_by.as_deref(), Some("wifi_only"));
        assert!(!m.queued);
    }

    #[test]
    fn rules_apply_promptly_to_other_torrents_while_a_move_runs() {
        let base = std::env::temp_dir().join(format!("maglev-move-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sess = base.join("session");
        let dl = base.join("dl");
        std::fs::create_dir_all(&sess).unwrap();
        std::fs::create_dir_all(&dl).unwrap();

        let cfg = r#"{"listen_port":0,"enable_upnp":false,"enable_dht":false,"enable_lsd":false}"#;
        let engine = MaglevEngine::new(cfg, sess.to_str().unwrap(), dl.to_str().unwrap()).unwrap();
        engine.set_transfers_allowed(true, STARTUP_HOLD).unwrap();

        // Single-file local torrents with no trackers, so no network traffic runs.
        let add = |file: &str, bencoded: &[u8], queued: bool| -> String {
            let tpath = base.join(file);
            std::fs::write(&tpath, bencoded).unwrap();
            let resolved = engine
                .run(
                    Duration::from_secs(10),
                    engine.resolve_source(&Source::File(tpath.to_string_lossy().into_owned()), "", None),
                )
                .unwrap()
                .unwrap();
            let id = resolved.info_hash.clone();
            // Like a real add, stamp `added_at`. With the default 0 a governance tick that lands between this
            // insert and the add taking effect treats the entry as an orphan, sweeps it, and then rebuilds it
            // from the paused handle as a user pause.
            engine.meta.lock().insert(
                &id,
                TorrentMeta { added_at: now_secs(), timing: Timing::new(), queued, ..Default::default() },
            );
            engine
                .run(Duration::from_secs(10), engine.add_resolved(&resolved, &AddOptions::default()))
                .unwrap()
                .unwrap();
            id
        };
        let tid = add(
            "a.torrent",
            b"d4:infod6:lengthi16384e4:name5:a.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee",
            true,
        );
        let mid = add(
            "b.torrent",
            b"d4:infod6:lengthi16384e4:name5:b.bin12:piece lengthi16384e6:pieces20:abcdefghijabcdefghijee",
            false,
        );
        assert_ne!(tid, mid);
        assert_eq!(engine.meta.lock().get(&tid).and_then(|m| m.paused_by.as_deref()), None);

        // The state a real move holds while it copies: the torrent is marked MOVING, its handle was paused
        // under the tick lock, and the tick lock has been let go (do_move's first locked step, then the copy).
        let (_, mhash) = MaglevEngine::parse_id(&mid).unwrap();
        let mh = engine.find(mhash).unwrap();
        engine.moves.lock().insert(
            mid.clone(),
            Arc::new(MoveEntry {
                progress: Arc::new(MoveProgress::new(16384)),
                name: "b.bin".to_string(),
                total_bytes: 16384,
                progress_bytes: 0,
                finished: false,
                folder: dl.to_string_lossy().into_owned(),
            }),
        );
        engine
            .run(OP_TIMEOUT, async {
                let _tick = engine.tick_lock.lock().await;
                engine.ensure_paused(&mh).await;
            })
            .unwrap();
        engine.meta.lock().update(&mid, |m| m.health = Some(HEALTH_STORAGE_FULL.to_string()));

        // Rules reach the other torrent at once, not after the copy (OP_TIMEOUT is 20 s).
        let quick = Duration::from_secs(5);
        let started = Instant::now();
        engine.set_transfers_allowed(false, "vpn_required").unwrap();
        assert!(started.elapsed() < quick, "a rule waited {:?}", started.elapsed());
        assert_eq!(
            engine.meta.lock().get(&tid).and_then(|m| m.paused_by.as_deref()),
            Some("vpn_required"),
        );

        let started = Instant::now();
        engine.set_transfers_allowed(true, "vpn_required").unwrap();
        assert!(started.elapsed() < quick, "a rule waited {:?}", started.elapsed());
        assert_eq!(
            engine.meta.lock().get(&tid).and_then(|m| m.paused_by.as_deref()),
            None,
        );

        // The copy frees space on the old folder, so the free-space poll may try to clear storage_full.
        // That must not restart the torrent mid-copy: it is refused and the tag stays.
        let busy = |r: Result<(), EngineError>| matches!(r, Err(e) if e.code == ErrorCode::Unsupported);
        assert!(busy(engine.set_health(&mid, "")));
        assert_eq!(
            engine.meta.lock().get(&mid).and_then(|m| m.health.clone()).as_deref(),
            Some(HEALTH_STORAGE_FULL),
        );
        // Every path that takes the tick lock and then touches the handle checks for the move after the lock.
        // The file scan's recheck (files came back) is one of them.
        assert!(busy(engine.run(OP_TIMEOUT, engine.recheck_async(&mid, mhash, &mh, None)).unwrap()));
        assert!(busy(engine.run(OP_TIMEOUT, engine.restart_peer_sources(&mid, &mh)).unwrap()));
        assert!(busy(
            engine
                .run(OP_TIMEOUT, engine.with_paused(&mid, &mh, || Ok::<(), String>(())))
                .unwrap()
        ));
        assert!(engine.find(mhash).is_some(), "the moving torrent was forgotten");

        engine.moves.lock().clear();
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn magnet_pending_captures_sort_setting_at_add_time() {
        let base = std::env::temp_dir().join(format!("maglev-magnet-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sess = base.join("session");
        let dl = base.join("dl");
        std::fs::create_dir_all(&sess).unwrap();
        std::fs::create_dir_all(&dl).unwrap();

        let cfg = r#"{"listen_port":0,"enable_upnp":false,"enable_dht":false,"enable_lsd":false,"sort_by_type":{"enabled":true}}"#;
        let engine = MaglevEngine::new(cfg, sess.to_str().unwrap(), dl.to_str().unwrap()).unwrap();
        let added = engine
            .add_torrent("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567", r#"{"paused":true}"#)
            .unwrap();
        let off_cfg = r#"{"listen_port":0,"enable_upnp":false,"enable_dht":false,"enable_lsd":false,"sort_by_type":{"enabled":false}}"#;
        engine.apply_config(off_cfg).unwrap();
        let pending_sort = engine
            .meta
            .lock()
            .get(&added.id)
            .and_then(|m| m.pending.as_ref().and_then(|p| p.sort));
        assert_eq!(pending_sort, Some(true));

        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    fn debrid_test_engine(name: &str) -> (Arc<MaglevEngine>, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("maglev-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sess = base.join("session");
        let dl = base.join("dl");
        std::fs::create_dir_all(&sess).unwrap();
        std::fs::create_dir_all(&dl).unwrap();
        let cfg = r#"{"listen_port":0,"enable_upnp":false,"enable_dht":false,"enable_lsd":false}"#;
        (MaglevEngine::new(cfg, sess.to_str().unwrap(), dl.to_str().unwrap()).unwrap(), base)
    }

    fn debrid_job(n: u32, phase: crate::debrid::machine::Phase) -> crate::debrid::machine::Job {
        let hash = format!("{n:040x}");
        let mut j = crate::debrid::machine::Job::new(
            format!("dj_test_{n}"),
            crate::debrid::Service::TorBox,
            format!("magnet:?xt=urn:btih:{hash}"),
            hash,
            now_secs(),
        );
        j.phase = phase;
        j
    }

    // The snapshot (`list`) and "Download with Maglev instead" ran into each other: one held `meta` and waited for the
    // job store, the other the reverse. Both run in a loop here; a deadlock fails on the timeout instead of hanging.
    #[test]
    fn list_and_a_debrid_hand_over_never_deadlock() {
        let (engine, base) = debrid_test_engine("debrid-abba");
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let lister = {
            let (e, done) = (engine.clone(), done.clone());
            std::thread::spawn(move || {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    e.list().unwrap();
                }
            })
        };
        let hander = {
            let e = engine.clone();
            std::thread::spawn(move || {
                for n in 1..=150 {
                    let j = debrid_job(n, crate::debrid::machine::Phase::Ask);
                    let id = j.id.clone();
                    e.debrid.insert_for_test(j);
                    e.debrid.hand_to_torrent(&id).unwrap();
                }
                let _ = tx.send(());
            })
        };
        let finished = rx.recv_timeout(Duration::from_secs(60));
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(finished.is_ok(), "list and hand_to_torrent deadlocked");
        hander.join().unwrap();
        lister.join().unwrap();
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    // A .torrent file shows its hash only once read: one a debrid job already fetches is refused like its magnet.
    #[test]
    fn a_torrent_file_a_debrid_job_owns_is_refused() {
        let (engine, base) = debrid_test_engine("debrid-file-dup");
        let bytes: &[u8] = b"d4:infod6:lengthi16384e4:name5:a.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let tpath = base.join("a.torrent");
        std::fs::write(&tpath, bytes).unwrap();
        let resolved = engine
            .run(Duration::from_secs(10), engine.resolve_source(&Source::File(tpath.to_string_lossy().into_owned()), "", None))
            .unwrap()
            .unwrap();
        let mut j = debrid_job(1, crate::debrid::machine::Phase::Cloud);
        j.infohash = resolved.info_hash.to_ascii_lowercase();
        engine.debrid.insert_for_test(j);
        let err = match engine.add_torrent(&tpath.to_string_lossy(), r#"{"paused":true}"#) {
            Err(e) => e,
            Ok(_) => panic!("the .torrent file was added beside its debrid job"),
        };
        assert_eq!(err.code, ErrorCode::Duplicate);
        assert_eq!(err.message, EngineError::duplicate_in_debrid("x").message);
        assert!(engine.meta.lock().get(&resolved.info_hash.to_ascii_lowercase()).is_none());
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A single-file `.torrent` whose file is already in `dl`, read-only: an earlier install's file, as this
    /// install sees it (it can't be opened for writing). Returns the torrent's path, its id and the file.
    #[cfg(unix)]
    fn foreign_setup(engine: &Arc<MaglevEngine>, base: &Path) -> (PathBuf, String, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let bytes: &[u8] = b"d4:infod6:lengthi16384e4:name5:f.bin12:piece lengthi16384e6:pieces20:ffffffffffffffffffffee";
        let tpath = base.join("f.torrent");
        std::fs::write(&tpath, bytes).unwrap();
        let resolved = engine
            .run(Duration::from_secs(10), engine.resolve_source(&Source::File(tpath.to_string_lossy().into_owned()), "", None))
            .unwrap()
            .unwrap();
        let file = base.join("dl").join("f.bin");
        std::fs::write(&file, b"old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        (tpath, resolved.info_hash.to_ascii_lowercase(), file)
    }

    #[cfg(unix)]
    fn unlock(file: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644));
    }

    // An earlier install's file in the torrent's folder: the add holds the torrent for the user's choice. No numbered
    // folder, nothing in the session, the file untouched. The same folder is refused; another folder adds it there.
    #[cfg(unix)]
    #[test]
    fn a_foreign_file_holds_the_torrent_until_a_folder_is_picked() {
        let (engine, base) = debrid_test_engine("foreign-hold");
        let (tpath, id, file) = foreign_setup(&engine, &base);
        if can_open_for_write(&file) {
            // Running as root: read-only files are still writable, so there is nothing to check.
            unlock(&file);
            let _ = engine.shutdown();
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let dl = base.join("dl");
        let opts = serde_json::json!({ "output_folder": dl.to_string_lossy(), "sort": false }).to_string();
        let added = engine.add_torrent(&tpath.to_string_lossy(), &opts).unwrap();
        assert_eq!(added.needs_choice.as_deref(), Some(HEALTH_FILES_FOREIGN));
        let (_, hash) = MaglevEngine::parse_id(&id).unwrap();
        assert!(engine.find(hash).is_none(), "a held torrent never enters the session");
        assert!(!dl.join("f.bin (1)").exists(), "no numbered folder");
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert!(held_torrent_path(&engine.session_dir, &id).exists());
        {
            let meta = engine.meta.lock();
            let m = meta.get(&id).unwrap();
            assert_eq!(m.health.as_deref(), Some(HEALTH_FILES_FOREIGN));
            let p = m.pending.as_ref().unwrap();
            assert!(p.folder_exact && p.total_bytes == 16384);
            let (state, by, _) = pending_view(m.health.as_deref(), m.paused_by.as_deref(), false, None, now_ms());
            assert_eq!((state, by.as_deref()), (TorrentState::Paused, Some(HEALTH_FILES_FOREIGN)));
        }
        // A user Pause (Pause all reaches it the same way) leaves the hold's own tag, so Pick a folder still starts it.
        engine.pause(&id).unwrap();
        assert_eq!(engine.meta.lock().get(&id).unwrap().paused_by.as_deref(), Some(HEALTH_FILES_FOREIGN));
        // Only `folder` answers a held torrent, and its own folder again is refused.
        assert_eq!(engine.resolve_files(&id, "again", "[0]", "").unwrap_err().code, ErrorCode::InvalidArgument);
        let same = engine.resolve_files(&id, "folder", "[]", &dl.to_string_lossy()).unwrap_err();
        assert_eq!(same.code, ErrorCode::Permission);
        assert!(same.message.contains("holds the old files"), "{}", same.message);
        assert_eq!(engine.meta.lock().get(&id).unwrap().health.as_deref(), Some(HEALTH_FILES_FOREIGN));
        // The type folder recorded when it was held survives the add that follows the choice.
        engine.meta.lock().update(&id, |m| m.sorted_into = Some("Movies".to_string()));
        // Another folder: the torrent is added there, and the old folder is remembered for the page.
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        engine.resolve_files(&id, "folder", "[]", &other.to_string_lossy()).unwrap();
        {
            let meta = engine.meta.lock();
            let m = meta.get(&id).unwrap();
            assert_eq!(m.health, None);
            assert_eq!(m.old_folder.as_deref(), Some(dl.to_string_lossy().as_ref()));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while engine.find(hash).is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let h = engine.find(hash).expect("added at the picked folder");
        assert_eq!(h.output_folder(), other.as_path());
        assert_eq!(std::fs::read(&file).unwrap(), b"old", "the earlier install's file stays as it was");
        // The record is written right after the add; give it a moment.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while engine.meta.lock().get(&id).is_some_and(|m| m.pending.is_some()) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        {
            let meta = engine.meta.lock();
            let m = meta.get(&id).unwrap();
            assert!(m.pending.is_none());
            assert_eq!(m.sorted_into.as_deref(), Some("Movies"));
            assert_eq!(m.paused_by, None, "nothing left it paused");
        }
        assert!(!held_torrent_path(&engine.session_dir, &id).exists(), "the saved copy is gone once added");
        unlock(&file);
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    // A second folder answer while the first one's add is still under way says so, instead of "gone".
    #[test]
    fn a_second_folder_answer_says_the_torrent_already_has_one() {
        let (engine, base) = debrid_test_engine("foreign-twice");
        let id = "1111111111111111111111111111111111111111".to_string();
        let pending = PendingAdd {
            source: held_torrent_path(&engine.session_dir, &id).to_string_lossy().into_owned(),
            name: None,
            only_files: None,
            output_folder: Some(base.join("picked").to_string_lossy().into_owned()),
            sequential: false,
            file_priorities: None,
            error: None,
            sort: Some(false),
            category: None,
            sort_folders: None,
            folder_exact: true,
            total_bytes: 0,
        };
        engine
            .meta
            .lock()
            .insert(&id, TorrentMeta { added_at: now_secs(), pending: Some(pending), ..Default::default() });
        let err = engine.resolve_files(&id, "folder", "[]", &base.to_string_lossy()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert_eq!(err.message, "This torrent already has a folder.");
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    // Files skipped with per-file choices are never opened, so they don't count in a held torrent's checks.
    #[test]
    fn held_torrent_files_leave_out_skipped_files() {
        let bytes: &[u8] = b"d4:infod5:filesld6:lengthi8e4:pathl5:a.bineed6:lengthi8e4:pathl5:b.bineee4:name1:x12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let mut p = PendingAdd {
            source: String::new(),
            name: None,
            only_files: None,
            output_folder: None,
            sequential: false,
            file_priorities: Some(vec![crate::priority::FilePriorityEntry {
                index: 1,
                priority: crate::priority::FilePriority::Skip,
            }]),
            error: None,
            sort: None,
            category: None,
            sort_folders: None,
            folder_exact: true,
            total_bytes: 0,
        };
        let (name, count, rel) = torrent_files(bytes, &p).unwrap();
        assert_eq!((name.as_str(), count, rel), ("x", 2, vec!["a.bin".to_string()]));
        p.file_priorities = None;
        p.only_files = Some(vec![1]);
        assert_eq!(torrent_files(bytes, &p).unwrap().2, vec!["b.bin".to_string()]);
        p.only_files = None;
        assert_eq!(torrent_files(bytes, &p).unwrap().2.len(), 2);
    }

    // Saved `.torrent` copies that no record reads any more are deleted at start; one still waiting stays.
    #[test]
    fn orphaned_held_copies_are_swept_at_start() {
        let base = std::env::temp_dir().join(format!("maglev-held-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let held = base.join("held");
        std::fs::create_dir_all(&held).unwrap();
        let mut meta = MetaStore::load(&base);
        let kept = held_torrent_path(&base, "aaaa");
        let orphan = held_torrent_path(&base, "bbbb");
        std::fs::write(&kept, b"x").unwrap();
        std::fs::write(&orphan, b"x").unwrap();
        meta.insert(
            "aaaa",
            TorrentMeta {
                pending: Some(PendingAdd {
                    source: kept.to_string_lossy().into_owned(),
                    name: None,
                    only_files: None,
                    output_folder: None,
                    sequential: false,
                    file_priorities: None,
                    error: None,
                    sort: None,
                    category: None,
                    sort_folders: None,
                    folder_exact: true,
                    total_bytes: 0,
                }),
                ..Default::default()
            },
        );
        sweep_held_torrents(&base, &meta);
        assert!(kept.exists() && !orphan.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    // "Download directly" on a debrid job that meets an earlier install's files is a background add: held, no
    // answer that asks (the hand-over returns only the id), and the folder can then be chosen, because the job
    // that handed it over no longer owns it.
    #[cfg(unix)]
    #[test]
    fn a_debrid_hand_over_onto_foreign_files_is_held() {
        let (engine, base) = debrid_test_engine("foreign-debrid");
        let (tpath, id, file) = foreign_setup(&engine, &base);
        if can_open_for_write(&file) {
            unlock(&file);
            let _ = engine.shutdown();
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let mut j = debrid_job(7, crate::debrid::machine::Phase::Cloud);
        j.source = tpath.to_string_lossy().into_owned();
        j.infohash = id.clone();
        j.folder = base.join("dl").to_string_lossy().into_owned();
        let job_id = j.id.clone();
        engine.debrid.insert_for_test(j);
        assert!(engine.debrid.owns_hash(&id));
        assert_eq!(engine.debrid.hand_to_torrent(&job_id).unwrap(), id);
        let (_, hash) = MaglevEngine::parse_id(&id).unwrap();
        assert!(engine.find(hash).is_none());
        assert_eq!(engine.meta.lock().get(&id).unwrap().health.as_deref(), Some(HEALTH_FILES_FOREIGN));
        assert!(!engine.debrid.owns_hash(&id), "the job handed the torrent over");
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        engine.resolve_files(&id, "folder", "[]", &other.to_string_lossy()).unwrap();
        unlock(&file);
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    // A torrent a debrid job still fetches keeps its folder.
    #[test]
    fn a_folder_change_is_refused_while_a_debrid_job_owns_the_torrent() {
        let (engine, base) = debrid_test_engine("foreign-owned");
        let j = debrid_job(9, crate::debrid::machine::Phase::Cloud);
        let hash = j.infohash.clone();
        engine.debrid.insert_for_test(j);
        let err = engine.resolve_files(&hash, "folder", "[]", &base.to_string_lossy()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn magnet_keeps_type_folder_name_from_add_time() {
        let base = std::env::temp_dir().join(format!("maglev-magnet-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sess = base.join("session");
        let dl = base.join("dl");
        std::fs::create_dir_all(&sess).unwrap();
        std::fs::create_dir_all(&dl).unwrap();

        let cfg = r#"{"listen_port":0,"enable_upnp":false,"enable_dht":false,"enable_lsd":false,"sort_by_type":{"enabled":true}}"#;
        let engine = MaglevEngine::new(cfg, sess.to_str().unwrap(), dl.to_str().unwrap()).unwrap();
        let added = engine
            .add_torrent("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567", r#"{"paused":true}"#)
            .unwrap();
        let renamed = r#"{"listen_port":0,"enable_upnp":false,"enable_dht":false,"enable_lsd":false,"sort_by_type":{"enabled":true,"folders":{"videos":"Films"}}}"#;
        engine.apply_config(renamed).unwrap();
        assert_eq!(engine.config.lock().sort_by_type.folders.videos, "Films");

        let frozen = engine
            .meta
            .lock()
            .get(&added.id)
            .and_then(|m| m.pending.as_ref().and_then(|p| p.sort_folders.clone()))
            .expect("folder names are kept with the pending add");
        let files = vec![crate::sort::PreviewFile { name: "clip.mp4".into(), size: 1 << 30 }];
        assert_eq!(pick_type_folder(&frozen, None, &files).as_deref(), Some("Videos"));
        assert_eq!(pick_type_folder(&frozen, Some("videos"), &files).as_deref(), Some("Videos"));
        let live = engine.config.lock().sort_by_type.folders.clone();
        assert_eq!(pick_type_folder(&live, None, &files).as_deref(), Some("Films"));

        let _ = engine.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// The type folder name for a torrent: the category chosen at Add (an id or an already cleaned
/// name), else the category its files point to. Names come from `folders`, which the caller passes
/// as the set frozen at Add, so a later rename in Settings cannot change the result.
fn pick_type_folder(
    folders: &crate::config::SortByTypeFolders,
    category: Option<&str>,
    files: &[crate::sort::PreviewFile],
) -> Option<String> {
    category
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if let Some(cat) = crate::sort::Category::from_id(trimmed) {
                Some(folders.folder_for(cat).to_string())
            } else {
                let c = crate::config::clean_folder_name(trimmed);
                (!c.is_empty()).then_some(c)
            }
        })
        .or_else(|| crate::sort::torrent_category(files).map(|c| folders.folder_for(c).to_string()))
}

/// Applies a scheduler action to a torrent's metadata only if no user pause/resume bumped `user_gen`
/// since the tick took its snapshot. Returns true if applied.
fn apply_meta_action(m: &mut TorrentMeta, expected_gen: u64, a: &Action) -> bool {
    if m.user_gen != expected_gen {
        return false;
    }
    match a {
        Action::Pause { reason, .. } => {
            m.paused_by = Some(reason.clone());
            m.queued = false;
        }
        Action::Queue { .. } => {
            m.paused_by = None;
            m.queued = true;
        }
        Action::Park { .. } | Action::Resume { .. } => {
            m.paused_by = None;
            m.queued = false;
        }
    }
    true
}

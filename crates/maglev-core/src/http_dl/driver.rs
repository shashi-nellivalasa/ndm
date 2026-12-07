//! The IO half of URL downloads: reqwest requests, the part file, the sidecar,
//! the persisted download list and the governance pass. Every decision comes from `machine::step` and `rules`.
//!
//! One download is one tokio task (`transfer`) on the engine's runtime. A task only reads and writes through
//! `Downloads::dispatch`, which runs the machine and executes the effects that need the whole list (cancel,
//! rename, delete, flush). Pause, governance and remove abort the task; positions are only advanced after
//! the bytes are written, so an abort at any `await` leaves the part file and the sidecar consistent.
//!
//! API verified against reqwest 0.13 (docs.rs/reqwest/0.13): `Client::builder`, `ClientBuilder::{redirect,
//! connect_timeout, read_timeout, user_agent, proxy}`, `redirect::Policy::custom`, `redirect::Attempt::{url,
//! stop, error}`, `RequestBuilder::{header, basic_auth, send}`, `Response::{status, headers, url,
//! chunk}`. `chunk()` needs no cargo feature, so only the `rustls` feature that librqbit already turns on is used.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use librqbit::Session;
use parking_lot::Mutex;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, COOKIE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE, REFERER, RETRY_AFTER, USER_AGENT,
};
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tracing::warn;

use super::content_disposition::{choose_name, sanitize_filename, unique_name};
use super::machine::{step, DlError, Effect, Event, Notice, PauseReason, State, MAX_ATTEMPTS, MAX_STALL_ATTEMPTS};
use super::rules::{
    backoff_delay, backups_to_delete, bare_resume_holds, classify_probe, fits, has_secret_query, judge_get, overruns, pace_delay,
    is_lan_host, overlap_slices, parse_content_range, slot_free, stall_floor, waiting_for_server, Headers, LanScope, ProbeInfo, ProbeVerdict, Reply, StallCheck,
    StallClock, SPEED_QUIET,
};
use super::sidecar::{complete_ranges, final_path, part_path, safe_url, sidecar_path, Segment, Sidecar};
use super::redirect::{send_following, CookiePicker};
use super::stream::fetch::{host_lower, pick_cookie};
use super::stream::{PartsSpec, StreamError, StreamKind, StreamRec, StreamSpec, PART_CHUNK};
use crate::error::{EngineError, ErrorCode};
use crate::meta::write_atomic;
use crate::timing::{gained, Timing};

/// How many link downloads transfer at once until the engine passes `max_active_downloads` (0 = no limit).
/// Torrents have their own plan (`scheduler.rs`).
pub const DEFAULT_MAX_ACTIVE_DOWNLOADS: u32 = 3;
/// How long one wait for the next chunk lasts before the stall rule looks at the clock again.
const STALL_TICK: Duration = Duration::from_secs(5);
const STORE_FILE: &str = "maglev-downloads.json";
const SIDECAR_FLUSH: Duration = Duration::from_secs(2);
const REPORT_EVERY: Duration = Duration::from_millis(250);
const USER_AGENT_DEFAULT: &str = "Maglev";
const WHOLE_FILE_NOTICE: &str = "Server sent the whole file again; starting over.";
const NO_RESUME_NOTICE: &str = "This server can't resume. Starting over.";
/// Governance tag Kotlin sends while the phone has no validated network. It pauses URL downloads only.
const OFFLINE_TAG: &str = "offline";
/// The text `attempt.error` carries out of the redirect policy; `is_local_redirect` looks for it.
const LOCAL_REDIRECT_MSG: &str = "redirect to a device on the local network";
const BLOCKED_MSG: &str = "Blocked by your Wi-Fi-only or VPN setting.";
const AUTH_AGAIN_COPY: &str = "Sign in again: paste the link again.";
const REFUSED_COPY: &str = "The site refused this link. Open its page again, then retry.";
const REFUSED_PROBE_COPY: &str =
    "The site refused this link. Open the page in Maglev's browser and start the download from there, or paste a fresh link.";
const EXPIRED_COPY: &str = "This link has expired. Paste a new one.";
const STALLED_COPY: &str = "The server stopped sending data. Try again later.";
const LOCAL_REDIRECT_COPY: &str = "A redirect tried to send Maglev to a device on your network, so it stopped.";
const LAN_ADDRESS_COPY: &str = "This address points to a device on your network.";

/// HLS and DASH downloads: probe, transfer, join and refresh live in this child module.
mod stream_run;
/// Several connections for one link download.
mod segments;

use segments::{Parts, PartsEnd, PartsShared};

// ---- options ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HeaderOptions {
    #[serde(rename = "Cookie", alias = "cookie")]
    pub cookie: Option<String>,
    #[serde(rename = "Referer", alias = "referer")]
    pub referer: Option<String>,
    #[serde(rename = "User-Agent", alias = "user-agent", alias = "user_agent", alias = "userAgent")]
    pub user_agent: Option<String>,
    /// The page's `Origin` (scheme and host). Streams send it on every request.
    #[serde(rename = "Origin", alias = "origin")]
    pub origin: Option<String>,
    /// The page's `Origin`, handed over for a direct file only: it is never sent on the first request (a browser's
    /// own file request carries none), and is added once when the server refuses with 400, 401 or 403.
    #[serde(rename = "RetryOrigin", alias = "retryOrigin")]
    pub retry_origin: Option<String>,
    /// Cookies the app read from the WebView jar, per host. Streams send each host its own.
    #[serde(rename = "Cookies", alias = "cookies")]
    pub cookies: Vec<HostCookie>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HostCookie {
    pub host: String,
    pub cookie: String,
}

impl HeaderOptions {
    /// The per-host cookies as `(host, cookie)` pairs for a stream request context.
    pub fn host_cookies(&self) -> Vec<(String, String)> {
        self.cookies
            .iter()
            .filter(|c| !c.host.is_empty() && !c.cookie.is_empty())
            .map(|c| (c.host.clone(), c.cookie.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExpectedHash {
    pub alg: String,
    pub hex: String,
}

/// `options` of `nativeAddDownload` / `nativeProbeUrl` / `nativeRefreshDownloadUrl`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DownloadOptions {
    pub name: Option<String>,
    pub folder: Option<String>,
    pub paused: bool,
    pub segments: Option<u32>,
    pub headers: Option<HeaderOptions>,
    pub expected_hash: Option<ExpectedHash>,
    pub down_limit_bps: Option<u64>,
    /// Allow the typed host to resolve onto the local network (after `LAN_ADDRESS`).
    pub allow_lan: bool,
    /// The page the link was found on (in-app browser). Kept as `page_url` on the record.
    pub page_url: Option<String>,
    /// Save an HLS or DASH stream: which variant and audio track.
    pub stream: Option<StreamSpec>,
    /// Save a video and an audio file from a video site and join them. Not with `stream`.
    pub parts: Option<PartsSpec>,
    /// How many stream chunks (segments, or ranges of a joined pair) are fetched at once, 1 to 12. Left out: 6.
    pub stream_chunks: Option<u32>,
    /// `nativeRefreshDownloadUrl` only: "Start over with this link" on a paused download. The old bytes are deleted
    /// and the download starts from 0 on the new link, whatever file it points at.
    pub restart: bool,
    /// Download a single file, or one HLS/DASH track, and keep it in `verifying` with `mux_needed` so Kotlin copies its audio track out. Not with `parts`.
    pub extract_audio: bool,
    /// The link is a secret handed out by a debrid service. It lives in memory only: the saved record keeps the host
    /// only, never the path or query, and after a restart the download waits for a fresh link.
    pub secret_link: bool,
    /// The debrid job that started this download, and the file it is for.
    pub debrid_job_id: Option<String>,
    pub file_key: Option<String>,
    /// `"mp3"`: decode the downloaded sound and encode it as MP3 into `<name>` (a post-step like `extract_audio`, which it
    /// implies). `"opus"`: rewrap the downloaded Opus sound into an Ogg Opus file, without re-encoding (the same kind of
    /// post-step). `"m4a"` or none: keep the site's AAC sound as it is. Not with `parts`.
    pub audio_format: Option<String>,
    /// The download was started from a video-site read (Download options, Add a link, the Quick card, a playlist queue).
    /// Kept as `from_read` on the record. Ignored by `refreshDownloadUrl`: the mark never changes after the add.
    pub from_read: bool,
    /// For MP3: 0 / none is Variable (about 190 kbps on music); 96, 128, 192, 256 or 320 is that constant bit rate.
    pub mp3_bitrate: Option<u32>,
    /// Written into the MP3 as its title and artist, when not empty.
    pub audio_title: Option<String>,
    pub audio_artist: Option<String>,
    /// A picture file in the app's own storage (the thumbnail as JPEG) to embed as the cover. Kotlin shrinks it to fit.
    pub audio_cover_path: Option<String>,
    /// Override sort-by-type for this download. Absent follows `NativeConfig.sort_by_type.enabled`.
    pub sort: Option<bool>,
    /// Optional category id or cleaned folder name captured from the add preview.
    pub category: Option<String>,
}

/// What the post-step makes of the sound. Saved with the record, so a restart converts the same way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioConvert {
    pub format: String,
    /// MP3 only: 0 is Variable, otherwise a constant bit rate in kbps. Always 0 for Opus, which is not re-encoded.
    pub kbps: u32,
    pub title: String,
    pub artist: String,
    pub cover_path: String,
}

fn clip_text(s: Option<&str>, max: usize) -> String {
    s.map(str::trim).unwrap_or("").chars().filter(|c| !c.is_control()).take(max).collect()
}

/// `name` with its extension replaced by `.<ext>` (added when there is none). The converted sound goes into `<name>`, and
/// players and the media store pick the type from the extension, so a link ending in `.mp4` or an old `.m4a` default must
/// not keep its own. Only a short letters-and-digits ending counts as an extension: `Live at 3.30pm` stays whole.
fn with_extension(name: &str, ext: &str) -> String {
    let stem = match name.rsplit_once('.') {
        Some((stem, e))
            if !stem.is_empty() && (1..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => name,
    };
    format!("{stem}.{ext}")
}

/// The file extension of an `audio_format` that converts the sound (`mp3`, `opus`); `None` for the formats that keep the
/// site's sound as it is.
fn convert_ext(format: Option<&str>) -> Option<&'static str> {
    match format {
        Some("mp3") => Some("mp3"),
        Some("opus") => Some("opus"),
        _ => None,
    }
}

fn parse_options(json: &str) -> Result<DownloadOptions, EngineError> {
    let t = json.trim();
    if t.is_empty() || t == "null" {
        return Ok(DownloadOptions::default());
    }
    let mut o: DownloadOptions = serde_json::from_str(t)
        .map_err(|_| EngineError::new(ErrorCode::InvalidArgument, "Those download options aren't valid"))?;
    if let Some(s) = o.segments {
        if !(1..=segments::MAX_PARTS).contains(&s) {
            return Err(EngineError::new(ErrorCode::InvalidArgument, "Use 1 to 32 connections"));
        }
    }
    // A stream count outside the range is not an error: the setting only ever offers 3 to 12, so anything else is a
    // stale or hand-made value and is pulled into range.
    o.stream_chunks = o.stream_chunks.map(|n| n.clamp(1, super::stream::MAX_IN_FLIGHT as u32));
    if o.expected_hash.is_some() {
        return Err(EngineError::new(
            ErrorCode::Unsupported,
            "Checking a checksum isn't available yet",
        ));
    }
    match o.audio_format.as_deref() {
        None | Some("m4a") => {}
        Some("mp3") => {
            if !crate::mp3::kbps_allowed(o.mp3_bitrate.unwrap_or(0)) {
                return Err(EngineError::new(ErrorCode::InvalidArgument, "Those download options aren't valid"));
            }
            // The conversion reads the one downloaded file, exactly like extracting audio does.
            o.extract_audio = true;
        }
        // Opus has no bit rate to choose: the packets are kept as they are.
        Some("opus") => o.extract_audio = true,
        Some(_) => return Err(EngineError::new(ErrorCode::InvalidArgument, "Those download options aren't valid")),
    }
    Ok(o)
}

// ---- records ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DlErrInfo {
    pub code: String,
    pub message: String,
    pub http_status: Option<u16>,
}

/// What survives a restart. Credentials and request headers are runtime only (see `Live`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DlRecord {
    pub id: String,
    /// The link without user name, password, or fragment.
    pub url: String,
    pub final_url: Option<String>,
    /// Empty until the probe has run.
    pub name: String,
    pub requested_name: Option<String>,
    pub folder: String,
    pub state: State,
    pub paused_tag: Option<String>,
    pub size: Option<u64>,
    pub held: u64,
    pub validator: Option<String>,
    pub resumable: bool,
    pub added_at: i64,
    pub down_limit_bps: u64,
    pub segments: u32,
    /// The probe answered `Range: bytes=0-0` with 206 and the server says `Accept-Ranges: bytes`.
    pub parts_ok: bool,
    /// A segment was refused or the file drifted: this download stays on one connection for good.
    pub split_off: bool,
    pub start_paused: bool,
    pub status: Option<u16>,
    pub error: Option<DlErrInfo>,
    pub notice: Option<String>,
    /// The link needs something that is never saved: a user name and password, a cookie, or a signed query.
    /// The flag is saved, the secret is not. After a restart the download waits for a new link (`AUTH_REQUIRED`).
    pub needs_login: bool,
    /// The link itself carried a user name and password. Only then is a 403 a sign-in problem (`AUTH_REQUIRED`);
    /// cookies from the in-app browser never set this. Not a secret.
    pub link_login: bool,
    /// The user allowed the typed host to be on the local network. Not a secret.
    pub allow_lan: bool,
    /// The addresses of that host when it was allowed; its lookups may only return these.
    pub lan_pinned: Vec<String>,
    /// The page a browser download was found on, so the app can load it again when the link expires. In memory it is
    /// whole; on disk a secret-looking query is cut off (`persisted`). Records from before this field load as None.
    #[serde(default)]
    pub page_url: Option<String>,
    /// Started from a video-site read, so the app may read `page_url` again for a fresh link on any site, not only a
    /// listed one. Downloads the browser found, plain links and records from before this field are false.
    #[serde(default)]
    pub from_read: bool,
    /// Set for an HLS or DASH download: ids and counts, nothing secret.
    pub stream: Option<StreamRec>,
    /// All bytes of a stream with separate video and audio parts (or a single file waiting for audio extraction) are in.
    pub mux_needed: bool,
    /// Download a single video file, then extract its audio track into `<name>` during `Verifying`.
    pub extract_audio: bool,
    /// Set when the extracted sound is converted (MP3). `None` keeps the site's sound as it is.
    pub audio_convert: Option<AudioConvert>,
    /// How far the conversion has come, in thousandths. Not saved: a restart starts the conversion over. `None` = unknown.
    #[serde(skip)]
    pub mux_progress: Option<u16>,
    /// "Resume anyway": the exemptable rule tags do not pause this download.
    /// Cleared when it finishes or the user pauses it. Saved, so it survives a restart.
    pub allowed_anyway: bool,
    /// Active time, finish time, bytes by network. Records from before 0.26 load with zeros.
    pub timing: Timing,
    /// The link came from a debrid service and is a secret: saved without its query, never logged.
    pub secret_link: bool,
    /// The debrid job that owns this download, and the file of the torrent it holds.
    pub debrid_job_id: Option<String>,
    pub file_key: Option<String>,
    /// The user had paused a secret-link download when the app stopped. It waits for a fresh link like any other, then
    /// goes back to paused instead of starting by itself.
    pub resume_paused: bool,
    /// Unsorted root folder captured when sort-by-type is waiting on first probe (or sorted).
    pub base_folder: Option<String>,
    /// True while type-folder classification is deferred until the first server probe.
    pub sort_pending: bool,
    /// Chosen type folder name, or None when unsorted.
    pub sorted_into: Option<String>,
    /// True when creating/writing the type folder failed (non-ENOSPC) and we fell back to root.
    pub sort_fallback: bool,
    /// Explicit category hint captured at Add while type-folder resolution waits for first probe.
    #[serde(default)]
    pub sort_category: Option<String>,
    /// Type folder names as they were at Add, used when the type is known later. Absent in older
    /// records, which then read the current names.
    #[serde(default)]
    pub sort_folders: Option<crate::config::SortByTypeFolders>,
}

impl Default for DlRecord {
    fn default() -> Self {
        DlRecord {
            id: String::new(),
            url: String::new(),
            final_url: None,
            name: String::new(),
            requested_name: None,
            folder: String::new(),
            state: State::Resolving,
            paused_tag: None,
            size: None,
            held: 0,
            validator: None,
            resumable: false,
            added_at: 0,
            down_limit_bps: 0,
            segments: 1,
            parts_ok: false,
            split_off: false,
            start_paused: false,
            status: None,
            error: None,
            notice: None,
            needs_login: false,
            link_login: false,
            allow_lan: false,
            lan_pinned: Vec::new(),
            page_url: None,
            from_read: false,
            stream: None,
            mux_needed: false,
            extract_audio: false,
            audio_convert: None,
            mux_progress: None,
            allowed_anyway: false,
            // Not `Timing::new()`: a record read from an old file must stay untracked (no made-up finish time).
            timing: Timing::default(),
            secret_link: false,
            debrid_job_id: None,
            file_key: None,
            resume_paused: false,
            base_folder: None,
            sort_pending: false,
            sorted_into: None,
            sort_fallback: false,
            sort_category: None,
            sort_folders: None,
        }
    }
}

/// Runtime only: credentials, request headers, the task and the speed meter.
#[derive(Default)]
struct Live {
    auth: Option<(String, String)>,
    cookie: Option<String>,
    referer: Option<String>,
    user_agent: Option<String>,
    /// Stream downloads only: the page's `Origin` and the per-host cookies (memory only, like `cookie`).
    origin: Option<String>,
    /// Direct files: the `Origin` kept for the one retry after a refusal (never sent first).
    retry_origin: Option<String>,
    host_cookies: Vec<(String, String)>,
    /// `options.parts` of a video-site download (the audio link is signed, so it is memory only).
    two_files: Option<PartsSpec>,
    task: Option<JoinHandle<()>>,
    attempts: u32,
    denied: u32,
    bps: u64,
    /// Stall retries since the last healthy minute. Progress does not reset it (a trickle must not buy more tries).
    stalls: u32,
    /// Active, but no byte for 30 s.
    stalled: bool,
    /// The positions of a download that runs over several connections right now.
    parts: Option<Arc<PartsShared>>,
    /// The last `held` the timing pass saw; bytes between two readings are what was downloaded.
    acct: Option<u64>,
}

#[derive(Default)]
struct Inner {
    records: BTreeMap<String, DlRecord>,
    live: HashMap<String, Live>,
}

#[derive(Serialize, Deserialize, Default)]
struct StoreFile {
    version: u32,
    downloads: Vec<DlRecord>,
}

// ---- pure helpers ---------------------------------------------------------------------------------------------

/// How often a running download's timing is written to disk. A crash or kill loses at most this much.
const TIMING_SAVE_EVERY: Duration = Duration::from_secs(30);

/// One second of timing for one download. Time counts while it is `Downloading` or `Verifying`:
/// joining a video's separate video and audio parts happens in `Verifying` and can take a while, and "Done in"
/// must cover it. Bytes count only while `Downloading`, since nothing is fetched during the join.
/// Returns whether the timing changed, so the caller knows the record changed.
fn account_one(rec: &mut DlRecord, live: &mut Live, elapsed: Duration, metered: bool) -> bool {
    let downloading = rec.state == State::Downloading;
    let timed = downloading || rec.state == State::Verifying;
    rec.timing.tick(elapsed, timed);
    let got = gained(&mut live.acct, downloading, rec.held);
    rec.timing.add_down(got, metered);
    timed
}

/// A download leaves `Downloading` (or the machine ran an event while it downloads): counts the bytes of the stretch
/// that ended. Call it before the effects touch `held`.
fn account_leave(rec: &mut DlRecord, live: &mut Live, before: State, metered: bool) {
    if before == State::Downloading {
        let got = gained(&mut live.acct, true, rec.held);
        rec.timing.add_down(got, metered);
    }
}

/// After a state change: the baseline follows `held` so bytes already on disk at a resume are never counted, and
/// the finish is stamped once.
fn account_settle(rec: &mut DlRecord, live: &mut Live, now: i64) {
    live.acct = Some(rec.held);
    rec.timing.observe_finished(rec.state == State::Finished, now);
}

/// `scheme://host[:port]/path` with no user name, password, query or fragment. Safe to show and to log.
pub fn display_url(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("");
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{}://{}{}{}", u.scheme(), host, port, u.path())
        }
        Err(_) => String::new(),
    }
}

/// The URL as we store it: no credentials and no fragment. Returns the credentials separately.
fn split_credentials(mut u: reqwest::Url) -> (reqwest::Url, Option<(String, String)>) {
    let user = super::content_disposition::percent_decode(u.username());
    let pass = u.password().map(super::content_disposition::percent_decode);
    let auth = if user.is_empty() && pass.is_none() {
        None
    } else {
        Some((
            String::from_utf8_lossy(&user).into_owned(),
            pass.map(|p| String::from_utf8_lossy(&p).into_owned()).unwrap_or_default(),
        ))
    };
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_fragment(None);
    (u, auth)
}

fn parse_http_url(raw: &str) -> Result<(reqwest::Url, Option<(String, String)>), EngineError> {
    let parsed = reqwest::Url::parse(raw.trim());
    let url_ok = matches!(&parsed, Ok(u) if (u.scheme() == "http" || u.scheme() == "https") && u.host_str().is_some());
    // The machine owns the rule: only http and https start a download.
    let (_, effects) = step(State::None, Event::Add { url_ok });
    if effects.contains(&Effect::RejectInvalidSource) {
        return Err(EngineError::new(
            ErrorCode::InvalidSource,
            "That isn't a link. Use a link that starts with http or https.",
        ));
    }
    let u = parsed.map_err(|_| EngineError::new(ErrorCode::InvalidSource, "That link doesn't look right."))?;
    Ok(split_credentials(u))
}

/// Maps a governance tag from `setTransfersAllowed` to a pause reason.
pub fn reason_for_tag(tag: &str) -> PauseReason {
    match tag {
        "battery" | "charging_only" => PauseReason::Battery,
        "schedule" => PauseReason::Schedule,
        "storage_full" | "storage_unavailable" => PauseReason::Storage,
        "offline" => PauseReason::Offline,
        _ => PauseReason::Network,
    }
}

/// Does any blocking tag come from the Wi-Fi-only or VPN-only setting? `offline` does not count: a probe while
/// offline just fails as a network error, and an add while offline is paused instead.
fn blocks_network(tags: &[String]) -> bool {
    tags.iter().any(|t| t != OFFLINE_TAG && reason_for_tag(t) == PauseReason::Network)
}

/// The tags that pause one download: an exempt one ignores the exemptable rule tags.
fn effective_blocked(allowed_anyway: bool, blocked: &[String]) -> Vec<String> {
    blocked
        .iter()
        .filter(|t| !(allowed_anyway && crate::scheduler::is_exemptable(t)))
        .cloned()
        .collect()
}

/// Tags that only concern torrents (`seed_metered`) never pause a link download.
fn download_tags(blocked: &[String]) -> Vec<String> {
    blocked
        .iter()
        .filter(|t| t.as_str() != crate::scheduler::TAG_SEED_METERED)
        .cloned()
        .collect()
}

/// How user-actionable a blocking tag is; the lowest rank wins when several apply.
fn tag_rank(tag: &str) -> u8 {
    match tag {
        "storage_unavailable" => 0,
        "storage_full" => 1,
        "battery" | "charging_only" => 3,
        "schedule" => 4,
        "offline" => 5,
        _ => 2, // Wi-Fi only, VPN only and any tag we don't know
    }
}

/// The tag a download pauses for: the most user-actionable blocking one (first among equals).
fn top_block(blocked: &[String]) -> Option<&String> {
    blocked.iter().min_by_key(|t| tag_rank(t))
}

/// The tag `paused_by` shows for a storage pause: the real governance tag, else the one it already had, else
/// `storage_full` (no space found by the probe or the write).
fn storage_pause_tag(tag: Option<&str>, existing: Option<&str>) -> String {
    let is_storage = |t: &&str| matches!(*t, "storage_full" | "storage_unavailable");
    tag.filter(is_storage).or(existing.filter(is_storage)).unwrap_or("storage_full").to_string()
}

/// The governance event that applies to a download in `state` for the blocked tags, with the tag to remember.
/// A working, waiting or probing download pauses for the top tag. Nothing else is touched here.
fn gov_event(state: State, blocked: &[String]) -> Option<(Event, String)> {
    match state {
        State::Downloading | State::Queued | State::Resolving => {
            top_block(blocked).map(|t| (Event::GovBlock(reason_for_tag(t)), t.clone()))
        }
        _ => None,
    }
}

/// True when the error, or anything it wraps, says the redirect policy refused a local address.
fn chain_contains(e: &(dyn std::error::Error + 'static), needle: &str) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(x) = cur {
        if x.to_string().contains(needle) {
            return true;
        }
        cur = x.source();
    }
    false
}

fn is_local_redirect(e: &reqwest::Error) -> bool {
    chain_contains(e, LOCAL_REDIRECT_MSG)
}

/// The event for a request that failed because of the local-network rules.
fn refusal_event(r: Refusal) -> Event {
    match r {
        Refusal::LanAddress => Event::LanAddress,
        Refusal::Redirect => Event::LocalRedirect,
    }
}

fn nearest_existing_dir(path: &Path) -> Option<PathBuf> {
    let mut p = path.to_path_buf();
    while !p.exists() {
        if !p.pop() {
            return None;
        }
    }
    Some(p)
}

/// Returns `(free_bytes_available, total_bytes)` on the volume holding `path`.
#[cfg(unix)]
pub fn disk_space_stats(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let p = nearest_existing_dir(path)?;
    let c = CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `st` is a valid, zeroed out-parameter.
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    let bs = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
    let free = (st.f_bavail as u64).saturating_mul(bs);
    let total = (st.f_blocks as u64).saturating_mul(bs);
    Some((free, total))
}

/// Returns `(free_bytes_available, total_bytes)` on the volume holding `path`.
#[cfg(windows)]
pub fn disk_space_stats(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let p = nearest_existing_dir(path)?;
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut _total_free: u64 = 0;
    // SAFETY: `wide` is NUL-terminated UTF-16 and output pointers are valid stack locals.
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut _total_free)
    };
    if ok == 0 {
        None
    } else {
        Some((avail, total))
    }
}

#[cfg(not(any(unix, windows)))]
pub fn disk_space_stats(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// Free bytes for a normal app on the file system holding `path` (the nearest existing parent when the folder is
/// not created yet). `None` when it can't be read; callers then let the download go on.
pub fn free_space(path: &Path) -> Option<u64> {
    disk_space_stats(path).map(|(free, _)| free)
}

pub fn state_name(s: State) -> &'static str {
    match s {
        State::None => "resolving",
        State::Resolving => "resolving",
        State::Queued => "queued",
        State::Downloading => "downloading",
        State::Paused(_) => "paused",
        State::Verifying => "verifying",
        State::Finished => "finished",
        State::NeedsLink => "needs_link",
        State::Error(_) => "error",
        State::Gone => "gone",
    }
}

fn error_message(e: DlError, status: Option<u16>) -> String {
    match e {
        DlError::HttpStatus => match status {
            Some(404) | Some(410) => "The file isn't there anymore (404).".to_string(),
            Some(s) => format!("The server returned an error ({s})."),
            None => "The server returned an error.".to_string(),
        },
        DlError::Network => "Couldn't reach the server. Check your connection, then retry.".to_string(),
        DlError::FileChanged => FILE_CHANGED_MSG.to_string(),
        DlError::ChangedWhileDownloading => "The file changed on the server while downloading.".to_string(),
        DlError::NotAFile => "This link opens a web page, not a file.".to_string(),
        DlError::ChecksumMismatch => "File doesn't match the checksum.".to_string(),
        DlError::Permission => "Maglev can't write to that folder.".to_string(),
        DlError::LocalRedirect => LOCAL_REDIRECT_COPY.to_string(),
        DlError::LanAddress => LAN_ADDRESS_COPY.to_string(),
        DlError::StorageUnavailable => "The folder isn't available. Is the SD card in?".to_string(),
        DlError::FileTooLarge => {
            "This file is bigger than the card's format allows (4 GB). Use phone storage.".to_string()
        }
        DlError::Stalled => STALLED_COPY.to_string(),
        DlError::StreamProtected => crate::error::STREAM_PROTECTED_MSG.to_string(),
        DlError::StreamLive => crate::error::STREAM_LIVE_MSG.to_string(),
        DlError::StreamUnsupported => crate::error::STREAM_UNSUPPORTED_MSG.to_string(),
        DlError::MuxFailed => crate::error::MUX_FAILED_MSG.to_string(),
    }
}

/// The error of a download in `NeedsLink`. A 401, a 403 on a link that carried a user name and password
/// (`link_login`), or a restart that lost the secrets (no status), is a sign in. Any other 403 is a refused link
/// (`LINK_REFUSED`): sites refuse requests that lack the page's headers or carry a token that expired. Browser
/// cookies never make a 403 a sign in. Anything else (410, 404, an expired signed link) is an expired link.
fn needs_link_info(status: Option<u16>, needs_login: bool, link_login: bool) -> DlErrInfo {
    let refused = status == Some(403) && !link_login;
    let auth = status == Some(401) || (status == Some(403) && link_login) || (status.is_none() && needs_login);
    let (code, message) = if refused {
        ("LINK_REFUSED", REFUSED_COPY)
    } else if auth {
        ("AUTH_REQUIRED", AUTH_AGAIN_COPY)
    } else {
        ("LINK_EXPIRED", EXPIRED_COPY)
    };
    DlErrInfo { code: code.to_string(), message: message.to_string(), http_status: status }
}

/// Is `url` the link of this download? After a restart a link with a secret query is saved without it, so a
/// download waiting for a new link (`needs_link`) also matches the same link by scheme, host and path: pasting it
/// again refreshes that download instead of adding a second one.
fn same_link(r: &DlRecord, url: &str, folder: &str) -> bool {
    if r.folder != folder || matches!(r.state, State::Finished | State::Gone) {
        return false;
    }
    r.url == url || (r.state == State::NeedsLink && r.needs_login && safe_url(&r.url) == safe_url(url))
}

/// The record as it is written to disk: no query that looks like a secret, and `final_url` cut down to host and path.
fn persisted(rec: &DlRecord) -> DlRecord {
    let mut r = rec.clone();
    r.final_url = r.final_url.as_deref().map(safe_url);
    if r.secret_link {
        // A debrid link can carry its secret in the path (AllDebrid), so only the host stays.
        r.url = origin_only(&r.url);
        r.final_url = r.final_url.as_deref().map(origin_only);
        r.needs_login = true;
    } else if has_secret_query(&r.url) {
        r.url = safe_url(&r.url);
        r.needs_login = true;
    }
    r.page_url = r.page_url.as_deref().and_then(persisted_page_url);
    r
}

/// The link a resume record may hold. A secret link (a debrid direct link, whose path is the secret) is cut to its
/// host: a resume always asks the debrid job for a fresh link, so the record never needs the path.
pub(super) fn sidecar_url(rec: &DlRecord) -> String {
    let url = rec.final_url.as_deref().unwrap_or(&rec.url);
    if rec.secret_link {
        origin_only(url)
    } else {
        url.to_string()
    }
}

/// `scheme://host[:port]/` of a link, for a link whose whole path is a secret.
pub(super) fn origin_only(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => {
            let mut o = u.clone();
            o.set_path("/");
            o.set_query(None);
            o.set_fragment(None);
            let _ = o.set_username("");
            let _ = o.set_password(None);
            o.to_string()
        }
        Err(_) => String::new(),
    }
}

/// The page URL a download is added with: http(s) only, no blanks. `None` when there is nothing usable.
fn clean_page_url(raw: Option<&str>) -> Option<String> {
    let t = raw?.trim();
    let u = reqwest::Url::parse(t).ok()?;
    (matches!(u.scheme(), "http" | "https") && u.host_str().is_some()).then(|| t.to_string())
}

/// What is written to disk of a page URL (the same rule as for the link): a query with a secret-looking
/// key is cut off, so are a user name and password, and a URL that is then empty is not saved.
fn persisted_page_url(url: &str) -> Option<String> {
    let login = reqwest::Url::parse(url)
        .map(|u| !u.username().is_empty() || u.password().is_some())
        .unwrap_or(false);
    let kept = if has_secret_query(url) || login { safe_url(url) } else { url.to_string() };
    (!kept.trim().is_empty()).then_some(kept)
}

/// Writes the resume record of a download that stops now: one offset, or the offsets of every segment when it runs
/// over several connections.
fn write_record_sidecar(rec: &DlRecord, live: &Live) {
    if !(can_resume(rec.resumable, rec.validator.as_deref(), rec.size) && !rec.name.is_empty()) {
        return;
    }
    let path = sidecar_path(Path::new(&rec.folder), &rec.name);
    let mut sc = Sidecar::new(&sidecar_url(rec), &rec.name, rec.size, rec.validator.clone());
    match &live.parts {
        Some(p) => sc.segments = p.snapshot(),
        None => match single_pos_to_write(Sidecar::load(&path).as_ref(), rec.held) {
            Some(pos) => sc.set_single_pos(pos),
            None => return,
        },
    }
    let _ = sc.save(&path);
}

/// With no split run live, the single offset to record, or None to keep the sidecar on disk.
/// After a restart a split download's `held` is the sum of its parts, not a contiguous prefix. Writing it as one
/// offset (a pause, an offline pause or storage full before the parts start again) would make the next resume
/// skip the unfinished middle of every part and finish with holes. A split sidecar stays as it is; the parts run
/// (or its fall-back to one connection, which collapses to the prefix) owns it.
fn single_pos_to_write(existing: Option<&Sidecar>, held: u64) -> Option<u64> {
    match existing {
        Some(sc) if sc.is_split() => None,
        _ => Some(held),
    }
}

/// What `maglev-downloads.json` held, entry by entry.
struct ParsedStore {
    records: Vec<DlRecord>,
    /// Entries that could not be read (or had no id).
    skipped: usize,
    /// The file is not JSON or has no `downloads` list.
    unreadable: bool,
}

/// One bad entry never costs the good ones. Only the id and the kind of error are logged, never the link.
fn parse_store(bytes: &[u8]) -> ParsedStore {
    let unreadable = ParsedStore { records: vec![], skipped: 0, unreadable: true };
    let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
        return unreadable;
    };
    let Some(items) = root.get("downloads").and_then(Value::as_array) else {
        return unreadable;
    };
    let mut records = Vec::new();
    let mut skipped = 0;
    for item in items {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("?").to_string();
        match serde_json::from_value::<DlRecord>(item.clone()) {
            Ok(r) if !r.id.is_empty() => records.push(r),
            Ok(_) => {
                warn!("skipped a saved download with no id");
                skipped += 1;
            }
            Err(e) => {
                warn!("skipped a saved download ({id}): {:?}", e.classify());
                skipped += 1;
            }
        }
    }
    ParsedStore { records, skipped, unreadable: false }
}

fn corrupt_backup_name(now: i64) -> String {
    format!("maglev-downloads.corrupt-{now}.json")
}

// ---- resolving names ----------------------------------------------------------------------------------------------

/// reqwest's resolver, with every answer checked against the download's own `LanScope`. Runs for the
/// first request and for every redirect hop, so a public name that answers a private address is refused (DNS
/// rebinding).
struct GuardedResolver {
    scope: LanScope,
}

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().trim_end_matches('.').to_ascii_lowercase();
        let scope = self.scope.clone();
        Box::pin(async move {
            guarded_lookup(host, &scope).await.map(|v| Box::new(v.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

async fn guarded_lookup(
    host: String,
    scope: &LanScope,
) -> Result<Vec<SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0u16)).await?.collect();
    let ips: Vec<IpAddr> = found.iter().map(|a| a.ip()).collect();
    let keep = scope.keep(&host, &ips);
    if keep.is_empty() && !found.is_empty() {
        // The error chain carries the host, so `refusal` can tell the typed host (LAN_ADDRESS) from a redirect.
        return Err(format!("{LOCAL_REDIRECT_MSG} (host: {host})").into());
    }
    Ok(found.into_iter().filter(|a| keep.contains(&a.ip())).collect())
}

/// Why a request was refused by the local-network rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The typed host itself resolved onto the local network.
    LanAddress,
    /// A redirect led there.
    Redirect,
}

/// Looks for the refusal in an error chain. `typed_host` is the host of the link the user typed.
fn refusal(e: &(dyn std::error::Error + 'static), typed_host: &str) -> Option<Refusal> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(x) = cur {
        let msg = x.to_string();
        if let Some(at) = msg.find(LOCAL_REDIRECT_MSG) {
            let host = msg[at..].split("(host: ").nth(1).and_then(|r| r.split(')').next());
            return Some(match host {
                Some(h) if h.eq_ignore_ascii_case(typed_host.trim_end_matches('.')) => Refusal::LanAddress,
                _ => Refusal::Redirect,
            });
        }
        cur = x.source();
    }
    None
}

/// The addresses of a host, as text, for pinning.
async fn resolve_ips(host: &str) -> Result<Vec<String>, EngineError> {
    let found = tokio::net::lookup_host((host, 0u16))
        .await
        .map_err(|_| EngineError::new(ErrorCode::Network, "Couldn't find that address. Check your connection."))?;
    let mut ips: Vec<String> = found.map(|a| a.ip().to_string()).collect();
    ips.sort();
    ips.dedup();
    if ips.is_empty() {
        return Err(EngineError::new(ErrorCode::Network, "Couldn't find that address. Check your connection."));
    }
    Ok(ips)
}

fn host_of(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
}

/// The size of one ranged request for a link that must not be fetched with a single long request, or `None`.
/// YouTube's media servers (`googlevideo.com/videoplayback`) slow one long request for an adaptive (DASH) format
/// to a crawl, and that includes a plain request for a small audio file. yt-dlp avoids it by asking for 10 MiB
/// ranges (`http_chunk_size`). A progressive format carries `ratebypass=yes` and needs nothing.
fn chunk_span(url: &str) -> Option<u64> {
    let u = reqwest::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if !(host == "googlevideo.com" || host.ends_with(".googlevideo.com")) || u.path() != "/videoplayback" {
        return None;
    }
    if u.query_pairs().any(|(k, v)| k == "ratebypass" && v == "yes") {
        return None;
    }
    Some(PART_CHUNK)
}

const FILE_CHANGED_MSG: &str = "That link points to a different file";
const CANT_CONTINUE_MSG: &str = "That link can't continue from where this download stopped";
const CHANGED_MEANWHILE_MSG: &str = "The download changed while the link was checked";

/// What a checked new link puts on a download: the link, the secrets that go with it (memory only), and the page.
struct NewLinkBind<'a> {
    clean: &'a reqwest::Url,
    final_url: &'a str,
    auth: Option<(String, String)>,
    opts: &'a DownloadOptions,
    /// The local-network permission the link goes on with: asked for now, or carried from the old link.
    allow_lan: bool,
    pinned: Vec<String>,
}

impl NewLinkBind<'_> {
    fn apply(&self, rec: &mut DlRecord, live: &mut Live) {
        let h = self.opts.headers.clone().unwrap_or_default();
        let host_cookies = h.host_cookies();
        rec.url = self.clean.to_string();
        rec.final_url = Some(self.final_url.to_string());
        rec.status = None;
        rec.needs_login = self.auth.is_some()
            || h.cookie.is_some()
            || !host_cookies.is_empty()
            || has_secret_query(&rec.url)
            || rec.secret_link;
        rec.link_login = self.auth.is_some();
        rec.allow_lan = self.allow_lan;
        rec.lan_pinned = self.pinned.clone();
        if let Some(p) = clean_page_url(self.opts.page_url.as_deref()) {
            rec.page_url = Some(p);
        }
        live.auth = self.auth.clone();
        live.cookie = h.cookie;
        live.referer = h.referer;
        live.user_agent = h.user_agent;
        live.origin = h.origin;
        live.retry_origin = h.retry_origin;
        live.host_cookies = host_cookies;
        live.attempts = 0;
        live.denied = 0;
    }
}

/// How a paused download that holds bytes may take a link (`specs/link-downloads`). The size must be known on both
/// sides and equal, and the server must be able to continue (a range answer and a validator of its own, or no
/// validator but a 206 and a size, see `link_can_continue`). Then the
/// bytes are kept when the ETag or date agree, or when slices of the new link equal the same bytes on disk
/// (`overlap`, see `overlap_matches`): validators belong to one server, so a mirror on another host rarely repeats
/// them, while the same bytes prove the same file. An unknown size can't be checked either way. With no bytes there
/// is nothing to keep: an unknown record takes any link, a known one still wants the same file.
fn paused_link_fit(
    size: Option<u64>,
    validator: Option<&str>,
    held: u64,
    info: &ProbeInfo,
    overlap: Option<bool>,
) -> Result<(), &'static str> {
    if held == 0 {
        let known = size.is_some() && validator.is_some();
        return if !known || link_matches(size, validator, info) { Ok(()) } else { Err(FILE_CHANGED_MSG) };
    }
    let Some(total) = size else {
        return Err(CANT_CONTINUE_MSG);
    };
    if info.size != Some(total) {
        return Err(FILE_CHANGED_MSG);
    }
    if !link_can_continue(info) {
        return Err(CANT_CONTINUE_MSG);
    }
    if validators_agree(validator, info) || overlap == Some(true) {
        Ok(())
    } else {
        Err(FILE_CHANGED_MSG)
    }
}

/// Can a download be continued from a position, with `Range`? Normally the probe says so (`resumable`: a range
/// answer, a size and a validator for `If-Range`). A record that keeps bytes with no validator (a link that has no
/// ETag or date, accepted only because slices of it equal the bytes on disk) has `resumable` with no validator: its
/// size is then what it is checked against, see `bare_resume_holds` and `Downloads::recheck_bare`.
fn can_resume(resumable: bool, validator: Option<&str>, size: Option<u64>) -> bool {
    resumable && (validator.is_some() || size.is_some())
}

/// A new link that can serve a continuation: the probe says so, or it has no ETag or date but answered the range
/// probe with a 206 and a size (the overlap slices then prove the ranges and the bytes).
fn link_can_continue(info: &ProbeInfo) -> bool {
    info.resumable || (info.validator.is_none() && info.probe_was_206 && info.size.is_some())
}

/// Both sides have a validator and it is the same one.
fn validators_agree(stored: Option<&str>, info: &ProbeInfo) -> bool {
    matches!((stored, info.validator.as_deref()), (Some(a), Some(b)) if a == b)
}

/// The most time the slices of one overlap check may take in all.
const OVERLAP_TIMEOUT: Duration = Duration::from_secs(60);

/// What an overlap check reads and what it must still find when it decides: the part file's complete ranges as they
/// were when the old link had stopped writing, and the record facts they belong to.
struct OverlapPlan {
    part: PathBuf,
    slices: Vec<(u64, u64)>,
    /// The resume record the new link takes over (split layouts survive), written with the new link's validator.
    segments: Vec<Segment>,
    name: String,
    size: Option<u64>,
    validator: Option<String>,
    held: u64,
    part_len: u64,
}

impl OverlapPlan {
    /// A check is wanted when the paused download holds bytes, both sizes are known and equal, the new link can
    /// continue, and the validators don't vouch for the file by themselves. Only bytes known to be written are
    /// compared: the one run `[0, held)` of a single connection, or the finished stretch of each part of a split
    /// download (its holes are not on disk yet).
    fn take(rec: &DlRecord, live: &Live, info: &ProbeInfo) -> Option<Self> {
        let total = rec.size?;
        if rec.held == 0
            || rec.name.is_empty()
            || rec.stream.is_some()
            || info.size != Some(total)
            || !link_can_continue(info)
            || validators_agree(rec.validator.as_deref(), info)
        {
            return None;
        }
        let folder = PathBuf::from(&rec.folder);
        let segments = match &live.parts {
            Some(p) => p.snapshot(),
            None => match Sidecar::load(&sidecar_path(&folder, &rec.name)) {
                Some(sc) if sc.is_split() => sc.segments,
                _ => vec![Segment { start: 0, end: total.saturating_sub(1), pos: rec.held }],
            },
        };
        let slices = overlap_slices(&complete_ranges(&segments));
        if slices.is_empty() {
            return None;
        }
        let part = part_path(&folder, &rec.name);
        let part_len = std::fs::metadata(&part).map(|m| m.len()).ok()?;
        Some(OverlapPlan {
            part,
            slices,
            segments,
            name: rec.name.clone(),
            size: rec.size,
            validator: rec.validator.clone(),
            held: rec.held,
            part_len,
        })
    }

    /// Nothing the check relied on moved while it ran: the same file, the same bytes on disk.
    fn still_holds(&self, rec: &DlRecord) -> bool {
        rec.name == self.name
            && rec.size == self.size
            && rec.validator == self.validator
            && rec.held == self.held
            && std::fs::metadata(&self.part).map(|m| m.len()).ok() == Some(self.part_len)
    }
}

/// Why a slice could not be read.
enum SliceErr {
    /// The request or the body failed on the way: the link may be fine, try again.
    Net,
    /// The server answered, but not with a 206 (a refusal, a redirect to a page, no ranges).
    Status,
    /// A 206 that is not the range asked for, or whose body is not that long.
    Wrong,
}

/// Fetches `len` bytes at `off` of a link: one ranged GET with the link's own headers, cookies and sign-in,
/// through the same client (proxy, address guard, timeouts). Gives the bytes and the file's total size from
/// `Content-Range` (`None` for `*`).
async fn fetch_slice_checked(
    client: &Client,
    url: &str,
    auth: Option<&(String, String)>,
    hdrs: &LinkHeaders,
    off: u64,
    len: u64,
) -> Result<(Vec<u8>, Option<u64>), SliceErr> {
    let last = off.checked_add(len).and_then(|e| e.checked_sub(1)).ok_or(SliceErr::Wrong)?;
    let mut b = hdrs.apply(client.get(url).header(ACCEPT_ENCODING, "identity").header(RANGE, format!("bytes={off}-{last}")), url);
    if let Some((u, p)) = auth {
        b = b.basic_auth(u, Some(p));
    }
    let mut resp = send_following(client, b, &hdrs.picker(url)).await.map_err(|_| SliceErr::Net)?;
    if resp.status().as_u16() != 206 {
        return Err(SliceErr::Status);
    }
    let cr = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
    if cr.and_then(content_range_span) != Some((off, last)) {
        return Err(SliceErr::Wrong);
    }
    let total = cr.and_then(parse_content_range).and_then(|(_, _, t)| t);
    let mut got: Vec<u8> = Vec::with_capacity(len as usize);
    while let Some(chunk) = resp.chunk().await.map_err(|_| SliceErr::Net)? {
        got.extend_from_slice(&chunk);
        if got.len() as u64 > len {
            return Err(SliceErr::Wrong);
        }
    }
    if got.len() as u64 == len {
        Ok((got, total))
    } else {
        Err(SliceErr::Wrong)
    }
}

/// `fetch_slice_checked` for the overlap check: anything but the exact bytes is `None`.
async fn fetch_slice(
    client: &Client,
    url: &str,
    auth: Option<&(String, String)>,
    hdrs: &LinkHeaders,
    off: u64,
    len: u64,
) -> Option<Vec<u8>> {
    fetch_slice_checked(client, url, auth, hdrs, off, len).await.ok().map(|x| x.0)
}

/// `bytes 10-19/100` gives `(10, 19)`.
fn content_range_span(v: &str) -> Option<(u64, u64)> {
    let rest = v.trim().strip_prefix("bytes ")?;
    let (span, _total) = rest.split_once('/')?;
    let (a, b) = span.split_once('-')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn read_local(part: &Path, off: u64, len: u64) -> io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = File::open(part)?;
    f.seek(SeekFrom::Start(off))?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Do the new link's bytes at each slice equal the bytes on disk? Any difference, short read, refusal or time-out
/// is "no": the link is then treated as another file and the user chooses. Reads the network, never the record.
async fn overlap_matches(
    client: &Client,
    url: &str,
    auth: Option<&(String, String)>,
    hdrs: &LinkHeaders,
    plan: &OverlapPlan,
) -> bool {
    let all = async {
        for &(off, len) in &plan.slices {
            let Some(remote) = fetch_slice(client, url, auth, hdrs, off, len).await else {
                return false;
            };
            match read_local(&plan.part, off, len) {
                Ok(local) if local == remote => {}
                _ => return false,
            }
        }
        true
    };
    tokio::time::timeout(OVERLAP_TIMEOUT, all).await.unwrap_or(false)
}

/// What asking the link of a validator-less record found.
enum Recheck {
    /// The same bytes sit before the resume offset and the size is the saved one.
    Same,
    /// Another file now: other bytes, another total, or nothing like the part file.
    Differs,
    /// Nothing to compare yet (the network failed): ask again after the usual back-off.
    Unreachable,
}

impl Downloads {
    /// A record with no ETag or date can't ask "still the same file?" with `If-Range`, so before every resume or
    /// reconnect the link is asked itself: up to six 64 KiB slices spread over the bytes on disk (`ranges`, see
    /// `overlap_slices`), whose 206 must carry the saved total and whose bytes must equal the part file's. A change
    /// anywhere inside those slices is caught before a byte is written; a change between them is not, which is why
    /// `check_finished_bare` looks again at the end. Any other answer (a refusal, no ranges) is left to the request
    /// that follows, which judges it as it does for every download. Never writes.
    async fn recheck_bare(&self, id: &str, client: &Client, ranges: &[(u64, u64)]) -> Recheck {
        self.compare_slices(id, client, ranges, false).await
    }

    /// The same look once every byte is in: the whole file is compared at the same spread of slices. Unlike a
    /// resume, a link that no longer answers with a 206 can't vouch for the file, so that counts as a difference.
    async fn check_finished_bare(&self, id: &str, client: &Client, total: u64) -> Recheck {
        self.compare_slices(id, client, &[(0, total)], true).await
    }

    async fn compare_slices(&self, id: &str, client: &Client, ranges: &[(u64, u64)], strict: bool) -> Recheck {
        let Some((url, auth, hdrs, part, total)) = self.update(id, |r, l| {
            (r.url.clone(), l.auth.clone(), LinkHeaders::from_live(l), part_path(Path::new(&r.folder), &r.name), r.size)
        }) else {
            return Recheck::Same;
        };
        let slices = overlap_slices(ranges);
        let all = async {
            for &(off, len) in &slices {
                match fetch_slice_checked(client, &url, auth.as_ref(), &hdrs, off, len).await {
                    Err(SliceErr::Net) => return Recheck::Unreachable,
                    Err(SliceErr::Status) => return if strict { Recheck::Differs } else { Recheck::Same },
                    Err(SliceErr::Wrong) => return Recheck::Differs,
                    Ok((remote, got_total)) => {
                        if total.is_none() || got_total != total {
                            return Recheck::Differs;
                        }
                        match tokio::task::block_in_place(|| read_local(&part, off, len)) {
                            Ok(local) if local == remote => {}
                            _ => return Recheck::Differs,
                        }
                    }
                }
            }
            Recheck::Same
        };
        tokio::time::timeout(OVERLAP_TIMEOUT, all).await.unwrap_or(Recheck::Unreachable)
    }
}

/// Does a link to the same file match what was stored? Size must agree; validators must agree when both exist,
/// and a stored validator that the new link cannot prove is a mismatch.
pub fn link_matches(stored_size: Option<u64>, stored_validator: Option<&str>, probe: &ProbeInfo) -> bool {
    if let (Some(a), Some(b)) = (stored_size, probe.size) {
        if a != b {
            return false;
        }
    }
    if stored_size.is_some() && probe.size.is_none() {
        return false;
    }
    match (stored_validator, probe.validator.as_deref()) {
        (Some(a), Some(b)) => a == b,
        (Some(_), None) => false,
        _ => true,
    }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn jitter() -> f64 {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    (n % 1000) as f64 / 1000.0
}

fn is_enospc(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(28) | Some(122))
}

fn is_eacces(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(1) | Some(13) | Some(30))
}

/// EFBIG: the file system can't hold a file this big (FAT32 stops at 4 GB).
fn is_too_large(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(27))
}

/// The folder is gone or the storage fails: ENOENT, EIO, ENXIO, ENODEV, ENOTDIR, ESTALE (a removed SD card).
fn is_unavailable(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || matches!(e.raw_os_error(), Some(2) | Some(5) | Some(6) | Some(19) | Some(20) | Some(116))
}

fn io_event(e: &io::Error, attempts: u32) -> Event {
    if is_enospc(e) {
        Event::Enospc
    } else if is_too_large(e) {
        Event::FileTooLarge
    } else if is_eacces(e) {
        Event::Eacces
    } else if is_unavailable(e) {
        Event::StorageGone
    } else {
        Event::Transient { attempts }
    }
}

#[cfg(unix)]
fn write_all_at(f: &File, buf: &[u8], off: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, off)
}

#[cfg(windows)]
fn write_all_at(f: &File, mut buf: &[u8], mut off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_write(buf, off)?;
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

/// How much one connection collects before it writes. One `pwrite` per network chunk (a few KiB) is thousands of
/// calls a second, and on Android shared storage every one goes through FUSE. Memory is bounded by this times the
/// connection count: at most `MAX_PARTS` (32) buffers, 16 MiB in the worst case. It is half of what it was when 16
/// was the most, so the worst case stays the same. Each connection carries a small share of the speed at 32 parts, so
/// it mostly writes on the age timer below, not on a full buffer, and the write count hardly changes.
pub(super) const WRITE_BUF_BYTES: usize = 512 * 1024;
/// A part-filled buffer is written once it has waited this long, so a slow link still shows true progress and
/// loses at most this much on an abort.
pub(super) const WRITE_BUF_MAX_AGE: Duration = Duration::from_millis(250);

/// Collects the body of one connection and writes it in large blocks at the right offsets.
///
/// Two positions: `written()` is what is on disk and is the only one that may be persisted for resume (sidecar,
/// `held`, segment `pos`). `received()` counts the bytes taken off the wire and may drive speed and overrun checks.
/// `written()` moves only after a write returned `Ok`, so it can never be ahead of the file.
pub(super) struct WriteBuf {
    buf: Vec<u8>,
    /// File offset of `buf[0]`; equals the number of bytes safely written (counted from offset 0).
    start: u64,
    /// When the oldest unwritten byte arrived.
    since: Option<Instant>,
}

impl WriteBuf {
    pub(super) fn new(offset: u64) -> Self {
        WriteBuf { buf: Vec::with_capacity(WRITE_BUF_BYTES), start: offset, since: None }
    }

    /// Bytes on disk up to here (a file offset). Safe to persist.
    pub(super) fn written(&self) -> u64 {
        self.start
    }

    /// Bytes taken off the wire up to here, written or not.
    pub(super) fn received(&self) -> u64 {
        self.start + self.buf.len() as u64
    }

    #[cfg(test)]
    pub(super) fn pending(&self) -> usize {
        self.buf.len()
    }

    /// Adds `data`; writes a full buffer. A write error leaves `written()` where it was.
    pub(super) fn push<W>(&mut self, mut data: &[u8], now: Instant, write: &mut W) -> io::Result<()>
    where
        W: FnMut(&[u8], u64) -> io::Result<()>,
    {
        while !data.is_empty() {
            if self.buf.is_empty() {
                self.since = Some(now);
            }
            let take = (WRITE_BUF_BYTES - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() >= WRITE_BUF_BYTES {
                self.flush(write)?;
            }
        }
        Ok(())
    }

    /// Writes whatever is held with one call at its start offset. On error nothing moves and the bytes stay held.
    pub(super) fn flush<W>(&mut self, write: &mut W) -> io::Result<()>
    where
        W: FnMut(&[u8], u64) -> io::Result<()>,
    {
        if self.buf.is_empty() {
            return Ok(());
        }
        write(&self.buf, self.start)?;
        self.start += self.buf.len() as u64;
        self.buf.clear();
        self.since = None;
        Ok(())
    }

    /// True when something is held and has waited `WRITE_BUF_MAX_AGE`.
    pub(super) fn due(&self, now: Instant) -> bool {
        self.since.map(|t| now.saturating_duration_since(t) >= WRITE_BUF_MAX_AGE).unwrap_or(false)
    }
}

#[cfg(test)]
mod write_buf_tests {
    use super::*;

    type Calls = Vec<(u64, usize)>;

    fn sink<'a>(calls: &'a mut Calls, disk: &'a mut Vec<u8>) -> impl FnMut(&[u8], u64) -> io::Result<()> + 'a {
        move |b, off| {
            calls.push((off, b.len()));
            let end = off as usize + b.len();
            if disk.len() < end {
                disk.resize(end, 0);
            }
            disk[off as usize..end].copy_from_slice(b);
            Ok(())
        }
    }

    #[test]
    fn a_full_buffer_is_written_in_one_call_at_its_start() {
        let (mut calls, mut disk) = (Vec::new(), Vec::new());
        let mut w = sink(&mut calls, &mut disk);
        let mut b = WriteBuf::new(0);
        let now = Instant::now();
        let chunk = vec![7u8; 16 * 1024];
        for _ in 0..(WRITE_BUF_BYTES / chunk.len() - 1) {
            b.push(&chunk, now, &mut w).unwrap();
        }
        assert_eq!(b.written(), 0, "nothing written before the buffer is full");
        b.push(&chunk, now, &mut w).unwrap();
        assert_eq!(b.written(), WRITE_BUF_BYTES as u64);
        assert_eq!(b.pending(), 0);
        drop(w);
        assert_eq!(calls, vec![(0, WRITE_BUF_BYTES)]);
    }

    #[test]
    fn an_explicit_flush_writes_the_partial_buffer_and_an_empty_flush_writes_nothing() {
        let (mut calls, mut disk) = (Vec::new(), Vec::new());
        let mut w = sink(&mut calls, &mut disk);
        let mut b = WriteBuf::new(0);
        b.flush(&mut w).unwrap();
        b.push(&[1, 2, 3], Instant::now(), &mut w).unwrap();
        assert_eq!((b.written(), b.received()), (0, 3));
        b.flush(&mut w).unwrap();
        assert_eq!((b.written(), b.received()), (3, 3));
        b.flush(&mut w).unwrap();
        drop(w);
        assert_eq!(calls, vec![(0, 3)]);
        assert_eq!(disk, vec![1, 2, 3]);
    }

    #[test]
    fn offsets_stay_right_across_partial_fills_and_a_resume_offset() {
        let (mut calls, mut disk) = (Vec::new(), Vec::new());
        let mut w = sink(&mut calls, &mut disk);
        let mut b = WriteBuf::new(1000);
        let now = Instant::now();
        let data: Vec<u8> = (0..(WRITE_BUF_BYTES * 2 + 123)).map(|i| (i % 251) as u8).collect();
        // Odd-sized pieces that straddle the buffer edge.
        for piece in data.chunks(70_001) {
            b.push(piece, now, &mut w).unwrap();
        }
        b.flush(&mut w).unwrap();
        assert_eq!(b.written(), 1000 + data.len() as u64);
        drop(w);
        assert_eq!(calls, vec![(1000, WRITE_BUF_BYTES), (1000 + WRITE_BUF_BYTES as u64, WRITE_BUF_BYTES), (1000 + 2 * WRITE_BUF_BYTES as u64, 123)]);
        assert_eq!(&disk[1000..], &data[..]);
    }

    #[test]
    fn written_never_exceeds_what_reached_the_disk() {
        use std::cell::Cell;
        let disk_len = Cell::new(0u64);
        let fail = Cell::new(false);
        let mut w = |b: &[u8], off: u64| -> io::Result<()> {
            if fail.get() {
                return Err(io::Error::new(io::ErrorKind::Other, "disk"));
            }
            disk_len.set(disk_len.get().max(off + b.len() as u64));
            Ok(())
        };
        let mut b = WriteBuf::new(0);
        let now = Instant::now();
        b.push(&vec![0u8; 200_000], now, &mut w).unwrap();
        assert!(b.written() <= disk_len.get() && b.written() == 0);
        b.push(&vec![0u8; 200_000], now, &mut w).unwrap();
        assert_eq!(b.written(), 0, "400_000 bytes is still below the buffer size, so still buffered");
        // Fill past the edge while the disk fails: the persisted position must not move.
        fail.set(true);
        let before = b.written();
        assert!(b.push(&vec![0u8; WRITE_BUF_BYTES], now, &mut w).is_err());
        assert_eq!(b.written(), before);
        assert!(b.flush(&mut w).is_err());
        assert_eq!(b.written(), before);
        fail.set(false);
        b.flush(&mut w).unwrap();
        assert_eq!(b.written(), b.received());
        assert!(b.written() <= disk_len.get());
    }

    #[test]
    fn a_waiting_buffer_becomes_due_after_the_max_age() {
        let (mut calls, mut disk) = (Vec::new(), Vec::new());
        let mut w = sink(&mut calls, &mut disk);
        let mut b = WriteBuf::new(0);
        let t0 = Instant::now();
        assert!(!b.due(t0 + Duration::from_secs(10)), "empty is never due");
        b.push(&[9], t0, &mut w).unwrap();
        assert!(!b.due(t0 + WRITE_BUF_MAX_AGE - Duration::from_millis(1)));
        assert!(b.due(t0 + WRITE_BUF_MAX_AGE));
        b.flush(&mut w).unwrap();
        assert!(!b.due(t0 + Duration::from_secs(10)));
    }
}

fn read_headers(h: &HeaderMap) -> Headers {
    let text = |name: reqwest::header::HeaderName| {
        h.get(name)
            .map(|v: &HeaderValue| String::from_utf8_lossy(v.as_bytes()).into_owned())
    };
    Headers {
        content_type: text(CONTENT_TYPE),
        content_length: text(CONTENT_LENGTH).and_then(|s| s.trim().parse().ok()),
        content_range: text(CONTENT_RANGE),
        accept_ranges: text(ACCEPT_RANGES),
        etag: text(ETAG),
        last_modified: text(LAST_MODIFIED),
        content_disposition: text(CONTENT_DISPOSITION),
        retry_after: text(RETRY_AFTER),
    }
}

pub(super) fn build_client(proxy: Option<&str>, scope: LanScope) -> Result<Client, String> {
    // Redirects are followed by `redirect::send_following` (a cookie per hop's own host, at most
    // 10 hops, https to http refused). This policy never follows: it refuses a hop onto the local network (unless the
    // link the user typed was already there; the scope was chosen from the typed host and also knows an allowed
    // host) and otherwise returns the 3xx answer as it is.
    let policy_scope = scope.clone();
    let policy = redirect::Policy::custom(move |attempt| {
        if !policy_scope.redirect_allowed(attempt.url().host_str().unwrap_or("")) {
            return attempt.error(LOCAL_REDIRECT_MSG);
        }
        attempt.stop()
    });
    let mut b = Client::builder()
        .redirect(policy)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        // Every connection, redirects included, goes through the address check. A proxy resolves names itself.
        .dns_resolver(Arc::new(GuardedResolver { scope }))
        .user_agent(USER_AGENT_DEFAULT);
    if let Some(p) = proxy {
        b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?);
    }
    b.build().map_err(|e| e.to_string())
}

// ---- results for the JNI layer ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub name: String,
    pub size: Option<u64>,
    pub resumable: bool,
    pub url_display: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddedDownload {
    pub id: String,
}

#[derive(Debug)]
enum ProbeFail {
    Net,
    /// The typed host resolved onto the local network and wasn't allowed.
    LanAddress,
    /// 401 (or 403 on a link with a user name and password): a sign in.
    Auth(u16),
    /// 403 with no sign-in details: the site refused the link.
    Refused(u16),
    Status(u16, Option<Duration>),
    Html,
    LocalRedirect,
    /// Not enough free storage space while preparing the type folder.
    Enospc,
    /// The playlist can't be saved.
    Stream(StreamError),
}

struct ProbeReply {
    info: ProbeInfo,
    /// Segments are allowed by what the probe saw (206 and `Accept-Ranges: bytes`).
    ranges_ok: bool,
    name: String,
    final_url: String,
    content_type: Option<String>,
}

enum Streamed {
    Done(u64),
    Broken(u64),
    /// Too slow or silent for too long (the stall rule).
    Stalled(u64),
    Stopped,
}

// ---- the manager ------------------------------------------------------------------------------------------------

pub struct Downloads {
    handle: Handle,
    /// `None` only in unit tests. The session holds the global speed limiter shared with torrents.
    session: Option<Arc<Session>>,
    session_dir: PathBuf,
    default_dir: PathBuf,
    inner: Mutex<Inner>,
    blocked: Mutex<Vec<String>>,
    proxy: Mutex<Option<String>>,
    /// One client per proxy and local-network scope (a handful at most).
    clients: Mutex<HashMap<(Option<String>, LanScope), Client>>,
    counter: AtomicU64,
    /// `NativeConfig.max_active_downloads`; 0 = no limit.
    max_active: AtomicU32,
    /// Held while a download takes a slot, so the cap can't be passed by two starts at once.
    start_lock: Mutex<()>,
    /// The active network is metered, as the engine last said. Splits bytes only.
    metered: AtomicBool,
    /// When the list was last written; the timing pass writes again once this is older than `TIMING_SAVE_EVERY`.
    last_save: Mutex<Instant>,
    sort_config: Mutex<crate::config::SortByTypeConfig>,
}

impl Downloads {
    pub fn new(
        handle: Handle,
        session: Arc<Session>,
        session_dir: &Path,
        default_dir: &Path,
        proxy: Option<String>,
        blocked: Vec<String>,
    ) -> Arc<Self> {
        Self::build(handle, Some(session), session_dir, default_dir, proxy, blocked)
    }

    fn build(
        handle: Handle,
        session: Option<Arc<Session>>,
        session_dir: &Path,
        default_dir: &Path,
        proxy: Option<String>,
        blocked: Vec<String>,
    ) -> Arc<Self> {
        let me = Arc::new(Downloads {
            handle,
            session,
            session_dir: session_dir.to_path_buf(),
            default_dir: default_dir.to_path_buf(),
            inner: Mutex::new(Inner::default()),
            blocked: Mutex::new(download_tags(&blocked)),
            proxy: Mutex::new(proxy),
            clients: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(1),
            max_active: AtomicU32::new(DEFAULT_MAX_ACTIVE_DOWNLOADS),
            start_lock: Mutex::new(()),
            metered: AtomicBool::new(false),
            last_save: Mutex::new(Instant::now()),
            sort_config: Mutex::new(crate::config::SortByTypeConfig::default()),
        });
        me.restore();
        me
    }

    fn store_path(&self) -> PathBuf {
        self.session_dir.join(STORE_FILE)
    }

    /// Loads the list entry by entry. Every download that was working goes back in the queue.
    /// A download that needs a login that was never saved waits for a new link. When anything is unreadable the
    /// original file is kept as `maglev-downloads.corrupt-<time>.json` before the list is rewritten.
    fn restore(&self) {
        let bytes = match std::fs::read(self.store_path()) {
            Ok(b) => b,
            Err(_) => return,
        };
        let parsed = parse_store(&bytes);
        if parsed.unreadable || parsed.skipped > 0 {
            warn!(
                "the downloads list has {} unreadable entries{}; keeping a copy",
                parsed.skipped,
                if parsed.unreadable { " (the whole file)" } else { "" }
            );
            let backup = self.session_dir.join(corrupt_backup_name(now_secs()));
            if parsed.unreadable {
                // Moved, not copied: the next start finds no file, so the backup happens once.
                if std::fs::rename(self.store_path(), &backup).is_err() {
                    if let Err(e) = std::fs::write(&backup, &bytes) {
                        warn!("could not keep a copy of the downloads list: {e}");
                    }
                    let _ = std::fs::remove_file(self.store_path());
                }
            } else if let Err(e) = std::fs::write(&backup, &bytes) {
                warn!("could not keep a copy of the downloads list: {e}");
            }
            self.prune_backups();
        }
        if parsed.unreadable {
            return;
        }
        let mut inner = self.inner.lock();
        for mut rec in parsed.records {
            let (next, _) = step(rec.state, Event::Restore);
            rec.state = next;
            // Seen unfinished now: a later finish is a real edge. A finished record from before 0.26 stays at 0.
            rec.timing.observe_finished(rec.state == State::Finished, 0);
            // A download that was verifying has all its bytes; the first request answers 416 and finishes it.
            // A stream whose parts are all in waits for the join (`mux_needed`); it keeps `verifying`.
            if rec.state == State::Verifying && !rec.mux_needed {
                rec.state = State::Queued;
            }
            // Added with `paused: true` and never ran: it comes back paused, not queued.
            if rec.start_paused {
                let (st, _) = step(rec.state, Event::RestoreStartPaused);
                if st != rec.state {
                    rec.state = st;
                    rec.paused_tag = Some("user".to_string());
                }
                rec.start_paused = false;
            }
            // Older builds saved the query of the final link.
            rec.final_url = rec.final_url.as_deref().map(safe_url);
            // What is on disk is the truth for how much we hold.
            if let Some(sc) = Sidecar::load(&sidecar_path(Path::new(&rec.folder), &rec.name)) {
                if rec.state != State::Finished {
                    rec.held = if sc.stream.is_some() { sc.stream_held() } else { sc.held() };
                }
            }
            // The password, cookie or signed query lived in memory only: ask for the link again.
            if rec.needs_login && !rec.mux_needed {
                let (st, _) = step(rec.state, Event::SecretsLost);
                if st == State::NeedsLink {
                    if rec.secret_link && rec.state == State::Paused(PauseReason::User) {
                        rec.resume_paused = true;
                    }
                    rec.state = st;
                    rec.paused_tag = None;
                    rec.status = None;
                    rec.error = Some(needs_link_info(None, true, false));
                }
            }
            inner.live.insert(rec.id.clone(), Live::default());
            inner.records.insert(rec.id.clone(), rec);
        }
        drop(inner);
        self.save();
    }

    /// Keeps the newest 3 `maglev-downloads.corrupt-*` copies.
    fn prune_backups(&self) {
        let Ok(dir) = std::fs::read_dir(&self.session_dir) else { return };
        let names: Vec<String> = dir.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        for old in backups_to_delete(&names, 3) {
            let _ = std::fs::remove_file(self.session_dir.join(old));
        }
    }

    fn save(&self) {
        // One save at a time, snapshot and write together: two saves racing would let an older list land after a newer
        // one, and a removed download would come back after a restart.
        static SAVE_LOCK: Mutex<()> = Mutex::new(());
        let _one_at_a_time = SAVE_LOCK.lock();
        *self.last_save.lock() = Instant::now();
        let file = StoreFile {
            version: 1,
            downloads: self.inner.lock().records.values().map(persisted).collect(),
        };
        match serde_json::to_vec(&file) {
            Ok(bytes) => {
                if let Err(e) = write_atomic(&self.store_path(), &bytes) {
                    warn!("could not save the downloads list: {e}");
                }
            }
            Err(e) => warn!("could not encode the downloads list: {e}"),
        }
    }

    /// The cap on working link downloads (`max_active_downloads`, 0 = no limit). Raising it starts waiting downloads;
    /// lowering it never stops a working one.
    pub fn set_max_active(self: &Arc<Self>, max: u32) {
        self.max_active.store(max, Ordering::Relaxed);
        self.pump();
    }

    /// The session-wide download limit shared with torrents, if one is set.
    fn global_down_bps(&self) -> Option<NonZeroU32> {
        self.session.as_ref().and_then(|s| s.ratelimits.get_download_bps())
    }

    fn has_free_slot(&self, inner: &Inner) -> bool {
        slot_free(Self::active_count(inner), self.max_active.load(Ordering::Relaxed))
    }

    pub fn set_proxy(&self, proxy: Option<String>) {
        *self.proxy.lock() = proxy;
    }

    pub fn set_sort_config(&self, cfg: crate::config::SortByTypeConfig) {
        *self.sort_config.lock() = cfg;
    }

    fn resolve_sort_folder_name(
        &self,
        frozen: Option<&crate::config::SortByTypeFolders>,
        category: Option<&str>,
        name: Option<&str>,
        content_type: Option<&str>,
        extract_audio: bool,
        is_stream: bool,
    ) -> Option<String> {
        let cfg = match frozen {
            Some(f) => crate::config::SortByTypeConfig { folders: f.clone(), ..self.sort_config.lock().clone() },
            None => self.sort_config.lock().clone(),
        };
        if let Some(raw) = category.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(cat) = crate::sort::Category::from_id(raw) {
                return Some(cfg.folders.folder_for(cat).to_string());
            }
            let c = crate::config::clean_folder_name(raw);
            if !c.is_empty() {
                return Some(c);
            }
        }
        if extract_audio {
            return Some(cfg.folders.folder_for(crate::sort::Category::Music).to_string());
        }
        if is_stream {
            return Some(cfg.folders.folder_for(crate::sort::Category::Videos).to_string());
        }
        if name.is_some() || content_type.is_some() {
            let cat = crate::sort::category(name.unwrap_or(""), content_type);
            return Some(cfg.folders.folder_for(cat).to_string());
        }
        None
    }

    pub(super) fn finalize_pending_sort(
        &self,
        id: &str,
        probed_name: &str,
        content_type: Option<&str>,
    ) -> Result<(), ProbeFail> {
        let snap = self.inner.lock().records.get(id).and_then(|r| {
            r.sort_pending.then(|| {
                (
                    r.base_folder.clone().unwrap_or_else(|| r.folder.clone()),
                    r.requested_name.clone(),
                    r.sort_category.clone(),
                    r.extract_audio,
                    r.stream.is_some(),
                    r.sort_folders.clone(),
                )
            })
        });
        let Some((base, req_name, sort_cat, extract_audio, is_stream, frozen)) = snap else {
            return Ok(());
        };
        let effective_name = req_name.as_deref().unwrap_or(probed_name);
        let type_folder = self.resolve_sort_folder_name(
            frozen.as_ref(),
            sort_cat.as_deref(),
            Some(effective_name),
            content_type,
            extract_audio,
            is_stream,
        );
        if let Some(tf) = type_folder {
            let (dir, sorted_into, sort_fallback) = tokio::task::block_in_place(|| {
                crate::relocate::resolve_type_subfolder(Path::new(&base), &tf)
            })
            .map_err(|_| ProbeFail::Enospc)?;
            let mut inner = self.inner.lock();
            if let Some(rec) = inner.records.get_mut(id) {
                if rec.sort_pending {
                    rec.folder = dir.to_string_lossy().into_owned();
                    rec.sorted_into = sorted_into;
                    rec.sort_fallback = sort_fallback;
                    rec.sort_pending = false;
                }
            }
        } else {
            let mut inner = self.inner.lock();
            if let Some(rec) = inner.records.get_mut(id) {
                rec.sort_pending = false;
            }
        }
        Ok(())
    }

    /// The client for a link: its scope comes from the typed host, `allow_lan` and the pinned addresses.
    fn client_for(&self, url: &str, allow_lan: bool, pinned: &[String]) -> Result<Client, EngineError> {
        let scope = LanScope::for_host(&host_of(url), allow_lan, pinned);
        let proxy = self.proxy.lock().clone();
        let mut clients = self.clients.lock();
        if let Some(c) = clients.get(&(proxy.clone(), scope.clone())) {
            return Ok(c.clone());
        }
        let c = build_client(proxy.as_deref(), scope.clone()).map_err(|e| {
            warn!("download client failed: {e}");
            EngineError::new(ErrorCode::Network, "The download client couldn't start. Check the proxy address.")
        })?;
        if clients.len() >= 16 {
            clients.clear();
        }
        clients.insert((proxy, scope), c.clone());
        Ok(c)
    }

    /// A client for a link typed in the add sheet (or pasted again), with the host pinned when `allow_lan` is set.
    async fn scoped_client(&self, url: &str, allow_lan: bool) -> Result<(Client, Vec<String>), EngineError> {
        let host = host_of(url);
        let pinned = if allow_lan && !is_lan_host(&host) { resolve_ips(&host).await? } else { Vec::new() };
        Ok((self.client_for(url, allow_lan, &pinned)?, pinned))
    }

    /// Is this download waiting for a new link? The engine uses it to turn a pasted duplicate into a refresh.
    /// What a debrid job needs to know about the download it started: `None` when the user removed it.
    pub fn child_state(&self, id: &str) -> Option<State> {
        self.state_of(id)
    }

    /// A secret-link (debrid) download that ended on a bad status (404, 410, ...) waits for a fresh link instead of
    /// staying failed. The part file, the size and the validator stay, so `refresh_url` resumes from the same byte.
    /// Returns false for any other download or state.
    pub fn expire_link(self: &Arc<Self>, id: &str) -> bool {
        let ok = self
            .update(id, |r, _| r.secret_link && r.state == State::Error(DlError::HttpStatus))
            .unwrap_or(false);
        if ok {
            self.dispatch(id, Event::LinkDied);
        }
        ok
    }

    pub fn is_needs_link(&self, id: &str) -> bool {
        self.state_of(id) == Some(State::NeedsLink)
    }

    /// The client of a stored download.
    fn client_for_id(&self, id: &str) -> Result<Client, EngineError> {
        let (url, allow, pinned) = self
            .update(id, |r, _| (r.url.clone(), r.allow_lan, r.lan_pinned.clone()))
            .ok_or_else(EngineError::not_found)?;
        self.client_for(&url, allow, &pinned)
    }

    /// Resolves the typed host once and keeps its addresses with the download. Later lookups of that
    /// host may only return these. Nothing to do when it is already pinned.
    async fn pin_lan_host(&self, id: &str) -> Result<(), EngineError> {
        let (url, allow, pinned) = self
            .update(id, |r, _| (r.url.clone(), r.allow_lan, r.lan_pinned.clone()))
            .ok_or_else(EngineError::not_found)?;
        if !allow || !pinned.is_empty() {
            return Ok(());
        }
        let ips = resolve_ips(&host_of(&url)).await?;
        self.update(id, |r, _| r.lan_pinned = ips);
        self.save();
        Ok(())
    }

    /// The user allows the typed host of a download that failed with `LAN_ADDRESS`. The caller retries afterwards.
    pub async fn allow_lan_host(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        let s = self.state_of(id).ok_or_else(EngineError::not_found)?;
        if s != State::Error(DlError::LanAddress) {
            return Err(EngineError::new(ErrorCode::InvalidState, "This download doesn't need that"));
        }
        self.update(id, |r, _| {
            r.allow_lan = true;
            r.lan_pinned.clear();
        });
        self.pin_lan_host(id).await
    }

    fn new_id(&self, inner: &Inner) -> String {
        loop {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
            let n = nanos
                .wrapping_mul(6364136223846793005)
                .wrapping_add(self.counter.fetch_add(1, Ordering::Relaxed));
            let id = format!("dl_{:012x}", n & 0xffff_ffff_ffff);
            if !inner.records.contains_key(&id) {
                return id;
            }
        }
    }

    // ---- state changes ------------------------------------------------------------------------------------------

    /// The blocking tags that apply to one download, after its "Resume anyway" exemption.
    fn blocked_for(&self, id: &str) -> Vec<String> {
        let allowed = self.inner.lock().records.get(id).map(|r| r.allowed_anyway).unwrap_or(false);
        effective_blocked(allowed, &self.blocked.lock())
    }

    fn gov_allows_for(&self, id: &str) -> bool {
        self.blocked_for(id).is_empty()
    }

    /// The tag a new or retried download pauses for: the most user-actionable one (`top_block`).
    fn first_block(&self) -> Option<String> {
        top_block(&self.blocked.lock()).cloned()
    }

    fn is_offline(&self) -> bool {
        self.blocked.lock().iter().any(|t| t == OFFLINE_TAG)
    }

    /// The downloads that belong to one debrid job, as `(download id, file key)`, whatever their state. A debrid job
    /// calls this at load to find a download that was started but never written into the job (the app was killed
    /// between the two saves), so the file is not started a second time.
    pub fn children_of_job(&self, job_id: &str) -> Vec<(String, String)> {
        let inner = self.inner.lock();
        let mut out: Vec<(String, String)> = inner
            .records
            .values()
            .filter(|r| r.debrid_job_id.as_deref() == Some(job_id) && r.state != State::Gone)
            .map(|r| (r.id.clone(), r.file_key.clone().unwrap_or_default()))
            .collect();
        out.sort();
        out
    }

    /// Unties downloads from debrid jobs that no longer exist: every download whose job id `keep` rejects. Such a
    /// download would otherwise wait for a fresh link that no job will ever fetch, with "Paste new link" hidden. Once
    /// untied it is an ordinary link download; its link stays secret (never saved or logged in full). Returns how many
    /// changed.
    pub fn release_debrid_children(&self, keep: &dyn Fn(&str) -> bool) -> usize {
        let n = {
            let mut inner = self.inner.lock();
            let mut n = 0;
            for r in inner.records.values_mut() {
                if r.debrid_job_id.as_deref().map(|j| !keep(j)).unwrap_or(false) {
                    r.debrid_job_id = None;
                    r.file_key = None;
                    n += 1;
                }
            }
            n
        };
        if n > 0 {
            self.save();
        }
        n
    }

    pub fn network_blocked(&self) -> bool {
        blocks_network(&self.blocked.lock())
    }

    fn active_count(inner: &Inner) -> usize {
        inner.records.values().filter(|r| r.state == State::Downloading).count()
    }

    /// Runs the machine for one download and executes the effects that need the whole list.
    fn dispatch(self: &Arc<Self>, id: &str, ev: Event) -> (State, Vec<Effect>) {
        self.dispatch_inner(id, ev, None, None)
    }

    fn dispatch_tagged(self: &Arc<Self>, id: &str, ev: Event, tag: Option<&str>) -> (State, Vec<Effect>) {
        self.dispatch_inner(id, ev, tag, None)
    }

    fn dispatch_inner(self: &Arc<Self>, id: &str, ev: Event, tag: Option<&str>, err_msg: Option<&str>) -> (State, Vec<Effect>) {
        self.dispatch_if(id, tag, err_msg, |_, _| Some(ev)).unwrap_or((State::Gone, vec![]))
    }

    /// Runs `prepare` and the machine step it asks for under one lock, so nothing (a Resume, a pass of the queue) can
    /// slip between a change to the record and its transition. `prepare` returns the event to step, or None to leave
    /// the record as it found it; the result is None then, and when the record is gone.
    fn dispatch_if(
        self: &Arc<Self>,
        id: &str,
        tag: Option<&str>,
        err_msg: Option<&str>,
        prepare: impl FnOnce(&mut DlRecord, &mut Live) -> Option<Event>,
    ) -> Option<(State, Vec<Effect>)> {
        let mut guard = self.inner.lock();
        let inner = &mut *guard;
        let rec = inner.records.get_mut(id)?;
        let live = inner.live.entry(id.to_string()).or_default();
        let ev = prepare(rec, live)?;
        let before = rec.state;
        let (next, effects) = step(before, ev);
        rec.state = next;
        // Audio-extraction downloads always hold in Verifying with mux_needed = true until Kotlin finishes or removes them.
        if rec.extract_audio && next == State::Verifying {
            rec.mux_needed = true;
            // Only on the way in: an event that leaves a running conversion in `Verifying` must not wipe its percent.
            if before != State::Verifying {
                rec.mux_progress = None;
            }
        }
        // Count what the stretch that is ending downloaded, before the effects touch `held`.
        account_leave(rec, live, before, self.metered.load(Ordering::Relaxed));

        match next {
            State::Paused(PauseReason::User) => rec.paused_tag = Some("user".to_string()),
            State::Paused(PauseReason::Storage) => {
                rec.paused_tag = Some(storage_pause_tag(tag, rec.paused_tag.as_deref()));
            }
            State::Paused(_) => {
                if before != next || tag.is_some() {
                    rec.paused_tag = tag.map(str::to_string).or_else(|| rec.paused_tag.clone());
                }
            }
            _ => rec.paused_tag = None,
        }
        if next == State::Finished {
            rec.allowed_anyway = false;
        }
        match next {
            State::Error(e) => {
                let message = if e == DlError::MuxFailed && rec.extract_audio {
                    err_msg
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| "Couldn't take the sound from this video. Try again.".to_string())
                } else {
                    error_message(e, rec.status)
                };
                rec.error = Some(DlErrInfo {
                    code: e.as_str().to_string(),
                    message,
                    http_status: if e == DlError::HttpStatus { rec.status } else { None },
                });
            }
            State::NeedsLink => {
                rec.error = Some(needs_link_info(rec.status, rec.needs_login, rec.link_login));
            }
            State::Downloading | State::Queued | State::Resolving | State::Verifying | State::Finished => {
                rec.error = None;
            }
            _ => {}
        }
        if next == State::Downloading && before != State::Downloading {
            live.bps = 0;
        }
        if next != State::Downloading {
            live.bps = 0;
            live.stalled = false;
        }

        for e in &effects {
            match e {
                Effect::Probe => {
                    rec.status = None;
                    rec.error = None;
                    let me = self.clone();
                    let id2 = id.to_string();
                    let jh = self.handle.spawn(async move { me.run_probe(id2).await });
                    if let Some(old) = live.task.replace(jh) {
                        old.abort();
                    }
                }
                Effect::StartSegments => {
                    live.attempts = 0;
                    live.denied = 0;
                    live.stalls = 0;
                    live.stalled = false;
                    rec.notice = None;
                    let me = self.clone();
                    let id2 = id.to_string();
                    let jh = self.handle.spawn(async move { me.transfer(id2).await });
                    if let Some(old) = live.task.replace(jh) {
                        old.abort();
                    }
                }
                Effect::CancelTasks => {
                    if let Some(t) = live.task.take() {
                        t.abort();
                    }
                }
                Effect::FlushSidecar => write_record_sidecar(rec, live),
                Effect::Notice(Notice::ServerSentWholeFile) => rec.notice = Some(WHOLE_FILE_NOTICE.to_string()),
                Effect::Notice(Notice::DiskFull) => rec.notice = None,
                Effect::RenamePart => {
                    if let Err(msg) = finish_files(rec) {
                        warn!("could not finish the download: {msg}");
                        rec.state = State::Error(DlError::Permission);
                        rec.error = Some(DlErrInfo {
                            code: DlError::Permission.as_str().to_string(),
                            message: error_message(DlError::Permission, None),
                            http_status: None,
                        });
                    }
                }
                Effect::DeletePartIf(delete) => {
                    delete_files(rec, *delete, before == State::Finished);
                }
                _ => {}
            }
        }

        account_settle(rec, live, now_secs());
        let final_state = rec.state;
        if final_state == State::Gone {
            inner.records.remove(id);
            inner.live.remove(id);
        }
        drop(guard);
        if before != next || !effects.is_empty() {
            self.save();
        }
        Some((final_state, effects))
    }

    fn update<R>(&self, id: &str, f: impl FnOnce(&mut DlRecord, &mut Live) -> R) -> Option<R> {
        let mut guard = self.inner.lock();
        let inner = &mut *guard;
        let rec = inner.records.get_mut(id)?;
        let live = inner.live.entry(id.to_string()).or_default();
        Some(f(rec, live))
    }

    fn state_of(&self, id: &str) -> Option<State> {
        self.inner.lock().records.get(id).map(|r| r.state)
    }

    // ---- public API (called from the engine) ------------------------------------------------------------------------

    /// Starts a download. Returns at once; the probe runs on the runtime.
    pub fn add(self: &Arc<Self>, url: &str, options_json: &str) -> Result<AddedDownload, EngineError> {
        let mut opts = parse_options(options_json)?;
        let convert_ext = convert_ext(opts.audio_format.as_deref());
        let (clean, auth) = parse_http_url(url)?;
        // Video and audio from a video site run as a stream of two plain files.
        let two_files = opts.parts.take();
        // The sound of a stream is taken out of its one saved track, so a stream may extract. Two plain files may not:
        // they are joined, which is a different post-step.
        if opts.extract_audio && two_files.is_some() {
            return Err(EngineError::new(ErrorCode::InvalidArgument, "Those download options aren't valid"));
        }
        if let Some(p) = two_files.as_ref() {
            if opts.stream.is_some() {
                return Err(EngineError::new(ErrorCode::InvalidArgument, "Those download options aren't valid"));
            }
            parse_http_url(&p.audio.url)?;
            opts.stream = Some(StreamSpec { kind: StreamKind::Parts, variant_id: "parts".to_string(), audio_id: None });
        }
        let base_folder = opts
            .folder
            .clone()
            .filter(|f| !f.trim().is_empty())
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        let requested_name = opts
            .name
            .as_deref()
            .map(sanitize_filename)
            .map(|n| if let Some(ext) = convert_ext { with_extension(&n, ext) } else { n });
        let should_sort = opts.sort.unwrap_or_else(|| self.sort_config.lock().enabled);
        let (folder, stored_base, sort_pending, sort_category, sorted_into, sort_fallback) = if should_sort {
            (base_folder.clone(), Some(base_folder.clone()), true, opts.category.clone(), None, false)
        } else {
            (base_folder.clone(), None, false, None, None, false)
        };
        let sort_folders = should_sort.then(|| self.sort_config.lock().folders.clone());
        let url_str = clean.to_string();
        let block = self.first_block();
        let id = {
            let mut inner = self.inner.lock();
            let want_stream = opts.stream.as_ref().map(|s| (s.variant_id.clone(), s.audio_id.clone()));
            let same_stream = |r: &DlRecord| {
                r.stream.as_ref().map(|s| (s.variant_id.clone(), s.audio_id.clone())) == want_stream
            };
            if let Some(existing) = inner.records.values().find(|r| {
                (same_link(r, &url_str, &folder)
                    || (sort_pending
                        && r.base_folder.as_deref() == Some(base_folder.as_str())
                        && same_link(r, &url_str, &r.folder)))
                    && same_stream(r)
                    && r.extract_audio == opts.extract_audio
                    && r.audio_convert.as_ref().map(|c| c.format.as_str()) == opts.audio_format.as_deref().filter(|_| convert_ext.is_some())
            }) {
                let mut e = EngineError::duplicate(existing.id.clone());
                e.message = "This link is already in your downloads".to_string();
                return Err(e);
            }
            let id = self.new_id(&inner);
            // Governance blocks: the record is created paused and nothing touches the network until it clears.
            let (reason, tag) = match &block {
                Some(tag) => {
                    let r = if opts.paused { PauseReason::User } else { reason_for_tag(tag) };
                    (Some(r), Some(tag.clone()))
                }
                None => (None, None),
            };
            let (state, _) = match reason {
                Some(r) => step(State::None, Event::AddBlocked(r)),
                None => step(State::None, Event::Add { url_ok: true }),
            };
            let paused_tag = match reason {
                Some(PauseReason::User) => Some("user".to_string()),
                Some(PauseReason::Storage) => Some(storage_pause_tag(tag.as_deref(), None)),
                Some(_) => tag,
                None => None,
            };
            let rec = DlRecord {
                paused_tag,
                id: id.clone(),
                url: url_str,
                state,
                folder,
                requested_name,
                base_folder: stored_base,
                sort_pending,
                sorted_into,
                sort_fallback,
                sort_category,
                sort_folders,
                added_at: now_secs(),
                down_limit_bps: opts.down_limit_bps.unwrap_or(0),
                segments: opts.segments.unwrap_or(1),
                start_paused: opts.paused && block.is_none(),
                allow_lan: opts.allow_lan,
                page_url: clean_page_url(opts.page_url.as_deref()),
                // Only meaningful with a page to read again; without one there is nothing to mark.
                from_read: opts.from_read && clean_page_url(opts.page_url.as_deref()).is_some(),
                extract_audio: opts.extract_audio,
                secret_link: opts.secret_link,
                debrid_job_id: opts.debrid_job_id.clone(),
                file_key: opts.file_key.clone(),
                audio_convert: convert_ext.map(|ext| AudioConvert {
                    format: ext.to_string(),
                    // Opus keeps the site's packets, so there is no bit rate to record.
                    kbps: if ext == "mp3" { opts.mp3_bitrate.unwrap_or(0) } else { 0 },
                    title: clip_text(opts.audio_title.as_deref(), 200),
                    artist: clip_text(opts.audio_artist.as_deref(), 200),
                    cover_path: opts.audio_cover_path.clone().unwrap_or_default(),
                }),
                timing: Timing::new(),
                stream: opts.stream.as_ref().map(|s| StreamRec {
                    kind: s.kind,
                    variant_id: s.variant_id.clone(),
                    audio_id: s.audio_id.clone(),
                    segments_done: 0,
                    segments_total: 0,
                    chunks: opts.stream_chunks.unwrap_or(super::stream::DEFAULT_IN_FLIGHT as u32),
                }),
                ..DlRecord::default()
            };
            let h = opts.headers.clone().unwrap_or_default();
            let mut rec = rec;
            let host_cookies = h.host_cookies();
            // Sign-in details stay in memory. Only the fact that they are needed is saved.
            rec.needs_login = auth.is_some()
                || h.cookie.is_some()
                || !host_cookies.is_empty()
                || has_secret_query(&rec.url)
                || rec.secret_link;
            rec.link_login = auth.is_some();
            inner.live.insert(
                id.clone(),
                Live {
                    auth,
                    cookie: h.cookie,
                    referer: h.referer,
                    user_agent: h.user_agent,
                    origin: h.origin,
                    retry_origin: h.retry_origin,
                    host_cookies,
                    two_files,
                    ..Live::default()
                },
            );
            inner.records.insert(id.clone(), rec);
            id
        };
        self.save();
        if block.is_some() {
            // Paused by governance: the probe runs when the transfer starts (`transfer` probes an unnamed record).
            return Ok(AddedDownload { id });
        }
        // Persist and Probe are the effects of the `Add` row.
        // The handle is stored while the list is locked, so a fast probe that starts the transfer can't have its
        // transfer handle overwritten by this one afterwards.
        {
            let me = self.clone();
            let id2 = id.clone();
            let mut inner = self.inner.lock();
            let jh = self.handle.spawn(async move { me.run_probe(id2).await });
            inner.live.entry(id.clone()).or_default().task = Some(jh);
        }
        Ok(AddedDownload { id })
    }

    pub fn pause(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        let s = self.state_of(id).ok_or_else(EngineError::not_found)?;
        // A probing download, and one that governance paused, can be held by the user too (Pause all).
        let can = match s {
            State::Downloading | State::Queued | State::Resolving => true,
            State::Paused(r) => r != PauseReason::User,
            _ => false,
        };
        if can {
            self.update(id, |r, _| {
                r.start_paused = false;
                r.allowed_anyway = false;
            });
            self.dispatch(id, Event::UserPause);
        }
        Ok(())
    }

    /// "Resume anyway": exempt the download from the rule tags, then resume it.
    pub fn resume_anyway(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        self.state_of(id).ok_or_else(EngineError::not_found)?;
        self.update(id, |r, _| r.allowed_anyway = true);
        self.resume(id)?;
        // A download that is already queued or running only needs a governance pass.
        self.pump();
        Ok(())
    }

    pub fn resume(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        let s = self.state_of(id).ok_or_else(EngineError::not_found)?;
        if matches!(s, State::Paused(_)) {
            self.dispatch(id, Event::UserResume);
            self.pump();
        }
        Ok(())
    }

    /// Retry from an error. After `FILE_CHANGED` it is a restart: the old bytes belong to a different file.
    pub fn retry(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        let s = self.state_of(id).ok_or_else(EngineError::not_found)?;
        if s == State::Finished {
            return self.redownload(id);
        }
        let State::Error(e) = s else {
            return Err(EngineError::new(ErrorCode::InvalidState, "Only a failed download can be retried"));
        };
        // A failed join runs the join again; nothing is fetched.
        if e == DlError::MuxFailed {
            self.dispatch(id, Event::RetryMux);
            return Ok(());
        }
        if matches!(e, DlError::FileChanged | DlError::ChangedWhileDownloading | DlError::ChecksumMismatch) {
            let changed = e != DlError::ChecksumMismatch;
            self.update(id, |rec, live| {
                delete_partial(rec);
                rec.held = 0;
                // A different file: the time, finish and bytes counted so far belong to the old one.
                if changed {
                    rec.timing.reset();
                    live.acct = Some(0);
                }
                rec.validator = None;
                rec.size = None;
                rec.resumable = false;
                // A different file: splitting may be tried again after the new probe.
                rec.split_off = false;
            });
        }
        // Wi-Fi-only, VPN-only, offline and the other reasons gate the request here too.
        if let Some(tag) = top_block(&self.blocked_for(id)).cloned() {
            self.dispatch_tagged(id, Event::UserRetryBlocked(reason_for_tag(&tag)), Some(tag.as_str()));
            return Ok(());
        }
        self.dispatch(id, Event::UserRetry);
        Ok(())
    }

    /// Download again: a finished download whose file was deleted outside Maglev. Kotlin looked at the file before
    /// calling (it also checks the copy in a custom folder, which Rust can't see). Every byte the record held belongs
    /// to the deleted file, so the download starts from 0. The name stays: the old file is gone, so the finish takes
    /// the same name, and only a file that came back meanwhile makes it pick a free one.
    fn redownload(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        let present = self
            .update(id, |r, _| !r.name.is_empty() && final_path(Path::new(&r.folder), &r.name).exists())
            .ok_or_else(EngineError::not_found)?;
        if present {
            return Err(EngineError::new(ErrorCode::InvalidState, "The file is still there"));
        }
        self.update(id, |rec, live| {
            delete_partial(rec);
            rec.held = 0;
            rec.timing.reset();
            live.acct = Some(0);
            rec.validator = None;
            rec.size = None;
            rec.resumable = false;
            rec.split_off = false;
            rec.mux_needed = false;
            rec.mux_progress = None;
            rec.notice = None;
            rec.status = None;
            if let Some(s) = rec.stream.as_mut() {
                s.segments_done = 0;
                s.segments_total = 0;
            }
        });
        if let Some(tag) = top_block(&self.blocked_for(id)).cloned() {
            self.dispatch_tagged(id, Event::UserRedownloadBlocked(reason_for_tag(&tag)), Some(tag.as_str()));
            return Ok(());
        }
        self.dispatch(id, Event::UserRedownload);
        Ok(())
    }

    pub fn remove(self: &Arc<Self>, id: &str, delete_files: bool) -> Result<(), EngineError> {
        if self.state_of(id).is_none() {
            return Err(EngineError::not_found());
        }
        self.dispatch(id, Event::Remove { delete_files });
        Ok(())
    }

    pub fn set_limits(&self, id: &str, json: &str) -> Result<(), EngineError> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct L {
            down_limit_bps: Option<u64>,
        }
        let l: L = serde_json::from_str(json)
            .map_err(|_| EngineError::new(ErrorCode::InvalidArgument, "Those limits aren't valid"))?;
        let v = l.down_limit_bps.unwrap_or(0);
        self.update(id, |rec, _| rec.down_limit_bps = v).ok_or_else(EngineError::not_found)?;
        self.save();
        Ok(())
    }

    /// Probes a link for the add sheet. Nothing is stored.
    pub async fn probe_url(&self, url: &str, options_json: &str) -> Result<ProbeResult, EngineError> {
        let opts = parse_options(options_json)?;
        let (clean, auth) = parse_http_url(url)?;
        if self.network_blocked() {
            return Err(EngineError::new(ErrorCode::Blocked, BLOCKED_MSG));
        }
        let (client, _) = self.scoped_client(clean.as_str(), opts.allow_lan).await?;
        let h = opts.headers.unwrap_or_default();
        let hdrs = LinkHeaders::from_options(&h);
        match probe_request(&client, clean.as_str(), auth.as_ref(), &hdrs).await {
            Ok(r) => Ok(ProbeResult {
                name: {
                    let n = opts.name.as_deref().map(sanitize_filename).unwrap_or(r.name);
                    match convert_ext(opts.audio_format.as_deref()) { Some(ext) => with_extension(&n, ext), None => n }
                },
                size: r.info.size,
                resumable: r.info.resumable,
                url_display: display_url(&r.final_url),
            }),
            Err(f) => Err(probe_error(f)),
        }
    }

    /// Gives a download a new link. A `NeedsLink` download takes a link to the same file and goes back in the queue;
    /// another file is `FILE_CHANGED`, as it always was. A paused plain-file download takes a link to the same file
    /// (`paused_link_fit`) and stays paused (the app resumes it when it was the one that paused it). Another file, a
    /// server that can't continue, or a record that never knew its size and ETag changes nothing and answers
    /// `FILE_CHANGED`; the app then offers "Start over with this link", which is `options.restart`.
    pub async fn refresh_url(self: &Arc<Self>, id: &str, url: &str, options_json: &str) -> Result<(), EngineError> {
        let opts = parse_options(options_json)?;
        let (clean, auth) = parse_http_url(url)?;
        let (state, size, validator, is_stream, old_url, old_lan, old_pinned) = self
            .update(id, |r, _| {
                (r.state, r.size, r.validator.clone(), r.stream.is_some(), r.url.clone(), r.allow_lan, r.lan_pinned.clone())
            })
            .ok_or_else(EngineError::not_found)?;
        let paused = matches!(state, State::Paused(_));
        if state != State::NeedsLink && !paused {
            let msg = if matches!(state, State::Downloading | State::Queued | State::Resolving) {
                "Pause the download first, then give it a new link"
            } else {
                "This download doesn't need a new link"
            };
            return Err(EngineError::new(ErrorCode::InvalidState, msg));
        }
        if opts.restart && !paused {
            return Err(EngineError::new(ErrorCode::InvalidState, "Only a paused download can start over with a new link"));
        }
        if self.network_blocked() {
            return Err(EngineError::new(ErrorCode::Blocked, BLOCKED_MSG));
        }
        if is_stream {
            // A stream's segment list can't be compared while paused; it takes a new link when it needs one.
            if paused {
                return Err(EngineError::new(ErrorCode::InvalidState, "A video stream takes a new link only when it needs one"));
            }
            return self.refresh_stream_url(id, clean, auth, opts).await;
        }
        // A device on the user's network they allowed once stays allowed for a new link to the same host (or one of
        // its pinned addresses), with the addresses it was pinned to; the app never sends the permission again.
        let new_host = host_of(clean.as_str());
        let same_host = old_lan && new_host == host_of(&old_url);
        let carry = old_lan && (same_host || old_pinned.contains(&new_host));
        let allow_lan = opts.allow_lan || carry;
        let (client, pinned) = if same_host && !old_pinned.is_empty() {
            (self.client_for(clean.as_str(), true, &old_pinned)?, old_pinned)
        } else {
            self.scoped_client(clean.as_str(), allow_lan).await?
        };
        let h = opts.headers.clone().unwrap_or_default();
        let reply = probe_request(&client, clean.as_str(), auth.as_ref(), &LinkHeaders::from_options(&h))
            .await
            .map_err(probe_error)?;
        let bind = NewLinkBind { clean: &clean, final_url: &reply.final_url, auth, opts: &opts, allow_lan, pinned };

        if state == State::NeedsLink {
            // As it always was: the old comparison, the record's facts untouched.
            let same = link_matches(size, validator.as_deref(), &reply.info);
            if same {
                self.update(id, |rec, live| bind.apply(rec, live));
            }
            self.apply_new_link(id, same);
            if same {
                self.pump();
                return Ok(());
            }
            return Err(EngineError::new(ErrorCode::FileChanged, FILE_CHANGED_MSG));
        }

        if opts.restart {
            return self.start_over(id, &bind, &reply);
        }
        // Same size but no ETag or date to vouch for it (another host's mirror rarely repeats them): the paused
        // download has stopped writing, so slices of the new link are compared with the bytes on disk, off the lock.
        let plan = self.update(id, |rec, live| OverlapPlan::take(rec, live, &reply.info)).flatten();
        let overlap = match &plan {
            Some(p) => Some(overlap_matches(&client, clean.as_str(), bind.auth.as_ref(), &LinkHeaders::from_options(&h), p).await),
            None => None,
        };
        // The checks took a while. Under one lock: still paused (it may have been resumed), still the same file and
        // bytes as the record holds now, then the link and the transition together.
        let mut refusal: Option<EngineError> = None;
        let stepped = self.dispatch_if(id, None, None, |rec, live| {
            if !matches!(rec.state, State::Paused(_)) || plan.as_ref().is_some_and(|p| !p.still_holds(rec)) {
                refusal = Some(EngineError::new(ErrorCode::InvalidState, CHANGED_MEANWHILE_MSG));
                return None;
            }
            if let Err(msg) = paused_link_fit(rec.size, rec.validator.as_deref(), rec.held, &reply.info, overlap) {
                refusal = Some(EngineError::new(ErrorCode::FileChanged, msg));
                return None;
            }
            bind.apply(rec, live);
            // The file's facts as this link states them: the same size and ETag, and its own resume support.
            rec.size = reply.info.size;
            rec.validator = reply.info.validator.clone();
            // Equal bytes vouch for a link with no ETag or date: it resumes with a plain Range (no validator).
            rec.resumable = reply.info.resumable || (overlap == Some(true) && link_can_continue(&reply.info));
            rec.parts_ok = reply.ranges_ok;
            if let Some(p) = plan.as_ref().filter(|_| overlap == Some(true)) {
                // A resume trusts the record on disk only when its validator is the link's own (or both have none), so
                // the bytes the overlap vouched for are recorded under the new validator, split layout and all.
                let folder = PathBuf::from(&rec.folder);
                let mut sc = Sidecar::new(&reply.final_url, &rec.name, rec.size, rec.validator.clone());
                sc.segments = p.segments.clone();
                let _ = sc.save(&sidecar_path(&folder, &rec.name));
            }
            Some(Event::NewLink { matches: true })
        });
        match (stepped, refusal) {
            (_, Some(e)) => Err(e),
            (Some(_), None) => Ok(()),
            (None, None) => Err(EngineError::not_found()),
        }
    }

    /// "Start over with this link": the bytes so far belong to the old file, so they go with its name, size and ETag
    /// (a name the user typed stays). The link is bound and the download probes it, or stays paused for a rule that
    /// holds it; a transfer that later finds no name probes before it writes. All of it, the transition included,
    /// happens under one lock and only while the download is still paused, so no transfer is writing and a Resume
    /// can't slip in between.
    fn start_over(self: &Arc<Self>, id: &str, bind: &NewLinkBind<'_>, reply: &ProbeReply) -> Result<(), EngineError> {
        // A user pause is lifted by Start over; a rule that holds the download still holds it.
        let tag = top_block(&self.blocked_for(id)).cloned();
        let ev = match tag.as_deref() {
            Some(t) => Event::UserStartOverBlocked(reason_for_tag(t)),
            None => Event::UserStartOver,
        };
        let mut moved_on = false;
        let stepped = self.dispatch_if(id, tag.as_deref(), None, |rec, live| {
            if !matches!(rec.state, State::Paused(_)) {
                return None;
            }
            delete_partial(rec);
            rec.held = 0;
            rec.timing.reset();
            live.acct = Some(0);
            rec.split_off = false;
            rec.notice = None;
            rec.name = String::new();
            bind.apply(rec, live);
            rec.size = reply.info.size;
            rec.validator = reply.info.validator.clone();
            rec.resumable = reply.info.resumable;
            rec.parts_ok = reply.ranges_ok;
            moved_on = true;
            Some(ev)
        });
        match stepped {
            Some(_) if moved_on => Ok(()),
            Some(_) | None if self.state_of(id).is_none() => Err(EngineError::not_found()),
            _ => Err(EngineError::new(ErrorCode::InvalidState, CHANGED_MEANWHILE_MSG)),
        }
    }

    /// Feeds the machine the answer to a fresh link. A secret-link download the user had paused before a restart
    /// takes the link and stays paused.
    fn apply_new_link(self: &Arc<Self>, id: &str, matches: bool) {
        self.dispatch(id, Event::NewLink { matches });
        if matches && self.update(id, |r, _| std::mem::take(&mut r.resume_paused)).unwrap_or(false) {
            self.dispatch(id, Event::UserPause);
        }
    }

    /// The engine's network word: metered or not. Only splits bytes; never pauses anything.
    pub fn set_metered(&self, metered: bool) {
        self.metered.store(metered, Ordering::Relaxed);
    }

    /// The default network changed from one live network to another. A socket opened on the
    /// old network is dead, but nothing tells the transfer until a read timeout. Every working or probing download
    /// (streams included) gets its task aborted and started again at once: the transfer resumes from the written
    /// position (sidecar, Range) on the new network. No state change, no `paused_by`, no attempt counted.
    pub fn network_changed(self: &Arc<Self>) {
        let mut guard = self.inner.lock();
        let inner = &mut *guard;
        for (id, rec) in inner.records.iter() {
            let resolving = match rec.state {
                State::Downloading => false,
                State::Resolving => true,
                _ => continue,
            };
            // Cancel the old task first, so two tasks never write the same part file at once.
            let live = inner.live.entry(id.clone()).or_default();
            if let Some(old) = live.task.take() {
                old.abort();
            }
            let me = self.clone();
            let id2 = id.clone();
            let jh = if resolving {
                self.handle.spawn(async move { me.run_probe(id2).await })
            } else {
                self.handle.spawn(async move { me.transfer(id2).await })
            };
            live.task = Some(jh);
        }
    }

    /// The one-second timing pass, called from the engine's governance tick. `elapsed` is the wall time
    /// since the previous pass. Time counts for a download in `Downloading` or `Verifying` (the join), bytes only in
    /// `Downloading`; the list is written at most every `TIMING_SAVE_EVERY` while something is timed, so a kill
    /// loses no more than that.
    pub fn account(&self, elapsed: Duration, metered: bool) {
        self.metered.store(metered, Ordering::Relaxed);
        let mut any = false;
        {
            let mut guard = self.inner.lock();
            let inner = &mut *guard;
            for (id, rec) in inner.records.iter_mut() {
                let live = inner.live.entry(id.clone()).or_default();
                any |= account_one(rec, live, elapsed, metered);
            }
        }
        if any && self.last_save.lock().elapsed() >= TIMING_SAVE_EVERY {
            self.save();
        }
    }

    pub fn snapshots(&self) -> Vec<Value> {
        let inner = self.inner.lock();
        let mut recs: Vec<&DlRecord> = inner.records.values().collect();
        recs.sort_by(|a, b| a.added_at.cmp(&b.added_at).then_with(|| a.id.cmp(&b.id)));
        recs.into_iter()
            .map(|r| {
                let bps = inner.live.get(&r.id).map(|l| l.bps).unwrap_or(0);
                let stalled = r.state == State::Downloading && inner.live.get(&r.id).map(|l| l.stalled).unwrap_or(false);
                let eta: i64 = match (r.size, r.state) {
                    (Some(total), State::Downloading) if bps > 0 => (total.saturating_sub(r.held) / bps) as i64,
                    _ => -1,
                };
                let name = if !r.name.is_empty() {
                    r.name.clone()
                } else {
                    r.requested_name
                        .clone()
                        .or_else(|| super::content_disposition::filename_from_url(&r.url).map(|n| sanitize_filename(&n)))
                        .unwrap_or_else(|| "Download".to_string())
                };
                json!({
                    "id": r.id,
                    "url_display": if r.secret_link { origin_only(&r.url).trim_end_matches('/').to_string() } else { display_url(&r.url) },
                    "name": name,
                    "state": state_name(r.state),
                    "paused_by": if matches!(r.state, State::Paused(_)) { r.paused_tag.clone() } else { None },
                    "allowed_anyway": r.allowed_anyway,
                    "page_url": r.page_url,
                    "from_read": r.from_read,
                    "size": r.size,
                    "downloaded": r.held,
                    "down_bps": bps,
                    "stalled": stalled,
                    "eta": eta,
                    "segments_active": if r.state == State::Downloading {
                        inner.live.get(&r.id).and_then(|l| l.parts.as_ref()).map(|p| p.active()).unwrap_or(1)
                    } else {
                        0
                    },
                    "down_limit_bps": r.down_limit_bps,
                    "resumable": r.resumable || r.stream.is_some(),
                    "stream": r.stream.as_ref().map(|s| json!({
                        "kind": s.kind,
                        "segments_done": s.segments_done,
                        "segments_total": s.segments_total,
                    })),
                    "mux_needed": r.mux_needed && r.state == State::Verifying,
                    "extract_audio": r.extract_audio,
                    "audio_convert": r.audio_convert,
                    "mux_progress": if r.mux_needed && r.state == State::Verifying { r.mux_progress } else { None },
                    "folder": r.folder,
                    "debrid_job_id": r.debrid_job_id,
                    "secret_link": r.secret_link,
                    "file_key": r.file_key,
                    "sorted_into": r.sorted_into,
                    "sort_fallback": r.sort_fallback,
                    "added_at": r.added_at,
                    "error": r.error,
                    "notice": r.notice,
                    "active_secs": r.timing.active_secs(),
                    "finished_at": r.timing.finished_at,
                    "session_bytes": r.timing.session_bytes,
                    "bytes_wifi": r.timing.bytes_wifi,
                    "bytes_mobile": r.timing.bytes_mobile,
                })
            })
            .collect()
    }

    /// Flushes every sidecar and stops every task. Called from the engine's shutdown.
    pub fn shutdown(self: &Arc<Self>) {
        let ids: Vec<String> = self.inner.lock().records.keys().cloned().collect();
        for id in ids {
            let working = matches!(self.state_of(&id), Some(State::Downloading));
            if working {
                // The state stays `Downloading` on disk, and `Restore` turns it into `Queued` at the next start.
                self.update(&id, |rec, live| {
                    if let Some(t) = live.task.take() {
                        t.abort();
                    }
                    write_record_sidecar(rec, live);
                });
            } else {
                self.update(&id, |_, live| {
                    if let Some(t) = live.task.take() {
                        t.abort();
                    }
                });
            }
        }
        self.save();
    }

    // ---- governance ---------------------------------------------------------------------------------------------------

    pub fn set_blocked(self: &Arc<Self>, blocked: &[String]) {
        *self.blocked.lock() = download_tags(blocked);
        self.govern();
    }

    /// Starts queued downloads when a slot is free.
    pub fn pump(self: &Arc<Self>) {
        self.govern();
    }

    /// One governance pass: block or clear by the engine's reasons, restart dead tasks, fill free slots.
    pub fn govern(self: &Arc<Self>) {
        let blocked = self.blocked.lock().clone();

        // Snapshot the facts, then act without holding the lock.
        struct Fact {
            id: String,
            state: State,
            tag: Option<String>,
            dead: bool,
            added_at: i64,
            folder: String,
            size: Option<u64>,
            held: u64,
            allowed: bool,
        }
        let facts: Vec<Fact> = {
            let inner = self.inner.lock();
            inner
                .records
                .values()
                .map(|r| Fact {
                    id: r.id.clone(),
                    state: r.state,
                    tag: r.paused_tag.clone(),
                    dead: r.state == State::Downloading
                        && inner
                            .live
                            .get(&r.id)
                            .map(|l| l.task.as_ref().map(|t| t.is_finished()).unwrap_or(true))
                            .unwrap_or(true),
                    added_at: r.added_at,
                    folder: r.folder.clone(),
                    size: r.size,
                    held: r.held,
                    allowed: r.allowed_anyway,
                })
                .collect()
        };

        for f in &facts {
            match f.state {
                State::Downloading => {
                    if f.dead {
                        // The task ended without a state change (a panic). Do not leave the download spinning.
                        self.dispatch(&f.id, Event::Transient { attempts: MAX_ATTEMPTS });
                    }
                }
                // Storage pauses clear on their own once the governance tag is gone and the space is back.
                State::Paused(PauseReason::Storage) => {
                    let tagged = blocked.iter().any(|t| reason_for_tag(t) == PauseReason::Storage);
                    if !tagged && fits(f.size, f.held, free_space(Path::new(&f.folder))) {
                        self.dispatch(&f.id, Event::GovClear(PauseReason::Storage));
                    }
                }
                State::Paused(r) if r != PauseReason::User && r != PauseReason::Storage => {
                    let mine = effective_blocked(f.allowed, &blocked);
                    let still = f.tag.as_ref().map(|t| mine.contains(t)).unwrap_or(false);
                    if !still {
                        self.dispatch(&f.id, Event::GovClear(r));
                    }
                }
                _ => {}
            }
        }

        // Second pass, on the states the first pass left: a download that is working, waiting or probing while a tag
        // still blocks is paused for the top tag. This catches a download that a cleared reason just put back in
        // the queue while another reason still applies, and one that `resume` just woke up.
        if !blocked.is_empty() {
            let ids: Vec<String> = facts.iter().map(|f| f.id.clone()).collect();
            for id in ids {
                let Some(state) = self.state_of(&id) else { continue };
                if let Some((ev, tag)) = gov_event(state, &self.blocked_for(&id)) {
                    self.dispatch_tagged(&id, ev, Some(tag.as_str()));
                }
            }
        }

        // Queued downloads start in `added_at` order while slots are free and nothing blocks.
        {
            let mut queued: Vec<(i64, String)> = facts
                .iter()
                .filter(|f| matches!(f.state, State::Queued) || self.state_of(&f.id) == Some(State::Queued))
                .filter(|f| self.gov_allows_for(&f.id))
                .map(|f| (f.added_at, f.id.clone()))
                .collect();
            queued.sort();
            queued.dedup();
            for (_, id) in queued {
                // Check the slot and take it under one lock, so a probe finishing now can't pass the cap too.
                let _start = self.start_lock.lock();
                if !self.has_free_slot(&self.inner.lock()) {
                    break;
                }
                if self.state_of(&id) == Some(State::Queued) {
                    self.dispatch(&id, Event::SlotFree { gov_allows: true });
                }
            }
        }
    }

    // ---- tasks --------------------------------------------------------------------------------------------------------

    /// Probe task for `Add` and `UserRetry`. Feeds the machine the probe events.
    async fn run_probe(self: Arc<Self>, id: String) {
        let outcome = self.do_probe(&id).await;
        match outcome {
            Ok(()) => {
                let (start_paused, space_ok) = self
                    .update(&id, |r, _| (r.start_paused, fits(r.size, r.held, free_space(Path::new(&r.folder)))))
                    .unwrap_or((false, true));
                // The slot is checked and taken under one lock, so two starts can't both pass the cap.
                let (state, _) = {
                    let _start = self.start_lock.lock();
                    let slot_free = self.has_free_slot(&self.inner.lock());
                    let gov_allows = self.gov_allows_for(&id);
                    let ev = if start_paused {
                        Event::ProbeOk { slot_free: false, gov_allows: true, space_ok }
                    } else {
                        Event::ProbeOk { slot_free, gov_allows, space_ok }
                    };
                    self.dispatch(&id, ev)
                };
                if start_paused && state == State::Queued {
                    self.update(&id, |r, _| r.start_paused = false);
                    self.dispatch(&id, Event::UserPause);
                }
            }
            Err(ProbeFail::Auth(s)) | Err(ProbeFail::Refused(s)) => {
                self.update(&id, |r, _| r.status = Some(s));
                self.dispatch(&id, Event::ProbeAuth);
            }
            Err(ProbeFail::Status(s, _)) => {
                self.update(&id, |r, _| r.status = Some(s));
                self.dispatch(&id, Event::ProbeStatus);
            }
            Err(ProbeFail::Html) => {
                self.dispatch(&id, Event::ProbeHtml { url_looks_like_file: true });
            }
            Err(ProbeFail::LocalRedirect) => {
                self.dispatch(&id, Event::LocalRedirect);
            }
            Err(ProbeFail::LanAddress) => {
                self.dispatch(&id, Event::LanAddress);
            }
            Err(ProbeFail::Enospc) => {
                self.dispatch(&id, Event::Enospc);
            }
            Err(ProbeFail::Stream(e)) => {
                self.dispatch(&id, Event::StreamRefused(stream_run::stream_dl_error(e)));
            }
            Err(ProbeFail::Net) => {
                if self.is_offline() {
                    // No network: wait for it instead of failing.
                    self.dispatch_tagged(&id, Event::GovBlock(PauseReason::Offline), Some(OFFLINE_TAG));
                } else {
                    self.dispatch(&id, Event::NetErr);
                }
            }
        }
    }

    /// Probes the record's link and fills in name, size, validator and resume support.
    async fn do_probe(&self, id: &str) -> Result<(), ProbeFail> {
        if self.update(id, |r, _| r.stream.is_some()).unwrap_or(false) {
            return self.do_probe_stream(id).await;
        }
        let (url, auth, hdrs) = self
            .update(id, |r, l| (r.url.clone(), l.auth.clone(), LinkHeaders::from_live(l)))
            .ok_or(ProbeFail::Net)?;
        // An allowed host is pinned once, before its first request.
        if self.pin_lan_host(id).await.is_err() {
            return Err(ProbeFail::Net);
        }
        let client = self.client_for_id(id).map_err(|_| ProbeFail::Net)?;
        let reply = probe_request(&client, &url, auth.as_ref(), &hdrs).await?;
        self.finalize_pending_sort(id, &reply.name, reply.content_type.as_deref())?;
        // Pick a free name once, on the first probe. A resumed download keeps the name its part file has. The names
        // of the other downloads are read under the same lock that stores this one, so two downloads of the same
        // name can't both take it.
        let mut guard = self.inner.lock();
        let inner = &mut *guard;
        let taken_by_others: Vec<String> = inner
            .records
            .values()
            .filter(|r| r.id != id && !r.name.is_empty())
            .map(|r| format!("{}\u{0}{}", r.folder, r.name))
            .collect();
        if let Some(rec) = inner.records.get_mut(id) {
            rec.size = reply.info.size;
            rec.validator = reply.info.validator.clone();
            rec.resumable = reply.info.resumable;
            rec.parts_ok = reply.ranges_ok;
            rec.final_url = Some(reply.final_url.clone());
            if rec.name.is_empty() {
                let mut wanted = rec.requested_name.clone().unwrap_or_else(|| reply.name.clone());
                if let Some(c) = rec.audio_convert.as_ref() {
                    wanted = with_extension(&wanted, convert_ext(Some(c.format.as_str())).unwrap_or("mp3"));
                }
                let folder = PathBuf::from(&rec.folder);
                let key = rec.folder.clone();
                rec.name = unique_name(&wanted, |n| {
                    final_path(&folder, n).exists()
                        || part_path(&folder, n).exists()
                        || taken_by_others.contains(&format!("{key}\u{0}{n}"))
                });
            }
        }
        Ok(())
    }

    /// The transfer task of one download: prepare the part file, then request, judge, write, retry.
    async fn transfer(self: Arc<Self>, id: String) {
        if self.update(&id, |r, _| r.stream.is_some()).unwrap_or(false) {
            return self.transfer_stream(id).await;
        }
        // A download restored before its probe ran has no name yet.
        let probed = self.update(&id, |r, _| !r.name.is_empty()).unwrap_or(false);
        if !probed {
            match self.do_probe(&id).await {
                Ok(()) => {}
                Err(ProbeFail::Auth(s)) | Err(ProbeFail::Refused(s)) => {
                    self.update(&id, |r, _| r.status = Some(s));
                    self.dispatch(&id, Event::Auth);
                    return;
                }
                Err(ProbeFail::Status(s, _)) => {
                    self.update(&id, |r, _| r.status = Some(s));
                    self.dispatch(&id, Event::HttpFatal);
                    return;
                }
                Err(ProbeFail::Html) => {
                    self.dispatch(&id, Event::NotAFile);
                    return;
                }
                Err(ProbeFail::LocalRedirect) => {
                    self.dispatch(&id, Event::LocalRedirect);
                    return;
                }
                Err(ProbeFail::LanAddress) => {
                    self.dispatch(&id, Event::LanAddress);
                    return;
                }
                Err(ProbeFail::Enospc) => {
                    self.dispatch(&id, Event::Enospc);
                    return;
                }
                Err(ProbeFail::Stream(_)) => return,
                Err(ProbeFail::Net) => {
                    if !self.transient(&id, None).await {
                        return;
                    }
                }
            }
        }
        // An allowed host is pinned before the first request (a restored download may not be yet).
        if self.pin_lan_host(&id).await.is_err() && !self.transient(&id, None).await {
            return;
        }
        let client = match self.client_for_id(&id) {
            Ok(c) => c,
            Err(_) => {
                self.dispatch(&id, Event::Transient { attempts: MAX_ATTEMPTS });
                return;
            }
        };
        // Several connections when the file allows it (and the download has not fallen back). A fallback comes back
        // here with the sidecar already cut down to the contiguous prefix, so the single connection resumes from it.
        if let Parts::Split { segs, fresh } = tokio::task::block_in_place(|| self.choose_parts(&id)) {
            let host = self.update(&id, |r, _| host_of(&r.url)).unwrap_or_default();
            match self.run_parts(&id, &client, segs, fresh, &host).await {
                PartsEnd::Done | PartsEnd::Stop => return,
                PartsEnd::Fallback => {}
            }
        }
        let (file, mut held) = match tokio::task::block_in_place(|| self.prepare_part(&id)) {
            Ok(x) => x,
            Err(ev) => {
                self.dispatch(&id, ev);
                return;
            }
        };

        let (folder, typed_host) = self
            .update(&id, |r, _| (PathBuf::from(&r.folder), host_of(&r.url)))
            .unwrap_or_default();
        // One stall window for the whole transfer, across reconnects.
        let mut clock = StallClock::new(Instant::now());
        // The next chunk of a chunked transfer follows its own previous one in the same breath: no new look at the file.
        let mut skip_recheck = false;
        loop {
            if self.state_of(&id) != Some(State::Downloading) {
                return;
            }
            // A record with no validator is continued on trust of equal bytes, so every resume asks the link first.
            let bare = self.update(&id, |r, _| r.resumable && r.validator.is_none() && r.size.is_some()).unwrap_or(false);
            if bare && held > 0 && !skip_recheck {
                match self.recheck_bare(&id, &client, &[(0, held)]).await {
                    Recheck::Same => {}
                    Recheck::Differs => {
                        // The part file stays as it is (KeepPart); nothing of this link is written after it.
                        self.dispatch(&id, Event::ValidatorChanged);
                        return;
                    }
                    Recheck::Unreachable => {
                        if !self.transient(&id, None).await {
                            return;
                        }
                        continue;
                    }
                }
            }
            skip_recheck = false;
            let Some((builder, picker, ranged, total, validator, chunked)) = self.build_get(&id, &client, held) else {
                return;
            };
            let resp = match send_following(&client, builder, &picker).await {
                Ok(r) => r,
                Err(e) => {
                    if let Some(r) = refusal(&e, &typed_host) {
                        self.dispatch(&id, refusal_event(r));
                        return;
                    }
                    if !self.transient(&id, None).await {
                        return;
                    }
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let mut headers = read_headers(resp.headers());
            if chunked && status == 206 {
                // `Content-Length` is the length of this range, not of the file the probe measured.
                headers.content_length = None;
            }
            // A server that answers a chunk request with the whole file (200) is read like an unranged request.
            let judged_ranged = ranged && !(chunked && status == 200);
            // Resumed with a plain Range (no validator): the total in the 206 is the only proof of the same file.
            let bare_changed = bare && judged_ranged && held > 0 && status == 206 && !bare_resume_holds(&headers, total);
            let reply = if bare_changed {
                Reply::Event(Event::ValidatorChanged)
            } else {
                judge_get(status, &headers, held, total, validator.as_deref(), judged_ranged)
            };
            match reply {
                Reply::Body { offset, total: learned } => {
                    if offset == 0 {
                        held = 0;
                    }
                    self.update(&id, |rec, _| {
                        if learned.is_some() && rec.size != learned {
                            rec.size = learned;
                        }
                    });
                    let size = learned.or(total);
                    if let Some(sz) = size {
                        // The size is known now: stop before allocating more than the storage can hold.
                        let free = tokio::task::block_in_place(|| free_space(&folder));
                        if !fits(Some(sz), offset, free) {
                            self.dispatch(&id, Event::Enospc);
                            return;
                        }
                        // Pre-allocate once for a fresh file.
                        let alloc = tokio::task::block_in_place(|| {
                            if file.metadata().map(|m| m.len()).unwrap_or(0) != sz && offset == 0 {
                                file.set_len(sz)
                            } else {
                                Ok(())
                            }
                        });
                        if let Err(e) = alloc {
                            let ev = io_event(&e, 0);
                            if !matches!(ev, Event::Transient { .. }) {
                                self.dispatch(&id, ev);
                                return;
                            }
                        }
                    }
                    match self.stream_body(&id, resp, &file, offset, size, &mut clock).await {
                        Streamed::Stopped => return,
                        Streamed::Done(pos) => {
                            let complete = size.map(|s| pos >= s).unwrap_or(true);
                            if complete {
                                self.update(&id, |rec, _| {
                                    rec.size = Some(size.unwrap_or(pos));
                                    rec.held = pos;
                                });
                                self.finish_checked(&id, &client, &file).await;
                                return;
                            }
                            if chunked && pos > offset {
                                // One range arrived whole: ask for the next one on a fresh request.
                                held = pos;
                                self.update(&id, |rec, _| rec.held = pos);
                                skip_recheck = true;
                                continue;
                            }
                            // The server closed early: treat it as a broken connection.
                            held = self.resume_point(&id, pos);
                            if !self.after_break(&id, &mut clock).await {
                                return;
                            }
                        }
                        Streamed::Broken(pos) => {
                            held = self.resume_point(&id, pos);
                            if !self.after_break(&id, &mut clock).await {
                                return;
                            }
                        }
                        Streamed::Stalled(pos) => {
                            held = self.resume_point(&id, pos);
                            if !self.stall_retry(&id, Some(&mut clock)).await {
                                return;
                            }
                        }
                    }
                }
                Reply::Event(ev) => {
                    let (state, effects) = self.dispatch(&id, ev);
                    if ev == Event::NotAFile {
                        // A page is never saved: drop the part file.
                        self.update(&id, |rec, _| delete_partial(rec));
                    }
                    if effects.contains(&Effect::TruncatePart) {
                        // The server sent the whole file again: write it from the start.
                        held = 0;
                        let size = self.update(&id, |rec, _| {
                            rec.held = 0;
                            rec.size
                        });
                        let _ = tokio::task::block_in_place(|| {
                            file.set_len(0)?;
                            if let Some(Some(sz)) = size {
                                file.set_len(sz)?;
                            }
                            Ok::<(), io::Error>(())
                        });
                        continue;
                    }
                    if state == State::Verifying {
                        self.finish(&id, &file);
                    }
                    return;
                }
                Reply::Retry { retry_after } => {
                    if !self.transient(&id, retry_after).await {
                        return;
                    }
                }
                Reply::Denied { status } => {
                    let n = self.update(&id, |r, l| {
                        r.status = Some(status);
                        l.denied += 1;
                        l.denied
                    });
                    if status == 401 || n.unwrap_or(3) >= 3 {
                        self.dispatch(&id, Event::Auth);
                        return;
                    }
                    if !self.transient(&id, None).await {
                        return;
                    }
                }
            }
        }
    }

    /// One failed attempt: ask the machine, wait the backoff, and say whether to go on.
    async fn transient(self: &Arc<Self>, id: &str, retry_after: Option<Duration>) -> bool {
        // Nothing moves until the next request answers: no speed on the card.
        self.update(id, |_, l| l.bps = 0);
        // While the phone is offline a failed request is expected: wait, and do not use up the retries.
        // The governance pass pauses the download with the reason `offline` and stops this task.
        if self.is_offline() {
            tokio::time::sleep(Duration::from_secs(2)).await;
            return self.state_of(id) == Some(State::Downloading);
        }
        let n = self
            .update(id, |_, l| {
                let n = l.attempts;
                l.attempts += 1;
                n
            })
            .unwrap_or(MAX_ATTEMPTS);
        let (state, effects) = self.dispatch(id, Event::Transient { attempts: n });
        if state != State::Downloading {
            return false;
        }
        if effects.contains(&Effect::Backoff) {
            // "Waiting for the server" until the next byte clears it.
            self.update(id, |_, l| l.stalled = true);
            tokio::time::sleep(backoff_delay(n, retry_after, jitter())).await;
        }
        self.state_of(id) == Some(State::Downloading)
    }

    /// Where to ask the server to continue after a broken connection.
    fn resume_point(&self, id: &str, pos: u64) -> u64 {
        self.update(id, |rec, _| {
            let at = if can_resume(rec.resumable, rec.validator.as_deref(), rec.size) { pos } else { 0 };
            rec.held = at;
            at
        })
        .unwrap_or(0)
    }

    /// Creates the folder, decides whether the part file can be continued and opens it.
    /// `Err` carries the event to feed the machine.
    fn prepare_part(self: &Arc<Self>, id: &str) -> Result<(File, u64), Event> {
        let (folder, name, total, validator, resumable, url) = self
            .update(id, |r, _| {
                (PathBuf::from(&r.folder), r.name.clone(), r.size, r.validator.clone(), r.resumable, sidecar_url(r))
            })
            .ok_or(Event::Transient { attempts: MAX_ATTEMPTS })?;
        std::fs::create_dir_all(&folder).map_err(|e| io_event(&e, 0))?;
        let part = part_path(&folder, &name);
        let side_path = sidecar_path(&folder, &name);
        let side = Sidecar::load(&side_path);
        let part_len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let side_held = side.as_ref().map(|s| s.resume_offset()).unwrap_or(0);
        let usable = can_resume(resumable, validator.as_deref(), total)
            && side_held > 0
            && part_len >= side_held
            && side.as_ref().map(|s| s.validator == validator && s.total == total).unwrap_or(false);
        let had_data = part_len > 0 || side_held > 0;
        let held = if usable { side_held } else { 0 };
        if !usable && had_data && !resumable {
            self.update(id, |r, _| r.notice = Some(NO_RESUME_NOTICE.to_string()));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)
            .map_err(|e| io_event(&e, 0))?;
        if held == 0 {
            file.set_len(0).map_err(|e| io_event(&e, 0))?;
            if let Some(t) = total {
                // Never allocate more than the storage can hold, with the reserve left over.
                if !fits(Some(t), 0, free_space(&folder)) {
                    return Err(Event::Enospc);
                }
                file.set_len(t).map_err(|e| io_event(&e, 0))?;
            }
        }
        if can_resume(resumable, validator.as_deref(), total) {
            let mut sc = Sidecar::new(&url, &name, total, validator);
            sc.set_single_pos(held);
            // Skipped when the download was removed meanwhile (see `flush_side`).
            let guard = self.inner.lock();
            if guard.records.contains_key(id) {
                let _ = sc.save(&side_path);
            }
            drop(guard);
        }
        self.update(id, |r, _| r.held = held);
        Ok((file, held))
    }

    /// The GET for the next attempt, with Range and If-Range when bytes are held.
    fn build_get(
        &self,
        id: &str,
        client: &Client,
        held: u64,
    ) -> Option<(reqwest::RequestBuilder, CookiePicker, bool, Option<u64>, Option<String>, bool)> {
        self.update(id, |rec, live| {
            let hdrs = LinkHeaders::from_live(live);
            let mut b = hdrs.apply(client.get(rec.url.as_str()).header(ACCEPT_ENCODING, "identity"), rec.url.as_str());
            if let Some((u, p)) = &live.auth {
                b = b.basic_auth(u, Some(p));
            }
            let mut ranged = false;
            let mut chunked = false;
            let validator = rec.validator.as_deref().and_then(|v| HeaderValue::from_str(v).ok());
            match (chunk_span(rec.url.as_str()), rec.size) {
                // Always a bounded range, even from byte 0, so the server never sees one long request.
                (Some(span), Some(total)) if held < total => {
                    let end = held.saturating_add(span).min(total) - 1;
                    b = b.header(RANGE, format!("bytes={held}-{end}"));
                    if let (true, Some(v)) = (held > 0, validator) {
                        b = b.header(IF_RANGE, v);
                    }
                    ranged = true;
                    chunked = true;
                }
                _ if held > 0 => {
                    if let Some(v) = validator {
                        b = b.header(RANGE, format!("bytes={held}-")).header(IF_RANGE, v);
                        ranged = true;
                    } else if can_resume(rec.resumable, None, rec.size) {
                        // No validator to put in If-Range: a plain Range, whose 206 `bare_resume_holds` then checks.
                        b = b.header(RANGE, format!("bytes={held}-"));
                        ranged = true;
                    }
                }
                _ => {}
            }
            (b, hdrs.picker(rec.url.as_str()), ranged, rec.size, rec.validator.clone(), chunked)
        })
    }

    /// Writes the body at `offset`. Reports progress every 250 ms, flushes the sidecar every 2 s, honours the
    /// global and per-download limits. Errors are fed to the machine here.
    async fn stream_body(
        self: &Arc<Self>,
        id: &str,
        resp: reqwest::Response,
        file: &File,
        offset: u64,
        total: Option<u64>,
        clock: &mut StallClock,
    ) -> Streamed {
        self.stream_body_with_base(id, resp, file, offset, total, clock, 0).await
    }

    async fn stream_body_with_base(
        self: &Arc<Self>,
        id: &str,
        mut resp: reqwest::Response,
        file: &File,
        offset: u64,
        total: Option<u64>,
        clock: &mut StallClock,
        base_held: u64,
    ) -> Streamed {
        // `wb.received()` is what came off the wire (speed, limits, overrun). `wb.written()` is what is on disk, and
        // it is the only position that is ever persisted or returned: the sidecar, `rec.held` and every `Streamed`
        // value use it, so a resume point can never be ahead of the part file.
        let mut wb = WriteBuf::new(offset);
        let mut write = |b: &[u8], off: u64| tokio::task::block_in_place(|| write_all_at(file, b, off));
        let started = Instant::now();
        let mut last_report = Instant::now();
        let mut last_flush = Instant::now();
        let mut report_pos = wb.received();
        let mut bps_smooth: f64 = 0.0;
        let mut limit = self.update(id, |r, _| r.down_limit_bps).unwrap_or(0);
        let (name, folder, url, validator, resumable) = match self.update(id, |r, _| {
            (r.name.clone(), PathBuf::from(&r.folder), sidecar_url(r), r.validator.clone(), r.resumable)
        }) {
            Some(x) => x,
            None => return Streamed::Stopped,
        };
        let mut side = Sidecar::new(&url, &name, total, validator);
        let side_path = sidecar_path(&folder, &name);
        let mut last_space = Instant::now();
        // The stall rule: the client's read timeout alone lets a server that sends one byte
        // every 40 s hold a slot forever, so the clock is read here too. `clock` lives across reconnects.
        loop {
            // SPEED_QUIET, not STALL_TICK: a body that goes quiet must stop showing its last speed.
            let chunk = match tokio::time::timeout(SPEED_QUIET, resp.chunk()).await {
                Ok(Ok(Some(c))) => {
                    clock.on_bytes(Instant::now(), c.len() as u64);
                    c
                }
                Ok(Ok(None)) => {
                    // The end of the body: everything held is written before the caller verifies or renames.
                    return match wb.flush(&mut write) {
                        Ok(()) => Streamed::Done(wb.written()),
                        Err(e) => self.write_failed(id, &e, &mut side, &side_path, file, wb.written(), resumable),
                    };
                }
                Ok(Err(_)) => {
                    // Broken: keep what already arrived if the disk takes it; a failure here only costs a re-download.
                    let _ = wb.flush(&mut write);
                    let pos = wb.written();
                    self.flush_side(id, &mut side, &side_path, file, pos, resumable);
                    return Streamed::Broken(pos);
                }
                Err(_) => {
                    // Nothing arrived for a few seconds: no speed to show, and the average starts over. Held bytes
                    // are written now so a quiet link does not sit on them (and pause/cancel see them on disk).
                    if let Err(e) = wb.flush(&mut write) {
                        return self.write_failed(id, &e, &mut side, &side_path, file, wb.written(), resumable);
                    }
                    let pos = wb.written();
                    bps_smooth = 0.0;
                    self.update(id, |_, l| l.bps = 0);
                    if self.stall_step(id, limit, clock) {
                        self.flush_side(id, &mut side, &side_path, file, pos, resumable);
                        self.update(id, |rec, _| rec.held = base_held.saturating_add(pos));
                        return Streamed::Stalled(pos);
                    }
                    if self.state_of(id) != Some(State::Downloading) {
                        return Streamed::Stopped;
                    }
                    continue;
                }
            };
            // The global limit is the session's limiter, shared with torrents. A limit below one chunk
            // is served in pieces no larger than the limit itself (the burst can't be below the request).
            if let (Some(session), Some(bps)) = (self.session.as_ref(), self.global_down_bps()) {
                let step_max = bps.get().min(16 * 1024) as usize;
                let waiting_since = Instant::now();
                let mut left = chunk.len();
                while left > 0 {
                    let n = left.min(step_max.max(1));
                    if let Some(nz) = NonZeroU32::new(n as u32) {
                        let _ = session.ratelimits.prepare_for_download(nz).await;
                    }
                    left -= n;
                }
                // Our own limiter's queue is not the server's stall.
                clock.excuse(waiting_since.elapsed(), Instant::now());
            }
            // More bytes than the probe promised: the file changed. Nothing is finished from this.
            if overruns(wb.received(), chunk.len() as u64, total) {
                // The held bytes are from the file that changed: they are dropped, not written.
                self.flush_side(id, &mut side, &side_path, file, wb.written(), resumable);
                self.dispatch(id, Event::ValidatorChanged);
                return Streamed::Stopped;
            }
            if let Err(e) = wb.push(&chunk, Instant::now(), &mut write) {
                return self.write_failed(id, &e, &mut side, &side_path, file, wb.written(), resumable);
            }
            if self.stall_step(id, limit, clock) {
                if let Err(e) = wb.flush(&mut write) {
                    return self.write_failed(id, &e, &mut side, &side_path, file, wb.written(), resumable);
                }
                let pos = wb.written();
                self.flush_side(id, &mut side, &side_path, file, pos, resumable);
                self.update(id, |rec, _| rec.held = base_held.saturating_add(pos));
                return Streamed::Stalled(pos);
            }

            // Unknown size: stop with Storage full when the free space drops below the reserve.
            if total.is_none() && last_space.elapsed() >= SIDECAR_FLUSH {
                last_space = Instant::now();
                let free = tokio::task::block_in_place(|| free_space(&folder));
                if !fits(None, 0, free) {
                    // Storage is full: try to keep the held bytes, but a failed write only loses them.
                    let _ = wb.flush(&mut write);
                    let pos = wb.written();
                    self.flush_side(id, &mut side, &side_path, file, pos, resumable);
                    self.update(id, |rec, _| rec.held = base_held.saturating_add(pos));
                    self.dispatch(id, Event::Enospc);
                    return Streamed::Stopped;
                }
            }

            if last_report.elapsed() >= REPORT_EVERY {
                // Written before the count is published, so `rec.held` (which the store may save) is never ahead
                // of the file. A report tick is 250 ms, so this is also the age bound for a slow link's buffer.
                if let Err(e) = wb.flush(&mut write) {
                    return self.write_failed(id, &e, &mut side, &side_path, file, wb.written(), resumable);
                }
                let pos = wb.written();
                let dt = last_report.elapsed().as_secs_f64().max(0.001);
                let inst = (pos - report_pos) as f64 / dt;
                bps_smooth = if bps_smooth == 0.0 { inst } else { bps_smooth * 0.6 + inst * 0.4 };
                report_pos = pos;
                last_report = Instant::now();
                let alive = self.update(id, |rec, live| {
                    rec.held = base_held.saturating_add(pos);
                    live.bps = bps_smooth as u64;
                    live.stalled = false;
                    live.attempts = 0;
                    live.denied = 0;
                    limit = rec.down_limit_bps;
                    rec.state == State::Downloading
                });
                if alive != Some(true) {
                    return Streamed::Stopped;
                }
            }
            if last_flush.elapsed() >= SIDECAR_FLUSH {
                last_flush = Instant::now();
                if let Err(e) = wb.flush(&mut write) {
                    return self.write_failed(id, &e, &mut side, &side_path, file, wb.written(), resumable);
                }
                self.flush_side(id, &mut side, &side_path, file, wb.written(), resumable);
            }
            if limit > 0 {
                let wait = pace_delay(wb.received() - offset, started.elapsed(), limit);
                if !wait.is_zero() {
                    let slept = wait.min(Duration::from_secs(2));
                    tokio::time::sleep(slept).await;
                    clock.excuse(slept, Instant::now());
                }
            }
        }
    }

    /// A write to the part file failed. The sidecar is saved at `written` (never past what is on disk), then the
    /// error goes to the machine: a transient one retries from there, anything else stops the download.
    #[allow(clippy::too_many_arguments)]
    fn write_failed(
        self: &Arc<Self>,
        id: &str,
        e: &io::Error,
        side: &mut Sidecar,
        side_path: &Path,
        file: &File,
        written: u64,
        resumable: bool,
    ) -> Streamed {
        let n = self.update(id, |_, l| l.attempts).unwrap_or(0);
        self.flush_side(id, side, side_path, file, written, resumable);
        let ev = io_event(e, n);
        let (state, _) = self.dispatch(id, ev);
        if matches!(ev, Event::Transient { .. }) && state == State::Downloading {
            Streamed::Broken(written)
        } else {
            Streamed::Stopped
        }
    }

    /// The slowest speed that still counts as moving for this download (a tiny speed limit lowers it).
    fn stall_floor_for(&self, id: &str) -> u64 {
        let per = self.update(id, |r, _| r.down_limit_bps).unwrap_or(0);
        self.floor_for_limit(per)
    }

    fn floor_for_limit(&self, per_download_limit: u64) -> u64 {
        let global = self.global_down_bps().map(|n| n.get() as u64).unwrap_or(0);
        let limit = match (per_download_limit, global) {
            (0, g) => g,
            (l, 0) => l,
            (l, g) => l.min(g),
        };
        stall_floor(limit)
    }

    /// Applies the stall rule once. Keeps the "waiting for the server" flag up to date, starts a new window after a
    /// healthy one (and forgives earlier stalls), and says whether the transfer must be cut.
    fn stall_step(&self, id: &str, per_download_limit: u64, clock: &mut StallClock) -> bool {
        let now = Instant::now();
        match clock.check(now, self.floor_for_limit(per_download_limit)) {
            StallCheck::Stalled => true,
            StallCheck::Healthy => {
                self.update(id, |_, l| l.stalls = 0);
                false
            }
            StallCheck::Fine => {
                if waiting_for_server(clock.quiet(now)) {
                    self.update(id, |_, l| l.stalled = true);
                }
                false
            }
        }
    }

    /// A connection broke or ended early. When the window average is still poor it counts as a stall (budget 5);
    /// otherwise it is an ordinary retry.
    async fn after_break(self: &Arc<Self>, id: &str, clock: &mut StallClock) -> bool {
        if clock.broken_is_stall(Instant::now(), self.stall_floor_for(id)) {
            self.stall_retry(id, None).await
        } else {
            self.transient(id, None).await
        }
    }

    /// One stall: wait the backoff and say whether to go on. Has its own, smaller budget than `transient`.
    /// `restart` is the clock to start afresh after a real stall verdict (a break keeps the window going).
    async fn stall_retry(self: &Arc<Self>, id: &str, restart: Option<&mut StallClock>) -> bool {
        if let Some(c) = restart {
            c.restart(Instant::now());
        }
        self.update(id, |_, l| l.bps = 0);
        // Offline is not the server's fault: wait without using the budget.
        if self.is_offline() {
            return self.transient(id, None).await;
        }
        let n = self
            .update(id, |_, l| {
                let n = l.stalls;
                l.stalls += 1;
                n
            })
            .unwrap_or(MAX_STALL_ATTEMPTS);
        let (state, effects) = self.dispatch(id, Event::Stalled { attempts: n });
        if state != State::Downloading {
            return false;
        }
        if effects.contains(&Effect::Backoff) {
            self.update(id, |_, l| l.stalled = true);
            tokio::time::sleep(backoff_delay(n, None, jitter())).await;
        }
        self.state_of(id) == Some(State::Downloading)
    }

    fn flush_side(&self, id: &str, side: &mut Sidecar, path: &Path, file: &File, pos: u64, resumable: bool) {
        if !resumable {
            return;
        }
        tokio::task::block_in_place(|| {
            let _ = file.sync_data();
            side.set_single_pos(pos);
            let guard = self.inner.lock();
            if guard.records.contains_key(id) {
                let _ = side.save(path);
            }
        });
    }

    /// `finish` after the last look at a link with no ETag or date. Resuming such a link was only ever vouched for by
    /// slices of it, so once every byte is in the same spread of slices is read again and compared with the whole
    /// file: a difference means the server's file changed while it downloaded, and the part is kept and reported as
    /// such instead of being renamed to a finished file. A link that is unreachable is retried like any other request.
    async fn finish_checked(self: &Arc<Self>, id: &str, client: &Client, file: &File) {
        loop {
            if self.state_of(id) != Some(State::Downloading) {
                return;
            }
            let bare = self
                .update(id, |r, _| (r.resumable && r.validator.is_none() && r.stream.is_none()).then_some(r.size).flatten())
                .flatten();
            let Some(total) = bare else { break };
            let _ = tokio::task::block_in_place(|| file.sync_all());
            match self.check_finished_bare(id, client, total).await {
                Recheck::Same => break,
                Recheck::Differs => {
                    self.dispatch(id, Event::ChangedAtEnd);
                    return;
                }
                Recheck::Unreachable => {
                    if !self.transient(id, None).await {
                        return;
                    }
                }
            }
        }
        self.finish(id, file);
    }

    /// All bytes are in the part file. There is no checksum to compare (`expected_hash` is refused at add), so
    /// the machine goes `Verifying` to `Finished`, which renames the part file. When `extract_audio` is set, it
    /// waits in `Verifying` with `mux_needed = true` for Kotlin to copy out the audio track.
    fn finish(self: &Arc<Self>, id: &str, file: &File) {
        let _ = tokio::task::block_in_place(|| file.sync_all());
        if self.state_of(id) == Some(State::Downloading) {
            self.dispatch(id, Event::AllBytes);
        }
        let extract = self.update(id, |r, _| r.extract_audio).unwrap_or(false);
        if !extract && self.state_of(id) == Some(State::Verifying) {
            self.dispatch(id, Event::HashOk);
        }
    }
}

// ---- probe request ------------------------------------------------------------------------------------------------

/// `GET` with `Range: bytes=0-0`. The body is never read: dropping the response closes the connection.
async fn probe_request(
    client: &Client,
    url: &str,
    auth: Option<&(String, String)>,
    hdrs: &LinkHeaders,
) -> Result<ProbeReply, ProbeFail> {
    let mut b = hdrs.apply(client.get(url).header(ACCEPT_ENCODING, "identity").header(RANGE, "bytes=0-0"), url);
    if let Some((u, p)) = auth {
        b = b.basic_auth(u, Some(p));
    }
    let resp = send_following(client, b, &hdrs.picker(url)).await.map_err(|e| match refusal(&e, &host_of(url)) {
        Some(Refusal::LanAddress) => ProbeFail::LanAddress,
        Some(Refusal::Redirect) => ProbeFail::LocalRedirect,
        None => ProbeFail::Net,
    })?;
    let status = resp.status().as_u16();
    let headers = read_headers(resp.headers());
    let final_url = resp.url().to_string();
    drop(resp);
    match classify_probe(status, &headers, &final_url) {
        ProbeVerdict::Ok(info) => {
            let name = choose_name(headers.content_disposition.as_deref(), &final_url);
            let ranges_ok = segments::parts_probe_ok(&info, &headers);
            Ok(ProbeReply { info, ranges_ok, name, final_url: display_url(&final_url), content_type: headers.content_type })
        }
        ProbeVerdict::Auth => Err(ProbeFail::Auth(status)),
        ProbeVerdict::Refused => Err(with_link_login(ProbeFail::Refused(status), auth.is_some())),
        ProbeVerdict::Status(s) => Err(ProbeFail::Status(s, None)),
        ProbeVerdict::Html => Err(ProbeFail::Html),
    }
}

/// A refused link (403) is a sign-in problem only when the link itself carried a user name and password.
fn with_link_login(f: ProbeFail, link_login: bool) -> ProbeFail {
    match f {
        ProbeFail::Refused(s) if link_login => ProbeFail::Auth(s),
        other => other,
    }
}

/// The headers every request for a direct file carries (the probe and every GET, resumes included), like streams:
/// user agent and referer when given, and the cookie chosen by the request's own host. `Origin` is not among them: a
/// browser's own file or media request carries none, and a CDN behind a redirect may refuse a request that has one.
/// It is kept only as `retry_origin`, for the one retry a refusal gets. (Streams send it on every request: they are
/// the player's script fetches, see `stream::fetch`.)
#[derive(Debug, Clone, Default)]
struct LinkHeaders {
    user_agent: Option<String>,
    referer: Option<String>,
    /// Not sent on the first try; `redirect::send_following` adds it once when the server answers 400, 401 or 403.
    retry_origin: Option<String>,
    /// The `Cookie` option: goes to the link's host only.
    cookie: Option<String>,
    /// The in-app browser jar: one cookie per host, the longest domain match wins.
    host_cookies: Vec<(String, String)>,
}

impl LinkHeaders {
    fn from_options(h: &HeaderOptions) -> Self {
        Self {
            user_agent: h.user_agent.clone(),
            referer: h.referer.clone(),
            retry_origin: h.retry_origin.clone().or_else(|| h.origin.clone()),
            cookie: h.cookie.clone(),
            host_cookies: h.host_cookies(),
        }
    }

    fn from_live(l: &Live) -> Self {
        Self {
            user_agent: l.user_agent.clone(),
            referer: l.referer.clone(),
            retry_origin: l.retry_origin.clone().or_else(|| l.origin.clone()),
            cookie: l.cookie.clone(),
            host_cookies: l.host_cookies.clone(),
        }
    }

    /// The cookie for each host a request for `link_url` may be redirected to: the old host's cookie never goes
    /// along, each hop gets the one picked for its own host (`redirect::send_following`).
    fn picker(&self, link_url: &str) -> CookiePicker {
        CookiePicker::for_link(link_url, self.cookie.as_deref(), &self.host_cookies).with_origin(self.retry_origin.as_deref())
    }

    /// The cookie for a request to `url` (the link itself).
    fn cookie_for_url(&self, url: &str) -> Option<&str> {
        let host = host_lower(url);
        pick_cookie(&self.host_cookies, self.cookie.as_deref(), &host, &host)
    }

    fn apply(&self, mut b: reqwest::RequestBuilder, url: &str) -> reqwest::RequestBuilder {
        if let Some(ua) = self.user_agent.as_deref().and_then(|v| HeaderValue::from_str(v).ok()) {
            b = b.header(USER_AGENT, ua);
        }
        if let Some(r) = self.referer.as_deref().and_then(|v| HeaderValue::from_str(v).ok()) {
            b = b.header(REFERER, r);
        }
        if let Some(c) = self.cookie_for_url(url).and_then(|v| HeaderValue::from_str(v).ok()) {
            b = b.header(COOKIE, c);
        }
        b
    }
}

/// What Add a link says when the server answers 429 or 503: it is busy, and a second try may work.
const BUSY_PROBE_COPY: &str = "The server is busy right now. Try again in a moment.";

fn probe_error(f: ProbeFail) -> EngineError {
    match f {
        ProbeFail::Net => EngineError::new(
            ErrorCode::Network,
            "Couldn't reach that link. Check your connection and the address.",
        ),
        ProbeFail::Auth(s) => {
            let mut e = EngineError::new(ErrorCode::AuthRequired, "This link needs a sign in, or it has expired.");
            e.http_status = Some(s);
            e
        }
        ProbeFail::Refused(s) => {
            let mut e = EngineError::new(ErrorCode::LinkRefused, REFUSED_PROBE_COPY);
            e.http_status = Some(s);
            e
        }
        ProbeFail::Status(s, _) => EngineError::http_status(
            s,
            if s == 404 || s == 410 {
                "The file isn't there (404).".to_string()
            } else if s == 429 || s == 503 {
                BUSY_PROBE_COPY.to_string()
            } else {
                format!("The server returned an error ({s}).")
            },
        ),
        ProbeFail::Html => EngineError::new(ErrorCode::NotAFile, "This link opens a web page, not a file."),
        ProbeFail::LocalRedirect => EngineError::new(ErrorCode::LocalRedirect, LOCAL_REDIRECT_COPY),
        ProbeFail::LanAddress => EngineError::new(ErrorCode::LanAddress, LAN_ADDRESS_COPY),
        ProbeFail::Enospc => EngineError::new(ErrorCode::DiskFull, "Not enough free storage space"),
        ProbeFail::Stream(e) => EngineError::new(e.code(), e.message()),
    }
}

// ---- files --------------------------------------------------------------------------------------------------------

/// Renames the part file to its final name (a free one if that is taken) and removes the sidecar.
fn finish_files(rec: &mut DlRecord) -> Result<(), String> {
    let folder = PathBuf::from(&rec.folder);
    if rec.mux_needed {
        // Kotlin wrote `<name>` (joined stream parts or extracted audio track). Remove any staging parts and sidecar.
        let len = std::fs::metadata(final_path(&folder, &rec.name)).map_err(|e| e.to_string())?.len();
        remove_stream_parts(&folder, &rec.name);
        let _ = std::fs::remove_file(part_path(&folder, &rec.name));
        let _ = std::fs::remove_file(sidecar_path(&folder, &rec.name));
        rec.mux_needed = false;
        rec.mux_progress = None;
        rec.size = Some(len);
        rec.held = len;
        return Ok(());
    }
    let part = part_path(&folder, &rec.name);
    let wanted = rec.name.clone();
    let name = unique_name(&wanted, |n| final_path(&folder, n).exists());
    std::fs::rename(&part, final_path(&folder, &name)).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(sidecar_path(&folder, &wanted));
    // A stream's size was an estimate until now.
    if rec.stream.is_some() {
        if let Ok(m) = std::fs::metadata(final_path(&folder, &name)) {
            rec.size = Some(m.len());
        }
    }
    rec.name = name;
    rec.held = rec.size.unwrap_or(rec.held);
    Ok(())
}

/// The video and audio parts and the temporary join output of a stream download.
fn remove_stream_parts(folder: &Path, name: &str) {
    for suffix in [".video.part", ".audio.part", ".mux.tmp"] {
        let _ = std::fs::remove_file(folder.join(format!("{name}{suffix}")));
    }
}

/// Removes the part file and the sidecar (a restart after `FILE_CHANGED`).
fn delete_partial(rec: &DlRecord) {
    if rec.name.is_empty() {
        return;
    }
    let folder = PathBuf::from(&rec.folder);
    let _ = std::fs::remove_file(part_path(&folder, &rec.name));
    let _ = std::fs::remove_file(sidecar_path(&folder, &rec.name));
    remove_stream_parts(&folder, &rec.name);
}

/// `Remove`: the sidecar always goes. The part file (or, for a finished download, the file) goes when asked.
fn delete_files(rec: &DlRecord, delete: bool, was_finished: bool) {
    if rec.name.is_empty() {
        return;
    }
    let folder = PathBuf::from(&rec.folder);
    let _ = std::fs::remove_file(sidecar_path(&folder, &rec.name));
    if delete && !was_finished {
        remove_stream_parts(&folder, &rec.name);
    }
    if delete {
        if was_finished {
            let _ = std::fs::remove_file(final_path(&folder, &rec.name));
        } else {
            let _ = std::fs::remove_file(part_path(&folder, &rec.name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(size: Option<u64>, validator: Option<&str>) -> ProbeInfo {
        ProbeInfo { size, validator: validator.map(str::to_string), resumable: true, probe_was_206: true }
    }

    #[test]
    fn display_url_drops_credentials_query_and_fragment() {
        assert_eq!(
            display_url("https://user:secret@files.example.com:8443/a/b%20c.zip?token=abc#frag"),
            "https://files.example.com:8443/a/b%20c.zip"
        );
        assert_eq!(display_url("not a url"), "");
    }

    #[test]
    fn credentials_are_split_from_the_stored_link() {
        let (u, auth) = parse_http_url("https://me:p%40ss@x.test/f.bin#top").unwrap();
        assert_eq!(u.as_str(), "https://x.test/f.bin");
        assert_eq!(auth, Some(("me".to_string(), "p@ss".to_string())));
        let (u, auth) = parse_http_url("http://x.test/f.bin?a=1").unwrap();
        assert_eq!(u.as_str(), "http://x.test/f.bin?a=1");
        assert_eq!(auth, None);
    }

    #[test]
    fn other_schemes_are_rejected_as_invalid_source() {
        for bad in ["ftp://x.test/a", "magnet:?xt=urn:btih:abc", "file:///etc/passwd", "javascript:alert(1)", "nope", ""] {
            let e = parse_http_url(bad).unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidSource, "{bad}");
        }
    }

    #[test]
    fn governance_tags_map_to_pause_reasons() {
        assert_eq!(reason_for_tag("wifi_only"), PauseReason::Network);
        assert_eq!(reason_for_tag("vpn_required"), PauseReason::Network);
        assert_eq!(reason_for_tag("battery"), PauseReason::Battery);
        assert_eq!(reason_for_tag("charging_only"), PauseReason::Battery);
        assert_eq!(reason_for_tag("schedule"), PauseReason::Schedule);
        assert_eq!(reason_for_tag("storage_full"), PauseReason::Storage);
        assert_eq!(reason_for_tag("offline"), PauseReason::Offline);
    }

    fn tags(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn offline_pauses_working_and_waiting_downloads_with_its_own_reason() {
        let b = tags(&["offline"]);
        for st in [State::Downloading, State::Queued, State::Resolving] {
            assert_eq!(
                gov_event(st, &b),
                Some((Event::GovBlock(PauseReason::Offline), "offline".to_string())),
                "{st:?}"
            );
        }
        assert_eq!(gov_event(State::Finished, &b), None);
        assert_eq!(gov_event(State::Paused(PauseReason::User), &b), None);
        assert_eq!(gov_event(State::Downloading, &tags(&[])), None);
    }

    #[test]
    fn every_tag_now_pauses_a_queued_or_probing_download() {
        let b = tags(&["wifi_only"]);
        for st in [State::Downloading, State::Queued, State::Resolving] {
            assert_eq!(
                gov_event(st, &b),
                Some((Event::GovBlock(PauseReason::Network), "wifi_only".to_string())),
                "{st:?}"
            );
        }
    }

    #[test]
    fn the_most_actionable_tag_wins() {
        let top = |t: &[&str]| gov_event(State::Queued, &tags(t)).map(|(_, tag)| tag);
        assert_eq!(top(&["offline", "wifi_only"]).as_deref(), Some("wifi_only"));
        assert_eq!(top(&["wifi_only", "offline"]).as_deref(), Some("wifi_only"));
        assert_eq!(top(&["schedule", "battery"]).as_deref(), Some("battery"));
        assert_eq!(top(&["offline", "schedule"]).as_deref(), Some("schedule"));
        assert_eq!(top(&["battery", "wifi_only"]).as_deref(), Some("wifi_only"));
        assert_eq!(top(&["wifi_only", "storage_full"]).as_deref(), Some("storage_full"));
        assert_eq!(top(&["storage_full", "storage_unavailable", "offline"]).as_deref(), Some("storage_unavailable"));
        assert_eq!(top(&[]), None);
    }

    #[test]
    fn a_storage_pause_keeps_its_real_tag() {
        assert_eq!(storage_pause_tag(Some("storage_unavailable"), None), "storage_unavailable");
        assert_eq!(storage_pause_tag(Some("storage_full"), Some("storage_unavailable")), "storage_full");
        assert_eq!(storage_pause_tag(None, Some("storage_unavailable")), "storage_unavailable");
        assert_eq!(storage_pause_tag(None, None), "storage_full");
        assert_eq!(storage_pause_tag(Some("wifi_only"), Some("offline")), "storage_full");
    }

    #[test]
    fn wifi_and_vpn_tags_block_the_network_but_offline_does_not() {
        assert!(blocks_network(&tags(&["wifi_only"])));
        assert!(blocks_network(&tags(&["offline", "vpn_required"])));
        assert!(!blocks_network(&tags(&["offline"])));
        assert!(!blocks_network(&tags(&["battery", "schedule", "storage_full"])));
        assert!(!blocks_network(&tags(&[])));
    }

    #[test]
    fn the_redirect_refusal_is_found_in_an_error_chain() {
        let inner = io::Error::new(io::ErrorKind::Other, LOCAL_REDIRECT_MSG);
        assert!(chain_contains(&inner, LOCAL_REDIRECT_MSG));
        let other = io::Error::new(io::ErrorKind::Other, "timed out");
        assert!(!chain_contains(&other, LOCAL_REDIRECT_MSG));
    }

    #[cfg(unix)]
    #[test]
    fn free_space_reads_the_nearest_existing_folder() {
        let d = std::env::temp_dir();
        assert!(free_space(&d).is_some());
        assert!(free_space(&d.join("maglev-not-created-yet").join("sub")).is_some());
    }

    #[test]
    fn state_names_match_the_snapshot_contract() {
        assert_eq!(state_name(State::Resolving), "resolving");
        assert_eq!(state_name(State::Paused(PauseReason::User)), "paused");
        assert_eq!(state_name(State::NeedsLink), "needs_link");
        assert_eq!(state_name(State::Error(DlError::Network)), "error");
        assert_eq!(state_name(State::Finished), "finished");
    }

    #[test]
    fn a_new_link_must_match_size_and_validator() {
        assert!(link_matches(Some(100), Some("\"a\""), &info(Some(100), Some("\"a\""))));
        assert!(!link_matches(Some(100), Some("\"a\""), &info(Some(101), Some("\"a\""))));
        assert!(!link_matches(Some(100), Some("\"a\""), &info(Some(100), Some("\"b\""))));
        // The stored validator cannot be proven by the new link.
        assert!(!link_matches(Some(100), Some("\"a\""), &info(Some(100), None)));
        // Nothing stored to compare.
        assert!(link_matches(None, None, &info(Some(100), Some("\"a\""))));
        assert!(!link_matches(Some(100), None, &info(None, None)));
    }

    #[test]
    fn options_accept_the_contract_shape() {
        let o = parse_options(
            r#"{"name":"a.zip","folder":"/x","paused":true,"segments":4,
                "headers":{"Cookie":"a=b","Referer":"https://r.test","User-Agent":"UA"},"down_limit_bps":1000}"#,
        )
        .unwrap();
        assert_eq!(o.name.as_deref(), Some("a.zip"));
        assert!(o.paused);
        assert_eq!(o.segments, Some(4));
        let h = o.headers.unwrap();
        assert_eq!(h.cookie.as_deref(), Some("a=b"));
        assert_eq!(h.user_agent.as_deref(), Some("UA"));
        assert_eq!(o.down_limit_bps, Some(1000));
        assert!(parse_options("").unwrap().name.is_none());
        assert!(parse_options("null").is_ok());
    }

    #[test]
    fn options_accept_video_site_parts() {
        let o = parse_options(
            r#"{"parts":{"video":{"url":"https://v.test/v","size":1000,"headers":{"User-Agent":"UA"}},"audio":{"url":"https://a.test/a"}},
                "headers":{"User-Agent":"UA"}}"#,
        )
        .unwrap();
        let p = o.parts.unwrap();
        assert_eq!(p.video.size, Some(1000));
        assert_eq!(p.audio.url, "https://a.test/a");
        assert!(parse_options("{}").unwrap().parts.is_none());
        assert_eq!(parse_options(r#"{"parts":{"video":{"url":"https://v.test/v"}}}"#).unwrap_err().code, ErrorCode::InvalidArgument);
    }

    #[test]
    fn options_reject_bad_segments_and_unsupported_hash() {
        assert_eq!(parse_options(r#"{"segments":0}"#).unwrap_err().code, ErrorCode::InvalidArgument);
        assert_eq!(parse_options(r#"{"segments":33}"#).unwrap_err().code, ErrorCode::InvalidArgument);
        assert_eq!(parse_options(r#"{"segments":32}"#).unwrap().segments, Some(32));
        assert_eq!(parse_options(r#"{"segments":17}"#).unwrap().segments, Some(17));
        // The stream chunk count is pulled into 1 to 12, never refused.
        assert_eq!(parse_options("{}").unwrap().stream_chunks, None);
        assert_eq!(parse_options(r#"{"stream_chunks":9}"#).unwrap().stream_chunks, Some(9));
        assert_eq!(parse_options(r#"{"stream_chunks":0}"#).unwrap().stream_chunks, Some(1));
        assert_eq!(parse_options(r#"{"stream_chunks":40}"#).unwrap().stream_chunks, Some(12));
        assert_eq!(
            parse_options(r#"{"expected_hash":{"alg":"sha256","hex":"ab"}}"#).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(parse_options("{bad").unwrap_err().code, ErrorCode::InvalidArgument);
    }

    #[test]
    fn io_errors_map_to_events() {
        assert_eq!(io_event(&io::Error::from_raw_os_error(28), 3), Event::Enospc);
        assert_eq!(io_event(&io::Error::from_raw_os_error(13), 3), Event::Eacces);
        assert_eq!(io_event(&io::Error::new(io::ErrorKind::PermissionDenied, "x"), 3), Event::Eacces);
        assert_eq!(io_event(&io::Error::new(io::ErrorKind::Other, "x"), 3), Event::Transient { attempts: 3 });
        // Read-only storage and a full quota.
        assert_eq!(io_event(&io::Error::from_raw_os_error(30), 0), Event::Eacces);
        assert_eq!(io_event(&io::Error::from_raw_os_error(122), 0), Event::Enospc);
    }

    #[test]
    fn storage_faults_do_not_become_network_errors() {
        // ENOENT, EIO, ENXIO, ENODEV, ENOTDIR, ESTALE: the folder or the card is gone.
        for code in [2, 5, 6, 19, 20, 116] {
            assert_eq!(io_event(&io::Error::from_raw_os_error(code), 4), Event::StorageGone, "{code}");
        }
        assert_eq!(io_event(&io::Error::new(io::ErrorKind::NotFound, "x"), 4), Event::StorageGone);
        // EFBIG: FAT32 4 GB limit.
        assert_eq!(io_event(&io::Error::from_raw_os_error(27), 4), Event::FileTooLarge);
    }

    #[test]
    fn new_error_copy_is_plain_english() {
        assert_eq!(
            error_message(DlError::StorageUnavailable, None),
            "The folder isn't available. Is the SD card in?"
        );
        assert_eq!(
            error_message(DlError::FileTooLarge, None),
            "This file is bigger than the card's format allows (4 GB). Use phone storage."
        );
        assert_eq!(
            error_message(DlError::LocalRedirect, None),
            "A redirect tried to send Maglev to a device on your network, so it stopped."
        );
        assert_eq!(error_message(DlError::LanAddress, None), "This address points to a device on your network.");
    }

    #[test]
    fn finishing_renames_to_a_free_name_and_drops_the_sidecar() {
        let d = std::env::temp_dir().join(format!("maglev-dl-finish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.bin.part"), b"12345").unwrap();
        std::fs::write(d.join("a.bin.maglev-dl.json"), b"{}").unwrap();
        std::fs::write(d.join("a.bin"), b"other").unwrap();
        let mut rec = DlRecord {
            name: "a.bin".into(),
            folder: d.to_string_lossy().into_owned(),
            size: Some(5),
            ..DlRecord::default()
        };
        finish_files(&mut rec).unwrap();
        assert_eq!(rec.name, "a (1).bin");
        assert_eq!(std::fs::read(d.join("a (1).bin")).unwrap(), b"12345");
        assert_eq!(std::fs::read(d.join("a.bin")).unwrap(), b"other");
        assert!(!d.join("a.bin.part").exists());
        assert!(!d.join("a.bin.maglev-dl.json").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn remove_keeps_or_deletes_the_files() {
        let d = std::env::temp_dir().join(format!("maglev-dl-remove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let rec = DlRecord { name: "a.bin".into(), folder: d.to_string_lossy().into_owned(), ..DlRecord::default() };
        std::fs::write(d.join("a.bin.part"), b"1").unwrap();
        std::fs::write(d.join("a.bin.maglev-dl.json"), b"{}").unwrap();
        delete_files(&rec, false, false);
        assert!(d.join("a.bin.part").exists());
        assert!(!d.join("a.bin.maglev-dl.json").exists());
        delete_files(&rec, true, false);
        assert!(!d.join("a.bin.part").exists());
        std::fs::write(d.join("a.bin"), b"done").unwrap();
        delete_files(&rec, false, true);
        assert!(d.join("a.bin").exists());
        delete_files(&rec, true, true);
        assert!(!d.join("a.bin").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn error_copy_is_plain_english() {
        assert_eq!(error_message(DlError::NotAFile, None), "This link opens a web page, not a file.");
        assert_eq!(error_message(DlError::FileChanged, None), "That link points to a different file");
        assert_eq!(error_message(DlError::HttpStatus, Some(404)), "The file isn't there anymore (404).");
        assert_eq!(error_message(DlError::HttpStatus, Some(500)), "The server returned an error (500).");
    }

    // ---- second hardening round ----

    fn rec_json(id: &str, url: &str) -> serde_json::Value {
        serde_json::to_value(DlRecord { id: id.into(), url: url.into(), ..DlRecord::default() }).unwrap()
    }

    #[test]
    fn one_bad_saved_entry_keeps_the_good_ones() {
        let file = json!({
            "version": 1,
            "downloads": [
                rec_json("dl_a", "https://x.test/a.bin"),
                { "id": "dl_bad", "state": "NotAState", "url": "https://secret.example/?token=1" },
                { "id": "dl_worse", "size": "huge" },
                rec_json("dl_b", "https://x.test/b.bin"),
                { "url": "https://x.test/noid.bin" },
            ],
        });
        let p = parse_store(file.to_string().as_bytes());
        assert!(!p.unreadable);
        assert_eq!(p.records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["dl_a", "dl_b"]);
        assert_eq!(p.skipped, 3);
    }

    #[test]
    fn a_clean_saved_list_skips_nothing_and_old_files_still_load() {
        // An entry written before `needs_login` and `stalled` existed.
        let old = r#"{"version":1,"downloads":[{"id":"dl_old","url":"https://x.test/a.bin","state":"Queued","held":5}]}"#;
        let p = parse_store(old.as_bytes());
        assert!(!p.unreadable);
        assert_eq!(p.skipped, 0);
        assert_eq!(p.records.len(), 1);
        assert_eq!(p.records[0].held, 5);
        assert!(!p.records[0].needs_login);
    }

    #[test]
    fn a_broken_file_is_unreadable_not_empty() {
        for bad in ["", "{", "not json", "[]", r#"{"version":1}"#, r#"{"downloads":3}"#] {
            let p = parse_store(bad.as_bytes());
            assert!(p.unreadable, "{bad}");
            assert!(p.records.is_empty());
        }
    }

    #[test]
    fn the_backup_name_carries_the_time() {
        assert_eq!(corrupt_backup_name(1700000000), "maglev-downloads.corrupt-1700000000.json");
    }

    #[test]
    fn saved_copies_never_hold_a_signed_query_or_the_final_query() {
        let rec = DlRecord {
            id: "dl_a".into(),
            url: "https://cdn.test/f.zip?X-Amz-Signature=abc&id=1".into(),
            final_url: Some("https://edge.test/f.zip?token=zzz".into()),
            ..DlRecord::default()
        };
        let p = persisted(&rec);
        assert_eq!(p.url, "https://cdn.test/f.zip");
        assert_eq!(p.final_url.as_deref(), Some("https://edge.test/f.zip"));
        assert!(p.needs_login);
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("abc") && !text.contains("zzz"));
        // The copy in memory keeps what it needs to go on.
        assert!(rec.url.contains("X-Amz-Signature"));
    }

    // A debrid link is a secret even when its query looks harmless: the saved copy keeps only host and path.
    #[test]
    fn a_secret_link_is_saved_without_its_query_and_waits_for_a_fresh_one() {
        let rec = DlRecord {
            id: "dl_a".into(),
            url: "https://cdn.test/dl/abc123?id=1".into(),
            secret_link: true,
            debrid_job_id: Some("dj_1".into()),
            file_key: Some("a.mkv".into()),
            ..DlRecord::default()
        };
        let p = persisted(&rec);
        assert_eq!(p.url, "https://cdn.test/");
        assert!(p.needs_login && p.secret_link);
        assert_eq!(p.debrid_job_id.as_deref(), Some("dj_1"));
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("id=1") && !text.contains("abc123"));
    }

    #[test]
    fn a_plain_query_is_saved_as_it_is() {
        let rec = DlRecord {
            id: "dl_a".into(),
            url: "https://x.test/get?file=a.zip".into(),
            final_url: Some("https://x.test/get?file=a.zip".into()),
            ..DlRecord::default()
        };
        let p = persisted(&rec);
        assert_eq!(p.url, "https://x.test/get?file=a.zip");
        assert!(!p.needs_login);
        assert_eq!(p.final_url.as_deref(), Some("https://x.test/get"));
    }

    #[test]
    fn a_clean_page_url_is_saved_as_it_is() {
        let rec = DlRecord {
            id: "dl_a".into(),
            page_url: Some("https://site.test/watch?v=42&t=10#c".into()),
            ..DlRecord::default()
        };
        assert_eq!(persisted(&rec).page_url.as_deref(), Some("https://site.test/watch?v=42&t=10#c"));
        assert_eq!(persisted(&DlRecord::default()).page_url, None);
    }

    #[test]
    fn a_secret_looking_page_query_is_cut_off_before_saving() {
        for u in [
            "https://site.test/watch?v=42&token=abc",
            "https://site.test/watch?X-Amz-Signature=abc",
            "https://site.test/watch?session=abc#x",
            "https://user:pw@site.test/watch?v=42",
        ] {
            let rec = DlRecord { id: "dl_a".into(), page_url: Some(u.into()), ..DlRecord::default() };
            let p = persisted(&rec);
            let text = serde_json::to_string(&p).unwrap();
            assert_eq!(p.page_url.as_deref().map(|s| s.starts_with("https://site.test/watch")), Some(true), "{u}");
            assert!(!text.contains("abc") && !text.contains("pw@") && !text.contains("v=42"), "{u}: {text}");
            // The copy in memory keeps the whole page address.
            assert_eq!(rec.page_url.as_deref(), Some(u));
        }
        assert_eq!(persisted_page_url(""), None);
        assert_eq!(persisted_page_url("   "), None);
    }

    #[test]
    fn the_page_url_option_is_taken_when_it_is_a_web_page_and_ignored_otherwise() {
        let o = parse_options(r#"{"page_url":"https://site.test/p?x=1"}"#).unwrap();
        assert_eq!(clean_page_url(o.page_url.as_deref()).as_deref(), Some("https://site.test/p?x=1"));
        assert_eq!(clean_page_url(Some("  https://site.test/p  ")).as_deref(), Some("https://site.test/p"));
        assert_eq!(clean_page_url(Some("")), None);
        assert_eq!(clean_page_url(Some("file:///etc/passwd")), None);
        assert_eq!(clean_page_url(Some("javascript:alert(1)")), None);
        assert_eq!(clean_page_url(None), None);
        assert_eq!(parse_options("{}").unwrap().page_url, None);
    }

    #[test]
    fn the_page_url_survives_the_store_and_shows_in_the_download_json() {
        let rec = DlRecord { id: "dl_a".into(), page_url: Some("https://site.test/p".into()), ..DlRecord::default() };
        let file = json!({ "version": 1, "downloads": [serde_json::to_value(persisted(&rec)).unwrap()] });
        let back = parse_store(file.to_string().as_bytes());
        assert_eq!(back.records[0].page_url.as_deref(), Some("https://site.test/p"));
        // A record saved before the field existed loads with none.
        let old = parse_store(json!({ "downloads": [ { "id": "dl_old" } ] }).to_string().as_bytes());
        assert_eq!(old.records[0].page_url, None);
    }

    #[test]
    fn the_read_mark_survives_the_store_and_defaults_to_false() {
        let rec = DlRecord { id: "dl_a".into(), page_url: Some("https://site.test/p".into()), from_read: true, ..DlRecord::default() };
        let file = json!({ "version": 1, "downloads": [serde_json::to_value(persisted(&rec)).unwrap()] });
        assert!(parse_store(file.to_string().as_bytes()).records[0].from_read);
        // A record saved before the field existed loads as not marked.
        let old = parse_store(json!({ "downloads": [ { "id": "dl_old", "page_url": "https://site.test/p" } ] }).to_string().as_bytes());
        assert!(!old.records[0].from_read);
        // A newer record read by an older build: the field is simply unknown there (no deny_unknown_fields).
        assert!(!DlRecord::default().from_read);
        assert!(!parse_options("{}").unwrap().from_read);
        assert!(parse_options(r#"{"from_read":true}"#).unwrap().from_read);
    }

    #[tokio::test]
    async fn the_mark_is_set_only_with_a_page_and_shows_in_the_download_json() {
        let dir = std::env::temp_dir().join(format!("maglev-dl-fromread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        d.add("http://127.0.0.1:9/a.bin", r#"{"paused":true,"page_url":"https://site.test/p","from_read":true}"#).unwrap();
        d.add("http://127.0.0.1:9/b.bin", r#"{"paused":true,"from_read":true}"#).unwrap();
        d.add("http://127.0.0.1:9/c.bin", r#"{"paused":true,"page_url":"https://site.test/p"}"#).unwrap();
        let snap = d.snapshots();
        let by = |n: &str| snap.iter().find(|s| s["url_display"].as_str().is_some_and(|u| u.ends_with(n))).unwrap().clone();
        assert_eq!(by("a.bin")["from_read"], true);
        assert_eq!(by("b.bin")["from_read"], false);
        assert_eq!(by("c.bin")["from_read"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_download_json_carries_the_page_url() {
        let dir = std::env::temp_dir().join(format!("maglev-dl-pageurl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        // Paused, so nothing reaches the network.
        d.add("http://127.0.0.1:9/a.bin", r#"{"paused":true,"page_url":"https://site.test/p?token=zz"}"#).unwrap();
        let snap = d.snapshots();
        assert_eq!(snap[0]["page_url"], "https://site.test/p?token=zz");
        // The saved list never holds the secret query.
        let saved = std::fs::read_to_string(dir.join(STORE_FILE)).unwrap_or_default();
        assert!(!saved.contains("token=zz"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lost_login_asks_to_sign_in_again() {
        let e = needs_link_info(None, true, false);
        assert_eq!(e.code, "AUTH_REQUIRED");
        assert_eq!(e.message, "Sign in again: paste the link again.");
        assert_eq!(needs_link_info(Some(401), false, false).code, "AUTH_REQUIRED");
        let gone = needs_link_info(Some(410), true, false);
        assert_eq!(gone.code, "LINK_EXPIRED");
        assert_eq!(gone.http_status, Some(410));
        assert_eq!(needs_link_info(None, false, false).code, "LINK_EXPIRED");
    }

    #[test]
    fn a_403_is_a_refused_link_unless_the_link_carried_a_login() {
        // No sign-in details: the site refused the link.
        let e = needs_link_info(Some(403), false, false);
        assert_eq!(e.code, "LINK_REFUSED");
        assert_eq!(e.message, "The site refused this link. Open its page again, then retry.");
        assert_eq!(e.http_status, Some(403));
        // Browser cookies set `needs_login` but never `link_login`: still a refused link.
        assert_eq!(needs_link_info(Some(403), true, false).code, "LINK_REFUSED");
        // A user name and password in the link: a sign in.
        assert_eq!(needs_link_info(Some(403), true, true).code, "AUTH_REQUIRED");
        assert_eq!(needs_link_info(Some(401), false, false).code, "AUTH_REQUIRED");
    }

    #[test]
    fn the_stalled_error_has_plain_copy() {
        assert_eq!(error_message(DlError::Stalled, None), "The server stopped sending data. Try again later.");
    }

    #[tokio::test]
    async fn a_lookup_that_leads_to_the_home_network_is_refused() {
        // An IP literal resolves to itself: stands in for a public name that answers a private address.
        let public = LanScope::Public;
        let e = guarded_lookup("127.0.0.1".to_string(), &public).await.unwrap_err();
        assert!(e.to_string().contains(LOCAL_REDIRECT_MSG));
        assert!(e.to_string().contains("(host: 127.0.0.1)"));
        let e = guarded_lookup("192.168.1.1".to_string(), &public).await.unwrap_err();
        assert!(e.to_string().contains(LOCAL_REDIRECT_MSG));
        assert!(!guarded_lookup("8.8.8.8".to_string(), &public).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_local_origin_may_resolve_locally_and_an_allowed_host_only_to_its_pinned_addresses() {
        let a = guarded_lookup("127.0.0.1".to_string(), &LanScope::LanOrigin).await.unwrap();
        assert_eq!(a.len(), 1);
        assert!(a[0].ip().is_loopback());
        let allow = LanScope::Allow { host: "127.0.0.1".into(), pinned: vec!["127.0.0.1".parse().unwrap()] };
        assert_eq!(guarded_lookup("127.0.0.1".to_string(), &allow).await.unwrap().len(), 1);
        let other = LanScope::Allow { host: "127.0.0.1".into(), pinned: vec!["10.0.0.1".parse().unwrap()] };
        assert!(guarded_lookup("127.0.0.1".to_string(), &other).await.is_err());
    }

    #[test]
    fn the_typed_host_is_a_lan_address_and_a_redirect_is_a_redirect() {
        let typed = std::io::Error::new(io::ErrorKind::Other, format!("{LOCAL_REDIRECT_MSG} (host: Files.Example.com)"));
        assert_eq!(refusal(&typed, "files.example.com"), Some(Refusal::LanAddress));
        let other = std::io::Error::new(io::ErrorKind::Other, format!("{LOCAL_REDIRECT_MSG} (host: router.lan)"));
        assert_eq!(refusal(&other, "files.example.com"), Some(Refusal::Redirect));
        let policy = std::io::Error::new(io::ErrorKind::Other, LOCAL_REDIRECT_MSG);
        assert_eq!(refusal(&policy, "files.example.com"), Some(Refusal::Redirect));
        let unrelated = std::io::Error::new(io::ErrorKind::Other, "timed out");
        assert_eq!(refusal(&unrelated, "files.example.com"), None);
        assert_eq!(refusal_event(Refusal::LanAddress), Event::LanAddress);
        assert_eq!(refusal_event(Refusal::Redirect), Event::LocalRedirect);
    }

    #[test]
    fn a_pasted_signed_link_matches_the_download_that_lost_its_query() {
        let rec = DlRecord {
            id: "dl_a".into(),
            url: "https://cdn.discordapp.com/attachments/1/2/f.zip".into(),
            folder: "/d".into(),
            state: State::NeedsLink,
            needs_login: true,
            ..DlRecord::default()
        };
        let typed = "https://cdn.discordapp.com/attachments/1/2/f.zip?ex=1&is=2&hm=3";
        assert!(same_link(&rec, typed, "/d"));
        assert!(!same_link(&rec, typed, "/other"));
        assert!(!same_link(&rec, "https://cdn.discordapp.com/attachments/9/9/g.zip?hm=3", "/d"));
        // Only while it waits for a link, and only when it was saved stripped.
        let queued = DlRecord { state: State::Queued, ..rec.clone() };
        assert!(!same_link(&queued, typed, "/d"));
        let plain = DlRecord { needs_login: false, ..rec.clone() };
        assert!(!same_link(&plain, typed, "/d"));
        // The exact same link is the same link in any live state.
        assert!(same_link(&queued, "https://cdn.discordapp.com/attachments/1/2/f.zip", "/d"));
        let done = DlRecord { state: State::Finished, ..rec };
        assert!(!same_link(&done, typed, "/d"));
    }

    #[test]
    fn the_refusal_text_survives_an_error_chain() {
        let inner: Box<dyn std::error::Error + Send + Sync> = LOCAL_REDIRECT_MSG.into();
        #[derive(Debug)]
        struct Wrap(Box<dyn std::error::Error + Send + Sync>);
        impl std::fmt::Display for Wrap {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "dns error")
            }
        }
        impl std::error::Error for Wrap {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&*self.0)
            }
        }
        assert!(chain_contains(&Wrap(inner), LOCAL_REDIRECT_MSG));
    }

    // ---- the manager itself (no session: `Downloads::build(.., None, ..)`) ----

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("maglev-dl-drv-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
    }

    fn manager(rt: &tokio::runtime::Runtime, dir: &Path, blocked: &[&str]) -> Arc<Downloads> {
        Downloads::build(rt.handle().clone(), None, dir, dir, None, tags(blocked))
    }

    fn put(d: &Arc<Downloads>, id: &str, state: State, f: impl FnOnce(&mut DlRecord)) {
        let mut rec = DlRecord {
            id: id.into(),
            url: "https://x.test/a.bin".into(),
            state,
            folder: d.default_dir.to_string_lossy().into_owned(),
            ..DlRecord::default()
        };
        f(&mut rec);
        let mut inner = d.inner.lock();
        inner.live.insert(id.into(), Live::default());
        inner.records.insert(id.into(), rec);
    }

    fn tag_of(d: &Arc<Downloads>, id: &str) -> Option<String> {
        d.inner.lock().records.get(id).and_then(|r| r.paused_tag.clone())
    }

    #[test]
    fn a_cleared_reason_with_another_still_blocking_ends_paused_not_queued() {
        let (rt, dir) = (rt(), tmp("stack"));
        let d = manager(&rt, &dir, &["offline", "wifi_only"]);
        put(&d, "dl_a", State::Paused(PauseReason::Offline), |r| r.paused_tag = Some("offline".into()));
        put(&d, "dl_q", State::Queued, |_| {});
        // Offline clears, Wi-Fi-only stays: the download must say so, not wait in the queue.
        d.set_blocked(&tags(&["wifi_only"]));
        assert_eq!(d.state_of("dl_a"), Some(State::Paused(PauseReason::Network)));
        assert_eq!(tag_of(&d, "dl_a").as_deref(), Some("wifi_only"));
        assert_eq!(d.state_of("dl_q"), Some(State::Paused(PauseReason::Network)));
        // Both at once: the Wi-Fi reason is the one the user can act on.
        d.set_blocked(&tags(&["offline", "wifi_only"]));
        assert_eq!(tag_of(&d, "dl_a").as_deref(), Some("wifi_only"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_changed_restarts_working_downloads_without_a_pause_or_an_attempt() {
        let (rt, dir) = (rt(), tmp("netchange"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_a", State::Downloading, |_| {});
        put(&d, "dl_p", State::Resolving, |_| {});
        put(&d, "dl_u", State::Paused(PauseReason::User), |r| r.paused_tag = Some("user".into()));
        d.inner.lock().live.get_mut("dl_a").unwrap().attempts = 2;
        // Keep the one worker busy so the restarted tasks cannot run (and fail) before the checks.
        rt.spawn(async { std::thread::sleep(Duration::from_millis(400)) });
        std::thread::sleep(Duration::from_millis(100));
        d.network_changed();
        assert_eq!(d.state_of("dl_a"), Some(State::Downloading));
        assert_eq!(d.state_of("dl_p"), Some(State::Resolving));
        assert_eq!(d.state_of("dl_u"), Some(State::Paused(PauseReason::User)));
        assert_eq!(tag_of(&d, "dl_a"), None);
        let inner = d.inner.lock();
        assert_eq!(inner.live["dl_a"].attempts, 2);
        assert!(inner.live["dl_a"].task.is_some());
        assert!(inner.live["dl_p"].task.is_some());
        assert!(inner.live["dl_u"].task.is_none());
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_while_blocked_pauses_again_for_the_block() {
        let (rt, dir) = (rt(), tmp("resume"));
        let d = manager(&rt, &dir, &["wifi_only"]);
        put(&d, "dl_a", State::Paused(PauseReason::User), |r| r.paused_tag = Some("user".into()));
        d.resume("dl_a").unwrap();
        assert_eq!(d.state_of("dl_a"), Some(State::Paused(PauseReason::Network)));
        assert_eq!(tag_of(&d, "dl_a").as_deref(), Some("wifi_only"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_all_holds_a_probing_download_and_a_governance_paused_one() {
        let (rt, dir) = (rt(), tmp("pauseall"));
        let d = manager(&rt, &dir, &["wifi_only"]);
        put(&d, "dl_probe", State::Resolving, |r| r.start_paused = true);
        put(&d, "dl_gov", State::Paused(PauseReason::Network), |r| r.paused_tag = Some("wifi_only".into()));
        d.pause("dl_probe").unwrap();
        d.pause("dl_gov").unwrap();
        for id in ["dl_probe", "dl_gov"] {
            assert_eq!(d.state_of(id), Some(State::Paused(PauseReason::User)), "{id}");
            assert_eq!(tag_of(&d, id).as_deref(), Some("user"));
        }
        // The block clears: the user pause stays.
        d.set_blocked(&[]);
        assert_eq!(d.state_of("dl_gov"), Some(State::Paused(PauseReason::User)));
        assert_eq!(d.state_of("dl_probe"), Some(State::Paused(PauseReason::User)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_carries_the_download_limit_and_it_survives_a_restart() {
        let (rt, dir) = (rt(), tmp("limit_snap"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_a", State::Paused(PauseReason::User), |r| r.paused_tag = Some("user".into()));
        put(&d, "dl_b", State::Paused(PauseReason::User), |r| {
            r.paused_tag = Some("user".into());
            r.added_at = 1;
        });
        // No limit is 0, never a made-up value.
        assert_eq!(d.snapshots()[0]["down_limit_bps"], 0);
        d.set_limits("dl_b", r#"{"down_limit_bps":250000}"#).unwrap();
        let snap = d.snapshots();
        let b = snap.iter().find(|s| s["id"] == "dl_b").unwrap();
        assert_eq!(b["down_limit_bps"], 250_000);
        let a = snap.iter().find(|s| s["id"] == "dl_a").unwrap();
        assert_eq!(a["down_limit_bps"], 0);
        // A new manager on the same folder reads the saved list.
        drop(d);
        let d2 = manager(&rt, &dir, &[]);
        let snap = d2.snapshots();
        let b = snap.iter().find(|s| s["id"] == "dl_b").unwrap();
        assert_eq!(b["down_limit_bps"], 250_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A secret link must reach no file, snapshot or saved list: only its host does.
    #[test]
    fn a_secret_link_never_reaches_the_sidecar_the_saved_list_or_the_snapshot() {
        let (rt, dir) = (rt(), tmp("secret_sinks"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_s", State::Paused(PauseReason::User), |r| {
            r.url = "https://cdn.test/dl/PATHSECRET/f.bin?k=QUERYSECRET".into();
            r.final_url = Some("https://edge.test/dl/PATHSECRET2/f.bin".into());
            r.secret_link = true;
            r.paused_tag = Some("user".into());
            r.name = "f.bin".into();
            r.resumable = true;
            r.validator = Some("\"v\"".into());
            r.size = Some(1000);
            r.held = 100;
            r.debrid_job_id = Some("dj_1".into());
            r.file_key = Some("f.bin".into());
        });
        let (rec, live) = {
            let inner = d.inner.lock();
            (inner.records["dl_s"].clone(), Live::default())
        };
        write_record_sidecar(&rec, &live);
        let side = std::fs::read_to_string(sidecar_path(&d.default_dir, "f.bin")).unwrap();
        d.save();
        let saved = std::fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        let snap = d.snapshots()[0].to_string();
        for (what, text) in [("sidecar", &side), ("saved list", &saved), ("snapshot", &snap)] {
            assert!(!text.contains("PATHSECRET") && !text.contains("QUERYSECRET"), "{what}: {text}");
        }
        assert!(side.contains("https://cdn.test") || side.contains("https://edge.test"));
        assert_eq!(d.snapshots()[0]["url_display"], "https://cdn.test");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // After a restart a secret download waits for a fresh link, and one the user had paused stays paused.
    #[test]
    fn a_paused_secret_download_asks_for_a_fresh_link_and_stays_paused_after_a_restart() {
        let (rt, dir) = (rt(), tmp("secret_pause"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_p", State::Paused(PauseReason::User), |r| {
            r.secret_link = true;
            r.paused_tag = Some("user".into());
            r.debrid_job_id = Some("dj_1".into());
        });
        put(&d, "dl_q", State::Queued, |r| {
            r.secret_link = true;
            r.debrid_job_id = Some("dj_1".into());
        });
        d.save();
        drop(d);
        let d2 = manager(&rt, &dir, &[]);
        assert_eq!(d2.state_of("dl_p"), Some(State::NeedsLink));
        assert_eq!(d2.state_of("dl_q"), Some(State::NeedsLink));
        d2.apply_new_link("dl_p", true);
        d2.apply_new_link("dl_q", true);
        assert_eq!(d2.state_of("dl_p"), Some(State::Paused(PauseReason::User)));
        assert_eq!(d2.state_of("dl_q"), Some(State::Queued));
        // The pause survives a second restart as well.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_child_is_found_by_its_debrid_job_id() {
        let (rt, dir) = (rt(), tmp("child_lookup"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_1", State::NeedsLink, |r| {
            r.debrid_job_id = Some("dj_1".into());
            r.file_key = Some("a.mkv".into());
        });
        put(&d, "dl_2", State::Queued, |r| r.debrid_job_id = Some("dj_2".into()));
        put(&d, "dl_3", State::Queued, |_| {});
        assert_eq!(d.children_of_job("dj_1"), vec![("dl_1".to_string(), "a.mkv".to_string())]);
        assert!(d.children_of_job("dj_9").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_child_whose_job_is_gone_becomes_an_ordinary_download() {
        let (rt, dir) = (rt(), tmp("child_release"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_1", State::NeedsLink, |r| {
            r.debrid_job_id = Some("dj_1".into());
            r.file_key = Some("a.mkv".into());
            r.secret_link = true;
        });
        put(&d, "dl_2", State::Queued, |r| r.debrid_job_id = Some("dj_2".into()));
        assert_eq!(d.release_debrid_children(&|j| j == "dj_2"), 1);
        assert!(d.children_of_job("dj_1").is_empty());
        assert_eq!(d.children_of_job("dj_2").len(), 1);
        let rec = d.inner.lock().records.get("dl_1").cloned().unwrap();
        assert!(rec.debrid_job_id.is_none() && rec.file_key.is_none());
        assert!(rec.secret_link, "the link stays secret");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_folder_pauses_with_the_storage_unavailable_tag() {
        let (rt, dir) = (rt(), tmp("storage"));
        let d = manager(&rt, &dir, &["storage_unavailable"]);
        put(&d, "dl_a", State::Queued, |_| {});
        d.govern();
        assert_eq!(d.state_of("dl_a"), Some(State::Paused(PauseReason::Storage)));
        assert_eq!(tag_of(&d, "dl_a").as_deref(), Some("storage_unavailable"));
        let snap = d.snapshots();
        assert_eq!(snap[0]["paused_by"], "storage_unavailable");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_brings_back_a_start_paused_download_paused() {
        let (rt, dir) = (rt(), tmp("restore"));
        let mk = |id: &str, state: State, start_paused: bool| DlRecord {
            id: id.into(),
            url: format!("https://x.test/{id}.bin"),
            state,
            start_paused,
            folder: dir.to_string_lossy().into_owned(),
            ..DlRecord::default()
        };
        let file = StoreFile {
            version: 1,
            downloads: vec![
                mk("dl_sp", State::Resolving, true),
                mk("dl_q", State::Queued, false),
                mk("dl_dl", State::Downloading, false),
            ],
        };
        std::fs::write(dir.join(STORE_FILE), serde_json::to_vec(&file).unwrap()).unwrap();
        let d = manager(&rt, &dir, &["wifi_only"]);
        assert_eq!(d.state_of("dl_sp"), Some(State::Paused(PauseReason::User)));
        assert_eq!(tag_of(&d, "dl_sp").as_deref(), Some("user"));
        assert_eq!(d.state_of("dl_q"), Some(State::Queued));
        assert_eq!(d.state_of("dl_dl"), Some(State::Queued));
        // The flag is spent: the next save no longer carries it.
        let saved = std::fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        assert!(saved.contains("\"start_paused\":false"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_keeps_good_entries_and_a_copy_of_a_damaged_file() {
        let (rt, dir) = (rt(), tmp("damaged"));
        let good = serde_json::to_value(DlRecord { id: "dl_ok".into(), state: State::Queued, ..DlRecord::default() }).unwrap();
        let file = json!({ "version": 1, "downloads": [ good, { "id": "dl_bad", "state": "Nope" } ] });
        std::fs::write(dir.join(STORE_FILE), file.to_string()).unwrap();
        let d = manager(&rt, &dir, &["wifi_only"]);
        assert_eq!(d.state_of("dl_ok"), Some(State::Queued));
        assert_eq!(d.state_of("dl_bad"), None);
        let copies: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("maglev-downloads.corrupt-"))
            .collect();
        assert_eq!(copies.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_sends_a_download_that_needs_a_login_to_needs_link() {
        let (rt, dir) = (rt(), tmp("login"));
        let rec = DlRecord { id: "dl_a".into(), state: State::Downloading, needs_login: true, ..DlRecord::default() };
        std::fs::write(
            dir.join(STORE_FILE),
            serde_json::to_vec(&StoreFile { version: 1, downloads: vec![rec] }).unwrap(),
        )
        .unwrap();
        let d = manager(&rt, &dir, &[]);
        assert_eq!(d.state_of("dl_a"), Some(State::NeedsLink));
        let snap = d.snapshots();
        assert_eq!(snap[0]["error"]["code"], "AUTH_REQUIRED");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_late_flush_cannot_bring_back_a_removed_sidecar() {
        let dir = tmp("flush");
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, tags(&["wifi_only"]));
        put(&d, "dl_a", State::Paused(PauseReason::User), |r| r.name = "a.bin".into());
        let file = File::create(dir.join("a.bin.part")).unwrap();
        let side_path = sidecar_path(&dir, "a.bin");
        let mut sc = Sidecar::new("https://x.test/a.bin", "a.bin", Some(10), Some("\"e\"".into()));
        // Present: written.
        d.flush_side("dl_a", &mut sc, &side_path, &file, 5, true);
        assert!(side_path.exists());
        // Removed (the sidecar goes with it), then a late flush: nothing comes back.
        d.remove("dl_a", false).unwrap();
        assert!(!side_path.exists());
        d.flush_side("dl_a", &mut sc, &side_path, &file, 7, true);
        assert!(!side_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_download_pauses_for_the_top_tag_not_the_first() {
        let (rt, dir) = (rt(), tmp("addtop"));
        let d = manager(&rt, &dir, &["offline", "wifi_only"]);
        let added = d.add("https://x.test/a.bin", "").unwrap();
        assert_eq!(d.state_of(&added.id), Some(State::Paused(PauseReason::Network)));
        assert_eq!(tag_of(&d, &added.id).as_deref(), Some("wifi_only"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_pauses_for_the_top_tag() {
        let (rt, dir) = (rt(), tmp("retrytop"));
        let d = manager(&rt, &dir, &["schedule", "battery"]);
        put(&d, "dl_a", State::Error(DlError::Network), |_| {});
        d.retry("dl_a").unwrap();
        assert_eq!(d.state_of("dl_a"), Some(State::Paused(PauseReason::Battery)));
        assert_eq!(tag_of(&d, "dl_a").as_deref(), Some("battery"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_list_is_backed_up_once() {
        let (rt, dir) = (rt(), tmp("once"));
        std::fs::write(dir.join(STORE_FILE), b"{ not json").unwrap();
        let count = |dir: &Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with("maglev-downloads.corrupt-"))
                .count()
        };
        let _d = manager(&rt, &dir, &["wifi_only"]);
        assert_eq!(count(&dir), 1);
        // Moved, not copied: the damaged file is gone and the next start finds nothing to back up.
        assert!(!dir.join(STORE_FILE).exists());
        let _d2 = manager(&rt, &dir, &["wifi_only"]);
        assert_eq!(count(&dir), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_three_backups_are_kept() {
        let (rt, dir) = (rt(), tmp("prune"));
        for t in [100, 200, 300, 400, 500] {
            std::fs::write(dir.join(corrupt_backup_name(t)), b"x").unwrap();
        }
        std::fs::write(dir.join(STORE_FILE), b"nope").unwrap();
        let _d = manager(&rt, &dir, &["wifi_only"]);
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("maglev-downloads.corrupt-"))
            .collect();
        assert_eq!(left.len(), 3, "{left:?}");
        assert!(!left.contains(&corrupt_backup_name(100)));
        assert!(!left.contains(&corrupt_backup_name(200)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn allowing_a_lan_host_pins_its_addresses_and_needs_the_lan_error() {
        let dir = tmp("allow");
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, tags(&["wifi_only"]));
        put(&d, "dl_a", State::Error(DlError::LanAddress), |r| r.url = "https://localhost/a.bin".into());
        put(&d, "dl_b", State::Queued, |_| {});
        assert_eq!(d.allow_lan_host("dl_b").await.unwrap_err().code, ErrorCode::InvalidState);
        assert_eq!(d.allow_lan_host("dl_zz").await.unwrap_err().code, ErrorCode::NotFound);
        d.allow_lan_host("dl_a").await.unwrap();
        let (allow, pinned) = d.update("dl_a", |r, _| (r.allow_lan, r.lan_pinned.clone())).unwrap();
        assert!(allow);
        assert!(!pinned.is_empty());
        // Saved, and not a secret.
        let saved = std::fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        assert!(saved.contains("\"allow_lan\":true"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod split_sidecar_tests {
    use super::*;
    use super::super::sidecar::Segment;

    fn split() -> Sidecar {
        let mut sc = Sidecar::new("https://example.com/f.bin", "f.bin", Some(400), Some("\"v1\"".into()));
        sc.segments = vec![
            Segment { start: 0, end: 99, pos: 10 },
            Segment { start: 100, end: 199, pos: 200 },
            Segment { start: 200, end: 299, pos: 250 },
            Segment { start: 300, end: 399, pos: 400 },
        ];
        sc
    }

    #[test]
    fn split_sidecar_is_never_overwritten_with_the_sum_of_its_parts() {
        let sc = split();
        assert!(sc.is_split());
        // held after a restart is the sum (10 + 100 + 50 + 100), far past the contiguous prefix (10).
        assert_eq!(sc.held(), 260);
        assert_eq!(single_pos_to_write(Some(&sc), sc.held()), None);
    }

    #[test]
    fn single_or_missing_sidecar_records_held() {
        let mut one = Sidecar::new("https://example.com/f.bin", "f.bin", Some(400), Some("\"v1\"".into()));
        one.set_single_pos(120);
        assert!(!one.is_split());
        assert_eq!(single_pos_to_write(Some(&one), 150), Some(150));
        assert_eq!(single_pos_to_write(None, 150), Some(150));
    }
}

#[cfg(test)]
mod resume_anyway_tests {
    use super::*;

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn exempt_download_ignores_rule_tags_only() {
        let b = tags(&["wifi_only", "schedule", "storage_full", "vpn_required"]);
        assert_eq!(effective_blocked(false, &b), b);
        assert_eq!(effective_blocked(true, &b), tags(&["storage_full", "vpn_required"]));
    }

    #[test]
    fn seed_metered_never_reaches_downloads() {
        assert_eq!(download_tags(&tags(&["seed_metered", "battery"])), tags(&["battery"]));
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("maglev-dl-timing-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
    }

    fn manager(rt: &tokio::runtime::Runtime, dir: &Path, blocked: &[&str]) -> Arc<Downloads> {
        Downloads::build(rt.handle().clone(), None, dir, dir, None, tags(blocked))
    }

    fn put(d: &Arc<Downloads>, id: &str, state: State, f: impl FnOnce(&mut DlRecord)) {
        let mut rec = DlRecord {
            id: id.into(),
            url: "https://x.test/a.bin".into(),
            state,
            folder: d.default_dir.to_string_lossy().into_owned(),
            timing: Timing::new(),
            ..DlRecord::default()
        };
        f(&mut rec);
        let mut inner = d.inner.lock();
        inner.live.insert(id.into(), Live::default());
        inner.records.insert(id.into(), rec);
    }

    fn snap(d: &Arc<Downloads>, id: &str) -> Value {
        d.snapshots().into_iter().find(|s| s["id"] == id).unwrap()
    }

    fn set_held(d: &Arc<Downloads>, id: &str, held: u64) {
        d.update(id, |r, _| r.held = held).unwrap();
    }

    const SEC: Duration = Duration::from_secs(1);

    #[test]
    fn downloading_counts_time_and_bytes_and_finishing_counts_time_only() {
        let (rt, dir) = (rt(), tmp("only"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_d", State::Downloading, |r| r.held = 1000);
        for (id, st) in [
            ("dl_paused", State::Paused(PauseReason::User)),
            ("dl_wifi", State::Paused(PauseReason::Network)),
            ("dl_queued", State::Queued),
            ("dl_resolving", State::Resolving),
            ("dl_verifying", State::Verifying),
            ("dl_error", State::Error(DlError::Network)),
            ("dl_done", State::Finished),
        ] {
            put(&d, id, st, |r| r.held = 1000);
        }
        d.account(SEC, false); // first reading is the baseline
        for id in ["dl_d", "dl_paused", "dl_wifi", "dl_queued", "dl_resolving", "dl_verifying", "dl_error", "dl_done"] {
            set_held(&d, id, 1500);
        }
        d.account(SEC, true);
        let s = snap(&d, "dl_d");
        assert_eq!(s["active_secs"], 2);
        assert_eq!(s["session_bytes"], 500);
        assert_eq!((s["bytes_wifi"].as_u64(), s["bytes_mobile"].as_u64()), (Some(0), Some(500)));
        // Joining video and audio: the time is part of "Done in", but no byte is downloaded.
        let s = snap(&d, "dl_verifying");
        assert_eq!((s["active_secs"].as_i64(), s["session_bytes"].as_u64()), (Some(2), Some(0)));
        for id in ["dl_paused", "dl_wifi", "dl_queued", "dl_resolving", "dl_error", "dl_done"] {
            let s = snap(&d, id);
            assert_eq!((s["active_secs"].as_i64(), s["session_bytes"].as_u64()), (Some(0), Some(0)), "{id}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wifi_and_mobile_split_follows_the_network_at_the_time() {
        let (rt, dir) = (rt(), tmp("split"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_a", State::Downloading, |r| r.held = 0);
        d.account(SEC, false);
        set_held(&d, "dl_a", 700);
        d.account(SEC, false);
        set_held(&d, "dl_a", 1000);
        d.account(SEC, true);
        let s = snap(&d, "dl_a");
        assert_eq!((s["bytes_wifi"].as_u64(), s["bytes_mobile"].as_u64(), s["session_bytes"].as_u64()), (Some(700), Some(300), Some(1000)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytes_on_disk_at_a_resume_are_not_counted_and_the_tail_before_a_pause_is() {
        let (rt, dir) = (rt(), tmp("resume"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_a", State::Downloading, |r| r.held = 5000);
        d.update("dl_a", |_, l| l.acct = Some(5000)).unwrap();
        set_held(&d, "dl_a", 5400);
        // The user pauses before the next one-second pass: the 400 bytes still count.
        d.dispatch("dl_a", Event::UserPause);
        assert_eq!(d.state_of("dl_a"), Some(State::Paused(PauseReason::User)));
        assert_eq!(snap(&d, "dl_a")["session_bytes"], 400);
        // Paused: nothing counts, the baseline follows the file.
        set_held(&d, "dl_a", 9000);
        d.account(SEC, false);
        assert_eq!(snap(&d, "dl_a")["session_bytes"], 400);
        assert_eq!(snap(&d, "dl_a")["active_secs"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finished_at_is_set_once_by_the_state_change() {
        let mut rec = DlRecord { state: State::Downloading, timing: Timing::new(), ..DlRecord::default() };
        let mut live = Live::default();
        account_settle(&mut rec, &mut live, 100);
        assert_eq!(rec.timing.finished_at, 0);
        rec.state = State::Finished;
        account_settle(&mut rec, &mut live, 200);
        account_settle(&mut rec, &mut live, 300);
        assert_eq!(rec.timing.finished_at, 200);
    }

    #[test]
    fn a_failed_item_that_the_old_file_never_finished_can_still_finish_after_restore() {
        let (rt, dir) = (rt(), tmp("old"));
        // Records as 0.25 wrote them: no `timing` key at all.
        let mut done = serde_json::to_value(DlRecord { id: "dl_done".into(), state: State::Finished, ..DlRecord::default() }).unwrap();
        let mut open = serde_json::to_value(DlRecord { id: "dl_open".into(), state: State::Queued, ..DlRecord::default() }).unwrap();
        done.as_object_mut().unwrap().remove("timing");
        open.as_object_mut().unwrap().remove("timing");
        std::fs::write(dir.join(STORE_FILE), json!({ "version": 1, "downloads": [done, open] }).to_string()).unwrap();
        let d = manager(&rt, &dir, &[]);
        for id in ["dl_done", "dl_open"] {
            let s = snap(&d, id);
            assert_eq!((s["active_secs"].as_i64(), s["finished_at"].as_i64(), s["session_bytes"].as_u64()), (Some(0), Some(0), Some(0)));
        }
        // The old finished one never gets a made-up time; the old unfinished one stamps when it really finishes.
        d.update("dl_done", |r, l| account_settle(r, l, 500)).unwrap();
        assert_eq!(snap(&d, "dl_done")["finished_at"], 0);
        d.update("dl_open", |r, l| {
            r.state = State::Finished;
            account_settle(r, l, 600)
        })
        .unwrap();
        assert_eq!(snap(&d, "dl_open")["finished_at"], 600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timing_survives_a_restart_and_the_timing_pass_saves_by_itself() {
        let (rt, dir) = (rt(), tmp("persist"));
        let d = manager(&rt, &dir, &[]);
        put(&d, "dl_a", State::Downloading, |r| r.held = 10);
        d.account(SEC, true);
        // A recent save: the pass does not write again.
        assert!(!std::fs::read_to_string(dir.join(STORE_FILE)).unwrap_or_default().contains("dl_a"));
        // Older than the save interval: the pass writes the list, so a kill loses at most that long.
        *d.last_save.lock() = Instant::now().checked_sub(TIMING_SAVE_EVERY + SEC).unwrap_or_else(Instant::now);
        d.account(SEC, true);
        drop(d);
        let d2 = manager(&rt, &dir, &[]);
        assert_eq!(snap(&d2, "dl_a")["active_secs"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_changed_retry_resets_the_counters_but_other_retries_keep_them() {
        let (rt, dir) = (rt(), tmp("reset"));
        let d = manager(&rt, &dir, &["battery"]);
        let counted = |r: &mut DlRecord| {
            r.timing.active_ms = 9000;
            r.timing.finished_at = 5;
            r.timing.session_bytes = 100;
            r.timing.bytes_wifi = 100;
        };
        put(&d, "dl_changed", State::Error(DlError::FileChanged), counted);
        put(&d, "dl_net", State::Error(DlError::Network), counted);
        d.retry("dl_changed").unwrap();
        d.retry("dl_net").unwrap();
        let s = snap(&d, "dl_changed");
        assert_eq!((s["active_secs"].as_i64(), s["finished_at"].as_i64(), s["session_bytes"].as_u64(), s["bytes_wifi"].as_u64()), (Some(0), Some(0), Some(0), Some(0)));
        let s = snap(&d, "dl_net");
        assert_eq!((s["active_secs"].as_i64(), s["finished_at"].as_i64(), s["session_bytes"].as_u64()), (Some(9), Some(5), Some(100)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod link_refused_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(h, c)| (h.to_string(), c.to_string())).collect()
    }

    fn hdrs() -> LinkHeaders {
        LinkHeaders {
            user_agent: Some("PageUA/1".into()),
            referer: Some("https://page.test/v".into()),
            retry_origin: Some("https://page.test".into()),
            cookie: None,
            host_cookies: pairs(&[("page.test", "p=1"), ("cdn.test", "c=1")]),
        }
    }

    fn sent(h: &LinkHeaders, url: &str) -> reqwest::header::HeaderMap {
        h.apply(reqwest::Client::new().get(url), url).build().unwrap().headers().clone()
    }

    fn val<'a>(m: &'a reqwest::header::HeaderMap, name: &str) -> Option<&'a str> {
        m.get(name).and_then(|v| v.to_str().ok())
    }

    #[test]
    fn a_direct_file_request_carries_user_agent_and_referer_but_no_origin() {
        let m = sent(&hdrs(), "https://page.test/a.bin");
        assert_eq!(val(&m, "user-agent"), Some("PageUA/1"));
        assert_eq!(val(&m, "referer"), Some("https://page.test/v"));
        assert_eq!(val(&m, "origin"), None);
    }

    #[test]
    fn the_cookie_is_chosen_by_the_requests_own_host() {
        let h = hdrs();
        assert_eq!(val(&sent(&h, "https://page.test/a.bin"), "cookie"), Some("p=1"));
        assert_eq!(val(&sent(&h, "https://cdn.test/a.bin"), "cookie"), Some("c=1"));
        assert_eq!(val(&sent(&h, "https://a.cdn.test/a.bin"), "cookie"), Some("c=1"));
        assert_eq!(val(&sent(&h, "https://other.test/a.bin"), "cookie"), None);
        // A host that only ends in the same letters is not a subdomain.
        assert_eq!(val(&sent(&h, "https://evilcdn.test/a.bin"), "cookie"), None);
    }

    #[test]
    fn the_longest_domain_wins() {
        let mut h = hdrs();
        h.host_cookies = pairs(&[("cdn.test", "wide=1"), ("files.cdn.test", "narrow=1")]);
        assert_eq!(val(&sent(&h, "https://files.cdn.test/a.bin"), "cookie"), Some("narrow=1"));
        assert_eq!(val(&sent(&h, "https://x.cdn.test/a.bin"), "cookie"), Some("wide=1"));
    }

    #[test]
    fn the_cookie_option_goes_to_the_link_host_only() {
        let hc = pairs(&[("cdn.test", "c=1")]);
        // The link's own host gets the `Cookie` option.
        assert_eq!(pick_cookie(&hc, Some("sid=1"), "page.test", "page.test"), Some("sid=1"));
        // After a redirect to another host the old host's cookie is not sent; the new host's own entry is.
        assert_eq!(pick_cookie(&hc, Some("sid=1"), "page.test", "cdn.test"), Some("c=1"));
        assert_eq!(pick_cookie(&hc, Some("sid=1"), "page.test", "other.test"), None);
        assert_eq!(pick_cookie(&hc, Some("sid=1"), "page.test", "evilcdn.test"), None);
        assert_eq!(pick_cookie(&[], Some("sid=1"), "page.test", "cdn.test"), None);
    }

    #[test]
    fn a_probe_403_is_a_refused_link_unless_the_link_has_a_login() {
        let refused = with_link_login(ProbeFail::Refused(403), false);
        assert!(matches!(refused, ProbeFail::Refused(403)));
        let e = probe_error(refused);
        assert_eq!(e.code, ErrorCode::LinkRefused);
        assert_eq!(e.code.as_str(), "LINK_REFUSED");
        assert_eq!(e.http_status, Some(403));
        assert_eq!(
            e.message,
            "The site refused this link. Open the page in Maglev's browser and start the download from there, or paste a fresh link."
        );
        let with_login = with_link_login(ProbeFail::Refused(403), true);
        assert!(matches!(with_login, ProbeFail::Auth(403)));
        assert_eq!(probe_error(with_login).code, ErrorCode::AuthRequired);
        assert_eq!(probe_error(ProbeFail::Auth(401)).code, ErrorCode::AuthRequired);
    }

    #[test]
    fn a_probe_429_or_503_says_the_server_is_busy() {
        for status in [429u16, 503] {
            let e = probe_error(ProbeFail::Status(status, None));
            assert_eq!(e.code, ErrorCode::HttpStatus);
            assert_eq!(e.http_status, Some(status));
            assert_eq!(e.message, "The server is busy right now. Try again in a moment.");
        }
        assert_eq!(probe_error(ProbeFail::Status(500, None)).message, "The server returned an error (500).");
    }

    // ---- a local server that wants the page's headers ----

    const FILE_LEN: usize = 3000;

    async fn answer(mut sock: TcpStream, needs_origin: bool) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = sock.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        let header = |name: &str| {
            text.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
            })
        };
        // A browser's own file request carries no Origin, so this server refuses one that has it, unless it is the
        // kind that insists on it.
        let ok = header("referer").as_deref() == Some("https://page.test/v")
            && header("origin").is_some() == needs_origin
            && header("cookie").as_deref() == Some("sid=abc")
            && header("user-agent").as_deref() == Some("PageUA/1");
        if !ok {
            sock.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            return sock.shutdown().await;
        }
        let body: Vec<u8> = (0..FILE_LEN).map(|i| (i % 251) as u8).collect();
        let head = if header("range").as_deref() == Some("bytes=0-0") {
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/{FILE_LEN}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
            )
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {FILE_LEN}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
            )
        };
        sock.write_all(head.as_bytes()).await?;
        if head.contains("206") {
            sock.write_all(&body[..1]).await?;
        } else {
            sock.write_all(&body).await?;
        }
        sock.shutdown().await
    }

    async fn serve() -> u16 {
        serve_origin(false).await
    }

    async fn serve_origin(needs_origin: bool) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let _ = answer(sock, needs_origin).await;
                });
            }
        });
        port
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("maglev-dl-refused-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    async fn wait_state(d: &Arc<Downloads>, state: &str) -> Value {
        let t0 = Instant::now();
        loop {
            let cur = d.snapshots().first().cloned().unwrap_or(Value::Null);
            if cur["state"] == state {
                return cur;
            }
            assert!(t0.elapsed() < Duration::from_secs(30), "timed out in {}: {cur}", cur["state"]);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    const WITH_HEADERS: &str = r#"{"segments":1,"headers":{"User-Agent":"PageUA/1","Referer":"https://page.test/v","Origin":"https://page.test","Cookies":[{"host":"127.0.0.1","cookie":"sid=abc"}]}}"#;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_download_with_the_page_headers_finishes() {
        let dir = tmpdir("ok");
        let port = serve().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        d.add(&format!("http://127.0.0.1:{port}/a.bin"), WITH_HEADERS).unwrap();
        wait_state(&d, "finished").await;
        assert_eq!(std::fs::metadata(dir.join("a.bin")).unwrap().len(), FILE_LEN as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_that_insists_on_origin_still_works_through_the_retry() {
        let dir = tmpdir("needs-origin");
        let port = serve_origin(true).await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        d.add(&format!("http://127.0.0.1:{port}/a.bin"), WITH_HEADERS).unwrap();
        wait_state(&d, "finished").await;
        assert_eq!(std::fs::metadata(dir.join("a.bin")).unwrap().len(), FILE_LEN as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_browser_found_download_whose_server_insists_on_origin_finishes() {
        // The app hands a direct file's page origin over as `RetryOrigin` (no `Origin`), so the first request is
        // Origin-free and only the retry after the refusal carries it.
        let dir = tmpdir("retry-origin");
        let port = serve_origin(true).await;
        let opts = r#"{"segments":1,"headers":{"User-Agent":"PageUA/1","Referer":"https://page.test/v","RetryOrigin":"https://page.test","Cookies":[{"host":"127.0.0.1","cookie":"sid=abc"}]}}"#;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        d.add(&format!("http://127.0.0.1:{port}/a.bin"), opts).unwrap();
        wait_state(&d, "finished").await;
        assert_eq!(std::fs::metadata(dir.join("a.bin")).unwrap().len(), FILE_LEN as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_link_that_moves_to_a_cdn_that_rejects_origin_downloads() {
        let dir = tmpdir("cdn");
        // The CDN is "localhost" (another host than 127.0.0.1) and answers 400 to a request that has an Origin.
        let cdn = serve().await;
        let front = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let fport = front.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = front.accept().await else { return };
                tokio::spawn(async move {
                    let mut tmp = [0u8; 2048];
                    let _ = sock.read(&mut tmp).await;
                    let head = format!("HTTP/1.1 302 Found\r\nLocation: http://localhost:{cdn}/a.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        let opts = r#"{"segments":1,"headers":{"User-Agent":"PageUA/1","Referer":"https://page.test/v","Origin":"https://page.test","Cookies":[{"host":"localhost","cookie":"sid=abc"}]}}"#;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        d.add(&format!("http://127.0.0.1:{fport}/start"), opts).unwrap();
        wait_state(&d, "finished").await;
        assert_eq!(std::fs::metadata(dir.join("a.bin")).unwrap().len(), FILE_LEN as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_same_link_without_the_headers_ends_refused() {
        let dir = tmpdir("refused");
        let port = serve().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        d.add(&format!("http://127.0.0.1:{port}/a.bin"), r#"{"segments":1}"#).unwrap();
        let snap = wait_state(&d, "needs_link").await;
        assert_eq!(snap["error"]["code"], "LINK_REFUSED");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn browser_cookies_alone_do_not_make_a_403_a_sign_in() {
        let dir = tmpdir("cookies");
        let port = serve().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        // The cookie is wrong and the page headers are missing: refused, and not AUTH_REQUIRED.
        let opts = r#"{"segments":1,"headers":{"Cookies":[{"host":"127.0.0.1","cookie":"sid=wrong"}]}}"#;
        d.add(&format!("http://127.0.0.1:{port}/a.bin"), opts).unwrap();
        let snap = wait_state(&d, "needs_link").await;
        assert_eq!(snap["error"]["code"], "LINK_REFUSED");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- a link that dies in the middle of the file ----

    /// What the flaky server does: the first full GET sends `CUT` bytes and drops the connection, and from then on
    /// every request answers 404 until `alive` is set again. `ranges` logs the Range header of each GET.
    struct Flaky {
        dead: std::sync::atomic::AtomicBool,
        cut_armed: std::sync::atomic::AtomicBool,
        ranges: std::sync::Mutex<Vec<String>>,
    }

    const CUT: usize = 1000;

    async fn flaky_answer(mut sock: TcpStream, st: Arc<Flaky>) -> std::io::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = sock.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        let range = text.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("range").then(|| v.trim().to_string())
        });
        if st.dead.load(SeqCst) {
            sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            return sock.shutdown().await;
        }
        let body: Vec<u8> = (0..FILE_LEN).map(|i| (i % 251) as u8).collect();
        if range.as_deref() == Some("bytes=0-0") {
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/{FILE_LEN}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(head.as_bytes()).await?;
            sock.write_all(&body[..1]).await?;
            return sock.shutdown().await;
        }
        st.ranges.lock().unwrap().push(range.clone().unwrap_or_default());
        let start = range
            .as_deref()
            .and_then(|r| r.strip_prefix("bytes="))
            .and_then(|r| r.strip_suffix('-'))
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        let head = if start == 0 {
            format!("HTTP/1.1 200 OK\r\nContent-Length: {FILE_LEN}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n")
        } else {
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{FILE_LEN}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                FILE_LEN - start,
                FILE_LEN - 1
            )
        };
        sock.write_all(head.as_bytes()).await?;
        if start == 0 && st.cut_armed.swap(false, SeqCst) {
            sock.write_all(&body[..CUT]).await?;
            sock.flush().await?;
            st.dead.store(true, SeqCst);
            return sock.shutdown().await;
        }
        sock.write_all(&body[start..]).await?;
        sock.shutdown().await
    }

    async fn serve_flaky() -> (u16, Arc<Flaky>) {
        let st = Arc::new(Flaky {
            dead: std::sync::atomic::AtomicBool::new(false),
            cut_armed: std::sync::atomic::AtomicBool::new(true),
            ranges: std::sync::Mutex::new(Vec::new()),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let st2 = st.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                let st3 = st2.clone();
                tokio::spawn(async move {
                    let _ = flaky_answer(sock, st3).await;
                });
            }
        });
        (port, st)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_secret_download_that_hits_a_404_mid_file_resumes_from_the_same_byte_on_a_fresh_link() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tmpdir("deadlink");
        let (port, st) = serve_flaky().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        let url = format!("http://127.0.0.1:{port}/a.bin");
        let id = d.add(&url, r#"{"segments":1,"secret_link":true}"#).unwrap().id;
        let snap = wait_state(&d, "error").await;
        assert_eq!(snap["error"]["code"], "HTTP_STATUS");
        let held = snap["downloaded"].as_u64().unwrap();
        assert!(held > 0 && (held as usize) < FILE_LEN, "held {held}");

        // Only a secret-link download in that error can wait for a link.
        assert!(d.expire_link(&id));
        assert_eq!(d.state_of(&id), Some(State::NeedsLink));
        assert!(!d.expire_link(&id));

        st.dead.store(false, SeqCst);
        d.refresh_url(&id, &format!("{url}?fresh=1"), "{}").await.unwrap();
        wait_state(&d, "finished").await;
        let got = std::fs::read(dir.join("a.bin")).unwrap();
        let want: Vec<u8> = (0..FILE_LEN).map(|i| (i % 251) as u8).collect();
        assert_eq!(got, want);
        // The request after the dead link asked for the rest of the file, not the whole of it.
        let last = st.ranges.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last, format!("bytes={held}-"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_download_that_is_not_a_secret_link_stays_failed_on_a_404() {
        let dir = tmpdir("deadlink-plain");
        let (port, _st) = serve_flaky().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        let id = d.add(&format!("http://127.0.0.1:{port}/a.bin"), r#"{"segments":1}"#).unwrap().id;
        wait_state(&d, "error").await;
        assert!(!d.expire_link(&id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn converted_name_ends_in_its_extension_whatever_the_link_or_caller_named_it() {
        let mp3 = |n: &str| with_extension(n, "mp3");
        assert_eq!(mp3("video.mp4"), "video.mp3");
        assert_eq!(mp3("clip.m4a"), "clip.mp3");
        assert_eq!(mp3("Song.MP3"), "Song.mp3");
        assert_eq!(mp3("Song"), "Song.mp3");
        assert_eq!(mp3("a.b.webm"), "a.b.mp3");
        assert_eq!(mp3("Live at 3.30 pm"), "Live at 3.30 pm.mp3");
        assert_eq!(mp3(".hidden"), ".hidden.mp3");
        assert_eq!(with_extension("clip.webm", "opus"), "clip.opus");
        assert_eq!(with_extension("Song.Opus", "opus"), "Song.opus");
        assert_eq!(convert_ext(Some("opus")), Some("opus"));
        assert_eq!(convert_ext(Some("mp3")), Some("mp3"));
        assert_eq!(convert_ext(Some("m4a")), None);
        assert_eq!(convert_ext(None), None);
    }

    #[test]
    fn opus_is_an_accepted_audio_format_that_implies_extract_audio() {
        let o = parse_options(r#"{"audio_format":"opus"}"#).unwrap();
        assert!(o.extract_audio);
        // A bit rate means nothing for Opus and is not an error.
        assert!(parse_options(r#"{"audio_format":"opus","mp3_bitrate":0}"#).is_ok());
        assert!(parse_options(r#"{"audio_format":"flac"}"#).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn opus_download_is_named_opus_and_recorded_as_a_conversion() {
        let dir = tmpdir("opus_name");
        let port = serve().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        let opts = r#"{"segments":1,"audio_format":"opus","audio_title":"T","audio_artist":"A","headers":{"User-Agent":"PageUA/1","Referer":"https://page.test/v","Origin":"https://page.test","Cookies":[{"host":"127.0.0.1","cookie":"sid=abc"}]}}"#;
        d.add(&format!("http://127.0.0.1:{port}/a.webm"), opts).unwrap();
        let snap = wait_state(&d, "verifying").await;
        assert_eq!(snap["name"], "a.opus");
        assert_eq!(snap["extract_audio"], true);
        assert_eq!(snap["audio_convert"]["format"], "opus");
        assert_eq!(snap["audio_convert"]["title"], "T");
        assert!(dir.join("a.opus.part").is_file());
        // The same link as MP3 or as plain extraction is another download; the same format again is a duplicate.
        let url = format!("http://127.0.0.1:{port}/a.webm");
        assert!(d.add(&url, r#"{"audio_format":"mp3","paused":true}"#).is_ok());
        assert_eq!(d.add(&url, opts).unwrap_err().code, ErrorCode::Duplicate);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mp3_download_is_named_mp3_even_from_an_mp4_link() {
        let dir = tmpdir("mp3_name");
        let port = serve().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        let opts = r#"{"segments":1,"audio_format":"mp3","headers":{"User-Agent":"PageUA/1","Referer":"https://page.test/v","Origin":"https://page.test","Cookies":[{"host":"127.0.0.1","cookie":"sid=abc"}]}}"#;
        d.add(&format!("http://127.0.0.1:{port}/a.mp4"), opts).unwrap();
        let snap = wait_state(&d, "verifying").await;
        assert_eq!(snap["name"], "a.mp3");
        assert!(dir.join("a.mp3.part").is_file());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn extract_audio_rejects_parts_and_allows_a_stream_and_parallel_video_download() {
        let dir = tmpdir("extract_opts");
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        let bad_parts = r#"{"extract_audio":true,"parts":{"video":{"url":"https://v.test/v"},"audio":{"url":"https://a.test/a"}}}"#;
        assert_eq!(d.add("https://v.test/v", bad_parts).unwrap_err().code, ErrorCode::InvalidArgument);
        // Two plain files are joined, never mixed with a stream.
        let bad_both = r#"{"extract_audio":true,"stream":{"kind":"hls","variant_id":"v1"},"parts":{"video":{"url":"https://v.test/v"},"audio":{"url":"https://a.test/a"}}}"#;
        assert_eq!(d.add("https://v.test/v", bad_both).unwrap_err().code, ErrorCode::InvalidArgument);
        // A stream may have its sound taken out (m4a) or converted (mp3); the two are different downloads of one link.
        let m4a = r#"{"paused":true,"extract_audio":true,"stream":{"kind":"hls","variant_id":"v1"}}"#;
        let mp3 = r#"{"paused":true,"audio_format":"mp3","name":"Song.mp3","stream":{"kind":"hls","variant_id":"v1"}}"#;
        let plain = r#"{"paused":true,"stream":{"kind":"hls","variant_id":"v1"}}"#;
        d.add("https://v.test/m.m3u8", m4a).unwrap();
        d.add("https://v.test/m.m3u8", mp3).unwrap();
        d.add("https://v.test/m.m3u8", plain).unwrap();
        assert_eq!(d.add("https://v.test/m.m3u8", m4a).unwrap_err().code, ErrorCode::Duplicate);
        let snaps = d.snapshots();
        assert!(snaps.iter().any(|r| r["extract_audio"] == true && r["audio_convert"]["format"] == "mp3"));

        // Saving the video and extracting audio from the same combined-file URL are distinct downloads.
        d.add("https://x.test/video.mp4", r#"{"paused":true}"#).unwrap();
        d.add("https://x.test/video.mp4", r#"{"paused":true,"extract_audio":true}"#).unwrap();
        assert_eq!(
            d.add("https://x.test/video.mp4", r#"{"paused":true,"extract_audio":true}"#).unwrap_err().code,
            ErrorCode::Duplicate
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn extract_audio_waits_in_verifying_survives_retry_and_cleans_part_on_finish() {
        let dir = tmpdir("extract_flow");
        let port = serve().await;
        let d = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        let opts = r#"{"segments":1,"extract_audio":true,"name":"clip.m4a","headers":{"User-Agent":"PageUA/1","Referer":"https://page.test/v","Origin":"https://page.test","Cookies":[{"host":"127.0.0.1","cookie":"sid=abc"}]}}"#;
        let id = d.add(&format!("http://127.0.0.1:{port}/a.mp4"), opts).unwrap().id;
        let snap = wait_state(&d, "verifying").await;
        assert_eq!(snap["mux_needed"], true);
        assert_eq!(snap["extract_audio"], true);
        assert_eq!(snap["name"], "clip.m4a");
        assert!(dir.join("clip.m4a.part").is_file());
        assert!(!dir.join("clip.m4a").exists());

        // Failure keeps the downloaded .part, surfaces the extraction reason, and Retry brings it back to verifying.
        d.finish_mux(&id, false, Some("This video has no sound track")).unwrap();
        assert_eq!(d.state_of(&id), Some(State::Error(DlError::MuxFailed)));
        let err_snap = d.snapshots();
        assert_eq!(err_snap[0]["error"]["code"], "MUX_FAILED");
        assert_eq!(err_snap[0]["error"]["message"], "This video has no sound track");
        assert!(dir.join("clip.m4a.part").is_file());
        d.retry(&id).unwrap();
        assert_eq!(d.state_of(&id), Some(State::Verifying));
        d.finish_mux(&id, false, None).unwrap();
        assert_eq!(d.snapshots()[0]["error"]["message"], "Couldn't take the sound from this video. Try again.");
        d.retry(&id).unwrap();
        assert_eq!(d.state_of(&id), Some(State::Verifying));
        let snap2 = d.snapshots();
        assert_eq!(snap2[0]["mux_needed"], true);
        assert_eq!(snap2[0]["extract_audio"], true);
        d.shutdown();

        // A new process keeps Verifying + mux_needed + extract_audio until Kotlin finishes.
        let d2 = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());
        assert_eq!(d2.state_of(&id), Some(State::Verifying));
        assert_eq!(d2.snapshots()[0]["mux_needed"], true);
        assert_eq!(d2.snapshots()[0]["extract_audio"], true);

        std::fs::write(dir.join("clip.m4a"), vec![7u8; 123]).unwrap();
        d2.finish_mux(&id, true, None).unwrap();
        assert_eq!(d2.state_of(&id), Some(State::Finished));
        assert!(!dir.join("clip.m4a.part").exists());
        assert_eq!(std::fs::metadata(dir.join("clip.m4a")).unwrap().len(), 123);
        let done_snap = d2.snapshots();
        assert_eq!(done_snap[0]["mux_needed"], false);
        assert_eq!(done_snap[0]["size"], 123);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod relink_tests {
    //! A new link for a paused download: the same file keeps its bytes and stays paused, another file or a server
    //! that can't continue changes nothing, Start over drops the old bytes, and `needs_link` is as it was.
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const LEN: usize = 4000;

    /// Every ranged request the server saw: (path, Range header). Tests filter by their own path.
    static RANGES: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

    /// Paths that sent `If-Range` on a ranged request, so a test can see a plain `Range` was used.
    static IF_RANGES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    /// What `/bare-bytes.bin` is filled with and how long `/bare-total.bin` is now: a test changes them to play a
    /// server whose file changes after the link was accepted.
    static BARE_FILL: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(7);
    static BARE_LEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(LEN);

    /// `/same.bin`: the stored file (ETag "v1"), resumable. `/other.bin`: another file (other size and ETag).
    /// `/stuck.bin`: the stored file, but the server can't continue (no ranges). `/lm.bin`: a mirror that sends a
    /// weak ETag and the stored Last-Modified. `/lm-other.bin`: the same size with another Last-Modified and other
    /// bytes. `/mirror.bin`: another host's copy of the stored file (same bytes, another ETag); `/mirror-diff.bin`:
    /// the same size and another ETag with other bytes; `/mirror-bare.bin`: the same bytes with no ETag or date;
    /// `/mirror-stuck.bin`: another ETag and no ranges. `/split-mirror.bin` is `/mirror.bin` for the split test.
    /// The stored bytes are all 7; a file of other bytes is all 9.
    async fn answer(mut sock: TcpStream) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        loop {
            let n = sock.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
        let range = text
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("range:"))
            .map(|l| l.split_once(':').map(|x| x.1.trim().to_string()).unwrap_or_default());
        if let Some(r) = &range {
            RANGES.lock().unwrap().push((path.clone(), r.clone()));
            if text.lines().any(|l| l.to_ascii_lowercase().starts_with("if-range:")) {
                IF_RANGES.lock().unwrap().push(path.clone());
            }
        }
        let (len, tag, ranges, fill) = match path.as_str() {
            "/other.bin" => (LEN + 7, "ETag: \"v2\"", true, 7u8),
            "/stuck.bin" => (LEN, "ETag: \"v1\"", false, 7),
            "/lm.bin" => (LEN, "ETag: W/\"weak\"\r\nLast-Modified: Wed, 01 Jan 2025 00:00:00 GMT", true, 7),
            "/lm-other.bin" => (LEN, "ETag: W/\"weak\"\r\nLast-Modified: Thu, 02 Jan 2025 00:00:00 GMT", true, 9),
            "/mirror.bin" | "/split-mirror.bin" => (LEN, "ETag: \"m1\"", true, 7),
            "/mirror-diff.bin" => (LEN, "ETag: \"m2\"", true, 9),
            "/mirror-bare.bin" => (LEN, "", true, 7),
            "/bare-bytes.bin" => (LEN, "", true, BARE_FILL.load(std::sync::atomic::Ordering::SeqCst)),
            "/bare-total.bin" => (BARE_LEN.load(std::sync::atomic::Ordering::SeqCst), "", true, 7),
            "/mirror-stuck.bin" => (LEN, "ETag: \"m3\"", false, 7),
            _ => (LEN, "ETag: \"v1\"", true, 7),
        };
        let tag_line = if tag.is_empty() { String::new() } else { format!("{tag}\r\n") };
        // `bytes=S-E` or `bytes=S-`, as asked; a transfer from 0 sends no Range and gets the whole file.
        let asked = range.as_deref().and_then(|r| r.strip_prefix("bytes=")).and_then(|r| {
            let (a, b) = r.split_once('-')?;
            let start: usize = a.parse().ok()?;
            let end: usize = if b.is_empty() { len - 1 } else { b.parse::<usize>().ok()?.min(len - 1) };
            Some((start, end))
        });
        let (head, n) = match asked {
            Some((a, b)) if ranges && a <= b => (
                format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{len}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\n{tag_line}Connection: close\r\n\r\n", b - a + 1),
                b - a + 1,
            ),
            _ => (
                format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nContent-Type: application/octet-stream\r\n{tag_line}Connection: close\r\n\r\n"),
                len,
            ),
        };
        sock.write_all(head.as_bytes()).await?;
        let _ = sock.write_all(&vec![fill; n]).await;
        sock.shutdown().await
    }

    async fn serve() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let _ = answer(sock).await;
                });
            }
        });
        port
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("maglev-dl-relink-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A download of `/old.bin` with 1000 of its 4000 bytes on disk.
    fn put(d: &Arc<Downloads>, dir: &Path, port: u16, state: State) {
        std::fs::write(part_path(dir, "a.bin"), vec![7u8; 1000]).unwrap();
        let rec = DlRecord {
            id: "dl_a".into(),
            url: format!("http://127.0.0.1:{port}/old.bin"),
            name: "a.bin".into(),
            folder: dir.to_string_lossy().into_owned(),
            state,
            paused_tag: matches!(state, State::Paused(_)).then(|| "user".to_string()),
            size: Some(LEN as u64),
            validator: Some("\"v1\"".into()),
            resumable: true,
            held: 1000,
            ..DlRecord::default()
        };
        let mut inner = d.inner.lock();
        inner.live.insert("dl_a".into(), Live::default());
        inner.records.insert("dl_a".into(), rec);
    }

    fn rec(d: &Arc<Downloads>) -> DlRecord {
        d.inner.lock().records.get("dl_a").cloned().unwrap()
    }

    fn build(dir: &Path, blocked: &[&str]) -> Arc<Downloads> {
        let tags = blocked.iter().map(|t| t.to_string()).collect();
        Downloads::build(tokio::runtime::Handle::current(), None, dir, dir, None, tags)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_paused_download_takes_a_link_to_the_same_file_and_stays_paused_with_its_bytes() {
        let (dir, port) = (tmp("same"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let opts = r#"{"headers":{"Cookie":"sid=1","Referer":"https://page.test/p"},"page_url":"https://page.test/p"}"#;
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/same.bin"), opts).await.unwrap();
        let r = rec(&d);
        assert_eq!(r.state, State::Paused(PauseReason::User));
        assert!(r.url.ends_with("/same.bin"), "{}", r.url);
        assert_eq!(r.held, 1000);
        assert_eq!(r.validator.as_deref(), Some("\"v1\""));
        assert_eq!(r.page_url.as_deref(), Some("https://page.test/p"));
        assert!(r.needs_login, "a cookie is only in memory, so a restart asks for a link again");
        assert_eq!(std::fs::metadata(part_path(&dir, "a.bin")).unwrap().len(), 1000);
        // The browser's headers go with the link.
        let live_cookie = d.inner.lock().live.get("dl_a").and_then(|l| l.cookie.clone());
        assert_eq!(live_cookie.as_deref(), Some("sid=1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn another_file_leaves_a_paused_download_as_it_was() {
        let (dir, port) = (tmp("other"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        assert_eq!(e.message, FILE_CHANGED_MSG);
        let r = rec(&d);
        assert_eq!(r.state, State::Paused(PauseReason::User));
        assert!(r.url.ends_with("/old.bin"));
        assert_eq!(r.held, 1000);
        assert!(r.error.is_none());
        assert_eq!(std::fs::metadata(part_path(&dir, "a.bin")).unwrap().len(), 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_that_cannot_continue_is_refused_like_another_file() {
        let (dir, port) = (tmp("stuck"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/stuck.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        assert_eq!(e.message, CANT_CONTINUE_MSG);
        let r = rec(&d);
        assert!(r.url.ends_with("/old.bin"));
        assert_eq!(r.held, 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn wait_for(d: &Arc<Downloads>, want: State) -> DlRecord {
        let t0 = Instant::now();
        loop {
            let r = rec(d);
            if r.state == want {
                return r;
            }
            assert!(t0.elapsed() < Duration::from_secs(30), "timed out in {:?}", r.state);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_over_under_a_rule_drops_the_old_file_and_probes_when_the_rule_clears() {
        let (dir, port) = (tmp("restart"), serve().await);
        // The battery rule holds it, so the start over ends paused for that rule and nothing is fetched yet.
        let d = build(&dir, &["battery"]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), r#"{"restart":true}"#).await.unwrap();
        let r = rec(&d);
        assert_eq!(r.state, State::Paused(PauseReason::Battery));
        assert_eq!(r.paused_tag.as_deref(), Some("battery"));
        assert!(r.url.ends_with("/other.bin"));
        assert_eq!(r.held, 0);
        // The new file's facts, and no name: the transfer probes before it writes.
        assert_eq!(r.size, Some((LEN + 7) as u64));
        assert_eq!(r.validator.as_deref(), Some("\"v2\""));
        assert!(r.resumable);
        assert_eq!(r.name, "");
        assert!(!part_path(&dir, "a.bin").exists());
        // The rule clears: it probes, takes the new file's name, and downloads it whole.
        d.set_blocked(&[]);
        let r = wait_for(&d, State::Finished).await;
        assert_eq!(r.name, "other.bin");
        assert_eq!(std::fs::metadata(dir.join("other.bin")).unwrap().len(), (LEN + 7) as u64);
        assert!(!dir.join("a.bin").exists(), "the new file must not take the old file's name");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_over_runs_the_new_file_under_its_own_name() {
        let (dir, port) = (tmp("restart-run"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), r#"{"restart":true}"#).await.unwrap();
        let r = wait_for(&d, State::Finished).await;
        assert_eq!(r.name, "other.bin");
        assert_eq!(std::fs::metadata(dir.join("other.bin")).unwrap().len(), (LEN + 7) as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_over_keeps_a_name_the_user_typed() {
        let (dir, port) = (tmp("restart-typed"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.inner.lock().records.get_mut("dl_a").unwrap().requested_name = Some("mine.bin".into());
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), r#"{"restart":true}"#).await.unwrap();
        let r = wait_for(&d, State::Finished).await;
        assert_eq!(r.name, "mine.bin");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The race the one-lock commit closes: the download left its pause after the link was checked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_over_on_a_download_resumed_meanwhile_changes_nothing() {
        let (dir, port) = (tmp("restart-race"), serve().await);
        let d = build(&dir, &["battery"]);
        put(&d, &dir, port, State::Queued);
        let url = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/other.bin")).unwrap();
        let opts = DownloadOptions::default();
        let bind = NewLinkBind { clean: &url, final_url: url.as_str(), auth: None, opts: &opts, allow_lan: false, pinned: vec![] };
        let info = ProbeInfo { size: Some((LEN + 7) as u64), validator: Some("\"v2\"".into()), resumable: true, probe_was_206: true };
        let reply = ProbeReply { info, ranges_ok: true, name: "other.bin".into(), final_url: url.to_string(), content_type: None };
        let e = d.start_over("dl_a", &bind, &reply).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidState);
        let r = rec(&d);
        assert_eq!(r.state, State::Queued);
        assert!(r.url.ends_with("/old.bin"));
        assert_eq!(r.held, 1000);
        assert_eq!(r.name, "a.bin");
        assert!(part_path(&dir, "a.bin").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_record_that_never_knew_its_size_or_etag_does_not_keep_its_bytes_on_a_new_link() {
        let (dir, port) = (tmp("unknown"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.update("dl_a", |r, _| {
            r.size = None;
            r.validator = None;
        });
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        assert_eq!(e.message, CANT_CONTINUE_MSG);
        assert!(rec(&d).url.ends_with("/old.bin"));
        // A size alone is no proof by itself: another file of that size is a different file.
        d.update("dl_a", |r, _| r.size = Some(LEN as u64));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/mirror-diff.bin"), "").await.unwrap_err();
        assert_eq!(e.message, FILE_CHANGED_MSG);
        assert!(rec(&d).url.ends_with("/old.bin"));
        // With no bytes there is nothing to keep: it takes the link and the file's facts from it.
        d.update("dl_a", |r, _| {
            r.held = 0;
            r.size = None;
        });
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), "").await.unwrap();
        let r = rec(&d);
        assert!(r.url.ends_with("/other.bin"));
        assert_eq!(r.size, Some((LEN + 7) as u64));
        assert_eq!(r.validator.as_deref(), Some("\"v2\""));
        assert_eq!(r.state, State::Paused(PauseReason::User));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mirror_with_a_weak_etag_matches_on_last_modified() {
        let (dir, port) = (tmp("lm"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.update("dl_a", |r, _| r.validator = Some("Wed, 01 Jan 2025 00:00:00 GMT".into()));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/lm-other.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        assert_eq!(e.message, FILE_CHANGED_MSG);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/lm.bin"), "").await.unwrap();
        let r = rec(&d);
        assert!(r.url.ends_with("/lm.bin"));
        assert_eq!(r.held, 1000);
        assert!(r.resumable);
        assert!(r.parts_ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Range headers the server saw for one path.
    fn ranges_of(path: &str) -> Vec<String> {
        RANGES.lock().unwrap().iter().filter(|(p, _)| p == path).map(|(_, r)| r.clone()).collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mirror_with_another_etag_and_the_same_bytes_keeps_its_progress() {
        let (dir, port) = (tmp("mirror"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/mirror.bin"), "").await.unwrap();
        let r = rec(&d);
        assert_eq!(r.state, State::Paused(PauseReason::User));
        assert!(r.url.ends_with("/mirror.bin"), "{}", r.url);
        assert_eq!(r.held, 1000, "the bytes so far stay");
        assert_eq!(r.validator.as_deref(), Some("\"m1\""));
        assert!(r.resumable);
        assert_eq!(std::fs::metadata(part_path(&dir, "a.bin")).unwrap().len(), 1000);
        // The resume record carries the new validator, so the transfer continues from the held bytes.
        let sc = Sidecar::load(&sidecar_path(&dir, "a.bin")).unwrap();
        assert_eq!(sc.validator.as_deref(), Some("\"m1\""));
        assert_eq!(sc.resume_offset(), 1000);
        // 1000 bytes on disk: one slice of the 1000 bytes (plus the probe's own 0-0).
        let asked = ranges_of("/mirror.bin");
        assert!(asked.contains(&"bytes=0-999".to_string()), "{asked:?}");
        assert!(asked.iter().all(|r| r == "bytes=0-0" || r == "bytes=0-999"), "{asked:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_same_size_with_other_bytes_is_a_different_file_and_asks() {
        let (dir, port) = (tmp("mirror-diff"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/mirror-diff.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        assert_eq!(e.message, FILE_CHANGED_MSG);
        let r = rec(&d);
        assert_eq!(r.state, State::Paused(PauseReason::User));
        assert!(r.url.ends_with("/old.bin"));
        assert_eq!(r.held, 1000);
        assert_eq!(r.validator.as_deref(), Some("\"v1\""));
        assert_eq!(std::fs::metadata(part_path(&dir, "a.bin")).unwrap().len(), 1000);
        assert!(!sidecar_path(&dir, "a.bin").exists(), "nothing is recorded for a link that was refused");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_record_with_no_etag_keeps_its_bytes_when_the_new_link_has_the_same_ones() {
        let (dir, port) = (tmp("bare-record"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.update("dl_a", |r, _| r.validator = None);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/mirror.bin"), "").await.unwrap();
        let r = rec(&d);
        assert!(r.url.ends_with("/mirror.bin"));
        assert_eq!(r.held, 1000);
        assert_eq!(r.validator.as_deref(), Some("\"m1\""));
        assert_eq!(Sidecar::load(&sidecar_path(&dir, "a.bin")).unwrap().resume_offset(), 1000);
        // The same record against other bytes still asks.
        let (dir2, port2) = (tmp("bare-record-diff"), serve().await);
        let d2 = build(&dir2, &[]);
        put(&d2, &dir2, port2, State::Paused(PauseReason::User));
        d2.update("dl_a", |r, _| r.validator = None);
        let e = d2.refresh_url("dl_a", &format!("http://127.0.0.1:{port2}/mirror-diff.bin"), "").await.unwrap_err();
        assert_eq!(e.message, FILE_CHANGED_MSG);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_link_with_no_etag_or_date_keeps_its_progress_when_the_bytes_match_and_resumes_with_a_plain_range() {
        let (dir, port) = (tmp("bare"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/mirror-bare.bin"), "").await.unwrap();
        let r = rec(&d);
        assert_eq!(r.state, State::Paused(PauseReason::User));
        assert!(r.url.ends_with("/mirror-bare.bin"));
        assert_eq!(r.held, 1000);
        assert_eq!(r.validator, None);
        assert!(r.resumable, "the bytes vouch for the link, so it continues from them");
        // The record on disk has no validator either, which is what lets a resume trust it.
        let sc = Sidecar::load(&sidecar_path(&dir, "a.bin")).unwrap();
        assert_eq!(sc.validator, None);
        assert_eq!(sc.resume_offset(), 1000);
        // Resume: the transfer continues from byte 1000 and finishes the same file.
        d.resume("dl_a").unwrap();
        wait_for(&d, State::Finished).await;
        let bytes = std::fs::read(final_path(&dir, "a.bin")).unwrap();
        assert_eq!(bytes.len(), LEN);
        assert!(bytes.iter().all(|b| *b == 7));
        let asked = ranges_of("/mirror-bare.bin");
        assert!(asked.contains(&"bytes=1000-".to_string()), "{asked:?}");
        assert!(!IF_RANGES.lock().unwrap().iter().any(|p| p == "/mirror-bare.bin"), "no validator, no If-Range");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_link_with_no_etag_whose_bytes_change_before_a_later_resume_asks_and_writes_nothing() {
        let (dir, port) = (tmp("bare-bytes"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/bare-bytes.bin"), "").await.unwrap();
        assert_eq!(rec(&d).held, 1000);
        // The server's file changes (same size) after the link was accepted.
        BARE_FILL.store(9, std::sync::atomic::Ordering::SeqCst);
        d.resume("dl_a").unwrap();
        let r = wait_for(&d, State::Error(DlError::FileChanged)).await;
        assert_eq!(r.held, 1000);
        // The old bytes are as they were and nothing of the changed file is after them.
        let part = std::fs::read(part_path(&dir, "a.bin")).unwrap();
        assert_eq!(part.len(), 1000);
        assert!(part.iter().all(|b| *b == 7), "no mixed bytes");
        assert!(!ranges_of("/bare-bytes.bin").contains(&"bytes=1000-".to_string()), "the file was never asked to continue");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_link_with_no_etag_whose_total_size_changes_before_a_later_resume_asks() {
        let (dir, port) = (tmp("bare-total"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/bare-total.bin"), "").await.unwrap();
        assert_eq!(rec(&d).held, 1000);
        // The same first bytes, but the file is longer now.
        BARE_LEN.store(LEN + 500, std::sync::atomic::Ordering::SeqCst);
        d.resume("dl_a").unwrap();
        wait_for(&d, State::Error(DlError::FileChanged)).await;
        let part = std::fs::read(part_path(&dir, "a.bin")).unwrap();
        assert_eq!(part.len(), 1000);
        assert!(!ranges_of("/bare-total.bin").contains(&"bytes=1000-".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_link_that_cannot_serve_ranges_cannot_continue_and_is_not_compared() {
        let (dir, port) = (tmp("mirror-stuck"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/mirror-stuck.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        assert_eq!(e.message, CANT_CONTINUE_MSG);
        let r = rec(&d);
        assert!(r.url.ends_with("/old.bin"));
        assert_eq!(r.held, 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_different_size_is_a_different_file_and_nothing_is_compared() {
        let (dir, port) = (tmp("size"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), "").await.unwrap_err();
        assert_eq!(e.message, FILE_CHANGED_MSG);
        assert!(ranges_of("/other.bin").iter().all(|r| r == "bytes=0-0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_split_download_compares_only_the_bytes_that_are_written() {
        let (dir, port) = (tmp("split"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        // Four parts of 1000 bytes: part 0 is done, part 1 has written nothing, part 2 has 500 bytes, part 3
        // nothing. The unwritten stretches hold junk, which must never be compared.
        let mut file = vec![1u8; LEN];
        file[..1000].fill(7);
        file[2000..2500].fill(7);
        std::fs::write(part_path(&dir, "a.bin"), &file).unwrap();
        let segs = vec![
            Segment { start: 0, end: 999, pos: 1000 },
            Segment { start: 1000, end: 1999, pos: 1000 },
            Segment { start: 2000, end: 2999, pos: 2500 },
            Segment { start: 3000, end: 3999, pos: 3000 },
        ];
        let mut sc = Sidecar::new("http://127.0.0.1/old.bin", "a.bin", Some(LEN as u64), Some("\"v1\"".into()));
        sc.segments = segs.clone();
        sc.save(&sidecar_path(&dir, "a.bin")).unwrap();
        d.update("dl_a", |r, _| r.held = 1500);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/split-mirror.bin"), "").await.unwrap();
        let r = rec(&d);
        assert!(r.url.ends_with("/split-mirror.bin"));
        assert_eq!(r.held, 1500);
        let asked = ranges_of("/split-mirror.bin");
        let fetched: Vec<(u64, u64)> = asked
            .iter()
            .filter(|r| r.as_str() != "bytes=0-0")
            .map(|r| {
                let (a, b) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                (a.parse().unwrap(), b.parse::<u64>().unwrap() + 1)
            })
            .collect();
        assert!(!fetched.is_empty());
        for f in &fetched {
            assert!(
                f.1 <= 1000 || (f.0 >= 2000 && f.1 <= 2500),
                "asked for {f:?}, which holds bytes that are not written yet"
            );
        }
        // The split layout and the new validator are what a resume finds.
        let side = Sidecar::load(&sidecar_path(&dir, "a.bin")).unwrap();
        assert_eq!(side.validator.as_deref(), Some("\"m1\""));
        assert_eq!(side.segments, segs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bytes_that_changed_while_the_link_was_compared_refuse_the_swap() {
        let (dir, port) = (tmp("moved"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        let info = ProbeInfo { size: Some(LEN as u64), validator: Some("\"m1\"".into()), resumable: true, probe_was_206: true };
        let plan = {
            let g = d.inner.lock();
            let (rec, live) = (g.records.get("dl_a").unwrap(), g.live.get("dl_a").unwrap());
            OverlapPlan::take(rec, live, &info).unwrap()
        };
        assert!(plan.still_holds(&rec(&d)));
        d.update("dl_a", |r, _| r.held = 1200);
        assert!(!plan.still_holds(&rec(&d)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_the_user_allowed_stays_allowed_for_a_new_link_to_it() {
        let (dir, port) = (tmp("lan"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.update("dl_a", |r, _| r.allow_lan = true);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/same.bin"), "").await.unwrap();
        assert!(rec(&d).allow_lan, "the same host keeps the permission");
        // Another host was never allowed: the permission does not travel there.
        d.refresh_url("dl_a", &format!("http://localhost:{port}/same.bin"), "").await.unwrap();
        assert!(!rec(&d).allow_lan);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_over_is_only_for_a_paused_download() {
        let (dir, port) = (tmp("restart-nl"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::NeedsLink);
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), r#"{"restart":true}"#).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidState);
        assert_eq!(rec(&d).state, State::NeedsLink);
        assert_eq!(rec(&d).held, 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn needs_link_works_as_before() {
        // Another file: FILE_CHANGED, the bytes kept for Restart.
        let (dir, port) = (tmp("nl-other"), serve().await);
        let d = build(&dir, &["battery"]);
        put(&d, &dir, port, State::NeedsLink);
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/other.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::FileChanged);
        let r = rec(&d);
        assert_eq!(r.state, State::Error(DlError::FileChanged));
        assert_eq!(r.held, 1000);
        // The same file: back in the queue (the battery rule then holds it).
        put(&d, &dir, port, State::NeedsLink);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/same.bin"), "").await.unwrap();
        let r = rec(&d);
        assert!(matches!(r.state, State::Queued | State::Paused(_)), "{:?}", r.state);
        assert!(r.url.ends_with("/same.bin"));
        assert_eq!(r.held, 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_running_download_is_refused_untouched() {
        let (dir, port) = (tmp("running"), serve().await);
        let d = build(&dir, &[]);
        for s in [State::Queued, State::Downloading, State::Finished, State::Error(DlError::Network)] {
            put(&d, &dir, port, s);
            let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/same.bin"), "").await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidState);
            assert!(rec(&d).url.ends_with("/old.bin"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_paused_stream_does_not_take_a_new_link() {
        let (dir, port) = (tmp("stream"), serve().await);
        let d = build(&dir, &[]);
        put(&d, &dir, port, State::Paused(PauseReason::User));
        d.inner.lock().records.get_mut("dl_a").unwrap().stream = Some(StreamRec {
            kind: StreamKind::Hls,
            variant_id: "v".into(),
            audio_id: None,
            segments_done: 1,
            segments_total: 4,
            chunks: 6,
        });
        let e = d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/same.bin"), "").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidState);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod spread_tests {
    //! A link with no ETag or date vouches for its bytes only through slices of itself. These tests use a file big
    //! enough for the slices to be spread out, and a server that changes one spot of it on demand: a change in the
    //! middle is caught when the download resumes, a change after the last resume is caught when it finishes, and
    //! a split layout survives a link with no ETag.
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const NONE: usize = usize::MAX;

    /// The server's file: `total` bytes of a pattern, 100 of them flipped from `change_at` on. When a request asks
    /// for a range that starts at `flip_on_start`, the change is switched on for the requests after it.
    struct Server {
        total: usize,
        change_at: AtomicUsize,
        flip_on_start: AtomicUsize,
        flip_to: usize,
        asked: std::sync::Mutex<Vec<String>>,
    }

    fn byte(pos: usize) -> u8 {
        ((pos * 31 + pos / 251) % 253) as u8
    }

    fn content(from: usize, to: usize, change_at: usize) -> Vec<u8> {
        (from..to).map(|p| if p >= change_at && p < change_at + 100 { !byte(p) } else { byte(p) }).collect()
    }

    async fn answer(mut sock: TcpStream, srv: Arc<Server>) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        loop {
            let n = sock.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        let range = text
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("range:"))
            .and_then(|l| l.split_once(':').map(|x| x.1.trim().to_string()));
        let total = srv.total;
        let asked = range.as_deref().and_then(|r| r.strip_prefix("bytes=")).and_then(|r| {
            let (a, b) = r.split_once('-')?;
            let start: usize = a.parse().ok()?;
            let end: usize = if b.is_empty() { total - 1 } else { b.parse::<usize>().ok()?.min(total - 1) };
            Some((start, end))
        });
        if let Some(r) = &range {
            srv.asked.lock().unwrap().push(r.clone());
        }
        // This answer is made from the file as it is now; the change shows from the next request on.
        let change_at = srv.change_at.load(SeqCst);
        if let Some((a, _)) = asked {
            if a == srv.flip_on_start.load(SeqCst) {
                srv.change_at.store(srv.flip_to, SeqCst);
            }
        }
        let (head, from, to) = match asked {
            Some((a, b)) if a <= b => (
                format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{total}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", b - a + 1),
                a,
                b + 1,
            ),
            _ => (
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"),
                0,
                total,
            ),
        };
        sock.write_all(head.as_bytes()).await?;
        let mut at = from;
        while at < to {
            let next = (at + 64 * 1024).min(to);
            if sock.write_all(&content(at, next, change_at)).await.is_err() {
                break;
            }
            at = next;
        }
        sock.shutdown().await
    }

    async fn serve(total: usize, flip_on_start: usize, flip_to: usize) -> (u16, Arc<Server>) {
        let srv = Arc::new(Server {
            total,
            change_at: AtomicUsize::new(NONE),
            flip_on_start: AtomicUsize::new(flip_on_start),
            flip_to,
            asked: std::sync::Mutex::new(Vec::new()),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let s = srv.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                let s = s.clone();
                tokio::spawn(async move {
                    let _ = answer(sock, s).await;
                });
            }
        });
        (port, srv)
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("maglev-dl-spread-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn build(dir: &Path) -> Arc<Downloads> {
        Downloads::build(tokio::runtime::Handle::current(), None, dir, dir, None, Vec::new())
    }

    fn rec(d: &Arc<Downloads>) -> DlRecord {
        d.inner.lock().records.get("dl_a").cloned().unwrap()
    }

    async fn wait_for(d: &Arc<Downloads>, want: State) -> DlRecord {
        let t0 = Instant::now();
        loop {
            let r = rec(d);
            if r.state == want {
                return r;
            }
            assert!(t0.elapsed() < Duration::from_secs(30), "timed out in {:?}", r.state);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// A paused download of the first `layout` ranges of a `total` byte file, written as the real file reads,
    /// under an ETag the server below does not send (a mirror on another host).
    fn put(d: &Arc<Downloads>, dir: &Path, total: usize, layout: &[Segment], segments: u32) {
        let f = File::create(part_path(dir, "a.bin")).unwrap();
        f.set_len(total as u64).unwrap();
        for s in layout {
            let hi = (s.pos.min(s.end + 1)) as usize;
            if hi > s.start as usize {
                write_all_at(&f, &content(s.start as usize, hi, NONE), s.start).unwrap();
            }
        }
        let mut sc = Sidecar::new("http://127.0.0.1/old.bin", "a.bin", Some(total as u64), Some("\"old\"".into()));
        sc.segments = layout.to_vec();
        sc.save(&sidecar_path(dir, "a.bin")).unwrap();
        let rec = DlRecord {
            id: "dl_a".into(),
            url: "http://127.0.0.1:9/old.bin".into(),
            name: "a.bin".into(),
            folder: dir.to_string_lossy().into_owned(),
            state: State::Paused(PauseReason::User),
            paused_tag: Some("user".to_string()),
            size: Some(total as u64),
            validator: Some("\"old\"".into()),
            resumable: true,
            parts_ok: true,
            segments,
            held: crate::http_dl::sidecar::held_of(layout),
            ..DlRecord::default()
        };
        let mut inner = d.inner.lock();
        inner.live.insert("dl_a".into(), Live::default());
        inner.records.insert("dl_a".into(), rec);
    }

    fn one(total: usize, pos: u64) -> Vec<Segment> {
        vec![Segment { start: 0, end: total as u64 - 1, pos }]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_change_in_the_middle_of_the_held_bytes_is_caught_when_the_download_resumes() {
        let total = 1_000_000;
        let (dir, (port, srv)) = (tmp("middle"), serve(total, NONE, NONE).await);
        let d = build(&dir);
        put(&d, &dir, total, &one(total, 500_000), 1);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/bare.bin"), "").await.unwrap();
        let r = rec(&d);
        assert_eq!(r.validator, None);
        assert_eq!(r.held, 500_000);
        // The file changes in the middle of what is held, far from the last 64 KiB the old check read.
        srv.change_at.store(270_000, SeqCst);
        d.resume("dl_a").unwrap();
        let r = wait_for(&d, State::Error(DlError::FileChanged)).await;
        assert_eq!(r.held, 500_000);
        let part = std::fs::read(part_path(&dir, "a.bin")).unwrap();
        assert_eq!(&part[..500_000], &content(0, 500_000, NONE)[..], "the held bytes are untouched");
        assert!(
            !srv.asked.lock().unwrap().contains(&"bytes=500000-".to_string()),
            "nothing of the changed file was asked for"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_change_after_the_last_resume_is_caught_when_the_download_finishes() {
        let total = 1_000_000;
        // The change switches on when the continuing request arrives, so the resume check saw the old file.
        let (dir, (port, srv)) = (tmp("finish"), serve(total, 500_000, 233_700).await);
        let d = build(&dir);
        put(&d, &dir, total, &one(total, 500_000), 1);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/bare.bin"), "").await.unwrap();
        d.resume("dl_a").unwrap();
        let r = wait_for(&d, State::Error(DlError::ChangedWhileDownloading)).await;
        assert_eq!(r.error.as_ref().map(|e| e.code.as_str()), Some("CHANGED_WHILE_DOWNLOADING"));
        assert!(!final_path(&dir, "a.bin").exists(), "a file that changed meanwhile is never reported as done");
        assert!(part_path(&dir, "a.bin").exists(), "the file is kept until the user downloads again");
        assert!(srv.asked.lock().unwrap().contains(&"bytes=500000-".to_string()));
        // Download again starts from zero.
        d.retry("dl_a").unwrap();
        assert_eq!(rec(&d).held, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unchanged_link_with_no_etag_still_finishes() {
        let total = 1_000_000;
        let (dir, (port, _srv)) = (tmp("same"), serve(total, NONE, NONE).await);
        let d = build(&dir);
        put(&d, &dir, total, &one(total, 500_000), 1);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/bare.bin"), "").await.unwrap();
        d.resume("dl_a").unwrap();
        wait_for(&d, State::Finished).await;
        assert_eq!(std::fs::read(final_path(&dir, "a.bin")).unwrap(), content(0, total, NONE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_split_download_keeps_every_complete_segment_on_a_link_with_no_etag() {
        let total = 9 * 1024 * 1024;
        let (dir, (port, _srv)) = (tmp("split"), serve(total, NONE, NONE).await);
        let d = build(&dir);
        let q = total as u64 / 4;
        // Four parts: the first complete, the second half done, the third untouched, the fourth a quarter done.
        let layout = vec![
            Segment { start: 0, end: q - 1, pos: q },
            Segment { start: q, end: 2 * q - 1, pos: q + q / 2 },
            Segment { start: 2 * q, end: 3 * q - 1, pos: 2 * q },
            Segment { start: 3 * q, end: total as u64 - 1, pos: 3 * q + q / 4 },
        ];
        put(&d, &dir, total, &layout, 4);
        d.refresh_url("dl_a", &format!("http://127.0.0.1:{port}/bare.bin"), "").await.unwrap();
        let r = rec(&d);
        assert_eq!(r.validator, None);
        let sc = Sidecar::load(&sidecar_path(&dir, "a.bin")).unwrap();
        assert_eq!(sc.segments, layout, "the saved record holds every segment, not only the first run");
        // The parts run goes on from the same offsets: nothing that was complete is cut back to the prefix.
        match d.choose_parts("dl_a") {
            Parts::Split { segs, fresh } => {
                assert!(!fresh);
                assert_eq!(segs, layout);
            }
            Parts::Single => panic!("the split layout was thrown away"),
        }
        assert_eq!(Sidecar::load(&sidecar_path(&dir, "a.bin")).unwrap().segments, layout);
        // And it finishes the real file, every byte in place.
        d.resume("dl_a").unwrap();
        wait_for(&d, State::Finished).await;
        assert_eq!(std::fs::read(final_path(&dir, "a.bin")).unwrap(), content(0, total, NONE));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod sort_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("maglev-dl-sort-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    async fn serve_bytes(
        body: &'static [u8],
        content_disposition: Option<&'static str>,
        content_type: &'static str,
    ) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let cd_hdr = content_disposition
                        .map(|v| format!("Content-Disposition: {v}\r\n"))
                        .unwrap_or_default();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\n{cd_hdr}Connection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    if !String::from_utf8_lossy(&buf).starts_with("HEAD ") {
                        let _ = sock.write_all(body).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });
        port
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sort_by_type_applies_custom_names_defers_probe_and_falls_back() {
        let dir = tmp_dir("all");
        let dl = Downloads::build(tokio::runtime::Handle::current(), None, &dir, &dir, None, Vec::new());

        let mut cfg = crate::config::SortByTypeConfig::default();
        cfg.enabled = true;
        cfg.folders.videos = "Films".into();
        cfg.folders.music = "Tunes".into();
        dl.set_sort_config(cfg);

        // 1. Sort decision and folder creation wait until probe/first byte (paused add creates no folder yet).
        let a1 = dl
            .add("http://127.0.0.1:9/x", r#"{"paused":true,"name":"clip.mp4"}"#)
            .unwrap();
        let r1 = dl.inner.lock().records.get(&a1.id).cloned().unwrap();
        assert_eq!(PathBuf::from(&r1.folder), dir);
        assert!(r1.sort_pending);
        assert_eq!(r1.sorted_into, None);
        assert!(!r1.sort_fallback);
        assert!(!dir.join("Films").exists());
        dl.finalize_pending_sort(&a1.id, "clip.mp4", None).unwrap();
        let r1_done = dl.inner.lock().records.get(&a1.id).cloned().unwrap();
        assert_eq!(PathBuf::from(&r1_done.folder), dir.join("Films"));
        assert_eq!(r1_done.sorted_into.as_deref(), Some("Films"));
        assert!(!r1_done.sort_fallback);
        assert!(!r1_done.sort_pending);

        // 2. Explicit sort=false keeps the root folder.
        let a2 = dl
            .add("http://127.0.0.1:9/y", r#"{"paused":true,"name":"clip2.mp4","sort":false}"#)
            .unwrap();
        let r2 = dl.inner.lock().records.get(&a2.id).cloned().unwrap();
        assert_eq!(PathBuf::from(&r2.folder), dir);
        assert_eq!(r2.sorted_into, None);
        assert!(!r2.sort_fallback);

        // 3. Deferred probe classifies from Content-Type / Content-Disposition before writing bytes.
        let port = serve_bytes(b"hello-audio", Some("attachment; filename=\"track.mp3\""), "audio/mpeg").await;
        let a3 = dl
            .add(&format!("http://127.0.0.1:{port}/download?id=7"), "{}")
            .unwrap();
        let mut finished = None;
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if let Some(rec) = dl.inner.lock().records.get(&a3.id).cloned() {
                if rec.state == State::Finished {
                    finished = Some(rec);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let r3 = finished.expect("deferred sort download finished");
        assert_eq!(PathBuf::from(&r3.folder), dir.join("Tunes"));
        assert_eq!(r3.sorted_into.as_deref(), Some("Tunes"));
        assert!(!r3.sort_fallback);
        assert!(final_path(&dir.join("Tunes"), "track.mp3").is_file());

        // 4. Unwritable type folder falls back cleanly when probe/first-byte resolves it (never at Add).
        std::fs::write(dir.join("Documents"), b"blocker").unwrap();
        let a4 = dl
            .add("http://127.0.0.1:9/z", r#"{"paused":true,"name":"book.pdf"}"#)
            .unwrap();
        let r4_pre = dl.inner.lock().records.get(&a4.id).cloned().unwrap();
        assert!(r4_pre.sort_pending);
        assert!(!r4_pre.sort_fallback);
        dl.finalize_pending_sort(&a4.id, "book.pdf", None).unwrap();
        let r4 = dl.inner.lock().records.get(&a4.id).cloned().unwrap();
        assert_eq!(PathBuf::from(&r4.folder), dir);
        assert_eq!(r4.sorted_into.as_deref(), Some("Documents"));
        assert!(r4.sort_fallback);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

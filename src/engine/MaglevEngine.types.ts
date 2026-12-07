export type TorrentState =
  | 'INITIALIZING'
  | 'QUEUED'
  | 'DOWNLOADING'
  | 'SEEDING'
  | 'PAUSED'
  | 'CHECKING'
  | 'ERROR'
  | 'COMPLETED'
  | 'MOVING';

import type { DownloadFolder, SortByTypeFolders, SortCategoryId } from './MaglevSettings.types.ts';

export * from './MaglevSettings.types.ts';

/**
 * Why a torrent is stopped by its own condition. While set the engine keeps
 * the torrent paused; `paused_by` carries the same tag unless the user paused it first.
 */
export type HealthTag = 'files_missing' | 'files_foreign' | 'files_changed' | 'storage_full' | 'storage_unavailable' | 'no_peers';

export const HEALTH_TAGS: readonly HealthTag[] = [
  'files_missing',
  'files_foreign',
  'files_changed',
  'storage_full',
  'storage_unavailable',
  'no_peers',
];

/** Reserved: user, seed_limit. Any other value is a governance tag from Kotlin or a health tag. */
export type PausedBy =
  | 'user'
  | 'wifi_only'
  | 'battery'
  | 'charging_only'
  | 'seed_limit'
  | 'fgs_timeout'
  | 'schedule'
  /** Connected but not validated (captive portal). */
  | 'network_unvalidated'
  /** `network.vpnOnly` is on and no VPN is connected. */
  | 'vpn_required'
  /** Finished torrent on a metered link while `network.seedOnMobileData` is off. */
  | 'seed_metered'
  | HealthTag;

export interface TorrentTelemetry {
  id: string;
  finished?: boolean;
  name: string;
  state: TorrentState;
  downloadSpeedBytes: number;
  uploadSpeedBytes: number;
  progressPercent: number;
  downloadedBytes: number;
  uploadedBytes: number;
  totalSizeBytes: number;
  etaSeconds: number;
  peersConnected: number;
  /** Peer addresses found so far, or null when nothing measured it. Never a made-up 0. */
  peersTotal: number | null;
  /** Connected peers that have the whole torrent, or null when the engine did not say. */
  seedsConnected: number | null;
  ratio: number;
  sequential?: boolean;
  seedDurationSeconds?: number;
  pausedBy?: PausedBy | null;
  /** "Resume anyway" is active, so the Wi-Fi, battery, charging, schedule and seeding rules do not pause it. */
  allowedAnyway?: boolean;
  error?: { code: string; message: string } | null;
  outputFolder?: string;
  addedAt?: number;
  /** Per-torrent limits in bytes per second. 0 or undefined = no limit. */
  downLimitBps?: number;
  upLimitBps?: number;
  /** 0 to 1 while MOVING, otherwise null or undefined. */
  moveProgress?: number | null;
  /** Null or undefined when the torrent is healthy. */
  health?: HealthTag | null;
  /** Sum of the included, non-padding file lengths. */
  includedBytes?: number;
  /** Name of the largest included file, null until the metadata is known. Picks the card's file icon. */
  mainFile?: string | null;
  /** Downloaded bytes of every file, skipped ones too. Absent from an older engine. */
  heldBytes?: number;
  /** Web seeds configured for the torrent. */
  webSeeds?: number;
  /** Seconds a magnet has been looking for its metadata, null once it has it. */
  resolvingSecs?: number | null;
  /** Seconds spent downloading (not paused, queued, waiting, checking or seeding). 0 for items from before 0.26: show "—". */
  activeSecs?: number;
  /** Unix seconds when the item first finished. 0 until then. */
  finishedAt?: number;
  /** Payload bytes this engine downloaded for the item (not bytes already on disk). Average speed = sessionBytes / activeSecs. */
  sessionBytes?: number;
  /** Of the bytes moved (downloaded, plus uploaded for a torrent): on an unmetered link. */
  bytesWifi?: number;
  /** The same on a metered link. */
  bytesMobile?: number;
  /** Seconds a torrent with metadata has waited with no peer and no byte, null otherwise. */
  stalledSecs?: number | null;
  /** Type folder segment chosen for this torrent, or null when unsorted. */
  sortedInto?: string | null;
  /** True when Maglev fell back to the root download folder because the type folder wasn't writable. */
  sortFallback?: boolean;
}

export interface AggregatedTelemetry {
  totalDownloadSpeedBytes: number;
  totalUploadSpeedBytes: number;
  activeDownloads: number;
  activeUploads: number;
  torrents: TorrentTelemetry[];
}

export interface TrackerInfo {
  url: string;
  status: 'Working' | 'Announcing' | 'Error' | 'Paused';
  seeds: number;
  peers: number;
  lastError?: string;
}

export interface TorrentFileInfo {
  index: number;
  name: string;
  path: string;
  length: number;
  progress: number;
  priority: 0 | 1 | 2; // 0 = skip, 1 = normal, 2 = high
  streamReadyBytes?: number;
  tailReady?: boolean;
}

export interface TorrentDetailData extends TorrentTelemetry {
  savePath: string;
  piecesTotal: number;
  piecesVerified: number;
  files: TorrentFileInfo[];
  trackers: TrackerInfo[];
  streamUrl?: string;
}

export type PieceMatrix = Uint8Array; // 256 bytes (16x16)

// ---------------------------------------------------------------------------
// Native engine types, camelCase on the JS side.
// NativeConfig is the exception: it is passed to Rust as-is, so it keeps snake_case keys.
// ---------------------------------------------------------------------------

/** `UNSUPPORTED` is added by the bridge when no engine can answer. */
export type SubtitleErrorCode =
  | 'FILE_TOO_SMALL'
  | 'NOT_FOUND'
  | 'IO'
  | 'NAME_TAKEN'
  | 'REPLACE_DENIED'
  | 'VERIFY_FAILED'
  | 'CANT_WRITE'
  | 'NO_SPACE'
  | 'ARCHIVE_UNSAFE'
  | 'UNSUPPORTED';

export interface SubtitleError extends Error {
  code: SubtitleErrorCode;
}

/** An Error carrying a subtitle error code, the way a native rejection does. */
export function subtitleError(code: SubtitleErrorCode, message: string): SubtitleError {
  return Object.assign(new Error(message), { code }) as SubtitleError;
}

export interface SubtitleHashResult {
  /** 16 lowercase hex digits. */
  hash: string;
  /** File size in bytes. */
  bytes: number;
}

export interface SubtitleSaveResult {
  /** Path or document URI of the file that was written. */
  path: string;
}

export interface SubtitleZipEntry {
  name: string;
  base64: string;
}

/**
 * What a debrid service said no to, as Rust names it (`debrid/errors.rs`). A code this app does not know is read as
 * `DEBRID_UNKNOWN`. `DEBRID_UNAVAILABLE` is retried by itself.
 */
export type DebridCode =
  | 'DEBRID_SIGN_IN'
  | 'DEBRID_CONFIRM'
  | 'DEBRID_ACCOUNT_CLOSED'
  | 'DEBRID_PLAN'
  | 'DEBRID_PLAN_NO_APPS'
  | 'DEBRID_TOO_LARGE'
  | 'DEBRID_LIMIT'
  | 'DEBRID_QUOTA'
  | 'DEBRID_UNAVAILABLE'
  | 'DEBRID_FAILED'
  | 'DEBRID_REFUSED'
  | 'DEBRID_NETWORK_REFUSED'
  | 'DEBRID_GONE'
  | 'DEBRID_OTHER_ACCOUNT'
  | 'DEBRID_UNKNOWN';

export type EngineErrorCode =
  | DebridCode
  | 'INVALID_SOURCE'
  | 'DUPLICATE'
  | 'METADATA_TIMEOUT'
  | 'CANCELLED'
  | 'NETWORK'
  | 'NOT_FOUND'
  | 'DISK_FULL'
  | 'PERMISSION'
  | 'FILES_MISSING'
  | 'NOT_INITIALIZED'
  | 'ENGINE_UNAVAILABLE'
  | 'UNSUPPORTED'
  | 'INVALID_ARGUMENT'
  | 'INVALID_STATE'
  | 'NOT_READY'
  | 'INTERNAL'
  /** URL downloads. */
  | 'HTTP_STATUS'
  | 'AUTH_REQUIRED'
  /** A 403 with no sign-in details: the site refused the link. Never retried by itself. */
  | 'LINK_REFUSED'
  | 'LINK_EXPIRED'
  | 'FILE_CHANGED'
  /** A link with no ETag or date finished, and its bytes now differ from the ones downloaded. The part is kept. */
  | 'CHANGED_WHILE_DOWNLOADING'
  | 'NOT_A_FILE'
  | 'CHECKSUM_MISMATCH'
  /** Opening a finished download: no app can open it. */
  | 'LAN_ADDRESS'
  | 'NO_APP'
  /** The server stopped sending data and the retries ran out. */
  | 'STALLED'
  /** The folder or drive a download writes to is gone. */
  | 'STORAGE_UNAVAILABLE'
  /** The file is bigger than the folder's file system allows. */
  | 'FILE_TOO_LARGE'
  /** Saving a file into the chosen folder didn't finish (for example the .torrent export). Retry is safe. */
  | 'COPY_FAILED'
  /** A redirect pointed at a device on the local network. */
  | 'LOCAL_REDIRECT'
  /** The link is blocked by the user's own rules. */
  | 'BLOCKED'
  /** Saving HLS and DASH streams. */
  | 'STREAM_PROTECTED'
  | 'STREAM_LIVE'
  | 'STREAM_UNSUPPORTED'
  | 'MUX_FAILED'
  /** Video sites (prototype). */
  | 'SITE_NOT_SUPPORTED'
  | 'SITE_NEEDS_LOGIN'
  | 'SITE_NO_VIDEO'
  | 'SITE_FAILED'
  | 'VIDEO_SITES_UNAVAILABLE'
  /** Sign-in for video sites: what a read with your account can end on. */
  | 'SITE_SIGN_IN_REFUSED'
  | 'SITE_BLOCKED_WITH_SIGN_IN'
  | 'SITE_RATE_LIMITED'
  | 'SIGN_IN_PRIVATE'
  | 'SIGN_IN_BROWSER_UNSUPPORTED'
  | 'SIGN_IN_MISSING'
  | 'SIGN_IN_FILE_UNREADABLE'
  | 'SIGN_IN_UNAVAILABLE'
  | 'SIGN_IN_BAD_SITE'
  /** Importing a cookies file. */
  | 'COOKIES_FILE_UNREADABLE'
  | 'COOKIES_FILE_TOO_BIG'
  | 'COOKIES_FILE_JSON'
  | 'COOKIES_FILE_NOT_NETSCAPE'
  | 'COOKIES_FILE_EMPTY'
  /** The page has video, but none Maglev can save (TS decides this one). */
  | 'SITE_NO_FORMAT'
  /** The read failed while the yt-dlp that came with the app still runs: Update now. */
  | 'VIDEO_SITES_OUTDATED'
  /** Video-site reads (1.3). Messages and actions: `utils/videoSites.ts` (`VIDEO_SITE_MESSAGES`, `videoSiteErrorAction`). */
  | 'SITE_STREAM_ONLY'
  | 'SITE_PROTECTED'
  | 'SITE_UNAVAILABLE'
  | 'SITE_UPCOMING'
  | 'PLAYLIST_EMPTY'
  | 'READ_TIMEOUT'
  /** App updates: checks, downloads and installs. */
  | 'RATE_LIMITED'
  | 'MANAGED'
  | 'FOREIGN_BUILD'
  | 'CANT_INSTALL_HERE'
  | 'UPDATE_PULLED'
  | 'UPDATE_SUPERSEDED'
  | 'CHECK_FIRST'
  | 'INSTALL_BLOCKED'
  | 'UPDATE_INVALID'
  | 'STORAGE_FULL'
  | 'INSTALL_FAILED'
  | 'INSTALL_CANCELLED';

/** Progress of a magnet looking for its metadata. */
export interface ResolveActivity {
  peersFound: number;
  dht: boolean;
  elapsedMs: number;
}

/** What a video-site or sign-in error says about itself, apart from its code. Never a cookie name or value. */
export interface ErrorDetails {
  /** The site that asked for an account (`youtube.com`), after the alias table. */
  site?: string;
  /** Where the account would have come from, for `SIGN_IN_MISSING`. */
  source?: SignInSource;
}

export type EngineResult<T = object> =
  | ({ ok: true } & T)
  | {
      ok: false;
      code: EngineErrorCode;
      /**
       * The engine's own text, for the debug log only. Never shown: screens build their words from `code` (copy only
       * from codes). Named so the type checker finds every reader.
       */
      debugMessage: string;
      /** Set by video-site and sign-in errors only. */
      details?: ErrorDetails;
      id?: string;
      retryAfterSecs?: number;
      mergedTrackers?: number;
      /** Set with `HTTP_STATUS` (and `AUTH_REQUIRED`, `LINK_REFUSED`): the status the server answered. */
      httpStatus?: number;
      /** Set by a failed update check or install: epoch ms when GitHub's wait ends, when known. */
      retryAt?: number;
      /** Set by a refused update download or install: the check that turned the file away, in the engine's own words. */
      reason?: string;
    };

export type NativeEncryption = 'prefer' | 'require' | 'disable';

export interface NativeSortByType {
  enabled: boolean;
  folders: SortByTypeFolders;
}

export interface NativeConfig {
  listen_port: number;
  enable_upnp: boolean;
  enable_dht: boolean;
  enable_lsd: boolean;
  enable_pex: boolean;
  encryption: NativeEncryption;
  max_active_downloads: number;
  max_active_seeds: number;
  max_connections_per_torrent: number;
  download_limit_bps: number;
  upload_limit_bps: number;
  seed_ratio_limit: number;
  seed_time_limit_mins: number;
  /** Seconds to wait for peers before `no_peers`; 0 = never. */
  peer_timeout_secs: number;
  proxy_url: string | null;
  ip_filter_path: string | null;
  /** What to do with a torrent the debrid service doesn't have yet. Live, no restart. */
  debrid_not_cached: 'ask' | 'fetch' | 'maglev';
  /** Remove a finished torrent from the service. Live, no restart. */
  debrid_remove_done: boolean;
  sort_by_type: NativeSortByType;
}

/** `unreadable`: the setting is on but the file is missing, empty or has no rule we can read. */
export type BlocklistState = 'off' | 'on' | 'unreadable';

export interface BlocklistStatus {
  state: BlocklistState;
  /** Rules loaded. 0 unless `state` is `on` (and 0 on `on` for a gzip list not read yet). */
  rules: number;
}

/**
 * What `getEffectiveConfig` answers: the saved config (snake_case, as `NativeConfig`) plus two
 * camelCase fields. `restartPending` is true while the running session differs from the saved config in a
 * restart-required field (proxy, listening port, UPnP, DHT, local peer discovery, blocklist, connections per torrent).
 */
export interface EffectiveConfig extends NativeConfig {
  restartPending: boolean;
  blocklist: BlocklistStatus;
}

export interface MetadataFile {
  index: number;
  path: string;
  length: number;
}

export interface Metadata {
  infoHash: string;
  name: string;
  totalBytes: number;
  files: MetadataFile[];
}

export interface SnapshotError {
  code: 'DISK_FULL' | 'PERMISSION' | 'FILES_MISSING' | 'TRACKER' | 'INTERNAL';
  message: string;
}

export interface Snapshot {
  id: string;
  name: string;
  state: TorrentState;
  pausedBy: PausedBy | null;
  /** True once every included piece is present. Completion edges key off this, not the state string. */
  finished: boolean;
  progressBytes: number;
  totalBytes: number;
  uploadedBytes: number;
  downBps: number;
  upBps: number;
  peersLive: number;
  /** Null when nothing measured it (a pending add that is not a magnet lookup). */
  peersSeen: number | null;
  /** Connected peers that have the whole torrent. Null or missing when the engine did not say. */
  seedsLive?: number | null;
  /** Web seeds configured for the torrent. 0 when none. */
  webSeeds: number;
  etaSecs: number; // -1 = unknown
  ratio: number;
  seedingSecs: number;
  addedAt: number;
  outputFolder: string;
  error: SnapshotError | null;
  /** 0 = no per-torrent limit. */
  downLimitBps: number;
  upLimitBps: number;
  /** 0 to 1, non-null only while MOVING. */
  moveProgress: number | null;
  /** Why the torrent is stopped by its own condition. Null when healthy. `files_missing` and `files_foreign` mean it needs your choice. */
  health: HealthTag | null;
  /** The folder a "Pick a folder" answer left the old files in, while it exists. Null or absent otherwise. */
  oldFolder?: string | null;
  /** `pendingNeed = sum(max(0, includedBytes - progressBytes))` over unfinished torrents. */
  includedBytes: number;
  /** Name of the largest included file, null until the metadata is known. Absent from an older engine. */
  mainFile?: string | null;
  /** What deleting the files frees: downloaded bytes of every file, skipped ones too. */
  heldBytes?: number;
  /** Seconds a magnet has been looking for its metadata; null once it has it. */
  resolvingSecs: number | null;
  /** Seconds a torrent with metadata has waited with no peer and no byte; null otherwise. */
  stalledSecs?: number | null;
  /** Absent from an older engine. */
  allowedAnyway?: boolean;
  /** Seconds spent downloading (not paused, queued, waiting, checking or seeding). 0 for items from before 0.26: show "—". */
  activeSecs?: number;
  /** Unix seconds when the item first finished. 0 until then. */
  finishedAt?: number;
  /** Payload bytes this engine downloaded for the item (not bytes already on disk). Average speed = sessionBytes / activeSecs. */
  sessionBytes?: number;
  /** Of the bytes moved (downloaded, plus uploaded for a torrent): on an unmetered link. */
  bytesWifi?: number;
  /** The same on a metered link. */
  bytesMobile?: number;
  /** Type folder segment chosen for this torrent, or null when unsorted. */
  sortedInto?: string | null;
  /** True when Maglev fell back to the root download folder because the type folder wasn't writable. */
  sortFallback?: boolean;
}

export type FilePriority = 'first' | 'normal' | 'skip';

export interface FilePriorityEntry {
  index: number;
  priority: FilePriority;
}

export interface DetailFile {
  index: number;
  path: string;
  length: number;
  progressBytes: number;
  /** Size on disk of a skipped file (preallocated or partial data Remove can delete). 0 for included files and absent ones. */
  onDiskBytes?: number;
  included: boolean;
  /** `included` is derived from it (`skip` means not included). */
  priority: FilePriority;
  /** Contiguous downloaded bytes from the start of the file. */
  streamReadyBytes: number;
  /** True when the last piece of the file is present (players read the MP4 index there). */
  tailReady: boolean;
}

export interface DetailPeer {
  addr: string;
  client: string;
  downBps: number;
  upBps: number;
  progress: number;
}

export interface TrackersAdded {
  /** Addresses that were new to the torrent. */
  added: number;
  /** Addresses it already had. */
  skipped: number;
  announced: boolean;
}

export interface TorrentExport {
  /** The saved file. It exists and can be shared. */
  path: string;
  name: string;
  /** Where to tell the user it went, for example "Download/Maglev". */
  folder: string;
  bytes: number;
}

export type SortPreviewFile =
  | { path: string; length: number }
  | { name: string; size: number };

export interface SortPreviewRequest {
  name?: string | null;
  contentType?: string | null;
  files?: SortPreviewFile[] | null;
}

export interface SortPreviewResult {
  /** Type folder name (e.g. "Videos"), or null when the type is not yet known. */
  folder: string | null;
  known: boolean;
}

/** Whether a file is as expected, gone, or changed outside Maglev. */
export type FileHealthState = 'ok' | 'missing' | 'changed';

export interface FileHealthEntry {
  index: number;
  state: FileHealthState;
}

/** `stop` and `again` take the file indices, `folder` takes a folder path, `recheck` takes neither. */
export type ResolveFilesAction = 'stop' | 'again' | 'folder' | 'recheck';

export interface DetailTracker {
  url: string;
  status: 'working' | 'updating' | 'error' | 'unknown';
  message: string | null;
}

export interface Detail {
  snapshot: Snapshot;
  files: DetailFile[];
  peers: DetailPeer[];
  trackers: DetailTracker[];
  pieceCount: number;
  pieceLength: number;
}

export interface AddTorrentOptions {
  onlyFiles?: number[] | null;
  paused?: boolean;
  outputFolder?: string | null;
  sequential?: boolean;
  /** When present, overrides `onlyFiles`. Covers every file. */
  filePriorities?: FilePriorityEntry[] | null;
  /** 0 or absent = no limit. */
  downLimitBps?: number;
  upLimitBps?: number;
  /** Override sort-by-type for this add. Absent follows settings unless outputFolder is set. */
  sort?: boolean;
  /** Custom folder name override for the sorted subfolder when already previewed. */
  category?: string | null;
}

export interface FreeSpace {
  path: string;
  freeBytes: number;
  totalBytes: number;
  mode: 'direct' | 'staging';
  /** Staging mode only: free bytes on the SAF target volume, or null when unknown. */
  targetFreeBytes?: number | null;
}

export interface NetworkState {
  /** True on any link that is not an unmetered Wi-Fi or Ethernet one (mobile data, or Wi-Fi marked metered). */
  metered: boolean;
  connected: boolean;
}

/** Pushed whenever the default network changes while a listener is attached. Same meaning as {@link NetworkState}. */
export interface NetworkChangeEvent {
  connected: boolean;
  metered: boolean;
}

export interface GovernanceConfig {
  wifiOnly: boolean;
  ssidWhitelist: string[];
  chargingOnly: boolean;
  batteryCutoffPct: number;
  autoExitOnComplete: boolean;
  /** Restart unfinished transfers after a reboot or app update. */
  resumeAfterRestart: boolean;
  /** Pause while the active network is not a VPN. */
  vpnOnly: boolean;
  /** Keep seeding on mobile data. Default false. */
  seedOnMobileData: boolean;
  /** Quick share: add a shared magnet, .torrent or file link without the card. Saved for Kotlin. */
  quickAdd?: boolean;
  /** Quick share: where a shared magnet goes. A service keeps it away from peers until Add torrent. Saved for Kotlin. */
  debridDefault?: 'maglev' | DebridService;
  /** Quick share card theme: the saved Appearance mode. */
  appearanceMode?: 'oled' | 'dim' | 'light' | 'system';
  /** Video quality: the default for video links (the Quick card, its background job, the playlist queue). Saved for Kotlin. */
  videoQuality?: '2160p' | '1440p' | '1080p' | '720p' | '480p' | '360p' | 'ask';
  /** What the Quick card for a video link starts on. Saved for Kotlin. */
  videoType?: 'video' | 'audio';
  /** Sound language for video links: the original, or the phone's language when the video has it. Saved for Kotlin. */
  soundLanguage?: 'original' | 'phone';
  /** Audio quality: the highest bitrate taken, or the best or the smallest sound. Saved for Kotlin. */
  audioQuality?: 'best' | '160' | '128' | '96' | '64' | 'smallest';
  /** The file an Audio download makes. Saved for Kotlin. */
  audioFormat?: 'best' | 'original' | 'opus' | 'm4a' | 'mp3';
  /** The MP3 rate when the format is MP3. Saved for Kotlin. */
  mp3Bitrate?: 'variable' | '320' | '256' | '192' | '128' | '96';
  /** Parts setting (1 to 32): the connection count for a download added with no `segments`. Saved for Kotlin. */
  downloadParts?: number;
  /** Video stream chunks setting (1 to 12): chunks fetched at once for a stream added with no `streamChunks`. Saved for Kotlin. */
  streamChunks?: number;
}

export type NotificationActionName = 'pause_all' | 'resume_all' | 'shutdown';

export interface TelemetryEvent {
  torrents: Snapshot[];
  /** Downloads from http(s) links. Missing from an older engine. */
  downloads?: DownloadSnapshot[];
  /** Torrents sent to a debrid service. Missing from an older engine, empty with no account. */
  debridJobs?: DebridJob[];
  /** Services Rust holds a key for, and whether it was refused. */
  debridAccounts?: DebridAccountState[];
}

// ---------------------------------------------------------------------------
// Downloads from any link.
// ---------------------------------------------------------------------------

export type DownloadState =
  | 'resolving'
  | 'queued'
  | 'downloading'
  | 'paused'
  | 'verifying'
  | 'finished'
  | 'needs_link'
  | 'error';

export interface DownloadError {
  code: Extract<
    EngineErrorCode,
    'HTTP_STATUS' | 'AUTH_REQUIRED' | 'LINK_REFUSED' | 'LINK_EXPIRED' | 'FILE_CHANGED' | 'CHANGED_WHILE_DOWNLOADING' | 'NOT_A_FILE' | 'CHECKSUM_MISMATCH' | 'NETWORK' | 'PERMISSION' | 'STALLED' | 'STORAGE_UNAVAILABLE' | 'FILE_TOO_LARGE' | 'LAN_ADDRESS' | 'LOCAL_REDIRECT' | 'BLOCKED' | 'STREAM_PROTECTED' | 'STREAM_LIVE' | 'STREAM_UNSUPPORTED' | 'MUX_FAILED'
  >;
  message: string;
  httpStatus?: number | null;
}

export interface DownloadSnapshot {
  id: string;
  /** Scheme, host and path only. Never a user name, password or query. A secret link shows its host only. */
  urlDisplay: string;
  /** The link is private to the user's debrid account: never copy, show or save it. Absent means false. */
  secretLink?: boolean;
  /** The debrid job that owns this download. Absent or null for an ordinary download. */
  debridJobId?: string | null;
  name: string;
  state: DownloadState;
  /** Why a `paused` download is stopped: `user`, `storage_full`, or a governance tag. */
  pausedBy: string | null;
  /** "Resume anyway" is active for this download. Absent means false. */
  allowedAnyway?: boolean;
  /** The page a browser download was found on, or null. Without its query when that looked like a secret. */
  pageUrl?: string | null;
  /** Started from a video-site read (see handbook/engine-boundary.md). Absent or false on downloads from before the field. */
  fromRead?: boolean;
  /** Bytes, or null while the server has not said. */
  size: number | null;
  downloaded: number;
  downBps: number;
  /** Seconds left, -1 = unknown. */
  eta: number;
  segmentsActive: number;
  /** This download's own speed limit in bytes per second. 0 = no limit. Saved, so it survives a restart. */
  downLimitBps: number;
  resumable: boolean;
  folder: string;
  addedAt: number;
  error: DownloadError | null;
  /** A one-line note, for example "Server sent the whole file again; starting over." */
  notice?: string | null;
  /** True while downloading but no bytes arrived for 30 s. Absent means false. */
  stalled?: boolean;
  /** Set for a saved HLS or DASH stream. `size` is an estimate until it finishes. */
  stream?: DownloadStream | null;
  /** True while the video and audio parts of a stream are being joined, or audio is being extracted (state `verifying`). */
  muxNeeded?: boolean;
  /** True when the download's post-step extracts the audio track from the downloaded file into `<name>`. */
  extractAudio?: boolean;
  /** Set when the download's sound is converted after downloading: `mp3` (made again, `kbps` 0 is variable bit rate) or `opus` (the Opus sound rewrapped as it is, `kbps` 0). */
  audioConvert?: { format: 'mp3' | 'opus'; kbps: number; title: string; artist: string; coverPath: string } | null;
  /** While `muxNeeded` and a sound conversion runs: how far it is, 0 to 1000 thousandths. `null` is unknown (show "Making MP3…" with no number); 1000 means the file is in place and the engine is taking it (show "Finishing"). */
  muxProgress?: number | null;
  /**
   * True on a `finished` download whose file the latest check found absent: deleted or moved outside Maglev. Kotlin
   * sets it; a check that can't look (storage unmounted, permission revoked) leaves it as it was. Absent means false.
   * `retryDownload` on such a download is Download again: from 0, same name.
   */
  fileMissing?: boolean;
  /** Seconds spent downloading and then joining separate video and audio parts (not paused, queued or waiting). 0 for items from before 0.26: show "—". */
  activeSecs?: number;
  /** Unix seconds when the item first finished. 0 until then. */
  finishedAt?: number;
  /** Payload bytes this engine downloaded for the item (not bytes already on disk). Average speed = sessionBytes / activeSecs. */
  sessionBytes?: number;
  /** Of the bytes moved (downloaded, plus uploaded for a torrent): on an unmetered link. */
  bytesWifi?: number;
  /** The same on a metered link. */
  bytesMobile?: number;
  /** Type folder segment chosen for this download, or null when unsorted. */
  sortedInto?: string | null;
  /** True when Maglev fell back to the root download folder because the type folder wasn't writable. */
  sortFallback?: boolean;
  /** The file's key inside its debrid job (`debridJobId`). Such a download in `needs_link` gets a fresh link from its job, never "Paste new link". It is the file path in the torrent. */
  fileKey?: string | null;
}

// ---------------------------------------------------------------------------
// Debrid services (TorBox, AllDebrid, Real-Debrid, Offcloud). Contract: handbook/engine-boundary.md "Debrid services".
// ---------------------------------------------------------------------------

/** All four are labelled Experimental in the app, and each needs a paid plan with that service. */
export type DebridService = 'torbox' | 'alldebrid' | 'realdebrid' | 'offcloud';

/** `sign_in`: the service refused the saved key, so the account needs "Sign in again". */
export type DebridAccountStatus = 'ok' | 'sign_in';

/** One entry of `debridAccounts()`. Never holds a key. */
export interface DebridAccount {
  service: DebridService;
  connected: boolean;
  state: DebridAccountStatus;
  /** The account's user name, or null when not connected or the service did not say. */
  name: string | null;
  plan: 'free' | 'paid' | 'unknown';
  /** Unix seconds when premium ends, or null when unknown or not applicable. */
  premiumUntil: number | null;
  isTrial: boolean;
}

/** The snapshot's `debridAccounts`: what Rust knows, which is how Kotlin learns a key was refused. */
export interface DebridAccountState {
  service: DebridService;
  state: DebridAccountStatus;
}

/** What `debridConnectStart` answers: show `userCode`, open `verifyUrl`, then poll every `intervalSec`. */
export interface DebridConnectStart {
  userCode: string;
  verifyUrl: string;
  expiresInSec: number;
  intervalSec: number;
}

export type DebridConnectState = 'waiting' | 'connected' | 'expired' | 'denied';

export type DebridCached = 'yes' | 'no' | 'unknown';

export interface DebridCheck {
  cached: DebridCached;
  /** The files the service lists for a cached torrent, or null when it did not say. */
  files: { path: string; size: number | null }[] | null;
}

export type DebridPhase =
  | 'checking'
  | 'adding'
  | 'ask'
  | 'limit'
  | 'cloud'
  | 'choose'
  | 'ready'
  | 'downloading'
  | 'sign_in'
  | 'failed'
  | 'removing'
  | 'done'
  /** A job that was removed or disconnected. */
  | 'cancelled';

export interface DebridJobFile {
  /** The file's path in the torrent; the key `debridChooseFiles` takes. */
  key: string;
  path: string;
  size: number | null;
  chosen: boolean;
  /** The link download for this file, once one started. */
  downloadId: string | null;
}

export interface DebridJobError {
  /**
   * A `DebridCode`, or `INVALID_SOURCE` for a bad magnet. A code the app does not know reads as `DEBRID_UNKNOWN`.
   * A `cloud` job can also carry `DEBRID_CHOOSE_ON_SERVICE`: a Real-Debrid torrent that was already on the account
   * waits for its owner to pick the files there.
   */
  code: string;
  message: string;
}

/** One torrent sent to a service. */
export interface DebridJob {
  id: string;
  service: DebridService;
  name: string;
  phase: DebridPhase;
  /** 0..1 while the service fetches the torrent; null when unknown. */
  cloudProgress: number | null;
  /** The service reports that nobody shares it. */
  noPeers: boolean;
  files: DebridJobFile[];
  totalSize: number | null;
  error: DebridJobError | null;
  /** Epoch ms of the next automatic try, or null. */
  retryAtMs: number | null;
  /** A copy Maglev could not remove from the service. */
  stillOnService: boolean;
  /** Maglev put the copy on the service, so Remove takes it off again. False for a torrent that was already there. Absent from an older engine. */
  addedByMaglev?: boolean;
  /** Unix seconds. */
  addedAt: number;
}

/**
 * `fetch` approves a torrent the service doesn't have; `resend` is only for a job whose copy is gone; `forget` takes a
 * finished or stopped-for-good job out of the list (only a job that is over); `magnet` answers `{ magnet }` for Copy magnet link.
 */
export type DebridJobAction = 'fetch' | 'retry' | 'cancel' | 'resend' | 'forget' | 'magnet';

export interface AddDebridOptions {
  service: DebridService;
  /** Keys of the files to take; omitted means all of them (or a choice later when there are several). */
  onlyFiles?: string[];
  folder?: string;
  /** The user already agreed to have the service fetch an uncached torrent. */
  approved?: boolean;
}

/** The adaptive stream format of a saved link. */
export type StreamKind = 'hls' | 'dash';

export interface DownloadStream {
  kind: StreamKind;
  segmentsDone: number;
  segmentsTotal: number;
}

/** Which quality (and audio track) of a stream to save. Ids come from `probeStream`. */
export interface StreamSelection {
  kind: StreamKind;
  variantId: string;
  audioId?: string | null;
}

export interface StreamVariant {
  id: string;
  height: number | null;
  width: number | null;
  bandwidth: number;
  codecs: string | null;
  /** `bandwidth / 8 x duration`, null when either is unknown. */
  estBytes: number | null;
  /** `muxed` (audio inside), `separate` (its own track, joined at the end) or `none`. */
  audio: 'muxed' | 'separate' | 'none';
}

export interface StreamAudioTrack {
  id: string;
  lang: string | null;
  name: string | null;
  bandwidth: number | null;
}

/** Variants are sorted by height, tallest first. */
export interface StreamProbe {
  kind: StreamKind;
  title: string | null;
  durationSec: number;
  variants: StreamVariant[];
  audioTracks: StreamAudioTrack[];
}

export interface DownloadOptions {
  name?: string | null;
  folder?: string | null;
  paused?: boolean;
  /** 1 to 32 connections. Left out, the engine uses the Parts setting Kotlin was last given (8 before the first push). */
  segments?: number;
  headers?: {
    Cookie?: string;
    Referer?: string;
    'User-Agent'?: string;
    /** The page's origin ("https://host"). Streams send it on every request. */
    Origin?: string;
    /** The page's origin for a direct file. Not sent on the first request; the engine adds it once after a 400, 401 or 403. */
    RetryOrigin?: string;
    /** WebView jar cookies per host. Streams send each host its own. */
    Cookies?: { host: string; cookie: string }[];
  };
  /** Refused with UNSUPPORTED until the engine can check it. */
  expectedHash?: { alg: 'sha256'; hex: string };
  downLimitBps?: number;
  /** The user allowed the typed host even though it is on their own network. The module sends it as `allow_lan`. */
  allowLan?: boolean;
  /**
   * The page the link was found on (in-app browser). The engine keeps it as
   * `pageUrl` on the download so the app can load the page again when the link expires or is refused. Saved without
   * its query when the query looks like a secret. Also accepted by `refreshDownloadUrl`, to update it.
   */
  pageUrl?: string;
  /**
   * Set by the screens and jobs that add a download from a video-site read, so an expired link can be read again from
   * `pageUrl` on any site. Needs `pageUrl`; ignored by `refreshDownloadUrl`.
   */
  fromRead?: boolean;
  /** Save an HLS or DASH stream. The link is the playlist. */
  stream?: StreamSelection;
  /**
   * A video file and an audio file from a video site, joined at the end. The link passed to
   * `addDownload` is the video file's. `size` is set only when the site states it exactly. Not with `stream`.
   */
  parts?: { video: { url: string; size?: number }; audio: { url: string; size?: number } };
  /** 1 to 12 chunks of a stream (or of a joined pair) fetched at once. Left out, the engine uses the Video stream chunks setting Kotlin was last given (6 before the first push). */
  streamChunks?: number;
  /**
   * `refreshDownloadUrl` only: "Start over with this link" on a paused download. The old bytes are deleted and it
   * downloads from 0 on the new link, whatever file it points at.
   */
  restart?: boolean;
  /**
   * Download a single combined video file, or one HLS/DASH track (`stream`), and copy its audio track out into `name`
   * (`.m4a`, no re-encoding) when all bytes arrive. A stream with a separate sound track keeps only the sound. Not with `parts`.
   */
  extractAudio?: boolean;
  /**
   * `'mp3'` converts the downloaded sound to MP3 into `name` (give it a `.mp3` name) after the download: Android has no MP3
   * encoder, so the core decodes the sound and encodes it with LAME. `'opus'` rewraps the site's Opus sound into an Ogg
   * Opus file (give it a `.opus` name) with no re-encoding. Both imply `extractAudio`, so they are not allowed
   * with `parts` (a `stream` is fine for MP3). `'m4a'` or absent keeps the site's sound as it is. MP3 takes longer and loses a little quality.
   */
  audioFormat?: 'm4a' | 'mp3' | 'opus';
  /** For MP3: `0` / absent is Variable (about 190 kbps at most); 96, 128, 192, 256 and 320 are constant bitrates. Any other value is refused. */
  mp3Bitrate?: number;
  /** Written into the MP3 or Opus file as its title and artist (the uploader), when not empty. */
  audioTitle?: string;
  audioArtist?: string;
  /** A picture file in the app's own storage (the thumbnail, any format Android decodes) to embed as the cover. Shrunk to a JPEG under 120 KB. A missing file means no cover. */
  audioCoverPath?: string;
  /** Override sort-by-type for this add. Absent follows settings unless folder is set. */
  sort?: boolean;
  /** Custom folder name override for the sorted subfolder when already previewed. */
  category?: string | null;
}

export interface UrlProbe {
  name: string;
  size: number | null;
  resumable: boolean;
  urlDisplay: string;
}
export interface TorrentCompletedEvent {
  id: string;
  name: string;
}
export interface NotificationActionEvent {
  action: NotificationActionName;
}
export interface TypeFolderHealth {
  id: SortCategoryId;
  name: string;
  usable: boolean;
}

export interface StorageStatus {
  path: string;
  fallback: boolean;
  safLost: boolean;
  typeFolders?: TypeFolderHealth[];
}

/** `path` is the plain folder path when Maglev can write there directly, null when the folder is staged. */
export type PickFolderResult = ({ ok?: true; path?: string | null } & DownloadFolder) | { cancelled: true };

export type NotificationPermission = 'granted' | 'denied' | 'undetermined';
export interface NativePermissionStatus {
  notifications: NotificationPermission;
  batteryUnrestricted: boolean;
  legacyStorage: 'granted' | 'denied' | 'n/a';
  /** Times Android killed Maglev while transfers were running (headless restarts after an unclean stop). */
  backgroundKills?: number;
  /** Manufacturer known for aggressive background killing (link to dontkillmyapp.com), else null. */
  /** Android 16+ Live Updates. 'n/a' below API 36. */
  liveUpdates?: 'granted' | 'denied' | 'n/a';
  oemHint?: 'xiaomi' | 'samsung' | 'huawei' | 'oneplus' | 'oppo' | 'vivo' | null;
}

// ---------------------------------------------------------------------------
// Scheduler and feeds
// ---------------------------------------------------------------------------

/** 11.2. Bytes per second; 0 = no limit. */
export interface TorrentLimits {
  downBps: number;
  upBps: number;
}

/** 11.3. `default` is Download/Maglev; `tree` comes from the folder picker. */
export type MoveTarget = { kind: 'default' } | { kind: 'tree'; uri: string };

/** 11.5. `days`: 0 = Monday ... 6 = Sunday. `start` and `end` are "HH:MM". */
export interface ScheduleRule {
  id: string;
  days: number[];
  start: string;
  end: string;
  action: 'pause' | 'limit';
  downBps?: number;
  upBps?: number;
}

export interface ScheduleConfig {
  enabled: boolean;
  rules: ScheduleRule[];
}

export interface ScheduleStatus {
  enabled: boolean;
  paused: boolean;
  activeRuleIds: string[];
  /** Epoch milliseconds of the next rule start or end, or null. */
  nextBoundary: number | null;
}

/** 11.6. `feedIds` empty = all feeds. */
export interface FeedRule {
  id: string;
  name: string;
  feedIds: string[];
  include: string;
  exclude: string;
  episodes: 'all' | 'new_only';
  startPaused: boolean;
  enabled: boolean;
}

export interface FeedAutomationFeed {
  id: string;
  url: string;
  name: string;
}

export interface FeedAutomationConfig {
  enabled: boolean;
  intervalMins: 15 | 30 | 60;
  feeds: FeedAutomationFeed[];
  rules: FeedRule[];
}

export interface FeedAutomationStatus {
  lastRunAt: number | null;
  lastError: string | null;
  addedTotal: number;
  pending: number;
}

export type EngineStatus =
  | { kind: 'starting'; message: string }
  | { kind: 'ready'; message: string; simulated: boolean }
  | { kind: 'unavailable'; message: string; /** Engine error code of the failed start, when known. */ code?: string };

export type Unsubscribe = () => void;

/** The native engine API. Every method resolves a Result envelope. */
export interface MaglevEngineApi {
  // Engine
  init(config: NativeConfig): Promise<EngineResult>;
  shutdown(): Promise<EngineResult>;
  resolveMetadata(source: string, timeoutMs: number): Promise<EngineResult<Metadata>>;
  /** Peers seen while a magnet resolves; NOT_FOUND when no resolve is running. */
  getResolveActivity(infoHash: string): Promise<EngineResult<ResolveActivity>>;
  /** The pending `resolveMetadata` then returns CANCELLED. */
  cancelResolve(infoHash: string): Promise<EngineResult>;
  /**
   * `needsChoice: 'files_foreign'` when the torrent's folder holds its files from an earlier install: nothing was opened
   * or created, and the torrent waits in Needs your choice.
   */
  addTorrent(source: string, options: AddTorrentOptions): Promise<EngineResult<{ id: string; infoHash: string; needsChoice?: 'files_foreign' }>>;
  listTorrents(): Promise<
    EngineResult<{ torrents: Snapshot[]; downloads?: DownloadSnapshot[]; debridJobs?: DebridJob[]; debridAccounts?: DebridAccountState[] }>
  >;
  getDetail(id: string): Promise<EngineResult<Detail>>;
  pause(id: string): Promise<EngineResult>;
  resume(id: string): Promise<EngineResult>;
  /** Resume and exempt this torrent from the rule pauses until it finishes, is removed or is paused. */
  resumeAnyway(id: string): Promise<EngineResult>;
  recheck(id: string): Promise<EngineResult>;
  pauseAll(): Promise<EngineResult>;
  resumeAll(): Promise<EngineResult>;
  delete(id: string, deleteFiles: boolean): Promise<EngineResult>;
  setIncludedFiles(id: string, indices: number[]): Promise<EngineResult>;
  /** Covers every file. Unknown index or all `skip` returns INVALID_SOURCE. */
  setFilePriorities(id: string, priorities: FilePriorityEntry[]): Promise<EngineResult>;
  /**
   * Stops downloading those files, deletes their data and frees the space; pieces shared with a
   * kept file are downloaded again. INVALID_SOURCE for an unknown index or when no included file would remain,
   * UNSUPPORTED while the torrent is moving or checking.
   */
  removeFiles(id: string, indices: number[]): Promise<EngineResult<{ freedBytes: number }>>;
  /**
   * `tag` is a health tag, or "" to clear it. Clearing `files_missing` or `storage_unavailable`
   * runs the files check first: if files are still gone the torrent stays stopped under `files_missing`.
   * INVALID_ARGUMENT for an unknown tag, NOT_FOUND for an unknown torrent.
   */
  setHealth(id: string, tag: HealthTag | ''): Promise<EngineResult>;
  /** One file scan now (the engine also scans every 30 s). `changed` counts torrents whose tag changed. */
  scanFileHealth(): Promise<EngineResult<{ changed: number }>>;
  /** The included files only. A torrent that can't be judged right now reports every file `ok`. */
  fileHealth(id: string): Promise<EngineResult<{ files: FileHealthEntry[] }>>;
  /**
   * What to do about missing or changed files. `folder` answers FILES_MISSING with
   * "Those files aren't in that folder." when they are not there. NOT_FOUND, INVALID_ARGUMENT, INVALID_STATE
   * (moving or checking).
   */
  resolveFiles(id: string, action: ResolveFilesAction, indices: number[], dir: string): Promise<EngineResult>;
  /** Only while DOWNLOADING or SEEDING. Rate limited to once per 60 s per torrent. */
  reannounce(id: string): Promise<EngineResult<{ retryAfterSecs?: number }>>;
  /**
   * One announce URL per entry (http, https or udp). Nothing is added unless every one is valid
   * (INVALID_ARGUMENT). Private torrents refuse (UNSUPPORTED). `announced` is true when a running torrent asked the new trackers at once.
   */
  addTrackers(id: string, urls: string[]): Promise<EngineResult<TrackersAdded>>;
  /** Removing the last tracker is allowed. NOT_FOUND when the torrent or the tracker is not there. */
  removeTracker(id: string, url: string): Promise<EngineResult<{ announced: boolean }>>;
  /** Writes `<name>.torrent` to the download folder. NOT_READY while a magnet still has no metadata. */
  exportTorrent(id: string): Promise<EngineResult<TorrentExport>>;
  /** Opens the share sheet for a file `exportTorrent` returned. */
  shareExportedTorrent(path: string): Promise<EngineResult>;
  getFreeSpace(): Promise<EngineResult<FreeSpace>>;
  openLiveUpdateSettings(): Promise<void>;
  /** Opens the Android notification settings for the "Completed" channel (or the app page below API 26). */
  openNotificationSettings(channel?: 'completed'): Promise<void>;
  setGlobalLimits(down: number, up: number): Promise<EngineResult>;
  applyConfig(config: NativeConfig): Promise<EngineResult<{ restartRequired: boolean }>>;
  getEffectiveConfig(): Promise<EngineResult<EffectiveConfig>>;
  /**
   * Debug log. Writes a text file to the app cache (version, phone, settings without secrets,
   * the last 2,000 log lines, URL queries removed) and resolves with its content:// uri. Share it with `shareDebugLog`.
   */
  exportDebugLog(): Promise<EngineResult<{ uri: string }>>;
  /** Opens the system share sheet for a uri `exportDebugLog` returned. */
  shareDebugLog(uri: string): Promise<EngineResult>;
  /**
   * Applies the restart-required settings now: stops the session (resume data saved, link
   * downloads checkpointed), starts it again from the saved config, and puts transfers back as they were (a paused one
   * stays paused). Resolves when the session is up again. INVALID_STATE while another restart runs; ENGINE_UNAVAILABLE
   * when the session can't start (call it again to retry). Telemetry refreshes the UI; `restartPending` is false after.
   */
  restartEngine(): Promise<EngineResult>;
  getPieceBitfield(id: string): Promise<number[]>;
  /** What this phone can decode and display (CodecProbe.kt). Cached natively for the process. */
  getPlaybackSupport(): Promise<PlaybackSupport>;
  streamUrl(id: string, fileIndex: number): Promise<EngineResult<{ url: string; mime: string }>>;
  sortPreview(request: SortPreviewRequest): Promise<SortPreviewResult>;
  version(): Promise<{ engine: string; version: string }>;
  // Storage
  pickDownloadFolder(): Promise<PickFolderResult>;
  /** Forgets the picked folder, so new downloads save to the default folder again. Files already saved stay where they are. */
  useDefaultDownloadFolder(): Promise<void>;
  /**
   * Same picker, but the choice does not become the default download folder (Move, Pick a folder). `initialPath` opens
   * the picker at that folder (Pick a folder starts at the torrent's own folder); the person can still choose another one.
   */
  pickFolder(initialPath?: string | null): Promise<PickFolderResult>;
  getStorageStatus(): Promise<StorageStatus>;
  openFile(id: string, fileIndex: number): Promise<EngineResult>;
  shareFile(id: string, fileIndex: number): Promise<EngineResult>;
  openFolder(id: string): Promise<EngineResult>;
  /** Opens the folder a "Pick a folder" answer left the torrent's old files in (`oldFolder`). NOT_FOUND when it is gone. */
  openOldFolder(id: string): Promise<EngineResult>;
  /** Opens a link download's folder in any state (downloading, paused, finished). Same result as `openFolder`. NOT_FOUND when the id or folder is unknown or no file manager can open it. */
  openDownloadFolder(id: string): Promise<EngineResult>;
  // Scheduler and feeds
  /** 0 means no limit. Only error: NOT_FOUND. */
  setTorrentLimits(id: string, limits: TorrentLimits): Promise<EngineResult>;
  /** Returns at once; the move runs in the engine and shows as state MOVING. */
  moveStorage(id: string, target: MoveTarget): Promise<EngineResult>;
  /** Opens the stream in a player chooser. UNSUPPORTED when no player is installed. */
  openStream(url: string, mime: string, title: string): Promise<EngineResult>;
  setSchedule(config: ScheduleConfig): Promise<EngineResult>;
  getScheduleStatus(): Promise<ScheduleStatus>;
  setFeedAutomation(config: FeedAutomationConfig): Promise<EngineResult>;
  getFeedAutomationStatus(): Promise<FeedAutomationStatus>;
  runFeedCheckNow(): Promise<EngineResult>;
  // Permissions
  getPermissionStatus(): Promise<NativePermissionStatus>;
  requestNotifications(): Promise<EngineResult>;
  openBatterySettings(): Promise<void>;
  /** Launcher icon id now chosen. 'teal' when it cannot be read. */
  getAppIcon(): Promise<string>;
  /** Choose a launcher icon. Native applies it when the app leaves the foreground. Unknown id: INVALID_ARGUMENT. */
  setAppIcon(id: string): Promise<EngineResult>;
  requestLegacyStorage(): Promise<EngineResult>;
  // Subtitles. These reject with an Error whose `code` is a SubtitleErrorCode.
  /** OpenSubtitles 64-bit hash of a finished video (POSIX path or SAF document URI). Errors: FILE_TOO_SMALL, NOT_FOUND, IO. */
  subtitleHash(pathOrUri: string): Promise<SubtitleHashResult>;
  /**
   * Writes a subtitle next to the video. `videoPathOrUri` is an absolute POSIX path, `file://` path or a SAF document
   * URI inside a granted tree. Errors: NAME_TAKEN (name exists and `replace` is false), VERIFY_FAILED, CANT_WRITE, NO_SPACE.
   */
  saveSubtitle(videoPathOrUri: string, fileName: string, base64: string, replace: boolean): Promise<SubtitleSaveResult>;
  /** Subtitle members (.srt/.ass/.ssa/.vtt, base name) of a zip, in memory. Error: ARCHIVE_UNSAFE. */
  unzipSubtitles(base64: string): Promise<SubtitleZipEntry[]>;
  // In-app updates
  /** Who installed Maglev. `managedBy` is non-null when F-Droid, Obtainium, Google Play, Accrescent or another app store owns updates. */
  getInstallSource(): Promise<InstallSource>;
  /** Downloads and verifies the APK. Errors: NETWORK, HTTP_STATUS, STORAGE_FULL, BLOCKED (VPN only and no VPN), UPDATE_INVALID, MANAGED, CANCELLED. */
  downloadUpdate(url: string, sha256: string, size: number, requireVpn: boolean): Promise<EngineResult<{ path: string }>>;
  /** Online, on a metered link, on a VPN: the facts the update rules need. */
  getUpdateNetwork(): Promise<EngineResult<UpdateNetwork>>;
  cancelUpdateDownload(): Promise<EngineResult>;
  /** Errors: UPDATE_INVALID, MANAGED, INSTALL_FAILED, STORAGE_FULL. */
  /** `sha256` is the release hash from `pending`; native verifies against it, not the file name. */
  installUpdate(path: string, silent: boolean, sha256: string): Promise<EngineResult<{ status: 'started' | 'needs_permission' | 'needs_user'; sessionId?: number }>>;
  /** Opens "Install unknown apps" for Maglev. */
  openInstallPermissionSettings(): Promise<EngineResult>;
  /** Deletes downloaded updates except the pending one. */
  cleanupUpdates(keepPath: string | null, keepSha?: string | null): Promise<EngineResult>;
  /** kind: "available" or "ready". For "ready", `path` and `sha256` make the notice's Install action start the install. */
  postUpdateNotice(kind: 'available' | 'ready', version: string, path?: string | null, sha256?: string | null): Promise<EngineResult>;
  clearUpdateNotice(kind: 'available' | 'ready'): Promise<EngineResult>;
  /** The settings the background update check follows; `waitForWifi` while the app waits for Wi-Fi to download. */
  configureUpdates(config: UpdateScheduleConfig, waitForWifi: boolean): Promise<EngineResult>;
  /** GitHub's release list as text, with a shared ETag and rate-limit wait. Errors: NETWORK, HTTP_STATUS, RATE_LIMITED. */
  fetchReleases(appVersion: string): Promise<EngineResult<{ body: string }>>;
  /** What the background check found since the last call (then forgotten). `path`: the downloaded, checked APK. */
  takeBackgroundUpdate(): Promise<EngineResult<{ info: BackgroundRelease | null; path: string | null }>>;
  /**
   * The picker: each release's signed manifest, 1.1.2's list reader only if that throws. Errors: NETWORK,
   * HTTP_STATUS, RATE_LIMITED. `UNSUPPORTED` without the native module (dev, web).
   */
  checkUpdate(appVersion: string): Promise<EngineResult<UpdateCheck>>;
  /** "Check GitHub without the update signature": tags and GitHub's digests, after a warning. Writes nothing that sticks. */
  checkUpdateUnsigned(appVersion: string): Promise<EngineResult<UpdateCheck>>;
  /**
   * For an install the app thinks is running: `live` while PackageInstaller holds the committed session, `result` an
   * onUpdateResult body that arrived while JS wasn't listening, for this session; kept until asked again with its `resultId` (it names the result it forgets).
   */
  installStatus(consumeId: number | null): Promise<EngineResult<{ live: boolean; result: UpdateResultEvent | null }>>;
  /** One line in the updater's audit trail (last 40 events, in the exported debug log). Codes and state names only. */
  recordUpdateEvent(trigger: string, event: string, from: string, to: string, code: string | null): Promise<EngineResult>;
  /** What the updater remembers: pulled base versionCodes and APK versionCodes that can't install here. */
  updateMemory(): Promise<EngineResult<{ pulled: number[]; cantInstall: number[] }>>;
  // Lists that update themselves
  /** True only when `sigB64` is a valid ECDSA P-256 signature of `body` under the key embedded in the app. Never throws. */
  verifyListSignature(body: string, sigB64: string): Promise<boolean>;
  // Governance
  setGovernance(config: GovernanceConfig): Promise<EngineResult>;
  /** Every rule holding transfers right now. Empty when nothing blocks. Never throws. */
  getActiveBlocks(): Promise<ActiveBlock[]>;
  /** Fires with the full list whenever it changes. Returns an unsubscribe function. */
  addBlocksListener(listener: (blocks: ActiveBlock[]) => void): () => void;
  // URL downloads
  probeUrl(url: string, options: DownloadOptions, timeoutMs: number): Promise<EngineResult<UrlProbe>>;
  /** Errors: STREAM_PROTECTED, STREAM_LIVE, STREAM_UNSUPPORTED, plus the probeUrl ones. */
  probeStream(url: string, options: DownloadOptions, timeoutMs: number): Promise<EngineResult<StreamProbe>>;
  addDownload(url: string, options: DownloadOptions): Promise<EngineResult<{ id: string }>>;
  /**
   * Reads the player page of a found stream once, with the one `userAgent` given (at least a 10 s read), and returns a
   * link whose path equals `foundUrl`'s from the page or a script it packs. `url` is the fresh link; `userAgent`
   * is the one the page was read with, which the link must be fetched with. Errors: NOT_FOUND (no such link on the
   * page), NETWORK, INVALID_SOURCE. Never throws.
   */
  resolveFreshStreamLink(
    frameUrl: string,
    foundUrl: string,
    userAgent: string,
    options: { cookie?: string | null; referer?: string | null },
    timeoutMs: number,
  ): Promise<EngineResult<{ url: string; userAgent: string }>>;
  /**
   * The page's files as trimmed yt-dlp JSON text. Never throws. With a `readId`, `videoSitesCancel(readId)` kills the
   * read, which then resolves `CANCELLED`. A fresh cached read of the link, or one still running, is reused; `fresh`
   * skips the cache (a refresh of expired links, or Try again).
   */
  videoSitesResolve(url: string, readId?: string, fresh?: boolean, signIn?: SignInMode): Promise<EngineResult<{ json: string; readAt?: number; signIn: SignInUse }>>;
  /**
   * Download options' read. Like `videoSitesResolve`, plus `takeOver`: the holder the Quick card handed its running read
   * to, moved to `readId` in one step. `readAt` is when the answer was read (epoch ms), so the screen can tell when it is
   * 10 minutes old and read again. `since` is when the Quick card began the read (epoch ms): the 3-minute limit counts
   * from it, and the native side kills the read at that limit (it then resolves `CANCELLED`).
   */
  videoSitesOptions(
    url: string,
    readId: string,
    takeOver?: string | null,
    fresh?: boolean,
    since?: number | null,
    signIn?: SignInMode,
  ): Promise<EngineResult<{ json: string; readAt: number; signIn: SignInUse }>>;
  /**
   * Fetches the site's subtitles for a download just added and saves them next to the video when it finishes. Returns at
   * once; a failure shows on the finished notice and never touches the video. `languages` are the site's own codes.
   */
  videoSitesSubtitles(url: string, languages: string[], downloadId: string, signIn?: 'auto' | 'off'): Promise<EngineResult<{}>>;
  /** Kills the read `readId` holds (retried until it ends). `killed` is false when it holds none. */
  videoSitesCancel(readId: string): Promise<EngineResult<{ killed: boolean }>>;
  /** A YouTube playlist's entries as trimmed JSON text, 100 from `start` (1-based). Never throws. */
  videoSitesResolvePlaylist(url: string, start?: number, readId?: string, signIn?: SignInMode): Promise<EngineResult<{ json: string; signIn: SignInUse }>>;
  /**
   * Starts the durable playlist queue in Kotlin: only the picked entries, one quality for all. The queue is on disk
   * before this answers. JS never adds a playlist's videos itself.
   */
  videoQueueStart(queue: VideoQueueRequest): Promise<EngineResult<{ id: string }>>;
  /**
   * A queue that is done: one grant per site its entries need, `signIn` to `auto`, and the entries that needed your
   * account (and any the list stopped after `SIGN_IN_MISSING`) run again. `INVALID_STATE` for any refusal.
   */
  videoQueueRetryWithAccount(id: string): Promise<EngineResult<{}>>;
  /** "Stop using my account" on a running queue's card: its grant goes, the list is untouched. `INVALID_STATE` when it has none. */
  videoQueueStopAccount(id: string): Promise<EngineResult<{}>>;
  /** Stop adding: the entry being read is killed and every entry left ends as `stopped`. */
  videoQueueStop(id: string): Promise<EngineResult<{}>>;
  /** Every playlist queue and background video job that still has something to show. */
  videoWorkList(): Promise<EngineResult<{ queues: VideoQueue[]; jobs: VideoJob[] }>>;
  /** Forgets a finished queue or a failed job. A running queue or a waiting job answers `INVALID_STATE`. */
  videoWorkDismiss(id: string): Promise<EngineResult<{}>>;
  /** Where the account for a site stands. Never returns a cookie name or value. `SIGN_IN_BAD_SITE` for text that isn't a site. */
  signInStatus(siteOrUrl: string): Promise<EngineResult<SignInStatus>>;
  signInSites(): Promise<EngineResult<{ sites: SignInSite[]; file: CookiesFileInfo | null }>>;
  /** Adds the site (or does nothing when listed) and takes it off the declined list. */
  signInAddSite(siteOrUrl: string): Promise<EngineResult<{ site: string }>>;
  /** The next-time question's No: the question never shows for the site again. */
  signInDeclineSite(site: string): Promise<EngineResult<{}>>;
  /** The sign-in tab's first page has loaded: Kotlin notes the cookies the jar holds for the site. */
  signInBeginTab(site: string): Promise<EngineResult<{ tabToken: string }>>;
  /** Back to the video: records "signed in here" only when a new cookie appeared during the tab. */
  signInRecordTab(site: string, tabToken?: string | null): Promise<EngineResult<{ recorded: boolean }>>;
  /** The Quick card's one-shot sign-in ticket: the site it was issued for, once, or null. */
  signInTakeTicket(ticket: string): Promise<EngineResult<{ site: string | null }>>;
  /** Takes the site off the list (and its queue grants). With `signOut`, also signs out of it in Maglev's browser. */
  signInRemoveSite(site: string, signOut: boolean): Promise<EngineResult<{ signedOut: number }>>;
  /** Imports a Netscape cookies.txt (a content URI), replacing any earlier file. Errors are `COOKIES_FILE_*`. */
  signInImportCookies(contentUri: string): Promise<EngineResult<{ sites: string[]; cookies: number; skipped: number }>>;
  signInRemoveCookies(): Promise<EngineResult<{}>>;
  /** True when private browser views get their own profile (private cookies never reach the normal jar). */
  browserPrivateIsolation(): Promise<EngineResult<{ profiles: boolean }>>;
  /** The yt-dlp version the app downloaded itself, or null while the bundled one is in use. */
  videoSitesVersion(): Promise<string | null>;
  /** The yt-dlp version in use (null while the bundled one is) and when it was last checked (epoch ms, null if never). */
  videoSitesStatus(): Promise<{ version: string | null; lastCheckAt: number | null }>;
  /** Schedules (enabled) or cancels the daily background yt-dlp update; `mobileData` also allows a metered network. */
  videoSitesConfigure(enabled: boolean, mobileData: boolean): Promise<void>;
  /** Downloads the newest yt-dlp. `failed` is a normal answer (no network), not an error. */
  videoSitesUpdate(): Promise<EngineResult<{ status: 'updated' | 'current' | 'failed'; version: string | null }>>;
  pauseDownload(id: string): Promise<EngineResult>;
  resumeDownload(id: string): Promise<EngineResult>;
  /** The same for a link download. */
  resumeDownloadAnyway(id: string): Promise<EngineResult>;
  /** After FILE_CHANGED this restarts from zero. */
  retryDownload(id: string): Promise<EngineResult>;
  removeDownload(id: string, deleteFiles: boolean): Promise<EngineResult>;
  /** Allows the download's host and pins its addresses. Does not retry: call `retryDownload` next. NOT_FOUND, INVALID_STATE (not LAN_ADDRESS), NETWORK (host does not resolve). */
  allowLanHost(id: string): Promise<EngineResult>;
  /** Opens a finished download in another app. NO_APP when none can open it. */
  openDownload(id: string): Promise<EngineResult>;
  /** Opens the share sheet for a finished download. NOT_FOUND, INVALID_STATE (not finished). */
  shareDownload(id: string): Promise<EngineResult>;
  /** Whether the phone is online and on mobile data. Cheap: reads the active network. */
  getNetworkState(): Promise<EngineResult<NetworkState>>;
  /**
   * A new link for a `needs_link` or a paused download. `needs_link`: the same file queues, another file is FILE_CHANGED (Restart).
   * Paused plain file: the same file keeps its bytes and stays paused; another file, or a server that can't continue,
   * changes nothing and answers FILE_CHANGED; `options.restart` starts over from 0 on the new link. INVALID_STATE for
   * any other state, for a paused stream, and when the download left its pause while the link was checked.
   */
  refreshDownloadUrl(id: string, url: string, options: DownloadOptions): Promise<EngineResult>;
  setDownloadLimits(id: string, limits: { downLimitBps: number }): Promise<EngineResult>;
  // Debrid services. Without the native module these answer `UNSUPPORTED` (web) or the dev mock's pretend accounts (dev only).
  /** Every service, connected or not. */
  debridAccounts(): Promise<EngineResult<{ accounts: DebridAccount[] }>>;
  /** Sign-in by device code (TorBox, Real-Debrid) or PIN (AllDebrid). Offcloud has none: its key is pasted. Errors: DEBRID_UNAVAILABLE, DEBRID_NETWORK_REFUSED, NETWORK. */
  debridConnectStart(service: DebridService): Promise<EngineResult<DebridConnectStart>>;
  /** Kotlin saves the key when the user approved; the answer never holds it. */
  debridConnectPoll(service: DebridService): Promise<EngineResult<{ state: DebridConnectState; name?: string | null }>>;
  debridConnectCancel(service: DebridService): Promise<EngineResult>;
  /** A pasted key: kept only when the service accepts it. DEBRID_SIGN_IN when it refuses. */
  debridSaveKey(service: DebridService, key: string): Promise<EngineResult<{ name: string | null }>>;
  /** Forgets the key and stops that service's jobs. */
  debridDisconnect(service: DebridService): Promise<EngineResult>;
  /** Asks the service about the saved key. A refused key still answers ok, with `account.state` of `sign_in`. */
  debridRefreshAccount(service: DebridService): Promise<EngineResult<{ account: DebridAccount }>>;
  /** Does the service have it? Only TorBox can say; the others always answer `unknown` without a call. DEBRID_SIGN_IN with no key. */
  debridCheck(service: DebridService, source: string): Promise<EngineResult<DebridCheck>>;
  /** Sends a magnet link to a service. DUPLICATE (with `id`) when that torrent is already a job. */
  addDebridTorrent(source: string, options: AddDebridOptions): Promise<EngineResult<{ jobId: string }>>;
  debridJobAction(jobId: string, action: DebridJobAction): Promise<EngineResult<{ magnet?: string }>>;
  /** `'all'` or the keys of the files to take. */
  debridChooseFiles(jobId: string, files: 'all' | string[]): Promise<EngineResult>;
  /** Gives up on the service for this job and starts the torrent engine on the same source. */
  debridToTorrent(jobId: string): Promise<EngineResult<{ torrentId: string }>>;
  /** For a download that waits for a link: get one now. INVALID_STATE when the job is not at that point. */
  debridRefreshLink(jobId: string): Promise<EngineResult>;
  // Events
  onTelemetry(listener: (event: TelemetryEvent) => void): Unsubscribe;
  onTorrentCompleted(listener: (event: TorrentCompletedEvent) => void): Unsubscribe;
  onNotificationAction(listener: (event: NotificationActionEvent) => void): Unsubscribe;
  onStorageStatus(listener: (event: StorageStatus) => void): Unsubscribe;
  /** Online/offline and Wi-Fi/mobile-data changes. Native watches the network only while a listener is attached. */
  onNetworkChanged(listener: (event: NetworkChangeEvent) => void): Unsubscribe;
  onUpdateProgress(listener: (event: UpdateProgressEvent) => void): Unsubscribe;
  onUpdateResult(listener: (event: UpdateResultEvent) => void): Unsubscribe;
}

export type ManagedBy = 'fdroid' | 'obtainium' | 'play' | 'accrescent' | 'store';
export interface InstallSource {
  installer: string | null;
  managedBy: ManagedBy | null;
  /** The installed versionCode (base * 10 + ABI digit), or null when it cannot be read. */
  versionCode?: number | null;
  /**
   * Whether this copy is signed with the release key. "foreign": another key (a CI or pull request build, a fork, an
   * F-Droid build installed by hand), so Android would refuse every release over it. "unknown": unreadable.
   */
  signer?: 'release' | 'foreign' | 'unknown';
}
export interface UpdateScheduleConfig {
  autoCheck: boolean;
  mode: 'ask' | 'download' | 'auto';
  skippedVersion: string | null;
  wifiOnly: boolean;
  vpnOnly: boolean;
}
/** A release the background check picked: the same fields as UpdateInfo in utils/update/check.ts. */
export interface BackgroundRelease {
  version: string;
  tag: string;
  notes: string;
  pageUrl: string;
  apkUrl: string;
  sha256: string;
  size: number;
  /** The APK's versionCode. */
  versionCode?: number;
  /** 0 when unknown. */
  minSdk?: number;
  mode?: 'signed' | 'backup' | 'manual';
}
/** What `checkUpdate` answers. */
export interface UpdateCheck {
  info: BackgroundRelease | null;
  /** `found`, `none`, `unverified` (the newest release's manifest doesn't check out) or `noKey` (no update key in this build). */
  reason: 'found' | 'none' | 'unverified' | 'noKey';
  /** The newest release this phone's Android is too old for, when it is newer than anything offered. */
  newerAndroid: { version: string; minSdk: number } | null;
  /** Base versionCodes of every release known to be pulled. */
  pulled: number[];
  /** `github` when the API couldn't answer and github.com's signed manifest did. */
  source?: 'api' | 'github';
}
export interface UpdateNetwork {
  connected: boolean;
  metered: boolean;
  vpn: boolean;
}
export interface UpdateProgressEvent {
  bytes: number;
  /** 0 when the server did not say. */
  total: number;
}
/** From the install session. `ok: true` carries `status`; `ok: false` carries a code and a plain message. */
export type UpdateResultEvent =
  | { ok: true; status: 'needs_user' | 'installed'; sessionId?: number; resultId?: number }
  | { ok: false; code: string; message: string; retryAt?: number; sessionId?: number; resultId?: number };

export type CodecSupport = 'hardware' | 'software' | 'none' | 'unknown';

/** Device decode and display support. Display fields are null when the phone cannot say. */
export interface PlaybackSupport {
  avc: CodecSupport;
  hevc: CodecSupport;
  /** HEVC Main10 profile. */
  hevc10: CodecSupport;
  av1: CodecSupport;
  /** AV1 Main10 profile. */
  av1_10: CodecSupport;
  vp9: CodecSupport;
  dolbyVision: CodecSupport;
  hdr10: boolean | null;
  hdr10plus: boolean | null;
  hlg: boolean | null;
  /** True only for the dev mock. Never set by the native probe. */
  mock?: boolean;
}

/**
 * One rule that is holding transfers right now, as Kotlin governance last judged it.
 * `tag` is the same string that lands in `pausedBy` (except `offline`, which torrents never carry).
 */
export type ActiveBlockTag =
  | 'wifi_only'
  | 'battery'
  | 'charging_only'
  | 'network_unvalidated'
  | 'vpn_required'
  | 'offline'
  | 'schedule'
  | 'storage_full'
  | 'seed_metered';

export interface ActiveBlock {
  tag: ActiveBlockTag;
  /** wifi_only: `metered` (on mobile data) or `ssid` (on a Wi-Fi network that is not in the allowed list). */
  cause?: 'metered' | 'ssid';
  /** battery: the cut-off from settings and the current level, both 0-100. */
  thresholdPct?: number;
  levelPct?: number;
  /** schedule: epoch ms when the schedule next allows transfers, or null when unknown. */
  resumesAtMs?: number | null;
  /** Epoch ms when this block started (Kotlin's clock). */
  sinceMs: number;
}

export type VideoQueueQuality = 'best' | '1080p' | '720p' | '480p' | '360p' | 'audio';

export interface VideoQueueRequest {
  title: string;
  pageUrl: string;
  quality: VideoQueueQuality;
  /** Audio queues only: the audio settings as they were when the queue started. Absent means the current settings. */
  audio?: {
    audioFormat: 'best' | 'original' | 'opus' | 'm4a' | 'mp3';
    audioQuality: 'best' | '160' | '128' | '96' | '64' | 'smallest';
    mp3Bitrate: 'variable' | '320' | '256' | '192' | '128' | '96';
  };
  folder?: string;
  /** How the queue's reads use your account. A saved queue only ever holds `auto` or `off`. */
  signIn?: 'auto' | 'off';
  /** The site the playlist read used your account for, or null. Required with `useAccount`. */
  usedSite?: string | null;
  /** "Use my account for these videos": Kotlin writes the queue's grant for `usedSite` before the queue. */
  useAccount?: boolean;
  entries: { id: string; title: string; url: string }[];
}

export type VideoQueueEntryResult =
  | 'waiting' | 'reading' | 'adding' | 'added' | 'duplicate' | 'failed' | 'timeout' | 'no_space' | 'stopped'
  /** The list stopped itself before this entry ran (see `listStoppedBy` on the queue). */
  | 'listStopped';

export interface VideoQueueEntry {
  id: string;
  title: string;
  url: string;
  result: VideoQueueEntryResult;
  /** The read's error code, set with `failed`. */
  code?: string | null;
  /** The site that asked for an account (`details.site`), set with a sign-in code. */
  site?: string | null;
  source?: SignInSource | null;
}

export interface VideoQueue {
  id: string;
  title: string;
  pageUrl: string;
  state: 'running' | 'stopped' | 'full' | 'done';
  total: number;
  done: number;
  entries: VideoQueueEntry[];
  /** The error code that made the list stop itself, and the site it concerned. Null for any other end. */
  listStoppedBy?: string | null;
  listStoppedSite?: string | null;
  /** `account` when the stop was `SIGN_IN_MISSING` (Try these with my account also runs the stopped entries). */
  stoppedWhy?: 'account' | 'other' | null;
  /** The site the playlist read used your account for, when it did. */
  usedSite?: string | null;
  /** True on a running queue that holds a grant to use your account (it shows Stop using my account). */
  usesAccount?: boolean;
  /** What the queue was started with, so a plain Try again keeps it. */
  quality?: VideoQueueQuality;
  /** The audio settings an Audio queue started with, so a plain Try again keeps them. */
  audio?: VideoQueueRequest['audio'];
  signIn?: 'auto' | 'off';
  folder?: string | null;
}

export interface VideoJob {
  id: string;
  url: string;
  title: string;
  state: 'waiting' | 'reading' | 'adding' | 'failed';
  /** Null until the job failed. */
  code: string | null;
  /** Kotlin's own text for the debug log. Never shown: the held line comes from `code` (and `site`, `source`). */
  message: string | null;
  /** The site that asked for an account, set with a sign-in code. */
  site?: string | null;
  source?: SignInSource | null;
  action: 'choose_videos' | 'open_browser' | 'try_again' | 'free_space' | 'show' | 'update' | string;
}

// region sign-in for video sites
/** How a read uses your account: `auto` (the list decides), `on` (this read, from a tap) or `off`. */
export type SignInMode = 'auto' | 'on' | 'off';
export type SignInSource = 'browser' | 'file';

/** What a read's answer says about your account. */
export interface SignInUse {
  /** The answer came from a read with your account. */
  used: boolean;
  /** `youtube.com`. */
  site: string;
  /** Null when not used. */
  source: SignInSource | null;
  /** `youtube.com` only: yt-dlp warned that the account cookies were rotated. */
  stale: boolean;
}

export type SignInStatusWord = 'signedIn' | 'notSignedIn' | 'signedInHere' | 'notSignedInYet' | 'file' | 'private';

export interface SignInStatus {
  site: string;
  listed: boolean;
  /** You answered No to the next-time question. */
  declined: boolean;
  /** Maglev knows you're signed in. */
  known: boolean;
  status: SignInStatusWord;
  browser: { available: boolean; found: boolean; signedIn: boolean | null; here: boolean };
  file: { covers: boolean; unreadable: boolean };
  /** The fallback private-browsing marker is set. */
  privateActive: boolean;
  /** `youtube.com` only. */
  stale: boolean;
}

export interface SignInSite {
  site: string;
  status: SignInStatusWord;
  addedAt: number;
}

export interface CookiesFileInfo {
  importedAt: number;
  sites: string[];
  cookies: number;
  unreadable: boolean;
}
// endregion sign-in for video sites

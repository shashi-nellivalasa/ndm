import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import type {
  ActiveBlock,
  AddDebridOptions,
  AddTorrentOptions,
  BlocklistState,
  DebridAccount,
  DebridAccountState,
  DebridCheck,
  DebridConnectStart,
  DebridConnectState,
  DebridJob,
  DebridJobAction,
  DebridService,
  Detail,
  DownloadOptions,
  DownloadSnapshot,
  EffectiveConfig,
  EngineResult,
  FileHealthEntry,
  FilePriorityEntry,
  FeedAutomationConfig,
  FreeSpace,
  GovernanceConfig,
  HealthTag,
  Metadata,
  NativeConfig,
  NetworkState,
  PickFolderResult,
  ResolveActivity,
  ResolveFilesAction,
  ScheduleConfig,
  Snapshot,
  SortPreviewRequest,
  SortPreviewResult,
  StorageStatus,
  StreamProbe,
  SubtitleHashResult,
  SubtitleSaveResult,
  SubtitleZipEntry,
  TelemetryEvent,
  TorrentCompletedEvent,
  TorrentLimits,
  TrackersAdded,
  Unsubscribe,
  UrlProbe,
} from './MaglevEngine.types.ts';
import type { MaglevSettings } from './MaglevSettings.types.ts';
import { camelizeKeys, snakeizeKeys } from './snapshotMapping.ts';
import { toGovernance, toNativeConfig } from './toNativeConfig.ts';

function withDebugMessage<T>(res: T): T {
  const r = res as Record<string, unknown> | null;
  if (r && typeof r === 'object' && r.ok === false && typeof r.message === 'string') {
    const { message, ...rest } = r;
    return { ...rest, debugMessage: message } as T;
  }
  return res;
}

function normalizeEnvelope<T>(raw: unknown): EngineResult<T> {
  const camel = camelizeKeys<Record<string, unknown>>(raw);
  return withDebugMessage(camel) as EngineResult<T>;
}

export function toEffectiveConfig(snake: Record<string, unknown>): EngineResult<EffectiveConfig> {
  const { restart_pending, blocklist, ...config } = snake;
  const b = (blocklist ?? {}) as { state?: unknown; rules?: unknown };
  const state: BlocklistState = b.state === 'on' || b.state === 'unreadable' ? b.state : 'off';
  const rules = typeof b.rules === 'number' && b.rules > 0 ? Math.floor(b.rules) : 0;
  return {
    ...(config as unknown as NativeConfig),
    ok: true,
    restartPending: restart_pending === true,
    blocklist: { state, rules },
  } as EngineResult<EffectiveConfig>;
}

export interface HttpFetchResult {
  ok: boolean;
  status: number;
  url: string;
  headers: Record<string, string>;
  text?: string | null;
  bodyBase64?: string | null;
  error?: string | null;
}

class TauriMaglevBridge {
  private lastConfig: NativeConfig | null = null;
  private initialized = false;

  async init(settings: MaglevSettings): Promise<EngineResult<{ streamPort: number; configWarning: string | null; torrents: number }>> {
    const nativeCfg = toNativeConfig(settings);
    this.lastConfig = nativeCfg;
    const downloadDir = settings.downloadFolder?.uri || settings.storage.defaultPath || null;
    const raw = await invoke<Record<string, unknown>>('init_engine', {
      configJson: JSON.stringify(nativeCfg),
      downloadDir: downloadDir && !downloadDir.startsWith('/storage/emulated') ? downloadDir : null,
    });
    const res = normalizeEnvelope<{ streamPort: number; configWarning: string | null; torrents: number }>(raw);
    if (res.ok) {
      this.initialized = true;
      await this.setGovernance(toGovernance(settings)).catch(() => {});
      await invoke('filters_init_default').catch(() => {});
    }
    return res;
  }

  isInitialized(): boolean {
    return this.initialized;
  }

  async shutdown(): Promise<EngineResult> {
    this.initialized = false;
    return normalizeEnvelope(await invoke('shutdown_engine'));
  }

  async restartEngine(settings: MaglevSettings): Promise<EngineResult> {
    await this.shutdown();
    return this.init(settings);
  }

  async version(): Promise<{ engine: string; version: string }> {
    return invoke('engine_version');
  }

  async listTorrents(): Promise<
    EngineResult<{
      torrents: Snapshot[];
      downloads: DownloadSnapshot[];
      debridJobs: DebridJob[];
      debridAccounts: DebridAccountState[];
    }>
  > {
    return normalizeEnvelope(await invoke('list_torrents'));
  }

  async getDetail(id: string): Promise<EngineResult<Detail>> {
    return normalizeEnvelope(await invoke('get_detail', { id }));
  }

  async getPieceBitfield(id: string): Promise<number[]> {
    return invoke<number[]>('get_piece_bitfield', { id });
  }

  async streamUrl(id: string, fileIndex: number): Promise<EngineResult<{ url: string; mime: string }>> {
    return normalizeEnvelope(await invoke('stream_url', { id, fileIndex }));
  }

  async resolveMetadata(source: string, timeoutMs = 45_000): Promise<EngineResult<Metadata>> {
    return normalizeEnvelope(await invoke('resolve_metadata', { source, timeoutMs }));
  }

  async getResolveActivity(infoHash: string): Promise<EngineResult<ResolveActivity>> {
    return normalizeEnvelope(await invoke('resolve_activity', { infoHash }));
  }

  async cancelResolve(infoHash: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('cancel_resolve', { infoHash }));
  }

  async addTorrent(
    source: string,
    options: AddTorrentOptions = {},
  ): Promise<EngineResult<{ id: string; infoHash: string }>> {
    const snakeOpts = snakeizeKeys(options);
    return normalizeEnvelope(await invoke('add_torrent', { source, optionsJson: JSON.stringify(snakeOpts) }));
  }

  async pause(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('pause_torrent', { id }));
  }

  async resume(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('resume_torrent', { id }));
  }

  async resumeAnyway(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('resume_anyway_torrent', { id }));
  }

  async recheck(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('recheck_torrent', { id }));
  }

  async delete(id: string, deleteFiles: boolean): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('delete_torrent', { id, deleteFiles }));
  }

  async pauseAll(): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('pause_all'));
  }

  async resumeAll(): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('resume_all'));
  }

  async setIncludedFiles(id: string, indices: number[]): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('set_included_files', { id, indicesJson: JSON.stringify(indices) }));
  }

  async setFilePriorities(id: string, priorities: FilePriorityEntry[]): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('set_file_priorities', { id, prioritiesJson: JSON.stringify(priorities) }));
  }

  async removeFiles(id: string, indices: number[]): Promise<EngineResult<{ freedBytes: number }>> {
    return normalizeEnvelope(await invoke('remove_files', { id, indicesJson: JSON.stringify(indices) }));
  }

  async reannounce(id: string): Promise<EngineResult<{ retryAfterSecs?: number }>> {
    return normalizeEnvelope(await invoke('reannounce_torrent', { id }));
  }

  async addTrackers(id: string, urls: string[]): Promise<EngineResult<TrackersAdded>> {
    return normalizeEnvelope(await invoke('add_trackers', { id, urlsJson: JSON.stringify(urls) }));
  }

  async removeTracker(id: string, url: string): Promise<EngineResult<{ announced: boolean }>> {
    return normalizeEnvelope(await invoke('remove_tracker', { id, url }));
  }

  async exportTorrent(id: string, destPath: string): Promise<EngineResult<{ path: string; name: string; folder: string; bytes: number }>> {
    return normalizeEnvelope(await invoke('export_torrent', { id, destPath }));
  }

  async setTorrentLimits(id: string, limits: TorrentLimits): Promise<EngineResult> {
    const payload = { down_bps: limits.downBps, up_bps: limits.upBps };
    return normalizeEnvelope(await invoke('set_torrent_limits', { id, limitsJson: JSON.stringify(payload) }));
  }

  async moveStorage(id: string, destDir: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('move_storage', { id, destDir }));
  }

  async setGlobalLimits(downBps: number, upBps: number): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('set_global_limits', { downBps, upBps }));
  }

  async applyConfig(settings: MaglevSettings): Promise<EngineResult<{ restartRequired: boolean }>> {
    const cfg = toNativeConfig(settings);
    this.lastConfig = cfg;
    await this.setGovernance(toGovernance(settings)).catch(() => {});
    return normalizeEnvelope(await invoke('apply_config', { configJson: JSON.stringify(cfg) }));
  }

  async getEffectiveConfig(): Promise<EngineResult<EffectiveConfig>> {
    const raw = await invoke<Record<string, unknown>>('get_effective_config');
    if (raw && raw.ok === false) return normalizeEnvelope(raw);
    return toEffectiveConfig(raw);
  }

  async scanFileHealth(): Promise<EngineResult<{ changed: number }>> {
    return normalizeEnvelope(await invoke('scan_file_health_now'));
  }

  async fileHealth(id: string): Promise<EngineResult<{ files: FileHealthEntry[] }>> {
    return normalizeEnvelope(await invoke('file_health', { id }));
  }

  async setHealth(id: string, tag: HealthTag | ''): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('set_health', { id, tag }));
  }

  async resolveFiles(id: string, action: ResolveFilesAction, indices: number[], dir: string): Promise<EngineResult> {
    return normalizeEnvelope(
      await invoke('resolve_files', { id, action, indicesJson: JSON.stringify(indices), dir }),
    );
  }

  // ---- URL & Stream Downloads ----

  async probeUrl(url: string, options: DownloadOptions = {}, timeoutMs = 15_000): Promise<EngineResult<UrlProbe>> {
    return normalizeEnvelope(await invoke('probe_url', { url, optionsJson: JSON.stringify(options), timeoutMs }));
  }

  async probeStream(url: string, options: DownloadOptions = {}, timeoutMs = 20_000): Promise<EngineResult<StreamProbe>> {
    return normalizeEnvelope(await invoke('probe_stream', { url, optionsJson: JSON.stringify(options), timeoutMs }));
  }

  async addDownload(url: string, options: DownloadOptions = {}): Promise<EngineResult<{ id: string }>> {
    return normalizeEnvelope(await invoke('add_download', { url, optionsJson: JSON.stringify(options) }));
  }

  async pauseDownload(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('pause_download', { id }));
  }

  async resumeDownload(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('resume_download', { id }));
  }

  async resumeDownloadAnyway(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('resume_download_anyway', { id }));
  }

  async retryDownload(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('retry_download', { id }));
  }

  async removeDownload(id: string, deleteFiles: boolean): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('remove_download', { id, deleteFiles }));
  }

  async refreshDownloadUrl(id: string, url: string, options: DownloadOptions = {}): Promise<EngineResult> {
    return normalizeEnvelope(
      await invoke('refresh_download_url', { id, url, optionsJson: JSON.stringify(options) }),
    );
  }

  async allowLanHost(id: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('allow_lan_host', { id }));
  }

  async setDownloadLimits(id: string, downLimitBps: number): Promise<EngineResult> {
    return normalizeEnvelope(
      await invoke('set_download_limits', { id, jsonStr: JSON.stringify({ down_limit_bps: downLimitBps }) }),
    );
  }

  async sortPreview(request: SortPreviewRequest): Promise<SortPreviewResult> {
    return invoke('sort_preview', { requestJson: JSON.stringify(request) });
  }

  async getFreeSpace(path?: string): Promise<EngineResult<FreeSpace>> {
    return normalizeEnvelope(await invoke('check_free_space', { path: path ?? null }));
  }

  async getStorageStatus(): Promise<StorageStatus> {
    const res = await invoke<{ defaultPath: string; fallback: boolean; safLost: boolean }>('get_storage_status');
    return { path: res.defaultPath, fallback: res.fallback, safLost: res.safLost };
  }

  async pickFolder(initialPath?: string | null): Promise<PickFolderResult> {
    const selected = await openDialog({ directory: true, multiple: false, defaultPath: initialPath ?? undefined });
    if (!selected || typeof selected !== 'string') return { cancelled: true };
    const name = selected.split(/[/\\]/).filter(Boolean).pop() || selected;
    return { ok: true, uri: selected, path: selected, displayName: name, mode: 'direct' };
  }

  async pickTorrentFile(): Promise<string | null> {
    const selected = await openDialog({
      multiple: false,
      filters: [{ name: 'Torrent', extensions: ['torrent'] }],
    });
    return typeof selected === 'string' ? selected : null;
  }

  async pickCookiesFile(): Promise<string | null> {
    const selected = await openDialog({
      multiple: false,
      filters: [{ name: 'Cookies', extensions: ['txt'] }],
    });
    return typeof selected === 'string' ? selected : null;
  }

  async setDownloadFolder(path: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('set_download_folder', { path }));
  }

  async setGovernance(config: GovernanceConfig): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('set_governance', { config }));
  }

  async setSchedule(config: ScheduleConfig): Promise<EngineResult> {
    const tzOffsetMinutes = -new Date().getTimezoneOffset();
    return normalizeEnvelope(await invoke('set_schedule', { config: { ...config, tzOffsetMinutes } }));
  }

  async setFeedAutomation(config: FeedAutomationConfig): Promise<EngineResult> {
    await invoke('kv_set', { key: 'maglev.feeds.automation.config.v1', value: JSON.stringify(config) });
    return { ok: true };
  }

  async getActiveBlocks(): Promise<ActiveBlock[]> {
    return invoke('get_active_blocks');
  }

  async getNetworkState(): Promise<EngineResult<NetworkState>> {
    return normalizeEnvelope(await invoke('get_network_state'));
  }

  async openPath(path: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('open_path', { path }));
  }

  async revealPath(path: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('reveal_path', { path }));
  }

  // ---- Debrid ----

  async debridAccounts(): Promise<EngineResult<{ accounts: DebridAccount[] }>> {
    return normalizeEnvelope(await invoke('debrid_accounts'));
  }

  async debridConnectStart(service: DebridService): Promise<EngineResult<DebridConnectStart>> {
    return normalizeEnvelope(await invoke('debrid_signin_start', { service }));
  }

  async debridConnectPoll(service: DebridService): Promise<EngineResult<{ state: DebridConnectState; name?: string | null }>> {
    return normalizeEnvelope(await invoke('debrid_signin_poll', { service }));
  }

  async debridConnectCancel(service: DebridService): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('debrid_signin_cancel', { service }));
  }

  async debridSaveKey(service: DebridService, key: string): Promise<EngineResult<{ name: string | null }>> {
    return normalizeEnvelope(await invoke('debrid_check_key', { service, key }));
  }

  async debridDisconnect(service: DebridService): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('debrid_set_token', { service, token: '' }));
  }

  async debridRefreshAccount(service: DebridService): Promise<EngineResult<{ account: DebridAccount }>> {
    const res = normalizeEnvelope<DebridAccount>(await invoke('debrid_account', { service }));
    if (!res.ok) return res;
    return { ok: true, account: res as unknown as DebridAccount };
  }

  async debridCheck(service: DebridService, source: string): Promise<EngineResult<DebridCheck>> {
    return normalizeEnvelope(await invoke('debrid_check', { service, source }));
  }

  async addDebridTorrent(source: string, options: AddDebridOptions): Promise<EngineResult<{ jobId: string }>> {
    return normalizeEnvelope(
      await invoke('debrid_add', { source, optionsJson: JSON.stringify(snakeizeKeys(options)) }),
    );
  }

  async debridJobAction(jobId: string, action: DebridJobAction): Promise<EngineResult<{ magnet?: string }>> {
    return normalizeEnvelope(await invoke('debrid_job_action', { jobId, action }));
  }

  async debridChooseFiles(jobId: string, files: 'all' | string[]): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('debrid_choose_files', { jobId, filesJson: JSON.stringify(files) }));
  }

  async debridToTorrent(jobId: string): Promise<EngineResult<{ torrentId: string }>> {
    return normalizeEnvelope(await invoke('debrid_to_torrent', { jobId }));
  }

  async debridRefreshLink(jobId: string): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('debrid_refresh_link', { jobId }));
  }

  // ---- HTTP Proxy, Subtitles, Video Sites, Filters, Browser ----

  async httpFetch(req: {
    url: string;
    method?: string;
    headers?: Record<string, string>;
    body?: string;
    timeoutMs?: number;
    binary?: boolean;
  }): Promise<HttpFetchResult> {
    return invoke('http_fetch', { req });
  }

  async subtitleHash(path: string): Promise<SubtitleHashResult> {
    const res = await invoke<{ ok: boolean; hash?: string; bytes?: number; code?: string; message?: string }>(
      'subtitle_hash',
      { path },
    );
    if (!res.ok || !res.hash) throw Object.assign(new Error(res.message || 'Hash failed'), { code: res.code || 'IO' });
    return { hash: res.hash, bytes: res.bytes ?? 0 };
  }

  async saveSubtitle(
    videoPath: string,
    fileName: string,
    base64Data: string,
    replace: boolean,
  ): Promise<SubtitleSaveResult> {
    const res = await invoke<{ ok: boolean; path?: string; code?: string; message?: string }>('save_subtitle', {
      videoPath,
      fileName,
      base64Data,
      replace,
    });
    if (!res.ok || !res.path) {
      throw Object.assign(new Error(res.message || 'Save failed'), { code: res.code || 'CANT_WRITE' });
    }
    return { path: res.path };
  }

  async unzipSubtitles(base64Zip: string): Promise<SubtitleZipEntry[]> {
    const res = await invoke<{ ok: boolean; entries?: SubtitleZipEntry[]; code?: string; message?: string }>(
      'unzip_subtitles',
      { base64Zip },
    );
    if (!res.ok) throw Object.assign(new Error(res.message || 'Unzip failed'), { code: res.code || 'ARCHIVE_UNSAFE' });
    return res.entries ?? [];
  }

  async verifyListSignature(body: string, sigB64: string): Promise<boolean> {
    return invoke<boolean>('verify_list_signature', { body, sigB64 });
  }

  async videoSitesResolve(url: string, readId?: string, signIn = 'auto'): Promise<EngineResult<{ json: string; readAt: number }>> {
    return normalizeEnvelope(await invoke('video_sites_resolve', { url, readId: readId ?? null, signIn }));
  }

  async videoSitesResolvePlaylist(
    url: string,
    start = 1,
    readId?: string,
    signIn = 'auto',
  ): Promise<EngineResult<{ json: string }>> {
    return normalizeEnvelope(
      await invoke('video_sites_resolve_playlist', { url, start, readId: readId ?? null, signIn }),
    );
  }

  async videoSitesCancel(readId: string): Promise<EngineResult<{ killed: boolean }>> {
    return normalizeEnvelope(await invoke('video_sites_cancel', { readId }));
  }

  async videoSitesStatus(): Promise<{
    version: string | null;
    lastCheckAt: number | null;
    ffmpegAvailable: boolean;
    ytdlpAvailable: boolean;
  }> {
    return invoke('video_sites_status');
  }

  async videoSitesUpdate(): Promise<{ ok: boolean; status: string; version: string | null }> {
    return invoke('video_sites_update');
  }

  async videoSitesDownload(params: {
    url: string;
    formatSpec: string;
    outputDir?: string | null;
    audioFormat?: string | null;
    title?: string | null;
  }): Promise<EngineResult<{ id: string }>> {
    return normalizeEnvelope(await invoke('video_sites_download', params));
  }

  async importCookiesFile(filePath: string): Promise<EngineResult<{ sites: string[]; cookies: number; skipped: number }>> {
    return normalizeEnvelope(await invoke('sign_in_import_cookies', { filePath }));
  }

  async removeCookiesFile(): Promise<EngineResult> {
    return normalizeEnvelope(await invoke('sign_in_remove_cookies'));
  }

  async getSignInSites(): Promise<EngineResult<{ sites: unknown[]; file: unknown }>> {
    return normalizeEnvelope(await invoke('sign_in_sites'));
  }

  // ---- Events ----

  onTelemetry(listener: (event: TelemetryEvent) => void): Unsubscribe {
    return subscribeTauriEvent('maglev://telemetry', (raw) => {
      listener(camelizeKeys<TelemetryEvent>(raw));
    });
  }

  onTorrentCompleted(listener: (event: TorrentCompletedEvent) => void): Unsubscribe {
    return subscribeTauriEvent('maglev://torrent-completed', (raw) => {
      listener(camelizeKeys<TorrentCompletedEvent>(raw));
    });
  }

  onBlocksChanged(listener: (blocks: ActiveBlock[]) => void): Unsubscribe {
    return subscribeTauriEvent('maglev://blocks', (raw) => {
      listener(camelizeKeys<ActiveBlock[]>(raw));
    });
  }

  onVideoJobDone(
    listener: (event: { id: string; url: string; title: string | null; ok: boolean }) => void,
  ): Unsubscribe {
    return subscribeTauriEvent('maglev://video-job-done', (raw) => {
      listener(camelizeKeys<{ id: string; url: string; title: string | null; ok: boolean }>(raw));
    });
  }

  getLastConfig(): NativeConfig | null {
    return this.lastConfig;
  }
}

export function subscribeTauriEvent<T = unknown>(eventName: string, handler: (payload: T) => void): UnlistenFn {
  let active = true;
  let unlisten: UnlistenFn | null = null;
  void listen<T>(eventName, (ev) => {
    if (active) handler(ev.payload);
  }).then((fn) => {
    if (!active) fn();
    else unlisten = fn;
  });
  return () => {
    active = false;
    unlisten?.();
  };
}

export const maglevBridge = new TauriMaglevBridge();

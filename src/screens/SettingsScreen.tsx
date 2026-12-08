import { invoke } from '@tauri-apps/api/core';
import { useEffect, useMemo, useState } from 'preact/hooks';
import { FONT_STYLES, type FontStyleName } from '../constants/fontStyles.ts';
import { accents, type AccentName } from '../constants/theme.ts';
import { useEngine } from '../context/EngineContext.tsx';
import { useSettings } from '../context/SettingsContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import type {
  AppearanceMode,
  DebridService,
  EffectiveConfig,
  EncryptionMode,
  PeerTimeoutMins,
  SeedingDurationLimit,
  SeedingRatioLimit,
} from '../engine/MaglevEngine.types.ts';
import { SORT_CATEGORY_IDS } from '../engine/MaglevSettings.types.ts';
import { kvGet, kvSet, secretGet, secretSet } from '../engine/kv.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';
import { backupFileName, buildBackup, serializeBackup } from '../utils/backup/export.ts';
import { PREF_KEYS } from '../utils/backup/format.ts';
import { restoreBackup } from '../utils/backup/import.ts';
import { parseBackup } from '../utils/backup/migrate.ts';
import { PRESETS, type PresetId } from '../utils/prefs/assistant.ts';
import { useSearchPrefs } from '../utils/prefs/search.ts';
import { PROVIDERS } from '../utils/search/aggregate.ts';
import { getStatsStore } from '../utils/stats/index.ts';
import { openSubtitlesPrefs, useOpenSubtitlesPrefs } from '../utils/subtitles/opensubtitlesApp.ts';
import { probeOpenSubtitlesKey } from '../utils/subtitles/providers/opensubtitles.ts';
import { SUBTITLE_PROVIDERS } from '../utils/subtitles/providers/index.ts';
import { PixelIcon } from '../components/PixelIcon.tsx';
import {
  loadAssistantUiPrefs,
  saveAssistantUiPrefs,
  type AssistantUiPrefs,
} from './AssistantScreen.tsx';

type SectionId =
  | 'interface'
  | 'storage'
  | 'speed'
  | 'network'
  | 'videosites'
  | 'subtitles'
  | 'search'
  | 'debrid'
  | 'browser'
  | 'assistant'
  | 'backup'
  | 'about';

const SECTIONS: { id: SectionId; label: string; desc: string }[] = [
  { id: 'interface', label: 'Interface', desc: 'Theme, accent, font style, cards' },
  { id: 'storage', label: 'Storage & folders', desc: 'Download folder, sort by type' },
  { id: 'speed', label: 'Speed & queue', desc: 'Bandwidth caps, active slots, seeding' },
  { id: 'network', label: 'Network & rules', desc: 'Port, DHT, proxy, Wi-Fi, schedule' },
  { id: 'videosites', label: 'Video sites', desc: 'yt-dlp binary, ffmpeg, cookies.txt' },
  { id: 'subtitles', label: 'Subtitles', desc: 'Languages, 21 sources, OpenSubtitles' },
  { id: 'search', label: 'Search sources', desc: '40+ public sites, Torznab indexers' },
  { id: 'debrid', label: 'Debrid services', desc: 'TorBox, Real-Debrid, AllDebrid, Offcloud' },
  { id: 'browser', label: 'Browser & ad blocking', desc: 'Filter lists, pop-ups, history' },
  { id: 'assistant', label: 'Assistant', desc: 'OpenRouter, API key, models' },
  { id: 'backup', label: 'Backup & restore', desc: 'Export or restore settings and transfers' },
  { id: 'about', label: 'About & licenses', desc: 'Version, GPL-3.0, open-source credits' },
];

export function SettingsScreen({ onAssistantToggle }: { onAssistantToggle: () => void }) {
  const { settings, updateSettings } = useSettings();
  const { colors } = useTheme();
  const { rawTorrents, downloads, restartEngine, showNotice, refreshNow } = useEngine();
  const [searchPrefs, updateSearchPrefs] = useSearchPrefs();
  const osPrefs = useOpenSubtitlesPrefs();

  const [section, setSection] = useState<SectionId>('interface');
  const [mobileView, setMobileView] = useState<'list' | 'detail'>('list');
  const [filter, setFilter] = useState('');
  const [effCfg, setEffCfg] = useState<EffectiveConfig | null>(null);
  const [ytStatus, setYtStatus] = useState<{
    version: string | null;
    ffmpegAvailable: boolean;
    ytdlpAvailable: boolean;
  } | null>(null);
  const [ytUpdating, setYtUpdating] = useState(false);

  // Assistant prefs
  const [asstPrefs, setAsstPrefs] = useState<AssistantUiPrefs>(() => loadAssistantUiPrefs());
  const [asstKey, setAsstKey] = useState('');
  const [osKeyInput, setOsKeyInput] = useState('');

  // Torznab form
  const [tzName, setTzName] = useState('');
  const [tzUrl, setTzUrl] = useState('');
  const [tzKey, setTzKey] = useState('');

  // Debrid API key input
  const [debridSvc, setDebridSvc] = useState<DebridService>('torbox');
  const [debridKey, setDebridKey] = useState('');

  // Filter lists state
  const [filterBusy, setFilterBusy] = useState(false);

  useEffect(() => {
    void maglevBridge.getEffectiveConfig().then((r) => {
      if (r.ok) setEffCfg(r);
    });
    void maglevBridge.videoSitesStatus().then(setYtStatus).catch(() => {});
    void secretGet('assistant.apiKey').then((k) => {
      if (k) setAsstKey(k);
    });
  }, [settings]);

  const visibleSections = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return SECTIONS;
    return SECTIONS.filter((s) => s.label.toLowerCase().includes(q) || s.desc.toLowerCase().includes(q));
  }, [filter]);

  async function pickDownloadFolder() {
    const picked = await maglevBridge.pickFolder(settings.downloadFolder?.uri || settings.storage.defaultPath);
    if ('cancelled' in picked || !picked.uri) return;
    const r = await maglevBridge.setDownloadFolder(picked.uri);
    if (r.ok) {
      updateSettings({ downloadFolder: picked, storage: { ...settings.storage, defaultPath: picked.uri } });
      showNotice(`Downloads save to ${picked.displayName}.`, { tone: 'success' });
    } else {
      showNotice(r.debugMessage || "Couldn't use that folder.", { tone: 'danger' });
    }
  }

  async function importCookies() {
    const path = await maglevBridge.pickCookiesFile();
    if (!path) return;
    const r = await maglevBridge.importCookiesFile(path);
    if (r.ok) showNotice(`Imported ${r.cookies} cookies for ${r.sites.length} sites.`, { tone: 'success' });
    else showNotice(r.debugMessage || "Couldn't read cookies file.", { tone: 'danger' });
  }

  async function compileRecommendedLists() {
    setFilterBusy(true);
    try {
      const res = await invoke<{ ok: boolean; bytes?: number; ms?: number; message?: string }>(
        'filters_download_and_compile',
        {
          epoch: Date.now(),
          lists: [
            ['easylist', 'https://easylist.to/easylist/easylist.txt', 'standard', false],
            ['easyprivacy', 'https://easylist.to/easylist/easyprivacy.txt', 'standard', false],
            ['hagezi-pro', 'https://cdn.jsdelivr.net/gh/hagezi/dns-blocklists@latest/adblock/pro.txt', 'standard', false],
          ],
        },
      );
      if (res.ok) {
        showNotice(`Compiled filter lists (${Math.round((res.bytes ?? 0) / 1024)} KB in ${res.ms} ms).`, { tone: 'success' });
      } else {
        showNotice(res.message || "Couldn't compile filter lists.", { tone: 'danger' });
      }
    } catch (e) {
      showNotice(e instanceof Error ? e.message : "Couldn't compile filter lists.", { tone: 'danger' });
    } finally {
      setFilterBusy(false);
    }
  }

  async function exportBackupFile() {
    const stats = await (await getStatsStore()).exportSection();
    const backup = await buildBackup({
      appVersion: '1.4.0',
      now: () => Date.now(),
      settings,
      readPref: (k) => {
        const raw = kvGet(k);
        return raw ? JSON.parse(raw) : undefined;
      },
      torrents: rawTorrents,
      downloads,
      torrentData: async (id) => {
        const d = await maglevBridge.getDetail(id);
        if (!d.ok) return null;
        return {
          trackers: d.trackers.map((t) => t.url),
          files: d.files.map((f) => ({ index: f.index, included: f.included })),
        };
      },
      stats,
    });
    const text = serializeBackup(backup);
    const blob = new Blob([text], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = backupFileName(Date.now());
    a.click();
    URL.revokeObjectURL(url);
    showNotice('Exported NDM backup (API keys excluded).', { tone: 'success' });
  }

  async function importBackupFile(file: File) {
    try {
      const raw = JSON.parse(await file.text());
      const parsed = parseBackup(raw);
      if (!parsed.ok) {
        showNotice(parsed.message, { tone: 'danger' });
        return;
      }
      const res = await restoreBackup(
        parsed.backup,
        new Set(['settings', 'search', 'feeds', 'schedule', 'assistant', 'torrents', 'downloads', 'stats']),
        {
          engine: {
            addTorrent: (src, opts) => maglevBridge.addTorrent(src, opts),
            addDownload: (u, opts) => maglevBridge.addDownload(u, opts),
            recheck: (id) => maglevBridge.recheck(id),
            resume: (id) => maglevBridge.resume(id),
            resumeDownload: (id) => maglevBridge.resumeDownload(id),
          },
          folderExists: () => true,
          existingHashes: new Set(rawTorrents.map((t) => t.id.toLowerCase())),
          existingUrls: downloads.map((d) => d.urlDisplay),
          currentSettings: settings,
          applySettings: (s) => updateSettings(s),
          applyPref: (k, v) => kvSet(k, JSON.stringify(v)),
          applyStats: async (sec) => (await getStatsStore()).importSection(sec),
        },
      );
      await refreshNow();
      showNotice(
        `Restored settings, ${res.torrentsAdded} torrents, and ${res.downloadsAdded} downloads.`,
        { tone: 'success' },
      );
    } catch {
      showNotice("Couldn't read that backup file.", { tone: 'danger' });
    }
  }

  const activeSectionMeta = SECTIONS.find((s) => s.id === section) ?? SECTIONS[0];

  return (
    <div class="settings-layout" data-mobile-view={mobileView}>
      {/* Settings navigation */}
      <div class="settings-rail">
        <input
          class="field"
          placeholder="Search settings"
          value={filter}
          onInput={(e) => setFilter((e.target as HTMLInputElement).value)}
        />
        <div class="stack-xs">
          {visibleSections.map((s) => (
            <button
              key={s.id}
              class={`card-compact row-interactive ${section === s.id ? 'selected' : ''}`}
              style={{ textAlign: 'left', padding: '12px' }}
              onClick={() => {
                setSection(s.id);
                setMobileView('detail');
              }}
            >
              <div style={{ fontWeight: 500, fontSize: 13, color: section === s.id ? colors.accentText : colors.text }}>
                {s.label}
              </div>
              <div style={{ fontSize: 12, color: colors.textMuted, marginTop: 2 }}>{s.desc}</div>
            </button>
          ))}
        </div>
      </div>

      {/* Section detail panel */}
      <div class="settings-detail">
        <button
          class="btn btn-secondary btn-sm settings-mobile-back"
          onClick={() => setMobileView('list')}
        >
          <PixelIcon name="back" size={16} /> All settings · {activeSectionMeta.label}
        </button>

        {effCfg?.restartPending && (
          <div class="banner" style={{ borderColor: colors.warning }}>
            <PixelIcon name="warning" size={20} color={colors.warning} />
            <span style={{ flex: 1, minWidth: 180, fontSize: 13 }}>Some network changes take effect after restarting the engine.</span>
            <button class="btn btn-primary btn-sm" onClick={() => void restartEngine()}>Restart now</button>
          </div>
        )}

        {section === 'interface' && (
          <div class="card stack-md">
            <h3 class="heading" style={{ fontSize: 16 }}>Interface</h3>
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Theme</div>
              <div class="row">
                {(['oled', 'dim', 'light', 'system'] as AppearanceMode[]).map((m) => (
                  <button
                    key={m}
                    class={`pill ${settings.appearance.mode === m ? 'active' : ''}`}
                    onClick={() => updateSettings({ appearance: { ...settings.appearance, mode: m } })}
                  >
                    {m === 'oled' ? 'OLED' : m.charAt(0).toUpperCase() + m.slice(1)}
                  </button>
                ))}
              </div>
            </div>
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Accent colour</div>
              <div class="row">
                {(Object.keys(accents) as AccentName[]).map((a) => (
                  <button
                    key={a}
                    class={`pill ${settings.appearance.accent === a ? 'active' : ''}`}
                    onClick={() => updateSettings({ appearance: { ...settings.appearance, accent: a } })}
                  >
                    <span
                      style={{
                        display: 'inline-block',
                        width: 8,
                        height: 8,
                        borderRadius: 999,
                        background: accents[a].bright,
                      }}
                    />
                    {a.charAt(0).toUpperCase() + a.slice(1)}
                  </button>
                ))}
              </div>
            </div>
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Font style</div>
              <div class="row">
                {FONT_STYLES.map((fs: FontStyleName) => (
                  <button
                    key={fs}
                    class={`pill ${settings.appearance.fontStyle === fs ? 'active' : ''}`}
                    onClick={() => updateSettings({ appearance: { ...settings.appearance, fontStyle: fs } })}
                  >
                    {fs.charAt(0).toUpperCase() + fs.slice(1)}
                  </button>
                ))}
              </div>
            </div>
            <ToggleRow
              label="Show file icons on transfer rows"
              checked={settings.appearance.showFileIcons}
              onToggle={(v) => updateSettings({ appearance: { ...settings.appearance, showFileIcons: v } })}
            />
          </div>
        )}

        {section === 'storage' && (
          <div class="card stack-md">
            <h3 class="heading" style={{ fontSize: 16 }}>Storage & folders</h3>
            <div class="row-between">
              <div style={{ minWidth: 0, flex: '1 1 200px' }}>
                <div style={{ fontSize: 12, color: colors.textMuted }}>Download folder</div>
                <div class="mono" style={{ fontSize: 13, wordBreak: 'break-all' }}>
                  {settings.downloadFolder?.uri || settings.storage.defaultPath}
                </div>
              </div>
              <button class="btn btn-secondary btn-sm" onClick={() => void pickDownloadFolder()}>Change</button>
            </div>
            <ToggleRow
              label="Sort downloads into subfolders by type"
              checked={settings.storage.sortByType.enabled}
              onToggle={(v) =>
                updateSettings({
                  storage: {
                    ...settings.storage,
                    sortByType: { ...settings.storage.sortByType, enabled: v },
                  },
                })
              }
            />
            {settings.storage.sortByType.enabled && (
              <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(140px, 1fr))', gap: 8 }}>
                {SORT_CATEGORY_IDS.map((cat) => (
                  <div key={cat}>
                    <div style={{ fontSize: 12, color: colors.textMuted, marginBottom: 4 }}>{cat}</div>
                    <input
                      class="field mono"
                      value={settings.storage.sortByType.folders[cat]}
                      onInput={(e) =>
                        updateSettings({
                          storage: {
                            ...settings.storage,
                            sortByType: {
                              ...settings.storage.sortByType,
                              folders: {
                                ...settings.storage.sortByType.folders,
                                [cat]: (e.target as HTMLInputElement).value,
                              },
                            },
                          },
                        })
                      }
                    />
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {section === 'speed' && (
          <div class="card stack-md">
            <h3 class="heading" style={{ fontSize: 16 }}>Speed & queue</h3>
            <NumberRow
              label="Download speed limit (KB/s, 0 = unlimited)"
              value={Math.round(settings.bandwidth.downloadLimitBytesPerSec / 1024)}
              onCommit={(v) =>
                updateSettings({
                  bandwidth: {
                    ...settings.bandwidth,
                    downloadPreset: v > 0 ? 'CUSTOM' : 'UNLIMITED',
                    downloadLimitBytesPerSec: v * 1024,
                  },
                })
              }
            />
            <NumberRow
              label="Upload speed limit (KB/s, 0 = unlimited)"
              value={Math.round(settings.bandwidth.uploadLimitBytesPerSec / 1024)}
              onCommit={(v) =>
                updateSettings({
                  bandwidth: {
                    ...settings.bandwidth,
                    uploadPreset: v > 0 ? 'CUSTOM' : 'UNLIMITED',
                    uploadLimitBytesPerSec: v * 1024,
                  },
                })
              }
            />
            <NumberRow
              label="Max active downloads"
              value={settings.bandwidth.maxActiveDownloads}
              onCommit={(v) => updateSettings({ bandwidth: { ...settings.bandwidth, maxActiveDownloads: Math.max(1, v) } })}
            />
            <NumberRow
              label="Max active seeds"
              value={settings.bandwidth.maxActiveUploads}
              onCommit={(v) => updateSettings({ bandwidth: { ...settings.bandwidth, maxActiveUploads: Math.max(0, v) } })}
            />
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Seed ratio limit</div>
              <div class="row">
                {([0, 1.0, 1.5, 2.0, 3.0] as SeedingRatioLimit[]).map((r) => (
                  <button
                    key={r}
                    class={`pill ${settings.bandwidth.seedingRatioLimit === r ? 'active' : ''}`}
                    onClick={() => updateSettings({ bandwidth: { ...settings.bandwidth, seedingRatioLimit: r } })}
                  >
                    {r === 0 ? 'Unlimited' : `${r}x`}
                  </button>
                ))}
              </div>
            </div>
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Stop seeding after</div>
              <div class="row">
                {([0, 3600, 21600, 86400] as SeedingDurationLimit[]).map((d) => (
                  <button
                    key={d}
                    class={`pill ${settings.bandwidth.seedingDurationLimitSeconds === d ? 'active' : ''}`}
                    onClick={() => updateSettings({ bandwidth: { ...settings.bandwidth, seedingDurationLimitSeconds: d } })}
                  >
                    {d === 0 ? 'Never' : `${d / 3600}h`}
                  </button>
                ))}
              </div>
            </div>
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Stop waiting for peers after</div>
              <div class="row">
                {([10, 30, 60, 360, 0] as PeerTimeoutMins[]).map((m) => (
                  <button
                    key={m}
                    class={`pill ${settings.bandwidth.peerTimeoutMins === m ? 'active' : ''}`}
                    onClick={() => updateSettings({ bandwidth: { ...settings.bandwidth, peerTimeoutMins: m } })}
                  >
                    {m === 0 ? 'Never' : `${m}m`}
                  </button>
                ))}
              </div>
            </div>
          </div>
        )}

        {section === 'network' && (
          <div class="card stack-md">
            <h3 class="heading" style={{ fontSize: 16 }}>Network & rules</h3>
            <NumberRow
              label="Listening port (0 = random)"
              value={settings.network.listeningPort}
              onCommit={(v) => updateSettings({ network: { ...settings.network, listeningPort: v } })}
            />
            <ToggleRow
              label="UPnP port mapping"
              checked={settings.network.upnpEnabled}
              onToggle={(v) => updateSettings({ network: { ...settings.network, upnpEnabled: v } })}
            />
            <ToggleRow
              label="DHT (Distributed Hash Table)"
              checked={settings.network.dhtEnabled}
              onToggle={(v) => updateSettings({ network: { ...settings.network, dhtEnabled: v } })}
            />
            <ToggleRow
              label="Local peer discovery (LSD)"
              checked={settings.network.lsdEnabled}
              onToggle={(v) => updateSettings({ network: { ...settings.network, lsdEnabled: v } })}
            />
            <ToggleRow
              label="Wi-Fi only (pause on metered network)"
              checked={settings.network.wifiOnly}
              onToggle={(v) => updateSettings({ network: { ...settings.network, wifiOnly: v } })}
            />
            <div class="stack-xs">
              <div style={{ fontSize: 12, color: colors.textMuted }}>Encryption</div>
              <div class="row">
                {(['REQUIRED', 'PREFERRED', 'DISABLED'] as EncryptionMode[]).map((e) => (
                  <button
                    key={e}
                    class={`pill ${settings.network.encryption === e ? 'active' : ''}`}
                    onClick={() => updateSettings({ network: { ...settings.network, encryption: e } })}
                  >
                    {e.charAt(0) + e.slice(1).toLowerCase()}
                  </button>
                ))}
              </div>
            </div>
            <ToggleRow
              label="Use SOCKS5 proxy"
              checked={settings.network.proxy.enabled}
              onToggle={(v) =>
                updateSettings({ network: { ...settings.network, proxy: { ...settings.network.proxy, enabled: v } } })
              }
            />
            {settings.network.proxy.enabled && (
              <div class="row">
                <input
                  class="field mono"
                  style={{ flex: '1 1 160px' }}
                  placeholder="127.0.0.1"
                  value={settings.network.proxy.host}
                  onInput={(e) =>
                    updateSettings({
                      network: { ...settings.network, proxy: { ...settings.network.proxy, host: (e.target as HTMLInputElement).value } },
                    })
                  }
                />
                <input
                  class="field mono"
                  style={{ width: 96 }}
                  value={String(settings.network.proxy.port)}
                  onInput={(e) =>
                    updateSettings({
                      network: {
                        ...settings.network,
                        proxy: { ...settings.network.proxy, port: Number((e.target as HTMLInputElement).value) || 1080 },
                      },
                    })
                  }
                />
              </div>
            )}
          </div>
        )}

        {section === 'videosites' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Video sites (yt-dlp & cookies)</h3>
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
              yt-dlp: {ytStatus?.version ? ytStatus.version : 'Not installed'} · ffmpeg:{' '}
              {ytStatus?.ffmpegAvailable ? 'Detected on PATH/bin' : 'Not detected (needed for MP3/muxing)'}
            </div>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button
                class="btn btn-primary"
                disabled={ytUpdating}
                onClick={async () => {
                  setYtUpdating(true);
                  const r = await maglevBridge.videoSitesUpdate();
                  setYtUpdating(false);
                  if (r.status === 'updated') {
                    showNotice(`Installed yt-dlp ${r.version ?? ''}.`, { tone: 'success' });
                    setYtStatus(await maglevBridge.videoSitesStatus());
                  } else {
                    showNotice("Couldn't download yt-dlp.", { tone: 'danger' });
                  }
                }}
              >
                {ytUpdating ? 'Downloading yt-dlp…' : ytStatus?.ytdlpAvailable ? 'Update yt-dlp' : 'Install yt-dlp'}
              </button>
              <button class="btn btn-secondary" onClick={() => void importCookies()}>
                Import cookies.txt
              </button>
              <button
                class="btn btn-ghost"
                onClick={async () => {
                  await maglevBridge.removeCookiesFile();
                  showNotice('Removed cookies.txt.', { tone: 'info' });
                }}
              >
                Remove cookies
              </button>
            </div>
          </div>
        )}

        {section === 'subtitles' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Subtitles (21 sources + OpenSubtitles)</h3>
            <ToggleRow
              label="Enable subtitle search"
              checked={settings.subtitles.enabled}
              onToggle={(v) => updateSettings({ subtitles: { ...settings.subtitles, enabled: v } })}
            />
            <div class="row">
              <input
                class="field mono"
                style={{ flex: '1 1 200px' }}
                placeholder="OpenSubtitles.com API key (optional)"
                value={osKeyInput}
                onInput={(e) => setOsKeyInput((e.target as HTMLInputElement).value)}
              />
              <button
                class="btn btn-secondary"
                onClick={async () => {
                  const key = osKeyInput.trim();
                  if (!key) return;
                  const probe = await probeOpenSubtitlesKey({ apiKey: key });
                  if (!probe.ok) {
                    showNotice(probe.message, { tone: 'danger' });
                    return;
                  }
                  const saved = await openSubtitlesPrefs.saveTestedKey(key, {
                    remaining: probe.remaining,
                    limit: probe.limit,
                    resetAt: probe.resetAt,
                  });
                  if (!saved) {
                    showNotice("Couldn't save the API key. Try again.", { tone: 'danger' });
                    return;
                  }
                  setOsKeyInput('');
                  showNotice('Saved OpenSubtitles key.', { tone: 'success' });
                }}
              >
                Save key
              </button>
            </div>
            <div style={{ fontSize: 12, color: colors.textMuted }}>
              OpenSubtitles state: <span class="mono">{osPrefs.keyState}</span>
            </div>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(180px, 1fr))', gap: 6 }}>
              {SUBTITLE_PROVIDERS.map((p) => {
                const on = settings.subtitles.sourceEnabled[p.id] ?? p.enabledByDefault;
                return (
                  <ToggleRow
                    key={p.id}
                    label={p.name}
                    checked={on}
                    onToggle={(v) =>
                      updateSettings({
                        subtitles: {
                          ...settings.subtitles,
                          sourceEnabled: { ...settings.subtitles.sourceEnabled, [p.id]: v },
                        },
                      })
                    }
                  />
                );
              })}
            </div>
          </div>
        )}

        {section === 'search' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Search sources ({PROVIDERS.length} built-in)</h3>
            <ToggleRow
              label="Warn on sources known for unverified uploads"
              checked={searchPrefs.warnUnsafe}
              onToggle={(v) => updateSearchPrefs({ warnUnsafe: v })}
            />
            <ToggleRow
              label="Enable adult sources"
              checked={searchPrefs.adult}
              onToggle={(v) => updateSearchPrefs({ adult: v })}
            />
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <input
                class="field"
                style={{ flex: 1, minWidth: 120 }}
                placeholder="Torznab / Jackett name"
                value={tzName}
                onInput={(e) => setTzName((e.target as HTMLInputElement).value)}
              />
              <input
                class="field mono"
                style={{ flex: 2, minWidth: 180 }}
                placeholder="Torznab endpoint URL"
                value={tzUrl}
                onInput={(e) => setTzUrl((e.target as HTMLInputElement).value)}
              />
              <input
                class="field mono"
                style={{ flex: 1, minWidth: 120 }}
                placeholder="API key"
                value={tzKey}
                onInput={(e) => setTzKey((e.target as HTMLInputElement).value)}
              />
              <button
                class="btn btn-primary"
                onClick={async () => {
                  if (!tzName.trim() || !tzUrl.trim()) return;
                  const id = `tz-${Date.now()}`;
                  const { setTorznabApiKey } = await import('../utils/prefs/search.ts');
                  if (tzKey.trim()) await setTorznabApiKey(id, tzKey.trim());
                  updateSearchPrefs({
                    torznab: [
                      ...searchPrefs.torznab,
                      { id, name: tzName.trim(), url: tzUrl.trim(), categories: ['all'] },
                    ],
                    enabled: [...searchPrefs.enabled, `torznab:${id}`],
                  });
                  setTzName('');
                  setTzUrl('');
                  setTzKey('');
                  showNotice('Added Torznab source.', { tone: 'success' });
                }}
              >
                Add indexer
              </button>
            </div>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(175px, 1fr))', gap: 6, maxHeight: 280, overflowY: 'auto' }}>
              {PROVIDERS.map((p) => {
                const on = searchPrefs.enabled.includes(p.id);
                return (
                  <ToggleRow
                    key={p.id}
                    label={p.name}
                    checked={on}
                    onToggle={(v) =>
                      updateSearchPrefs({
                        enabled: v
                          ? [...searchPrefs.enabled, p.id]
                          : searchPrefs.enabled.filter((x) => x !== p.id),
                      })
                    }
                  />
                );
              })}
            </div>
          </div>
        )}

        {section === 'debrid' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Debrid services (Experimental)</h3>
            <ToggleRow
              label="Use debrid services"
              checked={settings.debrid.enabled === true}
              onToggle={(v) => updateSettings({ debrid: { ...settings.debrid, enabled: v } })}
            />
            <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
              {(['torbox', 'realdebrid', 'alldebrid', 'offcloud'] as DebridService[]).map((svc) => (
                <button
                  key={svc}
                  class={`pill ${debridSvc === svc ? 'active' : ''}`}
                  onClick={() => setDebridSvc(svc)}
                >
                  {svc}
                </button>
              ))}
            </div>
            <div class="row">
              <input
                class="field mono"
                style={{ flex: '1 1 200px' }}
                type="password"
                placeholder={`Paste ${debridSvc} API key`}
                value={debridKey}
                onInput={(e) => setDebridKey((e.target as HTMLInputElement).value)}
              />
              <button
                class="btn btn-primary"
                onClick={async () => {
                  const r = await maglevBridge.debridSaveKey(debridSvc, debridKey.trim());
                  if (r.ok) {
                    setDebridKey('');
                    showNotice(`Connected ${debridSvc}${r.name ? ` (${r.name})` : ''}.`, { tone: 'success' });
                  } else {
                    showNotice(r.debugMessage || 'Invalid debrid key.', { tone: 'danger' });
                  }
                }}
              >
                Connect
              </button>
              <button
                class="btn btn-ghost"
                onClick={async () => {
                  await maglevBridge.debridDisconnect(debridSvc);
                  showNotice(`Disconnected ${debridSvc}.`, { tone: 'info' });
                }}
              >
                Disconnect
              </button>
            </div>
          </div>
        )}

        {section === 'browser' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Browser & ad blocking</h3>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button class="btn btn-primary" disabled={filterBusy} onClick={() => void compileRecommendedLists()}>
                {filterBusy ? 'Downloading & compiling lists…' : 'Update EasyList + EasyPrivacy + HaGeZi'}
              </button>
              <button
                class="btn btn-secondary"
                onClick={async () => {
                  await invoke('history_clear', { sinceMs: null });
                  showNotice('Cleared browsing history.', { tone: 'info' });
                }}
              >
                Clear history
              </button>
            </div>
          </div>
        )}

        {section === 'assistant' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Assistant</h3>
            <ToggleRow
              label="Show Assistant tab"
              checked={asstPrefs.enabled}
              onToggle={(v) => {
                const next = { ...asstPrefs, enabled: v };
                setAsstPrefs(next);
                saveAssistantUiPrefs(next);
                onAssistantToggle();
              }}
            />
            <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
              {PRESETS.map((p) => (
                <button
                  key={p.id}
                  class={`pill ${asstPrefs.baseUrl === p.baseUrl ? 'active' : ''}`}
                  onClick={() => {
                    const next = { ...asstPrefs, baseUrl: p.baseUrl, model: p.defaultModel };
                    setAsstPrefs(next);
                    saveAssistantUiPrefs(next);
                  }}
                >
                  {p.label}
                </button>
              ))}
            </div>
            <input
              class="field mono"
              placeholder="Base URL"
              value={asstPrefs.baseUrl}
              onInput={(e) => {
                const next = { ...asstPrefs, baseUrl: (e.target as HTMLInputElement).value };
                setAsstPrefs(next);
                saveAssistantUiPrefs(next);
              }}
            />
            <input
              class="field mono"
              placeholder="Model ID (e.g. openrouter/free)"
              value={asstPrefs.model}
              onInput={(e) => {
                const next = { ...asstPrefs, model: (e.target as HTMLInputElement).value };
                setAsstPrefs(next);
                saveAssistantUiPrefs(next);
              }}
            />
            <div class="row">
              <input
                class="field mono"
                style={{ flex: '1 1 200px' }}
                type="password"
                placeholder="API key (stored locally, never exported)"
                value={asstKey}
                onInput={(e) => setAsstKey((e.target as HTMLInputElement).value)}
              />
              <button
                class="btn btn-primary"
                onClick={async () => {
                  await secretSet('assistant.apiKey', asstKey.trim());
                  showNotice('Saved assistant API key.', { tone: 'success' });
                }}
              >
                Save key
              </button>
            </div>
          </div>
        )}

        {section === 'backup' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>Backup & restore</h3>
            <div style={{ fontSize: 13, color: colors.textMuted }}>
              Exports settings, search sources, feeds, schedule rules, transfers, and stats into one JSON file. API keys are never exported.
            </div>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button class="btn btn-primary" onClick={() => void exportBackupFile()}>
                Export backup
              </button>
              <label class="btn btn-secondary" style={{ cursor: 'pointer' }}>
                Import backup
                <input
                  type="file"
                  accept=".json,.ndm,.maglev"
                  style={{ display: 'none' }}
                  onChange={(e) => {
                    const f = (e.target as HTMLInputElement).files?.[0];
                    if (f) void importBackupFile(f);
                  }}
                />
              </label>
            </div>
          </div>
        )}

        {section === 'about' && (
          <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <h3 class="heading" style={{ fontSize: 16 }}>NDM — Nexus Download Manager (Tauri + Rust + Preact)</h3>
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>Version 1.4.0 · License: GPL-3.0-only</div>
            <div style={{ fontSize: 13, color: colors.textMuted, lineHeight: 1.6 }}>
              Built on Kaos599/Maglev: Rust <code>maglev-core</code> + <code>librqbit</code> BitTorrent engine,{' '}
              <code>adblock-rust</code> filter engine, <code>yt-dlp</code> video extractor, LAME MP3 encoder, and Pixelarticons.
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function ToggleRow({
  label,
  checked,
  onToggle,
}: {
  label: string;
  checked: boolean;
  onToggle: (next: boolean) => void;
}) {
  return (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12, padding: '4px 0' }}>
      <span style={{ fontSize: 13 }}>{label}</span>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        class={`switch-track ${checked ? 'on' : ''}`}
        onClick={() => onToggle(!checked)}
      >
        <span class="switch-knob" />
      </button>
    </div>
  );
}

function NumberRow({
  label,
  value,
  onCommit,
}: {
  label: string;
  value: number;
  onCommit: (v: number) => void;
}) {
  const [draft, setDraft] = useState(String(value));
  useEffect(() => setDraft(String(value)), [value]);
  return (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
      <span style={{ fontSize: 13 }}>{label}</span>
      <input
        class="field mono"
        style={{ width: 110 }}
        value={draft}
        onInput={(e) => setDraft((e.target as HTMLInputElement).value)}
        onBlur={() => {
          const n = Math.max(0, Math.floor(Number(draft) || 0));
          onCommit(n);
        }}
      />
    </div>
  );
}

import {
  AUTO_RETRY_DELAYS,
  DEFAULT_PEER_TIMEOUT_MINS,
  DEFAULT_SETTINGS,
  PEER_TIMEOUT_OPTIONS,
  SETTINGS_SCHEMA_VERSION,
  type AccentName,
  type DownloadFolder,
  type MaglevSettings,
} from './MaglevSettings.types.ts';
import { kvGet, kvSet } from './kv.ts';
import { sanitizeSortByType } from './sortFolders.ts';

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function mergeWithDefaults<T>(defaults: T, stored: unknown): T {
  if (!isPlainObject(defaults)) {
    if (Array.isArray(defaults)) return (Array.isArray(stored) ? stored : defaults) as T;
    return (typeof stored === typeof defaults ? stored : defaults) as T;
  }
  const out: Record<string, unknown> = {};
  const src = isPlainObject(stored) ? stored : {};
  for (const key of Object.keys(defaults)) {
    out[key] = mergeWithDefaults((defaults as Record<string, unknown>)[key], src[key]);
  }
  return out as T;
}

function sanitizeFolder(v: unknown): DownloadFolder | null {
  if (!isPlainObject(v) || typeof v.uri !== 'string' || !v.uri) return null;
  return {
    uri: v.uri,
    displayName: typeof v.displayName === 'string' ? v.displayName : v.uri,
    mode: v.mode === 'staging' ? 'staging' : 'direct',
  };
}

const LANGUAGE_TAG = /^[a-z]{2}(?:-[A-Za-z0-9]{2,4})?$/;

function sanitizeSubtitles(v: unknown): MaglevSettings['subtitles'] {
  const d = DEFAULT_SETTINGS.subtitles;
  const o = isPlainObject(v) ? v : {};
  const languages: string[] = [];
  if (Array.isArray(o.languages)) {
    for (const l of o.languages) {
      if (typeof l === 'string' && LANGUAGE_TAG.test(l) && !languages.includes(l)) languages.push(l);
    }
  }
  const sourceEnabled: Record<string, boolean> = {};
  if (isPlainObject(o.sourceEnabled)) {
    for (const [id, on] of Object.entries(o.sourceEnabled)) {
      if (typeof on === 'boolean') sourceEnabled[id] = on;
    }
  }
  return {
    enabled: o.enabled !== false,
    languages,
    hearingImpaired:
      o.hearingImpaired === 'prefer' || o.hearingImpaired === 'avoid' ? o.hearingImpaired : d.hearingImpaired,
    sourceEnabled,
    privacyAck: o.privacyAck === true,
    autoNewVideos: o.autoNewVideos === true,
  };
}

function sanitizeDebrid(v: unknown): MaglevSettings['debrid'] {
  const d = DEFAULT_SETTINGS.debrid;
  const o = isPlainObject(v) ? v : {};
  return {
    enabled: typeof o.enabled === 'boolean' ? o.enabled : d.enabled,
    downloadWith:
      o.downloadWith === 'maglev' ||
      o.downloadWith === 'torbox' ||
      o.downloadWith === 'alldebrid' ||
      o.downloadWith === 'realdebrid' ||
      o.downloadWith === 'offcloud'
        ? o.downloadWith
        : d.downloadWith,
    notCached: o.notCached === 'fetch' || o.notCached === 'maglev' || o.notCached === 'ask' ? o.notCached : d.notCached,
    removeDone: typeof o.removeDone === 'boolean' ? o.removeDone : d.removeDone,
  };
}

const ACCENT_NAMES: readonly AccentName[] = ['lime', 'cyan', 'pink', 'orange', 'violet', 'blue', 'amber', 'mint'];

export function migrateSettings(raw: unknown): MaglevSettings {
  const defaults: MaglevSettings = JSON.parse(JSON.stringify(DEFAULT_SETTINGS));
  const body = isPlainObject(raw) && isPlainObject(raw.settings) ? raw.settings : raw;
  const merged = mergeWithDefaults(defaults, body);
  const version = isPlainObject(raw) && typeof raw.version === 'number' ? raw.version : 0;
  if (version < 4 && merged.bandwidth.maxConnectionsPerTorrent === 40) merged.bandwidth.maxConnectionsPerTorrent = 60;
  if (!ACCENT_NAMES.includes(merged.appearance.accent)) merged.appearance.accent = 'lime';
  if (!['clean', 'retro', 'mono'].includes(merged.appearance.fontStyle)) merged.appearance.fontStyle = 'clean';
  if (merged.appearance.showSpeedTotals !== true) merged.appearance.showSpeedTotals = false;
  if (merged.appearance.swipeActions !== false) merged.appearance.swipeActions = true;
  if (merged.appearance.showFileIcons !== false) merged.appearance.showFileIcons = true;
  if (merged.bandwidth.autoRetry !== 'off' && merged.bandwidth.autoRetry !== 'after') merged.bandwidth.autoRetry = 'after';
  if (!AUTO_RETRY_DELAYS.includes(merged.bandwidth.autoRetryDelayMin)) merged.bandwidth.autoRetryDelayMin = 5;
  if (!PEER_TIMEOUT_OPTIONS.includes(merged.bandwidth.peerTimeoutMins)) {
    merged.bandwidth.peerTimeoutMins = DEFAULT_PEER_TIMEOUT_MINS;
  }
  merged.debrid = sanitizeDebrid(isPlainObject(body) ? body.debrid : null);
  merged.subtitles = sanitizeSubtitles(isPlainObject(body) ? body.subtitles : null);
  merged.downloadFolder = sanitizeFolder(isPlainObject(body) ? body.downloadFolder : null);
  const rawStorage = isPlainObject(body) && isPlainObject(body.storage) ? body.storage : null;
  merged.storage.sortByType = sanitizeSortByType(rawStorage?.sortByType).value;
  return merged;
}

type SettingsListener = (settings: MaglevSettings) => void;

export class MaglevSettingsStore {
  private static instance: MaglevSettingsStore;
  private settings: MaglevSettings;
  private listeners: Set<SettingsListener> = new Set();
  private storageKey = 'maglev.settings.v1';

  private constructor() {
    this.settings = this.load();
  }

  public static getInstance(): MaglevSettingsStore {
    if (!MaglevSettingsStore.instance) {
      MaglevSettingsStore.instance = new MaglevSettingsStore();
    }
    return MaglevSettingsStore.instance;
  }

  public reload(): MaglevSettings {
    this.settings = this.load();
    this.notifyListeners();
    return this.settings;
  }

  public getSettings(): MaglevSettings {
    return this.settings;
  }

  public updateSettings(
    updater: Partial<MaglevSettings> | ((prev: MaglevSettings) => Partial<MaglevSettings>),
  ): MaglevSettings {
    const patch = typeof updater === 'function' ? updater(this.settings) : updater;
    this.settings = {
      onboarded: patch.onboarded ?? this.settings.onboarded,
      downloadFolder: patch.downloadFolder !== undefined ? patch.downloadFolder : this.settings.downloadFolder,
      appearance: { ...this.settings.appearance, ...(patch.appearance || {}) },
      storage: { ...this.settings.storage, ...(patch.storage || {}) },
      bandwidth: { ...this.settings.bandwidth, ...(patch.bandwidth || {}) },
      network: {
        ...this.settings.network,
        ...(patch.network || {}),
        proxy: {
          ...this.settings.network.proxy,
          ...(patch.network?.proxy || {}),
        },
      },
      power: { ...this.settings.power, ...(patch.power || {}) },
      subtitles: { ...this.settings.subtitles, ...(patch.subtitles || {}) },
      debrid: { ...this.settings.debrid, ...(patch.debrid || {}) },
    };
    this.notifyListeners();
    this.persist();
    return this.settings;
  }

  public resetToDefaults(): MaglevSettings {
    this.settings = JSON.parse(JSON.stringify(DEFAULT_SETTINGS));
    this.notifyListeners();
    this.persist();
    return this.settings;
  }

  public subscribe(listener: SettingsListener): () => void {
    this.listeners.add(listener);
    listener(this.settings);
    return () => {
      this.listeners.delete(listener);
    };
  }

  private notifyListeners(): void {
    const snap = this.settings;
    this.listeners.forEach((fn) => {
      try {
        fn(snap);
      } catch {
        // isolate listener failures
      }
    });
  }

  private load(): MaglevSettings {
    try {
      const raw = kvGet(this.storageKey);
      if (raw) return migrateSettings(JSON.parse(raw));
    } catch {
      // fall through
    }
    return JSON.parse(JSON.stringify(DEFAULT_SETTINGS));
  }

  private persist(): void {
    kvSet(this.storageKey, JSON.stringify({ version: SETTINGS_SCHEMA_VERSION, settings: this.settings }));
  }
}

export const settingsStore = MaglevSettingsStore.getInstance();

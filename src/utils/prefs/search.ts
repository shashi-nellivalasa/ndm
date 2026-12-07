import { useSyncExternalStore } from 'react';
import { kvGet, kvSet, secretGet, secretRemove, secretSet } from './kv.ts';
import type { Category } from '../search/types';
import { PROVIDERS } from '../search/aggregate.ts';
import { clearAllClearances, hydrateClearances, listClearances, onClearancesChange } from '../search/clearance.ts';
import type { Clearance } from '../search/clearance.ts';

/** One user-added Torznab source. */
export interface TorznabConfig {
  /** Bare uuid. The provider id used in `enabled` / `useFor` is `torznab:<id>`. */
  id: string;
  name: string;
  url: string;
  categories: Category[];
}

export interface SearchPrefs {
  enabled: string[];
  useFor: Record<string, Category[]>;
  mirrorOverride: Record<string, string>;
  adult: boolean;
  /** With adult on, adult sources and rows also show in an All search. Off, they show only under the Adult chip. */
  adultInAll: boolean;
  /** Hide results from uploaders without a trusted status (TPB). */
  trustedUploadersOnly: boolean;
  /** Mark results whose every source is known for fake or harmful uploads. */
  warnUnsafe: boolean;
  /**
   * Watches offer Download for a new copy that only risky sources list. Off by default: such a copy is still
   * announced, but the notification opens Search, where it carries its warning.
   */
  watchRiskySources: boolean;
  waitSeconds: 5 | 8 | 15;
  limit: 25 | 50 | 100;
  hideDead: boolean;
  /** Lines of a result name before the ellipsis. 0 shows the full name. UI only; never reaches the engine. */
  resultNameLines: 0 | 1 | 2 | 3;
  sort: 'best' | 'seeders' | 'newest' | 'size' | 'name';
  lastCategory: Category;
  recents: string[];
  torznab: TorznabConfig[];
  /** Hosts the user passed a Cloudflare check on. Cookies live in the WebView jar, never here. */
  clearances: Clearance[];
  /** Sources that last answered with a Cloudflare check; they need the user to open the site once. */
  needsCheck: string[];
  /** When the user last closed the "needs a quick check" line (ms since epoch, 0 = never). */
  fixHintDismissedAt: number;
  /** Sources from LATER_DEFAULTS already switched on once for this install; turning one off afterwards sticks. */
  defaultsAdded: string[];
  /** Sources from REMOVED_DEFAULTS already switched off once for this install; turning one back on afterwards sticks. */
  defaultsRemoved: string[];
  /** Set once an install that still had the old "Most shared" default has moved to Best match. After that the choice sticks. */
  sortMigrated: boolean;
}

/**
 * Sources that became defaults after first release. A saved source list never picks up new defaults by itself,
 * so each of these is switched on once for existing installs. Only safe, trusted sources become defaults.
 */
export const LATER_DEFAULTS: readonly string[] = ['gutenberg', 'librivox'];

/**
 * Sources that stopped being defaults. Existing installs have them in a saved list, so each is switched off once;
 * turning it back on afterwards sticks.
 */
export const REMOVED_DEFAULTS: readonly string[] = ['torrentscsv'];

const KEY = 'maglev.search.prefs.v2';
const LEGACY_RECENTS_KEY = 'maglev.search.recents.v1';
const MAX_RECENTS = 8;

const CATEGORIES: readonly Category[] = ['all', 'movies', 'tv', 'anime', 'music', 'apps', 'games', 'books', 'other', 'adult'];
const SORTS = ['best', 'seeders', 'newest', 'size', 'name'] as const;

function defaultEnabled(): string[] {
  return PROVIDERS.filter((p) => p.enabledByDefault).map((p) => p.id);
}

function defaults(): SearchPrefs {
  return {
    enabled: defaultEnabled(),
    useFor: {},
    mirrorOverride: {},
    adult: false,
    adultInAll: false,
    trustedUploadersOnly: true,
    warnUnsafe: true,
    watchRiskySources: false,
    waitSeconds: 8,
    limit: 50,
    hideDead: true,
    resultNameLines: 2,
    sort: 'best',
    lastCategory: 'all',
    recents: [],
    torznab: [],
    clearances: [],
    needsCheck: [],
    fixHintDismissedAt: 0,
    defaultsAdded: [...LATER_DEFAULTS],
    defaultsRemoved: [...REMOVED_DEFAULTS],
    sortMigrated: true,
  };
}

function strings(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((s): s is string => typeof s === 'string') : [];
}

function categories(v: unknown): Category[] {
  return strings(v).filter((c): c is Category => (CATEGORIES as readonly string[]).includes(c));
}

function recordOf<T>(v: unknown, pick: (x: unknown) => T | null): Record<string, T> {
  const out: Record<string, T> = {};
  if (v && typeof v === 'object' && !Array.isArray(v)) {
    for (const [k, x] of Object.entries(v as Record<string, unknown>)) {
      const picked = pick(x);
      if (picked !== null) out[k] = picked;
    }
  }
  return out;
}

/** Tolerant parse: unknown or missing fields fall back to defaults. `enabled` missing means "seed from defaults". */
export function normalizeSearchPrefs(raw: unknown, legacyRecents: string[]): SearchPrefs {
  const d = defaults();
  const o = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  const recents = (Array.isArray(o.recents) ? strings(o.recents) : legacyRecents).slice(0, MAX_RECENTS);
  const torznab: TorznabConfig[] = Array.isArray(o.torznab)
    ? (o.torznab as unknown[]).flatMap((t) => {
        const x = t as Partial<TorznabConfig> | null;
        if (!x || typeof x.id !== 'string' || typeof x.name !== 'string' || typeof x.url !== 'string') return [];
        return [{ id: x.id, name: x.name, url: x.url, categories: categories(x.categories) }];
      })
    : [];
  const clearances: Clearance[] = Array.isArray(o.clearances)
    ? (o.clearances as unknown[]).flatMap((c) => {
        const x = c as Partial<Clearance> | null;
        if (!x || typeof x.host !== 'string' || !x.host || typeof x.userAgent !== 'string' || !x.userAgent) return [];
        return [{ host: x.host.toLowerCase(), userAgent: x.userAgent, at: typeof x.at === 'number' ? x.at : 0 }];
      })
    : [];
  // Switch on each later default once for installs that saved a source list before it existed.
  const savedAdded = strings(o.defaultsAdded);
  const hadList = Array.isArray(o.enabled);
  const enabled = hadList ? strings(o.enabled) : [...d.enabled];
  for (const id of LATER_DEFAULTS) {
    if (hadList && !savedAdded.includes(id) && !enabled.includes(id)) enabled.push(id);
  }
  const defaultsAdded = [...new Set([...savedAdded, ...LATER_DEFAULTS])];
  // Switch off each removed default once for installs that saved a source list while it was on.
  const savedRemoved = strings(o.defaultsRemoved);
  for (const id of REMOVED_DEFAULTS) {
    if (hadList && !savedRemoved.includes(id)) {
      const at = enabled.indexOf(id);
      if (at >= 0) enabled.splice(at, 1);
    }
  }
  const defaultsRemoved = [...new Set([...savedRemoved, ...REMOVED_DEFAULTS])];
  // An install that was never saved already has the new default; a saved one on "Most shared" moves once.
  const sortSaved = (SORTS as readonly unknown[]).includes(o.sort) ? (o.sort as SearchPrefs['sort']) : d.sort;
  const migrated = o.sortMigrated === true || Object.keys(o).length === 0;
  const sort = !migrated && sortSaved === 'seeders' ? 'best' : sortSaved;
  return {
    enabled,
    defaultsAdded,
    defaultsRemoved,
    sortMigrated: true,
    useFor: recordOf(o.useFor, (x) => (Array.isArray(x) ? categories(x) : null)),
    mirrorOverride: recordOf(o.mirrorOverride, (x) => (typeof x === 'string' && x ? x : null)),
    adult: o.adult === true,
    adultInAll: o.adultInAll === true,
    trustedUploadersOnly: o.trustedUploadersOnly !== false,
    warnUnsafe: o.warnUnsafe !== false,
    watchRiskySources: o.watchRiskySources === true,
    waitSeconds: o.waitSeconds === 5 || o.waitSeconds === 15 ? o.waitSeconds : 8,
    limit: o.limit === 25 || o.limit === 100 ? o.limit : 50,
    hideDead: o.hideDead !== false,
    resultNameLines: o.resultNameLines === 0 || o.resultNameLines === 1 || o.resultNameLines === 3 ? o.resultNameLines : 2,
    sort,
    lastCategory: (CATEGORIES as readonly unknown[]).includes(o.lastCategory) ? (o.lastCategory as Category) : 'all',
    recents,
    torznab,
    clearances,
    needsCheck: [...new Set(strings(o.needsCheck))],
    fixHintDismissedAt: typeof o.fixHintDismissedAt === 'number' && Number.isFinite(o.fixHintDismissedAt) && o.fixHintDismissedAt > 0 ? o.fixHintDismissedAt : 0,
  };
}

function readLegacyRecents(): string[] {
  try {
    const raw = kvGet(LEGACY_RECENTS_KEY);
    if (raw) return strings(JSON.parse(raw)).slice(0, MAX_RECENTS);
  } catch {
    // Legacy store unreadable: start with no recents.
  }
  return [];
}

let cache: SearchPrefs | null = null;
const listeners = new Set<() => void>();

function load(): SearchPrefs {
  if (cache) return cache;
  let parsed: unknown = null;
  let found = false;
  try {
    const raw = kvGet(KEY);
    if (raw) {
      parsed = JSON.parse(raw);
      found = true;
    }
  } catch {
    // Storage unavailable: use defaults for this session.
  }
  cache = normalizeSearchPrefs(parsed, found ? [] : readLegacyRecents());
  // Write the migration flags back at once so a later choice of "Most shared" is not migrated again.
  const flagged = found && !!parsed && typeof parsed === 'object' && (parsed as Record<string, unknown>).sortMigrated === true;
  if (!found || !flagged) persist(cache);
  hydrateClearances(cache.clearances);
  return cache;
}

// The HTTP layer drops a clearance when the host challenges again, and the solver adds one: mirror both into prefs.
onClearancesChange(() => {
  if (cache) updateSearchPrefs({ clearances: listClearances() });
});

/**
 * Forgets every cleared host (prefs and in-memory table). Returns the hosts so the caller can expire
 * their cookies in the WebView jar.
 */
export function clearSiteChecks(): Clearance[] {
  const had = clearAllClearances();
  updateSearchPrefs({ clearances: [] });
  return had;
}

function persist(p: SearchPrefs): void {
  try {
    kvSet(KEY, JSON.stringify(p));
  } catch {
    // Kept in memory only.
  }
}

/** Current prefs (synchronous). */
export function getSearchPrefs(): SearchPrefs {
  return load();
}

/**
 * Applies a change and notifies subscribers.
 * Turning `adult` off also disables every nsfw provider (TorrentSearch's model) and drops the adult category.
 */
export function updateSearchPrefs(change: Partial<SearchPrefs> | ((p: SearchPrefs) => Partial<SearchPrefs>)): SearchPrefs {
  const prev = load();
  const patch = typeof change === 'function' ? change(prev) : change;
  let next: SearchPrefs = { ...prev, ...patch };
  if (prev.adult && !next.adult) {
    const nsfw = new Set(PROVIDERS.filter((p) => p.nsfw).map((p) => p.id));
    next = {
      ...next,
      enabled: next.enabled.filter((id) => !nsfw.has(id)),
      lastCategory: next.lastCategory === 'adult' ? 'all' : next.lastCategory,
    };
  }
  cache = next;
  persist(next);
  listeners.forEach((l) => l());
  return next;
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

/** Reactive prefs plus the updater. */
export function useSearchPrefs(): [SearchPrefs, typeof updateSearchPrefs] {
  const prefs = useSyncExternalStore(subscribe, getSearchPrefs);
  return [prefs, updateSearchPrefs];
}

// ---- Recents (existing behaviour, now inside the prefs record) ----

/** Adds a query to the front, de-duplicating case-insensitively. Returns the new list. */
export function addRecentSearch(query: string): string[] {
  const q = query.trim();
  const current = load().recents;
  if (!q) return current;
  const recents = [q, ...current.filter((r) => r.toLowerCase() !== q.toLowerCase())].slice(0, MAX_RECENTS);
  return updateSearchPrefs({ recents }).recents;
}

/** Removes one recent search (case-insensitive). Returns the new list. */
export function removeRecentSearch(query: string): string[] {
  const q = query.trim().toLowerCase();
  return updateSearchPrefs({ recents: load().recents.filter((r) => r.toLowerCase() !== q) }).recents;
}

export function clearRecentSearches(): string[] {
  return updateSearchPrefs({ recents: [] }).recents;
}

// ---- Torznab API keys (expo-secure-store) ----

/** SecureStore keys allow only [A-Za-z0-9._-], so the key `torznab:<id>` is stored as `torznab.<id>`. */
function torznabKeyName(id: string): string {
  return `torznab.${id.replace(/[^A-Za-z0-9._-]/g, '_')}`;
}

export async function getTorznabApiKey(id: string): Promise<string> {
  try {
    return (await secretGet(torznabKeyName(id))) ?? '';
  } catch {
    return '';
  }
}

export async function setTorznabApiKey(id: string, apiKey: string): Promise<void> {
  await secretSet(torznabKeyName(id), apiKey);
}

export async function deleteTorznabApiKey(id: string): Promise<void> {
  try {
    await secretRemove(torznabKeyName(id));
  } catch {
    // Nothing stored.
  }
}

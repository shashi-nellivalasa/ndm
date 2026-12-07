/**
 * uBlock Origin's catalog of filter lists (its assets.json), as Maglev reads it. Pure: no React, no native module, so
 * Node tests and the snapshot script run it. A list from here is switched on by the user (or by Maglev's own rule for
 * the defaults and the phone's region) and is downloaded onto that phone only then; the APK carries just the names.
 *
 * Everything in the file comes from a third party, so it is read strictly: a size cap, https addresses only, ids of a
 * fixed shape under a prefix no Maglev list can have, known groups only, and never an entry that stands for one of
 * Maglev's own lists.
 */
import { utf8Length } from '../lists/schema.ts';

/** Every id from the catalog starts with this, so it can never be one of Maglev's own ids or a `custom-` address. */
export const UBO_PREFIX = 'ubo:';

/** The catalog file is capped at 512 KB (UTF-8 bytes). */
export const MAX_CATALOG_BYTES = 512 * 1024;
const MAX_LISTS = 200;
const TITLE_MAX = 80;
/** uBlock Origin writes some ids in capitals (`IND-0`); Maglev lower-cases them, so its own ids are `[a-z0-9_-]`. */
const KEY_RE = /^[A-Za-z0-9_-]{1,64}$/;
const ID_RE = /^[a-z0-9_-]{1,64}$/;

/** uBlock Origin's groups, in its order. `default` is its own built-in group; Maglev shows it with its own lists. */
export const UBO_GROUPS = ['default', 'ads', 'privacy', 'malware', 'annoyances', 'multipurpose', 'regions'] as const;
export type UboGroup = (typeof UBO_GROUPS)[number];

/**
 * uBlock Origin's own entries for lists Maglev already has as its own rows (the same texts), so they are shown once.
 * Maglev's own id wins: these are skipped, never added a second time under `ubo:`.
 */
const MAGLEV_EQUIVALENTS = new Set([
  'easylist',
  'easyprivacy',
  'ublock-filters',
  'ublock-badware',
  'ublock-privacy',
  'ublock-unbreak',
  'ublock-quick-fixes',
]);

/** One list of the catalog, as Settings and the download use it. */
export interface UboList {
  /** `ubo:<uBO id>`. */
  id: string;
  title: string;
  group: UboGroup;
  /** Language codes the list is for (regions mostly), lower case. */
  langs: string[];
  /** The address the text is downloaded from. https. */
  url: string;
  /** `hosts` for a hosts file, else `standard` (left out of the snapshot when standard). */
  format: 'standard' | 'hosts';
}

/**
 * A regional list's title is `<codes>: <name>` (`in lk np: IndianList`): the name and the codes, to show as text.
 * Any other title is the name alone.
 */
export function displayName(title: string): { name: string; codes: string[] } {
  const m = /^((?:[a-z]{2,3}\s+)*[a-z]{2,3}):\s*(.+)$/.exec(title);
  return m ? { name: m[2], codes: m[1].split(/\s+/).map((c) => c.toUpperCase()) } : { name: title, codes: [] };
}

export const isUboId = (id: string): boolean => id.startsWith(UBO_PREFIX);

/**
 * Whether a catalog address may be downloaded from: https on a public host name, by name only. The catalog is a third
 * party's file, so it can't point a phone at its own network or at another app on the phone: no IP address (v4 or
 * v6, in any spelling), no `localhost`, `.local` or `.internal` name, no `user@` part, no port but 443, and no host
 * without a dot. Mirrored in FilterCatalog.kt (`isPublicHttpsAddress`), which also checks every redirect.
 */
export function isPublicHttpsAddress(u: unknown): u is string {
  if (typeof u !== 'string' || u.length > 2048 || /[\s\\]/.test(u)) return false;
  const m = /^https:\/\/([^/?#]*)(?:[/?#]|$)/i.exec(u);
  if (!m) return false;
  const authority = m[1];
  if (authority.includes('@') || authority.includes('[')) return false;
  const colon = authority.indexOf(':');
  const port = colon === -1 ? '' : authority.slice(colon + 1);
  if (port !== '' && port !== '443') return false;
  const host = (colon === -1 ? authority : authority.slice(0, colon)).toLowerCase().replace(/\.$/, '');
  if (!/^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$/.test(host) || !host.includes('.') || host.includes('..')) return false;
  if (host === 'localhost' || host.endsWith('.localhost') || host.endsWith('.local') || host.endsWith('.internal')) return false;
  // An address in any spelling (1.2.3.4, 2130706433, 0x7f.1) ends in a number, and no real top-level domain does.
  const tld = host.slice(host.lastIndexOf('.') + 1);
  if (/^\d+$/.test(tld) || /^0x[0-9a-f]*$/.test(tld)) return false;
  return true;
}

const isHttps = isPublicHttpsAddress;

/**
 * Addresses Maglev uses instead of the one uBlock Origin lists, by list id. uBO's URLhaus list is the 13.7 MB Vivaldi
 * build, over the phone's 10 MiB download cap, so it could never be downloaded. The AdGuard Home build is the same
 * project and the same online threats in `||domain^` syntax, about 41 KB. Applied wherever the catalog is read (the
 * shipped snapshot, the stored copy and a fresh fetch) so no path can bring the big address back.
 */
export const URL_OVERRIDES: Readonly<Record<string, string>> = {
  'ubo:urlhaus-1': 'https://malware-filter.gitlab.io/urlhaus-filter/urlhaus-filter-agh-online.txt',
};

/** The address to download [id] from: Maglev's own choice when it has one, else [url]. */
export const addressFor = (id: string, url: string): string => URL_OVERRIDES[id] ?? url;

/**
 * Plain text: no control characters or pictures (uBlock Origin puts flag emoji in its regional titles; Maglev shows the
 * country codes as text instead), collapsed spaces, at most [TITLE_MAX] characters; null when nothing is left.
 */
function plainTitle(v: unknown): string | null {
  if (typeof v !== 'string') return null;
  const t = v
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u001f\u007f<>]|[\u{1F1E6}-\u{1F1FF}\u{1F300}-\u{1FAFF}\u2600-\u27BF\uFE0F\u200D]/gu, '')
    .replace(/\s+/g, ' ')
    .trim();
  return t.length > 0 && t.length <= TITLE_MAX ? t : null;
}

/** A hosts file is told by its address when nothing better is known; the snapshot script confirms it from the text. */
export function guessFormat(url: string): 'standard' | 'hosts' {
  return /hostformat=hosts|\/hosts(\.txt)?(\?|$)/i.test(url) ? 'hosts' : 'standard';
}

const GITHUB_RAW = /^https:\/\/raw\.githubusercontent\.com\//i;

/**
 * Where to download from: a GitHub raw address first (the phone takes it through jsDelivr at a commit a day old),
 * else the first https address, else the first https CDN copy. Null when there is none.
 */
export function pickAddress(contentUrls: readonly string[], cdnUrls: readonly string[]): string | null {
  return contentUrls.find((u) => GITHUB_RAW.test(u)) ?? contentUrls[0] ?? cdnUrls[0] ?? null;
}

/**
 * The addresses of one field: a string or an array of strings. uBlock Origin also lists copies bundled inside its own
 * package (`assets/thirdparties/...`), which mean nothing to Maglev and are left out; any other kind of address is kept
 * so the https check below drops the entry.
 */
function strings(v: unknown): string[] | null {
  if (v === undefined) return [];
  const all = typeof v === 'string' ? [v] : Array.isArray(v) && v.every((x) => typeof x === 'string') ? (v as string[]) : null;
  return all && all.filter((u) => /^[a-z][a-z0-9+.-]*:/i.test(u) || u.startsWith('//'));
}

export type CatalogResult = { ok: true; lists: UboList[] } | { ok: false; reason: 'size' | 'json' | 'shape' };

/**
 * Reads uBlock Origin's assets.json. An entry that fails any check is dropped on its own; the file is rejected only
 * when it is too big, isn't JSON, or isn't an object. [known] are the formats already known for an id (from the
 * snapshot), so a hosts file stays a hosts file.
 */
export function validateCatalog(text: string, known?: ReadonlyMap<string, UboList>): CatalogResult {
  if (utf8Length(text) > MAX_CATALOG_BYTES) return { ok: false, reason: 'size' };
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return { ok: false, reason: 'json' };
  }
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return { ok: false, reason: 'shape' };
  const lists: UboList[] = [];
  for (const [key, v] of Object.entries(raw as Record<string, unknown>)) {
    if (lists.length >= MAX_LISTS) break;
    if (!v || typeof v !== 'object') continue;
    const e = v as Record<string, unknown>;
    if (e.content !== 'filters') continue;
    if (!KEY_RE.test(key) || MAGLEV_EQUIVALENTS.has(key.toLowerCase())) continue;
    const group = UBO_GROUPS.find((g) => g === e.group);
    if (!group) continue;
    const title = plainTitle(e.title);
    const content = strings(e.contentURL);
    const cdn = strings(e.cdnURLs);
    if (!title || !content || !cdn) continue;
    // One address that isn't https drops the entry: the file is never allowed to point a download at plain http.
    if (![...content, ...cdn].every(isHttps)) continue;
    const picked = pickAddress(content, cdn);
    if (!picked) continue;
    const id = `${UBO_PREFIX}${key.toLowerCase()}`;
    const url = addressFor(id, picked);
    if (lists.some((l) => l.id === id)) continue;
    const langs = typeof e.lang === 'string' ? e.lang.split(/\s+/).filter((l) => /^[a-z]{2,4}$/.test(l)) : [];
    const entry: UboList = { id, title, group, langs, url, format: known?.get(id)?.format ?? guessFormat(url) };
    // Two ids for one address (uBlock Origin keeps one per parent list) would show twice and download twice: the entry
    // it marks `preferred` stays, else the first.
    const twin = lists.findIndex((l) => l.url === url);
    if (twin === -1) lists.push(entry);
    else if (e.preferred === true) lists[twin] = entry;
  }
  return { ok: true, lists };
}

/** A list read back from storage or the snapshot: the same checks as a fresh one, so a damaged file can't slip in. */
export function normalizeList(v: unknown): UboList | null {
  if (!v || typeof v !== 'object') return null;
  const e = v as Record<string, unknown>;
  const id = typeof e.id === 'string' && e.id.startsWith(UBO_PREFIX) && ID_RE.test(e.id.slice(UBO_PREFIX.length)) ? e.id : null;
  const group = UBO_GROUPS.find((g) => g === e.group);
  const title = plainTitle(e.title);
  if (!id || !group || !title || !isHttps(e.url) || MAGLEV_EQUIVALENTS.has(id.slice(UBO_PREFIX.length))) return null;
  const langs = Array.isArray(e.langs) ? e.langs.filter((l): l is string => typeof l === 'string' && /^[a-z]{2,4}$/.test(l)) : [];
  return { id, title, group, langs, url: addressFor(id, e.url), format: e.format === 'hosts' ? 'hosts' : 'standard' };
}

/** A catalog without any entry that shadows one of Maglev's own ids (they win) and without repeats. */
export function withoutBuiltIns(lists: readonly UboList[], builtInIds: ReadonlySet<string>): UboList[] {
  const seen = new Set<string>();
  const out: UboList[] = [];
  for (const l of lists) {
    const raw = l.id.slice(UBO_PREFIX.length);
    if (builtInIds.has(l.id) || builtInIds.has(raw) || MAGLEV_EQUIVALENTS.has(raw) || seen.has(l.id)) continue;
    seen.add(l.id);
    out.push(l);
  }
  return out;
}

// region The lists Maglev turns on by itself

/** On for everyone, downloaded on first run (not shipped). A user who turns one off keeps it off. */
export const DEFAULT_CATALOG_LISTS: readonly string[] = [
  `${UBO_PREFIX}urlhaus-1`,
  `${UBO_PREFIX}plowe-0`,
  `${UBO_PREFIX}adguard-mobile`,
  `${UBO_PREFIX}ublock-cookies-easylist`,
  // Added later: each id is applied once on its own, so a phone that already ran the first four still gets these.
  `${UBO_PREFIX}adguard-popup-overlays`,
  `${UBO_PREFIX}adguard-mobile-app-banners`,
  `${UBO_PREFIX}adguard-spyware-url`,
  `${UBO_PREFIX}adguard-cookies`,
];

/** A region list's id starts with the country it is for, as an ISO 3166 alpha-3 code (or `spa`, `ara`). */
const COUNTRY_PREFIX: Record<string, string> = {
  AL: 'alb', BG: 'bgr', CN: 'chn', CZ: 'cze', SK: 'cze', DE: 'deu', EE: 'est', FI: 'fin', FR: 'fra', GR: 'grc',
  HR: 'hrv', HU: 'hun', ID: 'idn', IN: 'ind', IR: 'irn', IS: 'isl', IL: 'isr', IT: 'ita', JP: 'jpn', KR: 'kor',
  LT: 'ltu', LV: 'lva', MK: 'mkd', NL: 'nld', NO: 'nor', PL: 'pol', RO: 'rou', RU: 'rus', ES: 'spa', SI: 'svn',
  SE: 'swe', TH: 'tha', TR: 'tur', UA: 'ukr', VN: 'vie',
};

export interface PhoneLocale {
  /** Lower-case language code, such as `hi`. */
  language: string | null;
  /** Upper-case country code, such as `IN`. */
  country: string | null;
}

/** Reads a locale tag such as `hi-IN`, `en_IN` or `zh-Hans-CN`. */
export function parseLocale(tag: string | null | undefined): PhoneLocale {
  const m = /^([A-Za-z]{2,3})(?:[-_][A-Za-z]{4})?(?:[-_]([A-Za-z]{2}|\d{3}))?(?:[-_@.]|$)/.exec((tag ?? '').trim());
  if (!m) return { language: null, country: null };
  return { language: m[1].toLowerCase(), country: m[2] && /^[A-Za-z]{2}$/.test(m[2]) ? m[2].toUpperCase() : null };
}

const regionKey = (id: string): string => id.slice(UBO_PREFIX.length).split('-')[0].toLowerCase();

/**
 * The regional lists to turn on for a phone, the way uBlock Origin does it (a list whose `lang` holds the phone's
 * language), plus the phone's country, so an English phone in India still gets IndianList. Where uBlock Origin would
 * turn on every list for a language, Maglev takes one family: the country's, else the most specific list for the
 * language (the fewest languages), with its sibling lists (`spa-0` and `spa-1`), two at most. A list with no
 * language, which uBlock Origin never picks by itself, is never taken.
 */
export function regionPicks(lists: readonly UboList[], locale: PhoneLocale): string[] {
  const regions = lists.filter((l) => l.group === 'regions' && l.langs.length > 0);
  const countryKey = locale.country ? COUNTRY_PREFIX[locale.country] : undefined;
  let key: string | undefined;
  if (countryKey && regions.some((l) => regionKey(l.id) === countryKey)) key = countryKey;
  if (!key && locale.language) {
    const lang = locale.language;
    const best = regions.filter((l) => l.langs.includes(lang)).sort((a, b) => a.langs.length - b.langs.length)[0];
    if (best) key = regionKey(best.id);
  }
  if (!key) return [];
  return regions.filter((l) => regionKey(l.id) === key).map((l) => l.id).slice(0, 2);
}

/**
 * What to switch on now: the defaults, and the lists for the phone's language or country, that Maglev has not
 * switched on before. "Before" means a list is in `applied`, which is written only once the list is on the phone
 * (see [markApplied]) or the user decided about it ([withToggle]). So a list whose first download failed and was
 * switched back is tried again next session, and a user who turned one off keeps it off through updates and restarts.
 * The region part is once per locale: a phone set to another language or country adds that region's lists, and the
 * earlier region's stay as they were. [skip] holds the lists already switched on in this session, so a switch that
 * went back is not switched on again in a loop. Null when there is nothing to do.
 */
export function autoSwitchOn(
  state: { filterLists: readonly string[]; filterAutoApplied: readonly string[] },
  lists: readonly UboList[],
  locale: PhoneLocale,
  skip: ReadonlySet<string> = new Set(),
): { filterLists: string[]; added: string[] } | null {
  const have = new Set(lists.map((l) => l.id));
  const applied = new Set(state.filterAutoApplied);
  const on = new Set(state.filterLists);
  const added = [...DEFAULT_CATALOG_LISTS, ...regionPicks(lists, locale)].filter((id) => have.has(id) && !applied.has(id) && !skip.has(id) && !on.has(id));
  if (added.length === 0) return null;
  return { filterLists: [...state.filterLists, ...added], added };
}

/** `applied` with [ids] added, once each. Called for a list that is on and on the phone. */
export function markApplied(applied: readonly string[], ids: readonly string[]): string[] {
  return [...new Set([...applied, ...ids])];
}

/**
 * The prefs after the user switches [id] on or off. The list is also recorded as applied: the user has decided, so
 * Maglev's own rule never switches it on again.
 */
export function withToggle(
  state: { filterLists: readonly string[]; filterAutoApplied: readonly string[] },
  id: string,
  on: boolean,
): { filterLists: string[]; filterAutoApplied: string[] } {
  const rest = state.filterLists.filter((x) => x !== id);
  return { filterLists: on ? [...rest, id] : rest, filterAutoApplied: markApplied(state.filterAutoApplied, [id]) };
}

// endregion

// region The runtime feed

export type FeedFetch = (
  url: string,
  init?: { headers?: Record<string, string>; signal?: unknown },
) => Promise<{ ok: boolean; status: number; text(): Promise<string>; headers?: { get(name: string): string | null } }>;

export const FEED_TIMEOUT_MS = 15_000;
/** The catalog is about 100 KB and a GitHub answer a few KB; anything past this is not one. */
export const FEED_MAX_BYTES = 512 * 1024;

/**
 * [base] (React Native's fetch) made fit for the feed: `User-Agent: Maglev` on every request, an abort after 15 s that
 * covers reading the body too, and a refusal of any body over 512 KB (by its stated length first, then its size).
 * A failure rejects, which the caller takes as "no new copy".
 */
export function limitedFeed(base: FeedFetch, timeoutMs: number = FEED_TIMEOUT_MS, maxBytes: number = FEED_MAX_BYTES): FeedFetch {
  return async (url, init) => {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), timeoutMs);
    try {
      const res = await base(url, { ...init, headers: { 'User-Agent': 'Maglev', ...init?.headers }, signal: ctl.signal });
      const stated = Number(res.headers?.get('content-length'));
      if (Number.isFinite(stated) && stated > maxBytes) throw new Error('feed too large');
      const text = await res.text();
      if (text.length > maxBytes) throw new Error('feed too large');
      return { ok: res.ok, status: res.status, text: async () => text };
    } finally {
      clearTimeout(timer);
    }
  };
}

const DAY_MS = 24 * 60 * 60 * 1000;
const CATALOG_REPO = 'gorhill/uBlock';
const CATALOG_BRANCH = 'master';
const CATALOG_PATH = 'assets/assets.json';

/**
 * uBlock Origin's assets.json the safe way, like the list texts: jsDelivr's copy at the newest commit of that file that
 * is at least a day old (GitHub names the commit), never the raw address, so a fresh commit gets a day's wait before
 * Maglev reads it. Null when GitHub can't name such a commit or a step fails; the copy in use stays.
 */
export async function fetchCatalogText(fetchFn: FeedFetch, now: number): Promise<string | null> {
  try {
    const until = new Date(now - DAY_MS).toISOString().replace(/\.\d+Z$/, 'Z');
    const api = `https://api.github.com/repos/${CATALOG_REPO}/commits?sha=${CATALOG_BRANCH}&path=${encodeURIComponent(CATALOG_PATH)}&until=${encodeURIComponent(until)}&per_page=1`;
    const r = await fetchFn(api, { headers: { Accept: 'application/vnd.github+json' } });
    if (!r.ok) return null;
    const commits: unknown = JSON.parse(await r.text());
    const sha = Array.isArray(commits) ? (commits[0] as { sha?: unknown } | undefined)?.sha : undefined;
    if (typeof sha !== 'string' || !/^[0-9a-f]{40}$/.test(sha)) return null;
    const f = await fetchFn(`https://cdn.jsdelivr.net/gh/${CATALOG_REPO}@${sha}/${CATALOG_PATH}`);
    if (!f.ok) return null;
    return await f.text();
  } catch {
    return null;
  }
}

// endregion

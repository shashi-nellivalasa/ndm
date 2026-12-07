/**
 * OpenSubtitles.com REST API v1 provider.
 * Docs: https://opensubtitles.stoplight.io/docs/opensubtitles-api
 *
 * Pure TypeScript (no React or Expo imports); uses global `fetch` (or injected `fetchFn` in tests)
 * and a registered store (`registerOpenSubtitlesStore`) wired at app startup by `opensubtitlesApp.ts`.
 */
import { ProviderError } from '../../search/http.ts';
import { normalizeLanguage } from '../languages.ts';
import { formatFromName, httpBytes, toPayload } from '../http.ts';
import { SubtitleError } from '../payload.ts';
import { releasesMatch } from '../rank.ts';
import {
  canSearchOpenSubtitles,
  effectiveAllowance,
  sanitizeQueryHash,
  type OpenSubtitlesState,
} from '../opensubtitlesMachine.ts';
import type { OpenSubtitlesPrefs } from '../opensubtitlesPrefs.ts';
import type { SubFormat, SubtitleCandidate, SubtitleContext, SubtitlePayload, SubtitleProvider, SubtitleQuery } from '../types.ts';

export const ID = 'opensubtitles';
export const OPENSUBTITLES_DEFAULT_BASE_URL = 'https://api.opensubtitles.com/api/v1';
export const DEFAULT_USER_AGENT = 'Maglev v1.4';

const SEARCH_CACHE_TTL_MS = 60_000;
const SEARCH_CACHE_MAX = 40;
const ANONYMOUS_DAILY_LIMIT = 5;
const DEFAULT_429_COOLDOWN_MS = 15_000;
const MAX_429_COOLDOWN_MS = 30 * 60_000;

export type FetchLike = typeof fetch;

export interface OpenSubtitlesRuntimeStore {
  get: () => OpenSubtitlesPrefs;
  getApiKey: () => Promise<string | null>;
  getToken: (now?: number) => Promise<string | null>;
  markRejected: (error?: string) => Promise<void>;
  markTokenExpired: () => Promise<void>;
  recordQuota: (remaining: number | null, limit?: number | null, resetAt?: number | null, now?: number) => void;
  markExhausted: (resetAt: number | null, now?: number) => void;
  refreshReset: (now?: number) => void;
}

let runtimeStore: OpenSubtitlesRuntimeStore | null = null;
let runtimeConsentOk: () => boolean = () => false;
let runtimeSourceEnabled: () => boolean = () => false;

/** Wired once by the app (`opensubtitlesApp.ts`) so this file stays pure and testable in Node. */
export function registerOpenSubtitlesRuntime(hooks: {
  store: OpenSubtitlesRuntimeStore;
  hasConsent: () => boolean;
  isSourceEnabled: () => boolean;
}): void {
  runtimeStore = hooks.store;
  runtimeConsentOk = hooks.hasConsent;
  runtimeSourceEnabled = hooks.isSourceEnabled;
}

export function getRegisteredOpenSubtitlesStore(): OpenSubtitlesRuntimeStore | null {
  return runtimeStore;
}

/**
 * Normalizes `/login` `base_url` values such as `vip-api.opensubtitles.com` to `https://.../api/v1`.
 * Every request carries the Api-Key and Bearer token, and the base URL comes from a server reply, a stored
 * pref or a source-list mirror, so only https on opensubtitles.com (or a subdomain, matched on a dot
 * boundary) with no userinfo, port, query or odd path is trusted. Anything else falls back to the default.
 */
export function normalizeApiBaseUrl(raw: string | null | undefined): string {
  const s = (raw ?? '').trim();
  if (!s) return OPENSUBTITLES_DEFAULT_BASE_URL;
  // Parsed by hand: the React Native URL polyfill does not reliably expose hostname/port.
  const m = /^(?:([a-z][a-z0-9+.-]*):\/\/)?([^/?#]*)(\/[^?#]*)?$/i.exec(s);
  if (!m) return OPENSUBTITLES_DEFAULT_BASE_URL;
  const scheme = m[1]?.toLowerCase();
  const authority = m[2].toLowerCase();
  const path = (m[3] ?? '').replace(/\/+$/, '');
  if (scheme !== undefined && scheme !== 'https') return OPENSUBTITLES_DEFAULT_BASE_URL;
  // Rejects userinfo (`@`), ports and IPv6 (`:`), backslash tricks and any odd character in one go.
  if (!/^[a-z0-9.-]+$/.test(authority) || authority.includes('..')) return OPENSUBTITLES_DEFAULT_BASE_URL;
  const hostOk = authority === 'opensubtitles.com' || (authority.endsWith('.opensubtitles.com') && !authority.startsWith('.'));
  if (!hostOk) return OPENSUBTITLES_DEFAULT_BASE_URL;
  if (path !== '' && !/^\/api\/v1$/i.test(path)) return OPENSUBTITLES_DEFAULT_BASE_URL;
  return `https://${authority}/api/v1`;
}

let runtimeUserAgent = DEFAULT_USER_AGENT;

/** Registered by the app at startup with the real app version, so the User-Agent tracks releases. */
export function setOpenSubtitlesVersion(version: string): void {
  runtimeUserAgent = userAgentFor(version);
}

export function userAgentFor(version = '1.4'): string {
  const v = version.trim();
  return v ? `Maglev v${v}` : DEFAULT_USER_AGENT;
}

export function requestHeaders(opts: {
  apiKey: string;
  token?: string | null;
  userAgent?: string;
  jsonBody?: boolean;
}): Record<string, string> {
  const h: Record<string, string> = {
    'Api-Key': opts.apiKey.trim(),
    'User-Agent': opts.userAgent ?? runtimeUserAgent,
    Accept: 'application/json',
  };
  if (opts.token) h.Authorization = `Bearer ${opts.token}`;
  if (opts.jsonBody) h['Content-Type'] = 'application/json';
  return h;
}

/** Parses `Retry-After` (delta seconds or HTTP date) into milliseconds, capped cleanly. */
export function parseRetryAfterMs(header: string | null | undefined, now = Date.now()): number | null {
  if (!header) return null;
  const secs = Number(header.trim());
  if (Number.isFinite(secs) && secs >= 0) return Math.round(secs * 1000);
  const when = Date.parse(header);
  if (Number.isFinite(when)) return Math.max(0, when - now);
  return null;
}

/** Parses `reset_time_utc` ISO string (or `"X hours and Y minutes"`) into epoch ms. */
export function parseResetAtMs(resetUtc: unknown, resetText?: unknown, now = Date.now()): number | null {
  if (typeof resetUtc === 'string' && resetUtc.trim()) {
    const ms = Date.parse(resetUtc.trim());
    if (Number.isFinite(ms)) return ms;
  }
  if (typeof resetText === 'string') {
    const hm = /(\d+)\s*hour/i.exec(resetText);
    const mm = /(\d+)\s*min/i.exec(resetText);
    const hours = hm ? Number(hm[1]) : 0;
    const mins = mm ? Number(mm[1]) : 0;
    if (hours > 0 || mins > 0) return now + (hours * 60 + mins) * 60_000;
  }
  return null;
}

/** Maps Maglev language codes (`pt-BR`, `zh-CN`, `en`) to OpenSubtitles query codes (`pt-br`, `zh-cn`, `en`). */
export function openSubtitlesLanguageParam(languages: readonly string[]): string {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const l of languages) {
    const c = l.trim().toLowerCase();
    if (!c || seen.has(c)) continue;
    seen.add(c);
    out.push(c);
  }
  return out.join(',');
}

/** Encodes numeric IMDb ids cleanly without leading `tt`. */
function normalizeImdbId(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const digits = raw.trim().replace(/^tt/i, '').replace(/\D+/g, '');
  return digits ? digits : undefined;
}

export interface SearchParamOptions {
  hearingImpaired?: 'both' | 'prefer' | 'avoid';
  /** Caller tells us whether this lookup is for a typed search or incomplete local file so `moviehash` is never sent wrongly. */
  isTyped?: boolean;
  isComplete?: boolean;
}

/** Builds OpenSubtitles `GET /subtitles` query params for movies, episodes, anime, and typed searches. */
export function buildSearchParams(q: SubtitleQuery, opts: SearchParamOptions = {}): URLSearchParams {
  const params = new URLSearchParams();
  const safeHash = sanitizeQueryHash(q.hash, {
    complete: opts.isComplete ?? Boolean(q.hash),
    typed: opts.isTyped ?? false,
  });
  if (safeHash && /^[0-9a-f]{16}$/i.test(safeHash)) {
    params.set('moviehash', safeHash.toLowerCase());
  }

  const title = q.title.trim();
  if (title) params.set('query', title);

  const isEpisodic = q.season !== undefined || q.episode !== undefined || q.absoluteEpisode !== undefined;
  params.set('type', isEpisodic ? 'episode' : 'movie');

  if (!isEpisodic && q.year !== undefined) {
    params.set('year', String(q.year));
  }
  if (q.season !== undefined) {
    params.set('season_number', String(q.season));
  }
  if (q.episode !== undefined) {
    params.set('episode_number', String(q.episode));
  } else if (q.absoluteEpisode !== undefined) {
    params.set('episode_number', String(q.absoluteEpisode));
  }

  const imdb = normalizeImdbId(q.imdbId);
  if (imdb) params.set('imdb_id', imdb);
  if (q.tmdbId !== undefined && Number.isFinite(q.tmdbId) && q.tmdbId > 0) {
    params.set('tmdb_id', String(Math.floor(q.tmdbId)));
  }

  const langs = openSubtitlesLanguageParam(q.languages);
  if (langs) params.set('languages', langs);
  params.set('hearing_impaired', opts.hearingImpaired === 'avoid' ? 'exclude' : 'include');
  return params;
}

export interface CandidateIdParts {
  fileId: number;
  fileName: string;
}

export function encodeCandidateId(fileId: number, fileName: string): string {
  return `${fileId}|${fileName}`;
}

export function decodeCandidateId(id: string): CandidateIdParts | null {
  const sep = id.indexOf('|');
  const rawNum = sep >= 0 ? id.slice(0, sep) : id;
  const fileId = Number(rawNum);
  if (!Number.isInteger(fileId) || fileId <= 0) return null;
  return { fileId, fileName: sep >= 0 ? id.slice(sep + 1) : '' };
}

/**
 * Parses `/subtitles` JSON into Maglev `SubtitleCandidate[]`.
 * Tagging rules (per #259):
 *   - `moviehash_match === true` (and request carried a hash) -> `'hash'` ("Fits this file")
 *   - `releasesMatch(query.fileName, release)` -> `'release'` ("Probably fits")
 *   - everything else -> `'title'` (no badge)
 */
export function parseSearchResults(json: unknown, query: SubtitleQuery): SubtitleCandidate[] {
  const root = json && typeof json === 'object' ? (json as Record<string, unknown>) : null;
  const data = root && Array.isArray(root.data) ? root.data : null;
  if (!data) return [];
  const out: SubtitleCandidate[] = [];
  const seenFiles = new Set<number>();

  for (const item of data) {
    if (!item || typeof item !== 'object') continue;
    const attrs = (item as Record<string, unknown>).attributes as Record<string, unknown> | undefined;
    if (!attrs || typeof attrs !== 'object') continue;
    const files = Array.isArray(attrs.files) ? attrs.files : [];
    const primaryFile = files.find((f) => f && typeof f === 'object' && Number.isInteger((f as Record<string, unknown>).file_id)) as
      | Record<string, unknown>
      | undefined;
    if (!primaryFile) continue;

    const fileId = primaryFile.file_id as number;
    if (seenFiles.has(fileId)) continue;
    seenFiles.add(fileId);

    const fileName = typeof primaryFile.file_name === 'string' ? primaryFile.file_name : '';
    const release = typeof attrs.release === 'string' && attrs.release.trim() ? attrs.release.trim() : fileName.replace(/\.[a-z0-9]{2,4}$/i, '') || query.title;
    const lang = normalizeLanguage(typeof attrs.language === 'string' ? attrs.language : '');
    if (!lang) continue;

    const hashMatched = Boolean(query.hash) && attrs.moviehash_match === true;
    const matchedBy: SubtitleCandidate['matchedBy'] = hashMatched
      ? 'hash'
      : releasesMatch(query.fileName, release)
        ? 'release'
        : 'title';

    const format: SubFormat | undefined = formatFromName(fileName);
    const downloads = typeof attrs.download_count === 'number' && Number.isFinite(attrs.download_count) ? attrs.download_count : undefined;
    const uploadedMs = typeof attrs.upload_date === 'string' ? Date.parse(attrs.upload_date) : NaN;
    const uploadedAt = Number.isFinite(uploadedMs) ? Math.floor(uploadedMs / 1000) : undefined;

    out.push({
      providerId: ID,
      id: encodeCandidateId(fileId, fileName),
      language: lang,
      releaseName: release,
      hearingImpaired: attrs.hearing_impaired === true,
      ...(format ? { format } : {}),
      matchedBy,
      ...(downloads !== undefined ? { downloads } : {}),
      ...(uploadedAt !== undefined ? { uploadedAt } : {}),
    });
  }
  return out;
}

export type ProbeKeyResult =
  | {
      ok: true;
      limit: number | null;
      remaining: number | null;
      resetAt: number | null;
      userLevel: string | null;
      tokenExpired?: boolean;
    }
  | {
      ok: false;
      status: number | 'net' | 'timeout';
      message: string;
      retryAfterMs?: number | null;
    };

function parseUserQuota(
  u: Record<string, unknown> | null,
  fallbackLimit: number | null,
  now = Date.now(),
): { limit: number | null; remaining: number | null; resetAt: number | null; userLevel: string | null } {
  const limit = typeof u?.allowed_downloads === 'number' ? u.allowed_downloads : fallbackLimit;
  const remaining =
    typeof u?.remaining_downloads === 'number'
      ? u.remaining_downloads
      : typeof u?.downloads_count === 'number' && limit !== null
        ? Math.max(0, limit - u.downloads_count)
        : null;
  const resetAt = parseResetAtMs(u?.reset_time_utc, u?.reset_time, now);
  const userLevel = typeof u?.level === 'string' ? u.level : null;
  return { limit, remaining, resetAt, userLevel };
}

/** Tests an API key (and optional Bearer token) against OpenSubtitles without persisting anything on failure. */
export async function probeOpenSubtitlesKey(opts: {
  apiKey: string;
  token?: string | null;
  baseUrl?: string | null;
  userAgent?: string;
  signal?: AbortSignal;
  fetchFn?: FetchLike;
  now?: number;
}): Promise<ProbeKeyResult> {
  const key = opts.apiKey.trim();
  if (!key) return { ok: false, status: 401, message: 'Paste your OpenSubtitles API key.' };
  const f = opts.fetchFn ?? fetch;
  const base = normalizeApiBaseUrl(opts.baseUrl);
  const now = opts.now ?? Date.now();
  try {
    // Public metadata endpoint proves the Api-Key is accepted even when no user login token exists.
    const res = await f(`${base}/infos/formats`, {
      method: 'GET',
      signal: opts.signal,
      headers: requestHeaders({ apiKey: key, userAgent: opts.userAgent }),
    });
    if (res.status === 401 || res.status === 403) {
      return { ok: false, status: res.status, message: "OpenSubtitles didn't accept this key. Check it on opensubtitles.com." };
    }
    if (res.status === 429) {
      return {
        ok: false,
        status: 429,
        message: 'Too many requests. Wait a moment and test again.',
        retryAfterMs: parseRetryAfterMs(res.headers.get('retry-after'), now),
      };
    }
    if (!res.ok) {
      return { ok: false, status: res.status, message: "Couldn't reach OpenSubtitles right now." };
    }
    if (opts.token) {
      const userRes = await f(`${base}/infos/user`, {
        method: 'GET',
        signal: opts.signal,
        headers: requestHeaders({ apiKey: key, token: opts.token, userAgent: opts.userAgent }),
      });
      if (userRes.ok) {
        const body = (await userRes.json().catch(() => null)) as Record<string, unknown> | null;
        const u = (body?.data && typeof body.data === 'object' ? body.data : null) as Record<string, unknown> | null;
        return { ok: true, ...parseUserQuota(u, null, now) };
      }
      if (userRes.status === 401) {
        return {
          ok: true,
          limit: ANONYMOUS_DAILY_LIMIT,
          remaining: null,
          resetAt: null,
          userLevel: null,
          tokenExpired: true,
        };
      }
    }
    return {
      ok: true,
      limit: ANONYMOUS_DAILY_LIMIT,
      remaining: null,
      resetAt: null,
      userLevel: null,
    };
  } catch (e) {
    const name = e instanceof Error ? e.name : '';
    if (name === 'AbortError') return { ok: false, status: 'timeout', message: 'OpenSubtitles took too long to answer.' };
    return { ok: false, status: 'net', message: "Couldn't reach OpenSubtitles. Check your connection." };
  }
}

export type LoginFailureReason = 'credentials' | 'key_rejected' | 'rate_limit' | 'other';

export type LoginResult =
  | {
      ok: true;
      token: string;
      baseUrl: string;
      limit: number | null;
      remaining: number | null;
      resetAt: number | null;
      userLevel: string | null;
      expiresAt: number;
    }
  | {
      ok: false;
      status: number | 'net' | 'timeout';
      reason: LoginFailureReason;
      message: string;
    };

/** Exchanges username + password once via `POST /login` for a 24 h JWT token, then fetches account allowance. Password is never saved. */
export async function loginOpenSubtitles(opts: {
  apiKey: string;
  username: string;
  password: string;
  baseUrl?: string | null;
  userAgent?: string;
  signal?: AbortSignal;
  fetchFn?: FetchLike;
  now?: number;
}): Promise<LoginResult> {
  const f = opts.fetchFn ?? fetch;
  const base = normalizeApiBaseUrl(opts.baseUrl);
  const now = opts.now ?? Date.now();
  try {
    const res = await f(`${base}/login`, {
      method: 'POST',
      signal: opts.signal,
      headers: requestHeaders({ apiKey: opts.apiKey, userAgent: opts.userAgent, jsonBody: true }),
      body: JSON.stringify({ username: opts.username.trim(), password: opts.password }),
    });
    if (res.status === 401 || res.status === 403) {
      // Distinguish bad account credentials from a revoked consumer API key before blaming the key.
      const keyProbe = await probeOpenSubtitlesKey({
        apiKey: opts.apiKey,
        baseUrl: base,
        userAgent: opts.userAgent,
        signal: opts.signal,
        fetchFn: f,
        now,
      });
      if (!keyProbe.ok && (keyProbe.status === 401 || keyProbe.status === 403)) {
        return { ok: false, status: keyProbe.status, reason: 'key_rejected', message: keyProbe.message };
      }
      return { ok: false, status: res.status, reason: 'credentials', message: 'Check your OpenSubtitles username and password.' };
    }
    if (res.status === 429) {
      return { ok: false, status: 429, reason: 'rate_limit', message: 'Too many requests. Wait a minute and try again.' };
    }
    if (!res.ok) {
      return { ok: false, status: res.status, reason: 'other', message: "OpenSubtitles couldn't sign in right now." };
    }
    const json = (await res.json().catch(() => null)) as Record<string, unknown> | null;
    const token = typeof json?.token === 'string' ? json.token.trim() : '';
    if (!token) {
      return { ok: false, status: 500, reason: 'other', message: 'OpenSubtitles sent an unexpected sign-in response.' };
    }
    const user = (json?.user && typeof json.user === 'object' ? json.user : null) as Record<string, unknown> | null;
    const initial = parseUserQuota(user, 20, now);
    const baseUrl = normalizeApiBaseUrl(typeof json?.base_url === 'string' ? json.base_url : base);
    let quota = initial;
    try {
      const userRes = await f(`${baseUrl}/infos/user`, {
        method: 'GET',
        signal: opts.signal,
        headers: requestHeaders({ apiKey: opts.apiKey, token, userAgent: opts.userAgent }),
      });
      if (userRes.ok) {
        const userBody = (await userRes.json().catch(() => null)) as Record<string, unknown> | null;
        const u = (userBody?.data && typeof userBody.data === 'object' ? userBody.data : null) as Record<string, unknown> | null;
        const parsed = parseUserQuota(u, initial.limit, now);
        quota = {
          limit: parsed.limit ?? initial.limit,
          remaining: parsed.remaining ?? initial.remaining,
          resetAt: parsed.resetAt ?? initial.resetAt,
          userLevel: parsed.userLevel ?? initial.userLevel,
        };
      }
    } catch {
      // Best-effort quota fetch: signing in still succeeds with unknown remaining rather than stale anonymous 0.
    }
    return {
      ok: true,
      token,
      baseUrl,
      limit: quota.limit,
      remaining: quota.remaining,
      resetAt: quota.resetAt,
      userLevel: quota.userLevel,
      expiresAt: now + 24 * 60 * 60 * 1000,
    };
  } catch (e) {
    const name = e instanceof Error ? e.name : '';
    if (name === 'AbortError') return { ok: false, status: 'timeout', reason: 'other', message: 'Sign-in took too long. Try again.' };
    return { ok: false, status: 'net', reason: 'other', message: "Couldn't reach OpenSubtitles. Check your connection." };
  }
}

export interface CreateProviderDeps {
  getStore: () => OpenSubtitlesRuntimeStore | null;
  hasConsent: () => boolean;
  isSourceEnabled: () => boolean;
  fetchFn?: FetchLike;
  downloadBytes?: (url: string, signal: AbortSignal) => Promise<Uint8Array>;
  userAgent?: string;
  now?: () => number;
  getHearingPref?: () => 'both' | 'prefer' | 'avoid';
}

interface CacheEntry {
  at: number;
  rows: SubtitleCandidate[];
}

export function createOpenSubtitlesProvider(deps: CreateProviderDeps): SubtitleProvider {
  const cache = new Map<string, CacheEntry>();
  let rateLimitedUntil = 0;

  const recordRateLimit = (res: Response, now: number): void => {
    const parsedMs = parseRetryAfterMs(res.headers.get('retry-after'), now);
    const waitMs = parsedMs === null ? DEFAULT_429_COOLDOWN_MS : Math.min(MAX_429_COOLDOWN_MS, Math.max(1_000, parsedMs));
    rateLimitedUntil = Math.max(rateLimitedUntil, now + waitMs);
  };

  const readCache = (key: string, now: number): SubtitleCandidate[] | null => {
    const hit = cache.get(key);
    if (!hit) return null;
    if (now - hit.at >= SEARCH_CACHE_TTL_MS) {
      cache.delete(key);
      return null;
    }
    return hit.rows.map((r) => ({ ...r }));
  };

  const writeCache = (key: string, rows: SubtitleCandidate[], now: number): void => {
    if (cache.size >= SEARCH_CACHE_MAX) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
    cache.set(key, { at: now, rows: rows.map((r) => ({ ...r })) });
  };

  return {
    id: ID,
    name: 'OpenSubtitles',
    homepage: 'https://www.opensubtitles.com',
    mirrors: [OPENSUBTITLES_DEFAULT_BASE_URL],
    languages: 'many',
    kinds: ['movie', 'episode'],
    matches: ['hash', 'name', 'imdb'],
    group: 'A',
    enabledByDefault: false,

    async search(q: SubtitleQuery, ctx: SubtitleContext): Promise<SubtitleCandidate[]> {
      const now = (deps.now ?? Date.now)();
      const store = deps.getStore();
      if (!store) return [];
      const prefs = store.get();
      if (!canSearchOpenSubtitles(prefs, { consentAccepted: deps.hasConsent(), sourceEnabled: deps.isSourceEnabled() })) {
        return [];
      }
      const apiKey = await store.getApiKey();
      if (!apiKey) return [];
      const token = await store.getToken(now);
      const base = normalizeApiBaseUrl(prefs.baseUrl ?? ctx.baseUrl);
      const params = buildSearchParams(q, {
        hearingImpaired: deps.getHearingPref?.() ?? 'both',
        isComplete: Boolean(q.hash),
        isTyped: !q.hash && q.title.trim().length > 0 && q.fileName.length === 0 ? true : false,
      });
      const url = `${base}/subtitles?${params.toString()}`;
      const cacheKey = `${apiKey.slice(-6)}|${url}`;
      const cached = readCache(cacheKey, now);
      if (cached) return cached;
      if (now < rateLimitedUntil) {
        throw new ProviderError('http', 'Too many requests', 429);
      }

      const f = deps.fetchFn ?? fetch;
      let res: Response;
      try {
        res = await f(url, {
          method: 'GET',
          signal: ctx.signal,
          headers: requestHeaders({ apiKey, token, userAgent: deps.userAgent }),
        });
      } catch (e) {
        if (ctx.signal.aborted) throw new ProviderError('cancelled', 'Cancelled');
        throw new ProviderError('network', e instanceof Error ? e.message : 'Network error');
      }

      if (res.status === 401 || res.status === 403) {
        // A lone 401/403 can come from a CDN or bot wall, so only the key probe may declare the key bad.
        const keyCheck = await probeOpenSubtitlesKey({
          apiKey,
          baseUrl: base,
          userAgent: deps.userAgent,
          signal: ctx.signal,
          fetchFn: f,
        });
        if (keyCheck.ok) {
          // Key is fine: with a token and a 401 the 24 h JWT expired; otherwise it is a temporary failure.
          if (token && res.status === 401) await store.markTokenExpired();
        } else if (keyCheck.status === 401 || keyCheck.status === 403) await store.markRejected();
        throw new ProviderError('blocked', "OpenSubtitles didn't accept this key", res.status);
      }

      if (res.status === 429) {
        recordRateLimit(res, now);
        throw new ProviderError('http', 'Too many requests', 429);
      }

      if (!res.ok) {
        throw new ProviderError('http', `HTTP ${res.status}`, res.status);
      }

      const json = await res.json().catch(() => null);
      if (!json) throw new ProviderError('parse', 'Unexpected OpenSubtitles response');
      const rows = parseSearchResults(json, q);
      writeCache(cacheKey, rows, now);
      return rows;
    },

    async download(c: SubtitleCandidate, ctx: SubtitleContext): Promise<SubtitlePayload> {
      const now = (deps.now ?? Date.now)();
      const store = deps.getStore();
      if (!store) throw new SubtitleError('error', 'OpenSubtitles is not set up');
      store.refreshReset(now);
      const prefs = store.get();
      if (!deps.hasConsent() || !deps.isSourceEnabled() || prefs.keyState !== 'working') {
        throw new SubtitleError('error', 'OpenSubtitles is turned off');
      }
      // Invariant `NoDownloadWhenExhausted`: never call POST /download while today's allowance is 0.
      const qState = effectiveAllowance(prefs as OpenSubtitlesState, now);
      if (qState.state === 'exhausted') {
        throw new SubtitleError('limit', "You've used today's OpenSubtitles downloads.");
      }

      const parsed = decodeCandidateId(c.id);
      if (!parsed) throw new ProviderError('parse', 'Invalid OpenSubtitles file id');
      const apiKey = await store.getApiKey();
      if (!apiKey) {
        await store.markRejected();
        throw new SubtitleError('error', 'OpenSubtitles API key missing');
      }
      const token = await store.getToken(now);
      const base = normalizeApiBaseUrl(prefs.baseUrl ?? ctx.baseUrl);
      if (now < rateLimitedUntil) {
        throw new ProviderError('http', 'Too many requests', 429);
      }
      const f = deps.fetchFn ?? fetch;

      let res: Response;
      try {
        res = await f(`${base}/download`, {
          method: 'POST',
          signal: ctx.signal,
          headers: requestHeaders({ apiKey, token, userAgent: deps.userAgent, jsonBody: true }),
          body: JSON.stringify({ file_id: parsed.fileId }),
        });
      } catch (e) {
        if (ctx.signal.aborted) throw new ProviderError('cancelled', 'Cancelled');
        throw new ProviderError('network', e instanceof Error ? e.message : 'Network error');
      }

      const body = (await res.json().catch(() => null)) as Record<string, unknown> | null;
      const resetAt = parseResetAtMs(body?.reset_time_utc, body?.reset_time, now);

      if (res.status === 406) {
        store.markExhausted(resetAt, now);
        throw new SubtitleError('limit', "You've used today's OpenSubtitles downloads.");
      }

      if (res.status === 401 || res.status === 403) {
        // A lone 401/403 can come from a CDN or bot wall, so only the key probe may declare the key bad.
        const keyCheck = await probeOpenSubtitlesKey({
          apiKey,
          baseUrl: base,
          userAgent: deps.userAgent,
          signal: ctx.signal,
          fetchFn: f,
        });
        if (keyCheck.ok) {
          // Key is fine: with a token and a 401 the 24 h JWT expired; otherwise it is a temporary failure.
          if (token && res.status === 401) await store.markTokenExpired();
        } else if (keyCheck.status === 401 || keyCheck.status === 403) await store.markRejected();
        throw new ProviderError('blocked', "OpenSubtitles didn't accept this key", res.status);
      }

      if (res.status === 429) {
        recordRateLimit(res, now);
        throw new ProviderError('http', 'Too many requests', 429);
      }

      if (!res.ok) {
        throw new ProviderError('http', `HTTP ${res.status}`, res.status);
      }

      const link = typeof body?.link === 'string' ? body.link.trim() : '';
      if (!link) throw new ProviderError('parse', 'OpenSubtitles sent no download link');

      const remaining = typeof body?.remaining === 'number' && Number.isFinite(body.remaining) ? body.remaining : null;
      const requests = typeof body?.requests === 'number' && Number.isFinite(body.requests) ? body.requests : null;
      const inferredLimit =
        remaining !== null && requests !== null && prefs.limit === null ? remaining + requests : prefs.limit;
      store.recordQuota(remaining, inferredLimit, resetAt, now);

      const fileName = typeof body?.file_name === 'string' && body.file_name ? body.file_name : parsed.fileName;
      const bytes = deps.downloadBytes
        ? await deps.downloadBytes(link, ctx.signal)
        : (await httpBytes(link, { signal: ctx.signal })).bytes;
      return toPayload(bytes, { language: c.language, nameHint: fileName });
    },
  };
}

export const openSubtitlesProvider: SubtitleProvider = createOpenSubtitlesProvider({
  getStore: () => runtimeStore,
  hasConsent: () => runtimeConsentOk(),
  isSourceEnabled: () => runtimeSourceEnabled(),
});

/**
 * Pure helpers for the browser screens. No React, no native modules,
 * so scripts/test-browser-ui.js runs them directly.
 */

export type SearchEngine = 'duckduckgo' | 'google' | 'bing' | 'brave';
export const SEARCH_ENGINES: readonly SearchEngine[] = ['duckduckgo', 'google', 'bing', 'brave'];

/** Every engine is a template: `%s` is where the search words go. The presets are just the ones that ship with Maglev. */
export const SEARCH_TEMPLATES: Record<SearchEngine, string> = {
  duckduckgo: 'https://html.duckduckgo.com/html/?q=%s',
  google: 'https://www.google.com/search?q=%s',
  bing: 'https://www.bing.com/search?q=%s',
  brave: 'https://search.brave.com/search?q=%s',
};

/** An engine the user added. `id` is stable so renaming or re-addressing it keeps it selected. */
export interface CustomEngine {
  id: string;
  name: string;
  template: string;
}

/** A preset id, or `custom:<id>` for an entry in the saved list. */
export type SearchEngineId = SearchEngine | `custom:${string}`;

export const MAX_CUSTOM_ENGINES = 8;
export const MAX_ENGINE_NAME = 40;
const MAX_TEMPLATE = 2000;
const CUSTOM_PREFIX = 'custom:';
const SAMPLE_QUERY = 'test';

export const engineErrors = {
  nameEmpty: 'Give the search engine a name.',
  nameLong: `Use ${MAX_ENGINE_NAME} letters or fewer.`,
  addressEmpty: 'Enter the search address.',
  noPlaceholder: 'Add %s where the search words go, like https://example.com/search?q=%s',
  notHttps: 'The address must start with https://',
  invalid: 'That is not a web address that works. Check it and try again.',
  tooLong: 'That address is too long.',
} as const;

/**
 * Checks a search address. It must be https and hold `%s`, and with a sample query filled in it must be a
 * web address with a real host. The host itself can't hold `%s`, or the words would pick the site.
 * Returns the trimmed address, or a plain-English reason.
 * Plain pattern checks, not `new URL`: Hermes' URL is not complete.
 */
export function validateSearchTemplate(text: string): { ok: true; template: string } | { ok: false; error: string } {
  const t = (text ?? '').trim();
  if (!t) return { ok: false, error: engineErrors.addressEmpty };
  if (t.length > MAX_TEMPLATE) return { ok: false, error: engineErrors.tooLong };
  if (!t.includes('%s')) return { ok: false, error: engineErrors.noPlaceholder };
  if (!/^https:\/\//i.test(t)) return { ok: false, error: engineErrors.notHttps };
  const sample = t.split('%s').join(SAMPLE_QUERY);
  const host = hostOf(sample);
  const hostPart = /^https:\/\/([^/?#]*)/i.exec(t)?.[1] ?? '';
  if (/\s/.test(t) || !isHttpsUrl(sample) || host === '' || hostPart.includes('%s') || !/^[a-z0-9.-]+$/i.test(host.replace(/^\[.*\]$/, 'x'))) {
    return { ok: false, error: engineErrors.invalid };
  }
  return { ok: true, template: t };
}

/** A name for the list: trimmed, not empty, not long. */
export function validateEngineName(text: string): { ok: true; name: string } | { ok: false; error: string } {
  const n = (text ?? '').trim().replace(/\s+/g, ' ');
  if (!n) return { ok: false, error: engineErrors.nameEmpty };
  if (n.length > MAX_ENGINE_NAME) return { ok: false, error: engineErrors.nameLong };
  return { ok: true, name: n };
}

/** The selection id for a saved engine. */
export function customEngineId(id: string): SearchEngineId {
  return `${CUSTOM_PREFIX}${id}`;
}

/**
 * The saved list as read from storage: entries that are not `{ id, name, template }`, have a bad address or repeat an
 * id are dropped, and only the first eight are kept.
 */
export function normalizeCustomEngines(v: unknown): CustomEngine[] {
  if (!Array.isArray(v)) return [];
  const out: CustomEngine[] = [];
  const seen = new Set<string>();
  for (const e of v) {
    if (out.length >= MAX_CUSTOM_ENGINES) break;
    if (!e || typeof e !== 'object') continue;
    const { id, name, template } = e as Record<string, unknown>;
    if (typeof id !== 'string' || !/^[A-Za-z0-9_-]{1,32}$/.test(id) || seen.has(id)) continue;
    if (typeof name !== 'string' || typeof template !== 'string') continue;
    const n = validateEngineName(name);
    const t = validateSearchTemplate(template);
    if (!n.ok || !t.ok) continue;
    seen.add(id);
    out.push({ id, name: n.name, template: t.template });
  }
  return out;
}

/** True when `id` names a preset or an engine in `customs`. */
export function isKnownEngine(id: unknown, customs: readonly CustomEngine[]): id is SearchEngineId {
  if (typeof id !== 'string') return false;
  if ((SEARCH_ENGINES as readonly string[]).includes(id)) return true;
  return id.startsWith(CUSTOM_PREFIX) && customs.some((c) => c.id === id.slice(CUSTOM_PREFIX.length));
}

/** The engine a selection means. A removed or broken selection is DuckDuckGo. */
export function resolveEngine(
  id: string | undefined,
  customs: readonly CustomEngine[] = [],
): { id: SearchEngineId; template: string; custom?: CustomEngine } {
  if (id && (SEARCH_ENGINES as readonly string[]).includes(id)) return { id: id as SearchEngine, template: SEARCH_TEMPLATES[id as SearchEngine] };
  if (id && id.startsWith(CUSTOM_PREFIX)) {
    const custom = customs.find((c) => c.id === id.slice(CUSTOM_PREFIX.length));
    if (custom) return { id: id as SearchEngineId, template: custom.template, custom };
  }
  return { id: 'duckduckgo', template: SEARCH_TEMPLATES.duckduckgo };
}

/** The search address for `query`: every `%s` becomes the escaped words. */
export function searchUrlFor(template: string, query: string): string {
  const q = encodeURIComponent(query);
  return template.split('%s').join(q);
}

export type BrowserTarget =
  | { kind: 'empty' }
  | { kind: 'url'; url: string }
  | { kind: 'magnet'; uri: string };

const HOST_LIKE = /^(?:localhost|(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}|\d{1,3}(?:\.\d{1,3}){3})(?::\d{1,5})?(?:[/?#]\S*)?$/i;
const LOCAL_LIKE = /^(?:localhost|\d{1,3}(?:\.\d{1,3}){3})(?::|\/|\?|#|$)/i;

/**
 * What the user typed in the address bar. A web link loads as is, a magnet link goes to Add torrent,
 * a bare host gets a scheme, and anything else becomes a search on the chosen engine.
 * Only http and https load. Other schemes (javascript:, file:, intent:) turn into a search.
 *
 * `httpsFirst` is the "Try https first" setting. When it is on, a bare host gets `http://`: the view tries https first
 * and falls back to http when https fails (a certificate that doesn't cover the name, no https server), the way
 * browsers treat an address typed without a scheme. Only an address typed with `https://` refuses a bad certificate.
 * When it is off, or the host has a port, a bare host gets `https://`, as it always did.
 */
export function toBrowserUrl(
  text: string,
  engine: string = 'duckduckgo',
  customs: readonly CustomEngine[] = [],
  httpsFirst = false,
): BrowserTarget {
  const t = (text ?? '').trim();
  if (!t) return { kind: 'empty' };
  if (/^magnet:/i.test(t)) return { kind: 'magnet', uri: t };
  if (/^https?:\/\/[^\s/?#]+\S*$/i.test(t)) return { kind: 'url', url: t };
  if (!/\s/.test(t) && HOST_LIKE.test(t)) {
    // A port other than the default is never tried as https first, so such an address keeps its old `https://`.
    const tryFirst = httpsFirst && !/^[^/?#]*:\d/.test(t);
    return { kind: 'url', url: `${LOCAL_LIKE.test(t) || tryFirst ? 'http' : 'https'}://${t}` };
  }
  return { kind: 'url', url: searchUrlFor(resolveEngine(engine, customs).template, t) };
}

/** The host of an http(s) link without a port or credentials, lower case, or '' when there is none. */
export function hostOf(url: string): string {
  const m = /^https?:\/\/(?:[^/?#@]*@)?(\[[^\]]+\]|[^/?#:]+)/i.exec((url ?? '').trim());
  return m ? m[1].toLowerCase() : '';
}

/** True for an https link with a host: the only kind a block list address may be. */
export function isHttpsUrl(text: string): boolean {
  const t = (text ?? '').trim();
  return /^https:\/\/[^\s/?#]+\S*$/i.test(t) && hostOf(t) !== '';
}

/** `www.` dropped, so one choice covers the site and its www form. */
export function siteKey(host: string): string {
  return (host ?? '').toLowerCase().replace(/^www\./, '');
}

/** True when `host` is one of `allowed` or a subdomain of one. */
export function isAllowedHost(allowed: readonly string[], host: string): boolean {
  const h = siteKey(host);
  if (!h) return false;
  return allowed.some((a) => h === a || h.endsWith(`.${a}`));
}

/** Adds or removes the site of `host` from the allow list. Returns a new list. */
export function toggleAllowedHost(allowed: readonly string[], host: string): string[] {
  const key = siteKey(host);
  if (!key) return [...allowed];
  if (isAllowedHost(allowed, key)) return allowed.filter((a) => !(key === a || key.endsWith(`.${a}`)));
  return [...allowed, key];
}

/** At most one notice per `gapMs`. Returns whether to show now. */
export function noticeAllowed(lastAt: number, now: number, gapMs = 5000): boolean {
  return lastAt <= 0 || now - lastAt >= gapMs;
}

/**
 * expo-router hands `redirectSystemPath` the FULL url for a custom-scheme link
 * (`maglev://browser?url=...`, see expo-router build/getLinkingConfig.js ~L90 and link/linking.js ~L155),
 * not a bare route. Strips `maglev://` and `maglev:///` so route matching sees `/browser?...`.
 * Other strings (magnet:, https:, file:, content:, plain paths) are returned unchanged.
 */
export function appPath(path: string): string {
  const m = /^(?:ndm|maglev):(?:\/\/\/?)?(.*)$/is.exec(path);
  if (!m) return path;
  return m[1].startsWith('/') ? m[1] : `/${m[1]}`;
}

/**
 * `maglev://browser?url=` arrives as a router path. It opens that http(s) page in a new tab, like any browser
 * opening a link, so "Find videos on this page" must load
 * the page, not a blank tab with the address filled in). Only `url` is read; every other parameter is dropped.
 * Returns null when the path is not the browser route.
 */
export function browserIntentRoute(path: string, now: number = Date.now()): string | null {
  const s = appPath((path ?? '').trim());
  // Both routes that render the browser screen: the /browser stack screen and the Browser tab (/browse, also
  // reachable as /(tabs)/browse). An outside link to either must get the link rules, or it would load as typed.
  const m = /^\/?(?:\(tabs\)\/)?browser?(?:\/)?(?:\?([^#]*))?(?:#.*)?$/i.exec(s);
  if (!m) return null;
  let url = '';
  for (const part of (m[1] ?? '').split('&')) {
    const eq = part.indexOf('=');
    if (eq < 0) continue;
    let key = part.slice(0, eq);
    try {
      key = decodeURIComponent(key);
    } catch {
      // keep the raw key
    }
    if (key.trim().toLowerCase() !== 'url') continue;
    try {
      url = decodeURIComponent(part.slice(eq + 1).replace(/\+/g, ' '));
    } catch {
      url = '';
    }
    break;
  }
  url = url.trim();
  if (!/^https?:\/\/[^\s/?#]+\S*$/i.test(url)) return '/browser';
  // source=link: the page did not come from the address bar, so the view applies the link-tap refusals.
  // open=<ms>: a fresh nonce per deep link, so the same page shared twice loads twice (app/browser.tsx).
  return `/browser?url=${encodeURIComponent(url)}&source=link&open=${Math.floor(now)}`;
}

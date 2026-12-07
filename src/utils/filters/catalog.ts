/**
 * The filter lists Settings shows, and the move from the old single block list. Pure: no React, no native module.
 * The ids are the same as the Kotlin catalog (browser/filters/FilterCatalog.kt) and scripts/build-filter-lists.js.
 */
import type { UboList } from './uboCatalog.ts';

/** The StevenBlack hosts list: the only list before 1.4, and now an optional one, off by default. */
export const STEVENBLACK_URL = 'https://raw.githubusercontent.com/StevenBlack/hosts/master/hosts';

export type FilterSection = 'ads' | 'privacy' | 'security' | 'fixes' | 'hosts';

export interface FilterListDef {
  id: string;
  section: FilterSection;
  /** The APK carries it and it is on by default. */
  bundled: boolean;
}

export const FILTER_LISTS: readonly FilterListDef[] = [
  { id: 'easylist', section: 'ads', bundled: true },
  { id: 'ubo-filters', section: 'ads', bundled: true },
  { id: 'easyprivacy', section: 'privacy', bundled: true },
  { id: 'ubo-privacy', section: 'privacy', bundled: true },
  { id: 'ubo-badware', section: 'security', bundled: true },
  { id: 'ubo-unbreak', section: 'fixes', bundled: true },
  { id: 'ubo-quick-fixes', section: 'fixes', bundled: true },
  { id: 'hagezi-pro', section: 'privacy', bundled: true },
  { id: 'maglev-fixes', section: 'fixes', bundled: true },
  { id: 'stevenblack', section: 'hosts', bundled: false },
];

export const FILTER_SECTIONS: readonly FilterSection[] = ['ads', 'privacy', 'security', 'fixes', 'hosts'];

/** The lists on for a fresh install: the nine the APK carries. */
export const DEFAULT_FILTER_LISTS: readonly string[] = FILTER_LISTS.filter((l) => l.bundled).map((l) => l.id);

const KNOWN = new Set(FILTER_LISTS.map((l) => l.id));
export const isBuiltInList = (id: string): boolean => KNOWN.has(id);

/** A stable id for a list address added before 1.4: `custom-` and an FNV-1a hash of the address. */
export function customListId(url: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < url.length; i++) {
    h ^= url.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return `custom-${h.toString(16).padStart(8, '0')}`;
}

/**
 * What 1.4 makes of the list addresses saved by 1.3 and older (`blocklistUrls`), once:
 * - none, or StevenBlack alone (the default, never touched): the nine lists, StevenBlack off, as a fresh install;
 * - anything else: every address stays on, StevenBlack as its own list when it was there, the others as lists under
 *   Hosts (hosts files, as Maglev always read them).
 */
export function migrateBlocklistUrls(urls: readonly string[]): { filterLists: string[]; customLists: string[] } {
  const clean = [...new Set(urls.map((u) => u.trim()).filter((u) => /^https:\/\/\S+$/i.test(u)))];
  if (clean.length === 0 || (clean.length === 1 && clean[0] === STEVENBLACK_URL)) {
    return { filterLists: [...DEFAULT_FILTER_LISTS], customLists: [] };
  }
  const customLists = clean.filter((u) => u !== STEVENBLACK_URL);
  const filterLists = [...DEFAULT_FILTER_LISTS, ...(clean.includes(STEVENBLACK_URL) ? ['stevenblack'] : []), ...customLists.map(customListId)];
  return { filterLists, customLists };
}

/** A list of uBlock Origin's catalog that is switched on: the address and format native downloads it with. */
export interface CatalogConfig {
  id: string;
  url: string;
  format: 'standard' | 'hosts';
}

/**
 * What native gets from the prefs: the lists on, the added addresses with their ids, and the address of each catalog
 * list that is on (only those; the rest of the catalog stays in the app). A `ubo:` id the catalog doesn't know is left
 * out. [quiet] are lists Maglev switched on itself this session, so a failed first download isn't taken as a tap that
 * should switch them back off.
 */
export function filterConfigOf(
  filterLists: readonly string[],
  customLists: readonly string[],
  catalog: readonly UboList[] = [],
  quiet: readonly string[] = [],
): { enabled: string[]; custom: { id: string; url: string }[]; catalog: CatalogConfig[]; quiet: string[] } {
  const custom = customLists.map((url) => ({ id: customListId(url), url }));
  const byId = new Map(catalog.map((l) => [l.id, l]));
  const allowed = new Set([...KNOWN, ...custom.map((c) => c.id)]);
  const enabled = filterLists.filter((id) => allowed.has(id) || byId.has(id));
  const on = new Set(enabled);
  const chosen = [...on].map((id) => byId.get(id)).filter((l): l is UboList => l !== undefined);
  return {
    enabled,
    custom,
    catalog: chosen.map((l) => ({ id: l.id, url: l.url, format: l.format })),
    quiet: quiet.filter((id) => on.has(id) && byId.has(id)),
  };
}

/**
 * Pure helpers and defaults for "Sort by type" folder names (#225).
 * No React or native module imports so Node tests can import directly.
 */

export const SORT_CATEGORY_IDS = [
  'videos',
  'music',
  'documents',
  'archives',
  'apps',
  'images',
  'other',
] as const;

export type SortCategoryId = (typeof SORT_CATEGORY_IDS)[number];

export type SortByTypeFolders = Record<SortCategoryId, string>;

export interface SortByTypeSettings {
  enabled: boolean;
  folders: SortByTypeFolders;
}

export const DEFAULT_SORT_FOLDERS: SortByTypeFolders = {
  videos: 'Videos',
  music: 'Music',
  documents: 'Documents',
  archives: 'Archives',
  apps: 'Apps',
  images: 'Images',
  other: 'Other',
};

/**
 * On for a new install. Saved settings without the field (an update from 1.2, or an older backup) load it off in
 * `sanitizeSortByType`, so nobody's downloads start landing in new folders without them choosing it.
 */
export const DEFAULT_SORT_BY_TYPE: SortByTypeSettings = {
  enabled: true,
  folders: { ...DEFAULT_SORT_FOLDERS },
};

function utf8Length(cp: number): number {
  return cp > 0xffff ? 4 : cp > 0x7ff ? 3 : cp > 0x7f ? 2 : 1;
}

/** Code points that continue the cluster before them. The same table is in Rust's `extends_cluster`. */
function extendsCluster(cp: number): boolean {
  return (
    (cp >= 0x0300 && cp <= 0x036f) ||
    (cp >= 0x1ab0 && cp <= 0x1aff) ||
    (cp >= 0x1dc0 && cp <= 0x1dff) ||
    cp === 0x200d ||
    (cp >= 0x20d0 && cp <= 0x20ff) ||
    (cp >= 0xfe00 && cp <= 0xfe0f) ||
    (cp >= 0xfe20 && cp <= 0xfe2f) ||
    (cp >= 0x1f3fb && cp <= 0x1f3ff) ||
    (cp >= 0xe0020 && cp <= 0xe007f) ||
    (cp >= 0xe0100 && cp <= 0xe01ef)
  );
}

function isRegionalIndicator(cp: number): boolean {
  return cp >= 0x1f1e6 && cp <= 0x1f1ff;
}

/**
 * Keeps whole clusters while the text stays within `maxChars` code points and `maxBytes` UTF-8
 * bytes. A cluster is a base code point with its joiner chains, selectors, marks and skin tones,
 * and a flag is its two regional indicators, so the cut never splits one. `Intl.Segmenter` is not
 * on every Hermes build, and a fixed rule keeps the result identical to Rust's `cap_on_clusters`.
 */
export function capOnClusters(text: string, maxChars: number, maxBytes: number): string {
  const cps = Array.from(text, (ch) => ch.codePointAt(0)!);
  let out = '';
  let chars = 0;
  let bytes = 0;
  let i = 0;
  while (i < cps.length) {
    const start = i;
    i += 1;
    if (isRegionalIndicator(cps[start]) && i < cps.length && isRegionalIndicator(cps[i])) i += 1;
    while (i < cps.length && extendsCluster(cps[i])) {
      const joiner = cps[i] === 0x200d;
      i += 1;
      if (joiner && i < cps.length) i += 1;
    }
    let clusterBytes = 0;
    for (let k = start; k < i; k++) clusterBytes += utf8Length(cps[k]);
    if (chars + (i - start) > maxChars || bytes + clusterBytes > maxBytes) break;
    for (let k = start; k < i; k++) out += String.fromCodePoint(cps[k]);
    chars += i - start;
    bytes += clusterBytes;
  }
  return out;
}

/**
 * Cleans one folder name segment using the same rules as `subfolderName` and Rust's `clean_folder_name`:
 * strips control chars and reserved characters, removes `..`, drops leading dots, caps at 64 chars
 * and 200 UTF-8 bytes, cutting only between grapheme clusters, so multi-byte emoji stay below
 * filename byte limits.
 */
export function cleanSortFolderName(input: string): string {
  let n = (input ?? '').replace(/[\u0000-\u001f\u007f]/g, '').replace(/[\\/:*?"<>|]/g, '');
  while (n.includes('..')) n = n.replace(/\.\./g, '');
  n = n.replace(/\s+/g, ' ').trim().replace(/^\.+/, '').trim();
  const out = capOnClusters(n, 64, 200);
  return out.replace(/[. ]+$/, '');
}

function isPlain(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/**
 * Sanitizes a raw `sortByType` payload, keeping every valid unique name and resetting any
 * empty or case-insensitively colliding folder back to its default. Guarantees all seven
 * resulting folder names are distinct ignoring case.
 */
export function sanitizeSortByType(raw: unknown): {
  value: SortByTypeSettings;
  resetCategories: SortCategoryId[];
} {
  const src = isPlain(raw) ? raw : {};
  const enabled = src.enabled === true;
  const rawFolders = isPlain(src.folders) ? src.folders : {};
  const vals = {} as SortByTypeFolders;
  const reset = new Set<SortCategoryId>();

  const seenLower: Map<string, SortCategoryId> = new Map();
  for (const id of SORT_CATEGORY_IDS) {
    const rawVal = rawFolders[id];
    const hasField = typeof rawVal === 'string';
    const cleaned = hasField ? cleanSortFolderName(rawVal) : DEFAULT_SORT_FOLDERS[id];
    const lower = cleaned.toLowerCase();
    if (!cleaned || seenLower.has(lower)) {
      reset.add(id);
      vals[id] = DEFAULT_SORT_FOLDERS[id];
    } else {
      seenLower.set(lower, id);
      vals[id] = cleaned;
    }
  }

  // Fixed-point check: if a kept custom name equals the default of any reset category,
  // reset that entry too so no two categories ever share a folder name ignoring case.
  let changed = true;
  while (changed) {
    changed = false;
    for (const id of SORT_CATEGORY_IDS) {
      if (reset.has(id)) continue;
      const lower = vals[id].toLowerCase();
      for (const rId of reset) {
        if (vals[rId].toLowerCase() === lower) {
          reset.add(id);
          vals[id] = DEFAULT_SORT_FOLDERS[id];
          changed = true;
          break;
        }
      }
    }
  }

  return {
    value: { enabled, folders: vals },
    resetCategories: SORT_CATEGORY_IDS.filter((id) => reset.has(id)),
  };
}

export type SortFolderValidation =
  | { ok: true; name: string }
  | { ok: false; reason: 'empty' }
  | { ok: false; reason: 'taken'; takenBy: SortCategoryId; takenName: string };

/**
 * Validates a rename candidate for one type folder against the remaining six folders,
 * ignoring case.
 */
export function validateSortFolderRename(
  id: SortCategoryId,
  raw: string,
  current: SortByTypeFolders,
): SortFolderValidation {
  const cleaned = cleanSortFolderName(raw);
  if (!cleaned) return { ok: false, reason: 'empty' };
  const lower = cleaned.toLowerCase();
  for (const other of SORT_CATEGORY_IDS) {
    if (other === id) continue;
    if (current[other].trim().toLowerCase() === lower) {
      return { ok: false, reason: 'taken', takenBy: other, takenName: current[other] };
    }
  }
  return { ok: true, name: cleaned };
}

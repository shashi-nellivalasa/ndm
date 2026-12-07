import type { SortByTypeFolders, SortCategoryId, StorageStatus } from '../engine/MaglevEngine.types.ts';
import { SORT_CATEGORY_IDS } from '../engine/sortFolders.ts';
import { sortByTypeCopy } from '../constants/copy.ts';

/** Strips Android primary storage prefix so paths stay readable in tight Save-to rows. */
export function friendlySavePath(path: string): string {
  return path.replace(/^\/storage\/emulated\/0\/?/, '').replace(/^\/sdcard\/?/, '') || path;
}

/** Last non-empty path segment for short prose like "into Maglev" or "goes to Downloads". */
export function rootFolderLeaf(rootDisplay: string): string {
  return rootDisplay.split(/[\\/]/).filter(Boolean).pop() || 'Maglev';
}

/** Finds whether an existing type folder is writable according to the latest StorageStatus probe. */
export function isTypeFolderUsable(storageStatus: StorageStatus | null | undefined, folderName: string | null): boolean {
  if (!folderName) return true;
  if (storageStatus?.safLost || storageStatus?.fallback) return true;
  const hit = storageStatus?.typeFolders?.find((f) => f.name === folderName);
  return hit ? hit.usable : true;
}

/** Maps a resolved type folder display name back to its SortCategoryId so the engine fixes the same type. */
export function categoryIdForFolder(folders: SortByTypeFolders, folderName: string | null): SortCategoryId | null {
  if (!folderName) return null;
  const lower = folderName.trim().toLowerCase();
  for (const id of SORT_CATEGORY_IDS) {
    if (folders[id].trim().toLowerCase() === lower) return id;
  }
  return null;
}

/** Basename of the largest selected file (ties broken by first listed, matching Rust's sort.rs). */
export function largestSelectedFileName(
  files: readonly { path: string; length: number }[],
  selectedIndices: ReadonlySet<number>,
  getIndex: (idx: number) => number,
): string | null {
  let bestPath: string | null = null;
  let bestLen = -1;
  for (let i = 0; i < files.length; i++) {
    if (!selectedIndices.has(getIndex(i))) continue;
    const f = files[i];
    if (f.length > bestLen) {
      bestLen = f.length;
      bestPath = f.path;
    }
  }
  if (!bestPath) return null;
  return bestPath.split(/[\\/]/).filter(Boolean).pop() || bestPath;
}

export interface SavePreviewInput {
  sortEnabled: boolean;
  customFolderLabel: string | null;
  customNote?: string | null;
  isStagingRoot?: boolean;
  previewFolder: string | null;
  storageStatus: StorageStatus | null | undefined;
  rootDisplay: string;
  torrentSubfolder?: string | null;
  largestFileName?: string | null;
}

export interface SavePreviewResult {
  destination: string;
  note: string | null;
  unusableFallback: boolean;
}

/** Computes the exact Save-to destination line and muted helper caption shown across Add & Browser sheets. */
export function buildSavePreview(input: SavePreviewInput): SavePreviewResult {
  const rootShort = friendlySavePath(input.rootDisplay);
  if (input.customFolderLabel) {
    return {
      destination: friendlySavePath(input.customFolderLabel),
      note: input.sortEnabled ? (input.customNote ?? sortByTypeCopy.preview.pickedAsIs) : null,
      unusableFallback: false,
    };
  }
  if (!input.sortEnabled) {
    return { destination: rootShort, note: null, unusableFallback: false };
  }
  if (!input.previewFolder) {
    return {
      destination: rootShort,
      note: sortByTypeCopy.preview.pickedWhenItStarts,
      unusableFallback: false,
    };
  }
  if (!isTypeFolderUsable(input.storageStatus, input.previewFolder)) {
    return {
      destination: rootShort,
      note: sortByTypeCopy.preview.unwritableFallback(input.previewFolder, rootFolderLeaf(rootShort)),
      unusableFallback: true,
    };
  }
  const base = `${rootShort.replace(/\/+$/, '')}/${input.previewFolder}`;
  const destination = input.torrentSubfolder ? `${base}/${input.torrentSubfolder}` : base;
  const note = input.largestFileName
    ? sortByTypeCopy.preview.torrentLargestDecides(input.largestFileName)
    : input.isStagingRoot
      ? sortByTypeCopy.preview.sortedCopiedWhenDone
      : sortByTypeCopy.preview.sortedByType;
  return { destination, note, unusableFallback: false };
}

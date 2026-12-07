import { reserveBytes } from './freeSpace.ts';

export const ADMISSION_RESERVE_BYTES = 200 * 1024 * 1024;
const ADMISSION_TIGHT_BAND_BYTES = 1024 * 1024 * 1024;

export function admissionFree(fs: { freeBytes: number; totalBytes?: number; targetFreeBytes?: number | null }): number {
  const free = Math.min(fs.freeBytes, fs.targetFreeBytes ?? fs.freeBytes);
  const extra = Math.max(0, reserveBytes(fs.totalBytes ?? 0) - ADMISSION_RESERVE_BYTES);
  return Math.max(0, free - extra);
}

export type AdmissionResult = 'Fits' | 'Tight' | 'DoesntFit';

export interface AdmissionInput {
  freeBytes: number;
  pendingNeed: number;
  stagingFactor: number;
  selectionBytes: number;
}

export interface AdmissionOutcome {
  result: AdmissionResult;
  need: number;
  budget: number;
  leftAfter: number;
}

export interface PendingTorrent {
  finished?: boolean;
  includedBytes?: number;
  downloadedBytes: number;
}

export interface PendingDownload {
  state: string;
  size: number | null;
  downloaded: number;
  error?: { code: string; httpStatus?: number | null } | null;
}

const RETRYABLE_STATUSES = [408, 429, 500, 502, 503, 504];

function downloadStillWrites(d: Pick<PendingDownload, 'state' | 'error'>): boolean {
  switch (d.state) {
    case 'queued':
    case 'resolving':
    case 'downloading':
    case 'paused':
      return true;
    case 'error': {
      const code = d.error?.code;
      if (code === 'NETWORK' || code === 'STALLED') return true;
      return code === 'HTTP_STATUS' && RETRYABLE_STATUSES.includes(d.error?.httpStatus ?? -1);
    }
    default:
      return false;
  }
}

export function pendingNeedOf(torrents: readonly PendingTorrent[], downloads: readonly PendingDownload[]): number {
  let need = 0;
  for (const t of torrents) {
    if (t.finished) continue;
    need += Math.max(0, (t.includedBytes ?? 0) - t.downloadedBytes);
  }
  for (const d of downloads) {
    if (!downloadStillWrites(d) || !d.size || d.size <= 0) continue;
    need += Math.max(0, d.size - d.downloaded);
  }
  return need;
}

export type OneTapDecision = 'add' | 'addWithNotice' | 'openSheet';

export function oneTapDecision(result: AdmissionResult): OneTapDecision {
  if (result === 'Fits') return 'add';
  if (result === 'Tight') return 'addWithNotice';
  return 'openSheet';
}

export function admit({ freeBytes, pendingNeed, stagingFactor, selectionBytes }: AdmissionInput): AdmissionOutcome {
  const need = Math.max(0, selectionBytes) * Math.max(1, stagingFactor);
  const budget = freeBytes - Math.max(0, pendingNeed) - ADMISSION_RESERVE_BYTES;
  const leftAfter = budget - need;
  const result: AdmissionResult =
    leftAfter < 0 ? 'DoesntFit' : leftAfter < ADMISSION_TIGHT_BAND_BYTES ? 'Tight' : 'Fits';
  return { result, need, budget, leftAfter };
}

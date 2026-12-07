import type { PausedBy, TorrentState } from '../engine/MaglevEngine.types.ts';

export type PendingKind = 'pause' | 'resume' | 'remove';

export interface PendingEntry {
  kind: PendingKind;
  since: number;
  group: number;
  confirmed: boolean;
}

export type PendingMap = Readonly<Record<string, PendingEntry>>;

export const EMPTY_PENDING: PendingMap = Object.freeze({});

export interface OptimisticRow {
  id: string;
  state: TorrentState;
  pausedBy?: PausedBy | null;
  downloadSpeedBytes: number;
  uploadSpeedBytes: number;
  rawDownBps?: number;
  rawUpBps?: number;
  etaSeconds: number;
  pending?: boolean;
  pendingAction?: PendingKind;
}

export function beginPending(
  map: PendingMap,
  ids: readonly string[],
  kind: PendingKind,
  group: number,
  now: number,
): PendingMap {
  if (ids.length === 0) return map;
  const next: Record<string, PendingEntry> = { ...map };
  for (const id of ids) next[id] = { kind, since: now, group, confirmed: false };
  return next;
}

export function confirmGroup(map: PendingMap, group: number): PendingMap {
  let next: Record<string, PendingEntry> | null = null;
  for (const id of Object.keys(map)) {
    const e = map[id];
    if (e.group !== group || e.confirmed) continue;
    next ??= { ...map };
    next[id] = { ...e, confirmed: true };
  }
  return next ?? map;
}

export function failGroup(map: PendingMap, group: number): PendingMap {
  let next: Record<string, PendingEntry> | null = null;
  for (const id of Object.keys(map)) {
    if (map[id].group !== group) continue;
    next ??= { ...map };
    delete next[id];
  }
  return next ?? map;
}

export function isSettled(row: Pick<OptimisticRow, 'state'> | undefined, entry: Pick<PendingEntry, 'kind'>): boolean {
  if (entry.kind === 'remove') return row === undefined;
  if (row === undefined) return true;
  return entry.kind === 'pause' ? row.state === 'PAUSED' : row.state !== 'PAUSED';
}

export function settlePending(
  map: PendingMap,
  rows: readonly Pick<OptimisticRow, 'id' | 'state'>[],
  now: number,
  timeoutMs: number,
): PendingMap {
  const ids = Object.keys(map);
  if (ids.length === 0) return map;
  const byId = new Map<string, Pick<OptimisticRow, 'id' | 'state'>>();
  for (const r of rows) byId.set(r.id, r);
  let next: Record<string, PendingEntry> | null = null;
  for (const id of ids) {
    const e = map[id];
    const row = byId.get(id);
    const agreed = isSettled(row, e) && (e.confirmed || e.kind === 'remove' || row === undefined);
    if (now - e.since < timeoutMs && !agreed) continue;
    next ??= { ...map };
    delete next[id];
  }
  return next ?? map;
}

function overlay<T extends OptimisticRow>(row: T, entry: PendingEntry): T {
  if (entry.kind === 'pause') {
    return {
      ...row,
      state: 'PAUSED',
      pausedBy: 'user',
      downloadSpeedBytes: 0,
      uploadSpeedBytes: 0,
      rawDownBps: 0,
      rawUpBps: 0,
      etaSeconds: 0,
      pending: true,
      pendingAction: 'pause',
    };
  }
  if (entry.kind === 'resume') {
    return { ...row, pending: true, pendingAction: 'resume' };
  }
  return row;
}

export function applyPending<T extends OptimisticRow>(rows: readonly T[], map: PendingMap): T[] {
  const out: T[] = [];
  for (const r of rows) {
    const entry = map[r.id];
    if (entry?.kind === 'remove') continue;
    out.push(entry ? overlay(r, entry) : r);
  }
  return out;
}

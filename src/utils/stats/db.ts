import { kvGet, kvSet } from '../prefs/kv.ts';
import { dayKey } from './time.ts';
import type { DailyRow, DayCounts, MonthlyRow, StatsRecord } from './types.ts';
import type { StatsPrefs } from './prefs.ts';

export interface StatsSection {
  v: 1;
  records: StatsRecord[];
  daily: DailyRow[];
  monthly: MonthlyRow[];
}

const STATS_STORE_KEY = 'maglev.stats.data.v1';
const RETENTION_MONTHS = 24;

function loadStored(): StatsSection {
  try {
    const raw = kvGet(STATS_STORE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<StatsSection>;
      if (parsed && Array.isArray(parsed.records) && Array.isArray(parsed.daily) && Array.isArray(parsed.monthly)) {
        return { v: 1, records: parsed.records, daily: parsed.daily, monthly: parsed.monthly };
      }
    }
  } catch {
    // ignore corrupt payload
  }
  return { v: 1, records: [], daily: [], monthly: [] };
}

export function createKvStatsStore(_prefs: () => StatsPrefs) {
  let data = loadStored();
  const listeners = new Set<() => void>();
  let version = 0;

  const save = () => {
    kvSet(STATS_STORE_KEY, JSON.stringify(data));
  };

  const notify = () => {
    version++;
    save();
    listeners.forEach((l) => l());
  };

  async function addDaily(day: string, d: Partial<DayCounts>): Promise<void> {
    const idx = data.daily.findIndex((r) => r.day === day);
    const cur: DailyRow =
      idx >= 0
        ? { ...data.daily[idx] }
        : { day, downloaded: 0, uploaded: 0, mobile: 0, wifi: 0, finished: 0, failed: 0, cancelled: 0, activeSecs: 0 };
    cur.downloaded += d.downloaded ?? 0;
    cur.uploaded += d.uploaded ?? 0;
    cur.mobile += d.mobile ?? 0;
    cur.wifi += d.wifi ?? 0;
    cur.finished += d.finished ?? 0;
    cur.failed += d.failed ?? 0;
    cur.cancelled += d.cancelled ?? 0;
    cur.activeSecs = (cur.activeSecs ?? 0) + Math.max(0, Math.floor(d.activeSecs ?? 0));
    if (idx >= 0) data.daily[idx] = cur;
    else data.daily.push(cur);
    notify();
  }

  async function recordFinished(r: StatsRecord, tz?: number): Promise<boolean> {
    if (data.records.some((x) => x.id === r.id)) return false;
    data.records.push(r);
    await addDaily(dayKey(r.finishedAt * 1000, tz), { finished: 1 });
    return true;
  }

  const listRecords = async (): Promise<StatsRecord[]> =>
    data.records.slice().sort((a, b) => a.finishedAt - b.finishedAt || a.id.localeCompare(b.id));

  const listDaily = async (): Promise<DailyRow[]> =>
    data.daily.slice().sort((a, b) => a.day.localeCompare(b.day));

  const listMonthly = async (): Promise<MonthlyRow[]> =>
    data.monthly.slice().sort((a, b) => a.month.localeCompare(b.month));

  async function foldOld(now: number, tz?: number): Promise<number> {
    const cut = new Date(now);
    cut.setUTCMonth(cut.getUTCMonth() - RETENTION_MONTHS);
    const cutoff = Math.floor(cut.getTime() / 1000);
    const old = data.records.filter((r) => r.finishedAt < cutoff);
    if (old.length === 0) return 0;

    for (const r of old) {
      const month = dayKey(r.finishedAt * 1000, tz).slice(0, 7);
      let m = data.monthly.find((x) => x.month === month);
      if (!m) {
        m = { month, downloaded: 0, uploaded: 0, wifi: 0, mobile: 0, finished: 0, activeSecs: 0, retried: 0 };
        data.monthly.push(m);
      }
      m.downloaded += r.sessionBytes;
      m.uploaded += r.uploaded;
      m.wifi += r.bytesWifi;
      m.mobile += r.bytesMobile;
      m.finished += 1;
      m.activeSecs += r.activeSecs;
      if (r.retries > 0) m.retried += 1;
    }
    const oldIds = new Set(old.map((r) => r.id));
    data.records = data.records.filter((r) => !oldIds.has(r.id));
    notify();
    return old.length;
  }

  async function reset(): Promise<void> {
    data = { v: 1, records: [], daily: [], monthly: [] };
    notify();
  }

  async function exportSection(): Promise<StatsSection> {
    return { v: 1, records: await listRecords(), daily: await listDaily(), monthly: await listMonthly() };
  }

  async function importSection(s: StatsSection): Promise<{ records: number; daily: number; monthly: number }> {
    const out = { records: 0, daily: 0, monthly: 0 };
    const recIds = new Set(data.records.map((r) => r.id));
    for (const r of s.records) {
      if (!recIds.has(r.id)) {
        data.records.push(r);
        recIds.add(r.id);
        out.records++;
      }
    }
    const days = new Set(data.daily.map((d) => d.day));
    for (const d of s.daily) {
      if (!days.has(d.day)) {
        data.daily.push(d);
        days.add(d.day);
        out.daily++;
      }
    }
    const months = new Set(data.monthly.map((m) => m.month));
    for (const m of s.monthly) {
      if (!months.has(m.month)) {
        data.monthly.push(m);
        months.add(m.month);
        out.monthly++;
      }
    }
    notify();
    return out;
  }

  return {
    addDaily,
    recordFinished,
    listRecords,
    listDaily,
    listMonthly,
    foldOld,
    reset,
    exportSection,
    importSection,
    subscribe: (l: () => void) => {
      listeners.add(l);
      return () => {
        listeners.delete(l);
      };
    },
    getVersion: () => version,
  };
}

export async function openStatsDb() {
  return null;
}

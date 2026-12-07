import { useEffect, useState } from 'preact/hooks';
import { formatBytes, formatEta } from '../constants/format.ts';
import { useTheme } from '../context/ThemeContext.tsx';
import { getStatsStore, subscribeLive } from '../utils/stats/index.ts';
import type { DailyRow, StatsRecord } from '../utils/stats/types.ts';
import { PixelIcon } from '../components/PixelIcon.tsx';

export function StatsScreen() {
  const { colors } = useTheme();
  const [daily, setDaily] = useState<DailyRow[]>([]);
  const [records, setRecords] = useState<StatsRecord[]>([]);

  async function refresh() {
    const store = await getStatsStore();
    const [d, r] = await Promise.all([store.listDaily(), store.listRecords()]);
    setDaily(d.slice().reverse());
    setRecords(r.slice().reverse());
  }

  useEffect(() => {
    void refresh();
    return subscribeLive(() => void refresh());
  }, []);

  const totals = daily.reduce(
    (acc, d) => ({
      downloaded: acc.downloaded + d.downloaded,
      uploaded: acc.uploaded + d.uploaded,
      finished: acc.finished + d.finished,
      activeSecs: acc.activeSecs + (d.activeSecs ?? 0),
    }),
    { downloaded: 0, uploaded: 0, finished: 0, activeSecs: 0 },
  );

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(170px, 1fr))', gap: 10 }}>
        <div class="card">
          <div style={{ fontSize: 11, color: colors.textMuted }}>TOTAL DOWNLOADED</div>
          <div class="mono" style={{ fontSize: 22, fontWeight: 700, color: colors.download }}>
            {formatBytes(totals.downloaded)}
          </div>
        </div>
        <div class="card">
          <div style={{ fontSize: 11, color: colors.textMuted }}>TOTAL UPLOADED</div>
          <div class="mono" style={{ fontSize: 22, fontWeight: 700, color: colors.upload }}>
            {formatBytes(totals.uploaded)}
          </div>
        </div>
        <div class="card">
          <div style={{ fontSize: 11, color: colors.textMuted }}>COMPLETED</div>
          <div class="mono" style={{ fontSize: 22, fontWeight: 700, color: colors.accentText }}>
            {totals.finished}
          </div>
        </div>
        <div class="card">
          <div style={{ fontSize: 11, color: colors.textMuted }}>ACTIVE TIME</div>
          <div class="mono" style={{ fontSize: 22, fontWeight: 700 }}>
            {formatEta(totals.activeSecs)}
          </div>
        </div>
      </div>

      <div class="card" style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
        <span style={{ fontWeight: 600 }}>Completed transfers ({records.length})</span>
        <button
          class="btn btn-secondary"
          onClick={async () => {
            const store = await getStatsStore();
            await store.reset();
            await refresh();
          }}
        >
          <PixelIcon name="trash" size={16} color={colors.danger} /> Clear stats
        </button>
      </div>

      {records.slice(0, 50).map((r) => (
        <div key={r.id} class="card" style={{ display: 'flex', justifyContent: 'space-between', gap: 10 }}>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{r.name}</div>
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
              {r.kind.toUpperCase()} · {formatBytes(r.size)} · {new Date(r.finishedAt * 1000).toLocaleString()}
            </div>
          </div>
          <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
            ↓ {formatBytes(r.sessionBytes)}
          </div>
        </div>
      ))}
    </div>
  );
}

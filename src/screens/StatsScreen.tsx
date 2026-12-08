import { useEffect, useState } from 'preact/hooks';
import { formatBytes, formatEta } from '../constants/format.ts';
import { useTheme } from '../context/ThemeContext.tsx';
import { getStatsStore, subscribeLive } from '../utils/stats/index.ts';
import type { DailyRow, StatsRecord } from '../utils/stats/types.ts';
import { PixelIcon } from '../components/PixelIcon.tsx';

function DailyTrafficChart({ rows }: { rows: DailyRow[] }) {
  const { colors } = useTheme();
  const recent = rows.slice(0, 14).slice().reverse();
  const w = 640;
  const h = 192;
  const padTop = 12;
  const padBottom = 24;
  const plotH = h - padTop - padBottom;
  const maxBytes = Math.max(
    1024 * 1024,
    ...recent.map((r) => Math.max(r.downloaded, r.uploaded)),
  );

  if (recent.length === 0) {
    return (
      <div style={{ padding: '24px 0', textAlign: 'center', fontSize: 13, color: colors.textMuted }}>
        No daily transfer history recorded yet
      </div>
    );
  }

  const slotW = w / recent.length;
  const barW = Math.max(4, Math.min(18, slotW * 0.34));

  return (
    <div class="stack-sm">
      <div class="row-between">
        <div class="heading" style={{ fontSize: 14 }}>Daily throughput</div>
        <div class="row mono" style={{ fontSize: 12, color: colors.textMuted, gap: 12 }}>
          <span class="row" style={{ gap: 6 }}>
            <span style={{ width: 8, height: 8, borderRadius: 2, background: colors.download }} />
            Download
          </span>
          <span class="row" style={{ gap: 6 }}>
            <span style={{ width: 8, height: 8, borderRadius: 2, background: colors.upload }} />
            Upload
          </span>
        </div>
      </div>

      <svg width="100%" height={h} viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none" style={{ display: 'block' }}>
        {[0.25, 0.5, 0.75, 1].map((frac) => {
          const y = padTop + plotH * (1 - frac);
          return (
            <line
              key={frac}
              x1={0}
              x2={w}
              y1={y}
              y2={y}
              stroke={colors.outline}
              stroke-width="1"
            />
          );
        })}

        {recent.map((d, i) => {
          const cx = i * slotW + slotW / 2;
          const downH = d.downloaded > 0 ? Math.max(2, (d.downloaded / maxBytes) * plotH) : 0;
          const upH = d.uploaded > 0 ? Math.max(2, (d.uploaded / maxBytes) * plotH) : 0;
          const label = d.day.slice(5);
          const showTick = recent.length <= 7 || i === 0 || i === recent.length - 1 || i % 3 === 0;
          return (
            <g key={d.day}>
              {downH > 0 && (
                <rect
                  x={cx - barW - 1}
                  y={padTop + plotH - downH}
                  width={barW}
                  height={downH}
                  rx={2}
                  fill={colors.download}
                />
              )}
              {upH > 0 && (
                <rect
                  x={cx + 1}
                  y={padTop + plotH - upH}
                  width={barW}
                  height={upH}
                  rx={2}
                  fill={colors.upload}
                  opacity="0.85"
                />
              )}
              {showTick && (
                <text
                  x={cx}
                  y={h - 6}
                  text-anchor="middle"
                  fill={colors.textFaint}
                  font-size="11"
                  style={{ fontVariantNumeric: 'tabular-nums' }}
                >
                  {label}
                </text>
              )}
            </g>
          );
        })}
      </svg>
    </div>
  );
}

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
    <div class="stack-lg">
      <div class="stats-grid">
        <div class="stat-card">
          <div class="stat-label">Total downloaded</div>
          <div class="stat-value mono" style={{ color: colors.download }}>
            {formatBytes(totals.downloaded)}
          </div>
        </div>
        <div class="stat-card">
          <div class="stat-label">Total uploaded</div>
          <div class="stat-value mono" style={{ color: colors.upload }}>
            {formatBytes(totals.uploaded)}
          </div>
        </div>
        <div class="stat-card">
          <div class="stat-label">Completed</div>
          <div class="stat-value mono" style={{ color: colors.accentText }}>
            {totals.finished}
          </div>
        </div>
        <div class="stat-card">
          <div class="stat-label">Active time</div>
          <div class="stat-value mono">
            {formatEta(totals.activeSecs)}
          </div>
        </div>
      </div>

      <div class="card">
        <DailyTrafficChart rows={daily} />
      </div>

      <div class="card row-between">
        <span style={{ fontWeight: 500 }}>Completed transfers ({records.length})</span>
        <button
          class="btn btn-secondary btn-sm"
          onClick={async () => {
            const store = await getStatsStore();
            await store.reset();
            await refresh();
          }}
        >
          <PixelIcon name="trash" size={16} color={colors.danger} /> Clear stats
        </button>
      </div>

      <div class="stack-sm">
        {records.slice(0, 50).map((r) => (
          <div key={r.id} class="card transfer-card">
            <div class="transfer-card-main">
              <div style={{ fontWeight: 500, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                {r.name}
              </div>
              <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
                {r.kind.toUpperCase()} · {formatBytes(r.size)} · {new Date(r.finishedAt * 1000).toLocaleDateString()}
              </div>
            </div>
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted, flexShrink: 0 }}>
              ↓ {formatBytes(r.sessionBytes)}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

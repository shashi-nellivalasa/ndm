import { useEffect, useMemo, useState } from 'preact/hooks';
import { readText } from '@tauri-apps/plugin-clipboard-manager';
import { formatBytes, formatCompactAmount, formatSpeed } from '../constants/format.ts';
import { useEngine } from '../context/EngineContext.tsx';
import { useSettings } from '../context/SettingsContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import type { DownloadSnapshot, TorrentTelemetry } from '../engine/MaglevEngine.types.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';
import { fileKind } from '../utils/fileKind.ts';
import { loadTransferSort, saveTransferSort, type SortKey } from '../utils/prefs/transfers.ts';
import { formatEta } from '../utils/rates.ts';
import { AddModal } from '../components/AddModal.tsx';
import { PixelIcon, type PixelIconName } from '../components/PixelIcon.tsx';
import { SpeedChart } from '../components/SpeedChart.tsx';
import { SubtitleModal } from '../components/SubtitleModal.tsx';
import { TransferDetailModal } from '../components/TransferDetailModal.tsx';

type Filter = 'all' | 'downloading' | 'seeding' | 'paused' | 'done' | 'errors';

const FILE_ICON: Record<ReturnType<typeof fileKind>, PixelIconName> = {
  video: 'file-video',
  audio: 'file-audio',
  image: 'file-image',
  archive: 'file-archive',
  doc: 'file-doc',
  app: 'file-app',
  disc: 'file-disc',
  other: 'file',
};

const VIDEO_EXT = /\.(mp4|mkv|webm|mov|m4v|avi|ts)$/i;

export function TransfersScreen() {
  const { settings } = useSettings();
  const { colors } = useTheme();
  const {
    status,
    torrents,
    downloads,
    debridJobs,
    activeBlocks,
    totalDownBps,
    totalUpBps,
    speedHistory,
    restartEngine,
    pauseTorrent,
    resumeTorrent,
    resumeAnywayTorrent,
    removeTorrent,
    pauseAll,
    resumeAll,
    pauseDownload,
    resumeDownload,
    resumeDownloadAnyway,
    retryDownload,
    removeDownload,
    showNotice,
    refreshNow,
  } = useEngine();

  const [filter, setFilter] = useState<Filter>('all');
  const [sort, setSort] = useState(() => loadTransferSort());
  const [showAdd, setShowAdd] = useState<{ open: boolean; initial?: string }>({ open: false });
  const [detailId, setDetailId] = useState<string | null>(null);
  const [subTarget, setSubTarget] = useState<{ path: string; name: string; bytes: number } | null>(null);
  const [relinkTarget, setRelinkTarget] = useState<{ id: string; name: string } | null>(null);
  const [relinkUrl, setRelinkUrl] = useState('');
  const [clipboardCandidate, setClipboardCandidate] = useState<string | null>(null);

  useEffect(() => {
    const checkClip = async () => {
      try {
        const text = (await readText())?.trim() ?? '';
        if (text.startsWith('magnet:') || /^https?:\/\/\S+/i.test(text)) {
          setClipboardCandidate(text);
        }
      } catch {
        // clipboard empty or permission denied
      }
    };
    void checkClip();
    const onFocus = () => void checkClip();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, []);

  function updateSort(key: SortKey) {
    const next = sort.key === key ? { key, dir: sort.dir === 'asc' ? ('desc' as const) : ('asc' as const) } : { key, dir: 'desc' as const };
    setSort(next);
    saveTransferSort(next);
  }

  const filteredTorrents = useMemo(() => {
    const list = torrents.filter((t) => {
      if (filter === 'downloading') return t.state === 'DOWNLOADING' || t.state === 'QUEUED' || t.state === 'INITIALIZING' || t.state === 'CHECKING';
      if (filter === 'seeding') return t.state === 'SEEDING';
      if (filter === 'paused') return t.state === 'PAUSED';
      if (filter === 'done') return t.finished || t.state === 'COMPLETED';
      if (filter === 'errors') return t.state === 'ERROR' || Boolean(t.health);
      return true;
    });
    return list.slice().sort((a, b) => {
      const m = sort.dir === 'asc' ? 1 : -1;
      switch (sort.key) {
        case 'name':
          return a.name.localeCompare(b.name) * m;
        case 'progress':
          return (a.progressPercent - b.progressPercent) * m;
        case 'downSpeed':
          return (a.downloadSpeedBytes - b.downloadSpeedBytes) * m;
        case 'upSpeed':
          return (a.uploadSpeedBytes - b.uploadSpeedBytes) * m;
        case 'size':
          return (a.totalSizeBytes - b.totalSizeBytes) * m;
        case 'added':
        case 'recent':
        default:
          return ((a.addedAt ?? 0) - (b.addedAt ?? 0)) * m;
      }
    });
  }, [torrents, filter, sort]);

  const filteredDownloads = useMemo(() => {
    return downloads.filter((d) => {
      if (filter === 'downloading') return d.state === 'downloading' || d.state === 'queued' || d.state === 'resolving' || d.state === 'verifying';
      if (filter === 'seeding') return false;
      if (filter === 'paused') return d.state === 'paused';
      if (filter === 'done') return d.state === 'finished';
      if (filter === 'errors') return d.state === 'error' || d.state === 'needs_link';
      return true;
    });
  }, [downloads, filter]);

  async function submitRelink() {
    if (!relinkTarget || !relinkUrl.trim()) return;
    const r = await maglevBridge.refreshDownloadUrl(relinkTarget.id, relinkUrl.trim(), {});
    if (r.ok) {
      showNotice(`Resumed ${relinkTarget.name} with new link.`, { tone: 'success' });
      setRelinkTarget(null);
      setRelinkUrl('');
      await refreshNow();
    } else {
      showNotice(r.debugMessage || "Couldn't refresh link.", { tone: 'danger' });
    }
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
      {status.kind === 'unavailable' && (
        <div class="banner" style={{ borderColor: colors.danger }}>
          <PixelIcon name="warning" size={20} color={colors.danger} />
          <div style={{ flex: 1 }}>
            <div style={{ fontWeight: 600 }}>The downloader didn't start</div>
            <div style={{ fontSize: 12, color: colors.textMuted }}>{status.message}</div>
          </div>
          <button class="btn btn-primary" onClick={() => void restartEngine()}>
            Start engine
          </button>
        </div>
      )}

      {activeBlocks.length > 0 && (
        <div class="banner" style={{ borderColor: colors.warning }}>
          <PixelIcon name="shield" size={20} color={colors.warning} />
          <div style={{ flex: 1, fontSize: 13 }}>
            Transfers paused by rule: <span class="mono">{activeBlocks.map((b) => b.tag).join(', ')}</span>
          </div>
        </div>
      )}

      {clipboardCandidate && (
        <div class="banner" style={{ borderColor: colors.accent }}>
          <PixelIcon name="clipboard" size={20} color={colors.accentText} />
          <div style={{ flex: 1, minWidth: 0 }}>
            <div style={{ fontSize: 12, color: colors.textMuted }}>Link on clipboard</div>
            <div class="mono" style={{ fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
              {clipboardCandidate}
            </div>
          </div>
          <button
            class="btn btn-primary"
            style={{ minHeight: 34, padding: '0 12px', fontSize: 12 }}
            onClick={() => {
              const u = clipboardCandidate;
              setClipboardCandidate(null);
              setShowAdd({ open: true, initial: u });
            }}
          >
            Add
          </button>
          <button class="icon-btn" onClick={() => setClipboardCandidate(null)} aria-label="Dismiss clipboard link">
            <PixelIcon name="close" size={16} />
          </button>
        </div>
      )}

      {/* Speed & action header */}
      <div class="card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 16, flexWrap: 'wrap' }}>
        <div style={{ display: 'flex', gap: 20, alignItems: 'baseline' }}>
          <div>
            <div style={{ fontSize: 11, color: colors.textMuted }}>DOWNLOAD</div>
            <div class="mono" style={{ fontSize: 20, fontWeight: 700, color: colors.download }}>
              ↓ {formatSpeed(totalDownBps)}
            </div>
          </div>
          <div>
            <div style={{ fontSize: 11, color: colors.textMuted }}>UPLOAD</div>
            <div class="mono" style={{ fontSize: 20, fontWeight: 700, color: colors.upload }}>
              ↑ {formatSpeed(totalUpBps)}
            </div>
          </div>
        </div>
        <div style={{ flex: 1, minWidth: 160, maxWidth: 320 }}>
          <SpeedChart down={speedHistory.down} up={speedHistory.up} />
        </div>
        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          <button class="btn btn-secondary" onClick={() => void pauseAll()} disabled={torrents.length + downloads.length === 0}>
            <PixelIcon name="pause" size={16} /> Pause all
          </button>
          <button class="btn btn-secondary" onClick={() => void resumeAll()} disabled={torrents.length + downloads.length === 0}>
            <PixelIcon name="play" size={16} /> Resume all
          </button>
          <button class="btn btn-primary" onClick={() => setShowAdd({ open: true })}>
            <PixelIcon name="plus" size={16} /> Add link or torrent
          </button>
        </div>
      </div>

      {/* Filter & Sort bar */}
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
        <div class="pill-bar" style={{ marginBottom: 0 }}>
          {(['all', 'downloading', 'seeding', 'paused', 'done', 'errors'] as Filter[]).map((f) => (
            <button key={f} class={`pill ${filter === f ? 'active' : ''}`} onClick={() => setFilter(f)}>
              {f.charAt(0).toUpperCase() + f.slice(1)}
            </button>
          ))}
        </div>
        <div style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
          <span style={{ fontSize: 12, color: colors.textMuted }}>Sort:</span>
          {(['recent', 'name', 'progress', 'downSpeed', 'size'] as SortKey[]).map((k) => (
            <button
              key={k}
              class={`pill ${sort.key === k ? 'active' : ''}`}
              style={{ padding: '4px 9px', fontSize: 11 }}
              onClick={() => updateSort(k)}
            >
              {k === 'downSpeed' ? 'Speed' : k.charAt(0).toUpperCase() + k.slice(1)}
              {sort.key === k ? (sort.dir === 'asc' ? ' ↑' : ' ↓') : ''}
            </button>
          ))}
        </div>
      </div>

      {/* Empty state */}
      {filteredTorrents.length === 0 && filteredDownloads.length === 0 && debridJobs.length === 0 && (
        <div class="card" style={{ textAlign: 'center', padding: '42px 20px', display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 10 }}>
          <PixelIcon name="transfers" size={48} color={colors.textFaint} />
          <div class="heading" style={{ fontSize: 17 }}>No transfers yet</div>
          <div style={{ color: colors.textMuted, maxWidth: 360 }}>
            Paste a magnet link, .torrent file, HTTP file link, HLS/DASH stream, or YouTube/X video to begin.
          </div>
          <button class="btn btn-primary" style={{ marginTop: 6 }} onClick={() => setShowAdd({ open: true })}>
            <PixelIcon name="plus" size={16} /> Add transfer
          </button>
        </div>
      )}

      {/* Debrid jobs */}
      {debridJobs.map((j) => (
        <div key={j.id} class="card" style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div style={{ fontWeight: 600 }}>{j.name}</div>
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
              Debrid ({j.service}) · {j.phase}
              {j.cloudProgress !== null ? ` · ${Math.round(j.cloudProgress * 100)}%` : ''}
              {j.error ? ` · ${j.error.message}` : ''}
            </div>
          </div>
          <div style={{ display: 'flex', gap: 6 }}>
            {j.phase === 'ask' && (
              <button class="btn btn-primary" onClick={() => void maglevBridge.debridJobAction(j.id, 'fetch').then(refreshNow)}>
                Fetch on cloud
              </button>
            )}
            <button class="btn btn-secondary" onClick={() => void maglevBridge.debridToTorrent(j.id).then(refreshNow)}>
              Direct P2P
            </button>
            <button class="icon-btn" onClick={() => void maglevBridge.debridJobAction(j.id, 'forget').then(refreshNow)}>
              <PixelIcon name="trash" size={16} color={colors.danger} />
            </button>
          </div>
        </div>
      ))}

      {/* Link & Stream Downloads */}
      {filteredDownloads.map((d) => (
        <DownloadCard
          key={d.id}
          d={d}
          showIcon={settings.appearance.showFileIcons}
          onPause={() => void pauseDownload(d.id)}
          onResume={() => void resumeDownload(d.id)}
          onResumeAnyway={() => void resumeDownloadAnyway(d.id)}
          onRetry={() => void retryDownload(d.id)}
          onRelink={() => {
            setRelinkTarget({ id: d.id, name: d.name });
            setRelinkUrl('');
          }}
          onOpen={() => void maglevBridge.openPath(`${d.folder}/${d.name}`)}
          onReveal={() => void maglevBridge.revealPath(`${d.folder}/${d.name}`)}
          onSubtitles={() =>
            setSubTarget({ path: `${d.folder}/${d.name}`, name: d.name, bytes: d.size ?? d.downloaded })
          }
          onRemove={() => void removeDownload(d.id, false)}
        />
      ))}

      {/* Torrents */}
      {filteredTorrents.map((t) => (
        <TorrentCard
          key={t.id}
          t={t}
          showIcon={settings.appearance.showFileIcons}
          onOpenDetail={() => setDetailId(t.id)}
          onPause={() => void pauseTorrent(t.id)}
          onResume={() => void resumeTorrent(t.id)}
          onResumeAnyway={() => void resumeAnywayTorrent(t.id)}
          onRemove={() => void removeTorrent(t.id, false)}
        />
      ))}

      {showAdd.open && (
        <AddModal
          initialInput={showAdd.initial}
          onClose={() => setShowAdd({ open: false })}
        />
      )}

      {detailId && <TransferDetailModal id={detailId} onClose={() => setDetailId(null)} />}

      {subTarget && (
        <SubtitleModal
          videoPath={subTarget.path}
          videoName={subTarget.name}
          videoBytes={subTarget.bytes}
          onClose={() => setSubTarget(null)}
        />
      )}

      {relinkTarget && (
        <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && setRelinkTarget(null)}>
          <div class="modal-sheet">
            <h2 class="heading" style={{ fontSize: 16 }}>Paste new link for {relinkTarget.name}</h2>
            <input
              class="field mono"
              placeholder="https://…"
              value={relinkUrl}
              onInput={(e) => setRelinkUrl((e.target as HTMLInputElement).value)}
            />
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              <button class="btn btn-ghost" onClick={() => setRelinkTarget(null)}>Cancel</button>
              <button class="btn btn-primary" onClick={() => void submitRelink()}>Resume download</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function TorrentCard({
  t,
  showIcon,
  onOpenDetail,
  onPause,
  onResume,
  onResumeAnyway,
  onRemove,
}: {
  t: TorrentTelemetry;
  showIcon: boolean;
  onOpenDetail: () => void;
  onPause: () => void;
  onResume: () => void;
  onResumeAnyway: () => void;
  onRemove: () => void;
}) {
  const { colors } = useTheme();
  const barColor =
    t.state === 'ERROR' || t.health
      ? colors.danger
      : t.state === 'PAUSED'
        ? colors.paused
        : t.finished || t.state === 'SEEDING' || t.state === 'COMPLETED'
          ? colors.accent
          : colors.download;

  const statusText =
    t.state === 'ERROR'
      ? t.error?.message || 'Error'
      : t.health
        ? `Needs attention (${t.health})`
        : t.state === 'PAUSED'
          ? t.pausedBy && t.pausedBy !== 'user'
            ? `Paused (${t.pausedBy})`
            : 'Paused'
          : t.state === 'SEEDING'
            ? `Seeding · ↑ ${formatSpeed(t.uploadSpeedBytes)} · ${t.ratio.toFixed(2)}`
            : t.state === 'COMPLETED'
              ? `Done · ${formatBytes(t.totalSizeBytes)}`
              : t.state === 'DOWNLOADING'
                ? `${formatSpeed(t.downloadSpeedBytes)} · ${formatCompactAmount(t.downloadedBytes, t.totalSizeBytes)} · ${formatEta(t.etaSeconds, null)}`
                : `${t.state.toLowerCase()} · ${formatCompactAmount(t.downloadedBytes, t.totalSizeBytes)}`;

  return (
    <div
      class="card row-interactive"
      style={{ display: 'flex', alignItems: 'center', gap: 12, cursor: 'pointer' }}
      onClick={onOpenDetail}
    >
      {showIcon && (
        <PixelIcon
          name={FILE_ICON[fileKind(t.mainFile || t.name)]}
          size={24}
          color={barColor}
        />
      )}
      <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', gap: 6 }}>
        <div style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {t.name}
        </div>
        <div class="progress-track">
          <div class="progress-fill" style={{ width: `${Math.min(100, t.progressPercent)}%`, background: barColor }} />
        </div>
        <div class="mono" style={{ fontSize: 12, color: t.state === 'ERROR' || t.health ? colors.danger : colors.textMuted }}>
          {statusText}
        </div>
      </div>
      <div style={{ display: 'flex', gap: 6 }} onClick={(e) => e.stopPropagation()}>
        {t.state === 'PAUSED' ? (
          t.pausedBy && t.pausedBy !== 'user' ? (
            <button class="btn btn-secondary" style={{ minHeight: 34, padding: '0 10px', fontSize: 12 }} onClick={onResumeAnyway}>
              Resume anyway
            </button>
          ) : (
            <button class="icon-btn" onClick={onResume} aria-label="Resume">
              <PixelIcon name="play" size={16} color={colors.accentText} />
            </button>
          )
        ) : (
          <button class="icon-btn" onClick={onPause} aria-label="Pause">
            <PixelIcon name="pause" size={16} />
          </button>
        )}
        <button class="icon-btn" onClick={onRemove} aria-label="Remove">
          <PixelIcon name="trash" size={16} color={colors.danger} />
        </button>
      </div>
    </div>
  );
}

function DownloadCard({
  d,
  showIcon,
  onPause,
  onResume,
  onResumeAnyway,
  onRetry,
  onRelink,
  onOpen,
  onReveal,
  onSubtitles,
  onRemove,
}: {
  d: DownloadSnapshot;
  showIcon: boolean;
  onPause: () => void;
  onResume: () => void;
  onResumeAnyway: () => void;
  onRetry: () => void;
  onRelink: () => void;
  onOpen: () => void;
  onReveal: () => void;
  onSubtitles: () => void;
  onRemove: () => void;
}) {
  const { colors } = useTheme();
  const pct = d.size && d.size > 0 ? Math.min(100, (d.downloaded / d.size) * 100) : d.state === 'finished' ? 100 : 0;
  const barColor =
    d.state === 'error' || d.state === 'needs_link'
      ? colors.danger
      : d.state === 'paused'
        ? colors.paused
        : d.state === 'finished'
          ? colors.accent
          : colors.download;

  const statusLine =
    d.state === 'error'
      ? d.error?.message || 'Download failed'
      : d.state === 'needs_link'
        ? 'Link expired — paste a fresh link to continue'
        : d.state === 'finished'
          ? `Done · ${formatBytes(d.size ?? d.downloaded)}`
          : d.state === 'paused'
            ? d.pausedBy && d.pausedBy !== 'user'
              ? `Paused (${d.pausedBy})`
              : `Paused · ${formatBytes(d.downloaded)}`
            : d.state === 'downloading'
              ? `${formatSpeed(d.downBps)} · ${d.size ? formatCompactAmount(d.downloaded, d.size, d.stream ? '~' : '') : formatBytes(d.downloaded)} · ${formatEta(d.eta, null)}`
              : d.state;

  const isVideo = VIDEO_EXT.test(d.name);

  return (
    <div class="card" style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
      {showIcon && <PixelIcon name={d.stream ? 'stream' : FILE_ICON[fileKind(d.name)]} size={24} color={barColor} />}
      <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', gap: 6 }}>
        <div style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {d.name}
        </div>
        <div class="progress-track">
          <div class="progress-fill" style={{ width: `${pct}%`, background: barColor }} />
        </div>
        <div class="mono" style={{ fontSize: 12, color: d.state === 'error' || d.state === 'needs_link' ? colors.danger : colors.textMuted }}>
          {statusLine}
        </div>
      </div>
      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
        {d.state === 'needs_link' && (
          <button class="btn btn-primary" style={{ minHeight: 34, padding: '0 10px', fontSize: 12 }} onClick={onRelink}>
            Paste new link
          </button>
        )}
        {d.state === 'error' && (
          <button class="icon-btn" onClick={onRetry} aria-label="Retry">
            <PixelIcon name="retry" size={16} color={colors.accentText} />
          </button>
        )}
        {d.state === 'paused' && (
          d.pausedBy && d.pausedBy !== 'user' ? (
            <button class="btn btn-secondary" style={{ minHeight: 34, padding: '0 10px', fontSize: 12 }} onClick={onResumeAnyway}>
              Resume anyway
            </button>
          ) : (
            <button class="icon-btn" onClick={onResume} aria-label="Resume">
              <PixelIcon name="play" size={16} color={colors.accentText} />
            </button>
          )
        )}
        {(d.state === 'downloading' || d.state === 'queued' || d.state === 'resolving') && (
          <button class="icon-btn" onClick={onPause} aria-label="Pause">
            <PixelIcon name="pause" size={16} />
          </button>
        )}
        {d.state === 'finished' && (
          <>
            <button class="icon-btn" onClick={onOpen} aria-label="Open file">
              <PixelIcon name="external" size={16} color={colors.accentText} />
            </button>
            <button class="icon-btn" onClick={onReveal} aria-label="Open folder">
              <PixelIcon name="folder" size={16} />
            </button>
            {isVideo && (
              <button class="icon-btn" onClick={onSubtitles} aria-label="Find subtitles">
                <PixelIcon name="subtitles" size={16} />
              </button>
            )}
          </>
        )}
        <button class="icon-btn" onClick={onRemove} aria-label="Remove">
          <PixelIcon name="trash" size={16} color={colors.danger} />
        </button>
      </div>
    </div>
  );
}

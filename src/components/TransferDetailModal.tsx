import { useEffect, useState } from 'preact/hooks';
import { formatBytes, formatProgressPercent, formatSpeed } from '../constants/format.ts';
import { useEngine } from '../context/EngineContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import type { Detail, FilePriority } from '../engine/MaglevEngine.types.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';
import { PiecesMatrix } from './PiecesMatrix.tsx';
import { PixelIcon } from './PixelIcon.tsx';
import { SubtitleModal } from './SubtitleModal.tsx';

type DetailTab = 'files' | 'peers' | 'trackers' | 'pieces';

const VIDEO_EXT_RE = /\.(mp4|mkv|webm|mov|m4v|avi|ts)$/i;

export function TransferDetailModal({
  id,
  onClose,
}: {
  id: string;
  onClose: () => void;
}) {
  const { colors } = useTheme();
  const { pauseTorrent, resumeTorrent, recheckTorrent, removeTorrent, showNotice, refreshNow } = useEngine();

  const [detail, setDetail] = useState<Detail | null>(null);
  const [grid, setGrid] = useState<number[]>([]);
  const [tab, setTab] = useState<DetailTab>('files');
  const [trackerInput, setTrackerInput] = useState('');
  const [downLimitKbps, setDownLimitKbps] = useState('');
  const [upLimitKbps, setUpLimitKbps] = useState('');
  const [subTarget, setSubTarget] = useState<{ path: string; name: string; bytes: number } | null>(null);

  async function loadDetail() {
    const [d, g] = await Promise.all([maglevBridge.getDetail(id), maglevBridge.getPieceBitfield(id)]);
    if (d.ok) {
      setDetail(d);
      setDownLimitKbps(d.snapshot.downLimitBps > 0 ? String(Math.round(d.snapshot.downLimitBps / 1024)) : '');
      setUpLimitKbps(d.snapshot.upLimitBps > 0 ? String(Math.round(d.snapshot.upLimitBps / 1024)) : '');
    }
    setGrid(g);
  }

  useEffect(() => {
    void loadDetail();
    const timer = window.setInterval(() => void loadDetail(), 2000);
    return () => window.clearInterval(timer);
  }, [id]);

  async function setFilePriority(index: number, priority: FilePriority) {
    if (!detail) return;
    const entries = detail.files.map((f) => ({
      index: f.index,
      priority: f.index === index ? priority : f.priority,
    }));
    const r = await maglevBridge.setFilePriorities(id, entries);
    if (!r.ok) showNotice(r.debugMessage || "Couldn't change file priority.", { tone: 'danger' });
    await loadDetail();
  }

  async function playOrOpenFile(fileIndex: number, relPath: string, completed: boolean) {
    if (!detail) return;
    if (completed) {
      const full = `${detail.snapshot.outputFolder.replace(/[/\\]+$/, '')}/${relPath}`;
      const r = await maglevBridge.openPath(full);
      if (!r.ok) showNotice(r.debugMessage || "Couldn't open file.", { tone: 'danger' });
      return;
    }
    const r = await maglevBridge.streamUrl(id, fileIndex);
    if (r.ok) {
      await maglevBridge.openPath(r.url);
    } else {
      showNotice(r.debugMessage || "Couldn't start stream.", { tone: 'danger' });
    }
  }

  async function addTracker() {
    const urls = trackerInput
      .split(/\s+/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (urls.length === 0) return;
    const r = await maglevBridge.addTrackers(id, urls);
    if (r.ok) {
      setTrackerInput('');
      showNotice(`Added ${r.added} tracker${r.added === 1 ? '' : 's'}.`, { tone: 'success' });
      await loadDetail();
    } else {
      showNotice(r.debugMessage || "Couldn't add tracker.", { tone: 'danger' });
    }
  }

  async function removeTracker(url: string) {
    const r = await maglevBridge.removeTracker(id, url);
    if (r.ok) await loadDetail();
  }

  async function applyLimits() {
    const downBps = Math.max(0, Math.round((Number(downLimitKbps) || 0) * 1024));
    const upBps = Math.max(0, Math.round((Number(upLimitKbps) || 0) * 1024));
    const r = await maglevBridge.setTorrentLimits(id, { downBps, upBps });
    if (r.ok) {
      showNotice('Updated torrent speed limits.', { tone: 'success' });
      await loadDetail();
    }
  }

  async function moveFolder() {
    if (!detail) return;
    const picked = await maglevBridge.pickFolder(detail.snapshot.outputFolder);
    if ('cancelled' in picked || !picked.uri) return;
    const r = await maglevBridge.moveStorage(id, picked.uri);
    if (r.ok) {
      showNotice('Moving torrent files…', { tone: 'info' });
      await loadDetail();
    } else {
      showNotice(r.debugMessage || "Couldn't move files.", { tone: 'danger' });
    }
  }

  if (!detail) {
    return (
      <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
        <div class="modal-sheet">
          <div>Loading torrent details…</div>
        </div>
      </div>
    );
  }

  const snap = detail.snapshot;
  const pct = snap.totalBytes > 0 ? Math.min(1, snap.progressBytes / snap.totalBytes) : 0;

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-sheet" style={{ maxWidth: 680 }} role="dialog" aria-modal="true" aria-label={snap.name}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', gap: 12 }}>
          <div style={{ minWidth: 0 }}>
            <h2 class="heading" style={{ fontSize: 16, wordBreak: 'break-word' }}>{snap.name}</h2>
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted, marginTop: 4 }}>
              {snap.state} · {formatProgressPercent(pct)} · {formatBytes(snap.progressBytes)} / {formatBytes(snap.totalBytes)}
            </div>
          </div>
          <button class="icon-btn" onClick={onClose} aria-label="Close">
            <PixelIcon name="close" size={16} />
          </button>
        </div>

        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          {snap.state === 'PAUSED' ? (
            <button class="btn btn-primary" onClick={() => void resumeTorrent(id)}>
              <PixelIcon name="play" size={16} /> Resume
            </button>
          ) : (
            <button class="btn btn-secondary" onClick={() => void pauseTorrent(id)}>
              <PixelIcon name="pause" size={16} /> Pause
            </button>
          )}
          <button class="btn btn-secondary" onClick={() => void recheckTorrent(id)}>
            <PixelIcon name="recheck" size={16} /> Recheck
          </button>
          <button class="btn btn-secondary" onClick={() => void maglevBridge.revealPath(snap.outputFolder)}>
            <PixelIcon name="folder" size={16} /> Folder
          </button>
          <button class="btn btn-secondary" onClick={() => void moveFolder()}>
            <PixelIcon name="move" size={16} /> Move
          </button>
          <button
            class="btn btn-danger"
            onClick={() => {
              void removeTorrent(id, false).then(() => {
                void refreshNow();
                onClose();
              });
            }}
          >
            <PixelIcon name="trash" size={16} /> Remove
          </button>
        </div>

        <div class="pill-bar" style={{ marginBottom: 0 }}>
          {(['files', 'peers', 'trackers', 'pieces'] as DetailTab[]).map((t) => (
            <button key={t} class={`pill ${tab === t ? 'active' : ''}`} onClick={() => setTab(t)}>
              {t === 'files'
                ? `Files (${detail.files.length})`
                : t === 'peers'
                  ? `Peers (${detail.peers.length})`
                  : t === 'trackers'
                    ? `Trackers (${detail.trackers.length})`
                    : `Pieces (${detail.pieceCount})`}
            </button>
          ))}
        </div>

        {tab === 'files' && (
          <div style={{ maxHeight: 280, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6 }}>
            {detail.files.map((f) => {
              const done = f.length > 0 && f.progressBytes >= f.length;
              const isVideo = VIDEO_EXT_RE.test(f.path);
              const fullPath = `${snap.outputFolder.replace(/[/\\]+$/, '')}/${f.path}`;
              const fileName = f.path.split(/[/\\]/).pop() || f.path;
              return (
                <div key={f.index} class="card" style={{ padding: '10px 12px', display: 'flex', flexDirection: 'column', gap: 6 }}>
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                    <span class="mono" style={{ fontSize: 12, wordBreak: 'break-word', flex: 1 }}>{f.path}</span>
                    <span class="mono" style={{ fontSize: 11, color: colors.textMuted }}>
                      {formatBytes(f.progressBytes)} / {formatBytes(f.length)}
                    </span>
                  </div>
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                    <div style={{ display: 'flex', gap: 4 }}>
                      {(['first', 'normal', 'skip'] as FilePriority[]).map((p) => (
                        <button
                          key={p}
                          class={`pill ${f.priority === p ? 'active' : ''}`}
                          style={{ padding: '2px 8px', fontSize: 11 }}
                          onClick={() => void setFilePriority(f.index, p)}
                        >
                          {p}
                        </button>
                      ))}
                    </div>
                    <div style={{ display: 'flex', gap: 6 }}>
                      {(done || f.streamReadyBytes > 0) && (
                        <button
                          class="btn btn-secondary"
                          style={{ minHeight: 28, padding: '0 10px', fontSize: 12 }}
                          onClick={() => void playOrOpenFile(f.index, f.path, done)}
                        >
                          {done ? 'Open' : 'Stream'}
                        </button>
                      )}
                      {done && isVideo && (
                        <button
                          class="btn btn-secondary"
                          style={{ minHeight: 28, padding: '0 10px', fontSize: 12 }}
                          onClick={() => setSubTarget({ path: fullPath, name: fileName, bytes: f.length })}
                        >
                          Find subtitles
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}

        {tab === 'peers' && (
          <div style={{ maxHeight: 260, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6 }}>
            {detail.peers.length === 0 ? (
              <div style={{ color: colors.textMuted, fontSize: 13 }}>No connected peers right now.</div>
            ) : (
              detail.peers.map((p) => (
                <div key={p.addr} class="card" style={{ padding: '8px 12px', display: 'flex', justifyContent: 'space-between' }}>
                  <div>
                    <div class="mono" style={{ fontSize: 12 }}>{p.addr}</div>
                    <div style={{ fontSize: 11, color: colors.textMuted }}>{p.client || 'Unknown client'}</div>
                  </div>
                  <div class="mono" style={{ fontSize: 12, textAlign: 'right' }}>
                    <div style={{ color: colors.download }}>↓ {formatSpeed(p.downBps)}</div>
                    <div style={{ color: colors.upload }}>↑ {formatSpeed(p.upBps)}</div>
                  </div>
                </div>
              ))
            )}
          </div>
        )}

        {tab === 'trackers' && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', gap: 8 }}>
              <input
                class="field mono"
                placeholder="Add tracker URL (udp:// or https://)"
                value={trackerInput}
                onInput={(e) => setTrackerInput((e.target as HTMLInputElement).value)}
              />
              <button class="btn btn-secondary" onClick={() => void addTracker()}>Add</button>
              <button class="btn btn-secondary" onClick={() => void maglevBridge.reannounce(id)}>Reannounce</button>
            </div>
            <div style={{ maxHeight: 220, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6 }}>
              {detail.trackers.map((t) => (
                <div key={t.url} class="card" style={{ padding: '8px 12px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div class="mono" style={{ fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{t.url}</div>
                    <div style={{ fontSize: 11, color: t.status === 'error' ? colors.danger : colors.textMuted }}>
                      {t.status} {t.message ? `· ${t.message}` : ''}
                    </div>
                  </div>
                  <button class="icon-btn" onClick={() => void removeTracker(t.url)} aria-label="Remove tracker">
                    <PixelIcon name="trash" size={16} color={colors.danger} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        {tab === 'pieces' && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <PiecesMatrix grid={grid} />
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
              {detail.pieceCount} pieces · {formatBytes(detail.pieceLength)} each · Info hash: {snap.id}
            </div>
            <div class="card" style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
              <span style={{ fontSize: 12, color: colors.textMuted }}>Speed limits (KB/s, 0 = unlimited):</span>
              <input
                class="field mono"
                style={{ width: 90 }}
                placeholder="Down"
                value={downLimitKbps}
                onInput={(e) => setDownLimitKbps((e.target as HTMLInputElement).value)}
              />
              <input
                class="field mono"
                style={{ width: 90 }}
                placeholder="Up"
                value={upLimitKbps}
                onInput={(e) => setUpLimitKbps((e.target as HTMLInputElement).value)}
              />
              <button class="btn btn-secondary" onClick={() => void applyLimits()}>Save limits</button>
            </div>
          </div>
        )}

        {subTarget && (
          <SubtitleModal
            videoPath={subTarget.path}
            videoName={subTarget.name}
            videoBytes={subTarget.bytes}
            onClose={() => setSubTarget(null)}
          />
        )}
      </div>
    </div>
  );
}

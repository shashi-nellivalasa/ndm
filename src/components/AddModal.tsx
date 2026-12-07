import { useEffect, useState } from 'preact/hooks';
import { formatBytes, formatEta, sizeLabel } from '../constants/format.ts';
import { useEngine } from '../context/EngineContext.tsx';
import { useSettings } from '../context/SettingsContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import type {
  DebridService,
  FilePriority,
  Metadata,
  StreamProbe,
  UrlProbe,
} from '../engine/MaglevEngine.types.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';
import { admissionFree, admit, pendingNeedOf } from '../utils/admission.ts';
import { isVideoSiteUrl, siteDisplayName } from '../utils/videoSites.ts';
import { PixelIcon } from './PixelIcon.tsx';

export interface AddModalProps {
  initialInput?: string;
  initialMode?: 'auto' | 'torrent' | 'link' | 'stream' | 'video';
  onClose: () => void;
}

type Mode = 'input' | 'torrent_preview' | 'link_preview' | 'stream_preview' | 'video_preview';

interface YtDlpFormat {
  format_id: string;
  ext?: string;
  height?: number | null;
  fps?: number | null;
  vcodec?: string;
  acodec?: string;
  filesize?: number | null;
  filesize_approx?: number | null;
  format_note?: string;
  tbr?: number | null;
}

interface YtDlpInfo {
  title?: string;
  uploader?: string;
  duration?: number;
  webpage_url?: string;
  formats?: YtDlpFormat[];
  _type?: string;
  entries?: { id?: string; title?: string; url?: string; webpage_url?: string }[];
}

export function AddModal({ initialInput = '', initialMode = 'auto', onClose }: AddModalProps) {
  const { settings } = useSettings();
  const { colors } = useTheme();
  const { rawTorrents, downloads, showNotice, refreshNow } = useEngine();

  const [input, setInput] = useState(initialInput);
  const [mode, setMode] = useState<Mode>('input');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [folder, setFolder] = useState<string>(settings.downloadFolder?.uri || '');
  const [sortPreviewFolder, setSortPreviewFolder] = useState<string | null>(null);
  const [freeInfo, setFreeInfo] = useState<{ freeBytes: number; totalBytes: number } | null>(null);

  // Torrent state
  const [meta, setMeta] = useState<Metadata | null>(null);
  const [priorities, setPriorities] = useState<Record<number, FilePriority>>({});
  const [addPaused, setAddPaused] = useState(false);
  const [debridTarget, setDebridTarget] = useState<'maglev' | DebridService>(
    settings.debrid.enabled ? settings.debrid.downloadWith : 'maglev',
  );

  // Direct link state
  const [urlProbe, setUrlProbe] = useState<UrlProbe | null>(null);
  const [customName, setCustomName] = useState('');

  // Stream state
  const [streamProbe, setStreamProbe] = useState<StreamProbe | null>(null);
  const [variantId, setVariantId] = useState('');
  const [audioId, setAudioId] = useState<string | null>(null);

  // Video site state
  const [ytInfo, setYtInfo] = useState<YtDlpInfo | null>(null);
  const [selectedFormatId, setSelectedFormatId] = useState<string>('bestvideo+bestaudio/best');
  const [audioOnlyFormat, setAudioOnlyFormat] = useState<string | null>(null);
  const [readId, setReadId] = useState<string | null>(null);

  useEffect(() => {
    void maglevBridge.getFreeSpace(folder || undefined).then((r) => {
      if (r.ok) setFreeInfo({ freeBytes: r.freeBytes, totalBytes: r.totalBytes });
    });
  }, [folder]);

  useEffect(() => {
    if (initialInput.trim()) {
      void inspectInput(initialInput.trim());
    }
    return () => {
      if (readId) void maglevBridge.videoSitesCancel(readId);
    };
  }, []);

  async function pickTorrentFile() {
    const path = await maglevBridge.pickTorrentFile();
    if (path) {
      setInput(path);
      await inspectInput(path);
    }
  }

  async function pickOutputFolder() {
    const res = await maglevBridge.pickFolder(folder || undefined);
    if (!('cancelled' in res) && res.uri) {
      setFolder(res.uri);
    }
  }

  async function inspectInput(raw: string) {
    const val = raw.trim();
    if (!val) return;
    setError(null);
    setBusy(true);

    try {
      const isMagnetOrFile =
        val.startsWith('magnet:') || val.toLowerCase().endsWith('.torrent') || initialMode === 'torrent';
      if (isMagnetOrFile) {
        const res = await maglevBridge.resolveMetadata(val, 45_000);
        if (!res.ok) {
          setError(res.debugMessage || "Couldn't read that torrent.");
          setBusy(false);
          return;
        }
        setMeta(res);
        const prio: Record<number, FilePriority> = {};
        for (const f of res.files) prio[f.index] = 'normal';
        setPriorities(prio);
        const sp = await maglevBridge.sortPreview({
          name: res.name,
          files: res.files.map((f) => ({ path: f.path, length: f.length })),
        });
        setSortPreviewFolder(sp.folder);
        setMode('torrent_preview');
        setBusy(false);
        return;
      }

      const lower = val.toLowerCase();
      const looksStream =
        initialMode === 'stream' || lower.includes('.m3u8') || lower.includes('.mpd');
      if (looksStream) {
        const res = await maglevBridge.probeStream(val, {}, 20_000);
        if (!res.ok) {
          setError(res.debugMessage || "Couldn't read that stream.");
          setBusy(false);
          return;
        }
        setStreamProbe(res);
        setCustomName(res.title || 'stream.mp4');
        setVariantId(res.variants[0]?.id ?? '');
        setAudioId(res.audioTracks[0]?.id ?? null);
        setSortPreviewFolder(settings.storage.sortByType.enabled ? settings.storage.sortByType.folders.videos : null);
        setMode('stream_preview');
        setBusy(false);
        return;
      }

      if (initialMode === 'video' || (initialMode === 'auto' && isVideoSiteUrl(val))) {
        const id = `vr-${Date.now()}`;
        setReadId(id);
        const res = await maglevBridge.videoSitesResolve(val, id);
        setReadId(null);
        if (!res.ok) {
          setError(res.debugMessage || "Couldn't read video info from that site.");
          setBusy(false);
          return;
        }
        const parsed = JSON.parse(res.json) as YtDlpInfo;
        setYtInfo(parsed);
        const videoFormats = (parsed.formats ?? []).filter((f) => f.vcodec && f.vcodec !== 'none');
        if (videoFormats.length > 0) {
          const best = videoFormats[videoFormats.length - 1];
          setSelectedFormatId(`${best.format_id}+bestaudio/best`);
        }
        setSortPreviewFolder(settings.storage.sortByType.enabled ? settings.storage.sortByType.folders.videos : null);
        setMode('video_preview');
        setBusy(false);
        return;
      }

      // Plain HTTP/HTTPS link
      const res = await maglevBridge.probeUrl(val, {}, 15_000);
      if (!res.ok) {
        // Fallback: if probe says NOT_A_FILE on a web page, suggest yt-dlp
        if (res.code === 'NOT_A_FILE') {
          setError('This link points to a web page, not a direct file. Try "Read as video page".');
        } else {
          setError(res.debugMessage || "Couldn't check that link.");
        }
        setBusy(false);
        return;
      }
      setUrlProbe(res);
      setCustomName(res.name);
      const sp = await maglevBridge.sortPreview({ name: res.name });
      setSortPreviewFolder(sp.folder);
      setMode('link_preview');
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Something went wrong.');
    } finally {
      setBusy(false);
    }
  }

  async function submitTorrent() {
    if (!meta) return;
    setBusy(true);
    setError(null);
    const filePriorities = meta.files.map((f) => ({ index: f.index, priority: priorities[f.index] ?? 'normal' }));
    const includedIndices = filePriorities.filter((f) => f.priority !== 'skip').map((f) => f.index);
    if (includedIndices.length === 0) {
      setError('Pick at least one file to download.');
      setBusy(false);
      return;
    }

    if (debridTarget !== 'maglev') {
      const r = await maglevBridge.addDebridTorrent(input.trim(), {
        service: debridTarget,
        folder: folder || undefined,
      });
      setBusy(false);
      if (!r.ok) {
        setError(r.debugMessage || "Couldn't send to debrid service.");
        return;
      }
      showNotice(`Added ${meta.name} via ${debridTarget}.`, { tone: 'success' });
      await refreshNow();
      onClose();
      return;
    }

    const r = await maglevBridge.addTorrent(input.trim(), {
      onlyFiles: includedIndices,
      filePriorities,
      paused: addPaused,
      outputFolder: folder || null,
      sort: folder ? false : settings.storage.sortByType.enabled,
    });
    setBusy(false);
    if (!r.ok) {
      setError(r.debugMessage || "Couldn't add torrent.");
      return;
    }
    showNotice(`Added ${meta.name}.`, { tone: 'success' });
    await refreshNow();
    onClose();
  }

  async function submitLink() {
    if (!urlProbe) return;
    setBusy(true);
    const r = await maglevBridge.addDownload(input.trim(), {
      name: customName.trim() || urlProbe.name,
      folder: folder || null,
      paused: addPaused,
      sort: folder ? false : settings.storage.sortByType.enabled,
    });
    setBusy(false);
    if (!r.ok) {
      setError(r.debugMessage || "Couldn't start download.");
      return;
    }
    showNotice(`Started ${customName.trim() || urlProbe.name}.`, { tone: 'success' });
    await refreshNow();
    onClose();
  }

  async function submitStream() {
    if (!streamProbe || !variantId) return;
    setBusy(true);
    const r = await maglevBridge.addDownload(input.trim(), {
      name: customName.trim() || 'stream.mp4',
      folder: folder || null,
      paused: addPaused,
      stream: { kind: streamProbe.kind, variantId, audioId },
      sort: folder ? false : settings.storage.sortByType.enabled,
    });
    setBusy(false);
    if (!r.ok) {
      setError(r.debugMessage || "Couldn't save stream.");
      return;
    }
    showNotice(`Saving stream ${customName.trim() || 'stream'}.`, { tone: 'success' });
    await refreshNow();
    onClose();
  }

  async function submitVideoSite() {
    if (!ytInfo) return;
    setBusy(true);
    const r = await maglevBridge.videoSitesDownload({
      url: ytInfo.webpage_url || input.trim(),
      formatSpec: audioOnlyFormat ? 'bestaudio/best' : selectedFormatId,
      outputDir: folder || null,
      audioFormat: audioOnlyFormat,
      title: ytInfo.title || null,
    });
    setBusy(false);
    if (!r.ok) {
      setError(r.debugMessage || "Couldn't start video download.");
      return;
    }
    showNotice(`Downloading ${ytInfo.title || 'video'} via yt-dlp.`, { tone: 'success' });
    onClose();
  }

  const selectionBytes =
    mode === 'torrent_preview' && meta
      ? meta.files.reduce((sum, f) => sum + (priorities[f.index] !== 'skip' ? f.length : 0), 0)
      : mode === 'link_preview' && urlProbe
        ? urlProbe.size ?? 0
        : 0;

  const admission =
    freeInfo && selectionBytes > 0
      ? admit({
          freeBytes: admissionFree(freeInfo),
          pendingNeed: pendingNeedOf(
            rawTorrents.map((t) => ({
              finished: t.finished,
              includedBytes: t.includedBytes,
              downloadedBytes: t.progressBytes,
            })),
            downloads,
          ),
          stagingFactor: 1,
          selectionBytes,
        })
      : null;

  const videoQualities = (ytInfo?.formats ?? [])
    .filter((f) => f.vcodec && f.vcodec !== 'none' && f.height)
    .sort((a, b) => (b.height ?? 0) - (a.height ?? 0))
    .filter((f, idx, arr) => arr.findIndex((x) => x.height === f.height) === idx)
    .slice(0, 8);

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-sheet" role="dialog" aria-modal="true" aria-label="Add transfer">
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
          <h2 class="heading" style={{ fontSize: 17 }}>
            {mode === 'torrent_preview'
              ? 'Add torrent'
              : mode === 'link_preview'
                ? 'Add download'
                : mode === 'stream_preview'
                  ? 'Save stream'
                  : mode === 'video_preview'
                    ? siteDisplayName(input)
                    : 'Add link or torrent'}
          </h2>
          <button class="icon-btn" onClick={onClose} aria-label="Close">
            <PixelIcon name="close" size={16} />
          </button>
        </div>

        {mode === 'input' && (
          <>
            <textarea
              class="field mono"
              rows={3}
              value={input}
              placeholder="Paste magnet link, http(s) file, .m3u8/.mpd stream, or YouTube/X/Instagram link…"
              onInput={(e) => setInput((e.target as HTMLTextAreaElement).value)}
            />
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button class="btn btn-secondary" onClick={pickTorrentFile} disabled={busy}>
                <PixelIcon name="file" size={16} />
                Pick .torrent file
              </button>
              <button
                class="btn btn-secondary"
                onClick={() => {
                  const id = `vr-${Date.now()}`;
                  setReadId(id);
                  setBusy(true);
                  setError(null);
                  void maglevBridge.videoSitesResolve(input.trim(), id).then((res) => {
                    setBusy(false);
                    setReadId(null);
                    if (!res.ok) {
                      setError(res.debugMessage || "Couldn't read video page.");
                    } else {
                      setYtInfo(JSON.parse(res.json));
                      setMode('video_preview');
                    }
                  });
                }}
                disabled={busy || !input.trim().startsWith('http')}
              >
                <PixelIcon name="file-video" size={16} />
                Read as video page
              </button>
            </div>
            {error && <div style={{ color: colors.danger, fontSize: 13 }}>{error}</div>}
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              <button class="btn btn-ghost" onClick={onClose}>
                Cancel
              </button>
              <button
                class="btn btn-primary"
                disabled={busy || !input.trim()}
                onClick={() => void inspectInput(input)}
              >
                {busy ? 'Checking…' : 'Continue'}
              </button>
            </div>
          </>
        )}

        {mode === 'torrent_preview' && meta && (
          <>
            <div class="card">
              <div style={{ fontWeight: 600, marginBottom: 4, wordBreak: 'break-word' }}>{meta.name}</div>
              <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
                {meta.files.length} files · {formatBytes(selectionBytes)} selected of {formatBytes(meta.totalBytes)}
              </div>
            </div>

            {settings.debrid.enabled && (
              <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
                <span style={{ fontSize: 12, color: colors.textMuted }}>Download with:</span>
                {(['maglev', 'torbox', 'alldebrid', 'realdebrid', 'offcloud'] as const).map((svc) => (
                  <button
                    key={svc}
                    class={`pill ${debridTarget === svc ? 'active' : ''}`}
                    onClick={() => setDebridTarget(svc)}
                  >
                    {svc === 'maglev' ? 'Direct P2P' : svc}
                  </button>
                ))}
              </div>
            )}

            <div style={{ maxHeight: 220, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6 }}>
              {meta.files.map((f) => {
                const p = priorities[f.index] ?? 'normal';
                return (
                  <div
                    key={f.index}
                    class="card"
                    style={{
                      padding: '8px 10px',
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 10,
                    }}
                  >
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div class="mono" style={{ fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                        {f.path}
                      </div>
                      <div class="mono" style={{ fontSize: 11, color: colors.textMuted }}>
                        {formatBytes(f.length)}
                      </div>
                    </div>
                    <div style={{ display: 'flex', gap: 4 }}>
                      {(['first', 'normal', 'skip'] as FilePriority[]).map((opt) => (
                        <button
                          key={opt}
                          class={`pill ${p === opt ? 'active' : ''}`}
                          style={{ padding: '3px 8px', fontSize: 11 }}
                          onClick={() => setPriorities((prev) => ({ ...prev, [f.index]: opt }))}
                        >
                          {opt}
                        </button>
                      ))}
                    </div>
                  </div>
                );
              })}
            </div>

            <SaveDestinationBar
              folder={folder || settings.storage.defaultPath}
              sortFolder={sortPreviewFolder}
              admission={admission}
              addPaused={addPaused}
              onTogglePaused={() => setAddPaused((v) => !v)}
              onPickFolder={pickOutputFolder}
            />
            {error && <div style={{ color: colors.danger, fontSize: 13 }}>{error}</div>}
            <div style={{ display: 'flex', justifyContent: 'space-between' }}>
              <button class="btn btn-ghost" onClick={() => setMode('input')}>
                Back
              </button>
              <button
                class="btn btn-primary"
                disabled={busy || admission?.result === 'DoesntFit'}
                onClick={() => void submitTorrent()}
              >
                {busy ? 'Adding…' : 'Add torrent'}
              </button>
            </div>
          </>
        )}

        {mode === 'link_preview' && urlProbe && (
          <>
            <label style={{ fontSize: 12, color: colors.textMuted }}>File name</label>
            <input
              class="field mono"
              value={customName}
              onInput={(e) => setCustomName((e.target as HTMLInputElement).value)}
            />
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
              {urlProbe.size ? formatBytes(urlProbe.size) : 'Unknown size'} ·{' '}
              {urlProbe.resumable ? 'Resumable (multi-part)' : 'Single connection'}
            </div>
            <SaveDestinationBar
              folder={folder || settings.storage.defaultPath}
              sortFolder={sortPreviewFolder}
              admission={admission}
              addPaused={addPaused}
              onTogglePaused={() => setAddPaused((v) => !v)}
              onPickFolder={pickOutputFolder}
            />
            {error && <div style={{ color: colors.danger, fontSize: 13 }}>{error}</div>}
            <div style={{ display: 'flex', justifyContent: 'space-between' }}>
              <button class="btn btn-ghost" onClick={() => setMode('input')}>
                Back
              </button>
              <button class="btn btn-primary" disabled={busy} onClick={() => void submitLink()}>
                {busy ? 'Starting…' : 'Download'}
              </button>
            </div>
          </>
        )}

        {mode === 'stream_preview' && streamProbe && (
          <>
            <input
              class="field mono"
              value={customName}
              onInput={(e) => setCustomName((e.target as HTMLInputElement).value)}
            />
            <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
              {streamProbe.kind.toUpperCase()} · {formatEta(Math.round(streamProbe.durationSec))}
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6, maxHeight: 190, overflowY: 'auto' }}>
              {streamProbe.variants.map((v) => (
                <button
                  key={v.id}
                  class={`card row-interactive ${variantId === v.id ? 'selected' : ''}`}
                  style={{ display: 'flex', justifyContent: 'space-between', textAlign: 'left', padding: '10px 12px' }}
                  onClick={() => setVariantId(v.id)}
                >
                  <span style={{ fontWeight: 600 }}>{v.height ? `${v.height}p` : 'Video'}</span>
                  <span class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
                    {v.estBytes ? sizeLabel(v.estBytes, false) : `${Math.round(v.bandwidth / 1000)} kbps`}
                  </span>
                </button>
              ))}
            </div>
            {streamProbe.audioTracks.length > 0 && (
              <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                {streamProbe.audioTracks.map((a) => (
                  <button
                    key={a.id}
                    class={`pill ${audioId === a.id ? 'active' : ''}`}
                    onClick={() => setAudioId(a.id)}
                  >
                    {a.name || a.lang || a.id}
                  </button>
                ))}
              </div>
            )}
            {error && <div style={{ color: colors.danger, fontSize: 13 }}>{error}</div>}
            <div style={{ display: 'flex', justifyContent: 'space-between' }}>
              <button class="btn btn-ghost" onClick={() => setMode('input')}>
                Back
              </button>
              <button class="btn btn-primary" disabled={busy} onClick={() => void submitStream()}>
                {busy ? 'Starting…' : 'Save stream'}
              </button>
            </div>
          </>
        )}

        {mode === 'video_preview' && ytInfo && (
          <>
            <div class="card">
              <div style={{ fontWeight: 600 }}>{ytInfo.title || 'Video'}</div>
              {ytInfo.uploader && (
                <div style={{ fontSize: 12, color: colors.textMuted, marginTop: 2 }}>{ytInfo.uploader}</div>
              )}
            </div>
            <div style={{ display: 'flex', gap: 8 }}>
              <button
                class={`pill ${!audioOnlyFormat ? 'active' : ''}`}
                onClick={() => setAudioOnlyFormat(null)}
              >
                Video
              </button>
              {(['mp3', 'm4a', 'opus'] as const).map((fmt) => (
                <button
                  key={fmt}
                  class={`pill ${audioOnlyFormat === fmt ? 'active' : ''}`}
                  onClick={() => setAudioOnlyFormat(fmt)}
                >
                  Audio ({fmt.toUpperCase()})
                </button>
              ))}
            </div>
            {!audioOnlyFormat && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6, maxHeight: 200, overflowY: 'auto' }}>
                {videoQualities.map((f) => {
                  const spec = `${f.format_id}+bestaudio/best`;
                  const sz = f.filesize || f.filesize_approx;
                  return (
                    <button
                      key={f.format_id}
                      class={`card row-interactive ${selectedFormatId === spec ? 'selected' : ''}`}
                      style={{ display: 'flex', justifyContent: 'space-between', padding: '10px 12px' }}
                      onClick={() => setSelectedFormatId(spec)}
                    >
                      <span style={{ fontWeight: 600 }}>
                        {f.height}p {f.fps && f.fps > 30 ? `${f.fps}fps` : ''} ({f.ext})
                      </span>
                      <span class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
                        {sz ? sizeLabel(sz, Boolean(f.filesize)) : 'Best quality'}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
            {error && <div style={{ color: colors.danger, fontSize: 13 }}>{error}</div>}
            <div style={{ display: 'flex', justifyContent: 'space-between' }}>
              <button class="btn btn-ghost" onClick={() => setMode('input')}>
                Back
              </button>
              <button class="btn btn-primary" disabled={busy} onClick={() => void submitVideoSite()}>
                {busy ? 'Starting…' : 'Download video'}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

function SaveDestinationBar({
  folder,
  sortFolder,
  admission,
  addPaused,
  onTogglePaused,
  onPickFolder,
}: {
  folder: string;
  sortFolder: string | null;
  admission: ReturnType<typeof admit> | null;
  addPaused: boolean;
  onTogglePaused: () => void;
  onPickFolder: () => void;
}) {
  const { colors } = useTheme();
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12, color: colors.textMuted }}>
            Save to: <span class="mono" style={{ color: colors.text }}>{sortFolder ? `${folder}/${sortFolder}` : folder}</span>
          </div>
          {admission && (
            <div
              class="mono"
              style={{
                fontSize: 11,
                color:
                  admission.result === 'DoesntFit'
                    ? colors.danger
                    : admission.result === 'Tight'
                      ? colors.warning
                      : colors.textMuted,
              }}
            >
              {admission.result === 'DoesntFit'
                ? `Not enough space (short by ${formatBytes(Math.abs(admission.leftAfter))})`
                : `${formatBytes(Math.max(0, admission.leftAfter))} free after`}
            </div>
          )}
        </div>
        <button class="btn btn-secondary" style={{ minHeight: 32, padding: '0 10px', fontSize: 12 }} onClick={onPickFolder}>
          Change folder
        </button>
      </div>
      <label style={{ display: 'flex', alignItems: 'center', gap: 8, fontSize: 13, cursor: 'pointer' }}>
        <input type="checkbox" checked={addPaused} onChange={onTogglePaused} />
        Add paused
      </label>
    </div>
  );
}

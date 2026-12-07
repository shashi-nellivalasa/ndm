import { createContext, type ComponentChildren } from 'preact';
import { useCallback, useContext, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { isPermissionGranted, requestPermission, sendNotification } from '@tauri-apps/plugin-notification';
import type {
  ActiveBlock,
  DebridAccountState,
  DebridJob,
  DownloadSnapshot,
  EngineResult,
  EngineStatus,
  Snapshot,
  TelemetryEvent,
  TorrentTelemetry,
} from '../engine/MaglevEngine.types.ts';
import { snapshotToTelemetry } from '../engine/snapshotMapping.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';
import {
  applyPending,
  beginPending,
  confirmGroup,
  EMPTY_PENDING,
  failGroup,
  settlePending,
  type PendingMap,
} from '../utils/optimistic.ts';
import { etaSecs, smoothRate } from '../utils/rates.ts';
import { noteRemoved, recordSnapshot } from '../utils/stats/index.ts';
import { useSettings } from './SettingsContext.tsx';

export interface Notice {
  id: number;
  text: string;
  tone?: 'info' | 'success' | 'warning' | 'danger';
  actionLabel?: string;
  onAction?: () => void;
}

interface EngineContextValue {
  status: EngineStatus;
  torrents: TorrentTelemetry[];
  rawTorrents: Snapshot[];
  downloads: DownloadSnapshot[];
  debridJobs: DebridJob[];
  debridAccounts: DebridAccountState[];
  activeBlocks: ActiveBlock[];
  totalDownBps: number;
  totalUpBps: number;
  speedHistory: { down: number[]; up: number[] };
  notice: Notice | null;
  dismissNotice: () => void;
  showNotice: (text: string, opts?: Omit<Notice, 'id' | 'text'>) => void;
  refreshNow: () => Promise<void>;
  restartEngine: () => Promise<void>;
  pauseTorrent: (id: string) => Promise<EngineResult>;
  resumeTorrent: (id: string) => Promise<EngineResult>;
  resumeAnywayTorrent: (id: string) => Promise<EngineResult>;
  recheckTorrent: (id: string) => Promise<EngineResult>;
  removeTorrent: (id: string, deleteFiles: boolean) => Promise<EngineResult>;
  pauseAll: () => Promise<EngineResult>;
  resumeAll: () => Promise<EngineResult>;
  pauseDownload: (id: string) => Promise<EngineResult>;
  resumeDownload: (id: string) => Promise<EngineResult>;
  resumeDownloadAnyway: (id: string) => Promise<EngineResult>;
  retryDownload: (id: string) => Promise<EngineResult>;
  removeDownload: (id: string, deleteFiles: boolean) => Promise<EngineResult>;
}

const EngineContext = createContext<EngineContextValue | null>(null);

const OPTIMISTIC_TIMEOUT_MS = 6000;
const HISTORY_LEN = 48;

export function EngineProvider({ children }: { children: ComponentChildren }) {
  const { settings } = useSettings();
  const [status, setStatus] = useState<EngineStatus>({ kind: 'starting', message: 'Starting downloader…' });
  const [rawTorrents, setRawTorrents] = useState<Snapshot[]>([]);
  const [downloads, setDownloads] = useState<DownloadSnapshot[]>([]);
  const [debridJobs, setDebridJobs] = useState<DebridJob[]>([]);
  const [debridAccounts, setDebridAccounts] = useState<DebridAccountState[]>([]);
  const [activeBlocks, setActiveBlocks] = useState<ActiveBlock[]>([]);
  const [pending, setPending] = useState<PendingMap>(EMPTY_PENDING);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [speedHistory, setSpeedHistory] = useState<{ down: number[]; up: number[] }>({ down: [], up: [] });

  const groupSeq = useRef(1);
  const noticeSeq = useRef(1);
  const noticeTimer = useRef<number | null>(null);
  const smoothCache = useRef<Map<string, { down: number; up: number; at: number }>>(new Map());

  const dismissNotice = useCallback(() => {
    if (noticeTimer.current !== null) window.clearTimeout(noticeTimer.current);
    setNotice(null);
  }, []);

  const showNotice = useCallback((text: string, opts?: Omit<Notice, 'id' | 'text'>) => {
    if (noticeTimer.current !== null) window.clearTimeout(noticeTimer.current);
    const id = noticeSeq.current++;
    setNotice({ id, text, ...opts });
    noticeTimer.current = window.setTimeout(() => {
      setNotice((cur) => (cur?.id === id ? null : cur));
    }, 4500);
  }, []);

  const applyTelemetry = useCallback((ev: TelemetryEvent) => {
    const snaps = ev.torrents ?? [];
    const dls = ev.downloads ?? [];
    const now = Date.now();
    let totDown = 0;
    let totUp = 0;

    for (const s of snaps) {
      totDown += s.downBps;
      totUp += s.upBps;
      const prev = smoothCache.current.get(s.id);
      const dt = prev ? now - prev.at : 0;
      const sd = smoothRate(prev?.down, s.downBps, dt);
      const su = smoothRate(prev?.up, s.upBps, dt);
      smoothCache.current.set(s.id, { down: sd, up: su, at: now });
    }
    for (const d of dls) {
      totDown += d.downBps;
    }

    setRawTorrents(snaps);
    setDownloads(dls);
    if (ev.debridJobs) setDebridJobs(ev.debridJobs);
    if (ev.debridAccounts) setDebridAccounts(ev.debridAccounts);

    setSpeedHistory((prev) => ({
      down: [...prev.down, totDown].slice(-HISTORY_LEN),
      up: [...prev.up, totUp].slice(-HISTORY_LEN),
    }));

    setPending((prev) =>
      settlePending(
        prev,
        snaps.map((s) => ({ id: s.id, state: s.state })),
        now,
        OPTIMISTIC_TIMEOUT_MS,
      ),
    );
    void recordSnapshot(snaps, dls);
  }, []);

  const refreshNow = useCallback(async () => {
    const res = await maglevBridge.listTorrents();
    if (res.ok) {
      applyTelemetry({
        torrents: res.torrents ?? [],
        downloads: res.downloads ?? [],
        debridJobs: res.debridJobs ?? [],
        debridAccounts: res.debridAccounts ?? [],
      });
    }
  }, [applyTelemetry]);

  const startEngine = useCallback(async () => {
    setStatus({ kind: 'starting', message: 'Starting downloader…' });
    try {
      const res = await maglevBridge.init(settings);
      if (res.ok) {
        setStatus({ kind: 'ready', message: 'Ready', simulated: false });
        if (res.configWarning) showNotice(res.configWarning, { tone: 'warning' });
        await refreshNow();
        setActiveBlocks(await maglevBridge.getActiveBlocks());
      } else {
        setStatus({
          kind: 'unavailable',
          message: res.debugMessage || "The downloader didn't start.",
          code: res.code,
        });
      }
    } catch (e) {
      setStatus({
        kind: 'unavailable',
        message: e instanceof Error ? e.message : "The downloader didn't start.",
      });
    }
  }, [settings, refreshNow, showNotice]);

  useEffect(() => {
    void startEngine();
    const unsubTel = maglevBridge.onTelemetry(applyTelemetry);
    const unsubBlk = maglevBridge.onBlocksChanged(setActiveBlocks);
    const unsubVideo = maglevBridge.onVideoJobDone((ev) => {
      const label = ev.title?.trim() || ev.url;
      if (ev.ok) {
        showNotice(`Downloaded ${label}.`, { tone: 'success' });
      } else {
        showNotice(`Video download failed for ${label}.`, { tone: 'danger' });
      }
    });
    const unsubDone = maglevBridge.onTorrentCompleted(async (ev) => {
      showNotice(`Downloaded ${ev.name}.`, { tone: 'success' });
      try {
        let granted = await isPermissionGranted();
        if (!granted) granted = (await requestPermission()) === 'granted';
        if (granted) sendNotification({ title: 'Maglev', body: `Downloaded ${ev.name}` });
      } catch {
        // notification permission unavailable
      }
    });
    return () => {
      unsubTel();
      unsubBlk();
      unsubVideo();
      unsubDone();
    };
  }, []);

  const torrents = useMemo<TorrentTelemetry[]>(() => {
    const mapped = rawTorrents.map((s) => {
      const t = snapshotToTelemetry(s);
      const sm = smoothCache.current.get(s.id);
      if (sm && s.state === 'DOWNLOADING') {
        const rem = Math.max(0, (s.includedBytes || s.totalBytes) - s.progressBytes);
        const est = etaSecs(rem, sm.down);
        return {
          ...t,
          downloadSpeedBytes: Math.round(sm.down),
          uploadSpeedBytes: Math.round(sm.up),
          rawDownBps: s.downBps,
          rawUpBps: s.upBps,
          etaSeconds: est >= 0 ? est : t.etaSeconds,
        };
      }
      return t;
    });
    return applyPending(mapped, pending);
  }, [rawTorrents, pending]);

  const totalDownBps = useMemo(
    () =>
      torrents.reduce((n, t) => n + t.downloadSpeedBytes, 0) +
      downloads.reduce((n, d) => n + d.downBps, 0),
    [torrents, downloads],
  );

  const totalUpBps = useMemo(() => torrents.reduce((n, t) => n + t.uploadSpeedBytes, 0), [torrents]);

  const withOptimistic = useCallback(
    async (ids: string[], kind: 'pause' | 'resume' | 'remove', fn: () => Promise<EngineResult>) => {
      const grp = groupSeq.current++;
      const now = Date.now();
      setPending((prev) => beginPending(prev, ids, kind, grp, now));
      const res = await fn();
      if (res.ok) {
        setPending((prev) => confirmGroup(prev, grp));
        void refreshNow();
      } else {
        setPending((prev) => failGroup(prev, grp));
        showNotice(res.debugMessage || 'Action failed. Try again.', { tone: 'danger' });
      }
      return res;
    },
    [refreshNow, showNotice],
  );

  const pauseTorrent = (id: string) => withOptimistic([id], 'pause', () => maglevBridge.pause(id));
  const resumeTorrent = (id: string) => withOptimistic([id], 'resume', () => maglevBridge.resume(id));
  const resumeAnywayTorrent = (id: string) =>
    withOptimistic([id], 'resume', () => maglevBridge.resumeAnyway(id));
  const recheckTorrent = async (id: string) => {
    const r = await maglevBridge.recheck(id);
    if (!r.ok) showNotice(r.debugMessage || "Couldn't recheck.", { tone: 'danger' });
    void refreshNow();
    return r;
  };
  const removeTorrent = (id: string, deleteFiles: boolean) => {
    noteRemoved([id]);
    return withOptimistic([id], 'remove', () => maglevBridge.delete(id, deleteFiles));
  };
  const pauseAll = () =>
    withOptimistic(
      rawTorrents.map((t) => t.id),
      'pause',
      () => maglevBridge.pauseAll(),
    );
  const resumeAll = () =>
    withOptimistic(
      rawTorrents.filter((t) => t.pausedBy === 'user').map((t) => t.id),
      'resume',
      () => maglevBridge.resumeAll(),
    );

  const runDl = async (fn: () => Promise<EngineResult>) => {
    const r = await fn();
    if (!r.ok) showNotice(r.debugMessage || 'Action failed. Try again.', { tone: 'danger' });
    void refreshNow();
    return r;
  };

  const pauseDownload = (id: string) => runDl(() => maglevBridge.pauseDownload(id));
  const resumeDownload = (id: string) => runDl(() => maglevBridge.resumeDownload(id));
  const resumeDownloadAnyway = (id: string) => runDl(() => maglevBridge.resumeDownloadAnyway(id));
  const retryDownload = (id: string) => runDl(() => maglevBridge.retryDownload(id));
  const removeDownload = (id: string, deleteFiles: boolean) => {
    noteRemoved([id]);
    return runDl(() => maglevBridge.removeDownload(id, deleteFiles));
  };

  const restartEngine = async () => {
    setStatus({ kind: 'starting', message: 'Restarting downloader…' });
    const res = await maglevBridge.restartEngine(settings);
    if (res.ok) {
      setStatus({ kind: 'ready', message: 'Ready', simulated: false });
      await refreshNow();
    } else {
      setStatus({ kind: 'unavailable', message: res.debugMessage || "The downloader didn't start." });
    }
  };

  return (
    <EngineContext.Provider
      value={{
        status,
        torrents,
        rawTorrents,
        downloads,
        debridJobs,
        debridAccounts,
        activeBlocks,
        totalDownBps,
        totalUpBps,
        speedHistory,
        notice,
        dismissNotice,
        showNotice,
        refreshNow,
        restartEngine,
        pauseTorrent,
        resumeTorrent,
        resumeAnywayTorrent,
        recheckTorrent,
        removeTorrent,
        pauseAll,
        resumeAll,
        pauseDownload,
        resumeDownload,
        resumeDownloadAnyway,
        retryDownload,
        removeDownload,
      }}
    >
      {children}
    </EngineContext.Provider>
  );
}

export function useEngine(): EngineContextValue {
  const ctx = useContext(EngineContext);
  if (!ctx) throw new Error('useEngine must be used inside EngineProvider');
  return ctx;
}

import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'preact/hooks';
import { useEngine } from '../context/EngineContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import { kvGet, kvSet } from '../engine/kv.ts';
import { subscribeTauriEvent } from '../engine/tauriBridge.ts';
import { AddModal } from '../components/AddModal.tsx';
import { PixelIcon } from '../components/PixelIcon.tsx';

interface BrowserTab {
  id: string;
  url: string;
  title: string;
  isPrivate: boolean;
  loading?: boolean;
}

interface Bookmark {
  id: string;
  url: string;
  title: string;
}

interface FoundItem {
  id: string;
  url: string;
  kind: 'hls' | 'dash' | 'media' | 'torrent' | 'file';
  mime?: string;
  pageUrl?: string;
}

interface PopupNotice {
  tabId: string;
  url: string;
}

const BOOKMARKS_KEY = 'maglev.browser.bookmarks.v1';

function loadBookmarks(): Bookmark[] {
  try {
    const raw = kvGet(BOOKMARKS_KEY);
    return raw ? (JSON.parse(raw) as Bookmark[]) : [];
  } catch {
    return [];
  }
}

function normalizeUrl(input: string): string {
  const t = input.trim();
  if (!t) return 'https://duckduckgo.com';
  if (/^https?:\/\//i.test(t)) return t;
  if (/^[a-z0-9-]+(\.[a-z0-9-]+)+/i.test(t) && !t.includes(' ')) return `https://${t}`;
  return `https://duckduckgo.com/?q=${encodeURIComponent(t)}`;
}

export function BrowserScreen({ active }: { active: boolean }) {
  const { colors } = useTheme();
  const { showNotice } = useEngine();

  const [tabs, setTabs] = useState<BrowserTab[]>([
    { id: 'tab-1', url: '', title: 'Start page', isPrivate: false },
  ]);
  const [activeTabId, setActiveTabId] = useState('tab-1');
  const [address, setAddress] = useState('');
  const [bookmarks, setBookmarks] = useState<Bookmark[]>(() => loadBookmarks());
  const [found, setFound] = useState<FoundItem[]>([]);
  const [blockedCount, setBlockedCount] = useState(0);
  const [popup, setPopup] = useState<PopupNotice | null>(null);
  const [showTray, setShowTray] = useState(false);
  const [showBookmarks, setShowBookmarks] = useState(false);
  const [findOpen, setFindOpen] = useState(false);
  const [findText, setFindText] = useState('');
  const [addTarget, setAddTarget] = useState<{ url: string; mode: 'stream' | 'link' | 'torrent' } | null>(null);

  const viewportRef = useRef<HTMLDivElement>(null);
  const activeTab = tabs.find((t) => t.id === activeTabId) ?? tabs[0];

  useEffect(() => {
    setAddress(activeTab?.url ?? '');
  }, [activeTabId, activeTab?.url]);

  useEffect(() => {
    const u1 = subscribeTauriEvent<{ tabId: string; url: string; loading: boolean }>('maglev://browser-nav', (ev) => {
      setTabs((prev) =>
        prev.map((t) => (t.id === ev.tabId ? { ...t, url: ev.url, loading: ev.loading } : t)),
      );
      if (ev.loading === false && ev.url) {
        const t = tabs.find((x) => x.id === ev.tabId);
        if (t && !t.isPrivate) {
          void invoke('history_add', {
            entry: { id: `${Date.now()}`, url: ev.url, title: t.title || ev.url, visitedAt: Date.now() },
          }).catch(() => {});
        }
      }
    });
    const u2 = subscribeTauriEvent<{ tabId: string; title: string }>('maglev://browser-title', (ev) => {
      setTabs((prev) => prev.map((t) => (t.id === ev.tabId ? { ...t, title: ev.title } : t)));
    });
    const u3 = subscribeTauriEvent<{ blockedCount: number }>('maglev://browser-blocked', (ev) => {
      setBlockedCount(ev.blockedCount);
    });
    const u4 = subscribeTauriEvent<{ url: string; kind: FoundItem['kind']; mime?: string; pageUrl?: string }>(
      'maglev://browser-found',
      (ev) => {
        setFound((prev) => {
          if (prev.some((x) => x.url === ev.url)) return prev;
          return [{ id: `${Date.now()}-${prev.length}`, ...ev }, ...prev].slice(0, 60);
        });
      },
    );
    const u5 = subscribeTauriEvent<PopupNotice>('maglev://browser-popup', (ev) => {
      setPopup(ev);
    });
    return () => {
      u1();
      u2();
      u3();
      u4();
      u5();
    };
  }, []);

  // Sync Tauri child webview position & visibility with the viewport container
  useEffect(() => {
    const syncBounds = () => {
      const el = viewportRef.current;
      const hasUrl = Boolean(activeTab?.url);
      if (!el || !active || !hasUrl || showTray || showBookmarks || Boolean(addTarget)) {
        void invoke('browser_set_bounds', {
          tabId: activeTabId,
          x: 0,
          y: 0,
          width: 0,
          height: 0,
          visible: false,
        }).catch(() => {});
        return;
      }
      const r = el.getBoundingClientRect();
      void invoke('browser_set_bounds', {
        tabId: activeTabId,
        x: Math.round(r.left),
        y: Math.round(r.top),
        width: Math.max(100, Math.round(r.width)),
        height: Math.max(100, Math.round(r.height)),
        visible: true,
      }).catch(() => {});
    };

    syncBounds();
    const obs = new ResizeObserver(syncBounds);
    if (viewportRef.current) obs.observe(viewportRef.current);
    window.addEventListener('resize', syncBounds);
    return () => {
      obs.disconnect();
      window.removeEventListener('resize', syncBounds);
      void invoke('browser_set_bounds', {
        tabId: activeTabId,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        visible: false,
      }).catch(() => {});
    };
  }, [active, activeTabId, activeTab?.url, showTray, showBookmarks, addTarget]);

  async function openUrl(rawUrl: string, tab = activeTab) {
    const u = normalizeUrl(rawUrl);
    const el = viewportRef.current;
    const r = el?.getBoundingClientRect();
    setTabs((prev) => prev.map((t) => (t.id === tab.id ? { ...t, url: u, loading: true } : t)));
    setAddress(u);
    await invoke('browser_open_tab', {
      tabId: tab.id,
      url: u,
      x: Math.round(r?.left ?? 224),
      y: Math.round(r?.top ?? 120),
      width: Math.max(200, Math.round(r?.width ?? 800)),
      height: Math.max(200, Math.round(r?.height ?? 500)),
      isPrivate: tab.isPrivate,
    });
  }

  function newTab(isPrivate = false, url = '') {
    const id = `tab-${Date.now()}`;
    const t: BrowserTab = { id, url, title: isPrivate ? 'Private tab' : 'Start page', isPrivate };
    setTabs((prev) => [...prev, t]);
    setActiveTabId(id);
    if (url) void openUrl(url, t);
  }

  function closeTab(id: string) {
    void invoke('browser_close_tab', { tabId: id }).catch(() => {});
    setTabs((prev) => {
      const next = prev.filter((t) => t.id !== id);
      if (next.length === 0) {
        const fresh = { id: `tab-${Date.now()}`, url: '', title: 'Start page', isPrivate: false };
        setActiveTabId(fresh.id);
        return [fresh];
      }
      if (activeTabId === id) setActiveTabId(next[next.length - 1].id);
      return next;
    });
  }

  function toggleBookmark() {
    if (!activeTab?.url) return;
    const exists = bookmarks.some((b) => b.url === activeTab.url);
    const next = exists
      ? bookmarks.filter((b) => b.url !== activeTab.url)
      : [{ id: `bm-${Date.now()}`, url: activeTab.url, title: activeTab.title || activeTab.url }, ...bookmarks];
    setBookmarks(next);
    kvSet(BOOKMARKS_KEY, JSON.stringify(next));
    showNotice(exists ? 'Removed bookmark.' : 'Saved bookmark.', { tone: 'success' });
  }

  const isBookmarked = Boolean(activeTab?.url && bookmarks.some((b) => b.url === activeTab.url));

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%', minHeight: 0, gap: 8 }}>
      {/* Tabs strip */}
      <div class="row" style={{ flexWrap: 'nowrap', overflowX: 'auto', paddingBottom: 4 }}>
        {tabs.map((t) => (
          <div
            key={t.id}
            class={`pill pill-sm ${t.id === activeTabId ? 'active' : ''}`}
            style={{ cursor: 'pointer', maxWidth: 180, flexShrink: 0 }}
            onClick={() => setActiveTabId(t.id)}
          >
            {t.isPrivate && <PixelIcon name="lock" size={16} />}
            <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
              {t.title || t.url || 'Start page'}
            </span>
            <button
              onClick={(e) => {
                e.stopPropagation();
                closeTab(t.id);
              }}
              aria-label="Close tab"
            >
              <PixelIcon name="close" size={16} />
            </button>
          </div>
        ))}
        <button class="icon-btn" style={{ width: 32, height: 32 }} onClick={() => newTab(false)} title="New tab" aria-label="New tab">
          <PixelIcon name="plus" size={16} />
        </button>
        <button class="icon-btn" style={{ width: 32, height: 32 }} onClick={() => newTab(true)} title="New private tab" aria-label="New private tab">
          <PixelIcon name="lock" size={16} />
        </button>
      </div>

      {/* Address & toolbar */}
      <div class="browser-toolbar">
        <div class="browser-toolbar-top">
          <button
            class="icon-btn"
            onClick={() => void invoke('browser_control', { tabId: activeTabId, action: 'back' })}
            aria-label="Back"
          >
            <PixelIcon name="back" size={16} />
          </button>
          <button
            class="icon-btn"
            onClick={() => void invoke('browser_control', { tabId: activeTabId, action: 'forward' })}
            aria-label="Forward"
          >
            <PixelIcon name="forward" size={16} />
          </button>
          <button
            class="icon-btn"
            onClick={() => void invoke('browser_control', { tabId: activeTabId, action: 'reload' })}
            aria-label="Reload"
          >
            <PixelIcon name="retry" size={16} />
          </button>
          <input
            class="field mono"
            style={{ flex: 1 }}
            value={address}
            placeholder="Search or enter URL"
            onInput={(e) => setAddress((e.target as HTMLInputElement).value)}
            onKeyDown={(e) => e.key === 'Enter' && void openUrl(address)}
          />
        </div>
        <div class="browser-toolbar-actions">
          <button class="icon-btn" onClick={toggleBookmark} title="Bookmark" aria-label="Bookmark">
            <PixelIcon name="bookmark" size={16} color={isBookmarked ? colors.accentText : colors.textMuted} />
          </button>
          <button class="icon-btn" onClick={() => setFindOpen((v) => !v)} title="Find on page" aria-label="Find on page">
            <PixelIcon name="search" size={16} />
          </button>
          <button
            class="btn btn-secondary btn-sm"
            onClick={() => setShowBookmarks((v) => !v)}
          >
            Bookmarks ({bookmarks.length})
          </button>
          <span class="pill pill-sm mono" title="Blocked ads and trackers">
            <PixelIcon name="shield" size={16} color={colors.success} /> {blockedCount}
          </span>
          <button
            class="btn btn-primary btn-sm"
            style={{ marginLeft: 'auto' }}
            onClick={() => setShowTray((v) => !v)}
          >
            <PixelIcon name="download" size={16} /> Files ({found.length})
          </button>
        </div>
      </div>

      {findOpen && (
        <div class="row">
          <input
            class="field"
            style={{ flex: 1 }}
            placeholder="Find on page"
            value={findText}
            onInput={(e) => setFindText((e.target as HTMLInputElement).value)}
            onKeyDown={(e) =>
              e.key === 'Enter' &&
              void invoke('browser_control', { tabId: activeTabId, action: 'find', query: findText })
            }
          />
          <button
            class="btn btn-secondary btn-sm"
            onClick={() => void invoke('browser_control', { tabId: activeTabId, action: 'find', query: findText })}
          >
            Find
          </button>
        </div>
      )}

      {popup && (
        <div class="banner">
          <PixelIcon name="shield" size={16} color={colors.warning} />
          <span style={{ flex: 1, minWidth: 160, fontSize: 12, wordBreak: 'break-all' }} class="mono">
            Blocked pop-up: {popup.url}
          </span>
          <div class="row">
            <button
              class="btn btn-secondary btn-sm"
              onClick={() => {
                const u = popup.url;
                setPopup(null);
                newTab(activeTab.isPrivate, u);
              }}
            >
              Open tab
            </button>
            <button class="icon-btn" onClick={() => setPopup(null)} aria-label="Dismiss popup notice">
              <PixelIcon name="close" size={16} />
            </button>
          </div>
        </div>
      )}

      {/* Viewport */}
      <div
        ref={viewportRef}
        class="card"
        style={{ flex: 1, minHeight: 240, padding: 0, overflow: 'hidden', display: 'flex', flexDirection: 'column' }}
      >
        {showTray ? (
          <div class="stack-sm" style={{ padding: 16, overflowY: 'auto', flex: 1 }}>
            <div class="row-between">
              <h3 class="heading" style={{ fontSize: 15 }}>Detected streams and files</h3>
              <button class="btn btn-ghost btn-sm" onClick={() => setShowTray(false)}>Back to page</button>
            </div>
            {found.length === 0 ? (
              <div style={{ color: colors.textMuted, fontSize: 13 }}>
                Play a video or tap a download link on any page; Maglev captures .m3u8, .mpd, video, audio, and file links here.
              </div>
            ) : (
              found.map((f) => (
                <div key={f.id} class="card-compact transfer-card">
                  <div class="transfer-card-main">
                    <div class="mono" style={{ fontSize: 12, fontWeight: 500 }}>{f.kind.toUpperCase()}</div>
                    <div class="mono" style={{ fontSize: 12, color: colors.textMuted, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {f.url}
                    </div>
                  </div>
                  <div class="transfer-card-actions">
                    <button
                      class="btn btn-primary btn-sm"
                      onClick={() =>
                        setAddTarget({
                          url: f.url,
                          mode: f.kind === 'hls' || f.kind === 'dash' ? 'stream' : f.kind === 'torrent' ? 'torrent' : 'link',
                        })
                      }
                    >
                      Download
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>
        ) : showBookmarks ? (
          <div class="stack-sm" style={{ padding: 16, overflowY: 'auto', flex: 1 }}>
            <div class="row-between">
              <h3 class="heading" style={{ fontSize: 15 }}>Bookmarks</h3>
              <button class="btn btn-ghost btn-sm" onClick={() => setShowBookmarks(false)}>Back to page</button>
            </div>
            {bookmarks.map((b) => (
              <div key={b.id} class="card-compact row-interactive row-between">
                <button
                  style={{ textAlign: 'left', flex: 1, minWidth: 0 }}
                  onClick={() => {
                    setShowBookmarks(false);
                    void openUrl(b.url);
                  }}
                >
                  <div style={{ fontWeight: 500, wordBreak: 'break-word' }}>{b.title}</div>
                  <div class="mono" style={{ fontSize: 12, color: colors.textMuted, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{b.url}</div>
                </button>
                <button
                  class="icon-btn"
                  aria-label="Delete bookmark"
                  onClick={() => {
                    const next = bookmarks.filter((x) => x.id !== b.id);
                    setBookmarks(next);
                    kvSet(BOOKMARKS_KEY, JSON.stringify(next));
                  }}
                >
                  <PixelIcon name="trash" size={16} color={colors.danger} />
                </button>
              </div>
            ))}
          </div>
        ) : !activeTab?.url ? (
          <div class="stack-md" style={{ padding: 24, alignItems: 'center', justifyContent: 'center', flex: 1 }}>
            <PixelIcon name="browser" size={48} color={colors.accentText} />
            <div class="heading" style={{ fontSize: 16 }}>Ad-blocking browser</div>
            <div style={{ color: colors.textMuted, maxWidth: 420, textAlign: 'center' }}>
              Blocks ads and trackers using Maglev filter rules, holds pop-ups, and captures HLS/DASH video streams and direct file links.
            </div>
            <div class="row" style={{ justifyContent: 'center' }}>
              {[
                { label: 'DuckDuckGo', url: 'https://duckduckgo.com' },
                { label: 'Internet Archive', url: 'https://archive.org' },
                { label: 'Linux Tracker', url: 'https://linuxtracker.org' },
                { label: 'GitHub', url: 'https://github.com' },
              ].map((s) => (
                <button key={s.url} class="btn btn-secondary btn-sm" onClick={() => void openUrl(s.url)}>
                  {s.label}
                </button>
              ))}
            </div>
          </div>
        ) : (
          <div style={{ padding: 20, color: colors.textMuted, fontSize: 13 }}>
            Loading <span class="mono">{activeTab.url}</span>
          </div>
        )}
      </div>

      {addTarget && (
        <AddModal
          initialInput={addTarget.url}
          initialMode={addTarget.mode}
          onClose={() => setAddTarget(null)}
        />
      )}
    </div>
  );
}

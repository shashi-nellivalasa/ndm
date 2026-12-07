import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { formatBytes } from '../constants/format.ts';
import { useEngine } from '../context/EngineContext.tsx';
import { useSettings } from '../context/SettingsContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import { maglevBridge } from '../engine/tauriBridge.ts';
import {
  addRecentSearch,
  clearRecentSearches,
  getTorznabApiKey,
  useSearchPrefs,
} from '../utils/prefs/search.ts';
import {
  availableCategories,
  createTorznabProvider,
  PROVIDERS,
  resolveResult,
  searchAll,
  type Category,
  type MergedResult,
  type SortKey,
  type SourceStatus,
} from '../utils/search/aggregate.ts';
import { kvGet, kvSet } from '../engine/kv.ts';
import { AddModal } from '../components/AddModal.tsx';
import { PixelIcon } from '../components/PixelIcon.tsx';

interface WatchItem {
  id: string;
  query: string;
  category: Category;
  lastFoundCount: number;
  paused: boolean;
}

const WATCHES_KEY = 'maglev.search.watches.v1';

function loadWatches(): WatchItem[] {
  try {
    const raw = kvGet(WATCHES_KEY);
    return raw ? (JSON.parse(raw) as WatchItem[]) : [];
  } catch {
    return [];
  }
}

export function SearchScreen() {
  const { settings } = useSettings();
  const { colors } = useTheme();
  const { showNotice, refreshNow } = useEngine();
  const [prefs, updatePrefs] = useSearchPrefs();

  const [query, setQuery] = useState('');
  const [category, setCategory] = useState<Category>(prefs.lastCategory ?? 'all');
  const [searching, setSearching] = useState(false);
  const [results, setResults] = useState<MergedResult[]>([]);
  const [sources, setSources] = useState<SourceStatus[]>([]);
  const [minMb, setMinMb] = useState('');
  const [maxMb, setMaxMb] = useState('');
  const [watches, setWatches] = useState<WatchItem[]>(() => loadWatches());
  const [addModalSource, setAddModalSource] = useState<{ src: string; mode: 'torrent' | 'link' } | null>(null);
  const [torznabKeys, setTorznabKeys] = useState<Record<string, string>>({});
  const abortRef = useRef<AbortController | null>(null);

  useEffect(() => {
    let active = true;
    void Promise.all(
      prefs.torznab.map(async (t) => [t.id, await getTorznabApiKey(t.id)] as const),
    ).then((pairs) => {
      if (active) setTorznabKeys(Object.fromEntries(pairs));
    });
    return () => {
      active = false;
    };
  }, [prefs.torznab]);

  const extraProviders = useMemo(
    () => prefs.torznab.map((t) => createTorznabProvider(t, torznabKeys[t.id] ?? '')),
    [prefs.torznab, torznabKeys],
  );
  const cats = useMemo(
    () =>
      availableCategories({
        enabled: prefs.enabled,
        useFor: prefs.useFor,
        adult: prefs.adult,
        adultInAll: prefs.adultInAll,
        extraProviders,
      }),
    [prefs.enabled, prefs.useFor, prefs.adult, prefs.adultInAll, extraProviders],
  );

  async function runSearch(qText = query, cat = category) {
    const trimmed = qText.trim();
    if (!trimmed) return;
    abortRef.current?.abort();
    const ctrl = new AbortController();
    abortRef.current = ctrl;

    setSearching(true);
    addRecentSearch(trimmed);
    updatePrefs({ lastCategory: cat });

    try {
      const fin = await searchAll(trimmed, cat, {
        enabled: prefs.enabled,
        useFor: prefs.useFor,
        mirrorOverride: prefs.mirrorOverride,
        adult: prefs.adult,
        adultInAll: prefs.adultInAll,
        trustedUploadersOnly: prefs.trustedUploadersOnly,
        waitSeconds: prefs.waitSeconds,
        limit: prefs.limit,
        hideDead: prefs.hideDead,
        sort: prefs.sort,
        extraProviders,
        signal: ctrl.signal,
        onUpdate: (upd) => {
          setResults(upd.results);
          setSources(upd.sources);
        },
      });
      setResults(fin.results);
      setSources(fin.sources);
    } finally {
      setSearching(false);
    }
  }

  function saveWatch() {
    const q = query.trim();
    if (!q) return;
    const next: WatchItem[] = [
      { id: `w-${Date.now()}`, query: q, category, lastFoundCount: results.length, paused: false },
      ...watches.filter((w) => w.query.toLowerCase() !== q.toLowerCase()),
    ];
    setWatches(next);
    kvSet(WATCHES_KEY, JSON.stringify(next));
    showNotice(`Watching "${q}".`, { tone: 'success' });
  }

  function removeWatch(id: string) {
    const next = watches.filter((w) => w.id !== id);
    setWatches(next);
    kvSet(WATCHES_KEY, JSON.stringify(next));
  }

  async function quickAdd(r: MergedResult) {
    try {
      const resolved = await resolveResult(r, new AbortController().signal, extraProviders);
      if (resolved.directUrl) {
        setAddModalSource({ src: resolved.directUrl, mode: 'link' });
        return;
      }
      const res = await maglevBridge.addTorrent(resolved.magnet, {
        sort: settings.storage.sortByType.enabled,
      });
      if (res.ok) {
        showNotice(`Added ${resolved.name}.`, { tone: 'success' });
        void refreshNow();
      } else {
        setAddModalSource({ src: resolved.magnet, mode: 'torrent' });
      }
    } catch (e) {
      showNotice(e instanceof Error ? e.message : "Couldn't add result.", { tone: 'danger' });
    }
  }

  const filtered = useMemo(() => {
    const minBytes = Number(minMb) > 0 ? Number(minMb) * 1024 * 1024 : 0;
    const maxBytes = Number(maxMb) > 0 ? Number(maxMb) * 1024 * 1024 : Infinity;
    return results.filter((r) => {
      if (r.sizeBytes === undefined) return minBytes === 0;
      return r.sizeBytes >= minBytes && r.sizeBytes <= maxBytes;
    });
  }, [results, minMb, maxMb]);

  const riskySet = useMemo(() => new Set(PROVIDERS.filter((p) => p.unsafeReason).map((p) => p.id)), []);

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
      <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ display: 'flex', gap: 8 }}>
          <input
            class="field"
            placeholder="Search 40+ public torrent sources…"
            value={query}
            onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
            onKeyDown={(e) => e.key === 'Enter' && void runSearch()}
          />
          <button class="btn btn-primary" onClick={() => void runSearch()} disabled={searching}>
            <PixelIcon name="search" size={16} />
            {searching ? 'Searching…' : 'Search'}
          </button>
          <button class="btn btn-secondary" onClick={saveWatch} disabled={!query.trim()} title="Save as Watch">
            <PixelIcon name="bell" size={16} /> Watch
          </button>
        </div>

        <div class="pill-bar" style={{ marginBottom: 0 }}>
          {cats.map((c) => (
            <button
              key={c}
              class={`pill ${category === c ? 'active' : ''}`}
              onClick={() => {
                setCategory(c);
                if (query.trim()) void runSearch(query, c);
              }}
            >
              {c.charAt(0).toUpperCase() + c.slice(1)}
            </button>
          ))}
        </div>

        <div style={{ display: 'flex', gap: 10, alignItems: 'center', flexWrap: 'wrap' }}>
          <span style={{ fontSize: 12, color: colors.textMuted }}>Sort:</span>
          {(['best', 'seeders', 'newest', 'size', 'name'] as SortKey[]).map((k) => (
            <button
              key={k}
              class={`pill ${prefs.sort === k ? 'active' : ''}`}
              style={{ padding: '3px 9px', fontSize: 11 }}
              onClick={() => updatePrefs({ sort: k })}
            >
              {k}
            </button>
          ))}
          <span style={{ fontSize: 12, color: colors.textMuted, marginLeft: 8 }}>Size (MB):</span>
          <input
            class="field mono"
            style={{ width: 76, padding: '5px 8px', fontSize: 12 }}
            placeholder="Min"
            value={minMb}
            onInput={(e) => setMinMb((e.target as HTMLInputElement).value)}
          />
          <input
            class="field mono"
            style={{ width: 76, padding: '5px 8px', fontSize: 12 }}
            placeholder="Max"
            value={maxMb}
            onInput={(e) => setMaxMb((e.target as HTMLInputElement).value)}
          />
        </div>
      </div>

      {/* Recents & Watches when idle */}
      {results.length === 0 && !searching && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          {prefs.recents.length > 0 && (
            <div class="card">
              <div style={{ display: 'flex', justifyContent: 'space-between', marginBottom: 8 }}>
                <span style={{ fontSize: 12, color: colors.textMuted }}>Recent searches</span>
                <button
                  style={{ fontSize: 12, color: colors.textMuted }}
                  onClick={() => clearRecentSearches()}
                >
                  Clear
                </button>
              </div>
              <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                {prefs.recents.map((r) => (
                  <button
                    key={r}
                    class="pill"
                    onClick={() => {
                      setQuery(r);
                      void runSearch(r, category);
                    }}
                  >
                    {r}
                  </button>
                ))}
              </div>
            </div>
          )}

          {watches.length > 0 && (
            <div class="card">
              <div style={{ fontSize: 12, color: colors.textMuted, marginBottom: 8 }}>Watches</div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                {watches.map((w) => (
                  <div key={w.id} style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                    <button
                      style={{ textAlign: 'left', fontWeight: 600 }}
                      onClick={() => {
                        setQuery(w.query);
                        setCategory(w.category);
                        void runSearch(w.query, w.category);
                      }}
                    >
                      {w.query} <span class="mono" style={{ fontSize: 11, color: colors.textMuted }}>({w.category})</span>
                    </button>
                    <button class="icon-btn" onClick={() => removeWatch(w.id)} aria-label="Remove watch">
                      <PixelIcon name="trash" size={16} color={colors.danger} />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {/* Source progress strip */}
      {sources.length > 0 && (
        <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
          {sources.map((s) => (
            <span
              key={s.providerId}
              class="mono"
              style={{
                fontSize: 11,
                padding: '2px 8px',
                borderRadius: 999,
                border: `1px solid ${colors.border}`,
                color:
                  s.state === 'done'
                    ? colors.success
                    : s.state === 'searching'
                      ? colors.download
                      : s.state === 'error' || s.state === 'blocked' || s.state === 'challenge'
                        ? colors.warning
                        : colors.textMuted,
              }}
            >
              {s.providerId}: {s.state === 'done' ? s.count : s.state}
            </span>
          ))}
        </div>
      )}

      {/* Results list */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
        {filtered.map((r) => {
          const allRisky = prefs.warnUnsafe && r.sources.every((s) => riskySet.has(s));
          return (
            <div key={r.infoHash} class="card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
              <div style={{ minWidth: 0, flex: 1 }}>
                <div style={{ fontWeight: 600, wordBreak: 'break-word' }}>{r.name}</div>
                <div class="mono" style={{ fontSize: 12, color: colors.textMuted, marginTop: 4 }}>
                  {r.sizeBytes ? formatBytes(r.sizeBytes) : '—'}
                  {r.seeders !== undefined ? ` · ${r.seeders} seeds` : ''}
                  {` · ${r.sources.join(', ')}`}
                </div>
                {allRisky && (
                  <div style={{ fontSize: 11, color: colors.warning, marginTop: 4 }}>
                    Warning: this source is known for unverified uploads.
                  </div>
                )}
              </div>
              <div style={{ display: 'flex', gap: 6 }}>
                <button
                  class="btn btn-primary"
                  style={{ minHeight: 34, padding: '0 12px', fontSize: 12 }}
                  onClick={() => void quickAdd(r)}
                >
                  <PixelIcon name="download" size={16} /> Add
                </button>
                <button
                  class="icon-btn"
                  title="Choose files first"
                  onClick={async () => {
                    try {
                      const resolved = await resolveResult(r, new AbortController().signal, extraProviders);
                      setAddModalSource({
                        src: resolved.directUrl ?? resolved.magnet,
                        mode: resolved.directUrl ? 'link' : 'torrent',
                      });
                    } catch (e) {
                      showNotice(e instanceof Error ? e.message : "Couldn't open.", { tone: 'danger' });
                    }
                  }}
                >
                  <PixelIcon name="more" size={16} />
                </button>
              </div>
            </div>
          );
        })}
      </div>

      {addModalSource && (
        <AddModal
          initialInput={addModalSource.src}
          initialMode={addModalSource.mode}
          onClose={() => setAddModalSource(null)}
        />
      )}
    </div>
  );
}

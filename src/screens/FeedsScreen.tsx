import { useEffect, useState } from 'preact/hooks';
import { formatBytes } from '../constants/format.ts';
import { useEngine } from '../context/EngineContext.tsx';
import { useSettings } from '../context/SettingsContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import type { FeedRule } from '../engine/MaglevEngine.types.ts';
import { kvGet, kvSet } from '../engine/kv.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';
import { matchItem } from '../utils/feedRules.ts';
import {
  fetchFeed,
  loadFeeds,
  loadSeen,
  normalizeFeedUrl,
  saveFeedItemIds,
  saveFeeds,
  saveSeen,
  type Feed,
  type FeedItem,
} from '../utils/feeds.ts';
import { PixelIcon } from '../components/PixelIcon.tsx';

const RULES_KEY = 'maglev.feeds.rules.v1';

function loadRules(): FeedRule[] {
  try {
    const raw = kvGet(RULES_KEY);
    return raw ? (JSON.parse(raw) as FeedRule[]) : [];
  } catch {
    return [];
  }
}

export function FeedsScreen() {
  const { settings } = useSettings();
  const { colors } = useTheme();
  const { showNotice, refreshNow } = useEngine();

  const [feeds, setFeeds] = useState<Feed[]>(() => loadFeeds());
  const [rules, setRules] = useState<FeedRule[]>(() => loadRules());
  const [items, setItems] = useState<FeedItem[]>([]);
  const [feedUrl, setFeedUrl] = useState('');
  const [feedName, setFeedName] = useState('');
  const [loading, setLoading] = useState(false);

  // Rule creator
  const [ruleOpen, setRuleOpen] = useState(false);
  const [ruleName, setRuleName] = useState('');
  const [ruleInclude, setRuleInclude] = useState('');
  const [ruleExclude, setRuleExclude] = useState('');
  const [ruleEpisodes, setRuleEpisodes] = useState<'all' | 'new_only'>('new_only');

  async function refreshAll(targetFeeds = feeds) {
    if (targetFeeds.length === 0) return;
    setLoading(true);
    const collected: FeedItem[] = [];
    const seen = loadSeen();
    const idsMap: Record<string, string[]> = {};
    const seenEpisodes: string[] = [];

    for (const f of targetFeeds) {
      try {
        const parsed = await fetchFeed(f.url);
        const mapped = parsed.items.map((it) => ({ ...it, feedId: f.id }));
        collected.push(...mapped);
        idsMap[f.id] = mapped.map((m) => m.id);
      } catch (e) {
        showNotice(`${f.name}: ${e instanceof Error ? e.message : 'failed'}`, { tone: 'warning' });
      }
    }

    // Apply auto-download rules
    for (const r of rules) {
      if (!r.enabled) continue;
      for (const item of collected) {
        if (!item.source) continue;
        if (r.feedIds.length > 0 && !r.feedIds.includes(item.feedId)) continue;
        const alreadySeen = seen[item.feedId]?.includes(item.id);
        if (alreadySeen) continue;
        const m = matchItem({ include: r.include, exclude: r.exclude, episodes: r.episodes }, item.title, seenEpisodes);
        if (m.match) {
          if (m.key) seenEpisodes.push(m.key);
          seen[item.feedId] = [...(seen[item.feedId] ?? []), item.id];
          void maglevBridge.addTorrent(item.source, {
            paused: r.startPaused,
            sort: settings.storage.sortByType.enabled,
          });
        }
      }
    }

    saveSeen(seen);
    saveFeedItemIds(idsMap);
    collected.sort((a, b) => (b.publishedAt ?? 0) - (a.publishedAt ?? 0));
    setItems(collected);
    setLoading(false);
    void refreshNow();
  }

  useEffect(() => {
    if (feeds.length > 0) void refreshAll();
  }, []);

  async function addFeed() {
    const norm = normalizeFeedUrl(feedUrl);
    if (!norm) {
      showNotice('Enter a valid http(s) RSS or Atom feed URL.', { tone: 'danger' });
      return;
    }
    setLoading(true);
    try {
      const parsed = await fetchFeed(norm);
      const next: Feed[] = [
        ...feeds,
        { id: `feed-${Date.now()}`, name: feedName.trim() || parsed.title || norm, url: norm },
      ];
      setFeeds(next);
      saveFeeds(next);
      setFeedUrl('');
      setFeedName('');
      await refreshAll(next);
    } catch (e) {
      setLoading(false);
      showNotice(e instanceof Error ? e.message : "Couldn't read feed.", { tone: 'danger' });
    }
  }

  function removeFeed(id: string) {
    const next = feeds.filter((f) => f.id !== id);
    setFeeds(next);
    saveFeeds(next);
    setItems((cur) => cur.filter((it) => it.feedId !== id));
  }

  function addRule() {
    if (!ruleInclude.trim()) return;
    const next: FeedRule[] = [
      ...rules,
      {
        id: `rule-${Date.now()}`,
        name: ruleName.trim() || ruleInclude.trim(),
        feedIds: [],
        include: ruleInclude.trim(),
        exclude: ruleExclude.trim(),
        episodes: ruleEpisodes,
        startPaused: false,
        enabled: true,
      },
    ];
    setRules(next);
    kvSet(RULES_KEY, JSON.stringify(next));
    setRuleName('');
    setRuleInclude('');
    setRuleExclude('');
    setRuleOpen(false);
    showNotice('Saved auto-download rule.', { tone: 'success' });
  }

  function deleteRule(id: string) {
    const next = rules.filter((r) => r.id !== id);
    setRules(next);
    kvSet(RULES_KEY, JSON.stringify(next));
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
      <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          <input
            class="field"
            style={{ flex: 2, minWidth: 200 }}
            placeholder="RSS or Atom feed URL (https://…)"
            value={feedUrl}
            onInput={(e) => setFeedUrl((e.target as HTMLInputElement).value)}
          />
          <input
            class="field"
            style={{ flex: 1, minWidth: 140 }}
            placeholder="Label (optional)"
            value={feedName}
            onInput={(e) => setFeedName((e.target as HTMLInputElement).value)}
          />
          <button class="btn btn-primary" onClick={() => void addFeed()} disabled={loading || !feedUrl.trim()}>
            <PixelIcon name="plus" size={16} /> Follow feed
          </button>
          <button class="btn btn-secondary" onClick={() => void refreshAll()} disabled={loading || feeds.length === 0}>
            <PixelIcon name="retry" size={16} /> {loading ? 'Checking…' : 'Check now'}
          </button>
          <button class="btn btn-secondary" onClick={() => setRuleOpen((v) => !v)}>
            <PixelIcon name="rule" size={16} /> Auto rules ({rules.length})
          </button>
        </div>

        {feeds.length > 0 && (
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
            {feeds.map((f) => (
              <span key={f.id} class="pill" style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                {f.name}
                <button onClick={() => removeFeed(f.id)} aria-label={`Unfollow ${f.name}`}>
                  <PixelIcon name="close" size={16} color={colors.textMuted} />
                </button>
              </span>
            ))}
          </div>
        )}
      </div>

      {ruleOpen && (
        <div class="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div class="heading" style={{ fontSize: 15 }}>Auto-download rules</div>
          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
            <input
              class="field"
              style={{ flex: 1, minWidth: 120 }}
              placeholder="Rule name"
              value={ruleName}
              onInput={(e) => setRuleName((e.target as HTMLInputElement).value)}
            />
            <input
              class="field"
              style={{ flex: 1, minWidth: 160 }}
              placeholder="Include words or /regex/"
              value={ruleInclude}
              onInput={(e) => setRuleInclude((e.target as HTMLInputElement).value)}
            />
            <input
              class="field"
              style={{ flex: 1, minWidth: 140 }}
              placeholder="Exclude words"
              value={ruleExclude}
              onInput={(e) => setRuleExclude((e.target as HTMLInputElement).value)}
            />
            <select
              class="field"
              style={{ width: 150 }}
              value={ruleEpisodes}
              onChange={(e) => setRuleEpisodes((e.target as HTMLSelectElement).value as 'all' | 'new_only')}
            >
              <option value="new_only">New episodes only</option>
              <option value="all">Every match</option>
            </select>
            <button class="btn btn-primary" onClick={addRule}>Save rule</button>
          </div>
          {rules.map((r) => (
            <div key={r.id} style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 13 }}>
              <span>
                <strong>{r.name}</strong> · include: <span class="mono">{r.include}</span>
                {r.exclude ? ` · exclude: ${r.exclude}` : ''} ({r.episodes})
              </span>
              <button class="icon-btn" onClick={() => deleteRule(r.id)} aria-label="Delete rule">
                <PixelIcon name="trash" size={16} color={colors.danger} />
              </button>
            </div>
          ))}
        </div>
      )}

      {feeds.length === 0 ? (
        <div class="card" style={{ textAlign: 'center', padding: '42px 20px', color: colors.textMuted }}>
          Follow an RSS or Atom torrent feed to track releases and auto-download matching episodes.
        </div>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          {items.map((it) => (
            <div key={`${it.feedId}:${it.id}`} class="card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
              <div style={{ minWidth: 0, flex: 1 }}>
                <div style={{ fontWeight: 600 }}>{it.title}</div>
                <div class="mono" style={{ fontSize: 12, color: colors.textMuted }}>
                  {it.sizeBytes ? formatBytes(it.sizeBytes) : 'Unknown size'}
                  {it.publishedAt ? ` · ${new Date(it.publishedAt).toLocaleDateString()}` : ''}
                </div>
              </div>
              {it.source && (
                <button
                  class="btn btn-primary"
                  style={{ minHeight: 34, padding: '0 12px', fontSize: 12 }}
                  onClick={async () => {
                    const r = await maglevBridge.addTorrent(it.source!, { sort: settings.storage.sortByType.enabled });
                    if (r.ok) {
                      showNotice(`Added ${it.title}.`, { tone: 'success' });
                      void refreshNow();
                    } else {
                      showNotice(r.debugMessage || "Couldn't add item.", { tone: 'danger' });
                    }
                  }}
                >
                  <PixelIcon name="download" size={16} /> Add
                </button>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

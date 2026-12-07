import { useEffect, useState } from 'preact/hooks';
import { useEngine } from '../context/EngineContext.tsx';
import { useSettings } from '../context/SettingsContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import { maglevBridge } from '../engine/tauriBridge.ts';
import { listSubtitleEntries } from '../utils/lists/store.ts';
import { subtitleNative } from '../utils/subtitles/native.ts';
import { bytesToBase64 } from '../utils/subtitles/payload.ts';
import { effectiveLanguages } from '../utils/subtitles/prefs.ts';
import { enabledProviders } from '../utils/subtitles/providers/index.ts';
import type { RankedSubtitle } from '../utils/subtitles/rank.ts';
import {
  buildQuery,
  downloadAndPrepare,
  searchSubtitles,
  type SubtitleSourceStatus,
} from '../utils/subtitles/search.ts';
import type { SubtitleQuery } from '../utils/subtitles/types.ts';
import { PixelIcon } from './PixelIcon.tsx';

export function SubtitleModal({
  videoPath,
  videoName,
  videoBytes = 0,
  onClose,
}: {
  videoPath: string;
  videoName: string;
  videoBytes?: number;
  onClose: () => void;
}) {
  const { settings, updateSettings } = useSettings();
  const { colors } = useTheme();
  const { showNotice } = useEngine();

  const [results, setResults] = useState<RankedSubtitle[]>([]);
  const [statuses, setStatuses] = useState<SubtitleSourceStatus[]>([]);
  const [lastQuery, setLastQuery] = useState<SubtitleQuery | null>(null);
  const [searching, setSearching] = useState(false);
  const [savingId, setSavingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [queryName, setQueryName] = useState(videoName);

  const needsPrivacy = !settings.subtitles.privacyAck;

  useEffect(() => {
    if (!needsPrivacy) {
      void runSearch();
    }
  }, [needsPrivacy]);

  async function runSearch() {
    setSearching(true);
    setError(null);
    setResults([]);
    const ctrl = new AbortController();
    let hashInfo: { hash: string; bytes: number } | undefined;
    try {
      hashInfo = await maglevBridge.subtitleHash(videoPath);
    } catch {
      hashInfo = undefined;
    }

    const langs = effectiveLanguages(settings.subtitles, navigator.language);
    const providers = enabledProviders(settings.subtitles, listSubtitleEntries());
    const file = {
      fileName: videoName,
      videoBytes: hashInfo?.bytes ?? videoBytes,
      hash: hashInfo?.hash,
      searchName: queryName !== videoName ? queryName : undefined,
    };
    const q = buildQuery(file, langs);
    setLastQuery(q);

    try {
      const outcome = await searchSubtitles(file, {
        languages: langs,
        hearingImpaired: settings.subtitles.hearingImpaired,
        providers,
        signal: ctrl.signal,
        onUpdate: (upd) => {
          setResults(upd.ranked);
          setStatuses(upd.sources);
        },
      });
      setResults(outcome.ranked);
      setStatuses(outcome.sources);
      setLastQuery(outcome.query);
      if (outcome.ranked.length === 0) {
        setError(`No subtitles found for "${outcome.query.title || queryName}".`);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Subtitle search failed.');
    } finally {
      setSearching(false);
    }
  }

  async function saveCandidate(r: RankedSubtitle) {
    setSavingId(r.candidate.id);
    setError(null);
    const ctrl = new AbortController();
    try {
      const providers = enabledProviders(settings.subtitles, listSubtitleEntries());
      const provider = providers.find((p) => p.id === r.candidate.providerId);
      if (!provider) throw new Error('Source is unavailable');

      const q = lastQuery ?? buildQuery({ fileName: videoName, videoBytes }, effectiveLanguages(settings.subtitles, navigator.language));
      const prep = await downloadAndPrepare(r.candidate, {
        provider,
        query: q,
        unzip: (b64) => subtitleNative.unzip(b64),
        signal: ctrl.signal,
      });

      const b64 = bytesToBase64(new TextEncoder().encode(prep.text));
      await subtitleNative.save(videoPath, prep.suggestedName, b64, true);
      showNotice(`Saved ${prep.suggestedName}.`, { tone: 'success' });
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Couldn't save subtitle.");
    } finally {
      setSavingId(null);
    }
  }

  return (
    <div class="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="modal-sheet" role="dialog" aria-modal="true" aria-label="Find subtitles">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <h2 class="heading" style={{ fontSize: 17 }}>Find subtitles</h2>
          <button class="icon-btn" onClick={onClose} aria-label="Close">
            <PixelIcon name="close" size={16} />
          </button>
        </div>

        {needsPrivacy ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <div class="card" style={{ fontSize: 13, color: colors.textMuted }}>
              Maglev searches up to 21 public subtitle sources using the video file name and an anonymous OpenSubtitles hash. No personal data is sent.
            </div>
            <button
              class="btn btn-primary"
              onClick={() => updateSettings({ subtitles: { ...settings.subtitles, privacyAck: true } })}
            >
              Continue and search
            </button>
          </div>
        ) : (
          <>
            <div style={{ display: 'flex', gap: 8 }}>
              <input
                class="field"
                value={queryName}
                onInput={(e) => setQueryName((e.target as HTMLInputElement).value)}
              />
              <button class="btn btn-secondary" onClick={() => void runSearch()} disabled={searching}>
                {searching ? 'Searching…' : 'Search'}
              </button>
            </div>
            <div class="mono" style={{ fontSize: 11, color: colors.textMuted }}>
              {statuses.filter((s) => s.state === 'done' || s.state === 'empty').length} / {statuses.length} sources answered
            </div>
            {error && <div style={{ color: colors.warning, fontSize: 13 }}>{error}</div>}
            <div style={{ maxHeight: 280, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6 }}>
              {results.map((r) => (
                <div
                  key={`${r.candidate.providerId}:${r.candidate.id}`}
                  class="card"
                  style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, padding: '10px 12px' }}
                >
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div style={{ fontSize: 13, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {r.candidate.releaseName}
                    </div>
                    <div class="mono" style={{ fontSize: 11, color: colors.textMuted }}>
                      {r.candidate.language.toUpperCase()} · {r.candidate.providerId} · {(r.candidate.format ?? 'srt').toUpperCase()}
                      {r.candidate.matchedBy === 'hash' ? ' · Exact hash' : ''}
                    </div>
                  </div>
                  <button
                    class="btn btn-primary"
                    style={{ minHeight: 34, padding: '0 12px', fontSize: 12 }}
                    disabled={savingId === r.candidate.id}
                    onClick={() => void saveCandidate(r)}
                  >
                    {savingId === r.candidate.id ? 'Saving…' : 'Save'}
                  </button>
                </div>
              ))}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

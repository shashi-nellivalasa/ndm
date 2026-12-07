// Pure helpers for YouTube playlists: spotting a playlist link, reading the playlist JSON, picking entries.
// Plain Node can import this file directly (relative `.ts` imports only). The queue itself runs in Kotlin.
import { cleanTitle, VIDEO_SITE_MESSAGES, type VideoSiteErrorCode } from './videoSites.ts';

export type PlaylistQuality = 'best' | '720p' | '480p' | 'audio';

export const PLAYLIST_QUALITIES: readonly PlaylistQuality[] = ['best', '720p', '480p', 'audio'];

/**
 * The Video quality setting (2160 down to 360, or `ask`) and the default type as the picker's starting chip. "Best" is
 * up to 1080p, so a higher setting starts there too; Audio as the default type starts on Audio.
 */
export function defaultPlaylistQuality(setting: string | undefined, type?: string): PlaylistQuality {
  if (type === 'audio') return 'audio';
  if (setting === 'ask' || setting === '720') return '720p';
  if (setting === '480' || setting === '360') return '480p';
  return 'best';
}

/** Entry availabilities that can't be downloaded. The same list Kotlin keeps (`VideoSites.UNAVAILABLE_ENTRY`). */
const UNAVAILABLE = new Set(['private', 'needs_auth', 'subscriber_only', 'premium_only', 'removed']);
/** Titles yt-dlp gives an entry it can't show. The same list Kotlin keeps (`VideoSites.UNAVAILABLE_TITLES`). */
const UNAVAILABLE_TITLES = new Set(['[Private video]', '[Deleted video]', '[Unavailable video]']);

export interface VideoPlaylistEntry {
  id: string;
  title: string;
  url: string;
  durationSec: number | null;
  /** An https picture link for the row, or null. */
  thumbnail: string | null;
  /** Private, removed or members-only: shown, never ticked. */
  unavailable: boolean;
}

export interface VideoPlaylistInfo {
  id: string;
  title: string;
  url: string;
  /** More entries exist after this page. */
  truncated: boolean;
  /** The 1-based position the next page starts at, or null when Kotlin didn't say (then: this page's start + 100). */
  next: number | null;
  /** The playlist's own count when yt-dlp knows it, else null. */
  total: number | null;
  entries: VideoPlaylistEntry[];
}

function parseYouTubeUrl(rawUrl: string): { host: string; path: string; params: URLSearchParams } | null {
  const m = /^https?:\/\/(?:[^/?#@]*@)?([^/?#:]+)(?::\d+)?(\/[^?#]*)?(?:\?([^#]*))?/i.exec((rawUrl ?? '').trim());
  if (!m) return null;
  const host = m[1].toLowerCase();
  if (host !== 'youtube.com' && !host.endsWith('.youtube.com') && host !== 'youtu.be') return null;
  return { host, path: m[2] || '/', params: new URLSearchParams(m[3] || '') };
}

function usableListId(list: string | null): string | null {
  const clean = (list ?? '').trim();
  if (!clean) return null;
  // Auto-generated mixes and radios (`RD...`) are endless personalised streams, not playlists.
  if (/^RD/i.test(clean)) return null;
  return clean;
}

/**
 * True for a link to a whole YouTube playlist: `youtube.com/playlist?list=...`, or `/watch?list=...` with no video
 * (`v=`) in it. A `watch?v=...&list=...` link is one video: its screen offers Open full playlist instead.
 */
export function isYouTubePlaylistUrl(url: string): boolean {
  const parsed = parseYouTubeUrl(url);
  if (!parsed || parsed.host === 'youtu.be') return false;
  const playlistPage = /^\/playlist\/?$/i.test(parsed.path);
  const watchWithoutVideo = /^\/watch\/?$/i.test(parsed.path) && !parsed.params.get('v');
  if (!playlistPage && !watchWithoutVideo) return false;
  return usableListId(parsed.params.get('list')) !== null;
}

/** The playlist link for `/playlist?list=...` or `/watch?v=...&list=...` (skipping auto-mix `RD*`), else null. */
export function extractYouTubePlaylistUrl(url: string): string | null {
  const parsed = parseYouTubeUrl(url);
  if (!parsed) return null;
  const listId = usableListId(parsed.params.get('list'));
  if (!listId) return null;
  return `https://www.youtube.com/playlist?list=${encodeURIComponent(listId)}`;
}

/** A clean playlist summary and entry list from the `videoSitesResolvePlaylist` JSON. */
export function buildVideoPlaylistInfo(raw: unknown): VideoPlaylistInfo {
  const r = (raw ?? {}) as Record<string, unknown>;
  const id = typeof r.id === 'string' || typeof r.id === 'number' ? String(r.id).trim() : '';
  const title = cleanTitle(typeof r.title === 'string' ? r.title.trim() : '') || (id ? `Playlist ${id}` : 'Playlist');
  const url = typeof r.webpage_url === 'string' ? r.webpage_url.trim() : '';
  const truncated = r.truncated === true;
  const next = typeof r.next === 'number' && Number.isInteger(r.next) && r.next > 0 ? r.next : null;
  const total = typeof r.playlist_count === 'number' && Number.isFinite(r.playlist_count) && r.playlist_count > 0 ? Math.round(r.playlist_count) : null;
  const rawEntries = Array.isArray(r.entries) ? r.entries : [];
  const seenUrls = new Set<string>();
  const entries: VideoPlaylistEntry[] = [];
  for (let i = 0; i < rawEntries.length; i++) {
    const e = rawEntries[i] as Record<string, unknown> | null;
    if (!e || typeof e !== 'object') continue;
    const eid = typeof e.id === 'string' || typeof e.id === 'number' ? String(e.id).trim() : '';
    const entryUrl = typeof e.url === 'string' ? e.url.trim() : '';
    if (!/^https?:\/\//i.test(entryUrl) || seenUrls.has(entryUrl)) continue;
    seenUrls.add(entryUrl);
    const rawTitle = typeof e.title === 'string' ? e.title.trim() : '';
    const dur = typeof e.duration === 'number' && Number.isFinite(e.duration) && e.duration > 0 ? Math.round(e.duration) : null;
    // Private, removed and other unavailable entries are left out (Kotlin already drops them before counting a page).
    const availability = typeof e.availability === 'string' ? e.availability : '';
    if (UNAVAILABLE.has(availability) || UNAVAILABLE_TITLES.has(rawTitle)) continue;
    entries.push({
      id: eid || `entry-${i}`,
      title: rawTitle || eid || `Video ${entries.length + 1}`,
      url: entryUrl,
      durationSec: dur,
      thumbnail: typeof e.thumbnail === 'string' && /^https:\/\//i.test(e.thumbnail.trim()) ? e.thumbnail.trim() : null,
      unavailable: false,
    });
  }
  return { id, title, url, truncated, next, total, entries };
}

/** Plain duration (`3:45` or `1:02:03`), or an empty string when unknown. */
export function formatPlaylistDuration(sec: number | null): string {
  if (sec === null || !Number.isFinite(sec) || sec <= 0) return '';
  const total = Math.round(sec);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

/** The 1-based range `from`..`to` as entry indexes (0-based), or null when it isn't a valid range of `count` entries. */
export function rangeIndexes(fromText: string, toText: string, count: number): number[] | null {
  const from = Number(fromText.trim());
  const to = Number(toText.trim());
  if (!Number.isInteger(from) || !Number.isInteger(to) || from < 1 || to < from || to > count) return null;
  const out: number[] = [];
  for (let i = from - 1; i < to; i++) out.push(i);
  return out;
}

export interface QueueEntryLike {
  result: string;
  code?: string | null;
}

/** What a queue entry's result says: "Added", "Already in Maglev", the read's error, and so on. */
export function entryResultLabel(
  e: QueueEntryLike,
  labels: Record<string, string>,
): string {
  if (e.result === 'failed') {
    return VIDEO_SITE_MESSAGES[(e.code ?? '') as VideoSiteErrorCode] ?? VIDEO_SITE_MESSAGES.SITE_FAILED;
  }
  return labels[e.result] ?? '';
}

/**
 * Entries that "Try again" starts over: the ones that failed or took too long, and the ones the list stopped itself
 * before reaching (they never ran, so dropping them would lose most of a playlist that stopped at its first video).
 * A stopped queue retries every entry that wasn't added.
 */
export function retryableEntries<T extends QueueEntryLike>(entries: T[], queueState?: string): T[] {
  // A queue the user stopped: whatever didn't get added (including entries that never started) can run again.
  if (queueState === 'stopped') return entries.filter((e) => e.result !== 'added' && e.result !== 'duplicate');
  return entries.filter((e) => e.result === 'failed' || e.result === 'timeout' || e.result === 'listStopped');
}

export interface QueueLike {
  state: string;
  entries: QueueEntryLike[];
  listStoppedBy?: string | null;
  stoppedWhy?: string | null;
}

/** Entries that ended asking for an account. They are the ones Try these with my account runs again. */
export function needAccountCount(q: QueueLike): number {
  return q.entries.filter((e) => e.result === 'failed' && (e.code === 'SITE_NEEDS_LOGIN' || e.code === 'SIGN_IN_MISSING')).length;
}

/**
 * Running the needy entries again at once would fail the same way after a rate limit, private browsing, an unreadable
 * file or a browser that can't share its sign-in, so the button shows only when nothing but a missing account stopped
 * the list (or the list didn't stop itself).
 */
export function canTryWithAccount(q: QueueLike): boolean {
  if (q.state === 'running' || needAccountCount(q) === 0) return false;
  return !q.listStoppedBy || q.stoppedWhy === 'account';
}

/** How many entries ended as added, or already in Maglev (both are in Transfers). */
export function addedCount(entries: QueueEntryLike[]): number {
  return entries.filter((e) => e.result === 'added' || e.result === 'duplicate').length;
}

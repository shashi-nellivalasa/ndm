// The sound ladder: the sound-only files a video page offers, as a few bitrate rungs the person picks from, and what
// each pick saves. Pure; plain node can import this file. Kotlin's `AudioLadder` (videosites/AudioLadder.kt) follows it
// rule for rule, so the Quick card and the queue pick the same file the Download options screen does.
import { sizeLabel } from '../constants/format.ts';
import type { VideoSiteInfo, VideoSiteOption, VideoSitePart } from './videoSites.ts';

/** `best` takes the top rung of every codec and saves that file in its natural form: Opus as an .opus, AAC as an .m4a, MP3, FLAC and WAV as they are. */
export type AudioFormatPref = 'best' | 'original' | 'opus' | 'm4a' | 'mp3';
export const AUDIO_FORMATS: readonly AudioFormatPref[] = ['best', 'original', 'opus', 'm4a', 'mp3'];

export type AudioQualityPref = 'best' | '160' | '128' | '96' | '64' | 'smallest';
export const AUDIO_QUALITIES: readonly AudioQualityPref[] = ['best', '160', '128', '96', '64', 'smallest'];

export type Mp3BitratePref = 'variable' | '320' | '256' | '192' | '128' | '96';
export const MP3_BITRATES: readonly Mp3BitratePref[] = ['variable', '320', '256', '192', '128', '96'];

export type AudioCodec = 'opus' | 'aac' | 'mp3' | 'flac' | 'wav';

/** One sound-only file (or, on a site that only streams, one AAC playlist) of the sound track in use. */
export interface AudioSource {
  id: string;
  codec: AudioCodec;
  kbps: number | null;
  /** The file's own extension: webm, m4a, mp3, opus, ogg, flac, wav. */
  ext: string;
  estBytes: number | null;
  /** True only when `estBytes` is the file's real length. */
  sizeExact: boolean;
  part: VideoSitePart;
  stream?: 'hls' | 'dash';
}

/** Sources that sound the same size and quality, shown as one row. */
export interface AudioRung {
  kbps: number | null;
  lossless: boolean;
  sources: AudioSource[];
  /** Set on the top rung of a ladder with two or more rungs. */
  best: boolean;
  /** Set on the bottom rung of a ladder with two or more rungs. */
  smallest: boolean;
}

/** What a pick writes to disk: the file's extension and which engine conversion (if any) makes it. */
export interface AudioSave {
  ext: string;
  extractAudio: boolean;
  audioFormat: 'opus' | 'mp3' | null;
  mp3Bitrate: number | null;
}

/** Cars and old players: shown beside Opus. */
export const OPUS_NOTE = "Some car stereos and older players can't play Opus.";

const FORMAT_NAME: Record<AudioFormatPref, string> = { best: 'Best quality', original: 'Original', opus: 'Opus', m4a: 'M4A', mp3: 'MP3' };

/** Why the format picked in Settings isn't the one used: "No Opus sound here, so M4A is picked." Null when it is used. */
export function fallbackNote(pref: AudioFormatPref, used: AudioFormatPref): string | null {
  if (pref === used || (pref !== 'opus' && pref !== 'm4a')) return null;
  return `No ${FORMAT_NAME[pref]} sound here, so ${FORMAT_NAME[used]} is picked.`;
}

const CODEC_ORDER: readonly AudioCodec[] = ['flac', 'wav', 'opus', 'aac', 'mp3'];
const isLossless = (s: AudioSource): boolean => s.codec === 'flac' || s.codec === 'wav';

function canSave(s: AudioSource, format: AudioFormatPref): boolean {
  if (format === 'opus') return s.codec === 'opus';
  if (format === 'm4a') return s.codec === 'aac';
  return true;
}

/** Within a rung: a plain file before a playlist, then flac, wav, opus, aac, mp3, then the higher bitrate, then an exact size. */
function inRung(a: AudioSource, b: AudioSource): number {
  const stream = Number(Boolean(a.stream)) - Number(Boolean(b.stream));
  if (stream) return stream;
  const codec = CODEC_ORDER.indexOf(a.codec) - CODEC_ORDER.indexOf(b.codec);
  if (codec) return codec;
  const rate = (b.kbps ?? -1) - (a.kbps ?? -1);
  if (rate) return rate;
  return Number(b.sizeExact) - Number(a.sizeExact);
}

/**
 * The rungs for a format, best first. Lossless files (FLAC, WAV) are one rung on top. The rest are walked from the
 * highest bitrate down: a file joins the current rung when it is within 8 kbps or 10% of the rung's first file, so
 * Opus 128 and AAC 128 are one row. Files with no bitrate share one rung at the end.
 */
export function audioLadder(sources: readonly AudioSource[], format: AudioFormatPref): AudioRung[] {
  const kept = sources.filter((s) => canSave(s, format));
  const rungs: AudioRung[] = [];
  const lossless = kept.filter(isLossless);
  if (lossless.length > 0) {
    const rates = lossless.map((s) => s.kbps).filter((k): k is number => k !== null);
    rungs.push({ kbps: rates.length > 0 ? Math.max(...rates) : null, lossless: true, sources: [...lossless].sort(inRung), best: false, smallest: false });
  }
  const lossy = kept.filter((s) => !isLossless(s));
  const known = lossy.filter((s) => s.kbps !== null).sort((a, b) => (b.kbps as number) - (a.kbps as number));
  let current: AudioRung | null = null;
  for (const s of known) {
    const k = s.kbps as number;
    if (current && (current.kbps as number) - k <= Math.max(8, Math.round((current.kbps as number) * 0.1))) {
      current.sources.push(s);
    } else {
      current = { kbps: k, lossless: false, sources: [s], best: false, smallest: false };
      rungs.push(current);
    }
  }
  const unknown = lossy.filter((s) => s.kbps === null);
  if (unknown.length > 0) rungs.push({ kbps: null, lossless: false, sources: unknown, best: false, smallest: false });
  for (const r of rungs) r.sources.sort(inRung);
  if (rungs.length >= 2) {
    rungs[0].best = true;
    rungs[rungs.length - 1].smallest = true;
  }
  return rungs;
}

/** The formats the sound can be saved as: Best quality, Original and MP3 always, Opus and M4A when the page has that codec. Empty with no sources. */
export function formatsOffered(sources: readonly AudioSource[]): AudioFormatPref[] {
  if (sources.length === 0) return [];
  const out: AudioFormatPref[] = ['best', 'original'];
  if (sources.some((s) => s.codec === 'opus')) out.push('opus');
  if (sources.some((s) => s.codec === 'aac')) out.push('m4a');
  out.push('mp3');
  return out;
}

/** The format used for a setting: itself when the page offers it (Best quality always is), else the nearest that plays (Opus, then M4A, then MP3). */
export function effectiveFormat(pref: AudioFormatPref, sources: readonly AudioSource[]): AudioFormatPref {
  if (sources.length === 0) return pref === 'mp3' ? 'mp3' : 'm4a';
  const offered = formatsOffered(sources);
  if (offered.includes(pref)) return pref;
  if (pref === 'opus') return offered.includes('m4a') ? 'm4a' : 'original';
  if (pref === 'm4a') return 'mp3';
  return pref;
}

/** The rung a quality setting takes: Best the top, Smallest the bottom, a cap the highest rung at or under it (else the bottom). A cap never takes lossless. */
export function pickRung(ladder: readonly AudioRung[], quality: AudioQualityPref): AudioRung | null {
  if (ladder.length === 0) return null;
  if (quality === 'best') return ladder[0];
  if (quality === 'smallest') return ladder[ladder.length - 1];
  const cap = Number(quality);
  return ladder.find((r) => !r.lossless && r.kbps !== null && r.kbps <= cap) ?? ladder[ladder.length - 1];
}

/**
 * The file a rung saves: its first source (the ladder was already cut to the format). A rung built without sources
 * (the sound taken out of a combined video has no ladder) has none, so callers must handle undefined.
 */
export function sourceFor(rung: AudioRung): AudioSource | undefined {
  return rung.sources[0];
}

/** The MP3 bitrate in kbps; 0 means variable (LAME quality 2). */
export function mp3Kbps(p: Mp3BitratePref): number {
  return p === 'variable' ? 0 : Number(p);
}

/**
 * The format a source is actually saved as: for Best quality, its natural form (Opus becomes an Opus file, AAC an M4A,
 * and MP3, FLAC and WAV are kept as they are); every other format is itself.
 */
export function resolvedFormat(source: AudioSource, format: AudioFormatPref): AudioFormatPref {
  if (format !== 'best') return format;
  return source.codec === 'opus' ? 'opus' : source.codec === 'aac' ? 'm4a' : 'original';
}

/** What a pick writes: see the table in handbook/engine-boundary.md. */
export function audioSaveOf(source: AudioSource, pref: AudioFormatPref, mp3: Mp3BitratePref): AudioSave {
  const format = resolvedFormat(source, pref);
  if (format === 'mp3') return { ext: 'mp3', extractAudio: false, audioFormat: 'mp3', mp3Bitrate: mp3Kbps(mp3) };
  if (format === 'opus' && source.codec === 'opus') return { ext: 'opus', extractAudio: false, audioFormat: 'opus', mp3Bitrate: null };
  // A playlist is copied into an .m4a as it is, so only the extension is known; a plain file keeps its own.
  if (source.stream) return { ext: 'm4a', extractAudio: true, audioFormat: null, mp3Bitrate: null };
  return { ext: format === 'm4a' ? 'm4a' : source.ext, extractAudio: false, audioFormat: null, mp3Bitrate: null };
}

/** Roughly what the MP3 weighs: its bitrate times the length. Variable averages about 190 kbps, never more than the source. */
function mp3Bytes(rung: AudioRung, mp3: Mp3BitratePref, durationSec: number | null): number | null {
  const fixed = mp3Kbps(mp3);
  const kbps = fixed > 0 ? fixed : Math.min(190, sourceFor(rung)?.kbps ?? rung.kbps ?? 190);
  return durationSec ? Math.round((kbps * 1000 * durationSec) / 8) : null;
}

/** The size a rung's pick writes. Exact only for a plain file whose site stated the length; an MP3 is always an estimate. */
export function rungEstimate(rung: AudioRung, format: AudioFormatPref, mp3: Mp3BitratePref, durationSec: number | null): { bytes: number | null; exact: boolean } {
  if (format === 'mp3') return { bytes: mp3Bytes(rung, mp3, durationSec), exact: false };
  const s = sourceFor(rung);
  if (!s) return { bytes: null, exact: false };
  return { bytes: s.estBytes, exact: s.estBytes !== null && s.sizeExact };
}

/** "160 kbps · Best · 4.1 MB", "Lossless (FLAC) · 31 MB", "Audio · 3 MB" when the bitrate is unknown, and "—" for an unknown size. */
export function rungLabel(rung: AudioRung, format: AudioFormatPref, mp3: Mp3BitratePref, durationSec: number | null): string {
  const head = rung.lossless ? `Lossless (${sourceFor(rung)?.codec === 'wav' ? 'WAV' : 'FLAC'})` : rung.kbps !== null ? `${rung.kbps} kbps` : 'Audio';
  const est = rungEstimate(rung, format, mp3, durationSec);
  const parts = [head];
  if (rung.best) parts.push('Best');
  if (rung.smallest) parts.push('Smallest');
  parts.push(est.bytes ? sizeLabel(est.bytes, est.exact) : '—');
  return parts.join(' · ');
}

/** The source's kbps when a fixed MP3 bitrate is above it (a bigger file, not a better one); null when the note doesn't apply. */
export function mp3AboveSource(rung: AudioRung, mp3: Mp3BitratePref): number | null {
  const fixed = mp3Kbps(mp3);
  return fixed > 0 && !rung.lossless && rung.kbps !== null && fixed > rung.kbps ? rung.kbps : null;
}

/** The note under the MP3 bitrate chips. */
export function mp3AboveSourceNote(kbps: number): string {
  return `Higher than the source (${kbps} kbps): bigger, not better`;
}

/** The Audio only row for a picked source: the sound's own part, extension, size and playlist kind, and `extractAudio` when a playlist is copied out. */
export function audioOptionFor(info: VideoSiteInfo, source: AudioSource, save: AudioSave, label: string): VideoSiteOption {
  void info;
  return {
    id: `audio-${source.id}`,
    label,
    height: null,
    audioOnly: true,
    ...(save.extractAudio ? { extractAudio: true } : {}),
    ext: save.ext,
    estBytes: source.estBytes,
    sizeExact: source.sizeExact,
    video: source.part,
    audio: null,
    ...(source.stream ? { stream: source.stream } : {}),
  };
}

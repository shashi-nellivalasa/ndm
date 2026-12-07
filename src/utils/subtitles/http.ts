import { maglevBridge } from '../../engine/tauriBridge.ts';
import { ProviderError, USER_AGENT, httpText } from '../search/http.ts';
import { isCloudflareChallenge } from '../search/challenge.ts';
import { archiveKind, decodeSubtitleText, decodeUtf8Strict, detectFormat, hasSubtitleCues } from './payload.ts';
import type { SubFormat, SubtitlePayload } from './types.ts';

export const UNSUPPORTED_TYPE = "This subtitle's file type isn't supported";

export interface BytesOptions {
  signal: AbortSignal;
  accept?: string;
  method?: 'GET' | 'POST';
  body?: string;
  contentType?: string;
  referer?: string;
  headers?: Record<string, string>;
  maxBytes?: number;
  okStatuses?: number[];
}

export interface BytesResult {
  status: number;
  bytes: Uint8Array;
  contentType: string;
}

const DEFAULT_MAX = 32 * 1024 * 1024;
const BOT_CHECK = /cloudflare|cf-chl|challenge-platform|just a moment|captcha|ddos-guard|checking your browser/i;

export function latin1(b: Uint8Array, max = 4096): string {
  let s = '';
  const n = Math.min(b.length, max);
  for (let i = 0; i < n; i++) s += String.fromCharCode(b[i]);
  return s;
}

export function yieldToEvents(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

export function textOf(bytes: Uint8Array): string {
  const utf8 = decodeUtf8Strict(bytes);
  if (utf8 !== null) return utf8.replace(/^﻿/, '');
  let out = '';
  for (let i = 0; i < bytes.length; i += 8192) out += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return out;
}

function decodeBase64(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export async function httpBytes(url: string, opts: BytesOptions): Promise<BytesResult> {
  if (opts.signal.aborted) throw new ProviderError('cancelled', 'Cancelled');
  const headers: Record<string, string> = { ...opts.headers, 'User-Agent': USER_AGENT, Accept: opts.accept ?? '*/*' };
  if (opts.contentType) headers['Content-Type'] = opts.contentType;
  if (opts.referer) headers.Referer = opts.referer;
  const max = opts.maxBytes ?? DEFAULT_MAX;

  const res = await maglevBridge.httpFetch({
    url,
    method: opts.method ?? 'GET',
    headers,
    body: opts.body,
    binary: true,
    timeoutMs: 30_000,
  });

  if (opts.signal.aborted) throw new ProviderError('cancelled', 'Cancelled');
  if (res.status === 0 || !res.bodyBase64) {
    throw new ProviderError('network', res.error || 'Network error');
  }
  const bytes = decodeBase64(res.bodyBase64);
  const contentType = res.headers['content-type'] ?? '';
  if (opts.okStatuses?.includes(res.status)) return { status: res.status, bytes, contentType };
  if (res.status === 429) throw new ProviderError('http', 'Too many requests', 429);
  if (res.status === 403 || res.status === 503) {
    const head = latin1(bytes);
    const html = /html/i.test(contentType) || /^\s*<(!doctype|html)/i.test(head);
    if (isCloudflareChallenge(res.status, new Headers(res.headers), head) || (html && BOT_CHECK.test(head))) {
      throw new ProviderError('challenge', 'Needs a quick check', res.status);
    }
    if (res.status === 403) throw new ProviderError('blocked', 'Blocked by a bot check', 403);
  }
  if (res.status === 502 || res.status === 503 || res.status === 504) {
    throw new ProviderError('http', res.status === 503 ? 'Down for maintenance' : 'Not answering right now', res.status);
  }
  if (res.status < 200 || res.status >= 300) throw new ProviderError('http', `HTTP ${res.status}`, res.status);
  if (bytes.length > max) throw new ProviderError('parse', 'The file is too large');
  return { status: res.status, bytes, contentType };
}

export async function httpPageBytes(url: string, opts: BytesOptions): Promise<string> {
  return textOf((await httpBytes(url, opts)).bytes);
}

export interface PageOptions {
  signal: AbortSignal;
  referer?: string;
  form?: Record<string, string>;
}

function formBody(form: Record<string, string>): string {
  return Object.keys(form)
    .map((k) => `${encodeURIComponent(k)}=${encodeURIComponent(form[k])}`)
    .join('&');
}

export async function httpPage(url: string, o: PageOptions): Promise<string> {
  const headers: Record<string, string> = {};
  if (o.referer) headers.Referer = o.referer;
  return httpText(url, {
    signal: o.signal,
    accept: 'text/html',
    headers,
    ...(o.form ? { method: 'POST' as const, body: formBody(o.form), contentType: 'application/x-www-form-urlencoded' } : {}),
  });
}

export async function httpPageLoose(url: string, o: PageOptions): Promise<string> {
  const res = await httpBytes(url, {
    signal: o.signal,
    accept: 'text/html',
    referer: o.referer,
    okStatuses: [500],
    ...(o.form ? { method: 'POST' as const, body: formBody(o.form), contentType: 'application/x-www-form-urlencoded' } : {}),
  });
  const text = textOf(res.bytes);
  if (res.status === 500 && !/<(html|body|table)/i.test(text)) throw new ProviderError('http', 'HTTP 500', 500);
  return text;
}

export interface PayloadOptions {
  language?: string;
  nameHint?: string;
  requireCues?: boolean;
}

export function formatFromName(name: string): SubFormat | undefined {
  const m = /\.(srt|ass|ssa|vtt)$/i.exec(name.trim());
  return m ? (m[1].toLowerCase() as SubFormat) : undefined;
}

export function sniffFormat(bytes: Uint8Array, language?: string): SubFormat {
  const r = decodeSubtitleText(bytes, language);
  if (r.ok) return detectFormat(r.text);
  return detectFormat(latin1(bytes, 2048));
}

export function toPayload(bytes: Uint8Array, options: PayloadOptions | string = {}): SubtitlePayload {
  const opts: PayloadOptions = typeof options === 'string' ? { language: options } : options;
  const kind = archiveKind(bytes);
  if (kind === 'zip') return { kind: 'zip', bytes };
  if (kind === 'rar' || kind === '7z') throw new ProviderError('parse', UNSUPPORTED_TYPE);
  if (bytes.length === 0) throw new ProviderError('parse', 'The source sent an empty file');
  const r = decodeSubtitleText(bytes, opts.language);
  const text = r.ok ? r.text : latin1(bytes);
  if (/^\s*<(!doctype|html|\?xml|head|body)/i.test(text)) {
    throw new ProviderError('parse', 'The source sent a web page instead of a subtitle');
  }
  if (opts.requireCues !== false && !hasSubtitleCues(text)) {
    throw new ProviderError('parse', 'The source has no file for this subtitle right now');
  }
  const format =
    (opts.nameHint ? formatFromName(opts.nameHint) : undefined) ??
    (r.ok ? detectFormat(r.text) : detectFormat(latin1(bytes, 2048)));
  return { kind: 'text', bytes, format };
}

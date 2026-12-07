import { maglevBridge } from '../../engine/tauriBridge.ts';
import { hostOf, isCloudflareChallenge } from './challenge.ts';
import { clearanceFor, dropClearance } from './clearance.ts';
import { decodeWindows1251, isWindows1251 } from './charset.ts';

export const APP_VERSION = '1.4.0';
export const USER_AGENT = `Maglev/${APP_VERSION} (Desktop; Tauri)`;

export type ProviderErrorKind = 'network' | 'http' | 'blocked' | 'challenge' | 'parse' | 'timeout' | 'cancelled';

export class ProviderError extends Error {
  kind: ProviderErrorKind;
  status?: number;
  retryable: boolean;
  constructor(kind: ProviderErrorKind, message: string, status?: number) {
    super(message);
    this.name = 'ProviderError';
    this.kind = kind;
    this.status = status;
    this.retryable = kind === 'network' || (kind === 'http' && (status ?? 0) >= 500);
  }
}

export interface HttpOptions {
  signal: AbortSignal;
  accept: string;
  method?: 'GET' | 'POST';
  body?: string;
  contentType?: string;
  headers?: Record<string, string>;
}

const BOT_CHECK_MARKERS =
  /ddos-guard|ddos guard|cloudflare|cf-chl|challenge-platform|just a moment|checking your browser|captcha|attention required|enable javascript and cookies|sucuri|verify you are human/i;

function decodeBase64Bytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export async function httpText(url: string, opts: HttpOptions): Promise<string> {
  if (opts.signal.aborted) throw new ProviderError('cancelled', 'Cancelled');
  const cleared = clearanceFor(url);
  const headers: Record<string, string> = {
    ...opts.headers,
    'User-Agent': cleared?.userAgent ?? USER_AGENT,
    Accept: opts.accept,
  };
  if (opts.contentType) headers['Content-Type'] = opts.contentType;

  const res = await maglevBridge.httpFetch({
    url,
    method: opts.method ?? 'GET',
    headers,
    body: opts.body,
    binary: true,
    timeoutMs: 25_000,
  });

  if (opts.signal.aborted) throw new ProviderError('cancelled', 'Cancelled');
  if (res.status === 0 || !res.bodyBase64) {
    throw new ProviderError('network', res.error || 'Network error');
  }

  const rawBytes = decodeBase64Bytes(res.bodyBase64);
  const type = res.headers['content-type'] ?? '';
  const text = isWindows1251(type) ? decodeWindows1251(rawBytes) : new TextDecoder('utf-8', { fatal: false }).decode(rawBytes);

  const hdrs = new Headers(res.headers);
  if (isCloudflareChallenge(res.status, hdrs, text)) {
    if (cleared) dropClearance(hostOf(url));
    throw new ProviderError('challenge', 'Needs a quick check', res.status);
  }
  const isHtml = /html/i.test(type) || /^\s*<(!doctype|html)/i.test(text);
  if (res.status === 403 || (res.status === 503 && isHtml && BOT_CHECK_MARKERS.test(text))) {
    if (isHtml) throw new ProviderError('blocked', 'Blocked by a bot check', res.status);
  }
  if (res.status === 502 || res.status === 503 || res.status === 504) {
    throw new ProviderError('http', res.status === 503 ? 'Down for maintenance' : 'Not answering right now', res.status);
  }
  if (res.status < 200 || res.status >= 300) throw new ProviderError('http', `HTTP ${res.status}`, res.status);
  return text;
}

export function parseJson(body: string): any {
  try {
    return JSON.parse(body);
  } catch {
    if (/^\s*<(!doctype|html)/i.test(body)) throw new ProviderError('blocked', 'Blocked by a bot check');
    throw new ProviderError('parse', 'Unexpected response');
  }
}

export function joinUrl(base: string, path: string): string {
  return base.replace(/\/+$/, '') + path;
}

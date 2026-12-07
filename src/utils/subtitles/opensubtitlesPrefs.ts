/**
 * OpenSubtitles prefs & secure credentials store.
 * Pure TypeScript (no React or Expo imports) so Node tests run it directly with injected KV + SecretStore.
 * Secrets (API key and optional Bearer token) live only in SecretStore; passwords are never stored.
 */
import {
  INITIAL_OPENSUBTITLES_STATE,
  effectiveAllowance,
  effectiveTokenState,
  reduceOpenSubtitles,
  type OpenSubtitlesAllowanceState,
  type OpenSubtitlesEvent,
  type OpenSubtitlesKeyState,
  type OpenSubtitlesState,
  type OpenSubtitlesTokenState,
} from './opensubtitlesMachine.ts';

export interface KeyValueStore {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export interface SecretStore {
  get(name: string): Promise<string | null>;
  set(name: string, value: string): Promise<void>;
  remove(name: string): Promise<void>;
}

export interface OpenSubtitlesPrefs extends OpenSubtitlesState {
  /** Key exists in SecretStore (`opensubtitles.apiKey`). Never the raw secret value. */
  hasKey: boolean;
  /** Whether automatic subtitle searches for new videos may spend OpenSubtitles downloads. Off by default. */
  useForAuto: boolean;
}

export const OPENSUBTITLES_KV_KEY = 'opensubtitles.prefs';
export const OPENSUBTITLES_API_KEY_SECRET = 'opensubtitles.apiKey';
export const OPENSUBTITLES_TOKEN_SECRET = 'opensubtitles.token';

export const DEFAULT_OPENSUBTITLES_PREFS: OpenSubtitlesPrefs = {
  ...INITIAL_OPENSUBTITLES_STATE,
  hasKey: false,
  useForAuto: false,
};

function cleanState(raw: unknown): OpenSubtitlesPrefs {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return { ...DEFAULT_OPENSUBTITLES_PREFS };
  const o = raw as Record<string, unknown>;
  const keyState: OpenSubtitlesKeyState =
    o.keyState === 'checking' || o.keyState === 'working' || o.keyState === 'rejected' ? o.keyState : 'none';
  const tokenState: OpenSubtitlesTokenState =
    o.tokenState === 'valid' || o.tokenState === 'expired' ? o.tokenState : 'none';
  const allowance: OpenSubtitlesAllowanceState =
    o.allowance === 'left' || o.allowance === 'exhausted' ? o.allowance : 'unknown';
  return {
    keyState,
    tokenState: keyState === 'working' ? tokenState : 'none',
    tokenExpiresAt: typeof o.tokenExpiresAt === 'number' && Number.isFinite(o.tokenExpiresAt) ? o.tokenExpiresAt : null,
    allowance: keyState === 'working' ? allowance : 'unknown',
    remaining: typeof o.remaining === 'number' && Number.isFinite(o.remaining) ? o.remaining : null,
    limit: typeof o.limit === 'number' && Number.isFinite(o.limit) ? o.limit : null,
    resetAt: typeof o.resetAt === 'number' && Number.isFinite(o.resetAt) ? o.resetAt : null,
    username: typeof o.username === 'string' && o.username ? o.username : null,
    userLevel: typeof o.userLevel === 'string' && o.userLevel ? o.userLevel : null,
    baseUrl: typeof o.baseUrl === 'string' && o.baseUrl ? o.baseUrl : null,
    lastError: typeof o.lastError === 'string' && o.lastError ? o.lastError : null,
    hasKey: o.hasKey === true && keyState !== 'none',
    useForAuto: o.useForAuto === true,
  };
}

/** Local clock time `HH:MM` (24 h) for quota reset messages. */
export function formatResetClock(resetAt: number | null | undefined): string {
  if (typeof resetAt !== 'number' || !Number.isFinite(resetAt)) return 'later';
  const d = new Date(resetAt);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${hh}:${mm}`;
}

export type OpenSubtitlesStatusTone = 'normal' | 'warning' | 'danger';

export interface OpenSubtitlesStatusSummary {
  configured: boolean;
  title: string;
  line: string;
  tone: OpenSubtitlesStatusTone;
}

/** Status line shown on Settings > Subtitles and inside Settings > Subtitles > Sources. */
export function openSubtitlesStatus(
  prefs: Pick<OpenSubtitlesPrefs, 'hasKey' | 'keyState' | 'allowance' | 'remaining' | 'limit' | 'resetAt'>,
  sourceEnabled: boolean,
  now: number,
): OpenSubtitlesStatusSummary {
  if (!prefs.hasKey || prefs.keyState === 'none') {
    return {
      configured: false,
      title: 'Add OpenSubtitles',
      line: 'Needs a free API key',
      tone: 'normal',
    };
  }
  if (prefs.keyState === 'checking') {
    return { configured: true, title: 'OpenSubtitles', line: 'Checking API key…', tone: 'normal' };
  }
  if (prefs.keyState === 'rejected') {
    return { configured: true, title: 'OpenSubtitles', line: 'Key rejected · Tap to fix', tone: 'danger' };
  }
  if (!sourceEnabled) {
    return { configured: true, title: 'OpenSubtitles', line: 'Turned off', tone: 'normal' };
  }
  const q = effectiveAllowance(prefs, now);
  if (q.state === 'exhausted') {
    return {
      configured: true,
      title: 'OpenSubtitles',
      line: `Out of downloads until ${formatResetClock(q.resetAt)}`,
      tone: 'warning',
    };
  }
  if (q.remaining !== null && q.limit !== null) {
    return {
      configured: true,
      title: 'OpenSubtitles',
      line: `Connected · ${q.remaining} of ${q.limit} left today`,
      tone: 'normal',
    };
  }
  return { configured: true, title: 'OpenSubtitles', line: 'Connected', tone: 'normal' };
}

export function createOpenSubtitlesPrefsStore(kv: KeyValueStore, secrets: SecretStore) {
  let state: OpenSubtitlesPrefs = (() => {
    try {
      const raw = kv.getItem(OPENSUBTITLES_KV_KEY);
      return raw ? cleanState(JSON.parse(raw)) : { ...DEFAULT_OPENSUBTITLES_PREFS };
    } catch {
      return { ...DEFAULT_OPENSUBTITLES_PREFS };
    }
  })();

  const listeners = new Set<() => void>();
  const persist = () => {
    try {
      kv.setItem(OPENSUBTITLES_KV_KEY, JSON.stringify(state));
    } catch {
      // keep in memory if kv is unavailable
    }
  };
  const emit = () => listeners.forEach((fn) => fn());

  const apply = (event: OpenSubtitlesEvent) => {
    const next = reduceOpenSubtitles(state, event);
    state = {
      ...next,
      hasKey: next.keyState === 'working' || next.keyState === 'rejected',
      useForAuto: next.keyState === 'none' ? false : state.useForAuto,
    };
    persist();
    emit();
  };

  return {
    get: (): OpenSubtitlesPrefs => state,
    subscribe: (fn: () => void): (() => void) => {
      listeners.add(fn);
      return () => {
        listeners.delete(fn);
      };
    },
    setUseForAuto: (useForAuto: boolean) => {
      state = { ...state, useForAuto };
      persist();
      emit();
    },
    /** Reconciles KV flags with SecureStore (e.g. after a restore without keys). */
    load: async (): Promise<OpenSubtitlesPrefs> => {
      const apiKey = await secrets.get(OPENSUBTITLES_API_KEY_SECRET).catch(() => null);
      if (!apiKey) {
        if (state.hasKey || state.keyState !== 'none') {
          state = { ...DEFAULT_OPENSUBTITLES_PREFS };
          persist();
          emit();
        }
        return state;
      }
      const token = await secrets.get(OPENSUBTITLES_TOKEN_SECRET).catch(() => null);
      const tokenState = effectiveTokenState(state, Date.now());
      if (!token && state.tokenState !== 'none') {
        state = { ...state, tokenState: 'none', tokenExpiresAt: null, hasKey: true };
        persist();
        emit();
      } else if (tokenState === 'expired' && state.tokenState === 'valid') {
        apply({ type: 'TOKEN_EXPIRED' });
      } else if (!state.hasKey) {
        state = { ...state, hasKey: true };
        persist();
        emit();
      }
      return state;
    },
    getApiKey: async (): Promise<string | null> => {
      return secrets.get(OPENSUBTITLES_API_KEY_SECRET).catch(() => null);
    },
    getToken: async (now = Date.now()): Promise<string | null> => {
      if (effectiveTokenState(state, now) !== 'valid') return null;
      return secrets.get(OPENSUBTITLES_TOKEN_SECRET).catch(() => null);
    },
    saveTestedKey: async (
      apiKey: string,
      info: { remaining?: number | null; limit?: number | null; resetAt?: number | null } = {},
    ): Promise<boolean> => {
      try {
        await secrets.set(OPENSUBTITLES_API_KEY_SECRET, apiKey.trim());
      } catch {
        return false;
      }
      await secrets.remove(OPENSUBTITLES_TOKEN_SECRET).catch(() => {});
      apply({ type: 'KEY_CHECK_START' });
      apply({ type: 'KEY_CHECK_PASS', remaining: info.remaining, limit: info.limit ?? 5, resetAt: info.resetAt });
      return true;
    },
    recordRecheck: (info: { remaining?: number | null; limit?: number | null; resetAt?: number | null } = {}): void => {
      apply({ type: 'KEY_RECHECK_PASS', remaining: info.remaining, limit: info.limit, resetAt: info.resetAt });
    },
    saveLogin: async (
      token: string,
      info: {
        username: string;
        expiresAt: number | null;
        baseUrl: string | null;
        limit: number | null;
        remaining?: number | null;
        resetAt?: number | null;
        userLevel: string | null;
      },
    ): Promise<boolean> => {
      try {
        await secrets.set(OPENSUBTITLES_TOKEN_SECRET, token);
      } catch {
        return false;
      }
      apply({ type: 'LOGIN_OK', ...info });
      return true;
    },
    markRejected: async (error?: string): Promise<void> => {
      await secrets.remove(OPENSUBTITLES_TOKEN_SECRET).catch(() => {});
      apply({ type: 'KEY_REVOKED_AT_RUNTIME', error });
    },
    markTokenExpired: async (): Promise<void> => {
      await secrets.remove(OPENSUBTITLES_TOKEN_SECRET).catch(() => {});
      apply({ type: 'TOKEN_EXPIRED' });
    },
    clearLogin: async (): Promise<void> => {
      await secrets.remove(OPENSUBTITLES_TOKEN_SECRET).catch(() => {});
      apply({ type: 'LOGOUT' });
    },
    recordQuota: (remaining: number | null, limit?: number | null, resetAt?: number | null, now = Date.now()): void => {
      apply({ type: 'QUOTA_UPDATED', remaining, limit, resetAt, now });
    },
    markExhausted: (resetAt: number | null, now = Date.now()): void => {
      apply({ type: 'QUOTA_EXHAUSTED', resetAt, now });
    },
    refreshReset: (now = Date.now()): void => {
      apply({ type: 'QUOTA_RESET_ELAPSED', now });
    },
    removeAll: async (): Promise<void> => {
      await Promise.all([
        secrets.remove(OPENSUBTITLES_API_KEY_SECRET).catch(() => {}),
        secrets.remove(OPENSUBTITLES_TOKEN_SECRET).catch(() => {}),
      ]);
      apply({ type: 'REMOVE_KEY' });
    },
  };
}

export type OpenSubtitlesPrefsStore = ReturnType<typeof createOpenSubtitlesPrefsStore>;

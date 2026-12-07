/**
 * Pure state machine and invariant guards for OpenSubtitles.com, matching specs/opensubtitles/OpenSubtitles.tla 1:1.
 * Zero React or Expo imports so Node tests run it directly.
 */

export type OpenSubtitlesKeyState = 'none' | 'checking' | 'working' | 'rejected';
export type OpenSubtitlesTokenState = 'none' | 'valid' | 'expired';
export type OpenSubtitlesAllowanceState = 'unknown' | 'left' | 'exhausted';

export interface OpenSubtitlesState {
  keyState: OpenSubtitlesKeyState;
  tokenState: OpenSubtitlesTokenState;
  tokenExpiresAt: number | null;
  allowance: OpenSubtitlesAllowanceState;
  remaining: number | null;
  limit: number | null;
  resetAt: number | null;
  username: string | null;
  userLevel: string | null;
  baseUrl: string | null;
  lastError: string | null;
}

export const INITIAL_OPENSUBTITLES_STATE: OpenSubtitlesState = {
  keyState: 'none',
  tokenState: 'none',
  tokenExpiresAt: null,
  allowance: 'unknown',
  remaining: null,
  limit: null,
  resetAt: null,
  username: null,
  userLevel: null,
  baseUrl: null,
  lastError: null,
};

export type OpenSubtitlesEvent =
  | { type: 'KEY_CHECK_START' }
  | { type: 'KEY_CHECK_PASS'; remaining?: number | null; limit?: number | null; resetAt?: number | null }
  | { type: 'KEY_RECHECK_PASS'; remaining?: number | null; limit?: number | null; resetAt?: number | null }
  | { type: 'KEY_CHECK_REJECT'; error?: string }
  | { type: 'KEY_CHECK_NET_ERROR'; error: string }
  | { type: 'KEY_REVOKED_AT_RUNTIME'; error?: string }
  | {
      type: 'LOGIN_OK';
      username: string;
      expiresAt: number | null;
      baseUrl: string | null;
      limit: number | null;
      remaining?: number | null;
      resetAt?: number | null;
      userLevel: string | null;
    }
  | { type: 'LOGOUT' }
  | { type: 'TOKEN_EXPIRED' }
  | { type: 'QUOTA_UPDATED'; remaining: number | null; limit?: number | null; resetAt?: number | null; now: number }
  | { type: 'QUOTA_EXHAUSTED'; resetAt: number | null; now: number }
  | { type: 'QUOTA_RESET_ELAPSED'; now: number }
  | { type: 'REMOVE_KEY' };

/** Effective allowance status at `now`, respecting expired `resetAt` boundaries. */
export function effectiveAllowance(
  s: Pick<OpenSubtitlesState, 'keyState' | 'allowance' | 'remaining' | 'limit' | 'resetAt'>,
  now: number,
): { state: OpenSubtitlesAllowanceState; remaining: number | null; limit: number | null; resetAt: number | null } {
  if (s.keyState !== 'working') {
    return { state: 'unknown', remaining: null, limit: null, resetAt: null };
  }
  if (s.allowance === 'exhausted') {
    if (s.resetAt !== null && now >= s.resetAt) {
      return { state: 'left', remaining: s.limit, limit: s.limit, resetAt: null };
    }
    return { state: 'exhausted', remaining: 0, limit: s.limit, resetAt: s.resetAt };
  }
  if (s.remaining !== null && s.remaining <= 0) {
    if (s.resetAt !== null && now >= s.resetAt) {
      return { state: 'left', remaining: s.limit, limit: s.limit, resetAt: null };
    }
    return { state: 'exhausted', remaining: 0, limit: s.limit, resetAt: s.resetAt };
  }
  return { state: s.allowance, remaining: s.remaining, limit: s.limit, resetAt: s.resetAt };
}

/** True while daily downloads are known to be used up and reset hasn't arrived yet. */
export function isQuotaExhausted(
  s: Pick<OpenSubtitlesState, 'keyState' | 'allowance' | 'remaining' | 'limit' | 'resetAt'>,
  now: number,
): boolean {
  return effectiveAllowance(s, now).state === 'exhausted';
}

/** Effective token status at `now`. A rejected/removed key never keeps a valid token. */
export function effectiveTokenState(s: Pick<OpenSubtitlesState, 'keyState' | 'tokenState' | 'tokenExpiresAt'>, now: number): OpenSubtitlesTokenState {
  if (s.keyState !== 'working') return 'none';
  if (s.tokenState !== 'valid') return s.tokenState;
  if (s.tokenExpiresAt !== null && now >= s.tokenExpiresAt) return 'expired';
  return 'valid';
}

/** Spec invariant `NoRequestWithoutKeyAndConsent`: never search OpenSubtitles without consent + working key + enabled source. */
export function canSearchOpenSubtitles(
  s: Pick<OpenSubtitlesState, 'keyState'>,
  opts: { consentAccepted: boolean; sourceEnabled: boolean },
): boolean {
  return opts.consentAccepted && opts.sourceEnabled && s.keyState === 'working';
}

/** Spec invariant `NoDownloadWhenExhausted` & `NoRequestWithoutKeyAndConsent`. */
export function canDownloadOpenSubtitles(
  s: Pick<OpenSubtitlesState, 'keyState' | 'allowance' | 'remaining' | 'limit' | 'resetAt'>,
  opts: { consentAccepted: boolean; sourceEnabled: boolean; now: number },
): boolean {
  if (!opts.consentAccepted || !opts.sourceEnabled || s.keyState !== 'working') return false;
  return !isQuotaExhausted(s, opts.now);
}

/** Spec invariant `NoHashOnTypedOrIncomplete`: strips moviehash unless the local file is complete and not typed. */
export function sanitizeQueryHash(hash: string | undefined, opts: { complete: boolean; typed: boolean }): string | undefined {
  if (opts.typed || !opts.complete) return undefined;
  return hash;
}

export function reduceOpenSubtitles(state: OpenSubtitlesState, event: OpenSubtitlesEvent): OpenSubtitlesState {
  switch (event.type) {
    case 'KEY_CHECK_START':
      // Matches `StartKeyCheck`: replacing a key clears any previous account login and quota state.
      return {
        ...state,
        keyState: 'checking',
        tokenState: 'none',
        tokenExpiresAt: null,
        username: null,
        userLevel: null,
        baseUrl: null,
        allowance: 'unknown',
        remaining: null,
        resetAt: null,
        lastError: null,
      };

    case 'KEY_CHECK_PASS': {
      const rem = event.remaining !== undefined ? event.remaining : null;
      const lim = event.limit ?? state.limit;
      const exhausted = rem !== null && rem <= 0;
      return {
        ...state,
        keyState: 'working',
        allowance: exhausted ? 'exhausted' : rem !== null ? 'left' : 'unknown',
        remaining: exhausted ? 0 : rem,
        limit: lim,
        resetAt: event.resetAt ?? null,
        lastError: null,
      };
    }

    case 'KEY_RECHECK_PASS': {
      const lim = event.limit ?? state.limit;
      if (event.remaining !== undefined && event.remaining !== null) {
        const exhausted = event.remaining <= 0;
        return {
          ...state,
          keyState: 'working',
          allowance: exhausted ? 'exhausted' : 'left',
          remaining: exhausted ? 0 : event.remaining,
          limit: lim,
          // Keep an existing known reset time when an exhausted recheck does not supply a new one.
          resetAt: exhausted ? (event.resetAt ?? state.resetAt) : (event.resetAt ?? null),
          lastError: null,
        };
      }
      return {
        ...state,
        keyState: 'working',
        limit: lim,
        resetAt: event.resetAt ?? state.resetAt,
        lastError: null,
      };
    }

    case 'KEY_CHECK_REJECT':
    case 'KEY_REVOKED_AT_RUNTIME':
      // Invariant `RejectedNotWorking`: a rejected key never remains `working` or holds a valid token.
      return {
        ...state,
        keyState: 'rejected',
        tokenState: 'none',
        tokenExpiresAt: null,
        allowance: 'unknown',
        remaining: null,
        resetAt: null,
        lastError: event.error ?? "OpenSubtitles didn't accept this key.",
      };

    case 'KEY_CHECK_NET_ERROR':
      return {
        ...state,
        keyState: state.keyState === 'checking' ? 'none' : state.keyState,
        lastError: event.error,
      };

    case 'LOGIN_OK': {
      if (state.keyState !== 'working') return state;
      const lim = event.limit ?? state.limit;
      // Never inherit the previous anonymous remaining=0 or reset time after account upgrade.
      const rem = event.remaining !== undefined ? event.remaining : null;
      const exhausted = rem !== null && rem <= 0;
      return {
        ...state,
        tokenState: 'valid',
        tokenExpiresAt: event.expiresAt,
        username: event.username,
        baseUrl: event.baseUrl,
        userLevel: event.userLevel,
        limit: lim,
        remaining: exhausted ? 0 : rem,
        allowance: exhausted ? 'exhausted' : rem !== null ? 'left' : 'unknown',
        resetAt: event.resetAt ?? null,
        lastError: null,
      };
    }

    case 'LOGOUT':
      return {
        ...state,
        tokenState: 'none',
        tokenExpiresAt: null,
        username: null,
        userLevel: null,
        baseUrl: null,
        limit: 5,
        remaining: null,
        allowance: 'unknown',
        resetAt: null,
      };

    case 'TOKEN_EXPIRED':
      return state.tokenState === 'valid' ? { ...state, tokenState: 'expired' } : state;

    case 'QUOTA_UPDATED': {
      const lim = event.limit ?? state.limit;
      if (event.remaining !== null && event.remaining <= 0) {
        return {
          ...state,
          allowance: 'exhausted',
          remaining: 0,
          limit: lim,
          resetAt: event.resetAt ?? state.resetAt ?? event.now + 24 * 60 * 60 * 1000,
        };
      }
      return {
        ...state,
        allowance: event.remaining !== null ? 'left' : state.allowance,
        remaining: event.remaining,
        limit: lim,
        resetAt: event.resetAt ?? null,
      };
    }

    case 'QUOTA_EXHAUSTED':
      return {
        ...state,
        allowance: 'exhausted',
        remaining: 0,
        resetAt: event.resetAt ?? state.resetAt ?? event.now + 24 * 60 * 60 * 1000,
      };

    case 'QUOTA_RESET_ELAPSED':
      if (state.allowance !== 'exhausted') return state;
      if (state.resetAt === null || event.now < state.resetAt) return state;
      return {
        ...state,
        allowance: 'left',
        remaining: state.limit,
        resetAt: null,
      };

    case 'REMOVE_KEY':
      return { ...INITIAL_OPENSUBTITLES_STATE };
  }
}

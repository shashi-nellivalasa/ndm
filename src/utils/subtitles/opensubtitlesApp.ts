import { useEffect, useState } from 'preact/hooks';
import { secretGet, secretRemove, secretSet } from '../../engine/kv.ts';
import { settingsStore } from '../../engine/settingsStore.ts';
import { kvGet, kvSet } from '../prefs/kv.ts';
import { listSubtitleEntries } from '../lists/store.ts';
import { createOpenSubtitlesPrefsStore, type OpenSubtitlesPrefs } from './opensubtitlesPrefs.ts';
import { providerEnabled } from './providers/index.ts';
import { openSubtitlesProvider, registerOpenSubtitlesRuntime, setOpenSubtitlesVersion } from './providers/opensubtitles.ts';

export const openSubtitlesPrefs = createOpenSubtitlesPrefsStore(
  { getItem: kvGet, setItem: kvSet },
  {
    get: (name) => secretGet(name),
    set: (name, value) => secretSet(name, value),
    remove: (name) => secretRemove(name),
  },
);

registerOpenSubtitlesRuntime({
  store: openSubtitlesPrefs,
  hasConsent: () => settingsStore.getSettings().subtitles.privacyAck,
  isSourceEnabled: () => {
    const sub = settingsStore.getSettings().subtitles;
    return sub.enabled && providerEnabled(openSubtitlesProvider, sub, listSubtitleEntries());
  },
});

setOpenSubtitlesVersion('1.4.0');

export function useOpenSubtitlesPrefs(): OpenSubtitlesPrefs {
  const [state, setState] = useState<OpenSubtitlesPrefs>(() => openSubtitlesPrefs.get());
  useEffect(() => openSubtitlesPrefs.subscribe(() => setState(openSubtitlesPrefs.get())), []);
  return state;
}

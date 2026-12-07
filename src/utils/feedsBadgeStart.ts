import { refreshFeedsNewCountFromStorage } from './feeds.ts';

export function startFeedsBadge(): () => void {
  refreshFeedsNewCountFromStorage();
  const onFocus = () => refreshFeedsNewCountFromStorage();
  const onVis = () => {
    if (document.visibilityState === 'visible') refreshFeedsNewCountFromStorage();
  };
  window.addEventListener('focus', onFocus);
  document.addEventListener('visibilitychange', onVis);
  return () => {
    window.removeEventListener('focus', onFocus);
    document.removeEventListener('visibilitychange', onVis);
  };
}

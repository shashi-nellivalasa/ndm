import { useEngine } from '../context/EngineContext.tsx';
import { useTheme } from '../context/ThemeContext.tsx';
import { PixelIcon } from './PixelIcon.tsx';

export function Toast() {
  const { notice, dismissNotice } = useEngine();
  const { colors } = useTheme();
  if (!notice) return null;

  const toneColor =
    notice.tone === 'danger'
      ? colors.danger
      : notice.tone === 'warning'
        ? colors.warning
        : notice.tone === 'success'
          ? colors.success
          : colors.accentText;

  return (
    <div class="toast-bar" role="status" aria-live="polite">
      <PixelIcon
        name={notice.tone === 'danger' || notice.tone === 'warning' ? 'warning' : 'check'}
        size={16}
        color={toneColor}
      />
      <span style={{ flex: 1, fontSize: 13 }}>{notice.text}</span>
      {notice.actionLabel && notice.onAction && (
        <button
          class="btn btn-ghost"
          style={{ minHeight: 28, padding: '0 8px', color: colors.accentText, fontSize: 13 }}
          onClick={() => {
            notice.onAction?.();
            dismissNotice();
          }}
        >
          {notice.actionLabel}
        </button>
      )}
      <button
        class="icon-btn"
        style={{ width: 32, height: 32, border: 'none', background: 'transparent' }}
        onClick={dismissNotice}
        aria-label="Close"
      >
        <PixelIcon name="close" size={16} color={colors.textMuted} />
      </button>
    </div>
  );
}

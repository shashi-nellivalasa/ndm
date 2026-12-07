import {
  MARK_BODY,
  MARK_CYAN,
  MARK_LIME,
  MARK_LINES,
  MARK_RAILS,
  MARK_RATIO,
  MARK_VIEWBOX,
} from '../constants/markPaths.ts';
import { useTheme } from '../context/ThemeContext.tsx';

export function MaglevMark({ height = 28 }: { height?: number }) {
  const { dark, colors } = useTheme();
  const body = dark ? MARK_LIME : colors.text;
  const lines = dark ? MARK_CYAN : colors.textMuted;
  const width = Math.round(height * MARK_RATIO);
  return (
    <svg width={width} height={height} viewBox={MARK_VIEWBOX} style={{ display: 'block', flexShrink: 0 }}>
      <path d={MARK_LINES} fill={lines} />
      <path d={MARK_BODY} fill={body} fill-rule="evenodd" />
      <path d={MARK_RAILS} fill={lines} />
    </svg>
  );
}

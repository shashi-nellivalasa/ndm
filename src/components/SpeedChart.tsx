import { useTheme } from '../context/ThemeContext.tsx';

export function SpeedChart({ down, up }: { down: number[]; up: number[] }) {
  const { colors } = useTheme();
  const w = 320;
  const h = 44;
  const maxVal = Math.max(1024, ...down, ...up);

  const pathFor = (pts: number[]) => {
    if (pts.length === 0) return `M 0 ${h}`;
    const step = w / Math.max(1, pts.length - 1);
    return pts
      .map((v, i) => {
        const x = i * step;
        const y = h - Math.max(2, (v / maxVal) * (h - 4));
        return `${i === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`;
      })
      .join(' ');
  };

  return (
    <svg width="100%" height={h} viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none" style={{ display: 'block' }}>
      <path d={pathFor(up)} fill="none" stroke={colors.upload} stroke-width="1.5" opacity="0.65" />
      <path d={pathFor(down)} fill="none" stroke={colors.download} stroke-width="2" />
    </svg>
  );
}

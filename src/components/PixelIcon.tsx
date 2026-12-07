import { ICON_PATHS, ICON_VIEWBOX } from '../constants/icons.generated.ts';

export type PixelIconName = keyof typeof ICON_PATHS;
export type PixelIconSize = 16 | 20 | 24 | 48;

export interface PixelIconProps {
  name: PixelIconName;
  size?: PixelIconSize;
  color?: string;
  label?: string;
}

export function PixelIcon({ name, size = 24, color = 'currentColor', label }: PixelIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox={`0 0 ${ICON_VIEWBOX} ${ICON_VIEWBOX}`}
      fill="none"
      shape-rendering="crispEdges"
      aria-label={label}
      aria-hidden={!label}
      style={{ flexShrink: 0, display: 'inline-block' }}
    >
      <path d={ICON_PATHS[name]} fill={color} shape-rendering="crispEdges" />
    </svg>
  );
}

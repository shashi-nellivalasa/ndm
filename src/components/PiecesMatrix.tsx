import { useTheme } from '../context/ThemeContext.tsx';

export function PiecesMatrix({ grid }: { grid: number[] }) {
  const { colors } = useTheme();
  const cells = grid.length === 256 ? grid : Array(256).fill(0);

  return (
    <div class="pieces-grid" aria-label="Piece map">
      {cells.map((v, i) => (
        <div
          key={i}
          class="piece-cell"
          style={{
            background: v === 1 ? colors.accent : v === 2 ? colors.download : colors.surfaceRaised,
            opacity: v === 0 ? 0.55 : 1,
          }}
        />
      ))}
    </div>
  );
}

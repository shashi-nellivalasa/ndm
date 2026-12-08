import { createContext, type ComponentChildren } from 'preact';
import { useContext, useEffect, useMemo, useState } from 'preact/hooks';
import {
  buildColors,
  DEFAULT_ACCENT,
  DEFAULT_MODE,
  isDarkMode,
  setActiveFontStyle,
  type AccentName,
  type ThemeColors,
  type ThemeMode,
} from '../constants/theme.ts';
import { type FontStyleName } from '../constants/fontStyles.ts';
import { useSettings } from './SettingsContext.tsx';

interface ThemeContextValue {
  mode: ThemeMode;
  accent: AccentName;
  fontStyle: FontStyleName;
  dark: boolean;
  colors: ThemeColors;
}

const ThemeContext = createContext<ThemeContextValue>({
  mode: DEFAULT_MODE,
  accent: DEFAULT_ACCENT,
  fontStyle: 'clean',
  dark: true,
  colors: buildColors(DEFAULT_MODE, DEFAULT_ACCENT),
});

function resolveAppearance(mode: string | undefined, systemDark: boolean): ThemeMode {
  if (mode === 'oled' || mode === 'dim' || mode === 'light') return mode;
  if (mode === 'system') return systemDark ? 'oled' : 'light';
  return DEFAULT_MODE;
}

function applyCssVars(c: ThemeColors, fontStyle: FontStyleName): void {
  const root = document.documentElement.style;
  root.setProperty('--bg', c.bg);
  root.setProperty('--surface', c.surface);
  root.setProperty('--surface-raised', c.surfaceRaised);
  root.setProperty('--border', c.border);
  root.setProperty('--border-strong', c.borderStrong);
  root.setProperty('--outline', c.outline);
  root.setProperty('--text', c.text);
  root.setProperty('--text-muted', c.textMuted);
  root.setProperty('--text-faint', c.textFaint);
  root.setProperty('--accent', c.accent);
  root.setProperty('--on-accent', c.onAccent);
  root.setProperty('--accent-text', c.accentText);
  root.setProperty('--download', c.download);
  root.setProperty('--upload', c.upload);
  root.setProperty('--paused', c.paused);
  root.setProperty('--success', c.success);
  root.setProperty('--warning', c.warning);
  root.setProperty('--danger', c.danger);
  root.setProperty('--on-danger', c.onDanger);
  root.setProperty('--overlay', c.overlay);
  root.setProperty('--focus', c.focus);
  root.setProperty('--first-bg', c.firstBg);
  root.setProperty('--first-fg', c.firstFg);
  root.setProperty('--first-border', c.firstBorder);
  root.setProperty('--sel-bg', c.selBg);
  root.setProperty('--sel-border', c.selBorder);

  root.setProperty('--font-brand', "'Silkscreen', monospace");
  if (fontStyle === 'retro') {
    root.setProperty('--font-heading', "'Silkscreen', monospace");
    root.setProperty('--font-mono', "'Space Mono', monospace");
  } else if (fontStyle === 'mono') {
    root.setProperty('--font-heading', "'Space Mono', monospace");
    root.setProperty('--font-mono', "'Space Mono', monospace");
  } else {
    root.setProperty('--font-heading', "'Inter', system-ui, sans-serif");
    root.setProperty('--font-mono', "'Inter', system-ui, sans-serif");
  }
  root.setProperty('--font-body', "'Inter', system-ui, sans-serif");
}

export function ThemeProvider({ children }: { children: ComponentChildren }) {
  const { settings } = useSettings();
  const [systemDark, setSystemDark] = useState(() =>
    typeof window !== 'undefined' ? window.matchMedia('(prefers-color-scheme: dark)').matches : true,
  );

  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  const value = useMemo<ThemeContextValue>(() => {
    const mode = resolveAppearance(settings.appearance.mode, systemDark);
    const accent = settings.appearance.accent ?? DEFAULT_ACCENT;
    const fontStyle = settings.appearance.fontStyle ?? 'clean';
    setActiveFontStyle(fontStyle);
    const colors = buildColors(mode, accent);
    return {
      mode,
      accent,
      fontStyle,
      dark: isDarkMode(mode),
      colors,
    };
  }, [settings.appearance.mode, settings.appearance.accent, settings.appearance.fontStyle, systemDark]);

  useEffect(() => {
    applyCssVars(value.colors, value.fontStyle);
    document.documentElement.dataset.theme = value.mode;
    document.documentElement.style.colorScheme = value.dark ? 'dark' : 'light';
  }, [value]);

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
  return useContext(ThemeContext);
}

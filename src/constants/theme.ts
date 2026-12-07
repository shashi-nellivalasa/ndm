import { DEFAULT_FONT_STYLE, fontFamilies, resolveFontStyle, slotAdvance, type FontStyleName } from './fontStyles.ts';

/**
 * Maglev theme foundation.
 *
 * STYLE PATTERN (applies to every screen and component):
 *   const { colors } = useTheme();
 *   const styles = useMemo(() => makeStyles(colors), [colors]);
 *   ...
 *   const makeStyles = (c: ThemeColors) => StyleSheet.create({ ... });
 * Never write hex or rgba literals outside this file. Use `colors.*`, and
 * `alpha(colors.accent, 0.15)` for tints. Fonts come from `type`:
 *   spread `...type.mono` for numbers, filenames and telemetry (tabular-nums),
 *   `...type.body` / `...type.bodyStrong` for copy, `...type.heading` for titles,
 *   `...type.brand` for the MAGLEV wordmark only (Silkscreen in every font style). Custom faces have no synthetic bold on
 *   Android, so never pair fontWeight with them; use the Bold/SemiBold face.
 *
 * CONTRAST (WCAG 2.x, computed by the helper below, verified with node):
 *   mode   text/bg  textMuted/bg  textFaint/bg  accentText(lime)/bg  borderStrong/bg
 *   oled   18.33    7.94          5.41           17.16                4.17
 *   dim    16.00    7.95          5.13           15.82                3.89
 *   light  16.42    6.83          4.46           6.47                 3.48
 * Light role colours on bg (#F5F5F0): download 5.43, upload 6.47, success 4.59, paused 5.51,
 * warning 5.84, danger 5.15; accent fill #4D7C0F is 4.57 on bg and 4.99 with white onAccent text.
 * First chip (light): firstFg on firstBg 12.52. selBg/selBorder are fills, not text.
 * Required: text, textMuted, accentText, download, upload, paused, success,
 * warning, danger >= 4.5 against bg; borderStrong >= 3 (interactive outlines).
 * textFaint is for disabled/placeholder hints only (>= 3 everywhere).
 * On light, accent fills use the darkened accent (white onAccent text) so the
 * fill itself has >= 3:1 against paper; lime on paper would be ~1.1:1.
 * firstBg/firstFg/firstBorder style the "First" chip; selBg/selBorder style a selected option card.
 */

export type ThemeMode = 'oled' | 'dim' | 'light';
export type AccentName = 'lime' | 'cyan' | 'pink' | 'orange' | 'violet' | 'blue' | 'amber' | 'mint';

export interface ThemeColors {
  bg: string;
  surface: string;
  surfaceRaised: string;
  border: string;
  borderStrong: string;
  /** Image edge: white 10% on dark themes, black 10% on light. */
  outline: string;
  text: string;
  textMuted: string;
  textFaint: string;
  accent: string;
  onAccent: string;
  accentText: string;
  download: string;
  upload: string;
  paused: string;
  success: string;
  warning: string;
  danger: string;
  onDanger: string;
  overlay: string;
  focus: string;
  firstBg: string;
  firstFg: string;
  firstBorder: string;
  selBg: string;
  selBorder: string;
}

/** WCAG relative luminance of a #RRGGBB color. */
export function luminance(hex: string): number {
  const ch = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  const [r, g, b] = ch.map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG contrast ratio between two #RRGGBB colors. */
export function contrast(a: string, b: string): number {
  const x = luminance(a);
  const y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** Tint a #RRGGBB color with an alpha, returning an rgba() string. */
export function alpha(hex: string, a: number): string {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  return `rgba(${r}, ${g}, ${b}, ${a})`;
}

/** Same as `alpha`; the name the tab bar spec uses ("accent at 16%"). */
export const withAlpha = alpha;

/** `fg` laid over `bg` at opacity `a`, as #RRGGBB (what the screen shows). */
export function blend(fg: string, bg: string, a: number): string {
  const ch = (h: string, i: number) => parseInt(h.slice(i, i + 2), 16);
  return `#${[1, 3, 5].map((i) => Math.round(ch(fg, i) * a + ch(bg, i) * (1 - a)).toString(16).padStart(2, '0')).join('')}`;
}

/** How opaque the text-selection highlight is: the strongest step, up to 55%, that keeps selected text at 4.5:1. */
export function selectionOpacity(c: Pick<ThemeColors, 'accent' | 'text' | 'surface' | 'bg'>): number {
  for (let a = 0.55; a > 0.2; a = Math.round((a - 0.05) * 100) / 100) {
    if ([c.surface, c.bg].every((field) => contrast(c.text, blend(c.accent, field, a)) >= 4.5)) return a;
  }
  return 0.2;
}

/**
 * The text-selection highlight for fields: the accent, see-through, so selected text stays readable in every theme
 * and accent (a solid accent hid white text). Handles and cursor use the solid accent.
 */
export function selectionColor(c: Pick<ThemeColors, 'accent' | 'text' | 'surface' | 'bg'>): string {
  return alpha(c.accent, selectionOpacity(c));
}

interface Palette {
  bg: string;
  surface: string;
  surfaceRaised: string;
  border: string;
  borderStrong: string;
  /** Image edge: white 10% on dark themes, black 10% on light. */
  outline: string;
  text: string;
  textMuted: string;
  textFaint: string;
  download: string;
  upload: string;
  paused: string;
  success: string;
  warning: string;
  danger: string;
  onDanger: string;
  overlay: string;
  dark: boolean;
}

export const palettes: Record<ThemeMode, Palette> = {
  oled: {
    bg: '#05070A', surface: '#0D1117', surfaceRaised: '#161B22',
    border: '#1F2937', borderStrong: '#6B7280', outline: 'rgba(255, 255, 255, 0.1)',
    text: '#F3F4F6', textMuted: '#9CA3AF', textFaint: '#7D8590',
    download: '#00E5FF', upload: '#CCFF00', paused: '#8B949E',
    success: '#3DDC84', warning: '#FFB020', danger: '#FF4D79', onDanger: '#05070A',
    overlay: 'rgba(0, 0, 0, 0.85)', dark: true,
  },
  dim: {
    bg: '#111317', surface: '#181B21', surfaceRaised: '#1F232A',
    border: '#2A2F38', borderStrong: '#6B7380', outline: 'rgba(255, 255, 255, 0.1)',
    text: '#ECEEF1', textMuted: '#A3AAB5', textFaint: '#7F8793',
    download: '#00E5FF', upload: '#CCFF00', paused: '#9AA2AD',
    success: '#3DDC84', warning: '#FFB020', danger: '#FF4D79', onDanger: '#111317',
    overlay: 'rgba(8, 9, 11, 0.85)', dark: true,
  },
  light: {
    bg: '#F5F5F0', surface: '#FFFFFF', surfaceRaised: '#ECECE4',
    border: '#DAD9CF', borderStrong: '#85837A', outline: 'rgba(0, 0, 0, 0.1)',
    text: '#15171A', textMuted: '#52555C', textFaint: '#6F7178',
    download: '#0369A1', upload: '#3F6212', paused: '#5F636B',
    success: '#15803D', warning: '#8A5200', danger: '#C71F4B', onDanger: '#FFFFFF',
    overlay: 'rgba(21, 23, 26, 0.55)', dark: false,
  },
};

/**
 * Bright brand accent (dark modes) and its AA-safe darker variant (light mode).
 * Rules every entry meets (scripts/test-accents.js enforces them): dark onAccent (#05070A) on `bright` >= 4.5,
 * `bright` on the dark pages and cards >= 4.5, white onAccent on `deep` >= 4.5, `deepText` on the light page
 * and cards >= 4.5, and a hue at least 20 degrees from danger (345) so no accent reads as an error.
 * Pink sits at hue ~320 (magenta-pink) for that reason; blue is 222-224, well away from the downloading cyan.
 * Strongest in light mode: violet (#6D28D9, 6.5:1 on the page) and blue (#1D4ED8, 6.1:1), both rich
 * saturated fills; pink and cyan follow. Mint and amber are the quietest on paper (5.3 and 5.1 on the page).
 */
export const accents: Record<AccentName, { bright: string; deep: string; deepText: string }> = {
  lime: { bright: '#CCFF00', deep: '#4D7C0F', deepText: '#3F6212' },
  cyan: { bright: '#00E5FF', deep: '#00697A', deepText: '#00697A' },
  pink: { bright: '#F864C8', deep: '#A8137F', deepText: '#A8137F' },
  orange: { bright: '#FF9F1C', deep: '#9A4F00', deepText: '#9A4F00' },
  violet: { bright: '#A78BFA', deep: '#6D28D9', deepText: '#6D28D9' },
  blue: { bright: '#5B8CFF', deep: '#1D4ED8', deepText: '#1D4ED8' },
  amber: { bright: '#FFC83D', deep: '#8A6100', deepText: '#8A6100' },
  mint: { bright: '#52F0B8', deep: '#0A7452', deepText: '#0A7452' },
};

export const DEFAULT_MODE: ThemeMode = 'oled';
export const DEFAULT_ACCENT: AccentName = 'lime';

export function isDarkMode(mode: ThemeMode): boolean {
  return palettes[mode].dark;
}

export function buildColors(mode: ThemeMode, accent: AccentName, pureBlack = false): ThemeColors {
  const p = palettes[mode];
  const a = accents[accent];
  const dark = p.dark;
  const accentFill = dark ? a.bright : a.deep;
  return {
    bg: pureBlack && mode === 'oled' ? '#000000' : p.bg,
    surface: pureBlack && mode === 'oled' ? '#07090D' : p.surface,
    surfaceRaised: p.surfaceRaised,
    border: p.border,
    borderStrong: p.borderStrong,
    outline: p.outline,
    text: p.text,
    textMuted: p.textMuted,
    textFaint: p.textFaint,
    accent: accentFill,
    onAccent: dark ? '#05070A' : '#FFFFFF',
    accentText: dark ? a.bright : a.deepText,
    // Cyan accent would make "downloading" indistinguishable from active/primary state.
    download: accent === 'cyan' ? (dark ? '#5AA9FF' : '#1F5FBF') : p.download,
    upload: p.upload,
    paused: p.paused,
    success: p.success,
    warning: p.warning,
    danger: p.danger,
    onDanger: p.onDanger,
    overlay: p.overlay,
    focus: dark ? '#00E5FF' : '#00697A',
    // "First" chip and selected option card. Light mode uses a lime highlighter for lime only.
    firstBg: dark || accent !== 'lime' ? alpha(accentFill, 0.1) : '#D9F99D',
    firstFg: dark || accent !== 'lime' ? (dark ? a.bright : a.deepText) : '#1A2E05',
    firstBorder: accentFill,
    selBg: dark || accent !== 'lime' ? alpha(accentFill, 0.08) : '#F4FCE3',
    selBorder: accentFill,
  };
}

export const spacing = { xs: 4, sm: 8, md: 12, lg: 16, xl: 20, xxl: 24, xxxl: 32, huge: 40 } as const;

export const radius = { sm: 6, md: 10, lg: 14, xl: 20, pill: 999 } as const;

/** Minimum interactive target, in dp. */
export const touch = { min: 44 } as const;

/**
 * Live font tokens. `ThemeProvider` calls `setActiveFontStyle` while rendering, before any child reads
 * a token, and rebuilds `colors` so every `useMemo(() => makeStyles(colors), [colors])` re-spreads
 * `type.*` with the new fonts. The getters read the active style at call time. Never copy a token into
 * a module-level constant or a module-level StyleSheet: it would keep the font it was created with.
 */
let activeFontStyle: FontStyleName = DEFAULT_FONT_STYLE;

export function setActiveFontStyle(style: unknown): void {
  activeFontStyle = resolveFontStyle(style);
}

export function getActiveFontStyle(): FontStyleName {
  return activeFontStyle;
}

export const fontFamily = {
  get brand() { return fontFamilies[activeFontStyle].brand; },
  get heading() { return fontFamilies[activeFontStyle].heading; },
  get mono() { return fontFamilies[activeFontStyle].mono; },
  get monoBold() { return fontFamilies[activeFontStyle].monoBold; },
  get body() { return fontFamilies[activeFontStyle].body; },
  get bodyStrong() { return fontFamilies[activeFontStyle].bodyStrong; },
};

export const type = {
  family: fontFamily,
  /**
   * The only font sizes. `base` (14) is body copy in sheets and dialogs; `display` (32) is a hero number (Stats).
   * A size off this scale needs a `// design-exception: <reason>` comment on its line (scripts/test-design-system.js).
   */
  size: { xs: 11, sm: 12, md: 13, base: 14, lg: 15, xl: 17, xxl: 22, display: 32 },
  /** The MAGLEV wordmark only. Silkscreen in every style. */
  get brand() { return { fontFamily: fontFamily.brand }; },
  /** Screen and sheet titles: Inter Bold (Clean), Silkscreen (Retro), Space Mono Bold (Mono). */
  get heading() { return { fontFamily: fontFamily.heading }; },
  get mono() { return { fontFamily: fontFamily.mono, fontVariant: ['tabular-nums' as const] }; },
  get monoBold() { return { fontFamily: fontFamily.monoBold, fontVariant: ['tabular-nums' as const] }; },
  get body() { return { fontFamily: fontFamily.body }; },
  get bodyStrong() { return { fontFamily: fontFamily.bodyStrong }; },
  /** Advance of a telemetry glyph in the active style, for `monoSlotWidth`. */
  get slotAdvance() { return slotAdvance[activeFontStyle]; },
};

export type Type = typeof type;
export type Spacing = typeof spacing;
export type Radius = typeof radius;

/** Alias of `type` for modules where the bare word `type` reads badly. */
export const fonts = type;

/*
 * MOTION. Pure tokens and helpers only: this file imports nothing, so node tests can load it.
 * The hook that reads reduce motion and builds Reanimated easings is `useMotion` in
 * components/ui/useMotion.ts. Every helper below carries a 'worklet' directive so gesture and
 * animated-style callbacks can call it on the UI thread; in plain JS the directive is a no-op string.
 * Rules: ease-out only, nothing longer than `motion.duration.max`, nothing at all with reduce motion on.
 */
export const motion = {
  duration: {
    /** Finger down: fast, so the press reads as immediate. */
    press: 120,
    /** Small fades (the finish check, the toggle knob). */
    fast: 150,
    /** Finger up: a touch slower than press so the return is visible. */
    release: 160,
    /** Focus or selection change (tab icon, pill, label weight). */
    focus: 180,
    /** Bar fill, sheet in/out, spring back, one-shot entrance (empty states), loading dots. */
    base: 220,
    /** Anything leaving (a closing dialog, a dismissed tray, a fade-out): quicker than its entrance. */
    exit: 120,
    /** Hard ceiling for any single animation. */
    max: 250,
  },
  /** Repeating animations: one pass or one step. Loops, so they sit outside the `duration.max` ceiling. */
  loop: {
    /** One cycle of an indeterminate bar: a long and a short segment cross the track, then it starts again. */
    sweep: 2000,
    /** One fade of a skeleton or assistant shimmer (it runs there and back). */
    shimmer: 900,
    /** One leg of the "more below" hint bob. */
    bob: 450,
    /** The stagger between loading dots. */
    dotStep: 160,
    /** One step of the Assistant's "working" squares. */
    step: 320,
  },
  /** Ease-out cubic as a CSS-style bezier; the same curve as Easing.out(Easing.cubic). */
  easeOutBezier: [0.33, 1, 0.68, 1] as const,
  /** Pressed scale for rows and buttons. */
  pressScale: 0.97,
  /** How long the lime check stays after a download finishes, before it fades (a hold, not motion). */
  finishHold: 900,
  sheet: {
    /** A release faster than this (points/s, downward) dismisses. */
    flingVelocity: 900,
    /** A drag past this share of the sheet height dismisses. */
    distanceRatio: 0.3,
    /** The distance threshold never needs more than this many points. */
    maxDistance: 160,
    /** Upward drags move at this share of the finger and stop at `overdrag`. */
    resistance: 0.2,
    overdrag: 16,
  },
} as const;

/** Ease-out cubic, t in 0..1. */
export function easeOutCubic(t: number): number {
  'worklet';
  const x = Math.min(1, Math.max(0, t));
  return 1 - Math.pow(1 - x, 3);
}

/** Space Mono advance width as a share of the font size (612 / 1000 units, every glyph). */
export const MONO_ADVANCE = 0.612;

/**
 * Minimum width (dp) of a Space Mono slot that fits `chars` glyphs, so a number that grows or
 * shrinks by a digit never moves its neighbours. Scales with the system font size.
 */
export function monoSlotWidth(chars: number, fontSize: number, fontScale = 1, advance = MONO_ADVANCE): number {
  const scale = Number.isFinite(fontScale) && fontScale > 0 ? fontScale : 1;
  return Math.ceil(Math.max(0, chars) * fontSize * advance * scale);
}

/** translateX for a full-width fill clipped by its track: 0 is full, -width is empty. */
export function fillTranslateX(progress: number, width: number): number {
  'worklet';
  const p = Number.isFinite(progress) ? Math.min(1, Math.max(0, progress)) : 0;
  return -(1 - p) * Math.max(0, width);
}

/** Where the sheet sits for a finger translation: free downward, a short stiff overdrag upward. */
export function sheetDragOffset(translationY: number): number {
  'worklet';
  if (!Number.isFinite(translationY)) return 0;
  if (translationY >= 0) return translationY;
  return Math.max(-motion.sheet.overdrag, translationY * motion.sheet.resistance);
}

/** On release: close the sheet (true) or send it back (false). An upward flick always keeps it. */
export function shouldDismissSheet(offset: number, velocityY: number, sheetHeight: number): boolean {
  'worklet';
  if (!Number.isFinite(offset) || offset <= 0) return false;
  if (velocityY < -motion.sheet.flingVelocity / 3) return false;
  if (velocityY >= motion.sheet.flingVelocity) return true;
  const h = Number.isFinite(sheetHeight) && sheetHeight > 0 ? sheetHeight : 0;
  const threshold = h > 0 ? Math.min(motion.sheet.maxDistance, h * motion.sheet.distanceRatio) : motion.sheet.maxDistance;
  return offset >= threshold;
}

/** Backdrop opacity while the sheet is `offset` points below its resting place. */
export function backdropOpacity(offset: number, sheetHeight: number): number {
  'worklet';
  if (!(sheetHeight > 0)) return offset > 0 ? 0 : 1;
  return Math.min(1, Math.max(0, 1 - offset / sheetHeight));
}

export interface FinishSnapshot {
  id: string;
  state: string;
  pausedBy?: string | null;
}

/** True when a row's torrent is finished: done, seeding, or stopped by the seed limit. */
export function isFinishedState(s: FinishSnapshot): boolean {
  return s.state === 'COMPLETED' || s.state === 'SEEDING' || (s.state === 'PAUSED' && s.pausedBy === 'seed_limit');
}

/**
 * The finish moment plays only when the same torrent goes from downloading to finished while
 * its row is on screen. A recycled row (different id) or a first render never plays it.
 */
export function isFinishTransition(prev: FinishSnapshot | null | undefined, next: FinishSnapshot): boolean {
  if (!prev || prev.id !== next.id) return false;
  return prev.state === 'DOWNLOADING' && isFinishedState(next);
}

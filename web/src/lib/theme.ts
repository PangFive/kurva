/** Colours a workspace can override. Chart keys go to the engine; `ui.*` keys
 *  set the page's CSS tokens. Defaults mirror tradoor-render's Theme and styles.css. */

export interface ThemeKey {
  name: string;
  label: string;
  value: string;
}

/** The chart's colours, by the name the engine knows each by: Settings (CHART_LABELS) says what each colours. */
export const CHART_THEME: readonly { name: string; value: string }[] = [
  { name: 'background', value: '#0e0e10' },
  { name: 'border', value: '#27272e' },
  { name: 'text', value: '#a3a3ad' },
  { name: 'labelBackground', value: '#24242a' },
  { name: 'crosshair', value: '#84848d' },
  { name: 'bull', value: '#00ff0a' },
  { name: 'bear', value: '#ffffff' },
  // The page's alone: sent with the line chart's style (ChartPanel), as the engine's theme has no slot for it.
  { name: 'line', value: '#6b9bff' },
  { name: 'ribbonFast', value: '#22b07d' },
  { name: 'ribbonSlow', value: '#e5484d' },
  { name: 'ema200', value: '#ff9800' },
  { name: 'tpo', value: '#cf5b26' },
  { name: 'tpoOutside', value: '#ccb638' },
  { name: 'tpoPoc', value: '#e5484d' },
  { name: 'drawing', value: '#6b9bff' },
  { name: 'drawingSelected', value: '#93b6ff' },
  { name: 'study0', value: '#6b9bff' },
  { name: 'study1', value: '#ff9800' },
  { name: 'study2', value: '#b39ddb' },
  { name: 'study3', value: '#22b07d' },
  { name: 'study4', value: '#fdd835' },
  { name: 'study5', value: '#e5484d' },
];

/**
 * The candles' parts, kept with the theme: each part on or off (`1`, `0`), and the
 * borders' and wicks' own colours, the body's where none is set. The page sends them
 * with the chart's styles (ChartPanel), as the engine's theme has no slots for them.
 */
export const CANDLE_PARTS = { body: 'candleBody', border: 'candleBorder', wick: 'candleWick', previous: 'candlePrev' } as const;

/** The style entries the engine draws the candles' parts and the grid from (`price/…`, `chart/grid`): none where all are as they always were. */
export function candleStyles(theme: Record<string, string | undefined>): string {
  const on = (key: string, fallback: string) => (theme[key] ?? fallback) === '1';
  const out: string[] = [];
  if (!on(CANDLE_PARTS.body, '1')) out.push('price/body=,1,1');
  if (!on(CANDLE_PARTS.wick, '1')) out.push('price/wickUp=,1,1');
  else if (theme.wickUp || theme.wickDown) out.push(`price/wickUp=${theme.wickUp ?? ''},1`, `price/wickDown=${theme.wickDown ?? ''},1`);
  if (on(CANDLE_PARTS.border, '0')) out.push(`price/borderUp=${theme.borderUp ?? ''},1`, `price/borderDown=${theme.borderDown ?? ''},1`);
  if (on(CANDLE_PARTS.previous, '0')) out.push('price/prev=1');
  // The grid: off unless `grid` is 1, in `gridColor` or the grid and borders' own.
  if (theme.grid === '1') out.push(`chart/grid=${theme.gridColor ?? ''},1`);
  return out.join(';');
}

export const FONT_PX = { name: 'fontPx', value: '12' };

/** The page's text, as a share of its usual size: every size in the CSS is in rem, so one root size moves them all. */
export const TEXT_SCALE = { name: 'ui.textScale', value: '1' };

/** Bold text on the page and on the charts: `1`, or left out. */
export const FONT_BOLD = { name: 'fontBold', value: '0' };

/** Whether the page is light or dark, for the browser's own controls and scrollbars: a theme's, not a swatch. */
export const SCHEME = { name: 'ui.scheme', css: '--scheme' };

export const UI_THEME: readonly (ThemeKey & { css: string })[] = [
  { name: 'ui.primary', css: '--primary', label: 'Accent', value: '#6b9bff' },
  { name: 'ui.bg', css: '--bg', label: 'Page', value: '#0e0e10' },
  { name: 'ui.surface', css: '--surface', label: 'Panels', value: '#131316' },
  { name: 'ui.border', css: '--border', label: 'Borders', value: '#27272e' },
  { name: 'ui.text', css: '--text', label: 'Text', value: '#ededf0' },
  { name: 'ui.bull', css: '--bull', label: 'Up', value: '#22b07d' },
  { name: 'ui.bear', css: '--bear', label: 'Down', value: '#e5484d' },
];

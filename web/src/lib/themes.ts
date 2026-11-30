/**
 * Themes: every colour a workspace can override (lib/theme), picked whole in
 * Settings. tradoor dark is the defaults themselves; the rest follow themes
 * TradingView traders share (tradingviewthemes.com), whose chart colours they
 * keep — background, grid, axis text, crosshair, candles — with a page around
 * the chart to match, light or dark.
 */
import { CHART_THEME, SCHEME, UI_THEME } from './theme';

export interface ThemePreset {
  id: string;
  name: string;
  /** What it is, for the card. */
  note: string;
  colors: Record<string, string>;
}

/** Every key a theme sets: picking one clears what another set and it does not. */
export const THEME_KEYS: readonly string[] = [...CHART_THEME.map((t) => t.name), ...UI_THEME.map((t) => t.name), SCHEME.name];

/** TradingView's own study colours, for the themes that come from it. */
const TV_STUDIES = { study0: '#2962FF', study1: '#9C27B0', study2: '#FF9800', study3: '#00BCD4', study4: '#E91E63', study5: '#4CAF50' };
const PASTEL_STUDIES = { study0: '#5B7DB1', study1: '#A78BCB', study2: '#E0A458', study3: '#6CB4A8', study4: '#D98BA3', study5: '#8FBF7A' };

export const THEMES: readonly ThemePreset[] = [
  { id: 'tradoor-dark', name: 'Matte Dark', note: 'Default · #0e0e10 canvas, lime/white candles + FRVP', colors: {} },
  {
    id: 'matte-grey',
    name: 'Matte Grey',
    note: 'Grey mode: #1f2126 canvas, #24272d dock',
    colors: {
      background: '#1f2126', border: '#31343c', text: '#b3b6bf', crosshair: '#9498a2', labelBackground: '#363a43',
      bull: '#00ff0a', bear: '#ffffff', ribbonFast: '#22b07d', ribbonSlow: '#e5484d', ema200: '#ff9800',
      tpo: '#cf5b26', tpoOutside: '#ccb638', tpoPoc: '#e5484d',
      drawing: '#8fa0ff', drawingSelected: '#b3bfff',
      study0: '#8fa0ff', study1: '#ff9800', study2: '#b39ddb', study3: '#22b07d', study4: '#fdd835', study5: '#e5484d',
      'ui.primary': '#8fa0ff', 'ui.bg': '#1f2126', 'ui.surface': '#24272d', 'ui.border': '#31343c', 'ui.text': '#ededf0', 'ui.bull': '#22b07d', 'ui.bear': '#e5484d',
    },
  },
  {
    id: 'matte-light',
    name: 'Matte Light',
    note: 'Light mode: #ffffff canvas, #f5f6f8 dock',
    colors: {
      background: '#ffffff', border: '#e3e6eb', text: '#4a4f5a', crosshair: '#7d8390', labelBackground: '#eef0f4',
      bull: '#00c805', bear: '#e5484d', ribbonFast: '#11875c', ribbonSlow: '#d93036', ema200: '#d98200',
      tpo: '#cf5b26', tpoOutside: '#ccb638', tpoPoc: '#e5484d',
      drawing: '#3b6ef5', drawingSelected: '#6b9bff', ...TV_STUDIES,
      'ui.primary': '#3b6ef5', 'ui.bg': '#f5f6f8', 'ui.surface': '#ffffff', 'ui.border': '#e3e6eb', 'ui.text': '#181a20', 'ui.bull': '#11875c', 'ui.bear': '#d93036',
      'ui.scheme': 'light',
    },
  },
  {
    id: 'matte-beige',
    name: 'Matte Beige',
    note: 'Warm paper mode: #fbf6ea canvas, teal accent',
    colors: {
      background: '#fbf6ea', border: '#e9dfc9', text: '#5a554a', crosshair: '#706a5e', labelBackground: '#e9dfc9',
      bull: '#00ff0a', bear: '#ffffff', ribbonFast: '#11875c', ribbonSlow: '#d93036', ema200: '#d98200',
      tpo: '#cf5b26', tpoOutside: '#ccb638', tpoPoc: '#e5484d',
      drawing: '#2f7d7a', drawingSelected: '#4ea39f', ...TV_STUDIES,
      'ui.primary': '#2f7d7a', 'ui.bg': '#fbf6ea', 'ui.surface': '#fdf9ef', 'ui.border': '#e9dfc9', 'ui.text': '#2b2a26', 'ui.bull': '#11875c', 'ui.bear': '#d93036',
      'ui.scheme': 'light',
    },
  },
  {
    id: 'tradoor-classic',
    name: 'MyTerminal Classic',
    note: 'Original MyTerminal palette: lime on near-black',
    colors: {
      background: '#0f0f0f', border: '#232823', text: '#7c847d', crosshair: '#7c847d', labelBackground: '#2a2f2a',
      bull: '#a4c588', bear: '#d97161', ribbonFast: '#aafd35', ribbonSlow: '#ff293a', ema200: '#ffb03a',
      tpo: '#5f9f3a', tpoOutside: '#858c86', tpoPoc: '#e6f5d3',
      drawing: '#ff5fd2', drawingSelected: '#ffa8e6',
      study0: '#7fb2ff', study1: '#c58fff', study2: '#ffd166', study3: '#4ecdc4', study4: '#ff8fab', study5: '#9ae66e',
      'ui.primary': '#aafd35', 'ui.bg': '#070907', 'ui.surface': '#0d100e', 'ui.border': '#232823', 'ui.text': '#dfe6e0', 'ui.bull': '#aafd35', 'ui.bear': '#ff4d5f',
    },
  },
  {
    id: 'canvas',
    name: 'Canvas',
    note: 'Navy canvas with teal and red candles',
    colors: {
      background: '#131722', border: '#20242F', text: '#B2B5BE', crosshair: '#9598A1', labelBackground: '#2A2E39',
      bull: '#089981', bear: '#F23645', ribbonFast: '#089981', ribbonSlow: '#F23645', ema200: '#F7A21B',
      tpo: '#2962FF', tpoOutside: '#787B86', tpoPoc: '#D1D4DC',
      drawing: '#2962FF', drawingSelected: '#7FA1FF', ...TV_STUDIES,
      'ui.primary': '#2962FF', 'ui.bg': '#0F121A', 'ui.surface': '#131722', 'ui.border': '#2A2E39', 'ui.text': '#D1D4DC', 'ui.bull': '#089981', 'ui.bear': '#F23645',
    },
  },
  {
    id: 'crayons-dark',
    name: 'Crayons Dark',
    note: 'Near-black, white and blue-grey candles',
    colors: {
      background: '#0F0F0F', border: '#1E1E1E', text: '#B2B5BE', crosshair: '#9698A1', labelBackground: '#242424',
      bull: '#F7F7F7', bear: '#8396B1', ribbonFast: '#F7F7F7', ribbonSlow: '#8396B1', ema200: '#E0A458',
      tpo: '#8396B1', tpoOutside: '#55585F', tpoPoc: '#F7F7F7',
      drawing: '#A9BCD9', drawingSelected: '#D6E0EE', ...PASTEL_STUDIES,
      'ui.primary': '#F7F7F7', 'ui.bg': '#080808', 'ui.surface': '#0F0F0F', 'ui.border': '#242424', 'ui.text': '#E6E6E6', 'ui.bull': '#F7F7F7', 'ui.bear': '#8396B1',
    },
  },
  {
    id: 'market-canvas',
    name: 'Market Canvas',
    note: 'Classic white, green and red candles',
    colors: {
      background: '#FFFFFF', border: '#E1E1E1', text: '#8B8BA7', crosshair: '#8B8BA7', labelBackground: '#E6E8EE',
      bull: '#079981', bear: '#F23645', ribbonFast: '#079981', ribbonSlow: '#F23645', ema200: '#F7A21B',
      tpo: '#079981', tpoOutside: '#B2B5BE', tpoPoc: '#131722',
      drawing: '#2962FF', drawingSelected: '#7FA1FF', ...TV_STUDIES,
      'ui.primary': '#079981', 'ui.bg': '#F1F2F5', 'ui.surface': '#FFFFFF', 'ui.border': '#E1E1E1', 'ui.text': '#131722', 'ui.bull': '#079981', 'ui.bear': '#F23645',
      'ui.scheme': 'light',
    },
  },
  {
    id: 'crayons-light',
    name: 'Crayons Light',
    note: 'Soft grey, black and blue-grey candles',
    colors: {
      background: '#F7F7F7', border: '#ECEEF2', text: '#9EA2AB', crosshair: '#9698A1', labelBackground: '#E6E8EC',
      bull: '#0F0F0F', bear: '#8396B1', ribbonFast: '#3A3A3A', ribbonSlow: '#8396B1', ema200: '#E0A458',
      tpo: '#8396B1', tpoOutside: '#C4C7CF', tpoPoc: '#0F0F0F',
      drawing: '#5B7DB1', drawingSelected: '#93A9CC', ...PASTEL_STUDIES,
      'ui.primary': '#0F0F0F', 'ui.bg': '#EFEFEF', 'ui.surface': '#F7F7F7', 'ui.border': '#E2E4E8', 'ui.text': '#0F0F0F', 'ui.bull': '#0F0F0F', 'ui.bear': '#8396B1',
      'ui.scheme': 'light',
    },
  },
  {
    id: 'ict-lime-green-black',
    name: 'ICT Lime Green Black',
    note: 'White, lime up and black down candles',
    colors: {
      background: '#FFFFFF', border: '#E0FBF7', text: '#40514E', crosshair: '#9598A1', labelBackground: '#E8F6F3',
      bull: '#2FB417', bear: '#000000', ribbonFast: '#2FB417', ribbonSlow: '#000000', ema200: '#30C5B1',
      tpo: '#2FB417', tpoOutside: '#B9C4C2', tpoPoc: '#1C2826',
      drawing: '#14A38F', drawingSelected: '#7FD9CB', ...TV_STUDIES,
      'ui.primary': '#2FB417', 'ui.bg': '#F4F7F6', 'ui.surface': '#FFFFFF', 'ui.border': '#D9E8E5', 'ui.text': '#1C2826', 'ui.bull': '#2FB417', 'ui.bear': '#E53935',
      'ui.scheme': 'light',
    },
  },
];

/** The theme `theme` is exactly, or null once a colour of it was changed by hand. */
export function themeOf(theme: Record<string, string>): string | null {
  const same = (t: ThemePreset) => THEME_KEYS.every((k) => (theme[k] ?? '').toLowerCase() === (t.colors[k] ?? '').toLowerCase());
  return THEMES.find(same)?.id ?? null;
}

/** A theme's colours over `theme`, the keys it does not set put back to the defaults; the rest (font, time zone) kept. */
export function withTheme(theme: Record<string, string>, preset: ThemePreset): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(theme)) if (!THEME_KEYS.includes(k)) out[k] = v;
  return { ...out, ...preset.colors };
}

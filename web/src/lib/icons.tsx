/**
 * Muara's icon set, drawn on a 24-unit grid in the current text colour.
 *
 * Bold rounded duotone geometry wrapped in tinted squircle tiles (`IconTile`)
 * coloured with the custom 5-colour palette (#FCF5EF, #FEA735, #FE7235,
 * #00C3FF, #0077FF) and its matching gradients when active.
 */

type Glyph = { d: string; f?: string; s?: string };

const n = (v: number) => Math.round(v * 100) / 100;
/** A circle, as two arcs. */
const O = (cx: number, cy: number, r: number) => `M${n(cx - r)} ${cy}a${r} ${r} 0 1 0 ${n(2 * r)} 0a${r} ${r} 0 1 0 ${n(-2 * r)} 0z`;
/** A rectangle with rounded corners. */
const R = (x: number, y: number, w: number, h: number, r: number) =>
  `M${n(x + r)} ${y}h${n(w - 2 * r)}a${r} ${r} 0 0 1 ${r} ${r}v${n(h - 2 * r)}a${r} ${r} 0 0 1 ${-r} ${r}h${n(2 * r - w)}a${r} ${r} 0 0 1 ${-r} ${-r}v${n(2 * r - h)}a${r} ${r} 0 0 1 ${r} ${-r}z`;
/** Solid anchor orbs at each (x, y) pair. */
const dots = (r: number, ...p: number[]) => {
  let s = '';
  for (let i = 0; i + 1 < p.length; i += 2) s += O(p[i]!, p[i + 1]!, r);
  return s;
};
/** A plump 6-lobe Gojek flower-cog. */
const GEAR = (() => {
  let s = '';
  for (let i = 0; i < 6; i++) {
    const a = (i * Math.PI) / 3;
    for (const [t, r] of [[a - 0.34, 7.1], [a - 0.18, 9.8], [a + 0.18, 9.8], [a + 0.34, 7.1]] as const)
      s += `${s ? 'L' : 'M'}${n(12 + r * Math.cos(t))} ${n(12 + r * Math.sin(t))}`;
  }
  return s + 'z';
})();

/** Plump Gojek navigation pointer with soft rounded corners. */
const POINTER = 'M5.6 4.4c-.9-.4-1.7.4-1.3 1.3l5 13.4c.4 1 1.7 1.1 2.2.1l2.3-4.6 4.6-2.3c1-.5.9-1.8-.1-2.2z';
/** Plump, chubby Gojek star with soft rounded points. */
const STAR = 'M11.1 3.6c.4-.8 1.4-.8 1.8 0l2.2 4.6 5 .7c.9.1 1.2 1.2.6 1.8l-3.6 3.5.9 5c.1.9-.8 1.5-1.6 1.1L12 17.9l-4.4 2.4c-.8.4-1.7-.2-1.6-1.1l.9-5-3.6-3.5c-.6-.6-.3-1.7.6-1.8l5-.7z';
const BELL = 'M6 16V11a6 6 0 0 1 12 0v5l1.5 1.8a.9.9 0 0 1-.7 1.5H5.2a.9.9 0 0 1-.7-1.5z';
const BOLT = 'M13.7 2.8L5.2 13.1a.9.9 0 0 0 .7 1.4h5.3l-1 6.7 8.6-10.3a.9.9 0 0 0-.7-1.4h-5.3z';
const RECEIPT = 'M5.5 3.5h13a1.5 1.5 0 0 1 1.5 1.5v15.5l-2.6-1.6-2.7 1.6-2.7-1.6-2.7 1.6-2.7-1.6L4 20.5V5a1.5 1.5 0 0 1 1.5-1.5z';
const PALETTE = 'M12 3.2a8.8 8.8 0 0 0 0 17.6c1.3 0 2-.9 2-1.9 0-1.1-.9-1.5-.9-2.4 0-1 .8-1.6 1.8-1.6h2.2a3.9 3.9 0 0 0 3.9-3.9C21 6.8 17 3.2 12 3.2z';
const SHIELD = 'M12 3l7.2 2.7v5.5c0 4.8-3.1 8.4-7.2 9.8-4.1-1.4-7.2-5-7.2-9.8V5.7z';
const SPEAKER = 'M4 9.2v5.6a1.2 1.2 0 0 0 1.2 1.2h2.8l4.5 3.8a.8.8 0 0 0 1.3-.6V4.8a.8.8 0 0 0-1.3-.6L8 8H5.2A1.2 1.2 0 0 0 4 9.2z';
const DROP = 'M12 3l5.6 5.9a7.8 7.8 0 1 1-11.2 0z';
const FLAME = 'M12.4 3c.2 3 2.5 4.8 4 6.8 1.5 2 2.2 3.3 2.2 5a6.6 6.6 0 1 1-13.2 0c0-2 .9-3.9 2.4-5.4 0 1.4.4 2.4 1.3 3-.2-3.4.9-6.6 3.3-9.4z';
const BUBBLE = 'M21 11.8a8.6 8.6 0 0 1-12.4 7.7L3.4 21l1.4-5.1A8.6 8.6 0 1 1 21 11.8z';
const EYE = 'M2.4 12S6 5.4 12 5.4 21.6 12 21.6 12 18 18.6 12 18.6 2.4 12 2.4 12z';
const PIN = 'M12 21.5s-6.8-6.4-6.8-11.6a6.8 6.8 0 0 1 13.6 0c0 5.2-6.8 11.6-6.8 11.6z';
const PLANE = 'M20.6 3.4l-6.3 16.8a.7.7 0 0 1-1.3 0l-2.8-6.4-6.4-2.8a.7.7 0 0 1 0-1.3z';
const FOLDER = 'M3.2 7.5A2.8 2.8 0 0 1 6 4.7h3.3a2 2 0 0 1 1.5.7L12 6.8h6a2.8 2.8 0 0 1 2.8 2.8v7.6A2.8 2.8 0 0 1 18 20H6a2.8 2.8 0 0 1-2.8-2.8z';
const FUNNEL = 'M4.5 4.8h15a1 1 0 0 1 .8 1.6L14.2 13.6v5.6l-4.4-2.2v-3.4L3.7 6.4a1 1 0 0 1 .8-1.6z';
const PLAY = 'M7.5 5.4v13.2a1.2 1.2 0 0 0 1.8 1l10.6-6.6a1.2 1.2 0 0 0 0-2L9.3 4.4a1.2 1.2 0 0 0-1.8 1z';
const TRASH_BODY = 'M5.8 7h12.4l-1 11.7a2.4 2.4 0 0 1-2.4 2.1H9.2a2.4 2.4 0 0 1-2.4-2.1z';
const FLAG = 'M5 4.5h12.2a1 1 0 0 1 .8 1.6L15.2 9.3l2.8 3.2a1 1 0 0 1-.8 1.6H5z';
const TAG = 'M5.5 5.8h13A2.8 2.8 0 0 1 21.3 8.6v4.8a2.8 2.8 0 0 1-2.8 2.8H14l-2 3.3-2-3.3H5.5a2.8 2.8 0 0 1-2.8-2.8V8.6a2.8 2.8 0 0 1 2.8-2.8z';
const NOTE = 'M4.8 6.8A2.8 2.8 0 0 1 7.6 4h9.6A2.8 2.8 0 0 1 20 6.8v5.8a2.8 2.8 0 0 1-2.8 2.8h-6.8L4.8 20z';
const CALLOUT = 'M5.5 3.8h13A2.8 2.8 0 0 1 21.3 6.6v5.8a2.8 2.8 0 0 1-2.8 2.8h-6.3l-5 4.6v-4.6H5.5a2.8 2.8 0 0 1-2.8-2.8V6.6a2.8 2.8 0 0 1 2.8-2.8z';
const CAMERA = 'M3.2 9.2A2.8 2.8 0 0 1 6 6.4h1.7l1.5-2.1h5.6l1.5 2.1H18a2.8 2.8 0 0 1 2.8 2.8v8A2.8 2.8 0 0 1 18 20H6a2.8 2.8 0 0 1-2.8-2.8z';
const PENCIL = 'M4.5 19.5l1-4.5L15.3 5.2a2.3 2.3 0 0 1 3.3 0l.2.2a2.3 2.3 0 0 1 0 3.3L9 18.5z';
const DB_TOP = 'M4.5 6.8c0-1.9 3.4-3.3 7.5-3.3s7.5 1.4 7.5 3.3-3.4 3.3-7.5 3.3-7.5-1.4-7.5-3.3z';
/** Plump rounded brush teardrop tip. */
const BRUSH_TIP = 'M4.5 19.8c0-3.2 2.2-5.4 5-5.4 1.7 0 3.1 1.4 3.1 3.1 0 2.5-2.6 3.5-6.6 3.3-.9 0-1.5-.4-1.5-1z';
/** Plump rounded arrow head (top-right). */
const ARROW_HEAD_NE = 'M11.8 5.2h6.8c.5 0 .9.4.9.9v6.8c0 .8-1 1.2-1.5.6l-6.8-6.8c-.6-.5-.2-1.5.6-1.5z';
/** Plump rounded arrow head (up). */
const ARROW_HEAD_UP = 'M11.2 4.2c.4-.5 1.2-.5 1.6 0l5.4 6.2c.5.6.1 1.6-.8 1.6H6.6c-.9 0-1.3-1-.8-1.6z';
/** Plump rounded arrow head (down). */
const ARROW_HEAD_DN = 'M11.2 19.8c.4.5 1.2.5 1.6 0l5.4-6.2c.5-.6.1-1.6-.8-1.6H6.6c-.9 0-1.3 1-.8 1.6z';
/** Plump rounded horseshoe magnet U-body. */
const MAGNET_U = 'M5 4.8h4.2V12a2.8 2.8 0 0 0 5.6 0V4.8H19V12a7 7 0 0 1-14 0z';

const ICONS = {
  /* ── Drawing tools: Gojek Asphalt chunky duotone badges & glowing route nodes ── */
  pointer: { d: POINTER, f: POINTER, s: dots(1.6, 10.6, 10.6) },
  path: { d: 'M4.5 18l4.8-7.8 4.8 4.6 5.4-8.8', s: dots(2.4, 4.5, 18, 9.3, 10.2, 14.1, 14.8, 19.5, 6) },
  /** Gojek route-style trendline: bold shaft + glowing dual-ring anchor nodes. */
  trendline: { d: 'M6 18L18 6', f: dots(4.2, 5.8, 18.2, 18.2, 5.8), s: dots(2.3, 5.8, 18.2, 18.2, 5.8) },
  horizontal: { d: 'M3.5 12h17', f: dots(4.4, 12, 12), s: dots(2.4, 12, 12) },
  vertical: { d: 'M12 3.5v17', f: dots(4.4, 12, 12), s: dots(2.4, 12, 12) },
  rotrect: { d: 'M3.8 14L13 4.8l7.2 7.2-9.2 9.2z', f: 'M3.8 14L13 4.8l7.2 7.2-9.2 9.2z', s: dots(1.9, 13, 4.8, 11, 21.2) },
  fibext: { d: 'M3.5 19.5l5.5-8.5 3.8 4.5M3.5 5.5h17', f: R(13, 8.8, 7.5, 6.2, 2), s: R(13.5, 9.5, 7, 2.2, 1.1) + R(14.5, 13.5, 6, 2.2, 1.1) + dots(2, 3.5, 19.5, 9, 11) },
  fibchannel: { d: 'M3.5 13L15.5 3.5M3.5 17.5l12-9.5M8.5 20.5l12-9.5', f: 'M3.5 13L15.5 3.5l5 7.5-12 9.5z' },
  fibtime: { d: 'M4.5 4v16M8 4v16M12.5 4v16M19.5 4v16', f: R(8, 4, 4.5, 16, 1.5) + R(12.5, 4, 7, 16, 1.5), s: dots(1.7, 4.5, 4, 12.5, 4, 19.5, 4) },
  fibcircles: { d: O(12, 12, 4.4) + O(12, 12, 9), f: O(12, 12, 9), s: dots(2, 12, 12) },
  fibfan: { d: 'M4 20L20 4M4 20l16-8.5M4 20l16-3.5M4 20l8.5-16', f: 'M4 20L12.5 4L20 11.5z', s: dots(2.6, 4, 20) },
  gannbox: { d: R(3.5, 3.5, 17, 17, 3.5) + 'M4.5 4.5l15 15M19.5 4.5l-15 15M12 3.5v17M3.5 12h17', f: R(3.5, 3.5, 17, 17, 3.5) },
  gannfan: { d: 'M4 20L20 4M4 20l16-8M4 20l8-16', f: 'M4 20L20 4v8z', s: dots(2.6, 4, 20) },
  signpost: { d: 'M12 20.5v-9.5M5.5 4h11.2a1.3 1.3 0 0 1 1 .5l2.3 3-2.3 3a1.3 1.3 0 0 1-1 .5H5.5A1.5 1.5 0 0 1 4 9.5v-4A1.5 1.5 0 0 1 5.5 4z', f: 'M5.5 4h11.2a1.3 1.3 0 0 1 1 .5l2.3 3-2.3 3a1.3 1.3 0 0 1-1 .5H5.5A1.5 1.5 0 0 1 4 9.5v-4A1.5 1.5 0 0 1 5.5 4z' },
  /** Smooth rounded VWAP curve with soft area fill + glowing anchor pill. */
  avwap: { d: 'M3.5 16.5c3.5-.8 5.2-7.5 8.5-7.5s4.8 4.2 8.5 2M7 14v6.5', f: 'M3.5 16.5c3.5-.8 5.2-7.5 8.5-7.5s4.8 4.2 8.5 2V20h-17z', s: dots(2.5, 7, 13.8) },
  forecast: { d: 'M4 17.5l5.5-5.5 3.2 3 6-6.5', f: 'M4 17.5l5.5-5.5 3.2 3 6-6.5V20H4z', s: ARROW_HEAD_NE + dots(2.2, 4, 17.5) },
  barspattern: { d: 'M5.5 5v14M12 3.5v10M18.5 9.5v11' + R(3.5, 8, 4, 7, 1.5) + R(10, 5.5, 4, 5.5, 1.5) + R(16.5, 12, 4, 5.5, 1.5), f: R(3.5, 8, 4, 7, 1.5) + R(16.5, 12, 4, 5.5, 1.5), s: R(10, 5.5, 4, 5.5, 1.5) },
  vprofile: { d: 'M4 3.5v17', f: R(6, 4.5, 14, 15, 3), s: R(5.5, 4.8, 6.5, 2.8, 1.4) + R(5.5, 8.8, 11.5, 2.8, 1.4) + R(5.5, 12.8, 15, 2.8, 1.4) + R(5.5, 16.8, 8.5, 2.8, 1.4) },
  comment: { d: NOTE, f: NOTE, s: R(8, 8.2, 8, 2, 1) + R(8, 11.5, 5, 2, 1) },
  pricerange: { d: 'M12 6v12M5 3.5h14M5 20.5h14', f: R(6, 6, 12, 12, 2.5), s: 'M12 5.2l3.4 3.6H8.6zM12 18.8l3.4-3.6H8.6z' },
  daterange: { d: 'M6 12h12M3.5 5v14M20.5 5v14', f: R(6, 6, 12, 12, 2.5), s: 'M5.2 12l3.6-3.4v6.8zM18.8 12l-3.6-3.4v6.8z' },
  marker: { d: 'M4.5 19.5l8-8', s: ARROW_HEAD_NE + dots(2.2, 4.5, 19.5) },
  markup: { d: 'M12 19.5v-8', f: R(9.5, 11, 5, 9, 2), s: ARROW_HEAD_UP },
  markdown: { d: 'M12 4.5v8', f: R(9.5, 4, 5, 9, 2), s: ARROW_HEAD_DN },
  pricelabel: { d: TAG, f: TAG, s: R(7.5, 9.8, 9, 2.4, 1.2) },
  pricenote: { d: 'M4 20l7.5-7.5' + R(11.5, 4.5, 9, 8, 2.5), f: R(11.5, 4.5, 9, 8, 2.5), s: dots(2.2, 4, 20) },
  callout: { d: CALLOUT, f: CALLOUT, s: R(7.5, 8.2, 9, 2.2, 1.1) },
  flag: { d: 'M5 20.5V4.5' + FLAG, f: FLAG, s: dots(1.6, 5, 20.5) },
  pin: { d: PIN, f: PIN, s: O(12, 9.8, 2.8) },
  regression: { d: 'M3.5 15L20.5 5.5M3.5 19.5l17-9.5M3.5 10.5L20.5 1', f: 'M3.5 10.5L20.5 1v9L3.5 19.5z' },
  flat: { d: 'M3.5 18L20.5 8.5M3.5 6h17', f: 'M3.5 6h17v2.5L3.5 18z' },
  disjoint: { d: 'M3.5 16L12 8.5M12 19.5l8.5-7.5', f: 'M3.5 16L12 8.5l8.5 3.5-8.5 7.5z', s: dots(2.1, 3.5, 16, 12, 8.5, 12, 19.5, 20.5, 12) },
  /** Gojek-style Pitchfork: soft filled channel wedge + bold stem + pivot orb. */
  pitchfork: { d: 'M4.5 18.5L19.5 9.5M10 6.8l10-1.5M10 19.8l10-3.2M10 6.8v13', f: 'M10 6.8l10-1.5v11.3l-10 3.2z', s: dots(2.6, 4.5, 18.5) },
  schiff: { d: 'M4 14.5l16-5M10 6.5l10-1.5M10 20l10-3.5M10 6.5v13.5M4 18.5v-8', f: 'M10 6.5l10-1.5v11.5L10 20z', s: dots(2.4, 4, 14.5) },
  mschiff: { d: 'M5.5 16l14.5-6.5M10 6.5l10-1.5M10 20l10-3.5M10 6.5v13.5M3.5 19.5l4-7', f: 'M10 6.5l10-1.5v11.5L10 20z', s: dots(2.4, 5.5, 16) },
  disk: { d: O(12, 12, 8.5), f: O(12, 12, 8.5), s: dots(2.4, 12, 12) },
  ellipse: { d: 'M2.8 12a9.2 6.5 0 1 0 18.4 0a9.2 6.5 0 1 0-18.4 0z', f: 'M2.8 12a9.2 6.5 0 1 0 18.4 0a9.2 6.5 0 1 0-18.4 0z', s: dots(2, 12, 12) },
  triangle: { d: 'M11.1 4.2c.4-.7 1.4-.7 1.8 0l7.8 13.6c.4.7-.1 1.6-.9 1.6H4.2c-.8 0-1.3-.9-.9-1.6z', f: 'M11.1 4.2c.4-.7 1.4-.7 1.8 0l7.8 13.6c.4.7-.1 1.6-.9 1.6H4.2c-.8 0-1.3-.9-.9-1.6z' },
  arc: { d: 'M4 18.5a8 11.5 0 0 1 16 0', f: 'M4 18.5a8 11.5 0 0 1 16 0z', s: dots(2.3, 4, 18.5, 20, 18.5) },
  curve: { d: 'M4 18.5Q8.5 3 20 9.5', f: 'M4 18.5Q8.5 3 20 9.5L18 18.5z', s: dots(2.3, 4, 18.5, 20, 9.5) },
  dcurve: { d: 'M4 17C7.2 3.5 12 3.5 12 12s4.8 8.5 8-5', s: dots(2.3, 4, 17, 20, 7) },
  cross: { d: 'M12 3.5v17M3.5 12h17', f: dots(4.5, 12, 12), s: dots(2.5, 12, 12) },
  trendray: { d: 'M6.5 17.5L20 4', f: dots(4.2, 5.5, 18.5), s: dots(2.6, 5.5, 18.5) },
  extended: { d: 'M3 21L21 3', s: dots(2.2, 7.5, 16.5, 16.5, 7.5) },
  infoline: { d: 'M4.5 19.5l8-8' + R(12.5, 3.5, 8, 6.8, 2.2), f: R(12.5, 3.5, 8, 6.8, 2.2), s: dots(2.2, 4.5, 19.5) },
  /** Gojek chunky vector arrow with solid filled rounded arrowhead + origin orb. */
  arrowline: { d: 'M5 19L15.5 8.5', f: dots(4, 5, 19), s: ARROW_HEAD_NE + dots(2.2, 5, 19) },
  highlighter: { d: 'M14.2 3.8l6 6-7.2 7.2H7v-6zM4 20.5h10', f: 'M14.2 3.8l6 6-7.2 7.2H7v-6z', s: R(4, 19, 10, 2.4, 1.2) },
  angle: { d: 'M4.5 18.5L19 5M4.5 18.5h15.5', f: 'M4.5 18.5L13 10.6a9.5 9.5 0 0 1 2.6 7.9z', s: dots(2.3, 4.5, 18.5) },
  ray: { d: 'M5.5 12h11', f: dots(4, 5, 12), s: 'M15.2 7.6l5.4 3.6c.6.4.6 1.2 0 1.6l-5.4 3.6c-.6.4-1.4 0-1.4-.8V8.4c0-.8.8-1.2 1.4-.8z' + dots(2.2, 5, 12) },
  /** Plump rounded squircle zone with 4 corner anchor dots. */
  rect: { d: R(3.8, 5.5, 16.4, 13, 3.5), f: R(3.8, 5.5, 16.4, 13, 3.5), s: dots(1.85, 5.2, 6.8, 18.8, 6.8, 5.2, 17.2, 18.8, 17.2) },
  /** Stacked Gojek-style pill bars for Fibonacci levels (golden middle highlight). */
  fib: { d: '', f: R(3, 4, 18, 3.2, 1.6) + R(3, 16.8, 18, 3.2, 1.6), s: R(3, 10.2, 18, 3.6, 1.8) + R(3, 4, 11, 3.2, 1.6) + R(3, 16.8, 14, 3.2, 1.6) },
  channel: { d: 'M3.5 15L15 5.5M9 18.5L20.5 9', f: 'M3.5 15L15 5.5l5.5 3.5L9 18.5z', s: dots(1.9, 3.5, 15, 20.5, 9) },
  /** The drawing tools: plump crayon over a curved stroke. */
  tools: { d: 'M14.5 3.2l3.3 3.3L9.5 14.8H6.2v-3.3zM3.5 20.5c3-2.5 5.5-2.5 8.5 0s5.5 2.5 8.5 0', f: 'M14.5 3.2l3.3 3.3L9.5 14.8H6.2v-3.3z', s: dots(1.8, 17.8, 6.5) },
  /** Plump horseshoe magnet with bold contrasting tip caps. */
  magnet: { d: MAGNET_U, f: MAGNET_U, s: R(4.8, 4.2, 4.6, 4.2, 1.3) + R(14.6, 4.2, 4.6, 4.2, 1.3) },
  /** Bold modern sans-serif rounded T inside a soft rounded text badge. */
  text: { d: 'M7.5 8.2h9M12 8.2v8.3', f: R(3.5, 3.5, 17, 17, 4.5), s: R(6.8, 7.2, 10.4, 2.6, 1.3) + R(10.7, 8, 2.6, 9.2, 1.3) },
  measure: {
    d: 'M4 16.5L16.5 4a1.4 1.4 0 0 1 2 0l1.5 1.5a1.4 1.4 0 0 1 0 2L7.5 20a1.4 1.4 0 0 1-2 0L4 18.5a1.4 1.4 0 0 1 0-2zM8 12.5l2 2M11 9.5l2 2M14 6.5l2 2',
    f: 'M4 16.5L16.5 4a1.4 1.4 0 0 1 2 0l1.5 1.5a1.4 1.4 0 0 1 0 2L7.5 20a1.4 1.4 0 0 1-2 0L4 18.5a1.4 1.4 0 0 1 0-2z',
  },
  /** Plump rounded directional badge for Long / Short. */
  long: { d: 'M12 19.5v-8', f: R(4, 4, 16, 16, 5), s: ARROW_HEAD_UP + R(10.6, 11.5, 2.8, 7.8, 1.4) },
  short: { d: 'M12 4.5v8', f: R(4, 4, 16, 16, 5), s: ARROW_HEAD_DN + R(10.6, 4.7, 2.8, 7.8, 1.4) },
  /** Plump Gojek paintbrush with solid teardrop nib + angled handle. */
  brush: { d: 'M11.2 13.8l7.6-8.2a1.6 1.6 0 0 1 2.3 0l.1.1a1.6 1.6 0 0 1 0 2.3L13 15.6', f: 'M11.2 13.8l7.6-8.2a1.6 1.6 0 0 1 2.3 0l.1.1a1.6 1.6 0 0 1 0 2.3L13 15.6z', s: BRUSH_TIP },
  trash: { d: 'M4 6.8h16M9.2 6.8V5.2A1.7 1.7 0 0 1 10.9 3.5h2.2a1.7 1.7 0 0 1 1.7 1.7v1.6' + TRASH_BODY + 'M10 11v5.5M14 11v5.5', f: TRASH_BODY },
  eraser: { d: 'M9 20h11M4.2 15.2l8.6-8.6a1.6 1.6 0 0 1 2.3 0l4.3 4.3a1.6 1.6 0 0 1 0 2.3L12.6 20H9z', f: 'M4.2 15.2l8.6-8.6a1.6 1.6 0 0 1 2.3 0l4.3 4.3a1.6 1.6 0 0 1 0 2.3L12.6 20H9z', s: 'M4.2 15.2l4.4-4.4 6 6L11.4 20H9z' },
  eye: { d: EYE, f: EYE, s: O(12, 12, 3.4) },
  eyeOff: { d: 'M3.2 3.2l17.6 17.6M10.5 6A10 10 0 0 1 12 5.8c6.4 0 9.8 6.2 9.8 6.2a17 17 0 0 1-3 3.6M6.5 7.6C3.8 9.2 2.2 12 2.2 12s3.4 6.2 9.8 6.2a9.7 9.7 0 0 0 4.5-1.1' },

  /* ── Interface ── */
  close: { d: 'M6.8 6.8l10.4 10.4M17.2 6.8L6.8 17.2' },
  /** Staggered Gojek-style rounded menu pills. */
  menu: { d: '', f: R(3.5, 4.5, 17, 15, 4), s: R(4, 5.5, 16, 2.8, 1.4) + R(4, 10.6, 13, 2.8, 1.4) + R(4, 15.7, 9.5, 2.8, 1.4) },
  plus: { d: 'M12 5.5v13M5.5 12h13', f: O(12, 12, 9) },
  section: { d: 'M4 6h16M4 6v12M9 12h11M9 18h11' },
  search: { d: O(10.8, 10.8, 6.6) + 'M20 20l-4.2-4.2', f: O(10.8, 10.8, 6.6) },
  chevron: { d: 'M6.8 9.6l5.2 5.2 5.2-5.2' },
  up: { d: 'M6.8 14.4L12 9.2l5.2 5.2' },
  down: { d: 'M6.8 9.6l5.2 5.2 5.2-5.2' },
  check: { d: 'M5.2 12.6l4.4 4.4L19 7.5' },
  filter: { d: FUNNEL, f: FUNNEL },
  maximize: { d: 'M4 9V6.5A2.5 2.5 0 0 1 6.5 4H9M15 4h2.5A2.5 2.5 0 0 1 20 6.5V9M20 15v2.5a2.5 2.5 0 0 1-2.5 2.5H15M9 20H6.5A2.5 2.5 0 0 1 4 17.5V15' },
  minimize: { d: 'M9 4v2.5A2.5 2.5 0 0 1 6.5 9H4M15 4v2.5A2.5 2.5 0 0 0 17.5 9H20M20 15h-2.5a2.5 2.5 0 0 0-2.5 2.5V20M4 15h2.5A2.5 2.5 0 0 1 9 17.5V20' },
  expand: { d: 'M14 10l6-6M15 4h5v5M10 14l-6 6M4 15v5h5' },
  collapse: { d: 'M20 4l-6 6M14 5v5h5M4 20l6-6M5 14h5v5' },
  splitRight: { d: R(3.5, 4.5, 17, 15, 3.5) + 'M12 4.5v15', f: 'M12 4.5h5a3.5 3.5 0 0 1 3.5 3.5v8a3.5 3.5 0 0 1-3.5 3.5H12z' },
  splitDown: { d: R(3.5, 4.5, 17, 15, 3.5) + 'M3.5 12h17', f: 'M3.5 12h17v4a3.5 3.5 0 0 1-3.5 3.5H7A3.5 3.5 0 0 1 3.5 16z' },
  layout: { d: R(3.5, 4, 17, 16, 4) + 'M11 4v16M11 12h9.5', f: 'M7.5 4H11v16H7.5A4 4 0 0 1 3.5 16V8a4 4 0 0 1 4-4z' },
  grid: { d: R(3.5, 3.5, 17, 17, 4) + 'M3.5 9.2h17M3.5 14.8h17M9.2 3.5v17M14.8 3.5v17', f: 'M9.2 9.2h5.6v5.6H9.2z' },
  copy: { d: R(8.5, 8.5, 12, 12, 3) + 'M15.5 8.5V6.5A3 3 0 0 0 12.5 3.5h-6A3 3 0 0 0 3.5 6.5v6A3 3 0 0 0 6.5 15.5h2', f: R(8.5, 8.5, 12, 12, 3) },
  folder: { d: FOLDER + 'M3.5 10h17', f: FOLDER },
  /** Plump Gojek stacked cards for layers/object tree. */
  layers: { d: 'M3.5 12.4l8.5 4.4 8.5-4.4M3.5 16.4l8.5 4.4 8.5-4.4', f: 'M3.5 12.4l8.5 4.4 8.5-4.4-8.5-4.4z', s: 'M11.3 3.4c.4-.2 1-.2 1.4 0l7.8 4c.6.3.6 1.1 0 1.4l-7.8 4c-.4.2-1 .2-1.4 0l-7.8-4c-.6-.3-.6-1.1 0-1.4z' },
  settings: { d: GEAR + O(12, 12, 3.2), f: GEAR + O(12, 12, 3.2) },
  command: { d: R(3, 4.5, 18, 15, 4) + 'M7.5 9.5l3 2.5-3 2.5M13 14.5h3.5', f: R(3, 4.5, 18, 15, 4) },
  keyboard: { d: R(2.5, 6, 19, 12, 3.5) + 'M8 14.5h8', f: R(2.5, 6, 19, 12, 3.5), s: dots(1.2, 6.5, 10, 10, 10, 14, 10, 17.5, 10) },
  indicators: { d: 'M4 15.5l4.5-5 4 3.5 7.5-8', f: 'M4 15.5l4.5-5 4 3.5 7.5-8V20H4z', s: dots(2.1, 8.5, 10.5, 12.5, 14, 20, 6) },
  pulse: { d: 'M3 12h3.5l2.5-6 5 12 2.5-6H21', f: O(12, 12, 8.5), s: dots(2.2, 20.5, 12) },
  replay: { d: 'M11.5 6.5v11L4.2 12zM20 6.5v11L12.7 12z', f: 'M11.5 6.5v11L4.2 12zM20 6.5v11L12.7 12z' },
  flask: { d: 'M9 3.2h6M10 3.2v5.8L4.6 18.2A2.1 2.1 0 0 0 6.4 21h11.2a2.1 2.1 0 0 0 1.8-2.8L14 9V3.2', f: 'M7 14.5h10l2.4 3.7A2.1 2.1 0 0 1 17.6 21H6.4a2.1 2.1 0 0 1-1.8-2.8z', s: dots(1.3, 10.5, 17.5, 14, 16.5) },
  play: { d: PLAY, f: PLAY },
  pause: { d: R(6.2, 4.8, 3.8, 14.4, 1.8) + R(14, 4.8, 3.8, 14.4, 1.8), f: R(6.2, 4.8, 3.8, 14.4, 1.8) + R(14, 4.8, 3.8, 14.4, 1.8) },
  stepForward: { d: 'M5.8 5.5v13L15.8 12zM18.8 5v14', f: 'M5.8 5.5v13L15.8 12z' },
  realTime: { d: 'M3 6.5v11L10 12zM11 6.5v11L18 12zM21 5v14', f: 'M3 6.5v11L10 12zM11 6.5v11L18 12z' },
  reset: { d: 'M4.5 12a7.5 7.5 0 1 0 2.2-5.4M4 4.2v4.8h4.8', f: O(12, 12, 7.5) },
  link: { d: 'M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1' },
  server: { d: R(4, 3.8, 16, 6.8, 2.5) + R(4, 13.4, 16, 6.8, 2.5) + 'M12 7.2h4M12 16.8h4', f: R(4, 3.8, 16, 6.8, 2.5) + R(4, 13.4, 16, 6.8, 2.5), s: dots(1.5, 8, 7.2, 8, 16.8) },
  database: { d: DB_TOP + 'M4.5 6.8v10.6c0 1.8 3.4 3.2 7.5 3.2s7.5-1.4 7.5-3.2V6.8M4.5 12.2c0 1.8 3.4 3.2 7.5 3.2s7.5-1.4 7.5-3.2', f: DB_TOP },
  shield: { d: SHIELD + 'M8.8 12l2.3 2.3 4.3-4.3', f: SHIELD },
  alarm: { d: O(12, 13, 7.5) + 'M12 9.5V13l2.5 2M4 6l3-2.5M20 6l-3-2.5', f: O(12, 13, 7.5) },
  bell: { d: BELL + 'M10 21h4', f: BELL, s: O(12, 20.2, 1.7) },
  bolt: { d: BOLT, f: BOLT },
  camera: { d: CAMERA, f: CAMERA, s: O(12, 13.2, 3.6) + dots(1.2, 17.3, 9.6) },
  info: { d: O(12, 12, 9) + 'M12 11v5.2', f: O(12, 12, 9), s: dots(1.5, 12, 7.7) },
  help: { d: O(12, 12, 9) + 'M9.4 9.5a2.7 2.7 0 0 1 5.2.9c0 1.6-2.6 2-2.6 3.3', f: O(12, 12, 9), s: dots(1.5, 12, 17) },
  more: { d: '', s: dots(2.1, 5.5, 12, 12, 12, 18.5, 12) },
  grip: { d: '', s: dots(1.6, 9, 6.5, 15, 6.5, 9, 12, 15, 12, 9, 17.5, 15, 17.5) },
  gamma: { d: 'M4.5 6l5.5 10L16 6M10 16l-2.5 5M18 12h3.5', f: 'M4.5 6l5.5 10L16 6z', s: dots(2, 10, 16) },
  pencil: { d: PENCIL + 'M13.6 7.1l3.3 3.3', f: PENCIL },
  /** Plump rounded pill-curve Undo / Redo arrows. */
  undo: { d: 'M7 9.2h7.8a5.4 5.4 0 0 1 0 10.8H11', s: 'M9.8 5.2L4.2 8.7c-.5.3-.5 1 0 1.4l5.6 3.5c.6.4 1.4 0 1.4-.7V5.9c0-.7-.8-1.1-1.4-.7z' },
  redo: { d: 'M17 9.2H9.2a5.4 5.4 0 0 0 0 10.8H13', s: 'M14.2 5.2l5.6 3.5c.5.3.5 1 0 1.4l-5.6 3.5c-.6.4-1.4 0-1.4-.7V5.9c0-.7.8-1.1 1.4-.7z' },
  sort: { d: 'M7 4.5v15M4 16.5l3 3 3-3M14 6.5h6M14 11.5h4.5M14 16.5h2.5' },
  swap: { d: 'M7.5 19.5V5.5M4.2 8.8L7.5 5.5l3.3 3.3M16.5 4.5v14M13.2 15.2l3.3 3.3 3.3-3.3' },
  gift: {
    d: 'M4.5 11h15v7.5a2.2 2.2 0 0 1-2.2 2.2H6.7a2.2 2.2 0 0 1-2.2-2.2z' + R(3, 7, 18, 4.2, 1.8) + 'M12 7v13.7M12 7C11 4.5 8.5 3 7.2 4.3S8.5 7 12 7zM12 7c1-2.5 3.5-4 4.8-2.7S15.5 7 12 7z',
    f: R(3, 7, 18, 4.2, 1.8),
  },
  external: { d: 'M14 4h6v6M20 4l-8.5 8.5M18 14v3.5a2.5 2.5 0 0 1-2.5 2.5h-9A2.5 2.5 0 0 1 4 17.5v-9A2.5 2.5 0 0 1 6.5 6H10' },
  download: { d: 'M12 4v11.5M7.5 11.5L12 16l4.5-4.5M4.5 17.5v1a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2v-1' },
  ice: { d: 'M12 2L12 22M3.3 7L20.7 17M3.3 17L20.7 7M12 6.4L10 4.2M12 6.4L14 4.2M7.2 9.2L4.2 9.8M7.2 9.2L6.2 6.3M7.2 14.8L6.2 17.7M7.2 14.8L4.2 14.2M12 17.6L14 19.8M12 17.6L10 19.8M16.8 14.8L19.8 14.2M16.8 14.8L17.8 17.7M16.8 9.2L17.8 6.3M16.8 9.2L19.8 9.8' },
  star: { d: STAR, f: STAR },
  user: { d: O(12, 7.5, 4) + 'M4.5 20.5v-.8A4.7 4.7 0 0 1 9.2 15h5.6a4.7 4.7 0 0 1 4.7 4.7v.8', f: O(12, 7.5, 4) + 'M4.5 20.5v-.8A4.7 4.7 0 0 1 9.2 15h5.6a4.7 4.7 0 0 1 4.7 4.7v.8z' },
  send: { d: 'M20.5 3.5L10.5 13.5' + PLANE, f: PLANE },
  chat: { d: BUBBLE, f: BUBBLE, s: dots(1.4, 8.2, 11.8, 12.2, 11.8, 16.2, 11.8) },
  smile: { d: O(12, 12, 9) + 'M8.5 14.5a4.5 4.5 0 0 0 7 0', f: O(12, 12, 9), s: dots(1.5, 9, 9.8, 15, 9.8) },
  droplet: { d: DROP, f: DROP },
  flame: { d: FLAME, f: FLAME },
  palette: { d: PALETTE, f: PALETTE, s: dots(1.6, 7.8, 11, 10.6, 7.2, 15.2, 7.8) },
  type: { d: 'M3.5 18.5L8.2 6h.6l4.7 12.5M5.3 14h6.4' + O(17.5, 15.8, 2.7) + 'M20.2 12.6v5.9' },
  crosshair: { d: O(12, 12, 7.5) + 'M12 2.5v5M12 16.5v5M2.5 12h5M16.5 12h5', f: O(12, 12, 7.5), s: dots(2, 12, 12) },
  axes: { d: 'M5.5 3.5V18.5H20.5M3 7h2.5M3 11h2.5M3 15h2.5M9.5 21v-2.5M13.5 21v-2.5M17.5 21v-2.5' },
  sound: { d: SPEAKER + 'M16.5 9a4 4 0 0 1 0 6M19 6.5a7.5 7.5 0 0 1 0 11', f: SPEAKER },
  /** Plump rounded candlesticks. */
  candles: { d: 'M7 3.5v3M7 16.5v4M17 4.5V8M17 14.5V19' + R(4.8, 6.5, 4.4, 10, 1.8) + R(14.8, 8, 4.4, 6.5, 1.8), f: R(4.8, 6.5, 4.4, 10, 1.8), s: R(14.8, 8, 4.4, 6.5, 1.8) },
  linechart: { d: 'M3.5 17l5-5.5 4 3 8-8.5', f: 'M3.5 17l5-5.5 4 3 8-8.5V20h-17z', s: dots(2, 20.5, 6) },
  footprint: { d: R(3.5, 3.5, 17, 17, 3.5) + 'M12 3.5v17M3.5 9.2h17M3.5 14.8h17', f: 'M12 9.2h8.5v5.6H12z' },
  tpo: { d: '', f: R(3.5, 3.5, 17, 17, 3.5), s: R(4, 4.2, 5.5, 2.8, 1.4) + R(4, 8.3, 10.5, 2.8, 1.4) + R(4, 12.4, 15.5, 2.8, 1.4) + R(4, 16.5, 8.5, 2.8, 1.4) },
  list: { d: 'M9.8 6.5H20M9.8 12H20M9.8 17.5H20', s: dots(2, 5, 6.5, 5, 12, 5, 17.5) },
  levels: { d: '', s: R(4, 4.6, 16, 2.8, 1.4) + R(4, 9.2, 11.5, 2.8, 1.4) + R(4, 13.8, 14, 2.8, 1.4) + R(4, 18.2, 8.5, 2.8, 1.4) },
  book: { d: 'M12 3.5v17', f: R(4, 4.5, 16, 15, 3), s: R(13.5, 5, 5.8, 2.8, 1.4) + R(13.5, 9.1, 7.6, 2.8, 1.4) + R(4.2, 12.4, 6.2, 2.8, 1.4) + R(6.8, 16.6, 3.6, 2.8, 1.4) },
  tape: { d: RECEIPT + 'M8.5 8.2h7M8.5 11.6h7M8.5 15h4', f: RECEIPT },
  wallet: { d: R(3.5, 7, 17, 12.5, 3) + 'M6.5 7l8.6-3a1.5 1.5 0 0 1 2 1.4V7M20.5 10.5h-3.7a2.75 2.75 0 0 0 0 5.5h3.7', f: R(3.5, 7, 17, 12.5, 3), s: dots(1.4, 16.8, 13.25) },
  signal: { d: 'M8.5 8.5a5 5 0 0 0 0 7M15.5 8.5a5 5 0 0 1 0 7M5.5 5.5a9.2 9.2 0 0 0 0 13M18.5 5.5a9.2 9.2 0 0 1 0 13', f: O(12, 12, 5.2), s: dots(2.4, 12, 12) },
  calendar: { d: R(3.5, 5, 17, 15.5, 3.5) + 'M3.5 10h17M8 3v4M16 3v4', f: 'M3.5 8.5A3.5 3.5 0 0 1 7 5h10a3.5 3.5 0 0 1 3.5 3.5V10h-17z', s: R(7, 13, 3.6, 3.6, 1.2) },
  journal: { d: R(5, 3, 14, 18, 3) + 'M9.2 3v18M12.5 8.2h3.5M12.5 11.8h3.5', f: 'M8 3h1.2v18H8a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3z' },
  target: { d: O(12, 12, 8.6) + O(12, 12, 4.6), f: O(12, 12, 8.6) + O(12, 12, 4.6), s: dots(2.1, 12, 12) },
} satisfies Record<string, Glyph>;

export type IconName = keyof typeof ICONS;

export function Icon(props: { name: IconName; size?: number; stroke?: number; fill?: boolean }) {
  const g = (): Glyph => ICONS[props.name];
  return (
    <svg
      class="ic"
      width={props.size ?? 14}
      height={props.size ?? 14}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width={props.stroke ?? 2.2}
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <path class="ic-duo" d={g().f ?? ''} fill="currentColor" fill-rule="evenodd" stroke="none" />
      <path d={g().d} fill={props.fill ? 'currentColor' : 'none'} />
      <path d={g().s ?? ''} fill="currentColor" stroke="none" />
    </svg>
  );
}

/** The tile colours, from the custom palette (#FCF5EF, #FEA735, #FE7235, #00C3FF, #0077FF). */
export type Tone = 'cream' | 'amber' | 'orange' | 'cyan' | 'blue' | 'sunset';

/** The colour each glyph wears in a tile, unless told otherwise. */
export const ICON_TONE: Partial<Record<IconName, Tone>> = {
  pointer: 'blue', list: 'blue', layout: 'blue', levels: 'blue', command: 'blue', info: 'blue', menu: 'blue', tools: 'blue', layers: 'blue', flask: 'blue', pitchfork: 'blue',
  candles: 'cyan', tpo: 'cyan', linechart: 'cyan', footprint: 'cyan', book: 'cyan', tape: 'cyan', vprofile: 'cyan', avwap: 'cyan', grid: 'cyan', database: 'cyan', server: 'cyan', swap: 'cyan', plus: 'cyan', long: 'cyan', wallet: 'cyan',
  star: 'amber', bell: 'amber', alarm: 'amber', calendar: 'amber', sound: 'amber', gamma: 'amber', replay: 'amber', signal: 'amber',
  bolt: 'orange', crosshair: 'orange', shield: 'orange', short: 'orange', magnet: 'orange', trash: 'orange', eraser: 'orange', target: 'orange', rect: 'orange', flame: 'orange',
  indicators: 'sunset', pulse: 'sunset', journal: 'sunset', brush: 'sunset', palette: 'sunset', droplet: 'sunset', pencil: 'sunset', axes: 'sunset',
  settings: 'cream', keyboard: 'cream', undo: 'cream', redo: 'cream', text: 'cream', camera: 'cream', help: 'cream', user: 'cream', type: 'cream',
};

/** A glyph in a tinted squircle tile; fills with a vibrant palette gradient on active rows (`.cur`, `.on`). */
export function IconTile(props: { name: IconName; tone?: Tone; size?: number; fill?: boolean; compact?: boolean }) {
  return (
    <span class="gtile" classList={{ sm: !!props.compact }} data-tone={props.tone ?? ICON_TONE[props.name] ?? 'cream'}>
      <Icon name={props.name} size={props.size ?? 16} fill={props.fill} />
    </span>
  );
}

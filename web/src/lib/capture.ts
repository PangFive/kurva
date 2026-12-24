/**
 * Chart screenshot capture, clipboard copy, and PNG download.
 *
 * The engine draws the chart again into offscreen canvases at any requested
 * width — fast preview width for the Share modal, or 4K (3840px) for final
 * Copy/Download exports. Clipboard writes start synchronously inside the user
 * gesture with a Promise<Blob> so Safari and Chromium both allow them.
 */
import { call } from '../engine/client';
import { errorText } from './api';
import { readPref, writePref } from './prefs';
import { toast } from './toasts';

/** Across (or tall on portrait screens), in pixels: 4K, the resolution of a screenshot worth keeping. */
export const CAPTURE_WIDE = 3840;

export interface SharePrefs {
  watermark: boolean;
  fills: boolean;
  positions: boolean;
  orders: boolean;
}

const SHARE_PREF_KEY = 'sharePrefs';

export function loadSharePrefs(): SharePrefs {
  try {
    const raw = readPref(SHARE_PREF_KEY);
    if (raw) {
      const p = JSON.parse(raw) as Partial<SharePrefs>;
      return {
        watermark: p.watermark !== false,
        fills: p.fills !== false,
        positions: p.positions !== false,
        orders: p.orders !== false,
      };
    }
  } catch {
    // Ignore malformed saved prefs.
  }
  return { watermark: true, fills: true, positions: true, orders: true };
}

export function saveSharePrefs(p: SharePrefs): void {
  writePref(SHARE_PREF_KEY, JSON.stringify(p));
}

export function downloadBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = pngName(name);
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

export const canWriteImageClipboard = (): boolean =>
  typeof ClipboardItem === 'function' && typeof navigator.clipboard?.write === 'function';

const pngName = (name: string): string => (name.toLowerCase().endsWith('.png') ? name : `${name}.png`);

/** Metadata painted onto a chart screenshot (see capture-title.ts). */
export interface CaptureTitle {
  symbol: string;
  /** Timeframe label, e.g. "5m", "1h". */
  timeframe: string;
  /** Venue / exchange display label, e.g. "Binance Perp". */
  venue: string;
  /** Full detail string (timeframe + TPO + venue) for top-left header. */
  detail: string;
  /** The bar's prices and its change, as the legend shows them; empty for none. */
  ohlc: string;
  change: string;
  up: boolean;
  /** When the picture was taken, or the replay's time. */
  time: string;
  /** Where the logo sits on the live chart (CSS pixels); fallback bottom-left when absent. */
  mark?: { x: number; y: number };
  /** Whether to draw the bottom-left symbol watermark beside the logo (default true). */
  watermark?: boolean;
}

export interface CaptureHide {
  fills?: boolean;
  positions?: boolean;
  orders?: boolean;
}

export interface RawChartShot {
  picture: ImageBitmap;
  px: number;
}

/** Capture a frozen raw chart bitmap from the engine worker at `wide` pixels. */
export function captureRawChart(slot: string, wide = CAPTURE_WIDE, hide?: CaptureHide): Promise<RawChartShot> {
  return call('capture', { id: slot, wide, mark: false, hide });
}

/** Composite the header + optional bottom-left watermark onto a captured bitmap and encode PNG. */
export async function compositeChartBlob(shot: RawChartShot, title: CaptureTitle, closeBitmap = true): Promise<Blob> {
  const { titled } = await import('./capture-title');
  return titled(shot, title, closeBitmap);
}

/** Render a chart snapshot from the engine worker and composite its title & watermark. */
export async function renderChartBlob(
  slot: string,
  title: CaptureTitle,
  wide = CAPTURE_WIDE,
  hide?: CaptureHide,
): Promise<Blob> {
  const [shot, { titled }] = await Promise.all([
    captureRawChart(slot, wide, hide),
    import('./capture-title'),
  ]);
  return titled(shot, title, true);
}

/** Copy a PNG blob (or promise of one, preserving gesture activation) to the clipboard. */
export function copyChartBlob(blob: Blob | Promise<Blob>): Promise<boolean> {
  if (!canWriteImageClipboard()) return Promise.resolve(false);
  try {
    return navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })]).then(
      () => true,
      () => false,
    );
  } catch {
    return Promise.resolve(false);
  }
}

/**
 * Direct quick-save (Shift+click or Shift+Alt+K): saves a 4K PNG and copies
 * to the clipboard unless `save` requests file-only.
 */
export function captureChart(slot: string, name: string, title: CaptureTitle, save = false): void {
  const fileName = pngName(name);
  const picture = renderChartBlob(slot, title, CAPTURE_WIDE);
  const failed = (e: unknown) => toast({ tone: 'warn', title: 'Picture not taken', body: errorText(e) });
  const copied = save ? Promise.resolve(false) : copyChartBlob(picture);
  picture.then(
    (blob) => {
      downloadBlob(blob, fileName);
      copied.then((ok) =>
        toast(
          {
            tone: 'info',
            title: 'Chart saved',
            body: ok ? 'Saved as PNG and copied to the clipboard.' : 'Saved as PNG.',
          },
          4_000,
        ),
      );
    },
    failed,
  );
}

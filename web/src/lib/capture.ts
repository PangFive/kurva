/**
 * A picture of a chart, saved as a PNG and copied to the clipboard in one press.
 *
 * The engine draws the chart again into canvases of its own, so the picture is
 * as large as asked for however small the panel is — 4K across by default. Every
 * press downloads the PNG file once the picture resolves. When the browser allows
 * image clipboard writes (and `save` is not set to skip the clipboard), the
 * clipboard item is also started while the click is still in hand, because
 * Safari only allows a write that starts in the gesture, and it takes the
 * promise of the picture rather than the picture itself.
 */
import { call } from '../engine/client';
import { errorText } from './api';
import { toast } from './toasts';

/** Across, in pixels: 4K, the width of a screenshot worth keeping. */
export const CAPTURE_WIDE = 3840;

function keep(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

const canWrite = (): boolean => typeof ClipboardItem === 'function' && typeof navigator.clipboard?.write === 'function';

const pngName = (name: string): string => (name.toLowerCase().endsWith('.png') ? name : `${name}.png`);

/** What a picture says it is of, top left: see capture-title. */
export interface CaptureTitle {
  symbol: string;
  /** Its timeframe and exchange, as the legend has them. */
  detail: string;
  /** The bar's prices and its change, as the legend shows them; empty for none. */
  ohlc: string;
  change: string;
  up: boolean;
  /** When the picture was taken, or the replay's time. */
  time: string;
  /** Where the owl goes, as the live chart has it (CSS pixels); none where the pane is too small. */
  mark?: { x: number; y: number };
}

/**
 * Save the chart in `slot` as a PNG called `name`, and also copy it to the
 * clipboard when the browser allows unless `save` requests file-only.
 */
export function captureChart(slot: string, name: string, title: CaptureTitle, save = false): void {
  const fileName = pngName(name);
  const picture = Promise.all([call('capture', { id: slot, wide: CAPTURE_WIDE, mark: false }), import('./capture-title')]).then(([shot, { titled }]) => titled(shot, title));
  const failed = (e: unknown) => toast({ tone: 'warn', title: 'Picture not taken', body: errorText(e) });
  let copied: Promise<boolean> = Promise.resolve(false);
  if (!save && canWrite()) {
    try {
      copied = navigator.clipboard.write([new ClipboardItem({ 'image/png': picture })]).then(
        () => true,
        () => false,
      );
    } catch {
      copied = Promise.resolve(false);
    }
  }
  picture.then(
    (blob) => {
      keep(blob, fileName);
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

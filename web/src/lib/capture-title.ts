/**
 * A chart picture's title, in its top-left corner where the legend stands on
 * screen: the market, its timeframe and exchange, the bar's prices, and when
 * the picture was taken — a picture passed on says what it is of. Drawn on
 * the page, in its own font and colours, and only then made a PNG. Loaded
 * with the first picture.
 */
import type { CaptureTitle } from './capture';

/** A theme colour as the canvas can take it: the variable worked out on an element. */
function themed(name: string, fallback: string): string {
  const probe = document.createElement('span');
  probe.style.color = `var(${name}, ${fallback})`;
  document.body.append(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  return color || fallback;
}

/** The owl, as the live chart shows it; none if it will not load. */
async function owl(): Promise<HTMLImageElement | null> {
  const img = new Image();
  img.src = '/mark.svg';
  return img.decode().then(() => img, () => null);
}

export async function titled({ picture, px }: { picture: ImageBitmap; px: number }, title: CaptureTitle): Promise<Blob> {
  const mark = title.mark ? await owl() : null;
  const canvas = document.createElement('canvas');
  canvas.width = picture.width;
  canvas.height = picture.height;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('this browser will not draw the picture');
  ctx.drawImage(picture, 0, 0);
  picture.close();
  ctx.scale(px, px);
  const family = getComputedStyle(document.body).fontFamily || 'monospace';
  const text = themed('--text', '#dbdbdb');
  // Muted and dim are the text over the surface, as the page mixes them: drawn faded over the box.
  type Run = { text: string; size: number; bold?: boolean; color: string; alpha?: number };
  const lines: Run[][] = [
    [
      { text: title.symbol, size: 15, bold: true, color: text },
      { text: `  ${title.detail}`, size: 12, color: text, alpha: 0.6 },
    ],
    ...(title.ohlc
      ? [
          [
            { text: title.ohlc, size: 11.5, color: text, alpha: 0.6 },
            { text: ` ${title.change}`, size: 11.5, color: themed(title.up ? '--bull' : '--bear', title.up ? '#22ab94' : '#f23645') },
          ],
        ]
      : []),
    [{ text: title.time, size: 11, color: text, alpha: 0.42 }],
  ];
  const font = (run: Run) => `${run.bold ? 700 : 400} ${run.size}px ${family}`;
  const heights = lines.map((line) => Math.max(...line.map((r) => r.size)) * 1.35);
  const width = Math.max(
    ...lines.map((line) =>
      line.reduce((sum, run) => {
        ctx.font = font(run);
        return sum + ctx.measureText(run.text).width;
      }, 0),
    ),
  );
  const [x, y, padX, padY] = [8, 8, 10, 7];
  const box = { w: width + padX * 2, h: heights.reduce((a, b) => a + b, 0) + padY * 2 };
  ctx.beginPath();
  ctx.roundRect(x, y, box.w, box.h, 5);
  ctx.globalAlpha = 0.9;
  ctx.fillStyle = themed('--surface', '#171717');
  ctx.fill();
  ctx.globalAlpha = 1;
  ctx.lineWidth = 1;
  ctx.strokeStyle = themed('--border', '#2e2e2e');
  ctx.stroke();
  ctx.textBaseline = 'middle';
  let top = y + padY;
  lines.forEach((line, i) => {
    let left = x + padX;
    const middle = top + heights[i]! / 2;
    for (const run of line) {
      ctx.font = font(run);
      ctx.fillStyle = run.color;
      ctx.globalAlpha = run.alpha ?? 1;
      ctx.fillText(run.text, left, middle);
      left += ctx.measureText(run.text).width;
    }
    top += heights[i]!;
  });
  // The owl, where the live chart has it (the engine leaves it out of the picture), and the name beside it.
  ctx.globalAlpha = 1;
  if (mark && title.mark) signed(ctx, mark, title.mark.x, title.mark.y, family, text);
  return new Promise((resolve, reject) => canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('the picture was not made'))), 'image/png'));
}

/** The wordmark's size in a picture, in CSS pixels. */
const NAME_PX = 13;

/** The mark in the 34px box the live chart gives it, and MyTerminal to its right as the top bar writes it. */
function signed(ctx: CanvasRenderingContext2D, mark: HTMLImageElement, x: number, y: number, family: string, color: string): void {
  const size = 26;
  const middle = y + 17;
  ctx.drawImage(mark, x + 4, middle - size / 2, size, size);
  const left = x + 38;
  ctx.textBaseline = 'middle';
  ctx.textAlign = 'left';
  ctx.font = `700 ${NAME_PX}px Inter, 'Segoe UI', system-ui, ${family}`;
  ctx.fillStyle = themed('--primary', '#2962ff');
  ctx.fillText('My', left, middle);
  const w = ctx.measureText('My').width;
  ctx.fillStyle = color;
  ctx.fillText('Terminal', left + w, middle);
}

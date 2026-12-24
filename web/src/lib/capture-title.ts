/**
 * Composites a clean header and bottom-left OpenMarket-style symbol watermark
 * onto a chart screenshot captured from the engine worker, then encodes PNG.
 */
import type { CaptureTitle } from './capture';

/** Resolve a CSS custom property into a canvas-ready colour string. */
function themed(name: string, fallback: string): string {
  const probe = document.createElement('span');
  probe.style.color = `var(${name}, ${fallback})`;
  document.body.append(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  return color || fallback;
}

/** Muara's M-wave mark, cached after first decode. */
let cachedMark: Promise<HTMLImageElement | null> | null = null;
function loadMark(): Promise<HTMLImageElement | null> {
  if (!cachedMark) {
    cachedMark = new Promise((resolve) => {
      const img = new Image();
      img.src = '/muara-logo.png?v=6';
      img.decode().then(() => resolve(img), () => resolve(null));
    });
  }
  return cachedMark;
}

export async function titled(
  { picture, px }: { picture: ImageBitmap; px: number },
  title: CaptureTitle,
  closeBitmap = true,
): Promise<Blob> {
  const mark = await loadMark();
  const canvas = document.createElement('canvas');
  canvas.width = picture.width;
  canvas.height = picture.height;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('this browser will not draw the picture');
  ctx.drawImage(picture, 0, 0);
  const cssW = picture.width / px;
  const cssH = picture.height / px;
  if (closeBitmap) picture.close();

  ctx.scale(px, px);
  const family = getComputedStyle(document.body).fontFamily || 'Inter, system-ui, sans-serif';
  const uiFamily = `'Inter', 'Segoe UI', system-ui, ${family}`;
  const text = themed('--text', '#ededf0');
  const isLight = document.documentElement.dataset.scheme === 'light';

  // ---- Top-left clean borderless header (OpenMarket-style, no heavy card box) ----
  type Run = { text: string; size: number; weight?: number; color: string; alpha?: number };
  const lines: Run[][] = [
    [
      { text: title.symbol, size: 14, weight: 700, color: text, alpha: 0.94 },
      { text: `  ${title.detail}`, size: 11.5, weight: 500, color: text, alpha: 0.56 },
    ],
    ...(title.ohlc
      ? [
          [
            { text: title.ohlc, size: 11, weight: 400, color: text, alpha: 0.52 },
            { text: ` ${title.change}`, size: 11, weight: 500, color: themed(title.up ? '--bull' : '--bear', title.up ? '#22ab94' : '#f23645'), alpha: 0.92 },
          ],
        ]
      : []),
    [{ text: title.time, size: 10.5, weight: 400, color: text, alpha: 0.38 }],
  ];

  ctx.save();
  ctx.textBaseline = 'middle';
  ctx.textAlign = 'left';
  ctx.shadowColor = isLight ? 'rgba(255,255,255,0.75)' : 'rgba(0,0,0,0.72)';
  ctx.shadowBlur = 4;
  ctx.shadowOffsetY = 1;

  let top = 12;
  for (const line of lines) {
    const lineH = Math.max(...line.map((r) => r.size)) * 1.38;
    let left = 12;
    const middle = top + lineH / 2;
    for (const run of line) {
      ctx.font = `${run.weight ?? 400} ${run.size}px ${uiFamily}`;
      ctx.fillStyle = run.color;
      ctx.globalAlpha = run.alpha ?? 1;
      ctx.fillText(run.text, left, middle);
      left += ctx.measureText(run.text).width;
    }
    top += lineH;
  }
  ctx.restore();

  // ---- Bottom-left brand mark + OpenMarket-style symbol watermark ----
  // Anchor inside the bottom-left of the price pane (just above the time axis).
  const markX = title.mark ? title.mark.x : 12;
  const markY = title.mark ? title.mark.y : Math.max(48, cssH - 60);
  const logoSize = 24;
  const logoCenterY = markY + 17;

  if (title.watermark !== false) {
    drawBottomLeftWatermark(ctx, {
      x: markX + (mark ? logoSize + 14 : 4),
      baselineY: markY + 30,
      maxWidth: Math.max(120, cssW - markX - 140),
      symbol: title.symbol,
      timeframe: title.timeframe,
      venue: title.venue,
      family: uiFamily,
      color: text,
      isLight,
    });
  }

  if (mark) {
    ctx.save();
    ctx.globalAlpha = 0.92;
    const lx = markX + 2;
    const ly = logoCenterY - logoSize / 2;
    ctx.beginPath();
    ctx.roundRect(lx, ly, logoSize, logoSize, 6);
    ctx.clip();
    ctx.drawImage(mark, lx, ly, logoSize, logoSize);
    ctx.restore();
  }

  return new Promise((resolve, reject) =>
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('the picture was not made'))), 'image/png'),
  );
}

/**
 * OpenMarket-style bottom-left symbol watermark:
 * faint uppercase venue/asset caption above, big bold semi-transparent symbol
 * with timeframe beside it sitting neatly along the bottom-left plot edge.
 */
function drawBottomLeftWatermark(
  ctx: CanvasRenderingContext2D,
  o: {
    x: number;
    baselineY: number;
    maxWidth: number;
    symbol: string;
    timeframe: string;
    venue: string;
    family: string;
    color: string;
    isLight: boolean;
  },
): void {
  ctx.save();
  ctx.textAlign = 'left';
  ctx.textBaseline = 'alphabetic';

  // Fit symbol + timeframe smoothly inside available width.
  let symPx = Math.max(26, Math.min(48, Math.round(o.maxWidth * 0.085)));
  let tfPx = Math.round(symPx * 0.48);
  const gap = Math.round(symPx * 0.28);

  const measurePair = () => {
    ctx.font = `700 ${symPx}px ${o.family}`;
    const sw = ctx.measureText(o.symbol).width;
    ctx.font = `500 ${tfPx}px ${o.family}`;
    const tw = o.timeframe ? ctx.measureText(o.timeframe).width : 0;
    return { sw, tw, total: sw + (tw ? gap + tw : 0) };
  };

  let m = measurePair();
  if (m.total > o.maxWidth && m.total > 0) {
    const shrink = o.maxWidth / m.total;
    symPx = Math.max(18, Math.floor(symPx * shrink));
    tfPx = Math.max(11, Math.round(symPx * 0.48));
    m = measurePair();
  }

  // Subtle venue caption just above the big symbol.
  if (o.venue) {
    const subPx = Math.max(9.5, Math.min(12, Math.round(symPx * 0.26)));
    ctx.font = `600 ${subPx}px ${o.family}`;
    ctx.fillStyle = o.color;
    ctx.globalAlpha = o.isLight ? 0.18 : 0.2;
    ctx.fillText(o.venue.toUpperCase(), o.x, o.baselineY - symPx * 0.86);
  }

  // Big faded symbol.
  ctx.font = `700 ${symPx}px ${o.family}`;
  ctx.fillStyle = o.color;
  ctx.globalAlpha = o.isLight ? 0.11 : 0.13;
  ctx.fillText(o.symbol, o.x, o.baselineY);

  // Timeframe right beside the symbol.
  if (o.timeframe) {
    ctx.font = `500 ${tfPx}px ${o.family}`;
    ctx.fillStyle = o.color;
    ctx.globalAlpha = o.isLight ? 0.15 : 0.17;
    ctx.fillText(o.timeframe, o.x + m.sw + gap, o.baselineY - Math.round(symPx * 0.06));
  }

  ctx.restore();
}

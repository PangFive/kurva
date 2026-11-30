/**
 * Shared GEX (Gamma Exposure) settings & single-source-of-truth helpers
 * matching Muara's `gex-levels.js` (`DEFAULTS`, `ASSETS`, source masks).
 */
import { coinOf } from '../engine/open-interest';
import { symbolOf } from './markets';
import type { ChartPanelState, GexPanelState } from '../workspace/model';
import { patchPanel } from '../workspace/store';

export const GEX_ASSETS = [
  'BTC',
  'ETH',
  'HYPE',
  'SOL',
  'ZEC',
  'AVAX',
  'XRP',
  'XAUT',
  'LIT',
  'VVV',
  'PUMP1K',
  'PUMP',
] as const;

export type GexSourceKey = 'derive' | 'deribit' | 'combined';

export interface GexSettings {
  asset: string; // 'auto' | key of GEX_ASSETS
  sources: { derive: boolean; deribit: boolean; combined: boolean };
  show: { call: boolean; flip: boolean; put: boolean };
  callCount: number;
  putCount: number;
  labelStyle: 'full' | 'short';
  lineWidth: number;
  colors: { call: string; flip: string; put: string };
  maxDistPct: number;
}

export const GEX_DEFAULTS: GexSettings = {
  asset: 'auto',
  sources: { derive: true, deribit: true, combined: false },
  show: { call: true, flip: true, put: true },
  callCount: 2,
  putCount: 3,
  labelStyle: 'full',
  lineWidth: 1,
  colors: { call: '#f97316', flip: '#14b8a6', put: '#2dd4bf' },
  maxDistPct: 0,
};

/** Maps `{ derive, deribit, combined }` to Rust `StudyKind::Gex` param 0 (`0..7`). */
export function encodeGexSource(s: GexSettings['sources']): number {
  const { derive, deribit, combined } = s;
  if (!derive && !deribit && combined) return 0; // legacy compatible
  if (derive && !deribit && !combined) return 1;
  if (!derive && deribit && !combined) return 2;
  if (derive && deribit && !combined) return 3; // Muara default
  if (derive && !deribit && combined) return 4;
  if (!derive && deribit && combined) return 5;
  if (derive && deribit && combined) return 6;
  return 7; // all off
}

export function decodeGexSource(code: number): GexSettings['sources'] {
  switch (Math.round(code)) {
    case 0:
      return { derive: false, deribit: false, combined: true };
    case 1:
      return { derive: true, deribit: false, combined: false };
    case 2:
      return { derive: false, deribit: true, combined: false };
    case 3:
      return { derive: true, deribit: true, combined: false };
    case 4:
      return { derive: true, deribit: false, combined: true };
    case 5:
      return { derive: false, deribit: true, combined: true };
    case 6:
      return { derive: true, deribit: true, combined: true };
    default:
      return { derive: false, deribit: false, combined: false };
  }
}

export function activeGexSources(s: GexSettings['sources']): GexSourceKey[] {
  const out: GexSourceKey[] = [];
  if (s.derive) out.push('derive');
  if (s.deribit) out.push('deribit');
  if (s.combined) out.push('combined');
  return out;
}

export function resolveGexAsset(assetSetting: string, chartMarket: string): { label: string; api: string; scale: number } {
  const raw = assetSetting && assetSetting !== 'auto' ? assetSetting.toUpperCase() : coinOf(symbolOf(chartMarket)).toUpperCase();
  if (raw === 'PUMP1K') return { label: 'PUMP1K', api: 'pump', scale: 1000 };
  if (raw === 'XBT') return { label: 'BTC', api: 'btc', scale: 1 };
  const api = raw.replace(/^1000/, '').toLowerCase() || 'btc';
  return { label: raw, api, scale: 1 };
}

export function normalizePanelGexSettings(panel: GexPanelState): GexSettings {
  const rawSrc = panel.sources;
  let sources = { ...GEX_DEFAULTS.sources };
  if (typeof rawSrc === 'string') {
    sources = {
      derive: rawSrc.includes('derive'),
      deribit: rawSrc.includes('deribit'),
      combined: rawSrc === 'derive,deribit',
    };
  } else if (rawSrc && typeof rawSrc === 'object') {
    sources = {
      derive: rawSrc.derive ?? GEX_DEFAULTS.sources.derive,
      deribit: rawSrc.deribit ?? GEX_DEFAULTS.sources.deribit,
      combined: rawSrc.combined ?? GEX_DEFAULTS.sources.combined,
    };
  }
  return {
    asset: panel.asset || GEX_DEFAULTS.asset,
    sources,
    show: {
      call: panel.show?.call ?? GEX_DEFAULTS.show.call,
      flip: panel.show?.flip ?? GEX_DEFAULTS.show.flip,
      put: panel.show?.put ?? GEX_DEFAULTS.show.put,
    },
    callCount: Math.max(1, Math.min(5, panel.callCount || GEX_DEFAULTS.callCount)),
    putCount: Math.max(1, Math.min(5, panel.putCount || GEX_DEFAULTS.putCount)),
    labelStyle: panel.labelStyle === 'short' ? 'short' : 'full',
    lineWidth: Math.max(1, Math.min(4, panel.lineWidth || GEX_DEFAULTS.lineWidth)),
    colors: {
      call: panel.colors?.call || GEX_DEFAULTS.colors.call,
      flip: panel.colors?.flip || GEX_DEFAULTS.colors.flip,
      put: panel.colors?.put || GEX_DEFAULTS.colors.put,
    },
    maxDistPct: Math.max(0, Math.min(100, panel.maxDistPct ?? GEX_DEFAULTS.maxDistPct)),
  };
}

export function studyTokenFromGexSettings(s: GexSettings): string {
  const src = encodeGexSource(s.sources);
  const showMask = (s.show.call ? 1 : 0) | (s.show.flip ? 2 : 0) | (s.show.put ? 4 : 0);
  const label = s.labelStyle === 'short' ? 1 : 0;
  const assetIdx = s.asset === 'auto' ? 0 : Math.max(0, GEX_ASSETS.indexOf(s.asset as (typeof GEX_ASSETS)[number]) + 1);
  return ['gex', src, s.callCount, s.putCount, showMask, label, s.lineWidth, assetIdx, Math.round(s.maxDistPct)].join(':');
}

export function gexSettingsFromChart(chart: ChartPanelState, fallback: GexSettings): GexSettings {
  const tok = chart.studies
    .split(',')
    .map((t) => t.trim())
    .find((t) => t === 'gex' || t.startsWith('gex:'));
  const styles = chart.studyStyles ?? {};
  const colors = {
    call: (styles['gex.call.color'] as string) || fallback.colors.call,
    flip: (styles['gex.flip.color'] as string) || fallback.colors.flip,
    put: (styles['gex.put.color'] as string) || fallback.colors.put,
  };
  if (!tok) return { ...fallback, colors };
  const p = tok.split(':').slice(1).map((v) => Number(v));
  const srcCode = Number.isFinite(p[0]) ? p[0]! : 3;
  const calls = Number.isFinite(p[1]) ? Math.max(1, Math.min(5, Math.round(p[1]!))) : fallback.callCount;
  const puts = Number.isFinite(p[2]) ? Math.max(1, Math.min(5, Math.round(p[2]!))) : fallback.putCount;
  const showMask = Number.isFinite(p[3]) ? Math.round(p[3]!) : 7;
  const labelStyle = p[4] === 1 ? 'short' : 'full';
  const lineWidth = Number.isFinite(p[5]) ? Math.max(1, Math.min(4, Math.round(p[5]!))) : fallback.lineWidth;
  const assetIdx = Number.isFinite(p[6]) ? Math.round(p[6]!) : 0;
  const asset = assetIdx >= 1 && assetIdx <= GEX_ASSETS.length ? GEX_ASSETS[assetIdx - 1]! : 'auto';
  const maxDistPct = Number.isFinite(p[7]) ? Math.max(0, Math.min(100, Math.round(p[7]!))) : fallback.maxDistPct;
  return {
    asset,
    sources: decodeGexSource(srcCode),
    show: { call: (showMask & 1) !== 0, flip: (showMask & 2) !== 0, put: (showMask & 4) !== 0 },
    callCount: calls,
    putCount: puts,
    labelStyle,
    lineWidth,
    colors,
    maxDistPct,
  };
}

/** Writes `s` to the target chart's `gex` study & `studyStyles` (single source of truth). */
export function syncGexToChart(chart: ChartPanelState, s: GexSettings, forceAdd = false): void {
  const parts = chart.studies
    .split(',')
    .map((t) => t.trim())
    .filter(Boolean);
  const idx = parts.findIndex((t) => t === 'gex' || t.startsWith('gex:'));
  if (idx < 0 && !forceAdd) return;
  const nextTok = studyTokenFromGexSettings(s);
  const nextParts = [...parts];
  if (idx >= 0) nextParts[idx] = nextTok;
  else nextParts.push(nextTok);
  patchPanel(chart.id, {
    studies: nextParts.join(','),
    studyStyles: {
      ...(chart.studyStyles ?? {}),
      'gex.call.color': s.colors.call,
      'gex.flip.color': s.colors.flip,
      'gex.put.color': s.colors.put,
    },
  });
}

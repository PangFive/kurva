/**
 * The server's recorder dashboard (`docs/recorder-api.md`): what it records,
 * for which pairs, and for how long. Behind the admin password's cookie, which
 * the login route sets; nothing here is kept in this browser.
 */
import { json } from './api';

/** How long a pair's files are kept. */
export type Retention = '1d' | '1w' | '2w' | '1m';

/** The three things the server can record for a pair. */
export type Kind = 'book' | 'trades' | 'orders';

export interface PairConfig {
  venue: string;
  symbol: string;
  kinds: Kind[];
  /** `binance-perp`, `bybit-spot`, …: whose book, when `book` is ticked. */
  bookVenue?: string;
  /** Dollars a taker order must pass to become a bubble. */
  floor: number;
  /** Unset: the config's own retention. */
  retention?: Retention;
}

export interface RecorderConfig {
  pairs: PairConfig[];
  retention: Retention;
}

/** A pair as the server reports it: its config plus what it holds right now. */
export interface PairStatus extends PairConfig {
  bookVenue: string;
  retention: Retention;
  recording: boolean;
  paused: boolean;
  lastWrite: number | null;
  bytes: number;
  bytesOver: number;
  files: number;
}

export interface AdminStatus {
  config: RecorderConfig;
  pairs: PairStatus[];
  disk: { used: number; cap: number; free: number };
}

export interface AdminSession {
  locked: boolean;
  configured: boolean;
}

/** What `POST /api/admin/recorder/preview` answers about a config not yet saved. */
export interface Preview {
  bytesOver: number;
  pairs: { venue: string; symbol: string; bytesOver: number }[];
  unticked: string[];
}

export interface OptionsRecorderConfig {
  enabled: boolean;
  assets: string[];
  retentionDays: number;
  intervalSecs: number;
}

export interface OptionsAssetStatus {
  asset: string;
  ticked: boolean;
  recording: boolean;
  columns: number;
  bytes: number;
  lastWrite: number | null;
}

export interface DealerFlowStatus {
  deribitConnected: boolean;
  bybitConnected: boolean;
  startedAtMs: number;
  totalTrades: number;
  timeCoveragePct: number;
  trackedContracts: number;
  bytes: number;
}

export interface OptionsRecorderStatus {
  config: OptionsRecorderConfig;
  supportedAssets: string[];
  bookAssets: string[];
  assets: OptionsAssetStatus[];
  diskBytes: number;
  dealerFlow: DealerFlowStatus;
}

export const admin = {
  session: () => json<AdminSession>('/api/admin/session'),
  login: (password: string) => json<{ ok: true }>('/api/admin/login', { method: 'POST', body: { password } }),
  logout: () => json<{ ok: true }>('/api/admin/logout', { method: 'POST' }),
  recorder: () => json<AdminStatus>('/api/admin/recorder'),
  save: (config: RecorderConfig) => json<{ ok: true; config: RecorderConfig }>('/api/admin/recorder', { method: 'PUT', body: config }),
  preview: (config: RecorderConfig) => json<Preview>('/api/admin/recorder/preview', { method: 'POST', body: config }),
  prune: () => json<{ ok: true; removed: number; bytes: number }>('/api/admin/recorder/prune', { method: 'POST' }),
  optionsRecorder: () => json<OptionsRecorderStatus>('/api/admin/options-recorder'),
  saveOptionsRecorder: (config: OptionsRecorderConfig) => json<{ ok: true; config: OptionsRecorderConfig }>('/api/admin/options-recorder', { method: 'PUT', body: config }),
  pruneOptionsRecorder: () => json<{ ok: true; removed: number; bytes: number }>('/api/admin/options-recorder/prune', { method: 'POST' }),
};

/** The retention choices, longest name first for the selects. */
export const RETENTIONS: readonly { value: Retention; label: string }[] = [
  { value: '1d', label: '1 day' },
  { value: '1w', label: '1 week' },
  { value: '2w', label: '2 weeks' },
  { value: '1m', label: '1 month' },
];

/** The kinds a pair can record, with the view each one feeds. */
export const KIND_CHOICES: readonly { value: Kind; label: string; tip: string }[] = [
  { value: 'book', label: 'Order book', tip: 'Columns for the depth heatmap, sampled every two seconds' },
  { value: 'trades', label: 'All trades', tip: 'Every print, for footprint, delta and bubbles' },
];

/** The venues whose streams this build records: spot and perpetuals of two exchanges. */
export const RECORDABLE_VENUES: readonly string[] = ['binance-perp', 'binance-spot', 'bybit-perp', 'bybit-spot'];
export const RECORDABLE = new Set(RECORDABLE_VENUES);

/** A pair as `binance-perp:BTCUSDT`, which is how the rest of the page names one. */
export const pairMarket = (pair: { venue: string; symbol: string }): string => `${pair.venue}:${pair.symbol.toUpperCase()}`;

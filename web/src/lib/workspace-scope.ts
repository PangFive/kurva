/**
 * The workspace in use, by id: what a chart's drawings belong to. A line drawn
 * on BTCUSDT in one workspace is that workspace's, not every BTCUSDT chart's.
 * Kept apart from workspace/ so the API client can read it without importing
 * the store. `main` is the first workspace, which holds every drawing made
 * before workspaces had ids.
 */
import { createSignal } from 'solid-js';

export const MAIN_WORKSPACE = 'main';

const [workspaceScope, setWorkspaceScope] = createSignal(MAIN_WORKSPACE);
export { setWorkspaceScope, workspaceScope };

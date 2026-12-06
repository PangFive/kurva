import { createSignal } from 'solid-js';

export interface ConfirmOptions {
  title?: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

export interface PromptOptions {
  title: string;
  message?: string;
  initial?: string;
  placeholder?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  maxLength?: number;
}

export type DialogRequest =
  | ({ kind: 'confirm'; resolve: (ok: boolean) => void } & ConfirmOptions)
  | ({ kind: 'prompt'; resolve: (value: string | null) => void } & PromptOptions);

const queue: DialogRequest[] = [];
const [current, setCurrent] = createSignal<DialogRequest | null>(null);

function push(req: DialogRequest): void {
  if (current()) queue.push(req);
  else setCurrent(req);
}

export function activeDialog(): DialogRequest | null {
  return current();
}

export function dialogOpen(): boolean {
  return current() !== null;
}

export function finishDialog(result: boolean | string | null): void {
  const cur = current();
  if (!cur) return;
  setCurrent(queue.shift() ?? null);
  if (cur.kind === 'confirm') cur.resolve(Boolean(result));
  else cur.resolve(typeof result === 'string' ? result : null);
}

export function confirmDialog(input: string | ConfirmOptions): Promise<boolean> {
  const opts: ConfirmOptions = typeof input === 'string' ? { message: input } : input;
  return new Promise<boolean>((resolve) => push({ kind: 'confirm', ...opts, resolve }));
}

export function promptDialog(input: string | PromptOptions, initial?: string): Promise<string | null> {
  const opts: PromptOptions = typeof input === 'string' ? { title: input, initial } : input;
  return new Promise<string | null>((resolve) => push({ kind: 'prompt', ...opts, resolve }));
}

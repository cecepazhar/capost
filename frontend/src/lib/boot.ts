// Drives the boot splash defined in app.html. Desktop uses the native splash window and
// forwards steps via `splash_step`; if that window fails, app.html falls back to the iframe
// overlay and the same steps go straight to its card. The built-in cap still applies.

import { invoke } from '@tauri-apps/api/core';

const FALLBACK_MIN_MS = 1000;
const FALLBACK_MAX_MS = 2800;

type SplashMode = 'window' | 'overlay';
type BootConfig = {
  mode: SplashMode;
  minMs: number;
  maxMs: number;
  enabled: boolean;
};
const DEFAULT_CONFIG: BootConfig = {
  mode: 'overlay',
  minMs: 3000,
  maxMs: 5000,
  enabled: true
};

type BootApi = {
  start: number;
  lang?: string;
  config?: BootConfig;
  step: (text: string, pct?: number) => void;
  done: () => void;
};

// The splash runs before i18n is loaded, so its few lines are kept here.
const STEPS = {
  en: { workspace: 'Loading workspace…', editor: 'Preparing editor…', fonts: 'Loading fonts…', ready: 'Ready' },
  id: { workspace: 'Memuat workspace…', editor: 'Menyiapkan editor…', fonts: 'Memuat font…', ready: 'Siap' }
};
const api = (): BootApi | undefined => (typeof window !== 'undefined' ? (window as any).__capostBoot : undefined);

// rAF never fires while the window is hidden/occluded, so cap the wait.
const frame = () =>
  Promise.race([new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))), new Promise<void>((r) => setTimeout(r, 120))]);
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const settle = (p: Promise<unknown>) => p.then(() => undefined, () => undefined);

/** Warm-up work that makes the first interactions instant; each step is best-effort. */
async function warmUp(step: BootApi['step'], lang?: string) {
  const s = lang === 'id' ? STEPS.id : STEPS.en;
  step(s.workspace, 35);
  // Touch the workbench store so collections/environments/history are parsed now.
  await settle(import('$lib/stores/workbench.svelte').then((m) => m.getWorkbench()));

  step(s.editor, 60);
  await settle(
    Promise.all([
      import('@codemirror/view'),
      import('@codemirror/state'),
      import('@codemirror/commands'),
      import('@codemirror/language'),
      import('@codemirror/lang-json')
    ])
  );

  step(s.fonts, 80);
  if (document.fonts?.ready) await Promise.race([settle(document.fonts.ready), sleep(400)]);

  step(s.ready, 95);
  await frame(); // let the real UI paint underneath before the splash fades
}

let finished = false;

export async function finishBoot(): Promise<void> {
  const boot = api();
  if (!boot || finished) return;
  finished = true;

  const cfg = boot.config ?? DEFAULT_CONFIG;
  const windowMode = cfg.mode === 'window';
  // Serialize the IPC calls so step labels never arrive out of order.
  let chain: Promise<unknown> = Promise.resolve();
  const step = (text: string, pct?: number) => {
    if (windowMode) {
      chain = chain.then(() => invoke('splash_step', { text, pct })).catch(() => {});
    } else {
      boot.step(text, pct);
    }
  };

  await Promise.race([warmUp(step, boot.lang), sleep(cfg.maxMs || FALLBACK_MAX_MS)]);

  if (windowMode) {
    // Rust holds the splash until minMs, then shows the main window.
    boot.done();
    await chain;
    await invoke('splash_ready').catch(() => {});
    return;
  }
  const minMs = cfg.enabled ? cfg.minMs : FALLBACK_MIN_MS;
  const elapsed = performance.now() - boot.start;
  if (elapsed < minMs) await sleep(minMs - elapsed);
  boot.done();
}

// The workbench store is a thin cache over the encrypted Rust store. These tests pin down the IPC choreography
// (what is loaded, when saves are allowed, what is never written to localStorage). Data correctness and
// secret handling are tested in Rust: crates/caf-core/tests/workspace_secrets.rs.
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

// the first dynamic import of the (large) store can be slow on a busy machine
vi.setConfig({ testTimeout: 30_000 });

const ipc = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => ipc(...a) }));

const emptySnapshot = { collections: [], environments: [], globals: [], activeEnvironmentId: null, tabs: [], activeTabId: null, seeded: true };

function backend(snapshot: unknown, failLoad = false) {
  ipc.mockImplementation(async (cmd: string) => {
    if (cmd === 'workspace_load') {
      if (failLoad) throw 'database is locked';
      return snapshot;
    }
    return undefined;
  });
}

const calls = (name: string) => ipc.mock.calls.filter((c) => c[0] === name);

async function freshStore() {
  vi.resetModules();
  const mod = await import('./workbench.svelte');
  const wb = mod.getWorkbench();
  await wb.whenReady();
  return wb;
}

const env = (id: string) => ({ id, name: id, variables: [{ id: 'v', enabled: true, key: 'k', value: 'v' }] });

describe('workbench store persistence (IPC)', () => {
  beforeEach(() => {
    ipc.mockReset();
    localStorage.clear();
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it('never saves when the initial load failed (an empty cache must not overwrite stored data)', async () => {
    backend(emptySnapshot, true);
    const wb = await freshStore();
    expect(wb.workspaceStatus).toBe('error');
    expect(wb.workspaceError).toContain('database is locked');
    wb.saveEnvironment(env('e1') as never);
    await vi.advanceTimersByTimeAsync(2000);
    expect(ipc.mock.calls.map((c) => c[0])).toEqual(['workspace_load']);
  });

  it('after a successful load only changed entities are saved, through IPC', async () => {
    backend({ ...emptySnapshot, environments: [env('e1')], collections: [{ id: 'c1', name: 'C', description: '', createdAt: 1, requests: [] }] });
    const wb = await freshStore();
    expect(wb.workspaceStatus).toBe('ready');
    expect(wb.environments.map((e) => e.id)).toEqual(['e1']);
    await vi.advanceTimersByTimeAsync(2000);
    expect(calls('workspace_save_environment')).toHaveLength(0); // loaded == stored, nothing to write

    wb.saveEnvironment(env('e2') as never);
    await vi.advanceTimersByTimeAsync(1000);
    const saved = calls('workspace_save_environment');
    expect(saved).toHaveLength(1);
    expect((saved[0][1] as { environment: { id: string } }).environment.id).toBe('e2');
    expect(calls('workspace_save_collection')).toHaveLength(0);

    wb.deleteEnvironment('e2');
    await vi.advanceTimersByTimeAsync(1000);
    expect(calls('workspace_delete_environment').map((c) => (c[1] as { id: string }).id)).toEqual(['e2']);
  });

  it('first run seeds the sample data once, saves it, then marks the workspace as seeded', async () => {
    backend({ ...emptySnapshot, seeded: false });
    const wb = await freshStore();
    expect(wb.collections.length).toBeGreaterThan(0);
    const order = ipc.mock.calls.map((c) => c[0]);
    expect(order).toContain('workspace_save_collection');
    expect(order).toContain('workspace_save_environment');
    expect(order.indexOf('workspace_mark_seeded')).toBeGreaterThan(order.indexOf('workspace_save_collection'));
  });

  it('does not seed while legacy localStorage data still has to be migrated', async () => {
    localStorage.setItem('capost_collections_v1', '[]');
    backend({ ...emptySnapshot, seeded: false });
    const wb = await freshStore();
    expect(wb.collections).toHaveLength(0);
    expect(calls('workspace_mark_seeded')).toHaveLength(0);
  });

  it('never writes domain data to localStorage', async () => {
    backend({ ...emptySnapshot, seeded: false });
    const wb = await freshStore();
    wb.saveEnvironment(env('e9') as never);
    wb.saveGlobals();
    await vi.advanceTimersByTimeAsync(2000);
    for (const k of ['capost_tabs_v2', 'capost_active_tab_v2', 'capost_collections_v1', 'capost_environments_v1', 'capost_active_env_id_v1', 'capost_history_v1', 'capost_globals_v1'])
      expect(localStorage.getItem(k), k).toBeNull();
  });

  it('restores tabs from the store without responses and keeps the active tab', async () => {
    const req = { id: 'r1', name: 'x', method: 'GET', url: 'https://a.test', params: [], headers: [], path_vars: [], auth: { type: 'none', bearerToken: '', basicUser: '', basicPass: '', apiKeyName: '', apiKeyValue: '', apiKeyAddTo: 'header', secretsSet: [] }, body: { type: 'none', rawJson: '', formData: [], urlencoded: [] }, folder: [] };
    backend({ ...emptySnapshot, tabs: [{ id: 't1', sourceId: null, sourceCollectionId: null, dirty: true, preview: null, request: req }, { id: 't2', sourceId: null, sourceCollectionId: null, dirty: true, preview: null, request: { ...req, id: 'r2' } }], activeTabId: 't2' });
    const wb = await freshStore();
    expect(wb.tabs.map((t) => t.id)).toEqual(['t1', 't2']);
    expect(wb.activeTab.id).toBe('t2');
    expect(wb.tabs.every((t) => t.response === null)).toBe(true);
  });

  describe('history', () => {
    const builtOk = { method: 'GET', url: 'https://x.test/a', headers: [], body: { type: 'none' }, digest: null };
    const respOk = { status: 200, statusText: 'OK', headers: { 'set-cookie': 'sid=abc123456' }, body: '{"access_token":"tok-abcdef"}', elapsedMs: 5, sizeBytes: 30, url: 'https://x.test/a' };

    function backendWithHistory(initial: unknown[] = []) {
      ipc.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
        switch (cmd) {
          case 'workspace_load':
            return emptySnapshot;
          case 'workspace_history_list':
            return initial;
          case 'http_preview_request':
            return builtOk;
          case 'http_send_request':
            return respOk;
          case 'workspace_history_add': {
            // stand-in for Rust: returns the entry "as stored" (here visibly different so the swap is provable)
            const e = args.entry as { response: { body: string } };
            return { ...e, url: 'https://x.test/a?stored=masked', response: { ...e.response, body: '[masked-by-rust]' } };
          }
          default:
            return undefined;
        }
      });
    }

    it('loads persisted history at start-up', async () => {
      backendWithHistory([{ id: 'h1', timestamp: 1, method: 'GET', url: 'https://old.test', status: 200, statusText: 'OK', elapsedMs: 1, sizeBytes: 1, request: { id: 'r', name: 'n', method: 'GET', url: 'https://old.test', params: [], headers: [], auth: {}, body: {} }, response: null }]);
      const wb = await freshStore();
      expect(wb.history.map((h) => h.id)).toEqual(['h1']);
      expect(wb.history[0].response).toBeUndefined(); // Rust null -> absent
    });

    it('sending stores the entry through IPC and the cache keeps only what Rust returned (masked)', async () => {
      backendWithHistory();
      const wb = await freshStore();
      wb.activeTab.request.url = 'https://x.test/a';
      await wb.send();
      await vi.advanceTimersByTimeAsync(50);
      const added = calls('workspace_history_add');
      expect(added).toHaveLength(1);
      expect(wb.history).toHaveLength(1);
      expect(wb.history[0].url).toBe('https://x.test/a?stored=masked');
      expect(wb.history[0].response?.body).toBe('[masked-by-rust]');
      expect(localStorage.getItem('capost_history_v1')).toBeNull();
    });

    it('delete and clear go through IPC', async () => {
      backendWithHistory();
      const wb = await freshStore();
      wb.activeTab.request.url = 'https://x.test/a';
      await wb.send();
      await vi.advanceTimersByTimeAsync(50);
      const id = wb.history[0].id;
      wb.deleteHistoryEntry(id);
      wb.clearHistory();
      expect(calls('workspace_history_delete').map((c) => (c[1] as { id: string }).id)).toEqual([id]);
      expect(calls('workspace_history_clear')).toHaveLength(1);
      expect(wb.history).toHaveLength(0);
    });

    it('nothing is persisted when the workspace failed to load', async () => {
      backend(emptySnapshot, true);
      const wb = await freshStore();
      ipc.mockImplementation(async (cmd: string) => (cmd === 'http_preview_request' ? builtOk : cmd === 'http_send_request' ? respOk : undefined));
      wb.activeTab.request.url = 'https://x.test/a';
      await wb.send();
      await vi.advanceTimersByTimeAsync(50);
      expect(calls('workspace_history_add')).toHaveLength(0);
    });
  });
});

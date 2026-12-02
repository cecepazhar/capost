// IPC wrapper for the encrypted workspace store (caf_core::workspace, ADR 0004).
// Types come from ts-rs (`$lib/generated/workspace`); never re-declare them here.
import { invoke } from '@tauri-apps/api/core';
import type { WorkspaceSnapshot } from '$lib/generated/workspace/WorkspaceSnapshot';
import type { Collection } from '$lib/generated/workspace/Collection';
import type { Environment } from '$lib/generated/workspace/Environment';
import type { Variable } from '$lib/generated/workspace/Variable';
import type { StoredTab } from '$lib/generated/workspace/StoredTab';
import type { HistoryEntry } from '$lib/generated/workspace/HistoryEntry';

export type { WorkspaceSnapshot, Collection, Environment, Variable, StoredTab, HistoryEntry };

export class WorkspaceError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'WorkspaceError';
  }
}

export function workspaceAvailable(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

async function guarded<T>(run: () => Promise<T>): Promise<T> {
  if (!workspaceAvailable()) throw new WorkspaceError('The encrypted workspace is only available in the CAPost desktop app.');
  try {
    return await run();
  } catch (e) {
    const detail = typeof e === 'string' ? e : ((e as { message?: string; detail?: string })?.message ?? (e as { detail?: string })?.detail ?? JSON.stringify(e));
    throw new WorkspaceError(detail);
  }
}

/** Rust `Option::None` arrives as `null`; the editor models use `undefined` for "absent". */
export function stripNulls<T>(v: T): T {
  if (Array.isArray(v)) return v.map(stripNulls) as unknown as T;
  if (v && typeof v === 'object') {
    const out: Record<string, unknown> = {};
    for (const [k, val] of Object.entries(v as Record<string, unknown>)) if (val !== null) out[k] = stripNulls(val);
    return out as T;
  }
  return v;
}

export const workspaceLoad = (): Promise<WorkspaceSnapshot> => guarded(() => invoke<WorkspaceSnapshot>('workspace_load'));
export const workspaceSaveCollection = (collection: Collection): Promise<void> => guarded(() => invoke<void>('workspace_save_collection', { collection }));
export const workspaceDeleteCollection = (id: string): Promise<void> => guarded(() => invoke<void>('workspace_delete_collection', { id }));
export const workspaceSaveEnvironment = (environment: Environment): Promise<void> => guarded(() => invoke<void>('workspace_save_environment', { environment }));
export const workspaceDeleteEnvironment = (id: string): Promise<void> => guarded(() => invoke<void>('workspace_delete_environment', { id }));
export const workspaceSaveGlobals = (variables: Variable[]): Promise<void> => guarded(() => invoke<void>('workspace_save_globals', { variables }));
export const workspaceSetActiveEnvironment = (id: string | null): Promise<void> => guarded(() => invoke<void>('workspace_set_active_environment', { id }));
export const workspaceSaveTabs = (tabs: StoredTab[], activeId: string | null): Promise<void> => guarded(() => invoke<void>('workspace_save_tabs', { tabs, activeId }));
export const workspaceMarkSeeded = (): Promise<void> => guarded(() => invoke<void>('workspace_mark_seeded'));

// History. Masking happens in Rust: `workspaceHistoryAdd` returns the entry exactly as stored (masked).
export const workspaceHistoryList = (limit: number | null = null): Promise<HistoryEntry[]> => guarded(() => invoke<HistoryEntry[]>('workspace_history_list', { limit }));
export const workspaceHistoryAdd = (entry: HistoryEntry): Promise<HistoryEntry> => guarded(() => invoke<HistoryEntry>('workspace_history_add', { entry }));
export const workspaceHistoryDelete = (id: string): Promise<void> => guarded(() => invoke<void>('workspace_history_delete', { id }));
export const workspaceHistoryClear = (): Promise<void> => guarded(() => invoke<void>('workspace_history_clear'));

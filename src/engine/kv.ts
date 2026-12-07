import { invoke } from '@tauri-apps/api/core';

const memory = new Map<string, string>();
let hydrated = false;

function hasTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export async function hydrateKv(): Promise<void> {
  if (hydrated) return;
  hydrated = true;
  if (!hasTauri()) {
    try {
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (k && k.startsWith('maglev.')) {
          const v = localStorage.getItem(k);
          if (v !== null) memory.set(k, v);
        }
      }
    } catch {
      // ignore localStorage access failures
    }
    return;
  }
  try {
    const entries = await invoke<Record<string, string>>('kv_export_all');
    if (entries && typeof entries === 'object') {
      for (const [k, v] of Object.entries(entries)) {
        if (typeof v === 'string') memory.set(k, v);
      }
    }
  } catch {
    // keep in-memory cache
  }
}

export function kvGet(key: string): string | null {
  if (memory.has(key)) return memory.get(key) ?? null;
  try {
    const v = localStorage.getItem(key);
    if (v !== null) {
      memory.set(key, v);
      return v;
    }
  } catch {
    // ignore
  }
  return null;
}

export function kvSet(key: string, value: string): void {
  memory.set(key, value);
  try {
    localStorage.setItem(key, value);
  } catch {
    // ignore
  }
  if (hasTauri()) {
    void invoke('kv_set', { key, value }).catch(() => {});
  }
}

export function kvRemove(key: string): void {
  memory.delete(key);
  try {
    localStorage.removeItem(key);
  } catch {
    // ignore
  }
  if (hasTauri()) {
    void invoke('kv_remove', { key }).catch(() => {});
  }
}

export function kvKeys(): string[] {
  return Array.from(memory.keys());
}

export async function kvImportAll(entries: Record<string, string>): Promise<void> {
  for (const [k, v] of Object.entries(entries)) {
    memory.set(k, v);
    try {
      localStorage.setItem(k, v);
    } catch {
      // ignore
    }
  }
  if (hasTauri()) {
    await invoke('kv_import_all', { entries });
  }
}

export async function secretGet(key: string): Promise<string | null> {
  if (!hasTauri()) return kvGet(`__secret:${key}`);
  return invoke<string | null>('secret_get', { key });
}

export async function secretSet(key: string, value: string): Promise<void> {
  if (!hasTauri()) {
    kvSet(`__secret:${key}`, value);
    return;
  }
  await invoke('secret_set', { key, value });
}

export async function secretRemove(key: string): Promise<void> {
  if (!hasTauri()) {
    kvRemove(`__secret:${key}`);
    return;
  }
  await invoke('secret_remove', { key });
}

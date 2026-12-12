import type { AppStatePayload, FolderListing } from "./types";

const FADER_LAW: [number, number][] = [
  [-70, 0],
  [-50, 8],
  [-40, 16],
  [-30, 28],
  [-20, 42],
  [-10, 60],
  [-5, 70],
  [0, 80],
  [6, 100],
];

export function dbToPercent(db: number): number {
  if (db <= -70) return 0;
  if (db >= 6) return 100;
  for (let i = 0; i < FADER_LAW.length - 1; i++) {
    const [d0, p0] = FADER_LAW[i];
    const [d1, p1] = FADER_LAW[i + 1];
    if (db >= d0 && db <= d1) {
      return Math.round(p0 + ((db - d0) / (d1 - d0)) * (p1 - p0));
    }
  }
  return 80;
}

export function percentToDb(pct: number): number {
  if (pct <= 0) return -70;
  if (pct >= 100) return 6;
  for (let i = 0; i < FADER_LAW.length - 1; i++) {
    const [d0, p0] = FADER_LAW[i];
    const [d1, p1] = FADER_LAW[i + 1];
    if (pct >= p0 && pct <= p1) {
      return Math.round((d0 + ((pct - p0) / (p1 - p0)) * (d1 - d0)) * 100) / 100;
    }
  }
  return 0;
}

export function formatLevel(db: number): string {
  const pct = dbToPercent(db);
  return pct <= 0 ? "Off" : `${pct}%`;
}

export function formatPan(pan: number): string {
  if (Math.abs(pan) < 0.03) return "Centre";
  const pct = Math.round(Math.abs(pan) * 100);
  return pan < 0 ? `${pct}% L` : `${pct}% R`;
}

function pinHeader(): Record<string, string> {
  const pin = localStorage.getItem("holysound-pin");
  return pin ? { "X-HolySound-Pin": pin } : {};
}

async function req<T>(path: string, body?: unknown): Promise<T> {
  const init: RequestInit = body !== undefined
    ? {
        method: "POST",
        headers: { "Content-Type": "application/json", ...pinHeader() },
        body: JSON.stringify(body),
      }
    : { method: "GET", headers: pinHeader() };

  const res = await fetch(path, init);
  if (!res.ok) {
    let msg = `Request failed (${res.status})`;
    try {
      const data = await res.json();
      if (data?.error) msg = data.error;
    } catch {
      // keep fallback
    }
    throw new Error(msg);
  }
  return res.json();
}

export const api = {
  getState: () => req<AppStatePayload>("/api/state"),
  chat: (message: string) => req<AppStatePayload>("/api/chat", { message }),
  applyProposal: (id: string) => req<AppStatePayload>(`/api/proposals/${id}/apply`, {}),
  dismissProposal: (id: string) => req<AppStatePayload>(`/api/proposals/${id}/dismiss`, {}),
  runExpert: (goal = "") => req<AppStatePayload & { expert: { ok: boolean; applied: number; summary: string } }>("/api/expert", { goal }),
  liveCmd: (cmd: string, args: Record<string, unknown> = {}) =>
    req<{ result: unknown; state: AppStatePayload }>("/api/live", { cmd, args }),
  songMix: (payload: { op: string; song?: string | null; label?: string; checkpoint_id?: string }) =>
    req<AppStatePayload>("/api/song-mix", payload),
  updateRoom: (payload: { add?: string[]; remove?: number[] }) => req<AppStatePayload>("/api/room", payload),
  moveFolder: (track: string, folder: string) => req<AppStatePayload>("/api/track-folder", { track, folder }),
  setTrackKey: (track: string, follows: boolean) => req<AppStatePayload>("/api/track-key", { track, follows }),
  browseFolders: (path?: string) => req<FolderListing>(path ? `/api/folders?path=${encodeURIComponent(path)}` : "/api/folders"),
  importFolder: (folder: string, note = "") => req<{ state: AppStatePayload }>("/api/import", { folder, note }),
  resetChat: () => req<AppStatePayload>("/api/reset", {}),
};

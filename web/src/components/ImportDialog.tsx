import { useEffect, useState } from "react";
import { api } from "../api";
import type { FolderListing } from "../types";

interface Props {
  onClose: () => void;
  onImport: (folderPath: string, note: string) => void;
}

export function ImportDialog({ onClose, onImport }: Props) {
  const [listing, setListing] = useState<FolderListing | null>(null);
  const [note, setNote] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const load = async (path?: string) => {
    setLoading(true);
    setErr(null);
    try {
      const res = await api.browseFolders(path);
      setListing(res);
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, []);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <h3 style={{ margin: 0 }}>Import Song Stems</h3>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
            ✕
          </button>
        </div>

        <p style={{ margin: 0, fontSize: 12.5, color: "var(--ink-secondary)" }}>
          Pick a MultiTracks, Washed, or stem folder. HolySound measures levels, detects key &amp; tempo, and groups
          stems onto your canonical church part tracks.
        </p>

        {listing && (
          <>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              {listing.roots.map((r) => (
                <button key={r.path} type="button" className="btn btn-sm" onClick={() => load(r.path)}>
                  {r.label}
                </button>
              ))}
              {listing.parent && (
                <button type="button" className="btn btn-sm btn-ghost" onClick={() => load(listing.parent!)}>
                  ↑ Up
                </button>
              )}
            </div>

            <div className="mono" style={{ fontSize: 12, color: "var(--ink-secondary)" }}>
              {listing.display}
            </div>

            <div className="folder-list">
              {listing.folders.map((f) => (
                <button key={f.path} type="button" className="folder-item" onClick={() => load(f.path)}>
                  <span>📁 {f.name}</span>
                  {f.audio > 0 && <span className="mono">{f.audio} audio</span>}
                </button>
              ))}
              {listing.audio.slice(0, 20).map((fname) => (
                <div key={fname} className="folder-item" style={{ color: "var(--ink-muted)", cursor: "default" }}>
                  <span>♪ {fname}</span>
                </div>
              ))}
              {listing.folders.length === 0 && listing.audio.length === 0 && (
                <div style={{ padding: 14, color: "var(--ink-muted)", fontSize: 12 }}>Empty folder.</div>
              )}
            </div>
          </>
        )}

        {err && <div style={{ color: "#fca5a5", fontSize: 12.5 }}>{err}</div>}

        <input
          placeholder="Anything HolySound should know? (e.g. 'Play this song in D')"
          value={note}
          onChange={(e) => setNote(e.target.value)}
          style={{
            background: "var(--bg-chassis)",
            border: "1px solid var(--border-strong)",
            borderRadius: 6,
            padding: "7px 10px",
          }}
        />

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={!listing || loading}
            onClick={() => listing && onImport(listing.path, note)}
          >
            Import This Folder
          </button>
        </div>
      </div>
    </div>
  );
}

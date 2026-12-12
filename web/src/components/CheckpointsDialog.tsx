import { useState } from "react";
import type { AppStatePayload } from "../types";

interface Props {
  state: AppStatePayload;
  onSave: (song: string, label: string) => void;
  onRestore: (song: string, cpId: string) => void;
  onDelete: (song: string, cpId: string) => void;
  onClose: () => void;
}

export function CheckpointsDialog({ state, onSave, onRestore, onDelete, onClose }: Props) {
  const song = state.song_mix.song || state.live.scenes[0]?.name || "Sunday Set";
  const [label, setLabel] = useState("After soundcheck");
  const cps = state.song_mix.songs[song]?.checkpoints || [];

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h3>Mix Snapshots — {song}</h3>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
            Done
          </button>
        </div>

        <p className="muted-copy">
          Snapshots cover levels, pan, mute, sends and EQ by channel name. Routing and monitoring stay unchanged. Restoring saves the current mix first.
        </p>

        <div style={{ display: "flex", gap: 8 }}>
          <input
            className="text-input"
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            placeholder="Snapshot name"
            style={{ flex: 1 }}
          />
          <button
            type="button"
            className="btn btn-primary"
            disabled={!label.trim()}
            onClick={() => label.trim() && onSave(song, label.trim())}
          >
            Save Snapshot
          </button>
        </div>

        {cps.length === 0 ? (
          <div className="muted-copy" style={{ padding: "8px 0" }}>
            No snapshots saved yet for {song}.
          </div>
        ) : (
          <div>
            {cps.map((cp) => (
              <div key={cp.id} className="fact-row">
                <div>
                  <div style={{ fontWeight: 600 }}>{cp.label}</div>
                  <div className="mono" style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>
                    {cp.created_at}
                  </div>
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  <button type="button" className="btn btn-sm" onClick={() => onRestore(song, cp.id)}>
                    Restore
                  </button>
                  <button type="button" className="btn btn-ghost btn-sm" aria-label={`Delete snapshot ${cp.label}`} onClick={() => onDelete(song, cp.id)}>
                    ✕
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

import { useState } from "react";
import type { AppStatePayload } from "../types";

interface Props {
  state: AppStatePayload;
  onAddFact: (text: string) => void;
  onRemoveFact: (id: number) => void;
}

const TEMPLATES = [
  { label: "+ Audio interface", text: "Audio interface is a Scarlett 18i20" },
  { label: "+ Vocal mics", text: "Lead vocal is on Input 1 and Pastor mic is on Input 2" },
  { label: "+ Band in-ears", text: "Click and Guide go to Band In-Ears on Output 3/4" },
  { label: "+ Livestream bus", text: "Livestream feed goes to Output 7/8" },
];

export function RoomView({ state, onAddFact, onRemoveFact }: Props) {
  const [draft, setDraft] = useState("");

  const submit = () => {
    const clean = draft.trim();
    if (!clean) return;
    setDraft("");
    onAddFact(clean);
  };

  return (
    <div className="scroll-view">
      <div className="room-card">
        <div>
          <h3 style={{ margin: "0 0 4px", fontSize: 16 }}>Your Church Room</h3>
          <p className="muted-copy">
            Write down which mics and in-ear outputs your church uses. HolySound remembers this every Sunday so
            volunteers don&apos;t have to explain the setup again.
          </p>
        </div>

        <div className="chip-row">
          {TEMPLATES.map((t) => (
            <button key={t.label} type="button" className="tone-chip" onClick={() => setDraft(t.text)}>
              {t.label}
            </button>
          ))}
        </div>

        <div style={{ display: "flex", gap: 8 }}>
          <input
            className="text-input"
            placeholder="e.g. Band In-Ears are on Output 3/4, Lead Vocal is on Mic 1"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && submit()}
            style={{ flex: 1 }}
          />
          <button type="button" className="btn btn-primary" onClick={submit} disabled={!draft.trim()}>
            Save
          </button>
        </div>

        <div>
          {state.room.length === 0 ? (
            <div className="muted-copy" style={{ padding: "8px 0" }}>
              Nothing saved yet. Tap a template above or type a note about your room.
            </div>
          ) : (
            state.room.map((f) => (
              <div key={f.id} className="fact-row">
                <div>
                  <div style={{ fontSize: 13.5 }}>{f.text}</div>
                  <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>Saved {f.added}</div>
                </div>
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => onRemoveFact(f.id)}>
                  Forget
                </button>
              </div>
            ))
          )}
        </div>

        <div
          style={{
            borderTop: "1px solid var(--border-subtle)",
            paddingTop: 12,
            display: "flex",
            gap: 18,
            flexWrap: "wrap",
            fontSize: 12,
            color: "var(--ink-muted)",
          }}
        >
          <span>
            <strong style={{ color: "var(--ink-secondary)" }}>Available Outputs:</strong>{" "}
            Main Speakers, {state.live.available_outputs.join(", ")}
          </span>
        </div>
      </div>
    </div>
  );
}

import { useState } from "react";
import type { AppStatePayload } from "../types";

interface Props {
  state: AppStatePayload;
  onCmd: (cmd: string, args?: Record<string, unknown>) => void;
  onOpenSongMix: (songName: string) => void;
}

export function SongsView({ state, onCmd, onOpenSongMix }: Props) {
  const [newName, setNewName] = useState("");
  const [newBpm, setNewBpm] = useState("72");

  const playing = state.live.scenes.find((s) => s.is_playing);
  const nextIdx =
    state.live.scenes.length === 0
      ? -1
      : playing
        ? (playing.index + 1) % state.live.scenes.length
        : 0;
  const nextSong = nextIdx >= 0 ? state.live.scenes[nextIdx] : undefined;

  const addSong = () => {
    const clean = newName.trim();
    if (!clean) return;
    const bpm = parseFloat(newBpm);
    onCmd("create_scene", { name: clean, bpm: Number.isNaN(bpm) ? null : bpm });
    setNewName("");
  };

  return (
    <div className="scroll-view">
      {state.live.scenes.length > 0 && (
        <div className="run-sheet-banner">
          <div>
            <div style={{ fontSize: 11, fontWeight: 700, textTransform: "uppercase", color: "var(--ink-muted)" }}>
              {playing ? "Now Playing" : "Ready for Sunday"}
            </div>
            <div style={{ fontSize: 16, fontWeight: 700, marginTop: 2 }}>
              {playing ? playing.name : nextSong?.name}
            </div>
            <div className="muted-copy" style={{ fontSize: 12.5 }}>
              {playing && nextSong && nextSong.index !== playing.index
                ? `Up next: ${nextSong.name}`
                : "Press Start on any song below. Key changes keep tempo and leave Click & Drums untouched."}
            </div>
          </div>

          <div style={{ display: "flex", gap: 8 }}>
            {playing && (
              <button type="button" className="btn" onClick={() => onCmd("stop")}>
                ■ Stop
              </button>
            )}
            <button type="button" className="btn btn-primary" onClick={() => onCmd("fire_scene", { scene_index: nextSong?.index })}>
              {playing ? `Play Next: ${nextSong?.name ?? "Next"}` : `▶ Start ${nextSong?.name ?? "First Song"}`}
            </button>
          </div>
        </div>
      )}

      <div className="cue-list">
        {state.live.scenes.map((sc) => {
          const t = sc.transpose ?? 0;
          const shifted = t !== 0;
          const keyText =
            t === 0
              ? sc.key
                ? sc.key
                : "Original key"
              : `${t > 0 ? "Up" : "Down"} ${Math.abs(t)} ${Math.abs(t) === 1 ? "step" : "steps"}`;

          return (
            <div key={sc.index} className={`cue-row ${sc.is_playing ? "playing" : ""}`}>
              <div className="cue-left">
                <div className="cue-num mono">{sc.index + 1}</div>
                <div>
                  <div className="cue-title">{sc.name}</div>
                  <div className="cue-meta">
                    <span className="mono">{sc.bpm ? `${sc.bpm} BPM` : "No BPM"}</span>
                    {sc.sections.length > 0 && (
                      <span> · {sc.sections.map((s) => s[0]).join(" → ")}</span>
                    )}
                  </div>
                </div>
              </div>

              <div className="cue-controls">
                <div className={`transpose-group ${shifted ? "shifted" : ""}`}>
                  <button
                    type="button"
                    title="Lower key by 1 half step"
                    onClick={() => onCmd("transpose_song", { scene_index: sc.index, semitones: Math.max(-12, t - 1) })}
                  >
                    −
                  </button>
                  <button
                    type="button"
                    className={`transpose-mid ${shifted ? "shifted" : ""}`}
                    title={shifted ? "Click to reset back to original key" : "Song is in original key"}
                    onClick={() => shifted && onCmd("transpose_song", { scene_index: sc.index, semitones: 0 })}
                  >
                    {keyText}
                  </button>
                  <button
                    type="button"
                    title="Raise key by 1 half step"
                    onClick={() => onCmd("transpose_song", { scene_index: sc.index, semitones: Math.min(12, t + 1) })}
                  >
                    +
                  </button>
                </div>

                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => onOpenSongMix(sc.name)}
                  title={`Open Sound Board for ${sc.name}`}
                >
                  Mix
                </button>

                <button
                  type="button"
                  className={`btn btn-sm ${sc.is_playing ? "btn-playing" : "btn-primary"}`}
                  onClick={() =>
                    sc.is_playing ? onCmd("stop") : onCmd("fire_scene", { scene_index: sc.index })
                  }
                >
                  {sc.is_playing ? "■ Stop" : "▶ Start"}
                </button>
              </div>
            </div>
          );
        })}

        <div className="cue-row" style={{ marginTop: 6, background: "var(--bg-bay)" }}>
          <div style={{ display: "flex", gap: 8, flex: 1, flexWrap: "wrap" }}>
            <input
              className="text-input"
              placeholder="Add a song to Sunday's running order…"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && addSong()}
              style={{ flex: 1, minWidth: 200 }}
            />
            <input
              type="number"
              className="text-input mono"
              value={newBpm}
              onChange={(e) => setNewBpm(e.target.value)}
              style={{ width: 78 }}
              aria-label="Song BPM"
              title="Tempo (BPM)"
            />
            <button type="button" className="btn btn-primary" onClick={addSong}>
              + Add Song
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

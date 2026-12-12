import { useState } from "react";
import type { AppStatePayload, DiagnosticItem, LiveMetersFrame, MeterReading } from "../types";
import { ChannelDrawer } from "./ChannelDrawer";
import { ChannelStrip } from "./ChannelStrip";

interface Props {
  state: AppStatePayload;
  meters: LiveMetersFrame | null;
  onCmd: (cmd: string, args: Record<string, unknown>) => void;
  onPickSongMix: (song: string | null) => void;
  onMoveFolder: (track: string, folder: string) => void;
  onSetTrackKey: (track: string, follows: boolean) => void;
  onOpenCheckpoints: () => void;
  onOpenAudioSettings: () => void;
}

const ZERO_METER: MeterReading = { peak: 0, average: 0, clipping: false };

export function MixerView({
  state,
  meters,
  onCmd,
  onPickSongMix,
  onMoveFolder,
  onSetTrackKey,
  onOpenCheckpoints,
  onOpenAudioSettings,
}: Props) {
  const [selected, setSelected] = useState<{ kind: "track" | "return"; index: number } | null>(null);
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});

  const touchedSet = new Set(state.touched.map((s) => s.toLowerCase()));
  const liveSourceByTrack = new Map<string, { label: string; active: boolean }>();
  for (const src of state.audio_inputs?.sources ?? []) {
    if (src.route_to_track) {
      const m = meters?.audio_inputs?.find((r) => r.source_id === src.id);
      const active = Boolean(m ? m.active : src.active) && src.enabled && !src.muted;
      liveSourceByTrack.set(src.route_to_track.toLowerCase(), {
        label: src.label.length > 10 ? `${src.label.slice(0, 9)}…` : src.label,
        active,
      });
    }
  }
  const issueByTrack = new Map<string, DiagnosticItem>();
  for (const d of state.diagnostics) {
    const key = d.track.toLowerCase();
    const existing = issueByTrack.get(key);
    if (!existing || (d.severity === "critical" && existing.severity !== "critical")) {
      issueByTrack.set(key, d);
    }
  }

  const selectedStrip =
    selected?.kind === "track"
      ? state.live.tracks[selected.index]
      : selected?.kind === "return"
        ? state.live.returns[selected.index]
        : null;

  const activeSong = state.song_mix.song;
  const cpCount = activeSong ? state.song_mix.songs[activeSong]?.checkpoints.length || 0 : 0;

  return (
    <div className="tab-content">
      <div className="song-mix-bar">
        <div className="song-mix-left">
          <span style={{ color: "var(--ink-secondary)", fontWeight: 600 }}>Mixing for:</span>
          <select
            className="select-dark"
            value={activeSong ?? ""}
            onChange={(e) => onPickSongMix(e.target.value || null)}
          >
            <option value="">All songs (shared)</option>
            {state.live.scenes.map((sc) => (
              <option key={sc.index} value={sc.name}>
                {sc.index + 1}. {sc.name}
              </option>
            ))}
          </select>
          {activeSong && (
            <span style={{ fontSize: 12.5, color: "#fcd34d" }}>
              Saving mix automatically for <strong>{activeSong}</strong>
            </span>
          )}
        </div>

        <button
          type="button"
          className="btn btn-sm"
          onClick={onOpenCheckpoints}
          disabled={state.live.scenes.length === 0}
        >
          Snapshots {cpCount > 0 ? `(${cpCount})` : ""}
        </button>
      </div>

      <div className="mixer-bank">
        {state.folders.map((folder) => {
          const groupTracks = state.live.tracks.filter((t) => t.folder === folder.key);
          if (groupTracks.length === 0) return null;
          const isFolded = !!collapsed[folder.key];
          return (
            <div key={folder.key} className="folder-group">
              <button
                type="button"
                className="folder-header"
                onClick={() => setCollapsed((c) => ({ ...c, [folder.key]: !c[folder.key] }))}
              >
                <span>
                  {folder.label} ({groupTracks.length})
                </span>
                <span>{isFolded ? "▸" : "▾"}</span>
              </button>
              {!isFolded && (
                <div className="folder-strips">
                  {groupTracks.map((tr) => {
                    const liveSrc = liveSourceByTrack.get(tr.name.toLowerCase());
                    return (
                      <ChannelStrip
                        key={tr.index}
                        strip={tr}
                        colorHex={state.colors[tr.color] || "#737b87"}
                        meter={meters?.tracks?.[tr.index] ?? tr.meter ?? ZERO_METER}
                        liveInputLabel={liveSrc?.label ?? null}
                        liveInputActive={liveSrc?.active ?? false}
                        selected={selected?.kind === "track" && selected.index === tr.index}
                        touched={touchedSet.has(tr.name.toLowerCase())}
                        issue={issueByTrack.get(tr.name.toLowerCase())}
                        onSelect={() => setSelected({ kind: "track", index: tr.index })}
                        onVolume={(db) => onCmd("set_volume", { track_index: tr.index, db })}
                        onMute={(on) => onCmd("set_mute", { track_index: tr.index, on })}
                        onSolo={(on) => onCmd("set_solo", { track_index: tr.index, on })}
                      />
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}

        {state.live.returns.length > 0 && (
          <div className="folder-group">
            <button
              type="button"
              className="folder-header"
              onClick={() => setCollapsed((c) => ({ ...c, returns: !c.returns }))}
            >
              <span>Room Effects ({state.live.returns.length})</span>
              <span>{collapsed.returns ? "▸" : "▾"}</span>
            </button>
            {!collapsed.returns && (
              <div className="folder-strips">
                {state.live.returns.map((ret) => (
                  <ChannelStrip
                    key={ret.index}
                    strip={ret}
                    isReturn
                    colorHex={state.colors[ret.color] || "#7359b8"}
                    meter={meters?.returns?.[ret.index] ?? ret.meter ?? ZERO_METER}
                    selected={selected?.kind === "return" && selected.index === ret.index}
                    touched={touchedSet.has(ret.name.toLowerCase())}
                    issue={issueByTrack.get(ret.name.toLowerCase())}
                    onSelect={() => setSelected({ kind: "return", index: ret.index })}
                    onVolume={(db) => onCmd("set_volume", { track_index: ret.index, db, is_return: true })}
                    onMute={(on) => onCmd("set_mute", { track_index: ret.index, on, is_return: true })}
                    onSolo={(on) => onCmd("set_solo", { track_index: ret.index, on, is_return: true })}
                  />
                ))}
              </div>
            )}
          </div>
        )}
      </div>

      {selectedStrip && selected ? (
        <ChannelDrawer
          state={state}
          strip={selectedStrip}
          isReturn={selected.kind === "return"}
          audioInputMeters={meters?.audio_inputs}
          onCmd={onCmd}
          onMoveFolder={onMoveFolder}
          onSetTrackKey={onSetTrackKey}
          onOpenAudioSettings={onOpenAudioSettings}
          onClose={() => setSelected(null)}
        />
      ) : (
        <div className="mixer-hint-bar">
          <span>Tip: Tap any colored channel name to adjust tone, reverb, balance, or in-ear routing.</span>
          <span className="mono">{state.live.tracks.length} channels</span>
        </div>
      )}
    </div>
  );
}

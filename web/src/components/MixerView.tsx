import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { AppStatePayload, LiveMetersFrame, MeterReading } from "../types";
import { bankFor, channelsFor, filters, findChannels, type Filter } from "../mixer";
import { ChannelDrawer } from "./ChannelDrawer";
import { ChannelStrip } from "./ChannelStrip";

interface Props {
  hidden: boolean;
  issueRequest: number;
  state: AppStatePayload;
  meters: LiveMetersFrame | null;
  onCmd: (cmd: string, args: Record<string, unknown>) => Promise<void>;
  onPickSongMix: (song: string | null) => void;
  onMoveFolder: (track: string, folder: string) => void;
  onSetTrackKey: (track: string, follows: boolean) => void;
  onOpenCheckpoints: () => void;
  onOpenAudioSettings: () => void;
}

const ZERO_METER: MeterReading = { peak: 0, average: 0, clipping: false };

export function MixerView({
  hidden,
  issueRequest,
  state,
  meters,
  onCmd,
  onPickSongMix,
  onMoveFolder,
  onSetTrackKey,
  onOpenCheckpoints,
  onOpenAudioSettings,
}: Props) {
  const [selected, setSelected] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [group, setGroup] = useState("");
  const [filter, setFilter] = useState<Filter>("All");
  const [anchor, setAnchor] = useState(0);
  const [size, setSize] = useState(8);
  const board = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);

  useLayoutEffect(() => {
    if (!issueRequest) return;
    setSelected(null);
    setQuery("");
    setGroup("");
    setFilter("Issues");
    setAnchor(0);
  }, [issueRequest]);

  useLayoutEffect(() => {
    const observer = new ResizeObserver(([entry]) => {
      const width = entry.contentRect.width;
      if (width) setSize(Math.max(1, Math.floor(width / (width < 500 ? 92 : 100))));
    });
    observer.observe(board.current!);
    return () => observer.disconnect();
  }, [hidden]);

  const channels = useMemo(() => channelsFor(state), [state]);
  const { matches, counts } = useMemo(
    () => findChannels(channels, query, group, filter), [channels, query, group, filter],
  );
  useLayoutEffect(() => {
    if (filter === "Issues" && !state.diagnostics.length) {
      setFilter("All");
      setAnchor(0);
    }
  }, [filter, state.diagnostics.length]);

  const { page, pages, start, end } = bankFor(matches.length, size, anchor);
  const bank = matches.slice(start, end);
  const current = !hidden && bank.find((channel) => channel.key === selected);
  const inputMeters = new Map(meters?.audio_inputs?.map((m) => [m.source_id, m]));
  const activeSong = state.song_mix.song;
  const cpCount = activeSong ? state.song_mix.songs[activeSong]?.checkpoints.length ?? 0 : 0;
  const reset = () => {
    setQuery("");
    setGroup("");
    setFilter("All");
    setAnchor(0);
  };

  useEffect(() => {
    if (selected && !current) setSelected(null);
    if (anchor >= matches.length) setAnchor(start);
  }, [selected, current, anchor, matches.length, start]);

  useEffect(() => {
    function handleKey(event: KeyboardEvent) {
      if (event.ctrlKey || event.metaKey || event.altKey || event.defaultPrevented ||
          !board.current?.offsetWidth || document.querySelector('.modal-backdrop, [role="dialog"], dialog[open]') ||
          (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable]"))) return;
      if (selected && event.key !== "Escape") return;
      if (event.key === "/") {
        search.current?.focus();
        search.current?.select();
      } else if (event.key === "Escape" && selected) setSelected(null);
      else if (event.key === "PageDown" && page + 1 < pages) setAnchor(start + size);
      else if (event.key === "PageUp" && page > 0) setAnchor(start - size);
      else return;
      event.preventDefault();
    }
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, [page, pages, size, start, selected]);

  const ranges = useMemo(() => Array.from({ length: pages }, (_, n) => (
    <option key={n} value={n}>{n * size + 1}–{Math.min((n + 1) * size, matches.length)} of {matches.length}</option>
  )), [pages, size, matches.length]);

  if (hidden) return <div hidden ref={board} />;
  return (
    <div className="tab-content mixer" ref={board}>
      <div className="board-tools">
        <label className="channel-search">
          <svg width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
            <circle cx="8.5" cy="8.5" r="5.8"/><path d="m13 13 5 5"/>
          </svg>
          <input ref={search} type="search" placeholder="Name or #" aria-label="Find channel by name or number"
            aria-keyshortcuts="/" value={query}
            onChange={(e) => { setQuery(e.target.value); setAnchor(0); }}
            onKeyDown={(e) => {
              if (e.key === "Escape") { setQuery(""); setAnchor(0); e.currentTarget.blur(); }
            }} />
          {!query && <kbd>/</kbd>}
        </label>
        <select className="select-dark" aria-label="Channel group" value={group}
          onChange={(e) => { setGroup(e.target.value); setAnchor(0); }}>
          <option value="">All groups</option>
          {state.folders.map((f) => <option key={f.key} value={f.key}>{f.label}</option>)}
          <option value="returns">Room effects</option>
        </select>
        <label className="song-choice" title={activeSong ? `Mix changes save automatically for ${activeSong}` : "Shared mix"}>
          Mix
          <select className="select-dark" value={activeSong ?? ""}
            onChange={(e) => onPickSongMix(e.target.value || null)}>
            <option value="">All songs (shared)</option>
            {state.live.scenes.map((sc) => (
              <option key={sc.index} value={sc.name}>{sc.index + 1}. {sc.name}</option>
            ))}
          </select>
        </label>
        <button type="button" className="btn btn-sm" onClick={onOpenCheckpoints}
          disabled={state.live.scenes.length === 0}>
          Snapshots{cpCount > 0 && ` (${cpCount})`}
        </button>
      </div>

      <div className="bank-tools">
        <div className="channel-filters" role="group" aria-label="Channel filters">
          {filters.map((item) => (
            <button key={item} type="button" aria-pressed={filter === item} disabled={item === "Issues" && !state.diagnostics.length}
              onClick={() => { setFilter(filter === item ? "All" : item); setAnchor(0); }}>
              {item} <span className="mono">{counts[item]}</span>
            </button>
          ))}
        </div>
        <div className="bank-nav">
          {(query || group || filter !== "All") && <button className="clear-filters" onClick={reset}>Clear</button>}
          <button disabled={!page} aria-label="Previous bank" title="Previous bank (Page Up)" onClick={() => setAnchor(start - size)}>
            <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><path d="M10 3 5 8l5 5" /></svg>
          </button>
          <select className="select-dark mono" aria-label="Jump to channel bank" value={page}
            disabled={pages <= 1} onChange={(e) => setAnchor(Number(e.target.value) * size)}>
            {ranges}
            {!pages && <option value={0}>0 results</option>}
          </select>
          <button disabled={page + 1 >= pages} aria-label="Next bank" title="Next bank (Page Down)" onClick={() => setAnchor(start + size)}>
            <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><path d="m6 3 5 5-5 5" /></svg>
          </button>
        </div>
      </div>

      {bank.length ? (
        <div className="mixer-bank" style={{ gridTemplateColumns: `repeat(${size}, minmax(0, 1fr))` }}>
          {bank.map(({ strip, isReturn, key, id, source, issue, touched, groupName }) => {
            const addr = { track_index: strip.index, is_return: isReturn };
            const readings = isReturn ? meters?.returns : meters?.tracks;
            return (
              <ChannelStrip
                key={key}
                id={id}
                groupName={groupName}
                strip={strip}
                isReturn={isReturn}
                colorHex={state.colors[strip.color] || "#737b87"}
                meter={readings?.[strip.index] ?? strip.meter ?? ZERO_METER}
                liveInputLabel={source?.label}
                liveInputActive={source?.enabled && !source.muted && (inputMeters.get(source.id)?.active ?? source.active)}
                selected={key === selected}
                touched={touched}
                issue={issue}
                onSelect={() => setSelected(selected === key ? null : key)}
                onVolume={(db, preview) => onCmd("set_volume", { ...addr, db, preview })}
                onMute={(on) => onCmd("set_mute", { ...addr, on })}
                onSolo={state.live.backend.startsWith("ah_") || (isReturn && state.live.backend === "yamaha_rcp") ? undefined : (on) => onCmd("set_solo", { ...addr, on })}
              />
            );
          })}
        </div>
      ) : (
        <div className="empty-bank">
          {channels.length ? <>No matching channels<button className="btn" onClick={reset}>Show all channels</button></> : "No channels connected"}
        </div>
      )}

      {current ? (
        <ChannelDrawer
          key={current.key}
          state={state}
          strip={current.strip}
          isReturn={current.isReturn}
          audioInputMeters={meters?.audio_inputs}
          onCmd={onCmd}
          onMoveFolder={onMoveFolder}
          onSetTrackKey={onSetTrackKey}
          onOpenAudioSettings={onOpenAudioSettings}
          onClose={() => setSelected(null)}
        />
      ) : (
        <div className="mixer-hint-bar">
          <span>Tap a name for tone and routing. Tap a level to enter dB.</span>
          <span>{state.live.tracks.length} channels · {state.live.returns.length} returns</span>
        </div>
      )}
    </div>
  );
}

import type { AppStatePayload, DiagnosticItem } from "./types";

export const filters = ["All", "Issues", "Muted", "Soloed"] as const;
export type Filter = typeof filters[number];

export function channelsFor(state: AppStatePayload) {
  const issues = new Map<string, DiagnosticItem>();
  for (const issue of state.diagnostics) {
    const key = issue.track.toLowerCase();
    if (!issues.has(key) || issue.severity === "critical") issues.set(key, issue);
  }
  const touched = new Set(state.touched.map((name) => name.toLowerCase()));
  const sources = new Map(state.audio_inputs?.sources.map((s) => [s.route_to_track?.toLowerCase(), s]));
  const groups = new Map(state.folders.map((f) => [f.key, f.label]));

  return [...state.live.tracks, ...state.live.returns].map((strip) => {
    const name = strip.name.toLowerCase();
    const isReturn = "letter" in strip;
    const id = isReturn ? `FX ${strip.letter}` : String(strip.index + 1).padStart(2, "0");
    return {
      // Never use the position in the filtered bank as a command address.
      key: `${state.live.backend}:${isReturn ? "return" : "track"}:${strip.index}:${strip.name}`,
      id, strip, isReturn,
      group: isReturn ? "returns" : strip.folder,
      groupName: isReturn ? "Effects" : groups.get(strip.folder) ?? "Other",
      source: isReturn ? undefined : sources.get(name),
      issue: issues.get(name),
      touched: touched.has(name),
    };
  });
}

export type Channel = ReturnType<typeof channelsFor>[number];

export function findChannels(channels: Channel[], query: string, group: string, filter: Filter) {
  const text = query.trim().toLowerCase();
  const number = /^#?0*(\d+)$/.exec(text);
  const counts = { All: 0, Issues: 0, Muted: 0, Soloed: 0 };
  const matches = channels.filter(({ strip, isReturn, id, issue, group: key }) => {
    if (group && key !== group) return false;
    if (number) {
      if (isReturn || strip.index + 1 !== Number(number[1])) return false;
    } else if (!strip.name.toLowerCase().includes(text) && !id.toLowerCase().includes(text)) return false;

    counts.All++;
    if (issue) counts.Issues++;
    if (strip.mute) counts.Muted++;
    if (strip.solo) counts.Soloed++;
    switch (filter) {
      case "All": return true;
      case "Issues": return !!issue;
      case "Muted": return strip.mute;
      case "Soloed": return strip.solo;
    }
  });
  return { matches, counts };
}

export function bankFor(total: number, size: number, anchor: number) {
  const pages = Math.ceil(total / size);
  const page = Math.max(0, Math.min(pages - 1, Math.floor(anchor / size)));
  const start = page * size;
  const end = Math.min(start + size, total);
  return { pages, page, start, end };
}

// Keep the most urgent finding visible, even on a crowded board.
export function soundCheck(items: DiagnosticItem[]): string[] {
  const seen = new Set<string>();
  const lines: string[] = [];
  for (const d of [...items].sort((a, b) => Number(b.severity === "critical") - Number(a.severity === "critical"))) {
    const key = `${d.code}:${d.track}`;
    if (seen.has(key)) continue;
    seen.add(key);
    if (d.code === "click_on_main") lines.push(`${d.track} is routed to Main. Check the band’s monitor output before pressing Play.`);
    else if (d.code === "live_mic_silent") lines.push(`${d.track} has monitoring off. Verify the input before opening the mic.`);
    else lines.push(d.message.includes(d.track) ? d.message : `${d.track} · ${d.message}`);
  }
  return lines;
}

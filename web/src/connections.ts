import type { ConsoleSettings, DiscoveredConsole, MidiConnection } from "./types";

export function waitingForMidi(midi: MidiConnection) {
  return Boolean((midi.saved_input && !midi.connected_input) || (midi.saved_output && !midi.connected_output));
}

export function consoleTarget(device: DiscoveredConsole, saved?: ConsoleSettings): ConsoleSettings {
  const { backend, host, port, channels } = device;
  // Preserve the booth's channel count when rediscovering a desk at a different address.
  return { backend, host, port, channels: saved?.backend === backend && saved.channels ? saved.channels : channels };
}

export function connectionWarning(deskOffline: boolean, midi: MidiConnection) {
  const missing = [
    deskOffline && "Soundboard",
    midi.saved_input && !midi.connected_input && "MIDI input",
    midi.saved_output && !midi.connected_output && "MIDI output",
  ].filter(Boolean);
  return missing.length ? `${missing.join(" + ")} offline. Retrying automatically.` : "";
}

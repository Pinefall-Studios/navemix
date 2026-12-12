import assert from "node:assert/strict";
import test from "node:test";
import { connectionWarning, consoleTarget, waitingForMidi } from "../src/connections.ts";

test("optional MIDI stays quiet and a missing input is visible alongside a connected output", () => {
  assert.equal(connectionWarning(false, {}), "");
  const midi = { saved_input: "Surface", saved_output: "Feedback", connected_output: "Feedback" };
  assert.equal(waitingForMidi(midi), true);
  assert.equal(connectionWarning(true, midi), "Soundboard + MIDI input offline. Retrying automatically.");
  midi.connected_input = "Surface";
  assert.equal(waitingForMidi(midi), false);
  assert.equal(connectionWarning(false, midi), "");
});

test("a discovered address preserves channel count only for the configured console family", () => {
  const desk = { backend: "x32", host: "10.0.0.8", port: 10023, channels: 32 };
  assert.deepEqual(consoleTarget(desk, { backend: "x32", host: "10.0.0.4", channels: 24 }), { ...desk, channels: 24 });
  assert.deepEqual(consoleTarget(desk, { backend: "simulated", channels: 512 }), desk);
});

import assert from "node:assert/strict";
import test from "node:test";
import { dbToPercent, formatLevel, percentToDb } from "../src/api.ts";
import { bankFor, channelsFor, findChannels, soundCheck } from "../src/mixer.ts";

const channels = channelsFor({
  live: {
    backend: "simulated",
    tracks: Array.from({ length: 512 }, (_, index) => ({
      index, name: index < 2 ? "Vocal" : `Channel ${index + 1}`,
      folder: index < 2 ? "vocals" : "other", mute: index === 511, solo: index === 1,
    })),
    returns: [{ index: 0, letter: "A", name: "A-Reverb" }, { index: 1, letter: "B", name: "B-Delay" }],
  },
  folders: [{ key: "vocals", label: "Vocals" }],
  diagnostics: [
    { track: "channel 512", severity: "critical" },
    { track: "Channel 512", severity: "warning" },
  ],
  touched: ["Vocal"],
});

test("banks cover every address once and clamp after resizing or removing channels", () => {
  for (const size of [1, 3, 8, 10, 14, 32]) {
    const seen = [];
    for (let anchor = 0; anchor < channels.length; anchor += size) {
      const { start, end } = bankFor(channels.length, size, anchor);
      assert.ok(end - start <= size);
      seen.push(...channels.slice(start, end).map((c) => c.key));
    }
    assert.deepEqual(seen, channels.map((c) => c.key));
    assert.equal(new Set(seen).size, 514);
  }
  assert.deepEqual(bankFor(514, 10, 511), { pages: 52, page: 51, start: 510, end: 514 });
  assert.equal(bankFor(12, 10, 512).start, 10);
  assert.equal(bankFor(0, 10, 512).start, 0);
});

test("exact channel numbers, duplicate names and returns keep their original indices", () => {
  for (const query of ["2", "#02", " 002 "]) {
    assert.deepEqual(findChannels(channels, query, "", "All").matches, [channels[1]]);
  }
  assert.deepEqual(findChannels(channels, "voc", "vocals", "Soloed").matches, [channels[1]]);
  const [delay] = findChannels(channels, "FX B", "returns", "All").matches;
  assert.equal(delay.isReturn, true);
  assert.equal(delay.strip.index, 1);
  assert.notEqual(delay.key, channels[1].key);
});

test("filter counts reflect the search and group, with critical diagnostics first", () => {
  const { matches, counts } = findChannels(channels, "#512", "other", "Issues");
  assert.deepEqual(counts, { All: 1, Issues: 1, Muted: 1, Soloed: 0 });
  assert.equal(matches[0].issue.severity, "critical");
  assert.equal(matches[0].strip.index, 511);
  assert.deepEqual(findChannels(channels, "#512", "vocals", "All").matches, []);
});

test("the fader law keeps every tenth of a dB through the round trip", () => {
  for (let i = -700; i <= 60; i++) assert.equal(percentToDb(dbToPercent(i / 10)), i / 10);
  assert.equal(dbToPercent(0), 80);
  assert.equal(formatLevel(-70), "Off");
  assert.equal(formatLevel(0), "0.0 dB");
  assert.equal(formatLevel(1.1), "+1.1 dB");
});

test("sound check prioritizes a late critical route without mutating the board", () => {
  const items = Array.from({length: 512}, (_, n) => ({
    severity: "warning", code: "eq_problem", track: `Vocal ${n}`, message: "Missing low cut",
  }));
  items.push(items[0], {severity: "critical", code: "click_on_main", track: "Click"});
  const lines = soundCheck(items);
  assert.equal(lines.length, 513);
  assert.match(lines[0], /Click.*Main/);
  assert.equal(items[0].track, "Vocal 0");
});

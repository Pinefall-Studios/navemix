import assert from "node:assert/strict";
import test from "node:test";
import { Balance, bands } from "../src/soundcheck.ts";
import { renderTestTrack, trackRate, trackSeconds } from "../src/testTrack.ts";

test("the practice loop has audio, headroom and the displayed duration", () => {
  const samples = renderTestTrack();
  assert.equal(samples.length, trackRate * trackSeconds);
  const peak = samples.reduce((value, x) => Math.max(value, Math.abs(x)), 0);
  assert.ok(peak > 0.8 && peak < 0.9);
});

test("each EQ cut follows measured energy and releases on silence", () => {
  for (const [index, band] of bands.entries()) {
    const detector = new Balance();
    const input = new Float32Array(1024).fill(-Infinity);
    const measure = () => detector.measure(input, 10, 0.05);
    assert.ok(measure().every(g => g === 0));
    input[band.hz / 10] = band.threshold + 5;
    assert.equal(Math.abs(measure()[index]), 0);
    for (let n = 0; n < 40; n++) measure();
    const result = measure();
    assert.ok(result[index] < -3);
    assert.ok(result.slice(0, 3).every((g, i) => i === index || g === 0));
    input.fill(-Infinity);
    for (let n = 0; n < 40; n++) measure();
    assert.ok(measure().every(g => g === 0));
  }
});

test("loud signals have bounded EQ and level reduction", () => {
  const result = new Balance().measure(new Float32Array(1024), 10, 0.05);
  assert.deepEqual(result, [-6, -6, -6, -4]);
});

// Run with: node --test board-web/www/capture-worklet.test.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

/** Loads the worklet with a fake audio thread, and gives what it posts. */
function load() {
  const posted = [];
  let Capture;
  const Processor = class {
    port = { postMessage: (message) => posted.push(message) };
  };
  const source = readFileSync(new URL("capture-worklet.js", import.meta.url), "utf8");
  new Function("AudioWorkletProcessor", "registerProcessor", source)(Processor, (_, made) => (Capture = made));
  const node = new Capture();
  return {
    posted,
    tell: (data) => node.port.onmessage({ data }),
    hear: (length) => node.process([[new Float32Array(length).fill(0.5)]]),
  };
}

test("closing with flush hands over the block under way, then confirms", () => {
  const worklet = load();
  worklet.tell({ gate: true, turn: 7 });
  worklet.hear(1024);
  worklet.hear(100);
  worklet.tell({ gate: false, flush: true });
  assert.deepEqual(
    worklet.posted.map(({ turn, samples, done }) => [turn, samples?.length, done]),
    [
      [7, 1024, undefined],
      [7, 100, undefined],
      [7, undefined, true],
    ],
  );
});

test("without a turn the blocks are bare and nothing is confirmed", () => {
  const worklet = load();
  worklet.tell({ gate: true });
  worklet.hear(1030);
  worklet.tell({ gate: false });
  assert.equal(worklet.posted.length, 1);
  assert.equal(worklet.posted[0].length, 1024);
});

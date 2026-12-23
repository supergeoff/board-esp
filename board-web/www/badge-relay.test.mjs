// Run with: node --test board-web/www/badge-relay.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

import { createRelay, voiceFrame } from "./badge-relay.js";

/** What went on the wire: the type of a text, or "voice <turn> <samples>". */
const name = (data) => {
  if (typeof data === "string") return JSON.parse(data).type;
  const view = new DataView(data);
  return `voice ${view.getUint32(0, true)} ${(data.byteLength - 4) / 2}`;
};

/** A badge whose messages leave only while linked, like the one in Rust. */
function setup() {
  const sockets = [];
  const timers = [];
  const states = [];
  const texts = [];
  let linked = false;
  class Socket {
    constructor(url) {
      this.url = url;
      this.wire = [];
      this.closed = false;
      sockets.push(this);
    }
    send(data) {
      this.wire.push(data);
    }
    close() {
      this.closed = true;
    }
  }
  const board = {
    badge_relay_link: (open) => (linked = open),
    badge_relay_receive: (text) => texts.push(text),
    badge_relay_take: () => (linked ? board.queue.shift() : undefined),
    queue: [],
  };
  const relay = createRelay({
    board,
    session: "s-1",
    WebSocket: Socket,
    setTimeout: (run, ms) => timers.push({ run, ms }),
    clearTimeout: () => timers.splice(0),
    onState: (state) => states.push(state),
  });
  const say = (type, turn) => board.queue.push(JSON.stringify({ type, turn }));
  const socket = () => sockets.at(-1);
  const wire = () => socket().wire.map(name);
  return { relay, board, say, sockets, socket, wire, timers, states, texts, linked: () => linked };
}

const block = (length = 4) => new Float32Array(length).fill(0.5);

test("a voice frame is the turn then 16-bit samples", () => {
  const view = new DataView(voiceFrame(0x01020304, new Float32Array([0, 1, -1, 2])));
  assert.equal(view.byteLength, 12);
  assert.deepEqual([...new Uint8Array(view.buffer, 0, 4)], [4, 3, 2, 1]);
  assert.deepEqual(
    [4, 6, 8, 10].map((at) => view.getInt16(at, true)),
    [0, 32767, -32768, 32767],
  );
});

test("hello leaves first and messages of the relay reach the badge", () => {
  const s = setup();
  s.relay.start();
  assert.equal(s.socket().url, "ws://127.0.0.1:8766/badge");
  s.socket().onopen();
  assert.deepEqual(JSON.parse(s.socket().wire[0]), { type: "hello", version: 1, session: "s-1" });
  s.socket().onmessage({ data: '{"type":"link","on":true}' });
  assert.deepEqual(s.texts, ['{"type":"link","on":true}']);
  assert.deepEqual(s.states, ["connecting", "open"]);
});

test("send waits for the last block of the voice", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.relay.begin(1);
  s.say("start", 1);
  s.relay.pump();
  s.relay.voice(1, block());
  s.say("send", 1);
  s.say("mute", 1);
  s.relay.pump();
  assert.deepEqual(s.wire(), ["hello", "start", "voice 1 4"]);
  s.relay.voice(1, block(2));
  s.relay.end(1);
  assert.deepEqual(s.wire().slice(3), ["voice 1 2", "send", "mute"]);
});

test("kept voice leaves between start and send when the link returns", () => {
  const s = setup();
  s.relay.start();
  s.relay.begin(1);
  s.relay.voice(1, block());
  s.relay.end(1);
  s.socket().onopen();
  // The order in which Rust gives them back.
  s.board.queue.unshift(JSON.stringify({ type: "output" }));
  s.say("start", 1);
  s.say("send", 1);
  s.relay.pump();
  assert.deepEqual(s.wire(), ["hello", "output", "start", "voice 1 4", "send"]);
});

test("voice of an abandoned turn never leaves", () => {
  const s = setup();
  s.relay.start();
  s.relay.begin(1);
  s.relay.voice(1, block());
  s.relay.end(1);
  s.relay.begin(2);
  s.relay.voice(2, block(2));
  s.relay.end(2);
  s.socket().onopen();
  s.say("start", 2);
  s.relay.pump();
  assert.deepEqual(s.wire(), ["hello", "start", "voice 2 2"]);

  const dropped = setup();
  dropped.relay.start();
  dropped.relay.begin(1);
  dropped.relay.voice(1, block());
  dropped.socket().onopen();
  dropped.say("discard", 1);
  dropped.say("start", 1);
  dropped.relay.pump();
  assert.deepEqual(dropped.wire(), ["hello", "discard", "start"]);
});

test("thirty seconds of voice are kept at most", () => {
  const s = setup();
  s.relay.start();
  s.relay.begin(1);
  for (let second = 0; second < 40; second += 1) s.relay.voice(1, block(16000));
  s.socket().onopen();
  s.say("start", 1);
  s.relay.pump();
  assert.equal(s.wire().filter((sent) => sent.startsWith("voice")).length, 30);
});

test("send waits 200 ms at most for a last block that does not come", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.relay.begin(1);
  s.say("start", 1);
  s.say("send", 1);
  s.relay.closing(1);
  s.relay.pump();
  assert.deepEqual(s.wire(), ["hello", "start"]);
  assert.deepEqual(s.timers.map((timer) => timer.ms), [200]);
  s.timers.shift().run();
  assert.deepEqual(s.wire().slice(2), ["send"]);
});

test("no block of a discarded turn leaves", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.relay.begin(1);
  s.say("start", 1);
  s.say("discard", 1);
  s.relay.pump();
  s.relay.voice(1, block());
  assert.deepEqual(s.wire(), ["hello", "start", "discard"]);
});

test("voice of a take cut by the link does not go out on the next socket", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.relay.begin(1);
  s.say("start", 1);
  s.relay.pump();
  s.socket().onclose({ code: 1006 });
  s.timers.shift().run();
  s.socket().onopen();
  s.relay.voice(1, block());
  assert.deepEqual(s.wire(), ["hello"]);
});

test("stopping closes the socket even when the badge has crashed", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.board.badge_relay_link = () => {
    throw new Error("unreachable");
  };
  s.relay.stop();
  assert.equal(s.socket().closed, true);
});

test("a lost link tells the badge and tries again two seconds later", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.socket().onclose({ code: 1006 });
  assert.equal(s.linked(), false);
  assert.equal(s.states.at(-1), "down");
  assert.deepEqual(s.timers.map((timer) => timer.ms), [2000]);
  s.timers.shift().run();
  assert.equal(s.sockets.length, 2);
  // The notice stays while the next try is under way.
  assert.equal(s.states.at(-1), "down");
  s.socket().onopen();
  assert.equal(s.states.at(-1), "open");
});

test("after 4001 and 4002 the page tries again only when asked", () => {
  for (const [code, state] of [[4001, "version"], [4002, "replaced"]]) {
    const s = setup();
    s.relay.start();
    s.socket().onopen();
    s.socket().onclose({ code });
    assert.equal(s.states.at(-1), state);
    assert.deepEqual(s.timers, []);
    s.relay.start();
    assert.equal(s.sockets.length, 2);
  }
});

test("stopping closes the socket without another try", () => {
  const s = setup();
  s.relay.start();
  s.socket().onopen();
  s.relay.stop();
  assert.equal(s.socket().closed, true);
  assert.equal(s.socket().onclose, null);
  assert.deepEqual(s.timers, []);
});

test("positive and negative samples use their own full scale", () => {
  const view = new DataView(voiceFrame(1, new Float32Array([0.5, -0.5])));
  assert.deepEqual([view.getInt16(4, true), view.getInt16(6, true)], [16383, -16384]);
});

test("nothing is taken from the badge without an open socket", () => {
  const s = setup();
  const takenWhileClosed = () => {
    s.board.badge_relay_link(true);
    s.say("replay");
    s.relay.pump();
    return 1 - s.board.queue.splice(0).length;
  };
  assert.equal(takenWhileClosed(), 0);
  s.relay.start();
  s.socket().onopen();
  s.socket().onclose({ code: 1006 });
  assert.equal(takenWhileClosed(), 0);
});

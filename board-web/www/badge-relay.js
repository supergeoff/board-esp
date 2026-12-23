// The link to the relay of the Mac. The badge in Rust keeps its messages and their order; this
// side carries them over the WebSocket, and holds the voice so that it leaves in its place:
// after the `start` of its turn and before its `send`, and never after its `discard`. Nothing here is stored or logged.

export const URL = "ws://127.0.0.1:8766/badge";
/** The only page that the relay accepts. */
export const PAGE_ORIGIN = "http://127.0.0.1:8765";
export const RATE = 16000;
const VERSION = 1;
const RETRY_MS = 2000;
/** How long `send` waits for the last block of a closed take. */
const LAST_BLOCK_MS = 200;
/** Voice kept while its turn cannot leave yet. */
const KEPT_SAMPLES = 30 * RATE;
/** Close codes after which the page does not try again on its own. */
const FINAL = { 4001: "version", 4002: "replaced" };

/** The turn on 4 bytes, then 16-bit mono PCM, all little-endian. */
export function voiceFrame(turn, samples) {
  const frame = new DataView(new ArrayBuffer(4 + samples.length * 2));
  frame.setUint32(0, turn, true);
  samples.forEach((sample, at) => {
    const value = Math.max(-1, Math.min(1, sample));
    frame.setInt16(4 + at * 2, value < 0 ? value * 0x8000 : value * 0x7fff, true);
  });
  return frame.buffer;
}

/** `onState` gets "connecting", "open", "down", "version" or "replaced". */
export function createRelay({ board, session, WebSocket, setTimeout, clearTimeout, onState }) {
  let socket = null;
  let open = false;
  let timer = null;
  // Texts taken from the badge that have not left yet.
  let queue = [];
  // The turn whose `start` has left: its voice goes straight out.
  let sentTurn = null;
  // The voice of the latest turn, until its `start` leaves. An older turn is abandoned.
  let kept = null;
  // Turns whose microphone has not handed over its last block.
  const recording = new Set();

  function pump() {
    if (!open) return;
    for (let text = board.badge_relay_take(); text !== undefined; text = board.badge_relay_take()) {
      queue.push(text);
    }
    while (queue.length) {
      const { type, turn } = JSON.parse(queue[0]);
      if (type === "send" && recording.has(turn)) return;
      socket.send(queue.shift());
      if (type === "start") {
        sentTurn = turn;
        if (kept?.turn === turn) {
          kept.blocks.forEach((samples) => socket.send(voiceFrame(turn, samples)));
          kept = null;
        }
      } else if (type === "discard") {
        if (sentTurn === turn) sentTurn = null;
        if (kept?.turn === turn) kept = null;
      }
    }
  }

  function begin(turn) {
    recording.add(turn);
    kept = { turn, blocks: [], length: 0 };
  }

  function voice(turn, samples) {
    if (open && turn === sentTurn) {
      socket.send(voiceFrame(turn, samples));
    } else if (kept?.turn === turn && kept.length + samples.length <= KEPT_SAMPLES) {
      kept.blocks.push(samples);
      kept.length += samples.length;
    }
  }

  function end(turn) {
    recording.delete(turn);
    pump();
  }

  // The last block may never come: the microphone went away, or its audio thread sleeps.
  function closing(turn) {
    setTimeout(() => end(turn), LAST_BLOCK_MS);
  }

  function reset() {
    open = false;
    queue = [];
    sentTurn = null;
    try {
      board.badge_relay_link(false);
    } catch {
      // A badge that crashed hears nothing more.
    }
  }

  function connect() {
    socket = new WebSocket(URL);
    socket.onopen = () => {
      open = true;
      socket.send(JSON.stringify({ type: "hello", version: VERSION, session }));
      board.badge_relay_link(true);
      onState("open");
      pump();
    };
    socket.onmessage = (event) => {
      if (typeof event.data === "string") board.badge_relay_receive(event.data);
    };
    socket.onclose = (event) => {
      reset();
      const final = FINAL[event.code];
      onState(final ?? "down");
      if (!final) timer = setTimeout(connect, RETRY_MS);
    };
  }

  function start() {
    onState("connecting");
    connect();
  }

  function stop() {
    clearTimeout(timer);
    if (!socket) return;
    socket.onopen = socket.onmessage = socket.onclose = null;
    socket.close();
    reset();
  }

  return { start, stop, pump, begin, voice, end, closing };
}

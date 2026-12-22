// Sound and microphone of the page. The board in Rust decides every state: this file plays the
// samples that it hands over, and feeds it the capture. Nothing here keeps a state of its own
// beyond the devices.
import * as board from "./pkg/board_web.js";

const SOUND_RATE = 16000;

let context = null;
let nextStart = 0;
const playing = new Set();
let mic = null;
let workletLoaded = false;
// Counts the requests and the cuts of the microphone: a request that finds the number changed
// after an await was overtaken, and undoes what it made.
let generation = 0;
let pending = false;

// The browser only starts audio after a gesture, so the context is created at the first one.
function ensureContext() {
  if (!context) {
    const Context = window.AudioContext || window.webkitAudioContext;
    if (!Context) return null;
    context = new Context({ latencyHint: "interactive" });
  }
  if (context.state === "suspended") context.resume().catch(() => {});
  return context;
}

export function unlockOnGesture() {
  const unlock = () => ensureContext();
  for (const name of ["pointerdown", "keydown"]) {
    window.addEventListener(name, unlock, { capture: true, passive: true });
  }
}

function play(samples) {
  const audio = ensureContext();
  if (!audio) return;
  const buffer = audio.createBuffer(1, samples.length, SOUND_RATE);
  buffer.copyToChannel(samples, 0);
  const source = audio.createBufferSource();
  source.buffer = buffer;
  source.connect(audio.destination);
  // After what is queued: the two stages of a take follow each other.
  const at = Math.max(audio.currentTime + 0.01, nextStart);
  source.start(at);
  nextStart = at + buffer.duration;
  playing.add(source);
  source.onended = () => playing.delete(source);
}

function stopAll() {
  for (const source of playing) {
    try {
      source.stop();
    } catch {
      // A source that already ended has nothing to stop.
    }
  }
  playing.clear();
  nextStart = 0;
}

// Plays what the board asks for: samples, or an empty array to cut the sound.
export function pump() {
  for (let sound = board.next_sound(); sound !== undefined; sound = board.next_sound()) {
    if (sound.length === 0) stopAll();
    else play(sound);
  }
}

const explain = (error) => {
  switch (error && error.name) {
    case "NotAllowedError":
    case "SecurityError":
      return "Micro refusé par le navigateur.";
    case "NotFoundError":
    case "OverconstrainedError":
      return "Aucun micro trouvé.";
    case "NotReadableError":
      return "Le micro est utilisé par un autre programme.";
    default:
      return error && error.message === "unsupported"
        ? "Ce navigateur ne donne pas accès au micro."
        : "Le micro n'a pas pu démarrer.";
  }
};

async function startCapture(audio, stream) {
  if (!workletLoaded) {
    await audio.audioWorklet.addModule("capture-worklet.js");
    workletLoaded = true;
  }
  const source = audio.createMediaStreamSource(stream);
  const node = new AudioWorkletNode(audio, "capture", {
    numberOfInputs: 1,
    numberOfOutputs: 0,
    channelCount: 1,
    channelCountMode: "explicit",
  });
  node.port.onmessage = (event) => board.capture(event.data, audio.sampleRate);
  source.connect(node);
  return { stream, source, node, gate: false };
}

function stopTracks(stream) {
  stream.getTracks().forEach((track) => {
    track.onended = null;
    track.stop();
  });
}

// Undoes a capture: the worklet ends, the graph is cut and the tracks stop.
function release(parts) {
  if (parts.node) {
    parts.node.port.postMessage({ stop: true });
    parts.node.port.onmessage = null;
    parts.node.disconnect();
  }
  if (parts.source) parts.source.disconnect();
  stopTracks(parts.stream);
}

// The board records raw sound, so the browser's own processing stays off.
const CONSTRAINTS = {
  audio: {
    channelCount: 1,
    echoCancellation: false,
    noiseSuppression: false,
    autoGainControl: false,
  },
};

export function micPending() {
  return pending;
}

export function micActive() {
  return mic !== null;
}

// Asks for the microphone. Gives "" when it works, a short message when it fails, and null when
// the request was overtaken (a cut, a reset or another request) and changed nothing.
export async function enableMic(onLost) {
  if (pending) return null;
  if (mic) return "";
  generation += 1;
  const mine = generation;
  pending = true;
  let stream = null;
  let parts = null;
  let ended = false;
  try {
    const devices = navigator.mediaDevices;
    if (!devices || !devices.getUserMedia) throw new Error("unsupported");
    const audio = ensureContext();
    if (!audio || !audio.audioWorklet) throw new Error("unsupported");
    stream = await devices.getUserMedia(CONSTRAINTS);
    if (mine !== generation) {
      stopTracks(stream);
      return null;
    }
    // A device that goes away ends its tracks: the board loses its microphone. The handler is
    // set before the next await, so an end during the setup is not missed.
    stream.getTracks().forEach((track) => {
      track.onended = () => {
        ended = true;
        if (mic && mic.stream === stream) onLost();
      };
    });
    parts = await startCapture(audio, stream);
    if (mine !== generation) {
      release(parts);
      return null;
    }
    if (ended || stream.getTracks().some((track) => track.readyState === "ended")) {
      release(parts);
      pending = false;
      return "Le micro s'est arrêté.";
    }
    mic = parts;
  } catch (error) {
    if (parts) release(parts);
    else if (stream) stopTracks(stream);
    if (mine !== generation) return null;
    pending = false;
    return explain(error);
  }
  pending = false;
  board.set_mic(true);
  return "";
}

// Stops the tracks, and any request still pending. The board gets back to "no microphone", and
// cancels a take in progress.
export function disableMic() {
  generation += 1;
  pending = false;
  if (mic) {
    release(mic);
    mic = null;
  }
  board.set_mic(false);
}

// Tells the worklet when a take records, as the board says: nothing captured outside a take
// leaves the audio thread.
export function syncCapture() {
  if (!mic) return;
  const on = board.capturing();
  if (on !== mic.gate) {
    mic.gate = on;
    mic.node.port.postMessage({ gate: on });
  }
}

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
  return { stream, source, node };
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

// Asks for the microphone. Gives "" when it works, else a short message for the page.
export async function enableMic(onLost) {
  if (mic) return "";
  const devices = navigator.mediaDevices;
  let stream = null;
  try {
    if (!devices || !devices.getUserMedia) throw new Error("unsupported");
    const audio = ensureContext();
    if (!audio || !audio.audioWorklet) throw new Error("unsupported");
    stream = await devices.getUserMedia(CONSTRAINTS);
    mic = await startCapture(audio, stream);
  } catch (error) {
    if (stream) stream.getTracks().forEach((track) => track.stop());
    mic = null;
    return explain(error);
  }
  // A device that goes away ends its tracks: the board loses its microphone.
  mic.stream.getTracks().forEach((track) => {
    track.onended = () => {
      if (mic && mic.stream === stream) onLost();
    };
  });
  board.set_mic(true);
  return "";
}

// Stops the tracks. The board gets back to "no microphone", and cancels a take in progress.
export function disableMic() {
  if (mic) {
    mic.source.disconnect();
    mic.node.port.onmessage = null;
    mic.node.disconnect();
    mic.stream.getTracks().forEach((track) => {
      track.onended = null;
      track.stop();
    });
    mic = null;
  }
  board.set_mic(false);
}

export function micActive() {
  return mic !== null;
}

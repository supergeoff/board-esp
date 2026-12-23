// Drives the badge page: the canvas, the two buttons, the simulated phone and the microphone.
// The badge in Rust decides every state.
import init, * as board from "./pkg/board_web.js";

const SIZE = 466;
const THEME_KEY = "badge-sim-theme";
const LISTENING = "Écoute";
const SLEEP_TEXT = "Le badge dort. Touche l'écran ou appuie sur un bouton pour le réveiller.";
const FAKE_NOTE = "Micro coupé : une voix fictive est simulée.";
// Turns the RMS of a block into a level: a normal voice passes 0.05, a quiet room stays under.
const LEVEL_GAIN = 5;
const FAKE_PERIOD_MS = 120;

const byId = (id) => document.getElementById(id);
const canvas = byId("disc");
const context = canvas.getContext("2d");

function showError(message) {
  byId("error").firstElementChild.textContent = message;
  byId("error").hidden = false;
}

function wireTheme() {
  const buttons = document.querySelectorAll("[data-theme-choice]");
  const apply = (choice) => {
    if (choice === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = choice;
    buttons.forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.themeChoice === choice)));
  };
  // Storage can refuse (private mode): the choice then lasts as long as the page.
  let stored = null;
  try {
    stored = localStorage.getItem(THEME_KEY);
  } catch {}
  apply(stored === "light" || stored === "dark" ? stored : "system");
  buttons.forEach((button) =>
    button.addEventListener("click", () => {
      const choice = button.dataset.themeChoice;
      apply(choice);
      try {
        if (choice === "system") localStorage.removeItem(THEME_KEY);
        else localStorage.setItem(THEME_KEY, choice);
      } catch {}
    }),
  );
}

let audio = null;

// A browser only starts audio after a gesture.
function ensureAudio() {
  if (!audio && window.AudioContext) audio = new AudioContext();
  if (audio?.state === "suspended") audio.resume().catch(() => {});
  return audio;
}

function beep() {
  if (audio?.state !== "running") return;
  const tone = audio.createOscillator();
  const volume = audio.createGain();
  tone.frequency.value = 880;
  volume.gain.value = 0.05;
  tone.connect(volume).connect(audio.destination);
  tone.start();
  tone.stop(audio.currentTime + 0.08);
}

let mic = null;
let workletLoaded = false;
let stopped = false;

function level(samples) {
  if (board.badge_status() !== LISTENING) return;
  let sum = 0;
  for (const sample of samples) sum += sample * sample;
  board.badge_level(Math.min(1, Math.sqrt(sum / samples.length) * LEVEL_GAIN));
}

async function openMic() {
  const context = ensureAudio();
  if (!context?.audioWorklet || !navigator.mediaDevices?.getUserMedia) {
    throw new Error("unsupported");
  }
  // Automatic gain would raise the noise of a quiet room to the level of speech.
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, autoGainControl: false },
  });
  try {
    if (!workletLoaded) {
      await context.audioWorklet.addModule("capture-worklet.js");
      workletLoaded = true;
    }
    const source = context.createMediaStreamSource(stream);
    const node = new AudioWorkletNode(context, "capture", {
      numberOfInputs: 1,
      numberOfOutputs: 0,
      channelCount: 1,
      channelCountMode: "explicit",
    });
    node.port.onmessage = (event) => level(event.data);
    source.connect(node);
    return { stream, source, node, gate: false };
  } catch (error) {
    stream.getTracks().forEach((track) => track.stop());
    throw error;
  }
}

function closeMic(note = FAKE_NOTE) {
  if (mic) {
    mic.node.port.postMessage({ stop: true });
    mic.node.port.onmessage = null;
    mic.source.disconnect();
    mic.stream.getTracks().forEach((track) => track.stop());
    mic = null;
  }
  byId("mic").textContent = "Activer le micro";
  byId("mic-note").textContent = note;
}

// A held Enter would click again and again: the real button gives one press.
function ignoreRepeats(button) {
  button.addEventListener("keydown", (event) => {
    if (event.repeat) event.preventDefault();
  });
}

function wireMic() {
  const button = byId("mic");
  // Not `disabled`: it takes the focus away, and the next Space would then press PWR.
  let opening = false;
  ignoreRepeats(button);
  button.addEventListener("click", async () => {
    if (opening) return;
    if (mic) return closeMic();
    opening = true;
    button.setAttribute("aria-busy", "true");
    try {
      mic = await openMic();
      const [track] = mic.stream.getTracks();
      // A device that goes away ends its track, possibly before the handler was set.
      track.onended = () => closeMic();
      button.textContent = "Couper le micro";
      byId("mic-note").textContent = "Micro activé.";
      if (stopped || track.readyState === "ended") closeMic();
    } catch (error) {
      const why = error?.name === "NotAllowedError" ? "Le navigateur a refusé le micro." : "Le micro n'a pas pu démarrer.";
      closeMic(`${why} ${FAKE_NOTE}`);
    }
    opening = false;
    button.removeAttribute("aria-busy");
  });
}

function wirePointer() {
  const send = (kind) => (event) => {
    if (!event.isPrimary) return;
    // Only the press is filtered by button: a second button must not end or restart the touch.
    if (kind === 0 && event.pointerType === "mouse" && event.button !== 0) return;
    const box = canvas.getBoundingClientRect();
    const x = ((event.clientX - box.left) * SIZE) / box.width;
    const y = ((event.clientY - box.top) * SIZE) / box.height;
    if (kind === 0) canvas.setPointerCapture(event.pointerId);
    board.badge_pointer(kind, x, y);
    event.preventDefault();
  };
  canvas.addEventListener("pointerdown", send(0));
  canvas.addEventListener("pointermove", (event) => {
    if (canvas.hasPointerCapture(event.pointerId)) send(1)(event);
  });
  canvas.addEventListener("pointerup", send(2));
  canvas.addEventListener("pointercancel", send(3));
  canvas.addEventListener("contextmenu", (event) => event.preventDefault());
}

function wireButtons() {
  for (const [id, boot] of [["pwr", false], ["boot", true]]) {
    byId(id).addEventListener("click", () => board.badge_press(boot));
    ignoreRepeats(byId(id));
  }
  window.addEventListener("keydown", (event) => {
    if (event.code !== "Space") return;
    if (event.target.closest("button, input, select, textarea, a")) return;
    // The repeats of a held bar must not scroll the page either.
    event.preventDefault();
    if (!event.repeat) board.badge_press(false);
  });
}

// A browser can restore form state on reload, so the badge gets the values the page shows.
function wireControls() {
  const failure = byId("failure");
  const battery = byId("battery");
  const usb = byId("usb");
  const ear = byId("ear");
  const outputs = document.querySelectorAll("[data-out]");
  const checked = (control) => control.getAttribute("aria-checked") === "true";

  const applyFault = () => board.badge_fault(Number(failure.value));
  const applyPower = () => {
    byId("batval").textContent = `${battery.value} %`;
    board.badge_power(Number(battery.value), checked(usb));
  };
  const applyOutput = () => {
    byId("output").hidden = checked(ear);
    const speaker = document.querySelector('[data-out="speaker"]').getAttribute("aria-pressed") === "true";
    board.badge_output(checked(ear), speaker);
  };
  const toggle = (control, apply) =>
    control.addEventListener("click", () => {
      control.setAttribute("aria-checked", String(!checked(control)));
      apply();
    });

  failure.addEventListener("change", applyFault);
  battery.addEventListener("input", applyPower);
  toggle(usb, applyPower);
  toggle(ear, applyOutput);
  outputs.forEach((button) =>
    button.addEventListener("click", () => {
      outputs.forEach((other) => other.setAttribute("aria-pressed", String(other === button)));
      applyOutput();
    }),
  );
  applyPower();
  applyOutput();
  applyFault();
}

function run() {
  let name = "";
  let fakeAt = 0;
  const step = (now) => {
    const rgba = board.badge_frame(now);
    if (rgba) context.putImageData(new ImageData(rgba, SIZE, SIZE), 0, 0);
    if (board.badge_take_beep()) beep();

    const status = board.badge_status();
    if (status !== name) {
      name = status;
      byId("live").textContent = status === "Veille" ? SLEEP_TEXT : `Écran du badge : ${status}`;
    }
    const says = board.badge_voice();
    if (byId("says").textContent !== says) byId("says").textContent = says;

    const listening = status === LISTENING;
    if (mic && mic.gate !== listening) {
      // Nothing captured outside a take leaves the audio thread.
      mic.gate = listening;
      mic.node.port.postMessage({ gate: listening });
    } else if (!mic && listening && now - fakeAt >= FAKE_PERIOD_MS) {
      fakeAt = now;
      board.badge_level(0.25 + 0.75 * Math.abs(Math.sin(now / 370) * Math.sin(now / 910)));
    }
  };
  const tick = (now) => {
    try {
      step(now);
    } catch (error) {
      showError(`Le badge simulé s'est arrêté : ${error}`);
      console.error(error);
      // Nothing reads the capture any more.
      stopped = true;
      closeMic();
      return;
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

wireTheme();
try {
  await init();
  board.badge_start(performance.now());
  for (const gesture of ["pointerdown", "keydown"]) {
    window.addEventListener(gesture, ensureAudio, { capture: true, passive: true });
  }
  wirePointer();
  wireButtons();
  wireMic();
  wireControls();
  run();
} catch (error) {
  showError(`Le badge simulé n'a pas démarré : ${error}`);
  console.error(error);
}

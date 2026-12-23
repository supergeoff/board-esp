// Drives the badge page: the canvas, the two buttons, the phone (fictitious, or the relay of the
// Mac) and the microphone. The badge in Rust decides every state.
import { createRelay, PAGE_ORIGIN, RATE } from "./badge-relay.js";
import init, * as board from "./pkg/board_web.js";

const SIZE = 466;
const THEME_KEY = "badge-sim-theme";
const LISTENING = "Écoute";
const SLEEP_TEXT = "Le badge dort. Touche l'écran ou appuie sur un bouton pour le réveiller.";
const FAKE_NOTE = "Micro coupé : une voix fictive est simulée.";
const RELAY_NOTE = "Micro coupé. Active-le pour parler au relais.";
const RELAY_NEEDS_MIC = "Active le micro pour parler au relais.";
const HIDDEN_NOTE = "La prise a été annulée, car la page était cachée.";
const RATE_NOTE = "Ce navigateur ne capte pas le micro à 16 kHz. Rien n'est envoyé.";
// What the notice of the relay says in each state: its colour, then its sentence.
const NOTICES = {
  connecting: ["info", "Connexion au relais…"],
  open: ["success", "Le relais est connecté."],
  down: ["warning", "Relais non lancé. Tape cette commande dans un terminal :"],
  version: ["destructive", "La page et le relais n'ont pas la même version. Mets-les à jour, puis reprends ici."],
  replaced: ["warning", "Une autre page utilise maintenant le relais."],
  origin: ["warning", `Le relais n'accepte que l'adresse ${PAGE_ORIGIN}/badge.html. Ouvre la page à cette adresse.`],
};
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
let stopped = false;
// The relay of the Mac is chosen. `relay` stays null when this page cannot reach it.
let relayMode = false;
let relay = null;
let screenName = "";
const loadedContexts = new WeakSet();

const offNote = () => (relayMode ? RELAY_NOTE : FAKE_NOTE);
// The relay only accepts the page at this address: elsewhere, no microphone is asked for.
const reachable = location.origin === PAGE_ORIGIN;

function level(samples) {
  if (board.badge_status() !== LISTENING) return;
  let sum = 0;
  for (const sample of samples) sum += sample * sample;
  board.badge_level(Math.min(1, Math.sqrt(sum / samples.length) * LEVEL_GAIN));
}

// With the relay, the capture runs at the rate that the voice leaves at.
async function openMic(toRelay) {
  const context = toRelay ? new AudioContext({ sampleRate: RATE }) : ensureAudio();
  if (!context?.audioWorklet || !navigator.mediaDevices?.getUserMedia) {
    throw new Error("unsupported");
  }
  let stream = null;
  try {
    if (toRelay && context.sampleRate !== RATE) throw new DOMException("", "NotSupportedError");
    // Automatic gain would raise the noise of a quiet room to the level of speech.
    stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, autoGainControl: false },
    });
    if (!loadedContexts.has(context)) {
      await context.audioWorklet.addModule("capture-worklet.js");
      loadedContexts.add(context);
    }
    const source = context.createMediaStreamSource(stream);
    const node = new AudioWorkletNode(context, "capture", {
      numberOfInputs: 1,
      numberOfOutputs: 0,
      channelCount: 1,
      channelCountMode: "explicit",
    });
    node.port.onmessage = toRelay
      ? ({ data }) => {
          if (data.done) return relay?.end(data.turn);
          level(data.samples);
          relay?.voice(data.turn, data.samples);
        }
      : (event) => level(event.data);
    source.connect(node);
    return { stream, source, node, gate: false, turn: null, own: toRelay ? context : null };
  } catch (error) {
    stream?.getTracks().forEach((track) => track.stop());
    if (toRelay) context.close();
    throw error;
  }
}

// Ends the take that the microphone records: its last block comes, then the confirmation.
function closeGate() {
  if (mic.turn === null) return;
  mic.node.port.postMessage({ gate: false, flush: true });
  relay?.closing(mic.turn);
  mic.turn = null;
}

function release(opened) {
  opened.node.port.postMessage({ stop: true });
  // The relay mic may still owe the last block of a take: its handler stays for it.
  if (!opened.own) opened.node.port.onmessage = null;
  opened.source.disconnect();
  opened.stream.getTracks().forEach((track) => track.stop());
  if (opened.own) setTimeout(() => opened.own.close(), 500);
}

function closeMic(note = offNote()) {
  if (mic) {
    if (relayMode) {
      // Without a microphone the take cannot go on.
      if (!stopped && board.badge_status() === LISTENING) board.badge_press(true);
      closeGate();
    }
    release(mic);
    mic = null;
  }
  byId("mic").textContent = "Activer le micro";
  byId("mic-note").textContent = note;
}

// Not `disabled` while it opens: it takes the focus away, and the next Space would then press PWR.
let opening = false;

async function startMic() {
  if (opening || mic || (relayMode && !reachable)) return;
  const button = byId("mic");
  const toRelay = relayMode;
  opening = true;
  button.setAttribute("aria-busy", "true");
  try {
    const opened = await openMic(toRelay);
    if (toRelay !== relayMode) {
      release(opened);
    } else {
      mic = opened;
      const [track] = mic.stream.getTracks();
      // A device that goes away ends its track, possibly before the handler was set.
      track.onended = () => closeMic();
      button.textContent = "Couper le micro";
      byId("mic-note").textContent = "Micro activé.";
      if (stopped || track.readyState === "ended") closeMic();
    }
  } catch (error) {
    let why = "Le micro n'a pas pu démarrer.";
    if (error?.name === "NotAllowedError") why = "Le navigateur a refusé le micro.";
    if (toRelay && error?.name === "NotSupportedError") why = RATE_NOTE;
    if (toRelay === relayMode) closeMic(`${why} ${offNote()}`);
  }
  opening = false;
  button.removeAttribute("aria-busy");
  // The other phone was chosen meanwhile.
  if (toRelay !== relayMode && relayMode) startMic();
}

// A screen reader says a sentence again only if it changed: the line empties first.
function say(sentence) {
  byId("live").textContent = "";
  setTimeout(() => (byId("live").textContent = sentence), 100);
}

// With the relay, PWR without a microphone would send an empty take.
function press(boot) {
  if (!boot && relayMode && !mic) {
    if (!reachable) return say(NOTICES.origin[1]);
    if (byId("mic-note").textContent !== RELAY_NEEDS_MIC) byId("mic-note").textContent = RELAY_NEEDS_MIC;
    say(RELAY_NEEDS_MIC);
    return;
  }
  board.badge_press(boot);
}

function showRelay(state) {
  const [tone, sentence] = NOTICES[state];
  const notice = byId("relay-notice");
  notice.hidden = false;
  notice.className = `notice notice-${tone}`;
  // Each try sets the state again: the same sentence must not be announced every two seconds.
  if (byId("relay-state").textContent !== sentence) byId("relay-state").textContent = sentence;
  byId("relay-command").hidden = state !== "down";
  byId("relay-resume").hidden = state !== "version" && state !== "replaced";
}

function connectRelay() {
  if (!reachable) return showRelay("origin");
  relay = createRelay({
    board,
    // Drawn with each badge: the relay knows a restarted one, whose turns start again at 1.
    session: crypto.randomUUID(),
    WebSocket,
    setTimeout: (run, ms) => setTimeout(run, ms),
    clearTimeout: (timer) => clearTimeout(timer),
    onState: showRelay,
  });
  relay.start();
}

function choosePhone(toRelay) {
  if (toRelay === relayMode) return;
  const hadMic = mic !== null;
  if (hadMic) closeMic();
  relay?.stop();
  relay = null;
  relayMode = toRelay;
  board.badge_phone(toRelay);
  document.querySelectorAll("[data-phone]").forEach((button) => {
    button.setAttribute("aria-pressed", String((button.dataset.phone === "relay") === toRelay));
  });
  byId("failure-field").hidden = toRelay;
  byId("relay-notice").hidden = true;
  byId("mic-note").textContent = offNote();
  for (const id of ["mic", "mic-note", "privacy"]) byId(id).hidden = toRelay && !reachable;
  byId("privacy").textContent = toRelay
    ? "Avec le relais, ta voix part vers Open WebUI. La page ne l'enregistre pas."
    : "Le son du micro n'est ni gardé ni envoyé.";
  if (toRelay) {
    connectRelay();
    startMic();
  } else {
    board.badge_fault(Number(byId("failure").value));
  }
}

function wirePhone() {
  document.querySelectorAll("[data-phone]").forEach((button) =>
    button.addEventListener("click", () => choosePhone(button.dataset.phone === "relay")),
  );
  byId("relay-resume").addEventListener("click", () => {
    // The button goes away with the notice: the focus must not fall back to the page.
    document.querySelector('[data-phone="relay"]').focus();
    relay?.start();
  });
}

function draw(now) {
  const rgba = board.badge_frame(now);
  if (rgba) context.putImageData(new ImageData(rgba, SIZE, SIZE), 0, 0);
}

// A hidden page runs no frame: with the relay, the take is dropped at once rather than sent late.
function wireVisibility() {
  let cancelled = false;
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") {
      if (!relayMode || stopped || board.badge_status() !== LISTENING) return;
      board.badge_press(true);
      // The badge hands its discard to the phone now, without waiting for a frame.
      draw(performance.now());
      relay?.pump();
      if (mic) closeGate();
      cancelled = true;
    } else if (cancelled) {
      cancelled = false;
      screenName = board.badge_status();
      say(HIDDEN_NOTE);
      byId("mic-note").textContent = HIDDEN_NOTE;
    }
  });
}

// A held Enter would click again and again: the real button gives one press.
function ignoreRepeats(button) {
  button.addEventListener("keydown", (event) => {
    if (event.repeat) event.preventDefault();
  });
}

function wireMic() {
  const button = byId("mic");
  ignoreRepeats(button);
  button.addEventListener("click", () => {
    if (opening) return;
    if (mic) return closeMic();
    startMic();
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
    byId(id).addEventListener("click", () => press(boot));
    ignoreRepeats(byId(id));
  }
  window.addEventListener("keydown", (event) => {
    if (event.code !== "Space") return;
    if (event.target.closest("button, input, select, textarea, a")) return;
    // The repeats of a held bar must not scroll the page either.
    event.preventDefault();
    if (!event.repeat) press(false);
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
  let fakeAt = 0;
  const step = (now) => {
    draw(now);
    if (board.badge_take_beep()) beep();

    const status = board.badge_status();
    if (status !== screenName) {
      screenName = status;
      byId("live").textContent = status === "Veille" ? SLEEP_TEXT : `Écran du badge : ${status}`;
    }
    const says = board.badge_voice();
    if (byId("says").textContent !== says) byId("says").textContent = says;

    const listening = status === LISTENING;
    if (relayMode) {
      const turn = listening && mic ? board.badge_relay_turn() : null;
      if (mic && mic.turn !== turn) {
        closeGate();
        if (turn !== null) {
          relay?.begin(turn);
          mic.node.port.postMessage({ gate: true, turn });
        }
        mic.turn = turn;
      }
      relay?.pump();
    } else if (mic && mic.gate !== listening) {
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
      // The link first: it must close even when nothing answers in the wasm any more.
      relay?.stop();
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
  wirePhone();
  wireVisibility();
  wireControls();
  run();
} catch (error) {
  showError(`Le badge simulé n'a pas démarré : ${error}`);
  console.error(error);
}

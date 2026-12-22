// Drives the page: the canvas, the pointer, the buttons and the controls of the simulated board.
import init, * as board from "./pkg/board_web.js";
import {
  disableMic,
  enableMic,
  micActive,
  micPending,
  pump,
  syncCapture,
  unlockOnGesture,
} from "./audio.js";

const SIZE = 466;
const SAVED_KEY = "board-esp";
const CLIP_KEY = "board-esp-clip";
const sleepText = "La carte dort. Touchez l'écran ou appuyez sur un bouton pour la réveiller.";

const canvas = document.getElementById("screen");
const context = canvas.getContext("2d");
const state = document.getElementById("state");
const byId = (id) => document.getElementById(id);

function showError(message) {
  state.textContent = message;
}

// What the board keeps goes to localStorage, which can refuse (private mode, full quota): the
// page then works without saving. The typed password never leaves the board.
// One flag per key: a later save of the settings must not hide a clip that was not saved.
const failedKeys = new Set();

function readKept(key) {
  try {
    return localStorage.getItem(key) ?? "";
  } catch {
    failedKeys.add(key);
    return "";
  }
}

function keep(key, value) {
  try {
    localStorage.setItem(key, value);
    failedKeys.delete(key);
  } catch {
    failedKeys.add(key);
  }
}

function forgetKept() {
  try {
    localStorage.removeItem(SAVED_KEY);
    localStorage.removeItem(CLIP_KEY);
    failedKeys.clear();
  } catch {
    failedKeys.add(SAVED_KEY);
    failedKeys.add(CLIP_KEY);
  }
}

function saveChanges() {
  const saved = board.take_saved();
  if (saved !== undefined) keep(SAVED_KEY, saved);
  const clip = board.take_clip();
  if (clip !== undefined) keep(CLIP_KEY, clip);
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
    board.pointer(kind, x, y);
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
  byId("boot").addEventListener("click", () => board.press(true));
  byId("pwr").addEventListener("click", () => board.press(false));
  byId("reset").addEventListener("click", () => {
    disableMic();
    showMic("");
    forgetKept();
    board.reset();
  });
}

function showMic(message) {
  const on = micActive();
  byId("mic-on").disabled = on || micPending();
  byId("mic-off").disabled = !on;
  byId("mic-note").textContent = message || (on ? "Micro activé." : "");
}

function wireMic() {
  const lost = () => {
    disableMic();
    showMic("Le micro s'est arrêté.");
  };
  byId("mic-on").addEventListener("click", async () => {
    const request = enableMic(lost);
    showMic("");
    const message = await request;
    // null: a cut or a reset overtook the request, and already set the buttons.
    if (message !== null) showMic(message);
  });
  byId("mic-off").addEventListener("click", () => {
    disableMic();
    showMic("");
  });
  showMic("");
}

function wireTilt() {
  const x = byId("tilt-x");
  const y = byId("tilt-y");
  const text = (value) => `${Number(value).toFixed(2).replace(".", ",")} g`;
  const apply = () => {
    byId("tilt-x-out").textContent = text(x.value);
    byId("tilt-y-out").textContent = text(y.value);
    board.tilt(Number(x.value), Number(y.value));
  };
  const zero = (...sliders) => () => {
    sliders.forEach((slider) => (slider.value = 0));
    apply();
  };
  x.addEventListener("input", apply);
  y.addEventListener("input", apply);
  apply();
  x.addEventListener("dblclick", zero(x));
  y.addEventListener("dblclick", zero(y));
  byId("tilt-zero").addEventListener("click", zero(x, y));
}

function wireBattery() {
  const level = byId("battery-level");
  const present = byId("battery-present");
  const usb = byId("usb");
  const apply = () => {
    byId("battery-out").textContent = `${level.value} %`;
    level.disabled = !present.checked;
    board.set_battery(present.checked, Number(level.value), usb.checked);
  };
  [level, present, usb].forEach((control) => control.addEventListener("input", apply));
  apply();
}

function wireChoices() {
  // A browser can restore form state on reload, so the board gets the values the page shows.
  const ble = byId("ble");
  const scenario = byId("scenario");
  const applyBle = () => board.set_ble(ble.value === "1");
  const applyScenario = () => board.set_scenario(Number(scenario.value));
  ble.addEventListener("change", applyBle);
  scenario.addEventListener("change", applyScenario);
  applyBle();
  applyScenario();
}

function run() {
  let asleep = false;
  const tick = (now) => {
    try {
      step(now);
    } catch (error) {
      showError(`La carte simulée s'est arrêtée : ${error}`);
      console.error(error);
      return;
    }
    requestAnimationFrame(tick);
  };
  const step = (now) => {
    const rgba = board.frame(now, Math.floor(Date.now() / 1000));
    if (rgba) context.putImageData(new ImageData(rgba, SIZE, SIZE), 0, 0);
    pump();
    syncCapture();
    saveChanges();
    byId("storage-note").hidden = failedKeys.size === 0;
    const sleeping = board.asleep();
    if (sleeping !== asleep) {
      asleep = sleeping;
      state.textContent = sleeping ? sleepText : "";
    }
  };
  requestAnimationFrame(tick);
}

try {
  await init();
  board.start(performance.now(), readKept(SAVED_KEY), readKept(CLIP_KEY));
  unlockOnGesture();
  wirePointer();
  wireButtons();
  wireMic();
  wireTilt();
  wireBattery();
  wireChoices();
  run();
} catch (error) {
  showError(`La carte simulée n'a pas démarré : ${error}`);
  console.error(error);
}

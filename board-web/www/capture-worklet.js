// Runs in the audio thread: gathers the microphone, mono, and posts it to the page in blocks, but
// only while the page says a take records. A "stop" message ends the processor. A page that gives
// the turn of the take gets it with each block; with "flush", closing the gate hands over the
// block under way, then says that nothing more comes.
const BLOCK = 1024;

class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.block = new Float32Array(BLOCK);
    this.filled = 0;
    this.gate = false;
    this.stopped = false;
    this.turn = null;
    this.port.onmessage = (event) => {
      if (event.data.stop) this.stopped = true;
      if (typeof event.data.gate === "boolean") {
        if (event.data.flush && !event.data.gate && this.turn !== null) this.flush();
        this.gate = event.data.gate;
        this.turn = event.data.gate ? (event.data.turn ?? null) : null;
        this.filled = 0;
      }
    };
  }

  post(samples) {
    const message = this.turn === null ? samples : { turn: this.turn, samples };
    this.port.postMessage(message, [samples.buffer]);
  }

  flush() {
    if (this.filled) this.post(this.block.slice(0, this.filled));
    this.port.postMessage({ turn: this.turn, done: true });
  }

  process(inputs) {
    if (this.stopped) return false;
    const channel = inputs[0] && inputs[0][0];
    if (!channel || !this.gate) return true;
    for (let at = 0; at < channel.length; at += 1) {
      this.block[this.filled] = channel[at];
      this.filled += 1;
      if (this.filled === BLOCK) {
        this.post(this.block);
        this.block = new Float32Array(BLOCK);
        this.filled = 0;
      }
    }
    return true;
  }
}

registerProcessor("capture", Capture);

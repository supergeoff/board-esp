// Runs in the audio thread: gathers the microphone, mono, and posts it to the page in blocks, but
// only while the page says a take records. A "stop" message ends the processor.
const BLOCK = 1024;

class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.block = new Float32Array(BLOCK);
    this.filled = 0;
    this.gate = false;
    this.stopped = false;
    this.port.onmessage = (event) => {
      if (event.data.stop) this.stopped = true;
      if (typeof event.data.gate === "boolean") {
        this.gate = event.data.gate;
        this.filled = 0;
      }
    };
  }

  process(inputs) {
    if (this.stopped) return false;
    const channel = inputs[0] && inputs[0][0];
    if (!channel || !this.gate) return true;
    for (let at = 0; at < channel.length; at += 1) {
      this.block[this.filled] = channel[at];
      this.filled += 1;
      if (this.filled === BLOCK) {
        this.port.postMessage(this.block, [this.block.buffer]);
        this.block = new Float32Array(BLOCK);
        this.filled = 0;
      }
    }
    return true;
  }
}

registerProcessor("capture", Capture);

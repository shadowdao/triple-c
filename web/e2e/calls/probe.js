// Goes before the worklets of a page: says when a click of call-echo's signal enters the one for
// the microphone and leaves the one for the speaker, and where the hum breaks. They call
// this, and not what the browser has by that name: a module's own names come first.
const registerProcessor = (() => {
  const HUM = 47, WIDTH = 96, LOUD = 0.5;
  const waiting = [];
  let port;
  const say = (what) => (port ? port.postMessage(what) : waiting.push(what));
  class Ear {
    constructor(name) { this.name = name; this.count = 0; this.last = new Float32Array(HUM); this.begin = this.high = -1e6; this.isWhole = true; this.same = 0; }
    hear(samples) {
      const at = Date.now();
      for (const value of samples) {
        const here = this.count++;
        const before = this.last[here % HUM];
        this.last[here % HUM] = value;
        if (Math.abs(value) > LOUD) {
          if (here - this.high > 1000) { this.begin = here; this.at = at; }
          this.high = here;
        } else if (here - this.high === 64) say({ name: this.name, click: Math.round((this.high - this.begin + 1) / WIDTH) - 1, at: this.at, sample: this.begin });
        if (here - this.high <= HUM + 8) { this.isWhole = true; this.same = 0; }
        else if (Math.abs(value - before) > 0.002) {
          if (this.isWhole) say({ name: this.name, broken: here, at });
          this.isWhole = false; this.same = 0;
        } else if (++this.same > HUM) this.isWhole = true;
      }
    }
  }
  const real = globalThis.registerProcessor.bind(globalThis);
  const wraps = (name, Worklet) => real(name, class extends Worklet {
    process(inputs, outputs) {
      this.ear ??= new Ear(name);
      const heard = name === "mic" ? inputs[0]?.[0] : null;
      if (heard) this.ear.hear(heard);
      const goesOn = super.process(inputs, outputs);
      if (name === "speaker") this.ear.hear(outputs[0][0]);
      return goesOn;
    }
  });
  real("probe", class extends AudioWorkletProcessor {
    constructor() { super(); port = this.port; for (const what of waiting.splice(0)) port.postMessage(what); }
    process() { return true; }
  });
  return wraps;
})();

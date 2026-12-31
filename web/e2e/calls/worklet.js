// Microphone: pieces of 20 ms to the page. Speaker: what came, with 60 ms in hand and never more than 250.
class Mic extends AudioWorkletProcessor {
  constructor() { super(); this.piece = new Int16Array(960); this.at = 0; }
  process([[input]]) {
    for (const value of input ?? []) {
      this.piece[this.at++] = Math.max(-1, Math.min(1, value)) * 32767;
      if (this.at === 960) { this.port.postMessage(this.piece.slice().buffer); this.at = 0; }
    }
    return true;
  }
}
class Speaker extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ring = new Float32Array(48000); this.from = 0; this.has = 0; this.runs = false; this.gaps = 0; this.cut = 0; this.n = 0;
    this.port.onmessage = ({ data }) => {
      const piece = new Int16Array(data);
      for (const value of piece) this.ring[(this.from + this.has++) % 48000] = value / 32768;
      if (this.has > 12000) { const over = this.has - 2880; this.from = (this.from + over) % 48000; this.has -= over; this.cut += 1; }
    };
  }
  process(_, [[output]]) {
    if (!this.runs && this.has >= 2880) this.runs = true;
    if (this.runs) {
      if (this.has < output.length) { this.runs = false; this.gaps += 1; }
      else { for (let i = 0; i < output.length; i++) output[i] = this.ring[(this.from + i) % 48000]; this.from = (this.from + output.length) % 48000; this.has -= output.length; }
    }
    if (++this.n % 188 === 0) this.port.postMessage({ wait: Math.round(this.has / 48), gaps: this.gaps, cut: this.cut });
    return true;
  }
}
registerProcessor("mic", Mic);
registerProcessor("speaker", Speaker);

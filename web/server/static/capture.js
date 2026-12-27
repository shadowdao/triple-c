"use strict";

// Runs beside the page, where the sound is: gives the page what the microphone hears.

// About 20 ms. What is less than that at the end is lost.
const PIECE = 1024;

class Capture extends AudioWorkletProcessor {
  piece = new Float32Array(PIECE);
  filled = 0;

  // `sound` is empty once the microphone is gone.
  process([[sound]]) {
    if (sound) {
      for (const sample of sound) {
        this.piece[this.filled] = sample;
        this.filled += 1;
        if (this.filled < PIECE) continue;
        this.port.postMessage(this.piece);
        this.filled = 0;
      }
    }
    return true;
  }
}

registerProcessor("capture", Capture);

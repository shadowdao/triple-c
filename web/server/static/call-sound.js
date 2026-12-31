"use strict";

// Runs beside the page, where the sound is: gives it what the microphone hears, and plays what
// Claude says. Both in pieces of 20 ms, as src/calls.rs has them: one channel, 16 bits, and as many
// samples a second as the page has chosen for all of its sound.

const RATE = sampleRate;
const PIECE = RATE / 50;
const ms = (count) => (count * RATE) / 1000;

// So much is in hand before it is played, or each piece that is a little late would be a gap.
const BEGINS = ms(60);
// More than that is an old one: what is over is left out at once.
const MOST = ms(250);
// If there was more than `BEGINS` in hand for so long, it is only a delay, and is worked off
// until about this is left.
const STANDS = 3 * RATE;
const LEFT = ms(40);
// How much is left out at once, and over how much the sound before that becomes the one after.
const [LEAST_OUT, MOST_OUT] = [ms(2.5), ms(20)];
const FADE = ms(5);
// How often that is tried, and how alike the two have to be: 1 is the same.
const TRY_EVERY = ms(100);
const ALIKE = 0.95;
// What has no such place, as a noise, does not get worse where it is not alike either.
const MOST_TRIES = 20;
// Below that nobody hears anything.
const QUIET = 0.003;
// How often the page hears how it goes.
const SAYS_EVERY = ms(100);

class Mic extends AudioWorkletProcessor {
  piece = new Int16Array(PIECE);
  filled = 0;

  // `sound` is empty once the microphone is gone.
  process([[sound]]) {
    for (const sample of sound ?? []) {
      this.piece[this.filled] = Math.max(-1, Math.min(1, sample)) * 32767;
      this.filled += 1;
      if (this.filled < PIECE) continue;
      this.port.postMessage(this.piece.slice().buffer);
      this.filled = 0;
    }
    return true;
  }
}

class Speaker extends AudioWorkletProcessor {
  ring = new Float32Array(RATE);
  from = 0;
  // How much is in hand.
  has = 0;
  runs = false;
  // The least that was in hand, and since when.
  least = Infinity;
  since = 0;
  // What is still to be worked off, when it is tried next, and how often that was in vain.
  over = 0;
  next = 0;
  tries = 0;
  now = 0;
  said = 0;
  loudest = 0;
  // How often there was nothing to play, how often something was left out at once, and how many
  // samples were worked off.
  gaps = 0;
  cuts = 0;
  worked = 0;

  constructor() {
    super();
    this.port.onmessage = ({ data }) => this.take(new Int16Array(data));
  }

  at(place) {
    return (this.from + place) % RATE;
  }

  leaveOut(count) {
    this.from = this.at(count);
    this.has -= count;
  }

  take(piece) {
    for (const sample of piece) {
      this.ring[this.at(this.has)] = sample / 32768;
      this.has += 1;
    }
    if (this.has <= MOST) return;
    this.leaveOut(this.has - BEGINS);
    this.cuts += 1;
    this.looksAgain();
  }

  looksAgain() {
    this.least = Infinity;
    this.since = this.now;
    this.over = 0;
  }

  // Whether there was too much in hand all the time.
  look() {
    this.least = Math.min(this.least, this.has);
    if (this.now - this.since < STANDS) return;
    const { least } = this;
    this.looksAgain();
    if (least <= BEGINS) return;
    this.over = least - LEFT;
    this.next = this.now;
    this.tries = 0;
  }

  // Leaves out a part whose two ends go into each other, as a period of a voice does or a pause.
  workOff() {
    this.next = this.now + TRY_EVERY;
    this.tries += 1;
    const most = Math.min(MOST_OUT, Math.floor(this.over), this.has - FADE);
    if (most < LEAST_OUT) return void (this.over = 0);
    let [best, count] = [-1, 0];
    // From the longest on, or a pause would go in the smallest steps. Not every sample is needed for that.
    for (let out = most; out >= LEAST_OUT; out -= RATE / 24_000) {
      let [both, here, there] = [0, 0, 0];
      for (let at = 0; at < FADE; at += 4) {
        const [one, other] = [this.ring[this.at(at)], this.ring[this.at(out + at)]];
        both += one * other;
        here += one * one;
        there += other * other;
      }
      const isQuiet = Math.max(here, there) < (QUIET * QUIET * FADE) / 4;
      const alike = isQuiet ? 1 : both / Math.sqrt(here * there || 1);
      if (alike > best) [best, count] = [alike, out];
      if (isQuiet) break;
    }
    if (best < ALIKE && this.tries < MOST_TRIES) return;
    this.tries = 0;
    for (let at = 0; at < FADE; at += 1) {
      const share = at / FADE;
      const place = this.at(count + at);
      this.ring[place] = this.ring[this.at(at)] * (1 - share) + this.ring[place] * share;
    }
    this.leaveOut(count);
    this.over -= count;
    this.worked += count;
  }

  process(_, [[sound]]) {
    this.now += sound.length;
    if (!this.runs && this.has >= BEGINS) {
      this.runs = true;
      this.looksAgain();
    }
    if (this.runs && this.has < sound.length) {
      this.runs = false;
      this.gaps += 1;
    }
    if (this.runs) {
      this.look();
      if (this.over > 0 && this.now >= this.next) this.workOff();
      for (let at = 0; at < sound.length; at += 1) {
        sound[at] = this.ring[this.at(at)];
        this.loudest = Math.max(this.loudest, Math.abs(sound[at]));
      }
      this.leaveOut(sound.length);
    }
    if (this.now - this.said >= SAYS_EVERY) {
      this.said = this.now;
      const { has, gaps, cuts, worked, loudest } = this;
      this.port.postMessage({ held: has / ms(1), gaps, cuts, worked: worked / ms(1), loudest });
      this.loudest = 0;
    }
    return true;
  }
}

registerProcessor("mic", Mic);
registerProcessor("speaker", Speaker);

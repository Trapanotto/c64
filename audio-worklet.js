// Ringpuffer-Ausgabe. Der Emulator-Worker liefert Samples über einen MessagePort
// und bekommt regelmässig den Füllstand zurück; daran hängt das Tempo.
class C64Audio extends AudioWorkletProcessor {
  constructor() {
    super();
    this.size = 1 << 16;
    this.mask = this.size - 1;
    this.buf = new Float32Array(this.size);
    this.r = 0;
    this.w = 0;
    this.fill = 0;
    this.rx = 0; // insgesamt empfangene Samples
    this.frac = 0;
    this.target = 0.06 * sampleRate;
    this.q = 0;
    this.last = 0;
    this.wport = null;
    this.port.onmessage = (e) => {
      const m = e.data;
      if (m && m.type === 'port') {
        this.wport = m.port;
        this.wport.onmessage = (ev) => this.push(ev.data);
      } else if (m && m.type === 'target') {
        this.target = m.samples;
      }
    };
  }
  push(d) {
    if (!d || !d.samples) return;
    const s = d.samples;
    this.rx += s.length;
    if (this.fill + s.length > this.size - 2) {
      // Überlauf: älteste Samples verwerfen
      const drop = this.fill + s.length - (this.size - 2);
      this.r = (this.r + drop) & this.mask;
      this.fill -= drop;
    }
    for (let i = 0; i < s.length; i++) {
      this.buf[this.w] = s[i];
      this.w = (this.w + 1) & this.mask;
    }
    this.fill += s.length;
  }
  process(_in, outputs) {
    const out = outputs[0];
    const o = out[0];
    const n = o.length;
    // leichte Tempokorrektur: +-0,4 % je nach Abweichung vom Zielfüllstand
    let err = (this.fill - this.target) / this.target;
    if (err > 1) err = 1; else if (err < -1) err = -1;
    const ratio = 1 + err * 0.004;
    for (let i = 0; i < n; i++) {
      if (this.fill < 2) {
        this.last *= 0.995;
        o[i] = this.last;
        continue;
      }
      const a = this.buf[this.r];
      const b = this.buf[(this.r + 1) & this.mask];
      const s = a + (b - a) * this.frac;
      o[i] = s;
      this.last = s;
      this.frac += ratio;
      while (this.frac >= 1 && this.fill > 0) {
        this.frac -= 1;
        this.r = (this.r + 1) & this.mask;
        this.fill--;
      }
    }
    for (let c = 1; c < out.length; c++) out[c].set(o);
    if (++this.q >= 4) {
      this.q = 0;
      if (this.wport) this.wport.postMessage({ fill: this.fill, rx: this.rx });
    }
    return true;
  }
}
registerProcessor('c64-audio', C64Audio);

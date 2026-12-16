// Audioausgabe: AudioContext + AudioWorklet; Samples kommen direkt vom Worker (MessagePort).

export class AudioOut {
  ctx: AudioContext | null = null;
  sampleRate = 48000;
  private gain: GainNode | null = null;
  private vol = 0.7;
  private muted = false;
  /** Port für den Worker (Gegenstück im Worklet), null wenn kein Ton möglich ist. */
  workerPort: MessagePort | null = null;
  error: string | null = null;

  async prepare(): Promise<void> {
    try {
      const AC = window.AudioContext ?? (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
      if (!AC || !window.AudioWorkletNode) throw new Error('Dieser Browser kann keinen Ton ausgeben (AudioWorklet fehlt).');
      const ctx = new AC({ latencyHint: 'interactive' });
      this.ctx = ctx;
      this.sampleRate = ctx.sampleRate;
      await ctx.audioWorklet.addModule(new URL('audio-worklet.js', document.baseURI).href);
      const node = new AudioWorkletNode(ctx, 'c64-audio', { numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2] });
      this.gain = ctx.createGain();
      this.applyGain();
      node.connect(this.gain).connect(ctx.destination);
      const ch = new MessageChannel();
      node.port.postMessage({ type: 'port', port: ch.port2 }, [ch.port2]);
      this.workerPort = ch.port1;
    } catch (e) {
      this.error = e instanceof Error ? e.message : String(e);
      this.workerPort = null;
    }
  }

  private applyGain(): void {
    if (this.gain) this.gain.gain.value = this.muted ? 0 : this.vol * this.vol;
  }
  setVolume(v: number, muted: boolean): void {
    this.vol = v;
    this.muted = muted;
    this.applyGain();
  }
  get running(): boolean { return this.ctx?.state === 'running'; }

  /** Beim ersten Klick oder Tastendruck aufrufen (Autoplay-Regeln der Browser). */
  async resume(): Promise<void> {
    if (this.ctx && this.ctx.state !== 'running') {
      try { await this.ctx.resume(); } catch { /* bleibt stumm */ }
    }
  }
}

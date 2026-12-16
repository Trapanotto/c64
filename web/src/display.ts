// Anzeige: WebGL2 (Farbindex -> Palette -> CRT-Shader), Rückfall auf Canvas2D.

import { FB_H, FB_W } from './core';

export const CROP_X = 92;
export const CROP_Y = 15;
export const CROP_W = 384;
export const CROP_H = 272;
export const PIXEL_ASPECT = 0.9365;
export const DISPLAY_ASPECT = (CROP_W * PIXEL_ASPECT) / CROP_H;

/** Farbpalette (PAL, Colodore-Werte). */
export const PALETTE: ReadonlyArray<readonly [number, number, number]> = [
  [0x00, 0x00, 0x00], [0xff, 0xff, 0xff], [0x81, 0x33, 0x38], [0x75, 0xce, 0xc8],
  [0x8e, 0x3c, 0x97], [0x56, 0xac, 0x4d], [0x2e, 0x2c, 0x9b], [0xed, 0xf1, 0x71],
  [0x8e, 0x50, 0x29], [0x55, 0x38, 0x00], [0xc4, 0x6c, 0x71], [0x4a, 0x4a, 0x4a],
  [0x7b, 0x7b, 0x7b], [0xa9, 0xff, 0x9f], [0x70, 0x6d, 0xeb], [0xb2, 0xb2, 0xb2],
];

export interface DisplayOptions {
  crt: boolean;
  scan: number; // 0..1, 0 = aus
  pal: number;
  blur: number;
  mask: number;
  curve: number;
}

export const DEFAULT_DISPLAY: DisplayOptions = { crt: true, scan: 0.35, pal: 0.6, blur: 0, mask: 0, curve: 0 };

/** Ausschnitt 384x272 als RGBA (für Vorschaubilder und Canvas2D). */
export function frameToImageData(idx: Uint8Array, target?: ImageData): ImageData {
  const img = target ?? new ImageData(CROP_W, CROP_H);
  const d = new Uint32Array(img.data.buffer);
  const pal = PALETTE.map(([r, g, b]) => (0xff000000 | (b << 16) | (g << 8) | r) >>> 0);
  let o = 0;
  for (let y = 0; y < CROP_H; y++) {
    const row = (y + CROP_Y) * FB_W + CROP_X;
    for (let x = 0; x < CROP_W; x++) d[o++] = pal[idx[row + x] & 15];
  }
  return img;
}

const VERT = `#version 300 es
out vec2 vUv;
void main() {
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  vUv = vec2(p.x, 1.0 - p.y);
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}`;

// Pass 1: Farbindex -> Palette, optional PAL-Farbmischung (Chroma verwischen, Zeilenmittelung)
const FRAG1 = `#version 300 es
precision highp float;
uniform sampler2D uIdx;
uniform vec3 uPal[16];
uniform float uPalBlend;
in vec2 vUv;
out vec4 o;
vec3 fetchRGB(ivec2 p) {
  p = clamp(p, ivec2(0), ivec2(${FB_W - 1}, ${FB_H - 1}));
  int i = int(texelFetch(uIdx, p, 0).r * 255.0 + 0.5) & 15;
  return uPal[i];
}
vec3 toYuv(vec3 c) {
  return vec3(dot(c, vec3(0.299, 0.587, 0.114)), dot(c, vec3(-0.14713, -0.28886, 0.436)), dot(c, vec3(0.615, -0.51499, -0.10001)));
}
vec3 fromYuv(vec3 y) {
  return vec3(y.x + 1.13983 * y.z, y.x - 0.39465 * y.y - 0.5806 * y.z, y.x + 2.03211 * y.y);
}
vec2 chromaRow(ivec2 p) {
  vec2 s = vec2(0.0);
  float w = 0.0;
  for (int dx = -3; dx <= 3; dx++) {
    float k = float(4 - abs(dx));
    s += k * toYuv(fetchRGB(p + ivec2(dx, 0))).yz;
    w += k;
  }
  return s / w;
}
void main() {
  ivec2 p = ivec2(gl_FragCoord.xy);
  vec3 c0 = fetchRGB(p);
  if (uPalBlend <= 0.0) { o = vec4(c0, 1.0); return; }
  vec3 y0 = toYuv(c0);
  vec2 cur = chromaRow(p);
  vec2 up = chromaRow(p - ivec2(0, 1));
  vec2 ch = mix(y0.yz, 0.5 * (cur + up), uPalBlend);
  o = vec4(clamp(fromYuv(vec3(y0.x, ch)), 0.0, 1.0), 1.0);
}`;

// Pass 2: Skalieren, Unschärfe, Scanlines, Maske, Krümmung
const FRAG2 = `#version 300 es
precision highp float;
uniform sampler2D uTex;
uniform vec4 uCrop;
uniform vec2 uTexSize;
uniform float uCrt;
uniform float uScan;
uniform float uBlur;
uniform float uMask;
uniform float uCurv;
in vec2 vUv;
out vec4 o;
vec3 tap(vec2 p) { return texture(uTex, p / uTexSize).rgb; }
void main() {
  vec2 uv = vUv;
  float vig = 1.0;
  if (uCurv > 0.0) {
    vec2 cc = uv * 2.0 - 1.0;
    float k = uCurv * 0.22;
    cc *= 1.0 / (1.0 + k * 0.5);
    cc += cc * (cc.yx * cc.yx) * k;
    if (abs(cc.x) > 1.0 || abs(cc.y) > 1.0) { o = vec4(0.0, 0.0, 0.0, 1.0); return; }
    uv = cc * 0.5 + 0.5;
    vec2 e = smoothstep(1.0, 0.92, abs(cc));
    vig = mix(1.0, e.x * e.y, 0.8 * uCurv);
  }
  vec2 p = uv * uCrop.zw + uCrop.xy;
  vec2 w = max(fwidth(p), vec2(1e-4));
  vec2 seam = floor(p + 0.5);
  vec2 ps = seam + clamp((p - seam) / w, -0.5, 0.5);
  vec3 col;
  if (uCrt < 0.5) {
    col = tap(ps);
  } else {
    float sa = clamp((1.0 - w.y) * 2.0, 0.0, 1.0);
    float py = uScan > 0.0 ? floor(p.y) + 0.5 : ps.y;
    if (uBlur > 0.0) {
      float r = uBlur * 1.6;
      col = vec3(0.0);
      float ws = 0.0;
      for (int i = -3; i <= 3; i++) {
        float f = float(i);
        float k = exp(-f * f * 0.3);
        col += k * tap(vec2(p.x + f * r * 0.5, py));
        ws += k;
      }
      col /= ws;
    } else {
      col = tap(vec2(ps.x, py));
    }
    if (uScan > 0.0) {
      float d = 0.5 + 0.5 * cos(6.2831853 * fract(p.y));
      col *= 1.0 - uScan * sa * d;
      col *= 1.0 + uScan * sa * 0.18;
    }
    if (uMask > 0.0) {
      float ma = clamp((1.0 / max(w.x, 1e-4) - 1.5) * 0.5, 0.0, 1.0);
      float m = mod(floor(gl_FragCoord.x), 3.0);
      vec3 mk = vec3(m < 0.5 ? 1.0 : 0.35, (m > 0.5 && m < 1.5) ? 1.0 : 0.35, m > 1.5 ? 1.0 : 0.35);
      col *= mix(vec3(1.0), mk, uMask * ma);
      col *= 1.0 + uMask * ma * 0.5;
    }
    col *= vig;
  }
  o = vec4(clamp(col, 0.0, 1.0), 1.0);
}`;

export type DisplayMode = 'webgl2' | 'canvas2d';

export class Display {
  mode: DisplayMode = 'canvas2d';
  options: DisplayOptions = { ...DEFAULT_DISPLAY };
  private gl: WebGL2RenderingContext | null = null;
  private c2d: CanvasRenderingContext2D | null = null;
  private off: HTMLCanvasElement | null = null;
  private offCtx: CanvasRenderingContext2D | null = null;
  private img: ImageData | null = null;
  private prog1: WebGLProgram | null = null;
  private prog2: WebGLProgram | null = null;
  private idxTex: WebGLTexture | null = null;
  private rgbTex: WebGLTexture | null = null;
  private fbo: WebGLFramebuffer | null = null;
  private vao: WebGLVertexArrayObject | null = null;
  private last: Uint8Array = new Uint8Array(FB_W * FB_H);
  private haveFrame = false;
  private dirtyPass1 = true;
  private dirty = true;
  private u1: Record<string, WebGLUniformLocation | null> = {};
  private u2: Record<string, WebGLUniformLocation | null> = {};

  constructor(private canvas: HTMLCanvasElement, forceCanvas2d = false) {
    if (!forceCanvas2d) this.initGl();
    if (!this.gl) this.initCanvas2d();
    canvas.addEventListener('webglcontextlost', (e) => { e.preventDefault(); this.gl = null; });
    canvas.addEventListener('webglcontextrestored', () => { this.initGl(); this.dirtyPass1 = true; this.dirty = true; });
  }

  private compile(type: number, src: string): WebGLShader {
    const gl = this.gl!;
    const s = gl.createShader(type)!;
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s) ?? 'Shader');
    return s;
  }
  private program(frag: string): WebGLProgram {
    const gl = this.gl!;
    const p = gl.createProgram()!;
    gl.attachShader(p, this.compile(gl.VERTEX_SHADER, VERT));
    gl.attachShader(p, this.compile(gl.FRAGMENT_SHADER, frag));
    gl.linkProgram(p);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p) ?? 'Link');
    return p;
  }

  private initGl(): void {
    try {
      const gl = this.canvas.getContext('webgl2', { alpha: false, antialias: false, preserveDrawingBuffer: false });
      if (!gl) return;
      this.gl = gl;
      this.prog1 = this.program(FRAG1);
      this.prog2 = this.program(FRAG2);
      for (const n of ['uIdx', 'uPal', 'uPalBlend']) this.u1[n] = gl.getUniformLocation(this.prog1, n);
      for (const n of ['uTex', 'uCrop', 'uTexSize', 'uCrt', 'uScan', 'uBlur', 'uMask', 'uCurv']) this.u2[n] = gl.getUniformLocation(this.prog2, n);
      this.vao = gl.createVertexArray();
      const mk = (filter: number): WebGLTexture => {
        const t = gl.createTexture()!;
        gl.bindTexture(gl.TEXTURE_2D, t);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
        return t;
      };
      this.idxTex = mk(gl.NEAREST);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, FB_W, FB_H, 0, gl.RED, gl.UNSIGNED_BYTE, null);
      this.rgbTex = mk(gl.LINEAR);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, FB_W, FB_H, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      this.fbo = gl.createFramebuffer();
      gl.bindFramebuffer(gl.FRAMEBUFFER, this.fbo);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, this.rgbTex, 0);
      if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE) throw new Error('Framebuffer');
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      this.mode = 'webgl2';
    } catch (e) {
      console.warn('WebGL2 nicht nutzbar, Canvas2D wird verwendet:', e);
      this.gl = null;
      this.canvas = this.replaceCanvas();
    }
  }

  /** Nach einem fehlgeschlagenen WebGL-Kontext ist die Canvas unbrauchbar: durch eine frische ersetzen. */
  private replaceCanvas(): HTMLCanvasElement {
    const n = this.canvas.cloneNode(false) as HTMLCanvasElement;
    this.canvas.replaceWith(n);
    return n;
  }

  private initCanvas2d(): void {
    this.c2d = this.canvas.getContext('2d', { alpha: false });
    this.off = document.createElement('canvas');
    this.off.width = CROP_W;
    this.off.height = CROP_H;
    this.offCtx = this.off.getContext('2d');
    this.img = new ImageData(CROP_W, CROP_H);
    this.mode = 'canvas2d';
  }

  get element(): HTMLCanvasElement { return this.canvas; }

  setOptions(o: DisplayOptions): void {
    this.options = { ...o };
    this.dirtyPass1 = true;
    this.dirty = true;
  }

  /** Neues Bild (Farbindizes, FB_W*FB_H). Die Daten werden übernommen (kopiert). */
  setFrame(idx: Uint8Array): void {
    this.last.set(idx);
    this.haveFrame = true;
    this.dirtyPass1 = true;
    this.dirty = true;
    if (this.gl) {
      const gl = this.gl;
      gl.bindTexture(gl.TEXTURE_2D, this.idxTex);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, FB_W, FB_H, gl.RED, gl.UNSIGNED_BYTE, this.last);
    }
  }

  get lastFrame(): Uint8Array | null { return this.haveFrame ? this.last : null; }

  /** Canvas-Größe an den Container anpassen (CSS-Pixel). */
  resize(cssW: number, cssH: number): void {
    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    let w = Math.min(cssW, cssH * DISPLAY_ASPECT);
    let h = w / DISPLAY_ASPECT;
    w = Math.max(16, Math.floor(w));
    h = Math.max(16, Math.floor(h));
    this.canvas.style.width = w + 'px';
    this.canvas.style.height = h + 'px';
    const pw = Math.round(w * dpr);
    const ph = Math.round(h * dpr);
    if (this.canvas.width !== pw || this.canvas.height !== ph) {
      this.canvas.width = pw;
      this.canvas.height = ph;
      this.dirty = true;
    }
  }

  /** Zeichnet, wenn sich etwas geändert hat. */
  render(): void {
    if (!this.dirty || !this.haveFrame) return;
    this.dirty = false;
    if (this.gl && this.prog1 && this.prog2) this.renderGl();
    else this.renderCanvas();
  }

  private renderGl(): void {
    const gl = this.gl!;
    const o = this.options;
    gl.bindVertexArray(this.vao);
    gl.disable(gl.BLEND);
    if (this.dirtyPass1) {
      this.dirtyPass1 = false;
      gl.bindFramebuffer(gl.FRAMEBUFFER, this.fbo);
      gl.viewport(0, 0, FB_W, FB_H);
      gl.useProgram(this.prog1);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, this.idxTex);
      gl.uniform1i(this.u1.uIdx, 0);
      gl.uniform3fv(this.u1.uPal, new Float32Array(PALETTE.flatMap(([r, g, b]) => [r / 255, g / 255, b / 255])));
      gl.uniform1f(this.u1.uPalBlend, o.crt ? o.pal : 0);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.useProgram(this.prog2);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.rgbTex);
    gl.uniform1i(this.u2.uTex, 0);
    gl.uniform4f(this.u2.uCrop, CROP_X, CROP_Y, CROP_W, CROP_H);
    gl.uniform2f(this.u2.uTexSize, FB_W, FB_H);
    gl.uniform1f(this.u2.uCrt, o.crt ? 1 : 0);
    gl.uniform1f(this.u2.uScan, o.scan);
    gl.uniform1f(this.u2.uBlur, o.blur);
    gl.uniform1f(this.u2.uMask, o.mask);
    gl.uniform1f(this.u2.uCurv, o.curve);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  private renderCanvas(): void {
    if (!this.c2d || !this.offCtx || !this.img || !this.off) return;
    frameToImageData(this.last, this.img);
    this.offCtx.putImageData(this.img, 0, 0);
    const c = this.c2d;
    c.imageSmoothingEnabled = !this.options.crt ? false : true;
    c.imageSmoothingQuality = 'low';
    c.drawImage(this.off, 0, 0, this.canvas.width, this.canvas.height);
    if (this.options.crt && this.options.scan > 0) {
      const lh = this.canvas.height / CROP_H;
      if (lh >= 2) {
        c.fillStyle = `rgba(0,0,0,${(this.options.scan * 0.5).toFixed(3)})`;
        for (let y = 0; y < CROP_H; y++) c.fillRect(0, Math.round((y + 0.6) * lh), this.canvas.width, Math.max(1, Math.round(lh * 0.4)));
      }
    }
  }

  /** Vorschaubild als JPEG-Data-URL. */
  thumbnail(): string | null {
    if (!this.haveFrame) return null;
    const full = document.createElement('canvas');
    full.width = CROP_W; full.height = CROP_H;
    full.getContext('2d')!.putImageData(frameToImageData(this.last), 0, 0);
    const t = document.createElement('canvas');
    t.width = 192; t.height = 136;
    const tc = t.getContext('2d')!;
    tc.drawImage(full, 0, 0, 192, 136);
    return t.toDataURL('image/jpeg', 0.7);
  }
}

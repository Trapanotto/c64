// Kleine DOM-Helfer, Meldungen, Dialoge.

type Child = Node | string | null | undefined | false;
type Attrs = Record<string, string | number | boolean | EventListener | null | undefined>;

export function h<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Attrs = {}, ...kids: Child[]): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2).toLowerCase(), v as EventListener);
    else if (k === 'class') el.className = String(v);
    else if (v === true) el.setAttribute(k, '');
    else el.setAttribute(k, String(v));
  }
  for (const c of kids) if (c) el.append(c);
  return el;
}

let toastBox: HTMLElement | null = null;

export function initToasts(box: HTMLElement): void {
  toastBox = box;
}

export function toast(msg: string, level: 'info' | 'warn' | 'error' = 'info', ms = 0): void {
  if (!toastBox) return;
  const t = h('div', { class: 'toast ' + level, role: level === 'error' ? 'alert' : 'status' }, h('span', {}, msg));
  const close = h('button', { class: 'x', type: 'button', 'aria-label': 'Meldung schließen', onclick: () => t.remove() }, '×');
  t.append(close);
  toastBox.append(t);
  while (toastBox.children.length > 4) toastBox.firstElementChild?.remove();
  const life = ms || (level === 'error' ? 12000 : level === 'warn' ? 8000 : 4000);
  setTimeout(() => t.remove(), life);
}

export interface Dlg {
  el: HTMLDialogElement;
  body: HTMLElement;
  open(): void;
  close(): void;
}

export function dialog(title: string, id: string, onOpen?: () => void): Dlg {
  const body = h('div', { class: 'dlg-body' });
  const el = h('dialog', { class: 'dlg', 'aria-labelledby': id + '-t', id },
    h('header', {}, h('h2', { id: id + '-t' }, title),
      h('button', { type: 'button', class: 'x', 'aria-label': 'Schließen', onclick: () => el.close() }, '×')),
    body);
  el.addEventListener('click', (e) => { if (e.target === el) el.close(); });
  document.body.append(el);
  return {
    el, body,
    open() { onOpen?.(); if (!el.open) el.showModal(); },
    close() { el.close(); },
  };
}

export function download(name: string, data: Uint8Array | string, mime = 'application/octet-stream'): void {
  const blob = new Blob([data as BlobPart], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = h('a', { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}

export function pickFiles(accept: string, multiple = false): Promise<File[]> {
  return new Promise((resolve) => {
    const inp = h('input', { type: 'file', accept, multiple, class: 'sr-only', tabindex: '-1' });
    inp.addEventListener('change', () => { resolve(Array.from(inp.files ?? [])); inp.remove(); });
    inp.addEventListener('cancel', () => { resolve([]); inp.remove(); });
    document.body.append(inp);
    inp.click();
  });
}

export const hex = (v: number, n: number): string => v.toString(16).toUpperCase().padStart(n, '0');

export function slider(label: string, value: number, onInput: (v: number) => void, opts: { min?: number; max?: number; step?: number } = {}): HTMLInputElement {
  const i = h('input', { type: 'range', min: opts.min ?? 0, max: opts.max ?? 1, step: opts.step ?? 0.01, value, 'aria-label': label });
  i.addEventListener('input', () => onInput(parseFloat(i.value)));
  return i;
}

import { t } from "./i18n.js";

// Ponte island shell: small same-origin ES module, no build step.
// Custom elements: <ponte-log job="ID"> (incremental job log polling) and
// <ponte-term job="ID"> (xterm on a job of the agent, over /ws/terminal/ID).

/** Poll interval in ms: fast while the tab is visible, slow when hidden. */
export function pollInterval(visibleMs = 1000, hiddenMs = 5000) {
  return document.visibilityState === "hidden" ? hiddenMs : visibleMs;
}


/** CSS colour of slot `n` (16..=255) of the xterm palette; 0..=15 use `.ansi-cN`. */
export function paletteColor(n) {
  if (n >= 232) {
    const v = 8 + (n - 232) * 10;
    return `rgb(${v},${v},${v})`;
  }
  const i = n - 16;
  const level = (k) => (k === 0 ? 0 : 55 + k * 40);
  return `rgb(${level(Math.floor(i / 36))},${level(Math.floor(i / 6) % 6)},${level(i % 6)})`;
}

/**
 * Split a decoded line into display segments. `styles` are the agent's runs
 * (`start`/`len` count Unicode scalar values, not UTF-16 units); text outside
 * every run is a segment with no style. The segments always cover the text.
 */
export function lineSegments(text, styles = []) {
  const chars = Array.from(text);
  const out = [];
  let at = 0;
  const push = (from, to, style) => {
    if (to > from) out.push({ text: chars.slice(from, to).join(""), style });
  };
  for (const run of styles) {
    const start = Math.min(Math.max(run.start, at), chars.length);
    const end = Math.min(start + run.len, chars.length);
    push(at, start, null);
    push(start, end, run);
    at = Math.max(at, end);
  }
  push(at, chars.length, null);
  return out;
}

const DEFAULT_FG = { rgb: { r: 209, g: 213, b: 219 } }; // #d1d5db, as in style.css
const DEFAULT_BG = { rgb: { r: 15, g: 17, b: 21 } }; // #0f1115

/**
 * A styled run as `{classes, style}` for a `<span>`; null when it has none.
 * Colours arrive as `{indexed: n}` or `{rgb: {r, g, b}}`; 0..=15 become the
 * `.ansi-cN` / `.ansi-bgN` classes, anything else an inline colour.
 */
export function runLook(run) {
  if (!run) return null;
  const classes = [];
  const style = {};
  const a = run.attrs ?? {};
  let fg = run.fg;
  let bg = run.bg;
  if (a.reverse) [fg, bg] = [bg ?? DEFAULT_BG, fg ?? DEFAULT_FG];
  const paint = (color, prop, cls) => {
    if (!color) return;
    if (color.indexed !== undefined && color.indexed < 16) {
      classes.push(`${cls}${color.indexed}`);
    } else if (color.indexed !== undefined) {
      style[prop] = paletteColor(color.indexed);
    } else if (color.rgb) {
      style[prop] = `rgb(${color.rgb.r},${color.rgb.g},${color.rgb.b})`;
    }
  };
  paint(fg, "color", "ansi-c");
  paint(bg, "backgroundColor", "ansi-bg");
  if (a.bold) classes.push("ansi-bold");
  if (a.dim) classes.push("ansi-dim");
  if (a.italic) classes.push("ansi-italic");
  if (a.underline) classes.push("ansi-underline");
  if (a.strikethrough) classes.push("ansi-strike");
  if (a.hidden) style.visibility = "hidden";
  return classes.length || Object.keys(style).length ? { classes, style } : null;
}

export class PonteLog extends HTMLElement {
  #offset = 0;
  #partial = "";
  #timer = null;
  #done = false;
  #onVis = () => this.#reschedule(0);
  // Viewer mode (job on the agent): the agent's decoded lines over a WebSocket.
  #ws = null;
  #viewing = false;
  #gotFrame = false;
  #polling = false;
  #lh = 20;
  #rows = 40;
  #total = 0;
  #first = 0;
  #follow = true;
  #lines = new Map();
  #spacer = null;
  #win = null;
  #sent = "";
  #moveTimer = null;
  #observer = null;
  #visHandler = () => this.#rate();

  connectedCallback() {
    this.setAttribute("role", "log");
    const job = this.getAttribute("job");
    if (job && "WebSocket" in globalThis && !this.hasAttribute("data-poll")) {
      this.#startViewer(job);
    } else {
      this.#startPolling();
    }
  }

  disconnectedCallback() {
    document.removeEventListener("visibilitychange", this.#onVis);
    document.removeEventListener("visibilitychange", this.#visHandler);
    clearTimeout(this.#timer);
    clearTimeout(this.#moveTimer);
    this.#observer?.disconnect();
    this.#viewing = false;
    this.#ws?.close();
  }

  #startPolling() {
    document.addEventListener("visibilitychange", this.#onVis);
    this.#reschedule(0);
  }

  /** The agent's own lines (colours, history), scrolled by asking for windows. */
  #startViewer(job) {
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(
      `${scheme}://${location.host}/ws/log/${encodeURIComponent(job)}?rows=${this.#rows}`,
    );
    this.#ws = ws;
    ws.onmessage = (event) => {
      let msg;
      try {
        msg = JSON.parse(event.data);
      } catch {
        return;
      }
      if (msg.frame) {
        if (!this.#viewing) this.#enterViewer();
        this.#frame(msg.frame);
      } else if (msg.status) {
        if (["done", "failed", "cancelled"].includes(msg.status)) {
          this.dispatchEvent(new CustomEvent("ponte-log-done", { bubbles: true }));
        }
      } else if (msg.error && !this.#viewing) {
        this.#fallBack();
      }
    };
    ws.onclose = () => {
      if (ws === this.#ws && this.isConnected && !this.#viewing) this.#fallBack();
    };
    ws.onerror = () => {
      if (ws === this.#ws && !this.#viewing) this.#fallBack();
    };
  }

  #fallBack() {
    if (this.#done || this.#viewing || this.#polling) return;
    this.#polling = true;
    const ws = this.#ws;
    this.#ws = null;
    ws?.close();
    this.#startPolling();
  }

  #enterViewer() {
    this.#viewing = true;
    this.#gotFrame = true;
    this.textContent = "";
    this.classList.add("vl");
    this.#spacer = document.createElement("div");
    this.#spacer.className = "vl-spacer";
    this.#win = document.createElement("div");
    this.#win.className = "vl-win";
    this.append(this.#spacer, this.#win);
    const probe = document.createElement("div");
    probe.className = "ln";
    probe.textContent = "M";
    this.#win.append(probe);
    this.#lh = probe.getBoundingClientRect().height || 20;
    this.#win.textContent = "";
    this.#rows = this.#visibleRows();
    this.addEventListener("scroll", () => this.#scrolled());
    this.#observer = new ResizeObserver(() => this.#resized());
    this.#observer.observe(this);
    document.addEventListener("visibilitychange", this.#visHandler);
    this.#resized();
  }

  #visibleRows() {
    return Math.min(200, Math.max(5, Math.ceil(this.clientHeight / this.#lh) + 2));
  }

  /** Tell the agent where the window is, once per change. */
  #move(force = false) {
    if (this.#ws?.readyState !== WebSocket.OPEN) return;
    const top = Math.max(0, Math.floor(this.scrollTop / this.#lh));
    const anchor = this.#follow ? "tail" : { line: top };
    const key = `${JSON.stringify(anchor)}:${this.#rows}`;
    if (!force && key === this.#sent) return;
    this.#sent = key;
    this.#ws.send(JSON.stringify({ move: { anchor, rows: this.#rows } }));
  }

  #scrolled() {
    if (this.#programmatic) return;
    const atBottom = this.scrollTop + this.clientHeight >= this.scrollHeight - this.#lh * 1.5;
    this.#follow = atBottom;
    clearTimeout(this.#moveTimer);
    this.#moveTimer = setTimeout(() => this.#move(), 60);
  }

  #resized() {
    const rows = this.#visibleRows();
    if (rows !== this.#rows) {
      this.#rows = rows;
      this.#move(true);
    }
  }

  /** Slow the agent down while the tab is hidden, speed it up on return. */
  #rate() {
    if (this.#ws?.readyState !== WebSocket.OPEN) return;
    const hidden = document.visibilityState === "hidden";
    this.#ws.send(JSON.stringify({ rate: hidden ? 0 : 4 }));
    if (!hidden) this.#move(true);
  }

  #programmatic = false;

  #frame(frame) {
    this.#total = frame.total_lines;
    this.#first = frame.first_line;
    for (const [number, line] of frame.lines) this.#lines.set(number, line);
    for (const number of this.#lines.keys()) {
      if (number < this.#first || number >= this.#first + this.#rows + 2) {
        this.#lines.delete(number);
      }
    }
    this.#paint();
  }

  #paint() {
    this.#spacer.style.height = `${this.#total * this.#lh}px`;
    this.#win.style.top = `${this.#first * this.#lh}px`;
    const end = Math.min(this.#total, this.#first + this.#rows);
    const fragment = document.createDocumentFragment();
    for (let n = this.#first; n < end; n += 1) {
      const row = document.createElement("div");
      row.className = "ln";
      const line = this.#lines.get(n);
      if (line) {
        for (const seg of lineSegments(line.text, line.styles)) {
          const look = runLook(seg.style);
          if (!look) {
            row.append(seg.text);
            continue;
          }
          const span = document.createElement("span");
          span.className = look.classes.join(" ");
          Object.assign(span.style, look.style);
          span.textContent = seg.text;
          row.append(span);
        }
      }
      fragment.append(row);
    }
    this.#win.replaceChildren(fragment);
    if (this.#follow) {
      this.#programmatic = true;
      this.scrollTop = this.scrollHeight;
      requestAnimationFrame(() => {
        this.#programmatic = false;
      });
    }
  }

  #reschedule(delay) {
    clearTimeout(this.#timer);
    if (this.#done || !this.isConnected) return;
    this.#timer = setTimeout(() => this.#tick(), delay);
  }

  async #tick() {
    const job = this.getAttribute("job");
    if (!job) return;
    try {
      const url = `/api/v1/jobs/${encodeURIComponent(job)}/log?offset=${this.#offset}`;
      const res = await fetch(url, { headers: { accept: "application/json" } });
      if (res.ok) {
        const body = await res.json();
        this.#append(body.bytes ?? "");
        this.#offset = body.next_offset ?? this.#offset;
        if (body.done) {
          this.#flush();
          this.#done = true;
          this.dispatchEvent(new CustomEvent("ponte-log-done", { bubbles: true }));
          return;
        }
      }
    } catch {
      // Transient network error: retry on the next tick.
    }
    this.#reschedule(pollInterval());
  }

  #line(text) {
    // textContent escapes everything; ANSI sequences are not interpreted yet.
    const div = document.createElement("div");
    div.className = "ln";
    div.textContent = text;
    this.append(div);
  }

  #append(chunk) {
    if (!chunk) return;
    const nearBottom = this.scrollHeight - this.scrollTop - this.clientHeight < 40;
    const parts = (this.#partial + chunk).split("\n");
    this.#partial = parts.pop();
    for (const p of parts) this.#line(p);
    if (nearBottom) this.scrollTop = this.scrollHeight;
  }

  #flush() {
    if (this.#partial) this.#line(this.#partial);
    this.#partial = "";
  }
}

export class PonteTerm extends HTMLElement {
  #term = null;
  #fit = null;
  #ws = null;
  #retry = null;
  #closed = false;
  #observer = null;

  connectedCallback() {
    const job = this.getAttribute("job");
    if (typeof globalThis.Terminal !== "function") {
      this.textContent = this.dataset.unavailable ?? "";
      return;
    }
    const term = new globalThis.Terminal({ cursorBlink: true, scrollback: 5000 });
    this.#fit = globalThis.FitAddon ? new globalThis.FitAddon.FitAddon() : null;
    if (this.#fit) term.loadAddon(this.#fit);
    term.open(this);
    if (globalThis.WebglAddon) {
      try {
        term.loadAddon(new globalThis.WebglAddon.WebglAddon());
      } catch {
        // No WebGL: fall back to the DOM/canvas renderer.
      }
    }
    this.#fit?.fit();
    this.#term = term;
    if (!job) {
      term.writeln(this.dataset.unavailable ? t("Nessun job collegato.") : "");
      return;
    }
    this.#bindButtons();
    this.#connect(job);
    this.#observer = new ResizeObserver(() => this.#resize());
    this.#observer.observe(this);
    term.onData((data) => this.#send(new TextEncoder().encode(data)));
  }

  disconnectedCallback() {
    this.#closed = true;
    clearTimeout(this.#retry);
    this.#observer?.disconnect();
    this.#ws?.close();
    this.#term?.dispose();
  }

  #state(text) {
    const el = document.getElementById("term-state");
    if (el) el.textContent = text;
  }

  #bindButtons() {
    document.getElementById("term-ctrlc")?.addEventListener("click", () => {
      this.#send(new Uint8Array([3]));
      this.#term?.focus();
    });
    document.getElementById("term-copy")?.addEventListener("click", () => {
      const text = this.#term?.getSelection() ?? "";
      if (text) navigator.clipboard?.writeText(text);
    });
    document.getElementById("term-detach")?.addEventListener("click", () => {
      this.#closed = true;
      clearTimeout(this.#retry);
      this.#ws?.close();
      this.#state(t("scollegato; il processo continua"));
    });
  }

  // Another tab writes to this job: show what it shows, without typing.
  #readOnly(job) {
    this.#observer?.disconnect();
    this.#term?.dispose();
    this.#term = null;
    for (const id of ["term-ctrlc", "term-copy", "term-detach"]) {
      const b = document.getElementById(id);
      if (b) b.disabled = true;
    }
    this.#state(t("sola lettura: un'altra scheda controlla il terminale"));
    const take = document.createElement("button");
    take.type = "button";
    take.className = "btn dark";
    take.textContent = t("Prendi il controllo");
    take.addEventListener("click", () => location.reload());
    const log = document.createElement("ponte-log");
    log.setAttribute("job", job);
    log.setAttribute("aria-label", t("Terminale in sola lettura"));
    this.replaceChildren(take, log);
  }

  #send(bytes) {
    if (this.#ws?.readyState === WebSocket.OPEN) this.#ws.send(bytes);
  }

  #resize() {
    if (!this.#term) return;
    this.#fit?.fit();
    if (this.#ws?.readyState === WebSocket.OPEN) {
      const { rows, cols } = this.#term;
      this.#ws.send(JSON.stringify({ resize: { rows, cols } }));
    }
  }

  #connect(job) {
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(`${scheme}://${location.host}/ws/terminal/${encodeURIComponent(job)}`);
    ws.binaryType = "arraybuffer";
    this.#ws = ws;
    let again = false;
    this.#state(t("collegamento…"));
    ws.onmessage = (event) => {
      if (event.data instanceof ArrayBuffer) {
        this.#term.write(new Uint8Array(event.data));
        return;
      }
      let msg;
      try {
        msg = JSON.parse(event.data);
      } catch {
        return;
      }
      if (msg.start) {
        this.#term.reset();
        if (msg.start.screen) this.#term.write(msg.start.screen);
        this.#state("collegato");
        this.#resize();
        this.#term.focus();
      } else if (msg.end) {
        this.#closed = true;
        this.#state(t("il job è finito ({0})", msg.end));
      } else if (msg.warn) {
        this.#state(msg.warn);
      } else if (msg.error === "waiting") {
        again = true;
        this.#state(t("in attesa che il job parta…"));
      } else if (msg.error === "busy") {
        this.#closed = true;
        this.#readOnly(job);
      } else if (msg.error) {
        this.#closed = true;
        this.#state(msg.message || msg.error);
      }
    };
    ws.onclose = () => {
      if (this.#closed || !this.isConnected) return;
      this.#retry = setTimeout(() => this.#connect(job), again ? 1000 : 3000);
      if (!again) this.#state(t("connessione persa, riprovo…"));
    };
  }
}

customElements.define("ponte-log", PonteLog);
customElements.define("ponte-term", PonteTerm);

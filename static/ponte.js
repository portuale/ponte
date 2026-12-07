// Ponte island shell: small same-origin ES module, no build step.
// Custom elements: <ponte-log job="ID"> (incremental job log polling) and
// <ponte-term job="ID"> (xterm on a job of the agent, over /ws/terminal/ID).

/** Poll interval in ms: fast while the tab is visible, slow when hidden. */
export function pollInterval(visibleMs = 1000, hiddenMs = 5000) {
  return document.visibilityState === "hidden" ? hiddenMs : visibleMs;
}

export class PonteLog extends HTMLElement {
  #offset = 0;
  #partial = "";
  #timer = null;
  #done = false;
  #onVis = () => this.#reschedule(0);

  connectedCallback() {
    document.addEventListener("visibilitychange", this.#onVis);
    this.setAttribute("role", "log");
    this.#reschedule(0);
  }

  disconnectedCallback() {
    document.removeEventListener("visibilitychange", this.#onVis);
    clearTimeout(this.#timer);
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
      term.writeln(this.dataset.unavailable ? "Nessun job collegato." : "");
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
      this.#state("scollegato; il processo continua");
    });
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
    this.#state("collegamento…");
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
        this.#state(`il job è finito (${msg.end})`);
      } else if (msg.warn) {
        this.#state(msg.warn);
      } else if (msg.error === "waiting") {
        again = true;
        this.#state("in attesa che il job parta…");
      } else if (msg.error) {
        this.#closed = true;
        this.#state(msg.message || msg.error);
      }
    };
    ws.onclose = () => {
      if (this.#closed || !this.isConnected) return;
      this.#retry = setTimeout(() => this.#connect(job), again ? 1000 : 3000);
      if (!again) this.#state("connessione persa, riprovo…");
    };
  }
}

customElements.define("ponte-log", PonteLog);
customElements.define("ponte-term", PonteTerm);

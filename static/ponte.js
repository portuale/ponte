// Ponte island shell: small same-origin ES module, no build step.
// Custom elements: <ponte-log job="ID"> (incremental job log polling) and
// <ponte-term> (xterm host; placeholder until the agent exists).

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
  connectedCallback() {
    const msg = this.dataset.unavailable ?? "";
    if (typeof globalThis.Terminal !== "function") {
      this.textContent = msg;
      return;
    }
    const term = new globalThis.Terminal({ convertEol: true, disableStdin: true });
    const fit = globalThis.FitAddon ? new globalThis.FitAddon.FitAddon() : null;
    if (fit) term.loadAddon(fit);
    term.open(this);
    if (globalThis.WebglAddon) {
      try {
        term.loadAddon(new globalThis.WebglAddon.WebglAddon());
      } catch {
        // No WebGL: fall back to the DOM/canvas renderer.
      }
    }
    fit?.fit();
    term.writeln(msg);
    this.term = term;
  }
}

customElements.define("ponte-log", PonteLog);
customElements.define("ponte-term", PonteTerm);

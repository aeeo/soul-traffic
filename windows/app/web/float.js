(() => {
  "use strict";

  const tauri = window.__TAURI__;
  const invoke = tauri && tauri.core ? tauri.core.invoke : null;
  const $ = (selector) => document.querySelector(selector);

  function fixed(value, digits) {
    let text = Number(value).toFixed(digits);
    if (/^-0(\.0+)?$/.test(text)) text = text.slice(1);
    return text;
  }

  function speedParts(bytesPerSecond, unit) {
    const v = Math.max(Number(bytesPerSecond) || 0, 0);
    if (unit === "bits") {
      const b = v * 8;
      if (b >= 1e6) return [fixed(b / 1e6, b >= 1e8 ? 0 : 1), "Mbps"];
      if (b >= 1e3) return [fixed(b / 1e3, 0), "Kbps"];
      return [fixed(b, 0), "bps"];
    }
    if (v >= 1e6) return [fixed(v / 1e6, v >= 1e7 ? 0 : 1), "MB/s"];
    if (v >= 1e3) return [fixed(v / 1e3, 0), "KB/s"];
    return [fixed(v, 0), "B/s"];
  }

  function render(next) {
    const snapshot = next.snapshot;
    const info = next.info;
    const unit = info.config && info.config.speedUnit ? info.config.speedUnit : "bytes";
    const down = speedParts(snapshot.total.down, unit);
    const up = speedParts(snapshot.total.up, unit);
    $("#f-down").textContent = down[0];
    $("#f-down-unit").textContent = down[1];
    $("#f-up").textContent = up[0];
    $("#f-up-unit").textContent = up[1];
    $("#demo-tag").hidden = !info.demo;
  }

  async function refresh() {
    if (!invoke) return;
    try {
      render(await invoke("get_state"));
    } catch (_) {
      // 后台暂时不可用时保留上一次数值，不显示假的 0。
    }
  }

  $("#float-close").addEventListener("click", (event) => {
    event.stopPropagation();
    invoke("hide_float").catch(() => {});
  });

  $("#float-drag").addEventListener("mousedown", (event) => {
    if (event.button !== 0 || event.target.closest("button")) return;
    event.preventDefault();
    invoke("start_drag").catch(() => {});
  });

  refresh();
  setInterval(refresh, 1000);
})();

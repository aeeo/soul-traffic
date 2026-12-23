(() => {
  "use strict";

  const tauri = window.__TAURI__;
  const invoke = tauri && tauri.core ? tauri.core.invoke : null;

  const $ = (selector) => document.querySelector(selector);

  const state = {
    info: null,
    snapshot: null,
    mode: "live",
    sort: "down",
    settingsOpen: false,
    toastTimer: null,
    pollErrorShown: false,
    ackingSettings: false,
  };

  // ---------- 数字与格式（与 Rust 侧 Format 同一套阈值，十进制 1000）----------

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

  function sizeParts(bytes) {
    const v = Math.max(Number(bytes) || 0, 0);
    if (v >= 1e9) return [fixed(v / 1e9, v >= 1e10 ? 1 : 2), "GB"];
    if (v >= 1e6) return [fixed(v / 1e6, v >= 1e8 ? 0 : 1), "MB"];
    if (v >= 1e3) return [fixed(v / 1e3, 0), "KB"];
    return [fixed(v, 0), "B"];
  }

  function esc(text) {
    return String(text).replace(/[&<>"']/g, (ch) => ({
      "&": "&amp;",
      "<": "&lt;",
      ">": "&gt;",
      '"': "&quot;",
      "'": "&#39;",
    })[ch]);
  }

  function avatarColor(name) {
    let sum = 0;
    for (const ch of String(name)) sum = ((sum * 31 + ch.codePointAt(0)) & 0xffff);
    const hue = (sum * 47) % 360;
    return `hsl(${hue} 42% 46%)`;
  }

  function firstChar(name) {
    const text = String(name || "·").trim();
    return (text[0] || "·").toUpperCase();
  }

  // ---------- 渲染 ----------

  function unit() {
    return state.info && state.info.config ? state.info.config.speedUnit : "bytes";
  }

  function isDemo() {
    return Boolean(state.info && state.info.demo);
  }

  function renderHero() {
    const snapshot = state.snapshot;
    if (!snapshot) return;
    let downParts;
    let upParts;
    if (state.mode === "live") {
      downParts = speedParts(snapshot.total.down, unit());
      upParts = speedParts(snapshot.total.up, unit());
    } else {
      downParts = sizeParts(snapshot.today ? snapshot.today.machineDown : 0);
      upParts = sizeParts(snapshot.today ? snapshot.today.machineUp : 0);
    }
    $("#down-value").textContent = downParts[0];
    $("#down-unit").textContent = downParts[1];
    $("#up-value").textContent = upParts[0];
    $("#up-unit").textContent = upParts[1];
  }

  function padHistory(values) {
    const list = Array.isArray(values) ? values.map((v) => Number(v) || 0) : [];
    if (list.length >= 60) return list.slice(list.length - 60);
    return new Array(60 - list.length).fill(0).concat(list);
  }

  function sparklineSvg(down, up) {
    const w = 360;
    const h = 54;
    const d = padHistory(down);
    const u = padHistory(up);
    const max = Math.max(1e6, ...d, ...u);
    const points = (values) =>
      values.map((v, i) => {
        const x = (i / (values.length - 1)) * w;
        const y = h - 2 - (Math.max(0, v) / max) * (h - 6);
        return `${x.toFixed(2)},${y.toFixed(2)}`;
      });
    const dp = points(d);
    const upPts = points(u);
    const areaDown = `M0,${h} L${dp.join(" L")} L${w},${h} Z`;
    const areaUp = `M0,${h} L${upPts.join(" L")} L${w},${h} Z`;
    return `<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" role="img" aria-label="近 60 秒上下行速度">
      <path d="${areaDown}" fill="var(--accent)" opacity="0.12"></path>
      <path d="${areaUp}" fill="var(--orange)" opacity="0.10"></path>
      <polyline points="${dp.join(" ")}" fill="none" stroke="var(--accent)" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke"></polyline>
      <polyline points="${upPts.join(" ")}" fill="none" stroke="var(--orange)" stroke-width="1.4" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke"></polyline>
    </svg>`;
  }

  function hourBarsSvg(hours) {
    const w = 360;
    const h = 54;
    const values = Array.isArray(hours) ? hours.map((v) => Number(v) || 0) : [];
    const max = Math.max(1, ...values);
    const n = Math.max(values.length, 1);
    const bw = w / n;
    let rects = "";
    for (let i = 0; i < values.length; i += 1) {
      const v = values[i];
      if (!(v > 0)) continue;
      const bh = Math.max(1.5, (v / max) * (h - 4));
      const x = i * bw + 1.1;
      const width = Math.max(1, bw - 2.2);
      rects += `<rect x="${x.toFixed(2)}" y="${(h - bh).toFixed(2)}" width="${width.toFixed(2)}" height="${bh.toFixed(2)}" rx="1.5" fill="var(--accent)" opacity="0.8"></rect>`;
    }
    return `<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" role="img" aria-label="今日各小时流量">${rects}</svg>`;
  }

  function hourLabels(slots) {
    if (!Array.isArray(slots) || !slots.length) return ["0", "6", "12", "18", "23"];
    const hours = slots.map((slot) => new Date(slot * 1000).getHours());
    const pick = [hours[0], hours.find((h) => h === 6), hours.find((h) => h === 12), hours.find((h) => h === 18), hours[hours.length - 1]];
    return pick.map((h) => (h === undefined ? "" : String(h)));
  }

  function renderChart() {
    const snapshot = state.snapshot;
    const chart = $("#chart");
    const labels = $("#chart-labels");
    if (!snapshot) return;
    if (state.mode === "live") {
      $("#chart-title").textContent = "近 60 秒";
      chart.innerHTML = sparklineSvg(snapshot.downHistory, snapshot.upHistory);
      labels.innerHTML = "<span>-60 秒</span><span>-30 秒</span><span>现在</span>";
    } else {
      $("#chart-title").textContent = "今日各小时";
      const today = snapshot.today || {};
      chart.innerHTML = hourBarsSvg(today.hours);
      const hours = hourLabels(today.hourSlots);
      labels.innerHTML = hours.map((h) => `<span>${esc(h)}</span>`).join("");
    }
  }

  function renderTabs() {
    document.querySelectorAll(".tab").forEach((tab) => {
      const active = tab.dataset.mode === state.mode;
      tab.classList.toggle("active", active);
      tab.setAttribute("aria-selected", active ? "true" : "false");
    });
    document.querySelectorAll(".sort-btn").forEach((button) => {
      const active = button.dataset.sort === state.sort;
      button.classList.toggle("active", active);
      button.innerHTML =
        button.dataset.sort === "down"
          ? `下载${active ? '<span class="caret"> ▾</span>' : ""}`
          : `上传${active ? '<span class="caret"> ▾</span>' : ""}`;
    });
    $("#list-title").textContent = state.mode === "live" ? "应用 · 前 10" : "今日 · 前 10";
  }

  function liveUnavailable(status) {
    const detail = status && status.detail ? String(status.detail) : "";
    switch (status && status.code) {
      case "no-service":
        return {
          title: "无法读取应用流量",
          sub: "Windows 流量服务尚未安装。安装并启动后，这里会显示每个应用的实时速度。",
          action: true,
        };
      case "service-stopped":
        return {
          title: "无法读取应用流量",
          sub: "服务已安装但没有运行；可以在服务设置里启动，或重新安装。",
          action: true,
        };
      case "etw-unavailable":
        return {
          title: "无法读取应用流量",
          sub: "服务已运行，但 ETW 实时会话没有启动；请稍后重试或在设置里重启服务。",
          action: true,
        };
      case "access-denied":
        return {
          title: "无法读取应用流量",
          sub: "当前用户不在服务的允许列表里；请重新安装服务。",
          action: true,
        };
      default:
        return {
          title: "无法读取应用流量",
          sub: detail ? `原因：${detail}` : "服务暂时不可用；整机速度与历史记录不受影响。",
          action: true,
        };
    }
  }

  function sortRows(rows) {
    const key = state.sort === "down" ? "down" : "up";
    return [...rows].sort((a, b) => {
      const x = Number(a[key]) || 0;
      const y = Number(b[key]) || 0;
      if (y !== x) return y - x;
      return String(a.name).localeCompare(String(b.name));
    });
  }

  function listModel() {
    const snapshot = state.snapshot;
    if (!snapshot) return { rows: [], empty: null };
    if (state.mode === "live") {
      const status = snapshot.appStatus || { code: "starting" };
      if (status.code === "ok") {
        const rows = [...(snapshot.apps || [])];
        if (!rows.length) {
          return {
            rows: [],
            empty: {
              title: "暂时没有应用流量",
              sub: "有应用收发数据时会出现在这里。",
              action: false,
            },
          };
        }
        return { rows: sortRows(rows).slice(0, 10), empty: null };
      }
      if (status.code === "starting" && snapshot.apps && snapshot.apps.length) {
        return { rows: sortRows(snapshot.apps).slice(0, 10), empty: null };
      }
      if (status.code === "starting") {
        return {
          rows: [],
          empty: {
            title: "正在采集…",
            sub: "首次采样建立基线后显示各应用速度。",
            action: false,
          },
        };
      }
      return { rows: [], empty: liveUnavailable(status) };
    }
    const today = snapshot.today || {};
    if (today.error) {
      return {
        rows: [],
        empty: { title: today.error, sub: "历史数据库暂时不可用；整机速度仍会继续显示。", action: false },
      };
    }
    const rows = [...(today.apps || [])];
    if (!rows.length) {
      return {
        rows: [],
        empty: {
          title: "今日暂无记录",
          sub: "历史每分钟写入本机数据库，保留 30 天。",
          action: false,
        },
      };
    }
    return { rows: sortRows(rows).slice(0, 10), empty: null };
  }

  function renderList() {
    const list = $("#list");
    const { rows, empty } = listModel();
    if (!rows.length) {
      if (!empty) {
        list.innerHTML = "";
        return;
      }
      const action =
        empty.action && !isDemo()
          ? '<button class="btn" data-open-settings="1">打开服务设置</button>'
          : "";
      list.innerHTML = `<div class="empty"><strong>${esc(empty.title)}</strong><span class="hint">${esc(empty.sub || "")}</span>${action}</div>`;
      return;
    }
    const live = state.mode === "live";
    const key = state.sort === "down" ? "down" : "up";
    const max = Math.max(
      1,
      ...rows.map((row) => Number(row[key]) || 0),
    );
    const html = rows
      .map((row) => {
        const downValue = Number(row.down) || 0;
        const upValue = Number(row.up) || 0;
        const downText = live
          ? downValue < 1
            ? "—"
            : speedParts(downValue, unit()).join(" ")
          : downValue < 1
            ? "—"
            : sizeParts(downValue).join(" ");
        const upText = live
          ? upValue < 1
            ? "—"
            : speedParts(upValue, unit()).join(" ")
          : upValue < 1
            ? "—"
            : sizeParts(upValue).join(" ");
        const ratio = Math.max(0, Math.min(1, (Number(row[key]) || 0) / max));
        const name = String(row.name || "未知");
        return `<div class="row" style="--ratio:${ratio.toFixed(3)}" title="${esc(name)}">
          <span class="app-icon" style="background:${avatarColor(name)}">${esc(firstChar(name))}</span>
          <span class="app-name">${esc(name)}</span>
          <span class="val">${esc(downText)}</span>
          <span class="val up">${esc(upText)}</span>
          <i class="bar"></i>
        </div>`;
      })
      .join("");
    list.innerHTML = html;
  }

  function serviceChip() {
    const snapshot = state.snapshot;
    if (isDemo()) return { text: "演示模式", cls: "" };
    const service = (snapshot && snapshot.service) || {};
    if (!service.installed) return { text: "服务未安装", cls: "" };
    if (!service.running) return { text: "服务已停止", cls: "warn" };
    if (!service.etwOk) return { text: "ETW 未运行", cls: "warn" };
    return { text: "服务运行中", cls: "ok" };
  }

  function renderFooter() {
    const snapshot = state.snapshot;
    const info = state.info;
    if (!snapshot || !info) return;
    let text;
    if (snapshot.demo) text = "演示数据";
    else if (snapshot.storeError) text = "历史无法保存";
    else if (snapshot.machineError) text = "无法读取网卡计数";
    else if (state.mode === "live") text = snapshot.appSamplingOk ? "每秒刷新" : "无法读取应用流量";
    else text = "今日 · 每 2 秒刷新，历史每分钟写入";
    $("#footer-status").textContent = text;
    const chip = serviceChip();
    const chipEl = $("#service-chip");
    chipEl.className = `chip ${chip.cls}`;
    chipEl.querySelector("span").textContent = chip.text;
  }

  function renderSettings() {
    const info = state.info;
    const snapshot = state.snapshot;
    if (!info || !snapshot) return;
    const demo = Boolean(info.demo);
    const service = snapshot.service || {};
    const busy = Boolean(info.serviceBusy);

    document.querySelectorAll("#unit-seg button").forEach((button) => {
      button.classList.toggle("active", button.dataset.unit === info.config.speedUnit);
    });

    const autostartSw = $("#autostart-sw");
    const autostartOn = Boolean(info.autostart) && !demo;
    autostartSw.setAttribute("aria-checked", autostartOn ? "true" : "false");
    autostartSw.disabled = demo || busy;
    $("#autostart-hint").textContent = demo
      ? "演示模式不读取或写入系统设置"
      : info.autostart
        ? "登录 Windows 后自动在托盘运行"
        : "登录 Windows 后自动在托盘运行";

    const floatSw = $("#float-sw");
    floatSw.setAttribute("aria-checked", info.config.showFloat ? "true" : "false");
    floatSw.disabled = false;

    let statusText;
    if (demo) {
      statusText = "演示模式：使用假数据，不读取或修改服务状态。";
    } else if (!service.installed) {
      statusText = "服务未安装：应用级实时流量不可用；整机速度与历史仍正常。";
    } else if (service.running && service.etwOk) {
      statusText = "服务运行中，ETW 实时会话正常。";
    } else if (service.running && !service.etwOk) {
      statusText = "服务已运行，但 ETW 实时会话没有启动。";
    } else {
      statusText = `服务已安装，当前状态：${service.state || "未知"}。`;
    }
    $("#service-status-text").textContent = statusText;

    const details = [];
    if (!demo && service.installed) {
      if (service.installedVersion || info.version) {
        details.push(`版本 ${service.installedVersion || info.version}`);
      }
      if (Array.isArray(service.allowedUsers)) {
        details.push(`允许用户 ${service.allowedUsers.length} 个`);
      }
      if (service.running) {
        details.push(`事件丢失 ${service.eventsLost ?? 0}`);
        details.push(`未解析 ${service.unparsed ?? 0}`);
        details.push(`未知进程事件 ${service.unknownPid ?? 0}`);
      }
    }
    if (!demo && service.running && service.etwError) details.push(service.etwError);
    $("#service-detail").textContent = details.join(" · ");

    const install = $("#btn-install");
    const start = $("#btn-start");
    const uninstall = $("#btn-uninstall");
    install.hidden = demo;
    start.hidden = demo || !service.installed || service.running;
    uninstall.hidden = demo || !service.installed;
    install.disabled = busy;
    start.disabled = busy;
    uninstall.disabled = busy;
    install.textContent = service.installed ? "重新安装/更新服务" : "安装服务";
    $("#service-note").textContent = demo
      ? "演示模式不连接、不安装服务。"
      : "点击安装、卸载或启动服务会弹出一次 UAC 管理员确认。";

    const message = $("#service-message");
    if (info.serviceMessage) {
      message.hidden = false;
      message.textContent = info.serviceMessage;
    } else {
      message.hidden = true;
      message.textContent = "";
    }

    $("#version-text").textContent = `SoulTraffic ${info.version}${demo ? " · 演示模式" : ""}`;
  }

  function render() {
    if (!state.snapshot || !state.info) return;
    renderHero();
    renderChart();
    renderTabs();
    renderList();
    renderFooter();
    if (state.settingsOpen) renderSettings();
  }

  // ---------- 设置开合与提示 ----------

  function openSettings() {
    state.settingsOpen = true;
    $("#settings").hidden = false;
    renderSettings();
  }

  function closeSettings() {
    state.settingsOpen = false;
    $("#settings").hidden = true;
  }

  function toast(message) {
    const element = $("#toast");
    element.textContent = String(message);
    element.hidden = false;
    if (state.toastTimer) clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(() => {
      element.hidden = true;
    }, 4200);
  }

  // ---------- 事件 ----------

  function bindEvents() {
    document.querySelectorAll(".tab").forEach((tab) => {
      tab.addEventListener("click", () => {
        const next = tab.dataset.mode === "today" ? "today" : "live";
        if (next === state.mode) return;
        state.mode = next;
        render();
      });
    });

    document.querySelectorAll(".sort-btn").forEach((button) => {
      button.addEventListener("click", () => {
        const next = button.dataset.sort === "up" ? "up" : "down";
        if (next === state.sort) return;
        state.sort = next;
        render();
      });
    });

    $("#btn-settings").addEventListener("click", openSettings);
    $("#btn-hide").addEventListener("click", () => {
      invoke("hide_panel").catch(() => {});
    });
    $("#btn-back").addEventListener("click", closeSettings);
    $("#service-chip").addEventListener("click", openSettings);

    $("#unit-seg").addEventListener("click", (event) => {
      const button = event.target.closest("button[data-unit]");
      if (!button) return;
      invoke("set_unit", { unit: button.dataset.unit }).catch((error) => toast(error));
    });

    $("#autostart-sw").addEventListener("click", () => {
      if (!state.info || isDemo()) return;
      const next = !state.info.autostart;
      invoke("set_autostart", { on: next }).catch((error) => toast(error));
    });

    $("#float-sw").addEventListener("click", () => {
      if (!state.info) return;
      const next = !state.info.config.showFloat;
      invoke("set_show_float", { show: next }).catch((error) => toast(error));
    });

    $("#btn-install").addEventListener("click", () => {
      invoke("service_action", { action: "install" }).catch((error) => toast(error));
    });
    $("#btn-start").addEventListener("click", () => {
      invoke("service_action", { action: "start" }).catch((error) => toast(error));
    });
    $("#btn-uninstall").addEventListener("click", () => {
      invoke("service_action", { action: "uninstall" }).catch((error) => toast(error));
    });
    $("#btn-quit").addEventListener("click", () => {
      invoke("quit").catch(() => {});
    });

    $("#list").addEventListener("click", (event) => {
      if (event.target.closest("[data-open-settings]")) openSettings();
    });

    const dragHeader = $("#drag-header");
    dragHeader.addEventListener("mousedown", (event) => {
      if (event.button !== 0 || event.target.closest("button")) return;
      event.preventDefault();
      invoke("start_drag").catch(() => {});
    });

    document.addEventListener("keydown", (event) => {
      if (event.key !== "Escape") return;
      if (state.settingsOpen) closeSettings();
      else invoke("hide_panel").catch(() => {});
    });
  }

  // ---------- 轮询 ----------

  async function refresh() {
    if (!invoke) {
      $("#footer-status").textContent = "无法连接应用后台";
      return;
    }
    try {
      const next = await invoke("get_state");
      state.info = next.info;
      state.snapshot = next.snapshot;
      state.pollErrorShown = false;
      if (state.info.openSettings && !state.ackingSettings) {
        state.ackingSettings = true;
        openSettings();
        invoke("ack_open_settings")
          .catch(() => {})
          .finally(() => {
            state.ackingSettings = false;
          });
      }
      render();
    } catch (error) {
      if (!state.pollErrorShown) {
        state.pollErrorShown = true;
        toast(`读取状态失败：${error}`);
      }
      const footer = $("#footer-status");
      if (footer) footer.textContent = "无法连接应用后台";
    }
  }

  bindEvents();
  refresh();
  setInterval(refresh, 1000);
})();

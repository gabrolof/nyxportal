const invoke = window.__TAURI__.core.invoke;

const $ = (id) => document.getElementById(id);
let state = null;          // { config, monitors }
let selectedMonitor = null; // device path in custom mode

function basename(p) {
  const parts = p.split(/[\\/]/);
  return parts[parts.length - 1] || p;
}

function sourceLabel(src) {
  if (!src) return "none";
  return src.kind === "url" ? src.path_or_url : basename(src.path_or_url);
}

function setStatus(text, isErr = false) {
  const el = $("status");
  el.textContent = text;
  el.className = isErr ? "err" : "";
}

async function call(cmd, args, okMsg) {
  try {
    const r = await invoke(cmd, args);
    if (okMsg) setStatus(okMsg);
    return r;
  } catch (e) {
    setStatus(String(e), true);
    return null;
  } finally {
    await refresh(false);
  }
}

function renderMonitors() {
  const map = $("monmap");
  map.innerHTML = "";
  const mons = state.monitors;
  if (!mons.length) return;
  const minX = Math.min(...mons.map((m) => m.rect.x));
  const minY = Math.min(...mons.map((m) => m.rect.y));
  const maxX = Math.max(...mons.map((m) => m.rect.x + m.rect.w));
  const maxY = Math.max(...mons.map((m) => m.rect.y + m.rect.h));
  const pad = 10;
  const sw = (map.clientWidth - pad * 2) / (maxX - minX);
  const sh = (map.clientHeight - pad * 2) / (maxY - minY);
  const s = Math.min(sw, sh);
  const ox = pad + (map.clientWidth - pad * 2 - (maxX - minX) * s) / 2;
  const oy = pad + (map.clientHeight - pad * 2 - (maxY - minY) * s) / 2;

  const custom = state.config.mode === "custom";
  map.classList.toggle("selectable", custom);

  mons.forEach((m, i) => {
    const d = document.createElement("div");
    d.className = "mon";
    if (custom && m.id === selectedMonitor) d.classList.add("selected");
    d.style.left = ox + (m.rect.x - minX) * s + "px";
    d.style.top = oy + (m.rect.y - minY) * s + "px";
    d.style.width = m.rect.w * s + "px";
    d.style.height = m.rect.h * s + "px";
    const assigned = custom ? state.config.custom_assignments[m.id] : state.config.source;
    d.innerHTML =
      `<b>${i + 1}${m.is_primary ? "★" : ""}</b>` +
      `<span class="res">${m.rect.w}×${m.rect.h}</span>` +
      (assigned ? `<span class="src">${sourceLabel(assigned)}</span>` : "");
    if (custom) {
      d.addEventListener("click", () => {
        selectedMonitor = selectedMonitor === m.id ? null : m.id;
        renderAll();
      });
    }
    map.appendChild(d);
  });
}

function renderAll() {
  const cfg = state.config;

  document.querySelectorAll("#modeseg button").forEach((b) => {
    b.classList.toggle("on", b.dataset.mode === cfg.mode);
  });

  const custom = cfg.mode === "custom";
  $("target-hint").innerHTML = !custom
    ? cfg.mode === "span"
      ? "Applies as one surface across all displays"
      : "Applies to all displays"
    : selectedMonitor
      ? `Applies to display <b>${state.monitors.findIndex((m) => m.id === selectedMonitor) + 1}</b>`
      : "Click a display on the right, then pick a source";

  $("t-startup").checked = cfg.run_on_startup;
  $("t-min").checked = cfg.start_minimized;
  $("t-pause").checked = cfg.pause_on_fullscreen;
  $("t-fade").checked = cfg.crossfade.enabled;
  $("fade-secs").value = cfg.crossfade.seconds;

  const recent = $("recent");
  recent.innerHTML = "";
  if (!cfg.recent.length) {
    recent.innerHTML = `<li class="empty">nothing yet — browse for a file</li>`;
  }
  cfg.recent.forEach((src) => {
    const li = document.createElement("li");
    const activeGlobal = cfg.source && cfg.source.path_or_url === src.path_or_url;
    if (activeGlobal && !custom) li.classList.add("active");
    li.innerHTML = `<span class="kind">${src.kind}</span><span>${sourceLabel(src)}</span>`;
    li.title = src.path_or_url;
    li.addEventListener("click", () => applySource(src.path_or_url));
    recent.appendChild(li);
  });

  const chip = $("chip");
  const live =
    (custom && Object.keys(cfg.custom_assignments).length) || (!custom && cfg.source);
  chip.textContent = live ? "live" : "idle";
  chip.classList.toggle("live", !!live);

  renderMonitors();
}

async function refresh(rerender = true) {
  state = await invoke("get_state");
  if (rerender) renderAll();
  else renderAll(); // cheap enough; always rerender
}

async function applySource(pathOrUrl) {
  if (!pathOrUrl) return;
  const custom = state.config.mode === "custom";
  if (custom && !selectedMonitor) {
    setStatus("select a display first (custom mode)", true);
    return;
  }
  await call(
    "apply_source",
    { pathOrUrl, monitorId: custom ? selectedMonitor : null },
    `applied ${basename(pathOrUrl)}`
  );
}

$("browse").addEventListener("click", async () => {
  const picked = await invoke("pick_file");
  if (picked) await applySource(picked);
});

$("seturl").addEventListener("click", () => applySource($("url").value.trim()));
$("url").addEventListener("keydown", (e) => {
  if (e.key === "Enter") applySource($("url").value.trim());
});

document.querySelectorAll("#modeseg button").forEach((b) => {
  b.addEventListener("click", () =>
    call("set_mode", { mode: b.dataset.mode }, `mode: ${b.dataset.mode}`)
  );
});

for (const id of ["t-startup", "t-min", "t-pause"]) {
  $(id).addEventListener("change", () =>
    call(
      "set_toggles",
      {
        runOnStartup: $("t-startup").checked,
        startMinimized: $("t-min").checked,
        pauseOnFullscreen: $("t-pause").checked,
      },
      "saved"
    )
  );
}

const fadeChanged = () =>
  call(
    "set_crossfade",
    { enabled: $("t-fade").checked, seconds: parseFloat($("fade-secs").value) || 2 },
    "crossfade updated"
  );
$("t-fade").addEventListener("change", fadeChanged);
$("fade-secs").addEventListener("change", fadeChanged);

window.addEventListener("resize", () => state && renderMonitors());

refresh().then(() => setStatus("ready"));

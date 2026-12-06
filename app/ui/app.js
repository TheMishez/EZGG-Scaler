// EZGG Scaler UI
const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);

let config = { default: {}, profiles: {} };
let windows = [];
let selected = null; // { hwnd, title, exe }
let running = false;

const TOGGLES = [
  "clip_cursor", "adjust_cursor_speed", "hide_cursor", "scale_cursor",
  "draw_fps", "hide_when_unfocused", "fg_performance", "hdr", "vrr",
];
const SELECTS = ["scaler", "scale_mode", "fit", "sync_mode", "frame_gen", "capture_api"];
const CROP = ["left", "top", "right", "bottom"];

const SCALER_HINTS = {
  off: "No upscaling: the game is shown at its real size in the middle of the screen.",
  fsr1: "AMD FidelityFX Super Resolution 1. Best all-round choice for 3D games.",
  lanczos: "Very sharp, with anti-ringing. Great for 2D games and text-heavy UI.",
  bicubic: "Smooth and clean, softer than Lanczos.",
  bilinear: "Soft and cheap. Mostly useful as a baseline.",
  sharp_bilinear: "Crisp pixel art at any size, without uneven pixel widths.",
  integer: "Perfect pixel art using whole-number scale factors only.",
  nearest: "Blocky pixels at any size.",
  nis: "NVIDIA Image Scaling: edge-adaptive upscale with its own sharpening (uses the Sharpness slider).",
  anime4k: "Neural-network upscaler made for anime and cel-shaded art. Heavier on the GPU.",
  xbr: "Smooths jagged pixel-art edges while keeping them sharp.",
};

const FG_HINTS = {
  off: "",
  x2: "Doubles your frame rate. Adds about one game frame of latency.",
  x3: "Triples your frame rate. Adds about one game frame of latency.",
  x4: "Quadruples your frame rate. Adds about one game frame of latency.",
  adaptive: "Generates as many frames as needed to reach the target. Adds about one game frame of latency.",
};

const STATE_TEXT = {
  idle: "Idle",
  waiting: "Starting…",
  scaling: "Scaling",
  paused: "Paused (game not focused)",
  no_frames: "No picture from the game",
  error: "Error",
};

// ---------- settings form ----------
function settingsFor(exe) {
  const p = exe && config.profiles[exe.toLowerCase()];
  return structuredClone(p || config.default);
}

function fillForm(s) {
  SELECTS.forEach((k) => ($(k).value = s[k]));
  TOGGLES.forEach((k) => ($(k).checked = !!s[k]));
  CROP.forEach((k) => ($("crop_" + k).value = (s.crop && s.crop[k]) || 0));
  $("custom_factor").value = s.custom_factor;
  $("fg_target_fps").value = s.fg_target_fps;
  $("queue_target").value = s.queue_target;
  $("max_frame_latency").value = s.max_frame_latency;
  $("delay_secs").value = s.delay_secs;
  $("sharpness").value = Math.round(s.sharpness * 100);
  $("gpu").value = String(s.gpu);
  $("output_display").value = String(s.output_display);
  updateDynamic(s);
}

function updateDynamic(s) {
  $("sharpVal").textContent = s.sharpness > 0 ? `${Math.round(s.sharpness * 100)}%` : "off";
  $("scalerHint").textContent = SCALER_HINTS[s.scaler] || "";
  const custom = s.scale_mode === "custom";
  $("fitRow").style.display = custom || s.scaler === "integer" || s.scaler === "off" ? "none" : "";
  $("factorRow").style.display = custom && s.scaler !== "off" ? "" : "none";
  $("fgTargetRow").style.display = s.frame_gen === "adaptive" ? "" : "none";
  $("fgPerfRow").style.display = s.frame_gen === "off" ? "none" : "";
  $("fgHint").textContent = FG_HINTS[s.frame_gen] || "";
  $("captureHint").textContent = s.capture_api === "dxgi"
    ? "Captures the whole monitor. The overlay hides itself from screen recorders in this mode."
    : "Captures only the game window. Works with every setup.";
}

const num = (id, min, max, fallback) => {
  const v = Number($(id).value);
  return Number.isFinite(v) ? Math.min(max, Math.max(min, v)) : fallback;
};

function readForm() {
  const s = {};
  SELECTS.forEach((k) => (s[k] = $(k).value));
  TOGGLES.forEach((k) => (s[k] = $(k).checked));
  s.crop = {};
  CROP.forEach((k) => (s.crop[k] = Math.floor(num("crop_" + k, 0, 4000, 0))));
  s.custom_factor = num("custom_factor", 0.25, 10, 2);
  s.fg_target_fps = Math.floor(num("fg_target_fps", 0, 1000, 0));
  s.queue_target = Math.floor(num("queue_target", 1, 3, 1));
  s.max_frame_latency = Math.floor(num("max_frame_latency", 1, 16, 1));
  s.delay_secs = Math.floor(num("delay_secs", 0, 30, 0));
  s.sharpness = Number($("sharpness").value) / 100;
  s.gpu = Number($("gpu").value);
  s.output_display = Number($("output_display").value);
  return s;
}

function onFormChange() {
  const s = readForm();
  updateDynamic(s);
  if (running) invoke("apply_live", { settings: s });
}

function updateProfileBadge() {
  const badge = $("profileBadge");
  const exe = selected?.exe;
  const has = exe && config.profiles[exe];
  badge.textContent = has ? `Profile: ${exe}` : "Default settings";
  badge.classList.toggle("active", !!has);
  $("saveProfileBtn").disabled = !exe;
  $("saveProfileBtn").textContent = exe ? `Save for ${exe}` : "Save for this game";
}

// ---------- hardware lists ----------
function escapeHtml(t) {
  return String(t).replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

async function loadHardware() {
  const [gpus, displays] = await Promise.all([invoke("list_gpus"), invoke("list_displays")]);
  $("gpu").innerHTML = `<option value="-1">Auto</option>` +
    gpus.map((g) => `<option value="${g.index}">${escapeHtml(g.name)}</option>`).join("");
  $("output_display").innerHTML = `<option value="-1">Auto (game's display)</option>` +
    displays.map((d) =>
      `<option value="${d.index}">${escapeHtml(d.name)} – ${d.width}×${d.height}${d.primary ? " (main)" : ""}</option>`
    ).join("");
}

// ---------- windows ----------
async function loadWindows() {
  windows = await invoke("list_windows");
  renderWindows();
}

function renderWindows() {
  const q = $("search").value.trim().toLowerCase();
  const list = $("windowList");
  list.innerHTML = "";
  const shown = windows.filter((w) =>
    !q || w.title.toLowerCase().includes(q) || w.exe.includes(q));
  if (!shown.length) {
    list.innerHTML = `<li class="empty">No windows found. Start your game in windowed mode, then refresh.</li>`;
    return;
  }
  for (const w of shown) {
    const li = document.createElement("li");
    if (selected && selected.hwnd === w.hwnd) li.classList.add("selected");
    const title = document.createElement("span");
    title.className = "title";
    title.textContent = w.title;
    const exe = document.createElement("span");
    exe.className = "exe" + (config.profiles[w.exe] ? " has-profile" : "");
    exe.textContent = w.exe || "";
    li.append(title, exe);
    li.onclick = () => selectWindow(w);
    list.append(li);
  }
}

function selectWindow(w) {
  selected = w;
  fillForm(settingsFor(w.exe));
  updateProfileBadge();
  renderWindows();
  $("scaleBtn").disabled = false;
}

// ---------- profiles ----------
function renderProfiles() {
  const list = $("profileList");
  list.innerHTML = "";
  const names = Object.keys(config.profiles);
  if (!names.length) {
    list.innerHTML = `<li class="muted">No game profiles yet. Pick a game and save its settings.</li>`;
    return;
  }
  for (const exe of names) {
    const li = document.createElement("li");
    const name = document.createElement("span");
    name.textContent = exe;
    const del = document.createElement("button");
    del.className = "del";
    del.textContent = "Delete";
    del.onclick = async () => {
      await invoke("delete_profile", { exe });
      await reloadConfig();
      toast(`Deleted profile for ${exe}`);
    };
    li.append(name, del);
    list.append(li);
  }
}

async function reloadConfig() {
  config = await invoke("get_config");
  renderProfiles();
  renderWindows();
  updateProfileBadge();
}

let toastTimer;
function toast(msg) {
  const t = $("toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 2200);
}

// ---------- status ----------
async function pollStatus() {
  try {
    const st = await invoke("get_status");
    running = st.running;
    const s = st.stats;
    const state = running ? s.state : s.state === "error" ? "error" : "idle";
    $("stateDot").className = "dot " + state;
    $("stateText").textContent =
      STATE_TEXT[state] + (running && s.game_title ? ` — ${s.game_title}` : "");
    $("capFps").textContent = running && s.capture_fps ? s.capture_fps.toFixed(0) : "–";
    $("outFps").textContent = running && s.present_fps ? s.present_fps.toFixed(0) : "–";
    $("srcRes").textContent = running && s.src_width ? `${s.src_width}×${s.src_height}` : "–";
    $("dstRes").textContent = running && s.dst_width ? `${s.dst_width}×${s.dst_height}` : "–";
    $("gpuLine").textContent = running && s.gpu_name
      ? `Running on ${s.gpu_name} · ${s.capture_api || "WGC"}${s.hdr_active ? " · HDR" : ""}`
      : "";

    const err = $("errorBox");
    err.hidden = !(state === "error" && s.last_error);
    err.textContent = s.last_error || "";
    const tip = $("tipBox");
    if (running && state === "no_frames") {
      tip.innerHTML = "The game isn't sending any frames, so the overlay is staying hidden. " +
        "Set the game's display mode to <b>Windowed</b> (exclusive Fullscreen can't be captured), then scale again.";
      tip.hidden = false;
    } else if (running && s.src_width && s.dst_width &&
      s.src_width >= s.dst_width && s.src_height >= s.dst_height) {
      tip.innerHTML = "Your game is already at full screen resolution, so there's nothing to upscale. " +
        "In the game, pick <b>Windowed</b> (not Fullscreen Windowed) at a lower resolution like 1280×720, then scale again.";
      tip.hidden = false;
    } else {
      tip.hidden = true;
    }

    const btn = $("scaleBtn");
    btn.textContent = running ? "Stop" : "Scale";
    btn.classList.toggle("stop", running);
    btn.disabled = !running && !selected;

    $("hotkeyHint").classList.toggle("bad", !st.hotkey_ok);
    if (!st.hotkey_ok) $("hotkeyHint").textContent = "Hotkey Ctrl+Alt+S is used by another app";
  } catch (e) {
    console.error(e);
  }
}

// ---------- wire up ----------
$("refreshBtn").onclick = loadWindows;
$("search").oninput = renderWindows;
document.querySelectorAll(".settings select, .settings input").forEach((el) => {
  el.addEventListener(el.type === "range" ? "input" : "change", onFormChange);
});

$("scaleBtn").onclick = async () => {
  if (running) {
    await invoke("stop_scaling");
  } else if (selected) {
    await invoke("start_scaling", { hwnd: selected.hwnd, settings: readForm() });
  }
  pollStatus();
};

$("saveDefaultBtn").onclick = async () => {
  await invoke("save_settings", { exe: null, settings: readForm() });
  await reloadConfig();
  toast("Saved as default");
};

$("saveProfileBtn").onclick = async () => {
  if (!selected?.exe) return;
  await invoke("save_settings", { exe: selected.exe, settings: readForm() });
  await reloadConfig();
  toast(`Saved profile for ${selected.exe}`);
};

(async function init() {
  await loadHardware();
  await reloadConfig();
  fillForm(settingsFor(null));
  await loadWindows();
  pollStatus();
  setInterval(pollStatus, 500);
  setInterval(() => { if (!running) loadWindows(); }, 5000);
})();

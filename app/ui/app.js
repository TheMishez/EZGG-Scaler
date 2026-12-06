// EZGG Scaler UI
const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);

let config = { default: {}, profiles: {} };
let windows = [];
let selected = null;      // { hwnd, title, exe }
let current = null;       // settings currently shown in the form
let running = false;

const TOGGLES = ["capture_cursor", "clip_cursor", "hide_when_unfocused", "vsync"];
const STATE_TEXT = {
  idle: "Idle",
  waiting: "Starting…",
  scaling: "Scaling",
  paused: "Paused (game not focused)",
  error: "Error",
};

// ---------- settings form ----------
function settingsFor(exe) {
  const p = exe && config.profiles[exe.toLowerCase()];
  return structuredClone(p || config.default);
}

function fillForm(s) {
  current = s;
  $("scaler").value = s.scaler;
  document.querySelectorAll("#fit button").forEach((b) =>
    b.classList.toggle("on", b.dataset.value === s.fit));
  $("fit").style.opacity = s.scaler === "integer" ? 0.45 : 1;
  $("sharpness").value = Math.round(s.sharpness * 100);
  $("sharpVal").textContent = s.sharpness > 0 ? `${Math.round(s.sharpness * 100)}%` : "off";
  TOGGLES.forEach((k) => ($(k).checked = !!s[k]));
  $("delay_secs").value = s.delay_secs;
}

function readForm() {
  const fitBtn = document.querySelector("#fit button.on");
  return {
    scaler: $("scaler").value,
    fit: fitBtn ? fitBtn.dataset.value : "aspect_ratio",
    sharpness: Number($("sharpness").value) / 100,
    capture_cursor: $("capture_cursor").checked,
    clip_cursor: $("clip_cursor").checked,
    hide_when_unfocused: $("hide_when_unfocused").checked,
    vsync: $("vsync").checked,
    delay_secs: Math.max(0, Math.min(30, Number($("delay_secs").value) || 0)),
  };
}

function onFormChange() {
  fillForm(readForm());
  if (running) invoke("apply_live", { settings: current });
}

function updateProfileBadge() {
  const badge = $("profileBadge");
  const exe = selected?.exe;
  if (exe && config.profiles[exe]) {
    badge.textContent = `Profile: ${exe}`;
    badge.classList.add("active");
  } else {
    badge.textContent = "Default settings";
    badge.classList.remove("active");
  }
  $("saveProfileBtn").disabled = !exe;
  $("saveProfileBtn").textContent = exe ? `Save for ${exe}` : "Save for this game";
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
    name.textContent = `${exe} — ${config.profiles[exe].scaler.replace("_", " ")}`;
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
    const state = running ? s.state : (s.state === "error" ? "error" : "idle");
    $("stateDot").className = "dot " + state;
    $("stateText").textContent =
      STATE_TEXT[state] + (running && s.game_title ? ` — ${s.game_title}` : "");
    $("capFps").textContent = running && s.capture_fps ? s.capture_fps.toFixed(0) : "–";
    $("outFps").textContent = running && s.present_fps ? s.present_fps.toFixed(0) : "–";
    $("srcRes").textContent = running && s.src_width ? `${s.src_width}×${s.src_height}` : "–";
    $("dstRes").textContent = running && s.dst_width ? `${s.dst_width}×${s.dst_height}` : "–";
    const err = $("errorBox");
    err.hidden = !(state === "error" && s.last_error);
    err.textContent = s.last_error || "";
    $("tipBox").hidden = !(running && s.src_width && s.src_width >= s.dst_width && s.src_height >= s.dst_height);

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
$("scaler").onchange = onFormChange;
$("sharpness").oninput = onFormChange;
$("delay_secs").onchange = onFormChange;
TOGGLES.forEach((k) => ($(k).onchange = onFormChange));
document.querySelectorAll("#fit button").forEach((b) => {
  b.onclick = () => {
    document.querySelectorAll("#fit button").forEach((x) => x.classList.toggle("on", x === b));
    onFormChange();
  };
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
  await reloadConfig();
  fillForm(settingsFor(null));
  await loadWindows();
  pollStatus();
  setInterval(pollStatus, 500);
  setInterval(() => { if (!running) loadWindows(); }, 5000);
})();

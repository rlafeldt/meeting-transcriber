const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const el = (id) => document.getElementById(id);
const transcript = el("transcript");
const lines = el("lines");
const toggle = el("toggle");
const copy = el("copy");
const COPIED_FOR_MS = 1500;
const rows = new Map();
let copiedTimer = null;
let ticker = null;
let summary = null;
let following = true;
let idleHint = "";
let modelLoaded = null;
let unnamed = [];

const clock = (seconds) => {
  const total = Math.max(0, Math.floor(seconds));
  const h = Math.floor(total / 3600);
  const m = String(Math.floor(total / 60) % 60).padStart(2, "0");
  const s = String(total % 60).padStart(2, "0");
  return h > 0 ? `${h}:${m}:${s}` : `${m}:${s}`;
};

const KEY_SYMBOLS = { ctrl: "⌃", control: "⌃", alt: "⌥", option: "⌥", shift: "⇧", cmd: "⌘", command: "⌘", super: "⌘" };
const keys = (shortcut) => shortcut.split("+").map((key) => KEY_SYMBOLS[key.toLowerCase()] ?? key.toUpperCase()).join("");

function setState(state) {
  document.body.dataset.state = state;
  toggle.disabled = state === "saving";
  toggle.setAttribute("aria-label", state === "recording" ? "Stop recording" : "Start recording");
  toggle.title = state === "recording" ? "Stop" : "Record";
  showUnnamed();
  describe();
}

const recordedAudio = () => summary?.audio.length > 0;

function describe() {
  const state = document.body.dataset.state;
  const heard = lines.childElementCount > 0;
  const model = { null: "loading", true: "ready", false: "missing" }[modelLoaded];
  el("status").textContent = {
    idle: { loading: "Loading speech model", ready: "", missing: "No speech model" }[model],
    recording: { loading: "Loading speech model", ready: "Recording", missing: "Recording audio only" }[model],
    saving: "Saving",
    saved: summary?.transcript ? "Saved" : recordedAudio() ? "Audio saved" : "Nothing recorded",
  }[state];
  copy.hidden = !["recording", "saved"].includes(state) || !lines.querySelector(".line:not(.partial)");
  el("hint").hidden = heard;
  el("hint").textContent = {
    idle: idleHint,
    recording: {
      loading: "Recording. Text appears once the speech model has loaded.",
      ready: "Listening. Text appears as people speak.",
      missing: "Recording audio only. The speech model did not load, so no text will appear.",
    }[model],
    saving: "Finishing the transcript.",
    saved: !recordedAudio()
      ? "No sound reached the app."
      : model === "missing"
        ? "The speech model did not load, so there is no transcript. The audio was kept."
        : "No speech was heard, so there is no transcript. The audio was kept.",
  }[state];
}

function problem(message) {
  const p = document.createElement("p");
  p.textContent = message;
  el("problem-list").append(p);
  el("problems").hidden = false;
}

function clearProblems() {
  el("problem-list").replaceChildren();
  el("problems").hidden = true;
}

function runClock(elapsed) {
  const startedAt = Date.now() - elapsed * 1000;
  const tick = () => (el("timer").textContent = clock((Date.now() - startedAt) / 1000));
  clearInterval(ticker);
  ticker = setInterval(tick, 250);
  tick();
}

function groupWithPrevious(row) {
  if (!row) return;
  row.classList.toggle("continued", row.previousElementSibling?.dataset.speaker === row.dataset.speaker);
}

function removeLine(id) {
  const row = rows.get(id);
  if (!row) return;
  const next = row.nextElementSibling;
  row.remove();
  rows.delete(id);
  groupWithPrevious(next);
}

function createLine(id, start) {
  const row = document.createElement("div");
  row.className = "line";
  row.innerHTML = '<button class="speaker" title="Rename"></button><time></time><p></p>';
  row.querySelector(".speaker").addEventListener("click", () => editName(row));
  row.dataset.start = start;
  row.dataset.line = id;
  rows.set(id, row);
  let next = null;
  for (let other = lines.lastElementChild; other && Number(other.dataset.start) > start; other = other.previousElementSibling) next = other;
  lines.insertBefore(row, next);
  return row;
}

function showLine({ id, track, speaker, start_s, text, partial }) {
  if (!text) {
    removeLine(id);
    describe();
    return;
  }
  if (rows.has(id) && Number(rows.get(id).dataset.start) !== start_s) removeLine(id);
  const row = rows.get(id) ?? createLine(id, start_s);
  row.classList.toggle("me", track === "mic");
  row.classList.toggle("them", track !== "mic");
  row.classList.toggle("partial", partial);
  row.toggleAttribute("aria-hidden", partial);
  row.querySelector("time").textContent = clock(start_s);
  row.querySelector("p").textContent = text;
  setSpeaker(row, speaker);
  describe();
  if (following && !document.querySelector(".name-field")) transcript.scrollTop = transcript.scrollHeight;
}

function setSpeaker(row, speaker) {
  row.dataset.speaker = speaker;
  row.querySelector(".speaker").textContent = speaker;
  row.querySelector(".speaker").setAttribute("aria-label", `Rename ${speaker}`);
  groupWithPrevious(row);
  groupWithPrevious(row.nextElementSibling);
}

function showSpeakers({ relabels, unnamed: names }) {
  for (const { id, speaker } of relabels) {
    if (rows.has(id)) setSpeaker(rows.get(id), speaker);
  }
  unnamed = names;
  showUnnamed();
}

function showUnnamed() {
  el("naming").hidden = document.body.dataset.state !== "saved" || unnamed.length === 0;
  el("unnamed").replaceChildren(
    ...unnamed.map((name) => {
      const button = document.createElement("button");
      button.className = "text-button";
      button.textContent = name;
      button.addEventListener("click", () => editName(clearestRow(name)));
      return button;
    }),
  );
}

function clearestRow(name) {
  const said = (row) => row.querySelector("p").textContent.length;
  const theirs = [...lines.children].filter((row) => row.dataset.speaker === name);
  return theirs.reduce((best, row) => (said(row) > said(best) ? row : best), theirs[0]);
}

async function editName(row) {
  if (!row || row.classList.contains("partial") || row.querySelector(".name-field")) return;
  if (document.body.dataset.state === "saving") return;
  const names = await invoke("known_names");
  el("known-names").replaceChildren(...names.map((name) => new Option(name, name)));
  const from = row.dataset.speaker;
  const field = document.createElement("input");
  field.className = "name-field";
  field.setAttribute("list", "known-names");
  field.setAttribute("aria-label", `Name for ${from}`);
  field.placeholder = from;
  field.value = unnamed.includes(from) ? "" : from;
  field.spellcheck = false;
  row.classList.add("naming-row");
  row.prepend(field);
  row.scrollIntoView({ block: "center" });
  field.focus({ preventScroll: true });
  field.select();

  let open = true;
  const close = async (save, byKeyboard) => {
    if (!open) return;
    open = false;
    const to = field.value.trim();
    field.remove();
    row.classList.remove("naming-row");
    if (byKeyboard) {
      const name = row.querySelector(".speaker");
      (name.offsetParent ? name : transcript).focus({ preventScroll: true });
    }
    if (!save || !to || (to === from && !byKeyboard)) return;
    try {
      await invoke("rename_speaker", { line: row.dataset.line, to });
    } catch (error) {
      problem(String(error));
    }
  };
  field.addEventListener("blur", () => close(true, false));
  field.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== "Escape") return;
    event.preventDefault();
    close(event.key === "Enter", true);
  });
}

function showLevel({ track, level }) {
  const decibels = 20 * Math.log10(Math.max(level, 1e-5));
  const share = Math.min(1, Math.max(0.04, (decibels + 60) / 50));
  el(`level-${track}`).style.transform = `scaleX(${share})`;
}

async function copyTranscript() {
  try {
    const text = await invoke("transcript_text");
    if (!text) return;
    await navigator.clipboard.writeText(text);
    copy.textContent = "Copied";
    clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => (copy.textContent = "Copy transcript"), COPIED_FOR_MS);
  } catch (error) {
    problem(`The transcript was not copied: ${error}`);
  }
}

async function start() {
  toggle.disabled = true;
  try {
    await invoke("start");
  } catch (error) {
    problem(`Recording did not start: ${error}`);
  }
  toggle.disabled = document.body.dataset.state === "saving";
}

async function stop() {
  const wasFollowing = following;
  setState("saving");
  clearInterval(ticker);
  try {
    summary = await invoke("stop");
    [...rows].filter(([, row]) => row.classList.contains("partial")).forEach(([id]) => removeLine(id));
    unnamed = summary?.unnamed ?? [];
    if (summary) el("timer").textContent = clock(summary.duration_s);
    el("open-transcript").hidden = !summary?.transcript;
    el("show-files").hidden = !summary?.transcript && !recordedAudio();
    setState(summary ? "saved" : "idle");
    if (wasFollowing) transcript.scrollTop = transcript.scrollHeight;
  } catch (error) {
    problem(`The transcript was not saved: ${error}`);
    setState("idle");
  }
}

toggle.addEventListener("click", () => (document.body.dataset.state === "recording" ? stop() : start()));
copy.addEventListener("click", copyTranscript);
el("dismiss").addEventListener("click", clearProblems);
el("open-transcript").addEventListener("click", () => invoke("open_last_call", { reveal: false }));
el("show-files").addEventListener("click", () => invoke("open_last_call", { reveal: true }));
el("latest").addEventListener("click", () => transcript.scrollTo({ top: transcript.scrollHeight }));

new IntersectionObserver(
  ([end]) => {
    following = end.isIntersecting;
    el("latest").hidden = following;
  },
  { root: transcript, rootMargin: "0px 0px 60px 0px" },
).observe(el("end"));

listen("started", () => {
  rows.clear();
  lines.replaceChildren();
  clearProblems();
  summary = null;
  unnamed = [];
  runClock(0);
  setState("recording");
});
listen("model-loaded", ({ payload }) => {
  modelLoaded = payload;
  describe();
});
listen("problem", ({ payload }) => problem(payload));
listen("session", ({ payload }) => {
  if (payload.type === "line") showLine(payload);
  else if (payload.type === "speakers") showSpeakers(payload);
  else if (payload.type === "level") showLevel(payload);
  else if (payload.type === "notice") problem(payload.message);
});

(async () => {
  const now = await invoke("snapshot");
  modelLoaded ??= now.model_loaded;
  idleHint = `Press ${keys(now.shortcut)} in any app to start recording.`;
  el("me-label").textContent = now.my_name;
  now.problems.forEach(problem);
  if (now.recording) {
    runClock(now.elapsed_s);
    setState("recording");
    now.lines.forEach((line) => showLine({ ...line, partial: false }));
  } else if (document.body.dataset.state === "idle") {
    setState("idle");
  }
})();

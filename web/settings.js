"use strict";

window.a16tSettings = (() => {
  const get = id => document.getElementById("settings-" + id);
  const view = get("view");
  const enabled = get("transcription");
  const key = get("api-key");
  const folder = get("directory");
  const limit = get("retention");
  const form = get("form");
  let current = null;
  let editingKey = false;
  let saving = false;
  let visit = 0;
  let refreshTimer;

  function size(bytes) {
    const units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let unit = 0;
    while (bytes >= 1024 && unit < units.length - 1) {
      bytes /= 1024;
      unit++;
    }
    return bytes.toLocaleString(undefined, {maximumFractionDigits: unit ? 1 : 0}) + " " + units[unit];
  }

  function feedback(message, error = false) {
    get("feedback").textContent = message;
    get("feedback").dataset.error = String(error);
  }

  function usage(data) {
    get("count").textContent = data.recording_count.toLocaleString();
    get("bytes").textContent = size(data.recording_bytes);
    const budget = data.retention_mib * 1048576;
    const meter = get("meter");
    meter.hidden = !budget;
    const percentage = budget ? Math.round(data.recording_bytes / budget * 100) : 0;
    meter.value = Math.min(100, percentage);
    get("usage-limit").textContent = budget ? percentage + "% of " + size(budget) + " limit" : "Audio retention set to zero";
  }

  function changes() {
    const result = {};
    if (key.value.trim()) result.openai_api_key = key.value.trim();
    const switchProvider = enabled.checked && result.openai_api_key && current.transcription_provider === "local";
    if (enabled.checked !== current.transcription_enabled || switchProvider) {
      result.transcription_enabled = enabled.checked;
    }
    if (folder.value.trim() !== current.recording_directory) result.recording_directory = folder.value.trim();
    if (limit.valueAsNumber !== current.retention_mib) result.retention_mib = limit.valueAsNumber;
    return result;
  }

  function update() {
    if (!current) return;
    const editable = current.settings_editable;
    const configured = current.openai_key_configured;
    const local = current.transcription_enable_provider === "local" || current.transcription_provider === "local";
    get("switch-state").textContent = enabled.checked ? "On" : "Off";
    get("provider-note").textContent = local && !key.value.trim()
      ? "Transcribe finished clips with the receiver’s local Whisper model."
      : "Send finished clips to OpenAI for transcription. OpenAI usage charges apply.";
    get("saved-key").hidden = !configured || editingKey;
    key.hidden = !editable || (configured && !editingKey);
    key.disabled = key.hidden;
    key.required = enabled.checked && !configured && !local && editable;
    get("replace-key").hidden = !editable;
    get("key-note").textContent = !editable && !configured ? "No key configured." : "";
    const dirty = Object.keys(changes()).length > 0;
    get("save").disabled = !dirty || saving;
    get("reset").hidden = (!dirty && !editingKey) || saving;
    get("form").querySelector(".settings-actions").hidden = !editable;
  }

  function fill(data) {
    current = data;
    enabled.checked = data.transcription_enabled;
    folder.value = data.recording_directory;
    limit.value = data.retention_mib;
    key.value = "";
    editingKey = false;
    get("fields").disabled = !data.settings_editable;
    get("access").hidden = data.settings_editable;
    const editor = get("editor-link");
    const url = view.dataset.editorUrl;
    editor.hidden = !url;
    if (url) editor.href = url;
    get("access-note").textContent = url
      ? "Viewing receiver settings over the LAN. Use the SSH connection to make changes."
      : "Settings are read-only at this address. Open the receiver’s local dashboard to make changes.";
    usage(data);
    update();
  }

  async function request(options = {}) {
    const response = await fetch("api/settings", {cache: "no-store", signal: AbortSignal.timeout(12000), ...options});
    if (!response.ok) {
      const error = await response.json().catch(() => null);
      throw Error(error?.error || "Settings request failed (HTTP " + response.status + ").");
    }
    return response.json();
  }

  async function refreshUsage(id) {
    if (visit !== id || saving || document.hidden) return;
    try {
      const data = await request();
      if (visit !== id || saving || !current) return;
      current.recording_bytes = data.recording_bytes;
      current.recording_count = data.recording_count;
      usage(data);
    } catch {
      // Keep the last successful usage figures while the receiver reconnects.
    }
  }

  async function show() {
    const id = ++visit;
    clearInterval(refreshTimer);
    current = null;
    key.value = "";
    get("fields").disabled = true;
    get("retry").hidden = true;
    feedback("Loading settings…");
    try {
      const data = await request();
      if (visit !== id) return;
      fill(data);
      feedback("");
      refreshTimer = setInterval(() => refreshUsage(id), 30000);
    } catch (error) {
      if (visit !== id) return;
      feedback("Could not load receiver settings. " + error.message, true);
      get("retry").hidden = false;
    }
  }

  function hide() {
    ++visit;
    clearInterval(refreshTimer);
    key.value = "";
    current = null;
    saving = false;
  }

  get("replace-key").addEventListener("click", () => {
    editingKey = true;
    update();
    key.focus();
  });
  get("reset").addEventListener("click", () => {
    fill(current);
    feedback("");
    enabled.focus();
  });
  get("retry").addEventListener("click", show);
  form.addEventListener("input", () => { feedback(""); update(); });
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!current?.settings_editable || saving || !form.reportValidity()) return;
    const body = changes();
    if (!Object.keys(body).length) return;
    if (body.retention_mib < current.retention_mib && body.retention_mib * 1048576 < current.recording_bytes) {
      const remove = size(current.recording_bytes - body.retention_mib * 1048576);
      if (!window.confirm("This limit will permanently remove at least " + remove + " of the oldest audio. Save this limit?")) return;
    }
    const id = visit;
    saving = true;
    get("fields").disabled = true;
    feedback("Saving settings…");
    try {
      const data = await request({
        method: "PUT", headers: {"Content-Type": "application/json"}, body: JSON.stringify(body)
      });
      if (visit !== id) return;
      fill(data);
      feedback("Settings saved.");
    } catch (error) {
      if (visit !== id) return;
      feedback("Could not save settings. " + error.message, true);
    } finally {
      if (visit === id) {
        saving = false;
        get("fields").disabled = !current.settings_editable;
        update();
      }
    }
  });

  return {show, hide};
})();

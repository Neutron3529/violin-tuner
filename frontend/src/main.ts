import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// 与后端 serde 序列化（snake_case）对应的 payload 类型，契约见 DESIGN.md §4、§6。

interface PeakInfo {
  frequency_hz: number;
  power_db: number;
}

interface NoteInfo {
  name: string;
  midi: number;
  cents: number;
  target_frequency_hz: number;
}

interface TunerReading {
  peak: PeakInfo;
  note: NoteInfo | null;
  rms_db: number;
  timestamp_ms: number;
}

interface InputDeviceInfo {
  id: string;
  name: string;
  is_default: boolean;
}

interface Settings {
  reference_a4_hz: number;
  decay_db_per_sec: number;
  sample_rate: number;
  frame_size: number;
  capturing: boolean;
}

const A4_MIN = 415.0;
const A4_MAX = 466.0;
const DECAY_MIN = 0.0;
const DECAY_MAX = 100.0;
/** peak 功率低于此值视为静音，频率 / 音名显示占位。 */
const SILENT_POWER_DB = -60.0;

function byId<T extends HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) {
    throw new Error(`找不到元素 #${id}`);
  }
  return el as T;
}

const frequencyEl = byId<HTMLSpanElement>("frequency");
const noteNameEl = byId<HTMLSpanElement>("note-name");
const centsValueEl = byId<HTMLSpanElement>("cents-value");
const needleEl = byId<HTMLDivElement>("needle");
const peakDbEl = byId<HTMLSpanElement>("peak-db");
const rmsDbEl = byId<HTMLSpanElement>("rms-db");
const deviceSelect = byId<HTMLSelectElement>("device-select");
const startBtn = byId<HTMLButtonElement>("start-btn");
const stopBtn = byId<HTMLButtonElement>("stop-btn");
const a4Input = byId<HTMLInputElement>("a4-input");
const decayInput = byId<HTMLInputElement>("decay-input");
const statusEl = byId<HTMLParagraphElement>("status");
const errorBanner = byId<HTMLDivElement>("error-banner");
const errorText = byId<HTMLSpanElement>("error-text");

let lastA4 = 440.0;
let lastDecay = 10.0;
let submitting = false;

function setStatus(message: string): void {
  statusEl.textContent = message;
}

function showError(message: string): void {
  errorText.textContent = message;
  errorBanner.hidden = false;
}

function hideError(): void {
  errorBanner.hidden = true;
}

function setCapturingUI(isCapturing: boolean): void {
  startBtn.disabled = isCapturing;
  stopBtn.disabled = !isCapturing;
}

function errorMessage(err: unknown): string {
  if (typeof err === "string") {
    return err;
  }
  if (err instanceof Error) {
    return err.message;
  }
  return String(err);
}

function formatDb(value: number): string {
  if (!Number.isFinite(value) || value <= -119.5) {
    return "-- dB";
  }
  return `${value.toFixed(1)} dB`;
}

function handleReading(reading: TunerReading): void {
  peakDbEl.textContent = formatDb(reading.peak.power_db);
  rmsDbEl.textContent = formatDb(reading.rms_db);

  if (reading.peak.power_db < SILENT_POWER_DB || !reading.note) {
    frequencyEl.textContent = "--";
    noteNameEl.textContent = "--";
    noteNameEl.className = "note-name";
    centsValueEl.textContent = "--";
    needleEl.style.left = "50%";
    needleEl.classList.add("dim");
    return;
  }

  frequencyEl.textContent = reading.peak.frequency_hz.toFixed(1);
  noteNameEl.textContent = reading.note.name;
  const cents = Math.round(reading.note.cents);
  centsValueEl.textContent = `${cents > 0 ? "+" : ""}${cents} cents`;
  const percent = Math.min(100, Math.max(0, ((reading.note.cents + 50) / 100) * 100));
  needleEl.style.left = `${percent}%`;
  needleEl.classList.remove("dim");

  const absCents = Math.abs(reading.note.cents);
  const tone = absCents <= 10 ? "in-tune" : absCents <= 25 ? "near" : "far";
  noteNameEl.className = `note-name ${tone}`;
}

async function submitA4(): Promise<void> {
  const value = Number(a4Input.value);
  if (!Number.isFinite(value)) {
    setStatus("基准音 A4 不是有效数字");
    return;
  }
  if (value < A4_MIN || value > A4_MAX) {
    setStatus(`基准音 A4 必须在 ${A4_MIN}–${A4_MAX} Hz 之间`);
    return;
  }
  if (value === lastA4 || submitting) {
    return;
  }
  submitting = true;
  try {
    await invoke("set_reference_a4", { hz: value });
    lastA4 = value;
    setStatus(`基准音 A4 已设置为 ${value} Hz`);
  } catch (err) {
    setStatus(`设置基准音 A4 失败：${errorMessage(err)}`);
  } finally {
    submitting = false;
  }
}

async function submitDecay(): Promise<void> {
  const value = Number(decayInput.value);
  if (!Number.isFinite(value)) {
    setStatus("衰减不是有效数字");
    return;
  }
  if (value < DECAY_MIN || value > DECAY_MAX) {
    setStatus(`衰减必须在 ${DECAY_MIN}–${DECAY_MAX} dB/s 之间`);
    return;
  }
  if (value === lastDecay || submitting) {
    return;
  }
  submitting = true;
  try {
    await invoke("set_decay_db_per_sec", { dbPerSec: value });
    lastDecay = value;
    setStatus(`衰减已设置为 ${value} dB/s`);
  } catch (err) {
    setStatus(`设置衰减失败：${errorMessage(err)}`);
  } finally {
    submitting = false;
  }
}

async function startCapture(): Promise<void> {
  const deviceId = deviceSelect.value || null;
  try {
    await invoke("start_capture", { deviceId });
    setCapturingUI(true);
    hideError();
    setStatus("采集中…");
  } catch (err) {
    setStatus(`开始采集失败：${errorMessage(err)}`);
  }
}

async function stopCapture(): Promise<void> {
  try {
    await invoke("stop_capture");
    setCapturingUI(false);
    setStatus("已停止采集");
  } catch (err) {
    setStatus(`停止采集失败：${errorMessage(err)}`);
  }
}

async function init(): Promise<void> {
  await listen<TunerReading>("tuner:reading", (event) => {
    handleReading(event.payload);
  });
  await listen<string>("tuner:error", (event) => {
    showError(`采集错误：${event.payload}`);
    setCapturingUI(false);
    setStatus("采集已停止（发生错误）");
  });

  try {
    const settings = await invoke<Settings>("get_settings");
    a4Input.value = String(settings.reference_a4_hz);
    decayInput.value = String(settings.decay_db_per_sec);
    lastA4 = settings.reference_a4_hz;
    lastDecay = settings.decay_db_per_sec;
    if (settings.capturing) {
      setCapturingUI(true);
    }
  } catch (err) {
    setStatus(`读取设置失败：${errorMessage(err)}`);
  }

  try {
    const devices = await invoke<InputDeviceInfo[]>("list_input_devices");
    deviceSelect.innerHTML = "";
    if (devices.length === 0) {
      const option = document.createElement("option");
      option.value = "";
      option.textContent = "未检测到输入设备";
      deviceSelect.appendChild(option);
    } else {
      for (const device of devices) {
        const option = document.createElement("option");
        option.value = device.id;
        option.textContent = device.is_default ? `${device.name}（默认）` : device.name;
        if (device.is_default) {
          option.selected = true;
        }
        deviceSelect.appendChild(option);
      }
    }
  } catch (err) {
    setStatus(`列出输入设备失败：${errorMessage(err)}`);
  }
}

a4Input.addEventListener("change", () => {
  void submitA4();
});
a4Input.addEventListener("keydown", (event) => {
  if (event.key === "Enter") {
    void submitA4();
    a4Input.blur();
  }
});
decayInput.addEventListener("change", () => {
  void submitDecay();
});
decayInput.addEventListener("keydown", (event) => {
  if (event.key === "Enter") {
    void submitDecay();
    decayInput.blur();
  }
});
startBtn.addEventListener("click", () => {
  void startCapture();
});
stopBtn.addEventListener("click", () => {
  void stopCapture();
});
byId<HTMLButtonElement>("error-dismiss").addEventListener("click", hideError);

void init();

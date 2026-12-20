// The live capture page: subscribes to `/api/live` and draws a capture while it
// is recorded.
//
// The relay sends newline-delimited JSON, one record per line - the same lines
// the capture exports and traces hold. A pill-capture version 3 capture carries
// the metric table (`metric`), frame values and scope totals, late values,
// and the scope tables and scope batches.
//
//   {"kind":"metric", ...}         one metric table entry, by id
//   {"kind":"call_site", ...}      once per scope name, naming the call site
//   {"kind":"scope_node", ...}     one scope node and its call site
//   {"kind":"scope_batch", ...}    one thread's finished scopes for a frame
//   {"kind":"frame", ...}          one measured frame: index, values and scope totals
//   {"kind":"late_values", ...}    values for a frame that was already written
//
// Because every value names the frame it belongs to, two series join on the
// frame number instead of on the order their values arrived in. The frame
// records do the same job for the scopes, so the timeline can place a scope
// in the frame it belongs to.
//
// One view: a Tracy-style timeline with frame markers, per-thread scope rows
// and a metric row area over the same time axis. Captured scopes live in the
// model's per-thread column store with a memory budget; frames and metric
// samples stay bounded.

import { createCaptureModel, wholeFileBudgetRefusal } from './capture_model.mjs';
import { TimelineView } from './timeline_view.mjs';
import {
  LIVE_SNAPSHOT_BANNER,
  buildRenderGraphViewModel,
  emptyRenderGraphViewModel,
  graphVersionLabel,
  livePopoutUrl,
  loadedFilePopoutUrl,
  renderRenderGraphInto,
} from './render-graph.js';

// GPU pass names are used by the side panel.
const GPU_TOTAL_METRIC = 'renderer.gpu_ms';
const GPU_PASS_METRIC = 'renderer.gpu_pass_ms';

// The page draws on a dirty state, so a flood of records cannot stall a frame.
const DRAW_INTERVAL_MS = 0;
// The performance check asks the page for the time each draw took.
const perf = { timing: false, times: [] };
if (new URLSearchParams(window.location.search).has('perf')) {
  perf.timing = true;
  window.pillPerf = {
    start() {
      perf.times = [];
      perf.timing = true;
    },
    stop() {
      perf.timing = false;
      return perf.times.slice();
    },
    times() {
      return perf.times.slice();
    },
  };
}
const RECONNECT_DELAY_MS = 2000;
// How often the capture picker refreshes while the page is open, so an ingest
// file appears without a reload.
const CAPTURE_FILES_POLL_MS = 2000;

const model = createCaptureModel();

const state = {
  events: null,
  retry: null,
  drawnAt: 0,
  dirty: true,
  paused: false,
  sourceKind: 'stream',
  sourceValues: { stream: '9090', file: '', whole: '' },
  droppedFiles: new Map(),
  loadedFilePath: null,
  renderGraphPanelOpen: false,
  renderGraphSelection: null,
  pendingGraphPopout: null,
};

for (const field of [
  'channels',
  'header',
  'series',
  'frames',
  'lastFrameSummaryScopes',
  'lastFrameMilliseconds',
  'droppedScopes',
  'droppedScopesByFrame',
  'receivedLines',
  'lastRecordAt',
  'frameRecordCount',
  'scopeRecordCount',
  'captureEnded',
]) {
  Object.defineProperty(state, field, {
    get: () => model[field],
    set: (value) => {
      model[field] = value;
    },
  });
}

const elements = {
  timelineStage: document.getElementById('timeline-stage'),
  timelineGl: document.getElementById('timeline-gl'),
  timelineOverlay: document.getElementById('timeline-overlay'),
  followButton: document.getElementById('follow-button'),
  source: document.getElementById('source'),
  sourceValue: document.getElementById('source-value'),
  sourceValueLabel: document.getElementById('source-value-label'),
  captureFile: document.getElementById('capture-file'),
  captureFileField: document.getElementById('capture-file-field'),
  connect: document.getElementById('connect'),
  pause: document.getElementById('pause'),
  scopesToggle: document.getElementById('scopes-toggle'),
  status: document.getElementById('status'),
  stats: document.getElementById('stats'),
  frameSummary: document.getElementById('frame-summary'),
  scopes: document.getElementById('scopes'),
  gpu: document.getElementById('gpu'),
  channels: document.getElementById('channels'),
  captureSummary: document.getElementById('capture-summary'),
  captureError: document.getElementById('capture-error'),
  captureNote: document.getElementById('capture-note'),
  timelineSummary: document.getElementById('timeline-summary'),
  timelineMessage: document.getElementById('timeline-message'),
  dropHint: document.getElementById('drop-hint'),
  renderGraphToggle: document.getElementById('render-graph-toggle'),
  renderGraphPanel: document.getElementById('render-graph-panel'),
  renderGraphSurface: document.getElementById('render-graph-surface'),
  renderGraphVersion: document.getElementById('render-graph-version'),
  renderGraphPopout: document.getElementById('render-graph-popout'),
  renderGraphClose: document.getElementById('render-graph-close'),
  renderGraphView: document.getElementById('render-graph-view'),
};

// -----------------------------------------------------------------------------
// Records
// -----------------------------------------------------------------------------

/** Handles one record from the capture stream or a whole capture file. */
function handleRecord(text) {
  const record = model.handleRecordLine(text);
  if (model.refusal && record) setCaptureError(model.refusal);
  if (!record) return;
  state.dirty = true;
}

/** The series of `metric`, created when `create` is set. */
function seriesOf(metric, create = false) {
  return model.seriesOf(metric, create);
}

const timelineView = new TimelineView({
  model,
  glCanvas: elements.timelineGl,
  overlayCanvas: elements.timelineOverlay,
  summaryElement: elements.timelineSummary,
  messageElement: elements.timelineMessage,
  followButton: elements.followButton,
  onDirty: () => {
    state.dirty = true;
  },
  onOpenRenderGraph: (surface, frame) => openRenderGraphPanel(surface, frame),
  getSelectedRenderGraph: () => state.renderGraphSelection,
});
window.pillTimelineView = timelineView;
window.pillCaptureModel = model;

// -----------------------------------------------------------------------------
// Render graph panel
// -----------------------------------------------------------------------------

let renderGraphPanelSignature = '';

/** Opens the graph panel, optionally on one version. */
function openRenderGraphPanel(surface = null, frame = null) {
  state.renderGraphPanelOpen = true;
  if (surface !== null && frame !== null) {
    state.renderGraphSelection = { surface, frame };
  }
  if (!state.renderGraphSelection) {
    const latest = model.latestRenderGraph();
    if (latest) state.renderGraphSelection = { surface: latest.surface, frame: latest.frame };
  }
  elements.renderGraphPanel.hidden = false;
  renderRenderGraphPanel(true);
  state.dirty = true;
}

/** Hides the graph panel. */
function closeRenderGraphPanel() {
  state.renderGraphPanelOpen = false;
  elements.renderGraphPanel.hidden = true;
  state.dirty = true;
}

/** Redraws the graph panel's pickers and view when the selected version moves. */
function renderRenderGraphPanel(force = false) {
  if (!state.renderGraphPanelOpen) return;
  const surfaces = model.renderGraphSurfaceIds();
  elements.renderGraphSurface.replaceChildren(
    ...surfaces.map((surface) => {
      const option = document.createElement('option');
      option.value = String(surface);
      option.textContent = `surface ${surface}`;
      option.selected = state.renderGraphSelection?.surface === surface;
      return option;
    }),
  );
  const hasGraphs = surfaces.length > 0;
  elements.renderGraphSurface.disabled = !hasGraphs;
  elements.renderGraphVersion.disabled = !hasGraphs;
  elements.renderGraphPopout.disabled = !hasGraphs;
  if (!hasGraphs) {
    if (!force && renderGraphPanelSignature === 'empty') return;
    renderGraphPanelSignature = 'empty';
    renderRenderGraphInto(elements.renderGraphView, emptyRenderGraphViewModel());
    return;
  }
  let selection = state.renderGraphSelection;
  if (!selection || !surfaces.includes(selection.surface)) {
    const latest = model.latestRenderGraph();
    selection = { surface: latest.surface, frame: latest.frame };
    state.renderGraphSelection = selection;
  }
  let versions = model.renderGraphVersionsForSurface(selection.surface);
  if (!versions.some((version) => version.frame === selection.frame)) {
    const latest = versions[versions.length - 1];
    selection = { surface: selection.surface, frame: latest.frame };
    state.renderGraphSelection = selection;
    versions = model.renderGraphVersionsForSurface(selection.surface);
  }
  elements.renderGraphVersion.replaceChildren(
    ...versions.map((version) => {
      const option = document.createElement('option');
      option.value = String(version.frame);
      option.textContent = graphVersionLabel(version);
      option.selected = version.frame === selection.frame;
      return option;
    }),
  );
  const version = model.renderGraphAt(selection.surface, selection.frame);
  const signature = `${selection.surface}:${selection.frame}:${version?.captured ? 1 : 0}:${
    version?.summary || ''
  }:${surfaces.join(',')}:${model.renderGraphKeptCount}`;
  if (!force && signature === renderGraphPanelSignature) return;
  renderGraphPanelSignature = signature;
  if (!version) {
    renderRenderGraphInto(elements.renderGraphView, emptyRenderGraphViewModel());
    return;
  }
  renderRenderGraphInto(
    elements.renderGraphView,
    buildRenderGraphViewModel(
      version.document,
      selection.surface,
      selection.frame,
      version.summary,
    ),
  );
}

/** The current graph version as the payload a live pop-out receives. */
function currentRenderGraphPayload() {
  const selection = state.renderGraphSelection;
  if (!selection) return null;
  const version = model.renderGraphAt(selection.surface, selection.frame);
  if (!version) return null;
  return {
    document: version.document,
    surface: selection.surface,
    frame: selection.frame,
    summary: version.summary,
    snapshotBanner: LIVE_SNAPSHOT_BANNER,
  };
}

window.addEventListener('message', (event) => {
  if (event.origin !== window.location.origin) return;
  const data = event.data;
  if (!data || data.type !== 'render-graph-popout-ready') return;
  const popout = state.pendingGraphPopout;
  if (!popout || event.source !== popout) return;
  const payload = currentRenderGraphPayload();
  if (payload) popout.postMessage({ type: 'render-graph-snapshot', payload }, window.location.origin);
});

/** Opens the selected graph in its own tab: a file URL or a live snapshot. */
function popOutRenderGraph() {
  const selection = state.renderGraphSelection;
  if (!selection || !model.renderGraphAt(selection.surface, selection.frame)) return;
  if (state.loadedFilePath) {
    const popout = window.open(
      loadedFilePopoutUrl(state.loadedFilePath, selection.surface, selection.frame),
      '_blank',
    );
    if (!popout) setCaptureError('the render graph pop-out was blocked');
    return;
  }
  const popout = window.open(livePopoutUrl(), '_blank');
  if (!popout) {
    setCaptureError('the render graph pop-out was blocked');
    return;
  }
  state.pendingGraphPopout = popout;
}

// -----------------------------------------------------------------------------
// Text
// -----------------------------------------------------------------------------

/** One `name` plus `value` row of a side list. */
function listItem(name, value) {
  const item = document.createElement('li');
  const label = document.createElement('span');
  label.textContent = name;
  label.title = name;
  const number = document.createElement('span');
  number.textContent = value;
  item.append(label, number);
  return item;
}

/** Updates the numbers beside the timeline and the side lists. */
function updateText() {
  elements.stats.textContent = state.series.size ? `${state.series.size.toLocaleString()} series` : '';
  const scopes = state.lastFrameSummaryScopes;
  elements.frameSummary.textContent = state.lastFrameMilliseconds
    ? `frame ${state.lastFrameMilliseconds.toFixed(2)} ms, ${scopes.length} scopes`
    : 'waiting for a frame…';
  elements.scopes.replaceChildren();
  if (!scopes.length) {
    elements.scopes.append(listItem('no scopes yet', ''));
  } else {
    for (const scope of scopes) {
      elements.scopes.append(listItem(scope.name, `${scope.milliseconds.toFixed(3)} ms`));
    }
  }

  elements.gpu.replaceChildren();
  const passes = [];
  for (const [metric, series] of state.series) {
    if (!metric.startsWith(GPU_PASS_METRIC) || !series.values.length) continue;
    const name = metric.replace(/^.*\{pass=/, '').replace(/\}$/, '');
    passes.push({ name, milliseconds: series.values[series.values.length - 1] });
  }
  const gpuTotal = seriesOf(GPU_TOTAL_METRIC);
  if (!passes.length && !gpuTotal) {
    elements.gpu.append(listItem('no GPU timings', 'gpu_pass_times'));
  } else {
    passes.sort((left, right) => right.milliseconds - left.milliseconds);
    for (const pass of passes) elements.gpu.append(listItem(pass.name, `${pass.milliseconds.toFixed(3)} ms`));
    if (gpuTotal && gpuTotal.values.length) {
      elements.gpu.append(listItem('total', `${gpuTotal.values[gpuTotal.values.length - 1].toFixed(3)} ms`));
    }
  }

  elements.channels.replaceChildren();
  const channelRows = model.channelRows();
  if (!channelRows.length) {
    elements.channels.append(listItem('no channel records yet', ''));
  } else {
    for (const channel of channelRows) {
      const stateText = channel.reason ? `${channel.state} · ${channel.reason}` : channel.state;
      elements.channels.append(listItem(channel.name, stateText));
    }
  }

  const mode = model.mode === 'whole-file' ? 'whole file' : 'stream';
  const graphInfo = model.renderGraphCapInfo();
  const graphText = graphInfo.kept
    ? ` · ${graphInfo.kept.toLocaleString()} render graph${graphInfo.kept === 1 ? '' : 's'}` +
      (graphInfo.capped
        ? ` · graph cap ${graphInfo.maximum.toLocaleString()} reached, ${graphInfo.dropped.toLocaleString()} not kept`
        : '')
    : '';
  elements.captureSummary.textContent = state.receivedLines
    ? `${state.receivedLines.toLocaleString()} records · ${state.frames.length.toLocaleString()} frames · ` +
      `${state.series.size.toLocaleString()} series` +
      (state.droppedScopes ? ` · ${state.droppedScopes.toLocaleString()} scopes dropped` : '') +
      graphText +
      ` · ${mode}`
    : 'nothing received yet';
  if (elements.captureNote) elements.captureNote.textContent = state.captureLabel || '';
}

/** Draws at most once per interval, so a flood of records cannot stall a frame. */
function tick(timestamp) {
  // Records arriving are the ground truth: a connection that reconnected shows
  // what it is doing even when an earlier retry left a waiting message behind.
  if (
    !state.paused &&
    model.mode === 'stream' &&
    Date.now() - state.lastRecordAt < 1500 &&
    elements.status.textContent !== 'connected'
  ) {
    setStatus('connected');
  }
  if (!state.paused && (state.dirty || timelineView.dirty) && timestamp - state.drawnAt >= DRAW_INTERVAL_MS) {
    state.dirty = false;
    state.drawnAt = timestamp;
    const drawStarted = performance.now();
    timelineView.draw();
    updateText();
    renderRenderGraphPanel();
    if (perf.timing) perf.times.push(performance.now() - drawStarted);
  }
  window.requestAnimationFrame(tick);
}

// -----------------------------------------------------------------------------
// Connection
// -----------------------------------------------------------------------------

/** Clears the capture error line above the views. */
function clearCaptureError() {
  if (elements.captureError) elements.captureError.textContent = '';
}

/** Shows a capture error naming what refused the file (for example the budget). */
function setCaptureError(text) {
  if (elements.captureError) elements.captureError.textContent = text || '';
  state.captureLabel = text || '';
  state.dirty = true;
}

/** Resets the model and view before a new capture source starts. */
function beginCapture(mode) {
  if (mode === 'whole-file') model.beginWholeFile();
  else model.beginStream();
  timelineView.reset(mode);
  state.loadedFilePath = null;
  state.renderGraphSelection = null;
  state.renderGraphPanelOpen = false;
  elements.renderGraphPanel.hidden = true;
  renderGraphPanelSignature = '';
  state.dirty = true;
}

/** Opens the relay for the chosen source and keeps it open. */
function connect(reset = true) {
  const source = elements.source.value;
  const value = elements.sourceValue.value.trim();
  if (source === 'whole') {
    void loadWholeFileFromServer(value);
    return;
  }
  disconnect();
  clearCaptureError();
  if (reset) beginCapture('stream');
  const isFile = source === 'file';
  const scopes = elements.scopesToggle.checked ? 1 : 0;
  const query = isFile
    ? `source=file&file=${encodeURIComponent(value)}&scopes=${scopes}`
    : `source=stream&port=${encodeURIComponent(value || '9090')}&scopes=${scopes}`;
  state.captureLabel = isFile ? `growing file · ${value}` : `stream · port ${value || '9090'}`;
  setStatus(`connecting to ${isFile ? value : `port ${value || '9090'}`}…`);
  const events = new EventSource(`/api/live?${query}`);
  state.events = events;
  elements.pause.disabled = false;
  events.onopen = () => {
    if (state.events !== events) return;
    elements.pause.disabled = false;
    setStatus(state.paused ? 'paused · connected' : 'connected');
  };
  events.onmessage = (event) => {
    for (const line of event.data.split('\n')) handleRecord(line);
  };
  events.onerror = () => {
    if (state.events !== events) return;
    events.close();
    state.events = null;
    elements.pause.disabled = true;
    setStatus(state.paused ? 'paused · waiting for the capture…' : 'waiting for the capture…');
    // The server refuses with an error until the app listens, so retry on a
    // timer rather than relying on the browser's own reconnection.
    state.retry = window.setTimeout(() => connect(false), RECONNECT_DELAY_MS);
  };
}

/** Closes the relay. */
function disconnect() {
  if (state.retry !== null) {
    window.clearTimeout(state.retry);
    state.retry = null;
  }
  if (state.events) {
    state.events.close();
    state.events = null;
  }
  elements.pause.disabled = true;
}

/** Shows what the relay is doing. */
function setStatus(text) {
  elements.status.textContent = text;
}

/** Updates the Pause/Resume button to match the frozen state. */
function updatePauseButton() {
  elements.pause.textContent = state.paused ? 'Resume' : 'Pause';
  elements.pause.setAttribute('aria-pressed', state.paused ? 'true' : 'false');
}

/** Rebuilds the capture picker from the server catalogue and session drops. */
function refreshCaptureOptions() {
  const current = elements.captureFile.value;
  const placeholder = document.createElement('option');
  placeholder.value = '';
  placeholder.textContent = 'choose capture or trace…';
  const options = [placeholder];
  const payload = state.capturePayload || null;

  if (state.droppedFiles.size) {
    const group = document.createElement('optgroup');
    group.label = 'dropped (session only)';
    for (const name of state.droppedFiles.keys()) {
      const option = document.createElement('option');
      option.value = `dropped:${name}`;
      option.textContent = name;
      group.appendChild(option);
    }
    options.push(group);
  }

  const flatFiles = Array.isArray(payload?.files) ? payload.files : [];
  if (flatFiles.length) {
    const sources = [
      ['run', 'stored run captures'],
      ['project', 'project traces'],
      ['opened', 'opened files'],
    ];
    for (const [source, label] of sources) {
      const files = flatFiles.filter((file) => file.source === source);
      if (!files.length) continue;
      const group = document.createElement('optgroup');
      group.label = label;
      for (const file of files) {
        const option = document.createElement('option');
        option.value = file.path;
        const suffix = file.run_id ? ` · ${file.run_id}` : '';
        option.textContent = `${file.name}${suffix}`;
        option.title = file.path;
        group.appendChild(option);
      }
      options.push(group);
    }
  } else if (Array.isArray(payload?.captures)) {
    for (const capture of payload.captures) {
      const group = document.createElement('optgroup');
      group.label = `${capture.benchmark} · ${capture.run_id}${capture.label ? ` · ${capture.label}` : ''}`;
      for (const file of capture.files || []) {
        const option = document.createElement('option');
        option.value = file.path;
        option.textContent = `${file.name} · ${capture.run_id}`;
        group.appendChild(option);
      }
      if (group.children.length) options.push(group);
    }
  }
  elements.captureFile.replaceChildren(...options);
  if ([...elements.captureFile.options].some((option) => option.value === current)) {
    elements.captureFile.value = current;
  }
}

/** Loads the capture files the server knows about. */
async function loadCaptureFiles() {
  try {
    const response = await fetch('/api/captures');
    if (!response.ok) return;
    state.capturePayload = await response.json();
    refreshCaptureOptions();
  } catch {
    // A stopped server or a browser without fetch leaves the manual path usable.
  }
}

/** Feeds a whole capture's text into the model and draws it. */
function loadWholeCaptureText(text, label) {
  clearCaptureError();
  beginCapture('whole-file');
  state.captureLabel = label;
  const lines = text.split(/\r?\n/);
  for (const line of lines) {
    if (line) handleRecord(line);
  }
  model.finishCapture();
  if (model.refusal) {
    setStatus('capture not loaded');
    state.dirty = true;
    return;
  }
  timelineView.fitCapture();
  setStatus(`loaded ${label}`);
  elements.pause.disabled = true;
  state.dirty = true;
}

/** Opens one whole capture file through the server's bounded endpoint. */
async function loadWholeFileFromServer(pathValue) {
  const path = pathValue.trim();
  if (!path) {
    setCaptureError('choose a capture file or type its path');
    setStatus('no capture selected');
    return;
  }
  disconnect();
  clearCaptureError();
  setStatus(`loading ${path}…`);
  try {
    const response = await fetch(`/api/capture?file=${encodeURIComponent(path)}`);
    if (!response.ok) {
      let message = `the server could not read ${path}`;
      try {
        const payload = await response.json();
        if (payload?.error) message = payload.error;
      } catch {
        // Keep the generic refusal when the error response is not JSON.
      }
      setCaptureError(message);
      setStatus('capture not loaded');
      return;
    }
    const headerSize = Number(response.headers.get('X-Capture-Size'));
    const text = await response.text();
    const size = Number.isFinite(headerSize) && headerSize > 0 ? headerSize : new Blob([text]).size;
    const refusal = wholeFileBudgetRefusal(size);
    if (refusal) {
      setCaptureError(refusal);
      setStatus('capture too large');
      return;
    }
    loadWholeCaptureText(text, `whole file · ${path}`);
    state.loadedFilePath = path;
    void loadCaptureFiles();
  } catch (error) {
    setCaptureError(`could not load ${path}: ${error}`);
    setStatus('capture not loaded');
  }
}

/** Loads a dropped file whole; it stays in the session's own list only. */
async function loadDroppedFile(file) {
  const refusal = wholeFileBudgetRefusal(file.size);
  if (refusal) {
    setCaptureError(refusal);
    setStatus('capture too large');
    return;
  }
  try {
    const text = await file.text();
    state.droppedFiles.set(file.name, { name: file.name, size: file.size, text });
    refreshCaptureOptions();
    const droppedOption = `dropped:${file.name}`;
    if ([...elements.captureFile.options].some((option) => option.value === droppedOption)) {
      elements.captureFile.value = droppedOption;
    }
    loadWholeCaptureText(text, `dropped file · ${file.name}`);
  } catch (error) {
    setCaptureError(`could not read ${file.name}: ${error}`);
    setStatus('capture not loaded');
  }
}

/** Shows the file picker and labels for the selected source. */
function updateSourceControls() {
  const isFile = state.sourceKind === 'file' || state.sourceKind === 'whole';
  elements.captureFileField.hidden = !isFile;
  elements.sourceValueLabel.textContent = isFile ? 'path' : 'port';
  elements.sourceValue.value = state.sourceValues[state.sourceKind] || '';
  elements.sourceValue.placeholder = isFile ? 'path to a capture file' : 'port';
}

// -----------------------------------------------------------------------------
// Start
// -----------------------------------------------------------------------------

elements.connect.addEventListener('click', () => {
  if (state.paused) {
    state.paused = false;
    updatePauseButton();
  }
  connect();
});
elements.pause.addEventListener('click', () => {
  state.paused = !state.paused;
  updatePauseButton();
  if (state.paused) {
    setStatus(state.events ? 'paused · connected' : 'paused');
  } else {
    setStatus(state.events ? 'connected' : model.mode === 'whole-file' ? 'loaded whole file' : 'idle');
    state.dirty = true;
  }
});
elements.source.addEventListener('change', () => {
  state.sourceValues[state.sourceKind] = elements.sourceValue.value;
  state.sourceKind = elements.source.value;
  updateSourceControls();
  if (state.sourceKind === 'file' || state.sourceKind === 'whole') void loadCaptureFiles();
});
elements.sourceValue.addEventListener('input', () => {
  state.sourceValues[state.sourceKind] = elements.sourceValue.value;
  if (
    (state.sourceKind === 'file' || state.sourceKind === 'whole') &&
    elements.captureFile.value !== elements.sourceValue.value
  ) {
    elements.captureFile.value = '';
  }
});
elements.captureFile.addEventListener('change', () => {
  const value = elements.captureFile.value;
  if (!value) return;
  if (value.startsWith('dropped:')) {
    const name = value.slice('dropped:'.length);
    const dropped = state.droppedFiles.get(name);
    if (dropped) {
      elements.source.value = 'whole';
      state.sourceKind = 'whole';
      updateSourceControls();
      loadWholeCaptureText(dropped.text, `dropped file · ${dropped.name}`);
    }
    return;
  }
  elements.sourceValue.value = value;
  state.sourceValues[state.sourceKind] = value;
});
elements.followButton.addEventListener('click', () => timelineView.resumeFollow());
elements.scopesToggle.addEventListener('change', () => {
  // The relay filters scopes per request, so a change needs a new connection.
  if (state.events) connect(false);
});
elements.renderGraphToggle.addEventListener('click', () => {
  if (state.renderGraphPanelOpen) closeRenderGraphPanel();
  else openRenderGraphPanel();
});
elements.renderGraphClose.addEventListener('click', closeRenderGraphPanel);
elements.renderGraphPopout.addEventListener('click', popOutRenderGraph);
elements.renderGraphSurface.addEventListener('change', () => {
  const surface = Number(elements.renderGraphSurface.value);
  const versions = model.renderGraphVersionsForSurface(surface);
  const latest = versions[versions.length - 1];
  if (!latest) return;
  state.renderGraphSelection = { surface, frame: latest.frame };
  renderRenderGraphPanel(true);
  state.dirty = true;
});
elements.renderGraphVersion.addEventListener('change', () => {
  const selection = state.renderGraphSelection;
  if (!selection) return;
  state.renderGraphSelection = {
    surface: selection.surface,
    frame: Number(elements.renderGraphVersion.value),
  };
  renderRenderGraphPanel(true);
  state.dirty = true;
});

/** Opens a stored capture named by the live page's URL query. */
async function openCaptureFromQuery() {
  const params = new URLSearchParams(window.location.search);
  const file = params.get('file');
  if (file) {
    elements.source.value = 'whole';
    state.sourceKind = 'whole';
    state.sourceValues.whole = file;
    updateSourceControls();
    await loadWholeFileFromServer(file);
    return;
  }
  const benchmark = params.get('benchmark');
  const run = params.get('run');
  if (!benchmark || !run) return;
  setStatus(`finding capture for ${benchmark}…`);
  try {
    const response = await fetch(`/api/captures?benchmark=${encodeURIComponent(benchmark)}`);
    if (!response.ok) throw new Error(`server answered ${response.status}`);
    const payload = await response.json();
    const capture = (payload.captures || []).find((entry) => entry.run_id === run);
    const fileEntry = (capture?.files || [])[0];
    const path = typeof fileEntry === 'string' ? fileEntry : fileEntry?.path;
    if (!path) {
      setCaptureError(`no capture found for ${benchmark} run ${run}`);
      setStatus('capture not found');
      return;
    }
    elements.source.value = 'whole';
    state.sourceKind = 'whole';
    state.sourceValues.whole = path;
    updateSourceControls();
    await loadWholeFileFromServer(path);
  } catch (error) {
    setCaptureError(`could not find capture for ${benchmark} run ${run}: ${error}`);
    setStatus('capture not loaded');
  }
}

let dragDepth = 0;
function setDragging(active) {
  document.body.classList.toggle('live-dragging', active);
  if (elements.dropHint) elements.dropHint.hidden = !active;
}
function carriesFiles(event) {
  return [...(event.dataTransfer?.types || [])].includes('Files');
}
window.addEventListener('dragenter', (event) => {
  if (!carriesFiles(event)) return;
  event.preventDefault();
  dragDepth += 1;
  setDragging(true);
});
window.addEventListener('dragover', (event) => {
  if (!carriesFiles(event)) return;
  event.preventDefault();
  event.dataTransfer.dropEffect = 'copy';
});
window.addEventListener('dragleave', (event) => {
  if (!carriesFiles(event)) return;
  dragDepth = Math.max(0, dragDepth - 1);
  if (!dragDepth) setDragging(false);
});
window.addEventListener('drop', (event) => {
  if (!carriesFiles(event)) return;
  event.preventDefault();
  dragDepth = 0;
  setDragging(false);
  const file = event.dataTransfer?.files?.[0];
  if (file) {
    elements.source.value = 'whole';
    state.sourceKind = 'whole';
    state.sourceValues.whole = '';
    updateSourceControls();
    void loadDroppedFile(file);
  }
});

window.addEventListener('beforeunload', disconnect);
updateSourceControls();
updatePauseButton();
void loadCaptureFiles();
void openCaptureFromQuery();
window.setInterval(() => void loadCaptureFiles(), CAPTURE_FILES_POLL_MS);
window.requestAnimationFrame(tick);

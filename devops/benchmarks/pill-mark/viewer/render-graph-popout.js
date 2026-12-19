// The render graph pop-out page: a loaded file reloads from its query, and a
// live pop-out receives one same-origin snapshot from the live page.

import { createCaptureModel, wholeFileBudgetRefusal } from './capture_model.mjs';
import {
  LIVE_SNAPSHOT_BANNER,
  buildRenderGraphViewModel,
  emptyRenderGraphViewModel,
  renderRenderGraphInto,
} from './render-graph.js';

const elements = {
  status: document.getElementById('popout-status'),
  view: document.getElementById('render-graph-view'),
};

function setStatus(message) {
  elements.status.textContent = message;
}

function showEmpty(message) {
  renderRenderGraphInto(elements.view, emptyRenderGraphViewModel(message));
}

function showVersion(documentJson, surface, frame, summary, options = {}) {
  const model = buildRenderGraphViewModel(documentJson, surface, frame, summary, options);
  renderRenderGraphInto(elements.view, model);
  if (model.hasGraph) {
    document.title = `PillMark - Render graph surface ${surface} frame ${frame}`;
  }
}

async function loadFromFile(file, surface, frame) {
  setStatus(`loading ${file}…`);
  try {
    const response = await fetch(`/api/capture?file=${encodeURIComponent(file)}`);
    if (!response.ok) {
      let message = `the server could not read ${file}`;
      try {
        const payload = await response.json();
        if (payload?.error) message = payload.error;
      } catch {
        // Keep the generic refusal when the error body is not JSON.
      }
      setStatus(message);
      showEmpty(message);
      return;
    }
    const headerSize = Number(response.headers.get('X-Capture-Size'));
    const body = await response.text();
    const size = Number.isFinite(headerSize) && headerSize > 0 ? headerSize : new Blob([body]).size;
    const refusal = wholeFileBudgetRefusal(size);
    if (refusal) {
      setStatus(refusal);
      showEmpty(refusal);
      return;
    }
    const capture = createCaptureModel();
    capture.beginWholeFile();
    for (const line of body.split(/\r?\n/)) {
      if (line) capture.handleRecordLine(line);
    }
    capture.finishCapture();
    const version = Number.isInteger(frame)
      ? capture.renderGraphAt(surface, frame)
      : capture.latestRenderGraph(Number.isInteger(surface) ? surface : null);
    if (!version) {
      const message = `No render graph version for surface ${surface} at change frame ${frame}.`;
      setStatus(message);
      showEmpty(message);
      return;
    }
    showVersion(version.document, version.surface, version.frame, version.summary);
    setStatus(`loaded from ${file}`);
  } catch (error) {
    const message = `could not load ${file}: ${error}`;
    setStatus(message);
    showEmpty(message);
  }
}

function listenForLiveSnapshot() {
  setStatus('waiting for a live snapshot…');
  window.addEventListener('message', (event) => {
    if (event.origin !== window.location.origin) return;
    const data = event.data;
    if (!data || data.type !== 'render-graph-snapshot') return;
    const payload = data.payload || {};
    const surface = Number(payload.surface);
    const frame = Number(payload.frame);
    showVersion(payload.document, surface, frame, payload.summary || '', {
      snapshotBanner: payload.snapshotBanner || LIVE_SNAPSHOT_BANNER,
    });
    setStatus('snapshot received');
  });
  if (window.opener) {
    window.opener.postMessage(
      { type: 'render-graph-popout-ready' },
      window.location.origin,
    );
  }
}

const params = new URLSearchParams(window.location.search);
const file = params.get('file');
if (file) {
  const surface = Number(params.get('surface'));
  const frame = Number(params.get('n'));
  void loadFromFile(file, surface, frame);
} else {
  listenForLiveSnapshot();
}

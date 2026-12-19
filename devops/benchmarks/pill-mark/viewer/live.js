// The live capture page: subscribes to `/api/live` and draws a capture while it
// is recorded.
//
// The relay sends newline-delimited JSON, one record per line - the same lines
// the capture exports and traces hold. A pill-capture version 2 capture carries
// the metric table (`metric`), frame values and scope summaries, late values,
// and the span tables and spans.
//
//   {"kind":"metric", ...}         one metric table entry, by id
//   {"kind":"call_site", ...}      once per scope name, naming the call site
//   {"kind":"scope_node", ...}     one scope node and its call site
//   {"kind":"span", ...}           one per scope invocation, begin and end in ns
//   {"kind":"frame", ...}          one measured frame: index, values and scopes
//   {"kind":"late_values", ...}    values for a frame that was already written
//
// Because every value names the frame it belongs to, two series join on the
// frame number instead of on the order their values arrived in. The frame
// markers do the same job for the scope spans, so the timeline can place a span
// in the frame it belongs to.
//
// Two views: a chart of any per-frame series with a whole-capture overview
// brush above it, and a Tracy-style timeline of the lanes the scopes ran on.
// Samples and frame metadata are bounded so a long capture stays addressable.

import { createCaptureModel, wholeFileBudgetRefusal } from './capture_model.mjs';
import {
  LIVE_SNAPSHOT_BANNER,
  buildRenderGraphViewModel,
  emptyRenderGraphViewModel,
  graphVersionLabel,
  livePopoutUrl,
  loadedFilePopoutUrl,
  renderRenderGraphInto,
} from './render-graph.js';

// GPU pass names are only used by the side panel; the chart can plot any metric.
const GPU_TOTAL_METRIC = 'renderer.gpu_ms';
const GPU_PASS_METRIC = 'renderer.gpu_pass_ms';

// Most frames the timeline draws from one brush window.
const KEPT_FRAMES = 20000;
const MAX_DETAIL_POINTS = 4000;
// How often the page redraws, whatever arrives, so a flood cannot stall a frame.
const DRAW_INTERVAL_MS = 66;
const RECONNECT_DELAY_MS = 2000;
// How often the capture picker refreshes while the page is open, so an ingest
// file appears without a reload.
const CAPTURE_FILES_POLL_MS = 2000;
// The timeline's geometry.
const LANE_HEIGHT = 15;
const LANE_LABEL_WIDTH = 208;
const TIMELINE_PADDING = 10;
const MIN_VISIBLE_FRAMES = 4;

const model = createCaptureModel();

const state = {
  events: null,
  retry: null,
  drawnAt: 0,
  dirty: true,
  overview: null,
  overviewDrag: null,
  paused: false,
  sourceKind: 'stream',
  sourceValues: { stream: '9090', file: '', whole: '' },
  droppedFiles: new Map(),
  drawnSpans: [],
  hover: null,
  loadedFilePath: null,
  renderGraphPanelOpen: false,
  renderGraphSelection: null,
  pendingGraphPopout: null,
};

for (const field of [
  'callSites',
  'nodeCallSites',
  'nodeParents',
  'nodes',
  'metrics',
  'channels',
  'header',
  'frameNode',
  'series',
  'frames',
  'keptSpanCount',
  'spanTrimCursor',
  'pendingSpans',
  'lastFrameSpans',
  'lastFrameSummaryScopes',
  'scopes',
  'lastFrameMilliseconds',
  'droppedSpans',
  'receivedLines',
  'lastRecordAt',
  'frameRecordCount',
  'spanRecordCount',
  'captureEnded',
  'yMetric',
  'xMetric',
  'view',
  'timeline',
]) {
  Object.defineProperty(state, field, {
    get: () => model[field],
    set: (value) => {
      model[field] = value;
    },
  });
}

const elements = {
  chart: document.getElementById('chart'),
  overview: document.getElementById('overview'),
  timeline: document.getElementById('timeline'),
  legend: document.getElementById('legend'),
  chartTitle: document.getElementById('chart-title'),
  series: document.getElementById('series'),
  xAxis: document.getElementById('x-axis'),
  source: document.getElementById('source'),
  sourceValue: document.getElementById('source-value'),
  sourceValueLabel: document.getElementById('source-value-label'),
  captureFile: document.getElementById('capture-file'),
  captureFileField: document.getElementById('capture-file-field'),
  connect: document.getElementById('connect'),
  pause: document.getElementById('pause'),
  spans: document.getElementById('spans'),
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
  renderGraphMarkers: document.getElementById('render-graph-markers'),
  renderGraphToggle: document.getElementById('render-graph-toggle'),
  renderGraphPanel: document.getElementById('render-graph-panel'),
  renderGraphSurface: document.getElementById('render-graph-surface'),
  renderGraphVersion: document.getElementById('render-graph-version'),
  renderGraphPopout: document.getElementById('render-graph-popout'),
  renderGraphClose: document.getElementById('render-graph-close'),
  renderGraphView: document.getElementById('render-graph-view'),
};

const chartContext = elements.chart.getContext('2d');
const overviewContext = elements.overview.getContext('2d');
const timelineContext = elements.timeline.getContext('2d');

// -----------------------------------------------------------------------------
// Canvas
// -----------------------------------------------------------------------------

/** Sizes a canvas for the device pixel ratio and clears it; returns its size. */
function fitCanvas(canvas, context) {
  const ratio = window.devicePixelRatio || 1;
  const width = canvas.clientWidth || 800;
  const height = canvas.clientHeight || 360;
  if (canvas.width !== Math.round(width * ratio) || canvas.height !== Math.round(height * ratio)) {
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
  }
  context.setTransform(ratio, 0, 0, ratio, 0, 0);
  context.clearRect(0, 0, width, height);
  return { width, height };
}

/** A CSS custom property, with a fallback for the first frames. */
function styleValue(name, fallback) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
}

/** A y-axis range padded by 10% and kept above zero for a non-negative series. */
function paddedRange(minimum, maximum) {
  if (!Number.isFinite(minimum) || !Number.isFinite(maximum)) {
    minimum = 0;
    maximum = 1;
  }
  if (minimum === maximum) {
    const padding = Math.abs(minimum) * 0.1 || 1;
    minimum -= padding;
    maximum += padding;
  } else {
    const padding = (maximum - minimum) * 0.1;
    minimum = minimum >= 0 ? Math.max(0, minimum - padding) : minimum - padding;
    maximum += padding;
  }
  return [minimum, maximum];
}

/** Maps a domain onto a pixel range with the same linear formula in both charts. */
function linearScale(domainMinimum, domainMaximum, rangeMinimum, rangeMaximum) {
  const domainSpan = domainMaximum - domainMinimum || 1;
  return (value) => rangeMinimum + ((value - domainMinimum) / domainSpan) * (rangeMaximum - rangeMinimum);
}

// -----------------------------------------------------------------------------
// Records
// -----------------------------------------------------------------------------

/** Handles one record from the capture stream or a whole capture file. */
function handleRecord(text) {
  const seriesBefore = state.series.size;
  const record = model.handleRecordLine(text);
  if (!record) return;
  if (state.series.size !== seriesBefore) refreshSeriesOptions();
  state.dirty = true;
}

/** The name of the scope node a span recorded. */
function nodeName(span) {
  return model.nodeName(span);
}

/** The name of one scope node, from its node table or its call-site table. */
function nodeNameForId(node) {
  return model.nodeNameForId(node);
}

/** Builds the sidebar's scope totals from a v2 frame's scope summary rows. */
function scopeSummary(rows) {
  return model.scopeSummary(rows);
}

/** The series of `metric`, created when `create` is set. */
function seriesOf(metric, create = false) {
  return model.seriesOf(metric, create);
}

/** Rebuilds the y-series and x-axis pickers from every metric observed so far. */
function refreshSeriesOptions() {
  const metrics = [...state.series.keys()];
  if (!state.yMetric || !metrics.includes(state.yMetric)) state.yMetric = metrics[0] || null;
  if (state.xMetric && !metrics.includes(state.xMetric)) state.xMetric = null;
  if (elements.series) {
    elements.series.replaceChildren(
      ...metrics.map((metric) => {
        const option = document.createElement('option');
        option.value = metric;
        option.textContent = metric;
        return option;
      }),
    );
    if (state.yMetric) elements.series.value = state.yMetric;
  }
  if (elements.xAxis) {
    const frameOption = document.createElement('option');
    frameOption.value = '';
    frameOption.textContent = 'frame';
    elements.xAxis.replaceChildren(
      frameOption,
      ...metrics.map((metric) => {
        const option = document.createElement('option');
        option.value = metric;
        option.textContent = metric;
        return option;
      }),
    );
    elements.xAxis.value = state.xMetric || '';
  }
  if (elements.chartTitle) elements.chartTitle.textContent = state.yMetric || 'Capture chart';
}

/** Turns one frame's spans into each scope's self time, largest first. */
function scopeTotals(spans) {
  return model.scopeTotals(spans);
}

// -----------------------------------------------------------------------------
// Series chart and whole-capture overview
// -----------------------------------------------------------------------------

/** The unit suffix a metric name implies. */
function seriesUnit(metric) {
  if (!metric) return '';
  if (metric.endsWith('_ms')) return ' ms';
  if (metric.endsWith('_ns')) return ' ns';
  if (metric.endsWith('_seconds')) return ' s';
  return '';
}

/** A value in its metric name's unit, short enough for a tick. */
function formatMetricValue(value, metric) {
  if (!Number.isFinite(value)) return '-';
  const magnitude = Math.abs(value);
  const decimals = magnitude >= 100 ? 1 : magnitude >= 10 ? 2 : magnitude >= 0.1 ? 3 : 4;
  return `${value.toFixed(decimals)}${seriesUnit(metric)}`;
}

/** First offset in an ascending frame array at or after `target`. */
function frameOffsetAtOrAfter(frames, target) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle] < target) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** The slice of a series inside the overview brush, or the whole series. */
function frameRangeOffsets(series) {
  const frames = series.frames;
  if (!state.view.set || state.view.start === null || state.view.end === null) return [0, frames.length];
  const start = frameOffsetAtOrAfter(frames, state.view.start);
  let low = start;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle] <= state.view.end) low = middle + 1;
    else high = middle;
  }
  return [start, low];
}

/** Thins a dense detail line to at most `maximum` points while keeping its ends. */
function thinPoints(points, maximum) {
  if (points.length <= maximum) return points;
  const step = Math.ceil(points.length / maximum);
  const thinned = [];
  for (let index = 0; index < points.length; index += step) thinned.push(points[index]);
  if (thinned[thinned.length - 1] !== points[points.length - 1]) thinned.push(points[points.length - 1]);
  return thinned;
}

/** The selected series' points inside the brush, joined on frame number. */
function chartPoints() {
  return model.chartPoints();
}

/** Gauge change points carried as a step line across the brushed range. */
function gaugeStepPoints() {
  return model.gaugeStepPoints();
}

/** Draws the selected series over the brushed range. */
function drawChart() {
  const { width, height } = fitCanvas(elements.chart, chartContext);
  const target = chartContext;
  const text = styleValue('--text-muted', '#888');
  const border = styleValue('--border', '#222');
  const seriesColor = styleValue('--series-this-run', '#4a90d9');

  const isGauge = model.seriesIsGauge(state.yMetric) && !state.xMetric;
  const { points, xLabel } = isGauge
    ? { points: gaugeStepPoints(), xLabel: 'frame' }
    : chartPoints();
  const drawnPoints = thinPoints(points, MAX_DETAIL_POINTS);
  const left = 62;
  const right = 12;
  const top = 12;
  const bottom = 30;
  const plotWidth = Math.max(1, width - left - right);
  const plotHeight = Math.max(1, height - top - bottom);

  let minimum = Infinity;
  let maximum = -Infinity;
  for (const point of drawnPoints) {
    if (point.y < minimum) minimum = point.y;
    if (point.y > maximum) maximum = point.y;
  }
  [minimum, maximum] = paddedRange(minimum, maximum);
  const firstX = points.length ? points[0].x : 0;
  const lastX = points.length ? points[points.length - 1].x : 1;
  const xMinimum = firstX;
  const xMaximum = Math.max(lastX, firstX + (state.xMetric ? Math.abs(lastX) * 0.001 || 1 : 1));
  const toX = linearScale(xMinimum, xMaximum, left, left + plotWidth);
  const toY = linearScale(minimum, maximum, top + plotHeight, top);

  target.strokeStyle = border;
  target.lineWidth = 1;
  target.beginPath();
  target.moveTo(left, top);
  target.lineTo(left, top + plotHeight);
  target.lineTo(left + plotWidth, top + plotHeight);
  target.stroke();

  target.fillStyle = text;
  target.font = '11px system-ui, sans-serif';
  target.textAlign = 'right';
  target.textBaseline = 'middle';
  for (let step = 0; step <= 4; step += 1) {
    const value = minimum + ((maximum - minimum) * step) / 4;
    const y = top + plotHeight - (plotHeight * step) / 4;
    target.fillText(formatMetricValue(value, state.yMetric), left - 8, y);
    target.strokeStyle = 'rgba(255,255,255,0.05)';
    target.beginPath();
    target.moveTo(left, y);
    target.lineTo(left + plotWidth, y);
    target.stroke();
  }
  target.textAlign = 'center';
  target.textBaseline = 'top';
  const formatX = (value) => (state.xMetric ? formatMetricValue(value, state.xMetric) : String(Math.round(value)));
  const rangeLabel = points.length > 1 ? `${xLabel} · ${formatX(firstX)} – ${formatX(lastX)}` : xLabel;
  target.fillText(rangeLabel, left + plotWidth / 2, top + plotHeight + 8);

  if (points.length < 2) {
    if (points.length === 1) {
      target.fillStyle = seriesColor;
      target.beginPath();
      target.arc(left + plotWidth / 2, toY(points[0].y), 3, 0, Math.PI * 2);
      target.fill();
    }
    return;
  }

  target.strokeStyle = seriesColor;
  target.lineWidth = 1.4;
  target.beginPath();
  if (isGauge) {
    let previous = drawnPoints[0];
    target.moveTo(toX(previous.x), toY(previous.y));
    for (let index = 1; index < drawnPoints.length; index += 1) {
      const point = drawnPoints[index];
      target.lineTo(toX(point.x), toY(previous.y));
      target.lineTo(toX(point.x), toY(point.y));
      previous = point;
    }
  } else {
    drawnPoints.forEach((point, index) => {
      const x = toX(point.x);
      const y = toY(point.y);
      if (index === 0) target.moveTo(x, y);
      else target.lineTo(x, y);
    });
  }
  target.stroke();

  const sorted = drawnPoints.map((point) => point.y).sort((leftValue, rightValue) => leftValue - rightValue);
  const median = sorted[Math.floor(sorted.length / 2)];
  target.strokeStyle = 'rgba(255,255,255,0.28)';
  target.setLineDash([4, 4]);
  target.beginPath();
  target.moveTo(left, toY(median));
  target.lineTo(left + plotWidth, toY(median));
  target.stroke();
  target.setLineDash([]);
}

/** Draws the entire capture as a downsampled envelope and overlays the brush. */
function drawOverview() {
  const { width, height } = fitCanvas(elements.overview, overviewContext);
  const target = overviewContext;
  const text = styleValue('--text-muted', '#888');
  const border = styleValue('--border', '#222');
  const seriesColor = styleValue('--series-this-run', '#4a90d9');
  const brushColor = styleValue('--brand-300', '#ff9494');
  const left = 46;
  const right = 10;
  const top = 8;
  const bottom = 16;
  const plotWidth = Math.max(1, width - left - right);
  const plotHeight = Math.max(1, height - top - bottom);
  target.font = '10px system-ui, sans-serif';
  target.strokeStyle = border;
  target.lineWidth = 1;

  const series = state.yMetric ? seriesOf(state.yMetric) : null;
  if (!series || !series.frames.length) {
    state.overview = null;
    target.fillStyle = text;
    target.textAlign = 'left';
    target.textBaseline = 'top';
    target.fillText('waiting for a series…', left, top + 4);
    return;
  }
  const frames = series.frames;
  const values = series.values;
  const isGauge = model.seriesIsGauge(state.yMetric);
  const captureRange = model.frameRange();
  const firstFrame = isGauge && captureRange.first !== null ? captureRange.first : frames[0];
  const lastFrame =
    isGauge && captureRange.last !== null ? captureRange.last : frames[frames.length - 1];
  const xMin = firstFrame;
  const xMax = lastFrame > xMin ? lastFrame : xMin + 1;
  const stepPoints = isGauge
    ? model.gaugeStepPoints({ metric: state.yMetric, startFrame: xMin, endFrame: lastFrame })
    : null;
  let yMin = Infinity;
  let yMax = -Infinity;
  for (const point of stepPoints || []) {
    if (!Number.isFinite(point.y)) continue;
    if (point.y < yMin) yMin = point.y;
    if (point.y > yMax) yMax = point.y;
  }
  if (!Number.isFinite(yMin) || !Number.isFinite(yMax)) {
    for (const value of values) {
      if (!Number.isFinite(value)) continue;
      if (value < yMin) yMin = value;
      if (value > yMax) yMax = value;
    }
  }
  [yMin, yMax] = paddedRange(yMin, yMax);
  const toX = linearScale(xMin, xMax, left, left + plotWidth);
  const toY = linearScale(yMin, yMax, top + plotHeight, top);

  target.beginPath();
  target.rect(left, top, plotWidth, plotHeight);
  target.stroke();

  target.strokeStyle = seriesColor;
  target.lineWidth = 1;
  if (isGauge) {
    if (stepPoints && stepPoints.length > 1) {
      target.beginPath();
      let previous = stepPoints[0];
      target.moveTo(toX(previous.x), toY(previous.y));
      for (let index = 1; index < stepPoints.length; index += 1) {
        const point = stepPoints[index];
        target.lineTo(toX(point.x), toY(previous.y));
        target.lineTo(toX(point.x), toY(point.y));
        previous = point;
      }
      target.stroke();
    }
  } else if (frames.length <= plotWidth * 2) {
    target.beginPath();
    frames.forEach((frame, offset) => {
      const x = toX(frame);
      const y = toY(values[offset]);
      if (offset === 0) target.moveTo(x, y);
      else target.lineTo(x, y);
    });
    target.stroke();
  } else {
    const bucketCount = Math.max(1, Math.floor(plotWidth));
    const stride = Math.max(1, Math.ceil(frames.length / bucketCount));
    target.beginPath();
    for (let index = 0; index < frames.length; index += stride) {
      const end = Math.min(frames.length, index + stride);
      let low = Infinity;
      let high = -Infinity;
      for (let offset = index; offset < end; offset += 1) {
        const value = values[offset];
        if (!Number.isFinite(value)) continue;
        if (value < low) low = value;
        if (value > high) high = value;
      }
      if (!Number.isFinite(low)) continue;
      const x = toX(frames[index]) + 0.5;
      target.moveTo(x, toY(low));
      target.lineTo(x, toY(high));
    }
    target.stroke();
  }

  if (state.view.set && state.view.start !== null && state.view.end !== null) {
    const first = Math.max(left, Math.min(left + plotWidth, toX(state.view.start)));
    const second = Math.max(left, Math.min(left + plotWidth, toX(state.view.end)));
    const brushLeft = Math.min(first, second);
    const brushRight = Math.max(first, second);
    target.fillStyle = 'rgba(0,0,0,0.45)';
    target.fillRect(left, top, brushLeft - left, plotHeight);
    target.fillRect(brushRight, top, left + plotWidth - brushRight, plotHeight);
    target.strokeStyle = brushColor;
    target.lineWidth = 1;
    target.strokeRect(brushLeft, top, Math.max(1, brushRight - brushLeft), plotHeight);
  }

  target.fillStyle = text;
  target.textBaseline = 'top';
  target.textAlign = 'left';
  target.fillText(formatMetricValue(yMax, state.yMetric), 2, top);
  target.textBaseline = 'bottom';
  target.fillText(formatMetricValue(yMin, state.yMetric), 2, top + plotHeight);
  target.textBaseline = 'bottom';
  target.textAlign = 'left';
  target.fillText(`#${firstFrame}`, left, height - 2);
  target.textAlign = 'right';
  target.fillText(`#${lastFrame}`, left + plotWidth, height - 2);

  state.overview = { left, top, plotWidth, plotHeight, xMin, xMax };
}

/** The frame number under an overview pointer position. */
function overviewFrameAt(x) {
  const geometry = state.overview;
  if (!geometry) return null;
  const fraction = Math.max(0, Math.min(1, (x - geometry.left) / geometry.plotWidth));
  return Math.round(geometry.xMin + fraction * (geometry.xMax - geometry.xMin));
}

/** Sets the brush range in frame numbers. */
function setView(firstFrame, secondFrame) {
  const range = model.frameRange();
  const minimum = range.first;
  const maximum = range.last;
  if (minimum === null || maximum === null) return;
  let low = Math.round(Math.min(firstFrame, secondFrame));
  let high = Math.round(Math.max(firstFrame, secondFrame));
  if (high - low < MIN_VISIBLE_FRAMES) {
    const padding = Math.ceil(MIN_VISIBLE_FRAMES / 2);
    low -= padding;
    high += padding;
  }
  low = Math.max(minimum, Math.min(maximum, low));
  high = Math.max(minimum, Math.min(maximum, high));
  if (high < low) [low, high] = [high, low];
  state.view = { set: true, start: low, end: high };
  state.dirty = true;
}

/** Returns to the whole capture and lets the timeline follow the newest frame. */
function clearView() {
  state.view = { set: false, start: null, end: null };
  state.timeline.endIndex = null;
  state.dirty = true;
}

// -----------------------------------------------------------------------------
// The timeline
// -----------------------------------------------------------------------------

/** First frame offset whose index is at or after `target`. */
function frameIndexOffsetAtOrAfter(frames, target) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle].index < target) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** The window the timeline shows: the frame indices and their time range. */
function timelineFrames() {
  const frames = state.frames;
  if (!frames.length) return null;
  let startIndex;
  let endIndex;
  if (state.view.set && state.view.start !== null && state.view.end !== null) {
    startIndex = frameIndexOffsetAtOrAfter(frames, state.view.start);
    endIndex = frameIndexOffsetAtOrAfter(frames, state.view.end + 1) - 1;
    if (endIndex < startIndex) return null;
    if (endIndex - startIndex + 1 > KEPT_FRAMES) endIndex = startIndex + KEPT_FRAMES - 1;
  } else {
    const newestIndex = frames.length - 1;
    const count = Math.max(MIN_VISIBLE_FRAMES, Math.min(KEPT_FRAMES, Math.round(state.timeline.frames)));
    endIndex = state.timeline.endIndex === null ? newestIndex : Math.min(newestIndex, state.timeline.endIndex);
    startIndex = Math.max(0, endIndex - count + 1);
    endIndex = Math.min(endIndex, startIndex + count - 1);
  }
  return { startIndex, endIndex, view: { start: frames[startIndex].begin, end: frames[endIndex].end } };
}

/** Keeps the brush or panned window inside the capture. */
function clampTimeline() {
  if (!state.frames.length) return;
  if (state.view.set && state.view.start !== null && state.view.end !== null) {
    const minimum = state.frames[0].index;
    const maximum = state.frames[state.frames.length - 1].index;
    state.view.start = Math.max(minimum, Math.min(maximum, state.view.start));
    state.view.end = Math.max(state.view.start, Math.min(maximum, state.view.end));
    return;
  }
  if (state.timeline.endIndex === null) return;
  const newestIndex = state.frames.length - 1;
  state.timeline.endIndex = Math.max(1, Math.min(newestIndex, state.timeline.endIndex));
  if (state.timeline.endIndex >= newestIndex) state.timeline.endIndex = null;
}

/** A stable colour per scope name. */
function laneColour(name) {
  let hash = 0;
  for (let index = 0; index < name.length; index += 1) hash = (hash * 31 + name.charCodeAt(index)) | 0;
  return `hsl(${Math.abs(hash) % 360} 62% 56%)`;
}

/** Draws the lanes of the frames in the window, Tracy-style. */
function drawTimeline() {
  const { width, height } = fitCanvas(elements.timeline, timelineContext);
  const target = timelineContext;
  state.drawnSpans = [];
  const text = styleValue('--text-muted', '#888');
  const border = styleValue('--border', '#222');
  const windowed = timelineFrames();
  target.font = '11px system-ui, sans-serif';
  if (!windowed) {
    const status = model.timelineStatus();
    const message = status.reason || 'waiting for a frame…';
    target.fillStyle = text;
    target.textAlign = 'left';
    target.textBaseline = 'top';
    target.fillText(message, TIMELINE_PADDING, TIMELINE_PADDING);
    elements.timelineSummary.textContent = '';
    if (elements.timelineMessage) elements.timelineMessage.textContent = status.reason || '';
    return;
  }
  if (elements.timelineMessage) elements.timelineMessage.textContent = '';
  const view = windowed.view;
  const visibleFrames = state.frames.slice(windowed.startIndex, windowed.endIndex + 1);
  const plotLeft = LANE_LABEL_WIDTH;
  const plotWidth = Math.max(1, width - plotLeft - TIMELINE_PADDING);
  const plotTop = 22;
  const plotHeight = Math.max(1, height - plotTop - TIMELINE_PADDING);
  const toX = (nanoseconds) =>
    plotLeft + ((nanoseconds - view.start) / (view.end - view.start || 1)) * plotWidth;

  // Step 1: The frames in the window, as alternating bands with their index
  // above, so a spike can be named by the frame it happened in.
  visibleFrames.forEach((frame, position) => {
    const left = toX(Math.max(frame.begin, view.start));
    const right = toX(Math.min(frame.end, view.end));
    if (position % 2 === 1) {
      target.fillStyle = 'rgba(255,255,255,0.03)';
      target.fillRect(left, plotTop, Math.max(1, right - left), plotHeight);
    }
    target.strokeStyle = 'rgba(255,255,255,0.09)';
    target.beginPath();
    target.moveTo(left, plotTop);
    target.lineTo(left, plotTop + plotHeight);
    target.stroke();
    if (right - left > 44) {
      target.fillStyle = text;
      target.textAlign = 'left';
      target.textBaseline = 'bottom';
      target.fillText(`#${frame.index}`, left + 4, plotTop - 6);
    }
  });

  // Step 2: One lane per scope name that ran in the window, in the order they
  // first ran, so the rows follow what is on screen.
  const laneNames = new Map();
  for (const frame of visibleFrames) {
    for (const span of frame.spans) {
      const name = nodeName(span);
      if (name === 'frame' || laneNames.has(name)) continue;
      laneNames.set(name, laneNames.size);
    }
  }
  const maxLanes = Math.max(1, Math.floor((plotHeight - 4) / LANE_HEIGHT));
  const drawnLanes = Math.min(laneNames.size, maxLanes);
  for (const [name, lane] of laneNames) {
    if (lane >= drawnLanes) break;
    const y = plotTop + lane * LANE_HEIGHT + LANE_HEIGHT / 2;
    target.fillStyle = laneColour(name);
    target.fillRect(TIMELINE_PADDING, y - 3, 6, 6);
    target.fillStyle = text;
    target.textAlign = 'left';
    target.textBaseline = 'middle';
    target.fillText(name.length > 30 ? `${name.slice(0, 29)}…` : name, TIMELINE_PADDING + 12, y);
  }

  // Step 3: The spans themselves, clipped to the window and to the lanes that
  // fit; the spans of the lanes below are counted, not drawn.
  let hiddenSpans = 0;
  for (const frame of visibleFrames) {
    for (const span of frame.spans) {
      const name = nodeName(span);
      if (name === 'frame') continue;
      const lane = laneNames.get(name);
      if (lane === undefined) continue;
      if (lane >= drawnLanes) {
        hiddenSpans += 1;
        continue;
      }
      if (span.e < view.start || span.b > view.end) continue;
      const left = toX(Math.max(span.b, view.start));
      const right = toX(Math.min(span.e, view.end));
      const y = plotTop + lane * LANE_HEIGHT + 2;
      target.fillStyle = laneColour(name);
      target.fillRect(left, y, Math.max(1, right - left), LANE_HEIGHT - 4);
      state.drawnSpans.push({ name, left, right, y, span });
    }
  }

  // Step 4: The hovered span, outlined, with its name and time above the lanes.
  if (state.hover) {
    const outline = styleValue('--text-primary', '#fff');
    target.strokeStyle = outline;
    target.lineWidth = 1;
    target.strokeRect(state.hover.left, state.hover.y, Math.max(1, state.hover.right - state.hover.left), LANE_HEIGHT - 4);
    target.fillStyle = outline;
    target.textAlign = 'left';
    target.textBaseline = 'top';
    const milliseconds = (state.hover.span.e - state.hover.span.b) / 1e6;
    target.fillText(`${state.hover.name}  ${milliseconds.toFixed(3)} ms`, plotLeft, 4);
  }

  target.strokeStyle = border;
  target.lineWidth = 1;
  target.strokeRect(plotLeft, plotTop, plotWidth, plotHeight);
  elements.timelineSummary.textContent =
    `${visibleFrames.length} frames in view · ${laneNames.size} lanes` +
    (hiddenSpans ? ` · ${hiddenSpans} spans below the visible lanes` : '');
}

// -----------------------------------------------------------------------------
// Render graph markers and panel
// -----------------------------------------------------------------------------

let renderGraphMarkersSignature = '';
let renderGraphPanelSignature = '';

/** Rebuilds the per-surface graph markers above the timeline when they change. */
function updateRenderGraphMarkers() {
  const versions = model.renderGraphVersions();
  const selected = state.renderGraphSelection;
  const signature = `${selected ? `${selected.surface}:${selected.frame}` : ''}|${versions
    .map((version) => `${version.surface}:${version.frame}:${version.captured ? 1 : 0}:${version.summary}`)
    .join('|')}`;
  if (signature === renderGraphMarkersSignature) return;
  renderGraphMarkersSignature = signature;
  elements.renderGraphMarkers.replaceChildren();
  elements.renderGraphMarkers.hidden = versions.length === 0;
  if (!versions.length) return;
  const range = model.frameRange();
  const first = range.first ?? 0;
  const last = range.last ?? first;
  const span = Math.max(1, last - first);
  for (const surface of model.renderGraphSurfaceIds()) {
    const row = document.createElement('div');
    row.className = 'render-graph-marker-row';
    const label = document.createElement('span');
    label.className = 'render-graph-marker-label';
    label.textContent = `surface ${surface}`;
    const track = document.createElement('div');
    track.className = 'render-graph-marker-track';
    for (const version of model.renderGraphVersionsForSurface(surface)) {
      const marker = document.createElement('button');
      marker.type = 'button';
      marker.className = 'render-graph-marker';
      marker.textContent = `#${version.frame}`;
      marker.title = version.summary || '';
      marker.dataset.surface = String(surface);
      marker.dataset.frame = String(version.frame);
      const percent = first === last ? 50 : ((version.frame - first) / span) * 100;
      marker.style.left = `${Math.max(0, Math.min(100, percent))}%`;
      if (selected && selected.surface === surface && selected.frame === version.frame) {
        marker.classList.add('active');
      }
      marker.addEventListener('click', () => openRenderGraphPanel(surface, version.frame));
      track.append(marker);
    }
    row.append(label, track);
    elements.renderGraphMarkers.append(row);
  }
}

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
  updateRenderGraphMarkers();
  state.dirty = true;
}

/** Hides the graph panel. */
function closeRenderGraphPanel() {
  state.renderGraphPanelOpen = false;
  elements.renderGraphPanel.hidden = true;
  renderGraphMarkersSignature = '';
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

/** Updates the numbers beside the charts and the side lists. */
function updateText() {
  const series = state.yMetric ? seriesOf(state.yMetric) : null;
  const values = series?.values || [];
  if (values.length) {
    const tail = values.slice(-Math.min(values.length, 500));
    const mean = tail.reduce((total, value) => total + value, 0) / tail.length;
    elements.stats.textContent =
      `${values.length.toLocaleString()} samples of ${state.yMetric} · last ${formatMetricValue(values[values.length - 1], state.yMetric)} · ` +
      `mean ${formatMetricValue(mean, state.yMetric)}`;
  } else {
    elements.stats.textContent = '';
  }

  // The legend names the series the chart actually drew.
  elements.legend.replaceChildren();
  const legendItem = (colour, label) => {
    const item = document.createElement('span');
    const swatch = document.createElement('i');
    swatch.style.background = colour;
    item.append(swatch, document.createTextNode(label));
    return item;
  };
  if (state.yMetric) elements.legend.append(legendItem(styleValue('--series-this-run', '#4a90d9'), state.yMetric));

  // The scopes are named when they are drawn: a node's name comes from the
  // span tables, and a v2 frame may carry its own scope summary without spans.
  state.scopes = state.lastFrameSpans.length
    ? scopeTotals(state.lastFrameSpans)
    : state.lastFrameSummaryScopes;
  elements.frameSummary.textContent = state.lastFrameMilliseconds
    ? `frame ${state.lastFrameMilliseconds.toFixed(2)} ms, ${state.scopes.length} scopes`
    : 'waiting for a frame…';

  // Rebuild the lists with text nodes, so a scope name is never parsed as HTML.
  elements.scopes.replaceChildren();
  if (!state.scopes.length) {
    elements.scopes.append(listItem('no scopes yet', ''));
  } else {
    for (const scope of state.scopes) elements.scopes.append(listItem(scope.name, `${scope.milliseconds.toFixed(3)} ms`));
  }

  // The GPU passes, from the last sample of each pass's series.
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

  // Channel states, gathered or missing with the reason the engine gave.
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
      (state.droppedSpans ? ` · ${state.droppedSpans.toLocaleString()} spans dropped` : '') +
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
  if (!state.paused && state.dirty && timestamp - state.drawnAt >= DRAW_INTERVAL_MS) {
    state.dirty = false;
    state.drawnAt = timestamp;
    clampTimeline();
    drawOverview();
    drawChart();
    drawTimeline();
    updateText();
    updateRenderGraphMarkers();
    renderRenderGraphPanel();
  }
  window.requestAnimationFrame(tick);
}

// -----------------------------------------------------------------------------
// Timeline interaction
// -----------------------------------------------------------------------------

/** The drawn span under a pointer position, if any. */
function spanAt(x, y) {
  for (const drawn of state.drawnSpans) {
    if (x < drawn.left - 1 || x > drawn.right + 1) continue;
    if (y < drawn.y || y > drawn.y + LANE_HEIGHT - 4) continue;
    return drawn;
  }
  return null;
}

/** The plot width of the timeline, in CSS pixels. */
function timelinePlotWidth() {
  return Math.max(1, elements.timeline.clientWidth - LANE_LABEL_WIDTH - TIMELINE_PADDING);
}

/** Brushes the overview to a timeline frame-offset range. */
function setViewToFrameOffsets(startIndex, endIndex) {
  const frames = state.frames;
  if (!frames.length) return;
  const first = Math.max(0, Math.min(frames.length - 1, startIndex));
  const last = Math.max(first, Math.min(frames.length - 1, endIndex));
  setView(frames[first].index, frames[last].index);
}

/** Zooms the timeline around the pointer. */
function zoomTimeline(direction, pointerX) {
  const windowed = timelineFrames();
  if (!windowed) return;
  const fraction = Math.max(0, Math.min(1, (pointerX - LANE_LABEL_WIDTH) / timelinePlotWidth()));
  const count = windowed.endIndex - windowed.startIndex + 1;
  const anchorIndex = windowed.startIndex + fraction * (count - 1);
  const next = Math.max(
    MIN_VISIBLE_FRAMES,
    Math.min(KEPT_FRAMES, Math.round(count * (direction > 0 ? 1.25 : 0.8))),
  );
  const startIndex = Math.round(anchorIndex - fraction * (next - 1));
  setViewToFrameOffsets(startIndex, startIndex + next - 1);
}

elements.timeline.addEventListener(
  'wheel',
  (event) => {
    event.preventDefault();
    zoomTimeline(event.deltaY > 0 ? -1 : 1, event.offsetX);
  },
  { passive: false },
);

elements.timeline.addEventListener('mousedown', (event) => {
  const windowed = timelineFrames();
  if (!windowed) return;
  state.timeline.drag = { x: event.offsetX, startIndex: windowed.startIndex, endIndex: windowed.endIndex };
});

elements.timeline.addEventListener('mouseup', () => {
  state.timeline.drag = null;
});

elements.timeline.addEventListener('mouseleave', () => {
  state.timeline.drag = null;
  state.hover = null;
  state.dirty = true;
});

elements.timeline.addEventListener('mousemove', (event) => {
  const drag = state.timeline.drag;
  if (drag) {
    const count = drag.endIndex - drag.startIndex + 1;
    const movedFrames = Math.round(((event.offsetX - drag.x) / timelinePlotWidth()) * count);
    setViewToFrameOffsets(drag.startIndex - movedFrames, drag.endIndex - movedFrames);
    return;
  }
  const hovered = spanAt(event.offsetX, event.offsetY);
  if (hovered !== state.hover) {
    state.hover = hovered;
    state.dirty = true;
  }
});

elements.timeline.addEventListener('dblclick', clearView);

elements.overview.addEventListener('mousedown', (event) => {
  if (!state.overview) return;
  const frame = overviewFrameAt(event.offsetX);
  if (frame === null) return;
  state.overviewDrag = { anchor: frame };
  setView(frame, frame);
});

elements.overview.addEventListener('mousemove', (event) => {
  if (!state.overviewDrag) return;
  const frame = overviewFrameAt(event.offsetX);
  if (frame === null) return;
  setView(state.overviewDrag.anchor, frame);
});

window.addEventListener('mouseup', () => {
  state.overviewDrag = null;
  state.timeline.drag = null;
});

elements.overview.addEventListener('dblclick', clearView);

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

/** Resets the model and pickers before a new capture source starts. */
function beginCapture(mode) {
  if (mode === 'whole-file') model.beginWholeFile();
  else model.beginStream();
  state.overview = null;
  state.drawnSpans = [];
  state.hover = null;
  state.timeline = model.timeline;
  state.loadedFilePath = null;
  state.renderGraphSelection = null;
  state.renderGraphPanelOpen = false;
  elements.renderGraphPanel.hidden = true;
  renderGraphMarkersSignature = '';
  renderGraphPanelSignature = '';
  state.dirty = true;
  refreshSeriesOptions();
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
  const spans = elements.spans.checked ? 1 : 0;
  const query = isFile
    ? `source=file&file=${encodeURIComponent(value)}&spans=${spans}`
    : `source=stream&port=${encodeURIComponent(value || '9090')}&spans=${spans}`;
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
  refreshSeriesOptions();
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
elements.series.addEventListener('change', () => {
  state.yMetric = elements.series.value || null;
  if (elements.chartTitle) elements.chartTitle.textContent = state.yMetric || 'Capture chart';
  state.dirty = true;
});
elements.xAxis.addEventListener('change', () => {
  state.xMetric = elements.xAxis.value || null;
  state.dirty = true;
});
elements.spans.addEventListener('change', () => {
  // The relay filters spans per request, so a change needs a new connection.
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
  updateRenderGraphMarkers();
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
  updateRenderGraphMarkers();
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
refreshSeriesOptions();
void loadCaptureFiles();
void openCaptureFromQuery();
window.setInterval(() => void loadCaptureFiles(), CAPTURE_FILES_POLL_MS);
window.requestAnimationFrame(tick);

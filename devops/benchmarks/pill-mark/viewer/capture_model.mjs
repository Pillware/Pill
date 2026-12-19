// The live capture page's data model: records, series, frames, scopes and
// channels, kept free of the DOM so Node can check it.
//
// A capture is either streamed from `/api/live` (rolling limits keep a long
// run addressable) or loaded whole from `/api/capture` or a dropped file
// (nothing is trimmed). Both paths ingest the same newline-delimited JSON
// records: pill-capture version 2 tables, frames, late values, scopes and
// spans.

export const MAX_SERIES_SAMPLES = 1000000;
export const MAX_FRAMES = 50000;
export const MAX_KEPT_SPANS = 600000;
export const MAX_SPANS_PER_FRAME = 4000;
export const MAXIMUM_RENDER_GRAPHS = 1000;
export const WHOLE_FILE_MAXIMUM_BYTES = 64 * 1024 * 1024;
export const WHOLE_FILE_BUDGET_LABEL = '64 MiB';

/** A short human size for a whole-file message. */
export function byteSizeText(sizeBytes) {
  if (sizeBytes < 1024) return `${sizeBytes} bytes`;
  if (sizeBytes < 1024 * 1024) return `${(sizeBytes / 1024).toFixed(1)} KiB`;
  return `${(sizeBytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/** The refusal text when `sizeBytes` is over the whole-file budget, else null. */
export function wholeFileBudgetRefusal(sizeBytes, limitBytes = WHOLE_FILE_MAXIMUM_BYTES) {
  if (!Number.isFinite(sizeBytes) || sizeBytes <= limitBytes) return null;
  const limit = limitBytes === WHOLE_FILE_MAXIMUM_BYTES ? WHOLE_FILE_BUDGET_LABEL : byteSizeText(limitBytes);
  return `the capture is ${byteSizeText(sizeBytes)}; the whole-file view loads up to ${limit}`;
}

/** First offset in an ascending frame array at or after `target`. */
export function frameOffsetAtOrAfter(frames, target) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle] < target) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** First offset in an ascending frame array after `target`. */
function frameOffsetAfter(frames, target) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle] <= target) low = middle + 1;
    else high = middle;
  }
  return low;
}

function formatGraphNumber(value) {
  if (!Number.isFinite(value)) return '0';
  return String(Math.round(value * 1000) / 1000);
}

/** The surface object a render graph document carries for `surface`. */
function graphSurfaceDocument(document, surface) {
  if (!document || typeof document !== 'object' || !Array.isArray(document.surfaces)) return null;
  return (
    document.surfaces.find(
      (entry) => entry && typeof entry === 'object' && entry.surface_id === surface,
    ) || null
  );
}

/** The counts and bytes-per-pixel one graph document reports. */
function renderGraphStats(surfaceDocument) {
  const nodes = Array.isArray(surfaceDocument?.nodes) ? surfaceDocument.nodes : [];
  const bytesPerPixel = Number(surfaceDocument?.bytes_per_pixel);
  return {
    nodeCount: nodes.length,
    droppedCount: nodes.filter((node) => node && node.state === 'dropped').length,
    bytesPerPixel: Number.isFinite(bytesPerPixel) ? bytesPerPixel : 0,
  };
}

/** One-line summary of a graph version against the previous version. */
function renderGraphChangeSummary(version, previous) {
  const stats = version.stats;
  if (!previous) {
    return `first graph: ${stats.nodeCount} nodes, ${stats.droppedCount} dropped, ${formatGraphNumber(
      stats.bytesPerPixel,
    )} bytes per pixel`;
  }
  const nodeDelta = stats.nodeCount - previous.stats.nodeCount;
  const droppedDelta = stats.droppedCount - previous.stats.droppedCount;
  const nodeText =
    nodeDelta === 0
      ? `${stats.nodeCount} nodes`
      : `${nodeDelta > 0 ? '+' : ''}${nodeDelta} node${Math.abs(nodeDelta) === 1 ? '' : 's'}`;
  const droppedText =
    droppedDelta === 0
      ? `${stats.droppedCount} dropped`
      : `${droppedDelta > 0 ? '+' : ''}${droppedDelta} dropped`;
  const bytesText =
    stats.bytesPerPixel === previous.stats.bytesPerPixel
      ? `${formatGraphNumber(stats.bytesPerPixel)} bytes per pixel`
      : `bytes per pixel ${formatGraphNumber(previous.stats.bytesPerPixel)} -> ${formatGraphNumber(
          stats.bytesPerPixel,
        )}`;
  return `${nodeText}, ${droppedText}, ${bytesText}`;
}

export class CaptureModel {
  constructor() {
    this.reset('stream');
  }

  /** Clears the capture state for a new source. */
  reset(mode = 'stream') {
    this.mode = mode;
    this.callSites = new Map();
    this.nodeCallSites = new Map();
    this.nodeParents = new Map();
    this.nodes = new Map();
    this.metrics = new Map();
    this.channels = new Map();
    this.header = null;
    this.frameNode = null;
    this.series = new Map();
    this.frames = [];
    this.keptSpanCount = 0;
    this.spanTrimCursor = 0;
    this.pendingSpans = [];
    this.lastFrameSpans = [];
    this.lastFrameSummaryScopes = [];
    this.scopes = [];
    this.lastFrameMilliseconds = 0;
    this.droppedSpans = 0;
    this.receivedLines = 0;
    this.lastRecordAt = 0;
    this.frameRecordCount = 0;
    this.spanRecordCount = 0;
    this.renderGraphCount = 0;
    this.renderGraphKeptCount = 0;
    this.renderGraphDroppedCount = 0;
    this.renderGraphCapReached = false;
    this.renderGraphs = new Map();
    this.renderGraphsBySurface = new Map();
    this.captureEnded = false;
    this.endRecord = null;
    this.yMetric = null;
    this.xMetric = null;
    this.view = { set: false, start: null, end: null };
    this.timeline = { frames: 120, endIndex: null };
    this.dirty = true;
    return this;
  }

  /** Starts a streamed capture; a reconnect with `reset` false keeps its data. */
  beginStream(reset = true) {
    if (reset || this.mode !== 'stream') return this.reset('stream');
    this.mode = 'stream';
    return this;
  }

  /** Starts a whole-file capture with every rolling limit disabled. */
  beginWholeFile() {
    return this.reset('whole-file');
  }

  /** Marks the end of the capture (an `end` record also does this). */
  finishCapture() {
    this.captureEnded = true;
    this.dirty = true;
    return {
      frames: this.frames.length,
      series: this.series.size,
      lines: this.receivedLines,
      ended: this.endRecord !== null,
    };
  }

  /** Handles one newline-delimited record; returns the parsed record or null. */
  handleRecordLine(text) {
    if (!text) return null;
    let record;
    try {
      record = JSON.parse(text);
    } catch {
      return null;
    }
    this.receivedLines += 1;
    this.lastRecordAt = Date.now();
    if (record.kind === 'header') {
      this.header = record;
    } else if (record.kind === 'metric' && typeof record.id === 'number') {
      this.metrics.set(record.id, record);
      const name = record.name || `metric ${record.id}`;
      const existing = this.series.get(name);
      if (existing) existing.type = record.type === 'gauge' ? 'gauge' : 'histogram';
    } else if (record.kind === 'channel' && typeof record.name === 'string') {
      this.channels.set(record.name, {
        name: record.name,
        state: record.state || 'unknown',
        reason: record.reason || '',
      });
    } else if (record.kind === 'call_site') {
      this.callSites.set(record.id, record.name);
      for (const [node, callSite] of this.nodeCallSites) {
        if (callSite !== record.id) continue;
        this.nodes.set(node, record.name);
        if (record.name === 'frame' && !this.nodeParents.get(node)) this.frameNode = node;
      }
    } else if (record.kind === 'scope_node' && typeof record.node === 'number') {
      if (typeof record.parent === 'number') this.nodeParents.set(record.node, record.parent);
      if (typeof record.call_site === 'number') this.nodeCallSites.set(record.node, record.call_site);
      const name = record.name || this.callSites.get(record.call_site);
      if (name) this.nodes.set(record.node, name);
      if (name === 'frame' && !record.parent) this.frameNode = record.node;
    } else if (record.kind === 'span') {
      this.onSpan(record);
    } else if (record.kind === 'frame' && typeof record.n === 'number') {
      this.frameRecordCount += 1;
      if (Array.isArray(record.values)) this.onFrameValues(record.values, record.n);
      this.commitFrame(record.n, record.t_ns);
      this.lastFrameSummaryScopes = this.scopeSummary(record.scopes);
      this.dirty = true;
    } else if (record.kind === 'late_values' && typeof record.n === 'number') {
      if (Array.isArray(record.values)) this.onFrameValues(record.values, record.n);
    } else if (record.kind === 'dropped' && typeof record.total === 'number') {
      this.droppedSpans = record.total;
    } else if (record.kind === 'render_graph') {
      this.onRenderGraph(record);
    } else if (record.kind === 'end') {
      this.captureEnded = true;
      this.endRecord = record;
    }
    return record;
  }

  /** The name of one scope node, from its node table or its call-site table. */
  nodeNameForId(node) {
    return (
      this.nodes.get(node) ||
      this.callSites.get(this.nodeCallSites.get(node)) ||
      this.callSites.get(node) ||
      `node ${node}`
    );
  }

  /** The name of the scope node a span recorded. */
  nodeName(span) {
    return this.nodeNameForId(span.n);
  }

  /** Builds the sidebar's scope totals from a v2 frame's scope summary rows. */
  scopeSummary(rows) {
    const scopes = [];
    for (const row of rows || []) {
      if (!Array.isArray(row) || row.length < 4) continue;
      const name = this.nodeNameForId(row[0]);
      if (name === 'frame') continue;
      scopes.push({ name, milliseconds: Number(row[2]) || 0 });
    }
    return scopes.sort((left, right) => right.milliseconds - left.milliseconds);
  }

  /** The series of `metric`, created when `create` is set. */
  seriesOf(metric, create = false) {
    let series = this.series.get(metric);
    if (!series && create) {
      series = { frames: [], values: [], nextFrame: 0, type: 'histogram' };
      this.series.set(metric, series);
    }
    return series;
  }

  /** Whether a metric series draws as a carry-forward step line. */
  seriesIsGauge(metric) {
    const series = metric ? this.series.get(metric) : null;
    return series?.type === 'gauge';
  }

  /** Appends or updates one per-frame series sample, keeping frame order. */
  appendSeriesSample(metric, frame, value, type = 'histogram') {
    const existed = this.series.has(metric);
    const series = this.seriesOf(metric, true);
    series.type = type;
    let index = series.frames.length - 1;
    if (index >= 0 && series.frames[index] === frame) {
      series.values[index] = value;
    } else if (index < 0 || series.frames[index] < frame) {
      series.frames.push(frame);
      series.values.push(value);
    } else {
      const low = frameOffsetAtOrAfter(series.frames, frame);
      if (series.frames[low] === frame) series.values[low] = value;
      else {
        series.frames.splice(low, 0, frame);
        series.values.splice(low, 0, value);
      }
    }
    series.nextFrame = Math.max(series.nextFrame, frame + 1);
    if (this.mode !== 'whole-file' && series.frames.length > MAX_SERIES_SAMPLES) {
      const excess = series.frames.length - MAX_SERIES_SAMPLES;
      series.frames.splice(0, excess);
      series.values.splice(0, excess);
    }
    if (!existed && !this.yMetric) this.yMetric = metric;
    this.dirty = true;
  }

  /** Handles a v2 frame or late-values value list, gauges and histograms alike. */
  onFrameValues(values, frame) {
    for (const value of values) {
      if (!Array.isArray(value) || value.length < 2) continue;
      const definition = this.metrics.get(value[0]);
      if (!definition) continue;
      const type = definition.type === 'gauge' ? 'gauge' : 'histogram';
      const label = value.length >= 3 ? value[1] : null;
      const number = Number(value.length >= 3 ? value[2] : value[1]);
      if (!Number.isFinite(number)) continue;
      let name = definition.name || `metric ${value[0]}`;
      if (label !== null) {
        name += definition.label ? `{${definition.label}=${label}}` : `{${label}}`;
      }
      this.appendSeriesSample(name, frame, number, type);
    }
  }

  /** Collects a span; a `frame` marker closes the frame when the capture has one. */
  onSpan(span) {
    this.spanRecordCount += 1;
    if (this.mode === 'whole-file' || this.pendingSpans.length < MAX_SPANS_PER_FRAME) {
      this.pendingSpans.push(span);
    }
    if (this.frameNode !== null && span.n === this.frameNode) {
      this.commitFrame(null, span.e);
    }
  }

  /** Stores one render graph record, merging a detail document over structure. */
  onRenderGraph(record) {
    this.renderGraphCount += 1;
    if (!record || typeof record !== 'object') return;
    const frame = Number(record.n);
    const surface = Number(record.surface);
    if (!Number.isInteger(frame) || frame < 0) return;
    if (!Number.isInteger(surface) || surface < 0) return;
    const graph = record.graph;
    if (!graph || typeof graph !== 'object' || Array.isArray(graph)) return;
    const surfaceDocument = graphSurfaceDocument(graph, surface);
    if (!surfaceDocument) return;
    const key = `${surface}:${frame}`;
    const captured = Boolean(surfaceDocument.captured);
    const existing = this.renderGraphs.get(key);
    if (existing) {
      if (!existing.captured && captured) {
        existing.document = graph;
        existing.surfaceDocument = surfaceDocument;
        existing.captured = true;
        existing.stats = renderGraphStats(surfaceDocument);
        this.recomputeRenderGraphSummaries(surface);
        this.dirty = true;
      }
      return;
    }
    if (this.renderGraphKeptCount >= MAXIMUM_RENDER_GRAPHS) {
      this.renderGraphCapReached = true;
      this.renderGraphDroppedCount += 1;
      return;
    }
    const version = {
      surface,
      frame,
      document: graph,
      surfaceDocument,
      captured,
      stats: renderGraphStats(surfaceDocument),
      summary: '',
    };
    this.renderGraphs.set(key, version);
    this.renderGraphKeptCount = this.renderGraphs.size;
    let versions = this.renderGraphsBySurface.get(surface);
    if (!versions) {
      versions = [];
      this.renderGraphsBySurface.set(surface, versions);
    }
    let offset = versions.length;
    for (let index = 0; index < versions.length; index += 1) {
      if (versions[index].frame > frame) {
        offset = index;
        break;
      }
    }
    const previous = offset > 0 ? versions[offset - 1] : null;
    versions.splice(offset, 0, version);
    version.summary = renderGraphChangeSummary(version, previous);
    if (offset + 1 < versions.length) {
      versions[offset + 1].summary = renderGraphChangeSummary(versions[offset + 1], version);
    }
    this.dirty = true;
  }

  /** Recomputes one surface's version summaries in frame order. */
  recomputeRenderGraphSummaries(surface) {
    const versions = this.renderGraphsBySurface.get(surface) || [];
    let previous = null;
    for (const version of versions) {
      version.summary = renderGraphChangeSummary(version, previous);
      previous = version;
    }
  }

  /** All stored render graph versions, ordered by frame and surface. */
  renderGraphVersions() {
    const versions = [];
    for (const surfaceVersions of this.renderGraphsBySurface.values()) {
      versions.push(...surfaceVersions);
    }
    return versions.sort(
      (left, right) => left.frame - right.frame || left.surface - right.surface,
    );
  }

  /** Surface ids that have stored render graph versions. */
  renderGraphSurfaceIds() {
    return [...this.renderGraphsBySurface.keys()].sort((left, right) => left - right);
  }

  /** One surface's graph versions in frame order. */
  renderGraphVersionsForSurface(surface) {
    return [...(this.renderGraphsBySurface.get(surface) || [])];
  }

  /** The stored graph version for one surface and change frame. */
  renderGraphAt(surface, frame) {
    return this.renderGraphs.get(`${surface}:${frame}`) || null;
  }

  /** Every surface's stored graph versions at one change frame. */
  renderGraphsAtFrame(frame) {
    return this.renderGraphVersions().filter((version) => version.frame === frame);
  }

  /** The latest graph version overall, or for one surface. */
  latestRenderGraph(surface = null) {
    if (surface !== null) {
      const versions = this.renderGraphsBySurface.get(surface);
      return versions && versions.length ? versions[versions.length - 1] : null;
    }
    const versions = this.renderGraphVersions();
    return versions.length ? versions[versions.length - 1] : null;
  }

  /** Whether the capture kept any render graph version. */
  hasRenderGraphs() {
    return this.renderGraphKeptCount > 0;
  }

  /** Counts the page reports for the stored graph versions and the cap. */
  renderGraphCapInfo() {
    return {
      maximum: MAXIMUM_RENDER_GRAPHS,
      received: this.renderGraphCount,
      kept: this.renderGraphKeptCount,
      dropped: this.renderGraphDroppedCount,
      capped: this.renderGraphCapReached,
    };
  }

  /** Closes a frame: keeps it for the timeline and updates the readouts. */
  commitFrame(index, endNanoseconds) {
    const spans = this.pendingSpans;
    this.pendingSpans = [];
    const previous = this.frames[this.frames.length - 1];
    if (!spans.length && typeof index === 'number' && previous && previous.index === index) return;
    let begin;
    if (spans.length) {
      begin = spans[0].b;
      for (const span of spans) {
        if (span.b < begin) begin = span.b;
      }
    } else {
      const previousFrame = this.frames[this.frames.length - 1];
      begin = previousFrame ? previousFrame.end : Number.isFinite(endNanoseconds) ? endNanoseconds : 0;
    }
    const end = Number.isFinite(endNanoseconds) ? Math.max(endNanoseconds, begin) : begin;
    this.frames.push({
      index: typeof index === 'number' ? index : previous ? previous.index + 1 : 0,
      begin,
      end,
      spans,
    });
    this.keptSpanCount += spans.length;
    if (this.mode !== 'whole-file') {
      while (this.frames.length > MAX_FRAMES) {
        const removed = this.frames.shift();
        this.keptSpanCount -= removed.spans.length;
        if (this.spanTrimCursor > 0) this.spanTrimCursor -= 1;
      }
      while (this.keptSpanCount > MAX_KEPT_SPANS && this.spanTrimCursor < this.frames.length) {
        const frame = this.frames[this.spanTrimCursor];
        if (frame.spans.length) {
          this.keptSpanCount -= frame.spans.length;
          frame.spans = [];
        }
        this.spanTrimCursor += 1;
      }
    }
    this.lastFrameSpans = spans;
    this.lastFrameMilliseconds = (end - begin) / 1e6;
    this.dirty = true;
  }

  /** Turns one frame's spans into each scope's self time, largest first. */
  scopeTotals(spans) {
    const childTime = new Map();
    for (const span of spans) {
      if (!span.p) continue;
      childTime.set(span.p, (childTime.get(span.p) || 0) + (span.e - span.b));
    }
    const totals = new Map();
    for (const span of spans) {
      const name = this.nodeName(span);
      if (name === 'frame') continue;
      const self = Math.max(0, span.e - span.b - (childTime.get(span.s) || 0));
      totals.set(name, (totals.get(name) || 0) + self);
    }
    return [...totals.entries()]
      .map(([name, nanoseconds]) => ({ name, milliseconds: nanoseconds / 1e6 }))
      .sort((left, right) => right.milliseconds - left.milliseconds)
      .slice(0, 10);
  }

  /** The first and last frame numbers the capture carries, from frames or series. */
  frameRange() {
    if (this.frames.length) {
      return { first: this.frames[0].index, last: this.frames[this.frames.length - 1].index };
    }
    let first = null;
    let last = null;
    for (const series of this.series.values()) {
      if (!series.frames.length) continue;
      const seriesFirst = series.frames[0];
      const seriesLast = series.frames[series.frames.length - 1];
      if (first === null || seriesFirst < first) first = seriesFirst;
      if (last === null || seriesLast > last) last = seriesLast;
    }
    if (first === null) {
      for (const version of this.renderGraphs.values()) {
        if (first === null || version.frame < first) first = version.frame;
        if (last === null || version.frame > last) last = version.frame;
      }
    }
    return { first, last };
  }

  /** The capture's channel-state rows in arrival order. */
  channelRows() {
    return [...this.channels.values()].map((channel) => ({
      name: channel.name,
      state: channel.state,
      reason: channel.reason,
    }));
  }

  /** Whether the timeline has spans, and why it is empty when it does not. */
  timelineStatus() {
    const base = {
      spanRecords: this.spanRecordCount,
      frames: this.frames.length,
      frameRecords: this.frameRecordCount,
    };
    const scopesChannel = this.channels.get('scopes');
    if (scopesChannel && scopesChannel.state === 'missing') {
      return {
        ...base,
        state: 'empty',
        reason: `missing: ${scopesChannel.reason || 'this build has no scope recording'}`,
      };
    }
    const hasSpans =
      this.spanRecordCount > 0 ||
      this.lastFrameSpans.length > 0 ||
      this.lastFrameSummaryScopes.length > 0 ||
      this.frames.some((frame) => frame.spans.length > 0);
    if (hasSpans) return { ...base, state: 'present', reason: null };
    if (this.frames.length > 0 || this.frameRecordCount > 0) {
      return { ...base, state: 'empty', reason: 'no spans recorded' };
    }
    return { ...base, state: 'waiting', reason: null };
  }

  /** The slice of a series inside the view brush, or the whole series. */
  frameRangeOffsets(series) {
    const frames = series.frames;
    if (!this.view.set || this.view.start === null || this.view.end === null) return [0, frames.length];
    const start = frameOffsetAtOrAfter(frames, this.view.start);
    const end = frameOffsetAfter(frames, this.view.end);
    return [start, end];
  }

  /** The selected series' points inside the brush, joined on frame number. */
  chartPoints(options = {}) {
    if (typeof options === 'string') options = { metric: options };
    const metric = options.metric ?? this.yMetric;
    const xMetric = options.xMetric !== undefined ? options.xMetric : this.xMetric;
    const points = [];
    const xLabel = xMetric || 'frame';
    const ySeries = metric ? this.seriesOf(metric) : null;
    if (!ySeries || !ySeries.frames.length) return { points, xLabel };
    const [startOffset, endOffset] = this.frameRangeOffsets(ySeries);
    if (!xMetric) {
      for (let offset = startOffset; offset < endOffset; offset += 1) {
        points.push({ x: ySeries.frames[offset], y: ySeries.values[offset] });
      }
      return { points, xLabel };
    }
    const xSeries = this.seriesOf(xMetric);
    if (!xSeries) return { points, xLabel };
    const xByFrame = new Map();
    xSeries.frames.forEach((frame, offset) => xByFrame.set(frame, xSeries.values[offset]));
    for (let offset = startOffset; offset < endOffset; offset += 1) {
      const frame = ySeries.frames[offset];
      const x = xByFrame.get(frame);
      if (x === undefined || !Number.isFinite(x)) continue;
      points.push({ x, y: ySeries.values[offset] });
    }
    return { points, xLabel };
  }

  /** Step points for a gauge: its change points carried to the viewed range ends. */
  gaugeStepPoints(metricOrOptions, maybeOptions = {}) {
    const options =
      typeof metricOrOptions === 'string'
        ? { ...maybeOptions, metric: metricOrOptions }
        : metricOrOptions || {};
    const metric = options.metric ?? this.yMetric;
    const series = metric ? this.series.get(metric) : null;
    if (!series || !series.frames.length) return [];
    const frames = series.frames;
    const values = series.values;
    const range = this.frameRange();
    let start = options.startFrame;
    let end = options.endFrame;
    if (start === undefined || start === null) {
      start = this.view.set && this.view.start !== null ? this.view.start : range.first ?? frames[0];
    }
    if (end === undefined || end === null) {
      end = this.view.set && this.view.end !== null ? this.view.end : range.last ?? frames[frames.length - 1];
    }
    if (start === null || end === null) {
      start = frames[0];
      end = frames[frames.length - 1];
    }
    if (end < start) [start, end] = [end, start];

    const points = [];
    let lastValue = null;
    const beforeStart = frameOffsetAtOrAfter(frames, start) - 1;
    const previousChange = frames[beforeStart] === start ? -1 : beforeStart;
    if (previousChange >= 0) {
      lastValue = values[previousChange];
      points.push({ x: start, y: lastValue });
    }
    const firstOffset = frameOffsetAtOrAfter(frames, start);
    for (let index = firstOffset; index < frames.length; index += 1) {
      const frame = frames[index];
      if (frame > end) break;
      const value = values[index];
      if (frame === start) {
        if (points.length && points[points.length - 1].x === start) points[points.length - 1].y = value;
        else points.push({ x: start, y: value });
        lastValue = value;
      } else if (lastValue === null || value !== lastValue) {
        points.push({ x: frame, y: value });
        lastValue = value;
      }
    }
    if (lastValue === null) return [];
    const lastPoint = points[points.length - 1];
    if (lastPoint.x < end) points.push({ x: end, y: lastValue });
    return points;
  }
}

/** Creates a capture model for one page or test. */
export function createCaptureModel() {
  return new CaptureModel();
}

// The live capture page's data model: records, series, frames, per-thread
// scope columns and channels, kept free of the DOM so Node can check it.
//
// A capture is either streamed from `/api/live` or loaded whole from
// `/api/capture` or a dropped file. Both paths ingest the same
// newline-delimited JSON records: pill-capture version 3 tables, frames, late
// values and scope batches. Scope batches become growable typed-array columns
// per thread; past the memory budget the oldest frames' scopes are dropped
// while frames and metrics stay. A capture of another format or version is
// refused.

export const MAX_SERIES_SAMPLES = 1000000;
export const MAXIMUM_RENDER_GRAPHS = 1000;
export const WHOLE_FILE_MAXIMUM_BYTES = 64 * 1024 * 1024;
export const WHOLE_FILE_BUDGET_LABEL = '64 MiB';
export const DEFAULT_SCOPE_BUDGET_BYTES = 1024 * 1024 * 1024;
const SCOPE_COLUMN_BYTES = 8 + 8 + 4 + 2 + 4 + 4;
const SCOPE_TEXT_OVERHEAD_BYTES = 16;
const SCOPE_TRIM_TARGET = 0.9;

function scopeTextByteEstimate(text) {
  return SCOPE_TEXT_OVERHEAD_BYTES + text.length * 2;
}

/** One thread's scope columns: begin, end, node, depth, parent, text index. */
export class ThreadScopeColumns {
  constructor() {
    this.count = 0;
    this.committedCount = 0;
    this.capacity = 0;
    this.droppedPrefix = 0;
    this.begin = new Float64Array(0);
    this.end = new Float64Array(0);
    this.node = new Uint32Array(0);
    this.depth = new Uint16Array(0);
    this.parent = new Int32Array(0);
    this.textIndex = new Int32Array(0);
  }

  append(begin, end, node, textIndex) {
    this.ensureCapacity(this.count + 1);
    const row = this.count;
    this.begin[row] = begin;
    this.end[row] = end;
    this.node[row] = node;
    this.depth[row] = 0;
    this.parent[row] = -1;
    this.textIndex[row] = textIndex;
    this.count = row + 1;
    return row;
  }

  ensureCapacity(required) {
    if (required <= this.capacity) return;
    let capacity = this.capacity ? this.capacity * 2 : 256;
    while (capacity < required) capacity *= 2;
    const grow = (old, Type) => {
      const next = new Type(capacity);
      if (this.count) next.set(old.subarray(0, this.count));
      return next;
    };
    this.begin = grow(this.begin, Float64Array);
    this.end = grow(this.end, Float64Array);
    this.node = grow(this.node, Uint32Array);
    this.depth = grow(this.depth, Uint16Array);
    this.parent = grow(this.parent, Int32Array);
    this.textIndex = grow(this.textIndex, Int32Array);
    this.capacity = capacity;
  }

  dropPrefix(amount, scopeTexts) {
    const dropped = Math.min(Math.max(0, amount), this.count);
    if (!dropped) return { dropped: 0, textBytes: 0 };
    let textBytes = 0;
    for (let row = 0; row < dropped; row += 1) {
      const textIndex = this.textIndex[row];
      if (textIndex < 0) continue;
      const text = scopeTexts[textIndex];
      if (typeof text === 'string') {
        textBytes += scopeTextByteEstimate(text);
        scopeTexts[textIndex] = null;
      }
    }
    const remaining = this.count - dropped;
    if (remaining > 0) {
      for (const column of [
        this.begin,
        this.end,
        this.node,
        this.depth,
        this.parent,
        this.textIndex,
      ]) {
        column.copyWithin(0, dropped, this.count);
      }
      for (let row = 0; row < remaining; row += 1) {
        const parent = this.parent[row];
        if (parent >= 0) this.parent[row] = parent >= dropped ? parent - dropped : -1;
      }
    }
    this.count = remaining;
    this.committedCount = Math.max(0, this.committedCount - dropped);
    this.droppedPrefix += dropped;
    return { dropped, textBytes };
  }
}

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
    this.nodeColors = new Map();
    this.nodeNamesExplicit = new Set();
    this.threads = new Map();
    this.scopeStores = new Map();
    this.scopeTexts = [];
    this.scopeTextBytes = 0;
    this.scopeBytes = 0;
    this._scopeBudgetBytes = DEFAULT_SCOPE_BUDGET_BYTES;
    this.scopeTrimFrameOffset = 0;
    this.trimmedScopeRange = { start: null, end: null };
    this.trimmedScopeCount = 0;
    this.pendingThreadStarts = new Map();
    this.pendingThreadBatches = new Map();
    this.pendingFrameMinBegin = null;
    this.nodeStatistics = new Map();
    this.metrics = new Map();
    this.channels = new Map();
    this.header = null;
    this.refusal = null;
    this.frameNode = null;
    this.series = new Map();
    this.seriesRevision = 0;
    this.frames = [];
    this.lastFrameSummaryScopes = [];
    this.lastFrameMilliseconds = 0;
    this.droppedScopes = 0;
    this.droppedScopesByFrame = new Map();
    this.receivedLines = 0;
    this.lastRecordAt = 0;
    this.frameRecordCount = 0;
    this.scopeRecordCount = 0;
    this.renderGraphCount = 0;
    this.renderGraphKeptCount = 0;
    this.renderGraphDroppedCount = 0;
    this.renderGraphCapReached = false;
    this.renderGraphs = new Map();
    this.renderGraphsBySurface = new Map();
    this.captureEnded = false;
    this.endRecord = null;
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
    if (this.refusal) return null;
    this.receivedLines += 1;
    this.lastRecordAt = Date.now();
    if (record.kind === 'header') {
      if (record.format !== 'pill-capture' || record.version !== 3) {
        this.refusal = `unsupported capture: ${record.format ?? 'unknown format'} version ${
          record.version ?? 'unknown version'
        }; this page reads pill-capture version 3`;
        return record;
      }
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
    } else if (record.kind === 'call_site' && typeof record.id === 'number') {
      const callSite = {
        id: record.id,
        name: record.name || '',
        function: record.function || '',
        file: record.file || '',
        line: Number.isFinite(record.line) ? record.line : 0,
        lane: record.lane || '',
        color: typeof record.color === 'number' ? record.color : 0,
      };
      this.callSites.set(record.id, callSite);
      for (const [node, callSiteId] of this.nodeCallSites) {
        if (callSiteId !== record.id) continue;
        if (!this.nodeNamesExplicit.has(node)) this.nodes.set(node, callSite.name);
        if (callSite.name === 'frame' && !this.nodeParents.get(node)) this.frameNode = node;
      }
    } else if (record.kind === 'scope_node' && typeof record.node === 'number') {
      if (typeof record.parent === 'number') this.nodeParents.set(record.node, record.parent);
      if (typeof record.call_site === 'number') this.nodeCallSites.set(record.node, record.call_site);
      if (typeof record.color === 'number') this.nodeColors.set(record.node, record.color);
      const callSiteName = this.callSites.get(record.call_site)?.name;
      const name = record.name || callSiteName;
      if (record.name) this.nodeNamesExplicit.add(record.node);
      if (name) this.nodes.set(record.node, name);
      if (name === 'frame' && !record.parent) this.frameNode = record.node;
    } else if (record.kind === 'thread' && typeof record.id === 'number') {
      this.threads.set(record.id, {
        id: record.id,
        name: record.name || `thread ${record.id}`,
        root: record.root || 'other',
        frameThread: record.root === 'frame',
      });
    } else if (record.kind === 'scope_batch') {
      this.onScopeBatch(record);
    } else if (record.kind === 'frame' && typeof record.n === 'number') {
      this.frameRecordCount += 1;
      if (Array.isArray(record.values)) this.onFrameValues(record.values, record.n);
      this.commitFrame(record.n, record.t_ns);
      this.lastFrameSummaryScopes = this.scopeSummary(record.scope_totals);
      this.dirty = true;
    } else if (record.kind === 'late_values' && typeof record.n === 'number') {
      if (Array.isArray(record.values)) this.onFrameValues(record.values, record.n);
    } else if (record.kind === 'dropped' && typeof record.total === 'number') {
      this.droppedScopes = record.total;
      if (typeof record.n === 'number' && typeof record.count === 'number') {
        this.droppedScopesByFrame.set(
          record.n,
          (this.droppedScopesByFrame.get(record.n) || 0) + record.count,
        );
        const frame = this.findFrame(record.n);
        if (frame) frame.drops = (frame.drops || 0) + record.count;
      }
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
      this.callSites.get(this.nodeCallSites.get(node))?.name ||
      this.callSites.get(node)?.name ||
      `node ${node}`
    );
  }

  /** The name of the scope node a scope recorded. */
  nodeName(scope) {
    return this.nodeNameForId(scope.n);
  }

  /** The explicit `0xRRGGBB` color of a scope node, or `0` for the default. */
  nodeColor(node) {
    return (
      this.nodeColors.get(node) ||
      this.callSites.get(this.nodeCallSites.get(node))?.color ||
      0
    );
  }

  /** The node's name, call-site location and color for tooltips. */
  nodeInfo(node) {
    const callSite =
      this.callSites.get(this.nodeCallSites.get(node)) || this.callSites.get(node) || null;
    return {
      node,
      name: this.nodeNameForId(node),
      function: callSite?.function || '',
      file: callSite?.file || '',
      line: callSite?.line ?? 0,
      lane: callSite?.lane || '',
      color: this.nodeColor(node),
      parent: this.nodeParents.get(node) || 0,
    };
  }

  /** Thread records in display order: frame thread first, then first seen. */
  scopeThreads() {
    return [...this.threads.values()].sort(
      (left, right) => Number(right.frameThread) - Number(left.frameThread),
    );
  }

  ensureThread(threadId) {
    let thread = this.threads.get(threadId);
    if (!thread) {
      thread = { id: threadId, name: `thread ${threadId}`, root: 'other', frameThread: false };
      this.threads.set(threadId, thread);
    }
    return thread;
  }

  ensureScopeStore(threadId) {
    let store = this.scopeStores.get(threadId);
    if (!store) {
      store = new ThreadScopeColumns();
      this.scopeStores.set(threadId, store);
    }
    return store;
  }

  scopeStore(threadId) {
    return this.scopeStores.get(threadId) || null;
  }

  scopeText(textIndex) {
    if (textIndex < 0 || textIndex >= this.scopeTexts.length) return '';
    return this.scopeTexts[textIndex] || '';
  }

  storedScopeCount() {
    let total = 0;
    for (const store of this.scopeStores.values()) total += store.count;
    return total;
  }

  scopeBytesEstimate() {
    return this.scopeBytes;
  }

  get scopeBudgetBytes() {
    return this._scopeBudgetBytes;
  }

  set scopeBudgetBytes(bytes) {
    this.setScopeBudget(bytes);
  }

  setScopeBudget(bytes) {
    if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes < 0) {
      throw new RangeError('scope budget must be a non-negative number of bytes');
    }
    this._scopeBudgetBytes = bytes;
    this.trimScopeBudget();
    this.dirty = true;
    return this;
  }

  scopeBudgetInfo() {
    return {
      budgetBytes: this._scopeBudgetBytes,
      usedBytes: this.scopeBytes,
      scopeCount: this.storedScopeCount(),
      trimmedCount: this.trimmedScopeCount,
      trimmedRange: { ...this.trimmedScopeRange },
    };
  }

  recordNodeStatistic(node, inclusiveNanoseconds) {
    let stats = this.nodeStatistics.get(node);
    if (!stats) {
      stats = { count: 0, totalInclusiveNanoseconds: 0 };
      this.nodeStatistics.set(node, stats);
    }
    stats.count += 1;
    stats.totalInclusiveNanoseconds += inclusiveNanoseconds;
  }

  nodeStatisticsFor(node) {
    const stats = this.nodeStatistics.get(node);
    if (!stats || !stats.count) {
      return { count: 0, totalInclusiveNanoseconds: 0, meanInclusiveNanoseconds: 0 };
    }
    return {
      count: stats.count,
      totalInclusiveNanoseconds: stats.totalInclusiveNanoseconds,
      meanInclusiveNanoseconds: stats.totalInclusiveNanoseconds / stats.count,
    };
  }

  findFrame(index) {
    let low = 0;
    let high = this.frames.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (this.frames[middle].index < index) low = middle + 1;
      else high = middle;
    }
    return low < this.frames.length && this.frames[low].index === index ? this.frames[low] : null;
  }

  get trimmedRange() {
    return this.trimmedScopeRange;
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

  /** The metric table entry for a resolved series name (labels stripped). */
  metricDefinition(metric) {
    const base = String(metric).split('{', 1)[0];
    for (const definition of this.metrics.values()) {
      if (definition.name === base) return definition;
    }
    return null;
  }

  /** Whether a metric series draws as a carry-forward step line. */
  seriesIsGauge(metric) {
    const series = metric ? this.series.get(metric) : null;
    return series?.type === 'gauge';
  }

  /** Appends or updates one per-frame series sample, keeping frame order. */
  appendSeriesSample(metric, frame, value, type = 'histogram') {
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
    this.seriesRevision += 1;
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

  /** Appends one `scope_batch` into its thread's scope columns. */
  onScopeBatch(batch) {
    const ids = Array.isArray(batch.s) ? batch.s : [];
    const nodes = Array.isArray(batch.node) ? batch.node : [];
    const parents = Array.isArray(batch.p) ? batch.p : [];
    const begins = Array.isArray(batch.b) ? batch.b : [];
    const ends = Array.isArray(batch.e) ? batch.e : [];
    const count = Math.min(ids.length, nodes.length, parents.length, begins.length, ends.length);
    if (!count) return;
    const texts = new Map();
    if (Array.isArray(batch.text)) {
      for (const entry of batch.text) {
        if (!Array.isArray(entry) || entry.length < 2) continue;
        if (!Number.isInteger(entry[0]) || typeof entry[1] !== 'string') continue;
        texts.set(entry[0], entry[1]);
      }
    }
    const t0 = Number(batch.t0) || 0;
    const threadId = Number(batch.th) || 0;
    this.ensureThread(threadId);
    const store = this.ensureScopeStore(threadId);
    if (!this.pendingThreadStarts.has(threadId)) {
      this.pendingThreadStarts.set(threadId, store.count);
    }
    const start = store.count;
    for (let index = 0; index < count; index += 1) {
      const begin = t0 + Number(begins[index]);
      const end = t0 + Number(ends[index]);
      const node = Number(nodes[index]) || 0;
      let textIndex = -1;
      const text = texts.get(index);
      if (text !== undefined) {
        textIndex = this.scopeTexts.length;
        this.scopeTexts.push(text);
        const textBytes = scopeTextByteEstimate(text);
        this.scopeTextBytes += textBytes;
        this.scopeBytes += textBytes;
      }
      store.append(begin, end, node, textIndex);
      this.scopeBytes += SCOPE_COLUMN_BYTES;
      this.recordNodeStatistic(node, Math.max(0, end - begin));
      this.pendingFrameMinBegin =
        this.pendingFrameMinBegin === null ? begin : Math.min(this.pendingFrameMinBegin, begin);
      this.scopeRecordCount += 1;
    }
    const batches = this.pendingThreadBatches.get(threadId) || [];
    batches.push({ start, count, ids, parents });
    this.pendingThreadBatches.set(threadId, batches);
    this.dirty = true;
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

  /** Closes a frame: resolves pending parents and depths, then trims old scopes. */
  commitFrame(index, endNanoseconds) {
    const previous = this.frames[this.frames.length - 1];
    const frameIndex =
      typeof index === 'number' ? index : previous ? previous.index + 1 : 0;
    if (
      !this.pendingThreadStarts.size &&
      typeof index === 'number' &&
      previous &&
      previous.index === frameIndex
    ) {
      return;
    }
    const scopeThreads = [];
    for (const [threadId, start] of this.pendingThreadStarts) {
      const store = this.scopeStores.get(threadId);
      if (!store || store.count <= start) continue;
      scopeThreads.push([threadId, start, store.count - start]);
      const batches = this.pendingThreadBatches.get(threadId) || [];
      const rowById = new Map();
      for (const batch of batches) {
        for (let offset = 0; offset < batch.count; offset += 1) {
          rowById.set(batch.ids[offset], batch.start + offset);
        }
      }
      for (const batch of batches) {
        for (let offset = 0; offset < batch.count; offset += 1) {
          const parentId = batch.parents[offset];
          let parentRow = -1;
          if (Number.isFinite(parentId) && parentId !== 0) {
            const resolved = rowById.get(parentId);
            if (resolved !== undefined) parentRow = resolved;
          }
          store.parent[batch.start + offset] = parentRow;
        }
      }
      const depthMemo = new Map();
      const depthOf = (row) => {
        const known = depthMemo.get(row);
        if (known !== undefined) return known;
        const parent = store.parent[row];
        let depth;
        if (parent < 0 || parent === row) depth = 0;
        else if (parent < start) depth = store.depth[parent] + 1;
        else depth = depthOf(parent) + 1;
        depthMemo.set(row, depth);
        return depth;
      };
      for (let row = start; row < store.count; row += 1) {
        store.depth[row] = Math.min(65535, depthOf(row));
      }
      store.committedCount = store.count;
    }
    let scopeCount = 0;
    for (const [, , count] of scopeThreads) scopeCount += count;
    let begin = this.pendingFrameMinBegin;
    if (begin === null) {
      begin = previous ? previous.end : Number.isFinite(endNanoseconds) ? endNanoseconds : 0;
    }
    const end = Number.isFinite(endNanoseconds) ? Math.max(endNanoseconds, begin) : begin;
    this.pendingThreadStarts.clear();
    this.pendingThreadBatches.clear();
    this.pendingFrameMinBegin = null;
    this.frames.push({
      index: frameIndex,
      begin,
      end,
      drops: this.droppedScopesByFrame.get(frameIndex) || 0,
      scopeCount,
      scopeThreads,
      scopeTrimmed: false,
    });
    this.lastFrameMilliseconds = (end - begin) / 1e6;
    if (scopeCount > 0) this.trimScopeBudget();
    this.dirty = true;
  }

  /** Drops the oldest frames' scopes once their estimated bytes exceed the budget. */
  trimScopeBudget() {
    if (this.scopeBytes <= this._scopeBudgetBytes) return;
    const target = this._scopeBudgetBytes * SCOPE_TRIM_TARGET;
    const dropCounts = new Map();
    let trimmed = false;
    while (this.scopeBytes > target && this.scopeTrimFrameOffset < this.frames.length - 1) {
      const frame = this.frames[this.scopeTrimFrameOffset];
      this.scopeTrimFrameOffset += 1;
      if (!frame || frame.scopeTrimmed || !frame.scopeCount) continue;
      frame.scopeTrimmed = true;
      trimmed = true;
      this.trimmedScopeCount += frame.scopeCount;
      this.scopeBytes -= frame.scopeCount * SCOPE_COLUMN_BYTES;
      for (const [threadId, , count] of frame.scopeThreads || []) {
        dropCounts.set(threadId, (dropCounts.get(threadId) || 0) + count);
      }
      if (this.trimmedScopeRange.start === null || frame.begin < this.trimmedScopeRange.start) {
        this.trimmedScopeRange.start = frame.begin;
      }
      if (this.trimmedScopeRange.end === null || frame.end > this.trimmedScopeRange.end) {
        this.trimmedScopeRange.end = frame.end;
      }
    }
    for (const [threadId, count] of dropCounts) {
      const store = this.scopeStores.get(threadId);
      if (!store) continue;
      const result = store.dropPrefix(count, this.scopeTexts);
      this.scopeBytes -= result.textBytes;
      this.scopeTextBytes = Math.max(0, this.scopeTextBytes - result.textBytes);
    }
    if (this.scopeBytes < 0) this.scopeBytes = 0;
    if (trimmed) this.dirty = true;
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

  /** Whether the timeline has scopes, and why it is empty when it does not. */
  timelineStatus() {
    const base = {
      scopeRecords: this.scopeRecordCount,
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
    const hasScopes =
      this.scopeRecordCount > 0 ||
      this.storedScopeCount() > 0 ||
      this.lastFrameSummaryScopes.length > 0;
    if (hasScopes) return { ...base, state: 'present', reason: null };
    if (this.frames.length > 0 || this.frameRecordCount > 0) {
      return { ...base, state: 'empty', reason: 'no scopes recorded' };
    }
    return { ...base, state: 'waiting', reason: null };
  }
}

/** Creates a capture model for one page or test. */
export function createCaptureModel() {
  return new CaptureModel();
}

// DOM-free timeline layout for the live page: per-thread depth rows, visible
// range queries, level-of-detail merging and hit-testing. Node checks it.

export const THREAD_HEADER_HEIGHT = 20;
export const DEPTH_ROW_HEIGHT = 16;
export const METRIC_CHANNEL_HEIGHT = 18;
export const METRIC_SERIES_HEIGHT = 40;
export const METRIC_SERIES_COLLAPSED_HEIGHT = 18;

/** Builds depth rows, sorted by begin, and per-scope self time per thread. */
export function buildTimelineLayout(model) {
  const threads = [];
  for (const thread of model.scopeThreads()) {
    const store = model.scopeStore(thread.id);
    const selfNanoseconds = store ? new Float64Array(store.count) : new Float64Array(0);
    const buckets = [];
    if (store) {
      for (let row = 0; row < store.count; row += 1) {
        const depth = store.depth[row];
        if (!buckets[depth]) buckets[depth] = [];
        buckets[depth].push(row);
        selfNanoseconds[row] = Math.max(0, store.end[row] - store.begin[row]);
      }
      for (let row = 0; row < store.count; row += 1) {
        const parent = store.parent[row];
        if (parent >= 0 && parent < store.count) {
          const childDuration = Math.max(0, store.end[row] - store.begin[row]);
          selfNanoseconds[parent] = Math.max(0, selfNanoseconds[parent] - childDuration);
        }
      }
    }
    const depths = [];
    for (let depth = 0; depth < buckets.length; depth += 1) {
      const rows = buckets[depth] || [];
      const indices = Uint32Array.from(rows);
      indices.sort(
        (left, right) =>
          store.begin[left] - store.begin[right] ||
          store.end[left] - store.end[right] ||
          left - right,
      );
      const row = { depth, indices };
      if (store) rebuildRowAggregates(store, row);
      depths.push(row);
    }
    threads.push({
      id: thread.id,
      name: thread.name,
      root: thread.root,
      frameThread: thread.frameThread,
      store,
      depths,
      selfNanoseconds,
      scopeCount: store ? store.count : 0,
    });
  }
  return {
    model,
    threads,
    scopeCount: threads.reduce((total, thread) => total + thread.scopeCount, 0),
  };
}

function lowerBoundBegin(store, indices, target) {
  let low = 0;
  let high = indices.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (store.begin[indices[middle]] < target) low = middle + 1;
    else high = middle;
  }
  return low;
}

function rebuildRowAggregates(store, row) {
  const indices = row.indices;
  const prefix = new Float64Array(indices.length + 1);
  let total = 0;
  let maxDuration = 0;
  for (let offset = 0; offset < indices.length; offset += 1) {
    const duration = Math.max(0, store.end[indices[offset]] - store.begin[indices[offset]]);
    total += duration;
    prefix[offset + 1] = total;
    if (duration > maxDuration) maxDuration = duration;
  }
  row.prefix = prefix;
  row.prefixCount = indices.length;
  row.maxDuration = maxDuration;
}

function appendRowAggregates(store, row, previousCount) {
  const indices = row.indices;
  const needed = indices.length + 1;
  if (!row.prefix || row.prefixCount !== previousCount || row.prefix.length < needed) {
    if (!row.prefix || row.prefixCount !== previousCount) {
      rebuildRowAggregates(store, row);
      return;
    }
    let capacity = row.prefix.length || 1;
    while (capacity < needed) capacity *= 2;
    const grown = new Float64Array(capacity);
    grown.set(row.prefix.subarray(0, previousCount + 1));
    row.prefix = grown;
  }
  const prefix = row.prefix;
  let total = prefix[previousCount];
  let maxDuration = row.maxDuration || 0;
  for (let offset = previousCount; offset < indices.length; offset += 1) {
    const duration = Math.max(0, store.end[indices[offset]] - store.begin[indices[offset]]);
    total += duration;
    prefix[offset + 1] = total;
    if (duration > maxDuration) maxDuration = duration;
  }
  row.prefixCount = indices.length;
  row.maxDuration = maxDuration;
}

/** The half-open range of row offsets whose scopes overlap `[start, end]`. */
export function visibleScopeRange(store, row, start, end) {
  const indices = row.indices;
  let first = lowerBoundBegin(store, indices, start);
  if (first > 0 && store.end[indices[first - 1]] > start) first -= 1;
  if (first >= indices.length) return { first, last: first };
  let low = first;
  let high = indices.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (store.begin[indices[middle]] <= end) low = middle + 1;
    else high = middle;
  }
  let last = low;
  if (first < last && store.begin[indices[first]] > end) last = first;
  return { first, last };
}

/**
 * Merges neighboring scopes thinner than one pixel into one block with a
 * count; wider scopes stay their own block.
 */
export function visibleBlocks(store, row, start, end, widthPixels) {
  if (!(end > start) || !(widthPixels > 0)) return [];
  const range = visibleScopeRange(store, row, start, end);
  const nanosecondsPerPixel = (end - start) / widthPixels;
  if (
    row.prefix &&
    row.prefixCount === row.indices.length &&
    row.maxDuration < nanosecondsPerPixel &&
    range.last > range.first
  ) {
    const firstRow = row.indices[range.first];
    const lastRow = row.indices[range.last - 1];
    const count = range.last - range.first;
    return [
      {
        begin: store.begin[firstRow],
        end: store.end[lastRow],
        count,
        firstRow,
        lastRow,
        totalNanoseconds: Math.max(0, row.prefix[range.last] - row.prefix[range.first]),
        merged: count > 1,
      },
    ];
  }
  const blocks = [];
  let pending = null;
  const flush = () => {
    if (pending) {
      blocks.push(pending);
      pending = null;
    }
  };
  for (let offset = range.first; offset < range.last; offset += 1) {
    const rowIndex = row.indices[offset];
    const scopeBegin = store.begin[rowIndex];
    const scopeEnd = store.end[rowIndex];
    const thin = scopeEnd - scopeBegin < nanosecondsPerPixel;
    if (!thin) {
      flush();
      blocks.push({
        begin: scopeBegin,
        end: scopeEnd,
        count: 1,
        firstRow: rowIndex,
        lastRow: rowIndex,
        totalNanoseconds: Math.max(0, scopeEnd - scopeBegin),
        merged: false,
      });
      continue;
    }
    if (!pending) {
      pending = {
        begin: scopeBegin,
        end: scopeEnd,
        count: 1,
        firstRow: rowIndex,
        lastRow: rowIndex,
        totalNanoseconds: Math.max(0, scopeEnd - scopeBegin),
        merged: false,
      };
    } else {
      pending.end = Math.max(pending.end, scopeEnd);
      pending.count += 1;
      pending.lastRow = rowIndex;
      pending.totalNanoseconds += Math.max(0, scopeEnd - scopeBegin);
      pending.merged = true;
    }
  }
  flush();
  return blocks;
}

/** The row index of the scope covering `time` in one depth row, or `-1`. */
export function hitTestScopeRow(store, row, time) {
  const indices = row.indices;
  let low = 0;
  let high = indices.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (store.begin[indices[middle]] <= time) low = middle + 1;
    else high = middle;
  }
  const offset = low - 1;
  if (offset < 0) return -1;
  const rowIndex = indices[offset];
  return store.end[rowIndex] > time ? rowIndex : -1;
}

/**
 * Hit-tests a timeline point: finds the thread row, its depth row, then
 * binary-searches the scope covering the time at `x`.
 */
export function hitTestTimeline(layout, point) {
  const {
    x,
    y,
    viewStart,
    viewEnd,
    plotLeft = 0,
    plotWidth,
    top = 0,
    headerHeight = THREAD_HEADER_HEIGHT,
    rowHeight = DEPTH_ROW_HEIGHT,
    collapsedThreads = null,
  } = point;
  if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
  let cursor = top;
  for (const thread of layout.threads) {
    const collapsed = collapsedThreads ? collapsedThreads.has(thread.id) : false;
    if (y >= cursor && y < cursor + headerHeight) {
      return {
        kind: 'thread',
        threadId: thread.id,
        thread,
        depth: null,
        rowIndex: -1,
        time: null,
      };
    }
    cursor += headerHeight;
    if (collapsed) continue;
    for (let depth = 0; depth < thread.depths.length; depth += 1) {
      if (y >= cursor && y < cursor + rowHeight) {
        if (!(viewEnd > viewStart) || !(plotWidth > 0)) return null;
        const time = viewStart + ((x - plotLeft) / plotWidth) * (viewEnd - viewStart);
        if (time < viewStart || time > viewEnd) return null;
        const row = thread.depths[depth];
        const rowIndex = hitTestScopeRow(thread.store, row, time);
        if (rowIndex < 0) return null;
        const store = thread.store;
        return {
          kind: 'scope',
          threadId: thread.id,
          thread,
          depth,
          rowIndex,
          time,
          node: store.node[rowIndex],
          begin: store.begin[rowIndex],
          end: store.end[rowIndex],
          textIndex: store.textIndex[rowIndex],
          selfNanoseconds: thread.selfNanoseconds[rowIndex],
        };
      }
      cursor += rowHeight;
    }
  }
  return null;
}

function compareRows(store, left, right) {
  return (
    store.begin[left] - store.begin[right] ||
    store.end[left] - store.end[right] ||
    left - right
  );
}

function growSelf(thread, required) {
  if (thread.selfNanoseconds.length >= required) return;
  let capacity = thread.selfNanoseconds.length || 1;
  while (capacity < required) capacity *= 2;
  const next = new Float64Array(capacity);
  next.set(thread.selfNanoseconds);
  thread.selfNanoseconds = next;
}

function mergeSortedRows(store, existing, fresh) {
  const merged = new Array(existing.length + fresh.length);
  let left = 0;
  let right = 0;
  let out = 0;
  while (left < existing.length && right < fresh.length) {
    if (compareRows(store, existing[left], fresh[right]) <= 0) {
      merged[out] = existing[left];
      left += 1;
    } else {
      merged[out] = fresh[right];
      right += 1;
    }
    out += 1;
  }
  while (left < existing.length) {
    merged[out] = existing[left];
    left += 1;
    out += 1;
  }
  while (right < fresh.length) {
    merged[out] = fresh[right];
    right += 1;
    out += 1;
  }
  return merged;
}

/**
 * Keeps a timeline layout updated as frames arrive: only the committed rows
 * added since the last sync are merged into the depth rows, and a thread whose
 * oldest rows were trimmed is rebuilt once.
 */
export class TimelineLayoutCache {
  constructor(model) {
    this.model = model;
    this.byThread = new Map();
    this.version = 0;
    this.layout = { model, threads: [], scopeCount: 0, version: 0 };
  }

  reset() {
    this.byThread.clear();
    this.version += 1;
    this.layout = { model: this.model, threads: [], scopeCount: 0, version: this.version };
  }

  sync() {
    const ordered = [];
    const seen = new Set();
    for (const thread of this.model.scopeThreads()) {
      seen.add(thread.id);
      const store = this.model.scopeStore(thread.id);
      let entry = this.byThread.get(thread.id);
      if (!entry || entry.store !== store) {
        entry = this.rebuildThread(thread, store);
        this.byThread.set(thread.id, entry);
        this.version += 1;
      } else {
        entry.name = thread.name;
        entry.root = thread.root;
        entry.frameThread = thread.frameThread;
        if (this.updateThread(entry, store)) this.version += 1;
      }
      ordered.push(entry);
    }
    if (this.byThread.size !== ordered.length) {
      for (const id of [...this.byThread.keys()]) {
        if (!seen.has(id)) this.byThread.delete(id);
      }
      this.version += 1;
    }
    const previous = this.layout.threads;
    if (
      previous.length !== ordered.length ||
      previous.some((thread, index) => thread !== ordered[index])
    ) {
      this.version += 1;
    }
    this.layout = {
      model: this.model,
      threads: ordered,
      scopeCount: ordered.reduce((total, thread) => total + thread.scopeCount, 0),
      version: this.version,
    };
    return this.layout;
  }

  rebuildThread(thread, store) {
    const scopeCount = store ? store.committedCount : 0;
    const selfNanoseconds = new Float64Array(scopeCount);
    const depthRows = [];
    if (store) {
      for (let row = 0; row < scopeCount; row += 1) {
        selfNanoseconds[row] = Math.max(0, store.end[row] - store.begin[row]);
        const depth = store.depth[row];
        if (!depthRows[depth]) depthRows[depth] = [];
        depthRows[depth].push(row);
      }
      for (let row = 0; row < scopeCount; row += 1) {
        const parent = store.parent[row];
        if (parent >= 0 && parent < scopeCount) {
          const duration = Math.max(0, store.end[row] - store.begin[row]);
          selfNanoseconds[parent] = Math.max(0, selfNanoseconds[parent] - duration);
        }
      }
    }
    const depths = [];
    for (let depth = 0; depth < depthRows.length; depth += 1) {
      const indices = depthRows[depth] || [];
      if (store) indices.sort((left, right) => compareRows(store, left, right));
      const row = { depth, indices };
      if (store) rebuildRowAggregates(store, row);
      depths.push(row);
    }
    return {
      id: thread.id,
      name: thread.name,
      root: thread.root,
      frameThread: thread.frameThread,
      store,
      depths,
      selfNanoseconds,
      scopeCount,
      processedCount: scopeCount,
      droppedPrefix: store ? store.droppedPrefix : 0,
    };
  }

  updateThread(entry, store) {
    if (!store) return false;
    const count = store.committedCount;
    if (entry.droppedPrefix !== store.droppedPrefix || count < entry.processedCount) {
      const fresh = this.rebuildThread(entry, store);
      Object.assign(entry, fresh);
      return true;
    }
    if (count === entry.processedCount) return false;
    const start = entry.processedCount;
    growSelf(entry, count);
    const byDepth = new Map();
    for (let row = start; row < count; row += 1) {
      entry.selfNanoseconds[row] = Math.max(0, store.end[row] - store.begin[row]);
      const depth = store.depth[row];
      let rows = byDepth.get(depth);
      if (!rows) {
        rows = [];
        byDepth.set(depth, rows);
      }
      rows.push(row);
    }
    for (let row = start; row < count; row += 1) {
      const parent = store.parent[row];
      if (parent >= 0 && parent < count) {
        const duration = Math.max(0, store.end[row] - store.begin[row]);
        entry.selfNanoseconds[parent] = Math.max(0, entry.selfNanoseconds[parent] - duration);
      }
    }
    for (const [depth, fresh] of byDepth) {
      fresh.sort((left, right) => compareRows(store, left, right));
      while (entry.depths.length <= depth) {
        entry.depths.push({ depth: entry.depths.length, indices: [] });
      }
      const depthRow = entry.depths[depth];
      const existing = depthRow.indices;
      if (!existing.length) {
        depthRow.indices = fresh;
        rebuildRowAggregates(store, depthRow);
      } else if (compareRows(store, existing[existing.length - 1], fresh[0]) <= 0) {
        const previousCount = existing.length;
        for (const row of fresh) existing.push(row);
        appendRowAggregates(store, depthRow, previousCount);
      } else {
        depthRow.indices = mergeSortedRows(store, existing, fresh);
        rebuildRowAggregates(store, depthRow);
      }
    }
    entry.processedCount = count;
    entry.scopeCount = count;
    return true;
  }
}

/** Creates an incremental layout cache for a capture model. */
export function createTimelineLayoutCache(model) {
  return new TimelineLayoutCache(model);
}

function seriesChannel(model, name) {
  const definition = model.metricDefinition ? model.metricDefinition(name) : null;
  return definition?.channel || 'metrics';
}

/** Channel headers and one row per metric series, honouring collapse state. */
export function buildMetricRows(model, options = {}) {
  const collapsedChannels = options.collapsedChannels || new Set();
  const collapsedSeries = options.collapsedSeries || new Set();
  const groups = new Map();
  for (const [name, series] of model.series) {
    const channel = seriesChannel(model, name);
    if (!groups.has(channel)) groups.set(channel, []);
    groups.get(channel).push({
      name,
      channel,
      type: series.type === 'gauge' ? 'gauge' : 'histogram',
      series,
    });
  }
  const rows = [];
  let height = 0;
  for (const [channel, entries] of groups) {
    const channelCollapsed = collapsedChannels.has(channel);
    rows.push({
      kind: 'channel',
      channel,
      seriesCount: entries.length,
      collapsed: channelCollapsed,
      height: METRIC_CHANNEL_HEIGHT,
    });
    height += METRIC_CHANNEL_HEIGHT;
    if (channelCollapsed) continue;
    for (const entry of entries) {
      const collapsed = collapsedSeries.has(entry.name);
      const rowHeight = collapsed ? METRIC_SERIES_COLLAPSED_HEIGHT : METRIC_SERIES_HEIGHT;
      rows.push({
        kind: 'series',
        channel,
        name: entry.name,
        type: entry.type,
        series: entry.series,
        collapsed,
        height: rowHeight,
      });
      height += rowHeight;
    }
  }
  return { rows, height };
}

/** The capture time of a frame's sample, at the frame's end. */
export function seriesSampleTime(model, frame) {
  const frameRecord = model.findFrame(frame);
  return frameRecord ? frameRecord.end : frame;
}

/** The sample closest in time to `time`, with its change from the previous sample. */
export function nearestSeriesSample(model, series, time) {
  const frames = series.frames;
  const values = series.values;
  if (!frames.length) return null;
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (seriesSampleTime(model, frames[middle]) < time) low = middle + 1;
    else high = middle;
  }
  let index;
  if (low <= 0) index = 0;
  else if (low >= frames.length) index = frames.length - 1;
  else {
    const beforeTime = seriesSampleTime(model, frames[low - 1]);
    const afterTime = seriesSampleTime(model, frames[low]);
    index = time - beforeTime <= afterTime - time ? low - 1 : low;
  }
  const previousValue = index > 0 ? values[index - 1] : null;
  const value = values[index];
  const change =
    previousValue !== null && Number.isFinite(previousValue) && Number.isFinite(value)
      ? value - previousValue
      : null;
  return {
    index,
    frame: frames[index],
    time: seriesSampleTime(model, frames[index]),
    value,
    previousValue,
    change,
  };
}

/**
 * The visible sample window and value range: gauges also count the carried
 * previous value at the left edge.
 */
export function visibleSeriesRange(model, series, start, end) {
  const frames = series.frames;
  const values = series.values;
  if (!frames.length) {
    return { first: 0, last: 0, previous: -1, minimum: null, maximum: null, count: 0 };
  }
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (seriesSampleTime(model, frames[middle]) < start) low = middle + 1;
    else high = middle;
  }
  const first = low;
  low = first;
  high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (seriesSampleTime(model, frames[middle]) <= end) low = middle + 1;
    else high = middle;
  }
  const last = low;
  const previous = first > 0 ? first - 1 : -1;
  let minimum = Infinity;
  let maximum = -Infinity;
  let count = 0;
  for (let index = first; index < last; index += 1) {
    const value = values[index];
    if (!Number.isFinite(value)) continue;
    minimum = Math.min(minimum, value);
    maximum = Math.max(maximum, value);
    count += 1;
  }
  if (
    series.type === 'gauge' &&
    previous >= 0 &&
    Number.isFinite(values[previous]) &&
    (first === last || seriesSampleTime(model, frames[first]) > start)
  ) {
    minimum = Math.min(minimum, values[previous]);
    maximum = Math.max(maximum, values[previous]);
  }
  if (!Number.isFinite(minimum)) {
    return { first, last, previous, minimum: null, maximum: null, count };
  }
  return { first, last, previous, minimum, maximum, count };
}

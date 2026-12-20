// The live page's Tracy-style timeline: a WebGL2 block canvas with a 2D
// overlay for the frame row, thread headers, labels, measure range and
// tooltips. It is driven by the capture model and timeline_layout.mjs.

import {
  DEPTH_ROW_HEIGHT,
  THREAD_HEADER_HEIGHT,
  buildMetricRows,
  createTimelineLayoutCache,
  hitTestTimeline,
  nearestSeriesSample,
  seriesSampleTime,
  visibleBlocks,
  visibleSeriesRange,
} from './timeline_layout.mjs';

export const LABEL_WIDTH = 208;
const RIGHT_PADDING = 10;
const AXIS_HEIGHT = 20;
const OVERVIEW_HEIGHT = 16;
const FRAME_ROW_HEIGHT = 24;
const BOTTOM_PADDING = 10;
const MIN_VIEW_WIDTH_NS = 100;
const DEFAULT_FOLLOW_WIDTH_NS = 100_000_000;
const WHEEL_ZOOM_RATE = 0.0015;
const THREAD_COLORS = [
  '#4c78a8',
  '#f58518',
  '#54a24b',
  '#e45756',
  '#72b7b2',
  '#eeca3b',
  '#b279a2',
  '#ff9da6',
  '#9d755d',
  '#bab0ac',
];
const SERIES_COLORS = [
  '#4a90d9',
  '#e0a23e',
  '#5cbf7a',
  '#d96a6a',
  '#b07ad9',
  '#4fb8b8',
  '#c7c95a',
  '#d97ab8',
  '#8c9bd9',
  '#c08a5a',
];

function clamp(value, minimum, maximum) {
  return Math.max(minimum, Math.min(maximum, value));
}

function formatDurationNs(nanoseconds) {
  const value = Number(nanoseconds);
  if (!Number.isFinite(value)) return '-';
  const magnitude = Math.abs(value);
  if (magnitude >= 1e9) return `${(value / 1e9).toFixed(3)} s`;
  if (magnitude >= 1e6) return `${(value / 1e6).toFixed(2)} ms`;
  if (magnitude >= 1e3) return `${(value / 1e3).toFixed(1)} µs`;
  return `${value.toFixed(0)} ns`;
}

function hexToRgb(hex) {
  const value = parseInt(String(hex).replace('#', ''), 16);
  return [((value >> 16) & 255) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255];
}

function explicitColorRgb(color) {
  return [((color >> 16) & 255) / 255, ((color >> 8) & 255) / 255, (color & 255) / 255];
}

function lowerBoundFrameEnd(frames, time) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle].end < time) low = middle + 1;
    else high = middle;
  }
  return low;
}

function upperBoundFrameBegin(frames, time) {
  let low = 0;
  let high = frames.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle].begin <= time) low = middle + 1;
    else high = middle;
  }
  return low;
}

function frameAtTime(frames, time) {
  const index = lowerBoundFrameEnd(frames, time);
  if (index >= frames.length) return null;
  return frames[index].begin <= time ? frames[index] : null;
}

function captureTimeRange(model) {
  const frames = model.frames;
  if (!frames.length) return { start: 0, end: 1_000_000 };
  const start = frames[0].begin;
  const end = Math.max(frames[frames.length - 1].end, start + 1);
  return { start, end };
}

function niceTickStep(duration) {
  const raw = duration / 6;
  if (!(raw > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(raw));
  const normalized = raw / power;
  const factor = normalized <= 1 ? 1 : normalized <= 2 ? 2 : normalized <= 5 ? 5 : 10;
  return factor * power;
}

function fitText(context, text, maxWidth) {
  if (maxWidth <= 0) return '';
  if (context.measureText(text).width <= maxWidth) return text;
  let low = 0;
  let high = text.length;
  while (low < high) {
    const middle = (low + high + 1) >> 1;
    if (context.measureText(`${text.slice(0, middle)}…`).width <= maxWidth) low = middle;
    else high = middle - 1;
  }
  return low > 0 ? `${text.slice(0, low)}…` : '';
}

function metricUnit(name) {
  if (name.endsWith('_ms')) return ' ms';
  if (name.endsWith('_ns')) return ' ns';
  if (name.endsWith('_us')) return ' µs';
  if (name.endsWith('_seconds') || name.endsWith('_s')) return ' s';
  if (name.endsWith('_kb')) return ' KB';
  return '';
}

function formatMetricValue(value, name) {
  if (!Number.isFinite(value)) return '-';
  const magnitude = Math.abs(value);
  const decimals = magnitude >= 100 ? 1 : magnitude >= 10 ? 2 : magnitude >= 0.1 ? 3 : 4;
  return `${value.toFixed(decimals)}${metricUnit(name)}`;
}

function formatMetricChange(change, name) {
  if (change === null || !Number.isFinite(change)) return 'n/a';
  const sign = change > 0 ? '+' : '';
  return `${sign}${formatMetricValue(change, name)}`;
}

function seriesColor(name) {
  let hash = 0;
  for (let index = 0; index < name.length; index += 1) {
    hash = (hash * 31 + name.charCodeAt(index)) | 0;
  }
  return SERIES_COLORS[Math.abs(hash) % SERIES_COLORS.length];
}

function createWebGlRenderer(canvas) {
  const gl = canvas.getContext('webgl2', {
    antialias: false,
    alpha: true,
    premultipliedAlpha: false,
  });
  if (!gl) return null;
  const compile = (type, source) => {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      gl.deleteShader(shader);
      return null;
    }
    return shader;
  };
  const vertexShader = compile(
    gl.VERTEX_SHADER,
    `#version 300 es
precision mediump float;
in vec2 aCorner;
in vec4 aRect;
in vec4 aColor;
uniform vec2 uResolution;
out vec4 vColor;
void main() {
  vec2 px = aRect.xy + aCorner * aRect.zw;
  vec2 clip = vec2(px.x / uResolution.x * 2.0 - 1.0, 1.0 - px.y / uResolution.y * 2.0);
  gl_Position = vec4(clip, 0.0, 1.0);
  vColor = aColor;
}`,
  );
  const fragmentShader = compile(
    gl.FRAGMENT_SHADER,
    `#version 300 es
precision mediump float;
in vec4 vColor;
out vec4 outColor;
void main() {
  outColor = vColor;
}`,
  );
  if (!vertexShader || !fragmentShader) return null;
  const program = gl.createProgram();
  gl.attachShader(program, vertexShader);
  gl.attachShader(program, fragmentShader);
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
  const cornerBuffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, cornerBuffer);
  gl.bufferData(
    gl.ARRAY_BUFFER,
    new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]),
    gl.STATIC_DRAW,
  );
  const instanceBuffer = gl.createBuffer();
  const vao = gl.createVertexArray();
  gl.bindVertexArray(vao);
  gl.bindBuffer(gl.ARRAY_BUFFER, cornerBuffer);
  const cornerLocation = gl.getAttribLocation(program, 'aCorner');
  gl.enableVertexAttribArray(cornerLocation);
  gl.vertexAttribPointer(cornerLocation, 2, gl.FLOAT, false, 0, 0);
  gl.bindBuffer(gl.ARRAY_BUFFER, instanceBuffer);
  const rectLocation = gl.getAttribLocation(program, 'aRect');
  gl.enableVertexAttribArray(rectLocation);
  gl.vertexAttribPointer(rectLocation, 4, gl.FLOAT, false, 32, 0);
  gl.vertexAttribDivisor(rectLocation, 1);
  const colorLocation = gl.getAttribLocation(program, 'aColor');
  gl.enableVertexAttribArray(colorLocation);
  gl.vertexAttribPointer(colorLocation, 4, gl.FLOAT, false, 32, 16);
  gl.vertexAttribDivisor(colorLocation, 1);
  gl.bindVertexArray(null);
  const lineVertexShader = compile(
    gl.VERTEX_SHADER,
    `#version 300 es
precision mediump float;
in vec2 aPosition;
in vec4 aColor;
uniform vec2 uResolution;
out vec4 vColor;
void main() {
  vec2 clip = vec2(aPosition.x / uResolution.x * 2.0 - 1.0, 1.0 - aPosition.y / uResolution.y * 2.0);
  gl_Position = vec4(clip, 0.0, 1.0);
  vColor = aColor;
  gl_PointSize = 3.0;
}`,
  );
  if (!lineVertexShader) return null;
  const lineProgram = gl.createProgram();
  gl.attachShader(lineProgram, lineVertexShader);
  gl.attachShader(lineProgram, fragmentShader);
  gl.linkProgram(lineProgram);
  if (!gl.getProgramParameter(lineProgram, gl.LINK_STATUS)) return null;
  const lineBuffer = gl.createBuffer();
  const pointBuffer = gl.createBuffer();
  const lineVao = gl.createVertexArray();
  const pointVao = gl.createVertexArray();
  for (const [targetVao, buffer] of [
    [lineVao, lineBuffer],
    [pointVao, pointBuffer],
  ]) {
    gl.bindVertexArray(targetVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    const positionLocation = gl.getAttribLocation(lineProgram, 'aPosition');
    gl.enableVertexAttribArray(positionLocation);
    gl.vertexAttribPointer(positionLocation, 2, gl.FLOAT, false, 24, 0);
    const lineColorLocation = gl.getAttribLocation(lineProgram, 'aColor');
    gl.enableVertexAttribArray(lineColorLocation);
    gl.vertexAttribPointer(lineColorLocation, 4, gl.FLOAT, false, 24, 8);
    gl.bindVertexArray(null);
  }
  return {
    gl,
    program,
    vao,
    instanceBuffer,
    resolutionLocation: gl.getUniformLocation(program, 'uResolution'),
    lineProgram,
    lineVao,
    lineBuffer,
    pointVao,
    pointBuffer,
    lineResolutionLocation: gl.getUniformLocation(lineProgram, 'uResolution'),
  };
}

export class TimelineView {
  constructor(options) {
    this.options = options;
    this.model = options.model;
    this.glCanvas = options.glCanvas;
    this.overlayCanvas = options.overlayCanvas;
    this.overlay = this.overlayCanvas.getContext('2d');
    this.glRenderer = createWebGlRenderer(this.glCanvas);
    this.layoutCache = createTimelineLayoutCache(this.model);
    this.follow = true;
    this.followWidthNs = DEFAULT_FOLLOW_WIDTH_NS;
    this.viewStart = 0;
    this.viewEnd = DEFAULT_FOLLOW_WIDTH_NS;
    this.collapsedThreads = new Set();
    this.collapsedChannels = new Set();
    this.collapsedSeries = new Set();
    this.hover = null;
    this.measure = null;
    this.pan = null;
    this.overviewDrag = null;
    this.measureDrag = null;
    this.geometry = null;
    this.instanceKey = '';
    this.instanceData = new Float32Array(0);
    this.instanceCount = 0;
    this.lineData = new Float32Array(0);
    this.lineCount = 0;
    this.pointData = new Float32Array(0);
    this.pointCount = 0;
    this.labels = [];
    this.blocksByRow = new Map();
    this.markers = [];
    this.message = '';
    this.summary = '';
    this.uploadedInstanceKey = '';
    this.uploadedLineKey = '';
    this.uploadedPointKey = '';
    this.dirty = true;
    this.bindEvents();
  }

  invalidate() {
    this.dirty = true;
    if (this.options.onDirty) this.options.onDirty();
  }

  reset(mode = 'stream') {
    this.layoutCache.reset();
    this.follow = mode !== 'whole-file';
    this.followWidthNs = DEFAULT_FOLLOW_WIDTH_NS;
    this.viewStart = 0;
    this.viewEnd = DEFAULT_FOLLOW_WIDTH_NS;
    this.collapsedThreads.clear();
    this.hover = null;
    this.measure = null;
    this.pan = null;
    this.overviewDrag = null;
    this.measureDrag = null;
    this.geometry = null;
    this.instanceKey = '';
    this.instanceData = new Float32Array(0);
    this.instanceCount = 0;
    this.lineData = new Float32Array(0);
    this.lineCount = 0;
    this.pointData = new Float32Array(0);
    this.pointCount = 0;
    this.labels = [];
    this.blocksByRow.clear();
    this.markers = [];
    this.message = '';
    this.summary = '';
    this.uploadedInstanceKey = '';
    this.uploadedLineKey = '';
    this.uploadedPointKey = '';
    this.dirty = true;
  }

  fitCapture() {
    const range = captureTimeRange(this.model);
    this.follow = false;
    this.viewStart = range.start;
    this.viewEnd = Math.max(range.end, range.start + 1);
    this.invalidate();
  }

  resumeFollow() {
    this.followWidthNs = DEFAULT_FOLLOW_WIDTH_NS;
    this.follow = true;
    this.invalidate();
  }

  stopFollow() {
    this.follow = false;
  }

  bindEvents() {
    const canvas = this.overlayCanvas;
    const point = (event) => {
      const rect = canvas.getBoundingClientRect();
      return { x: event.clientX - rect.left, y: event.clientY - rect.top };
    };
    canvas.addEventListener('contextmenu', (event) => event.preventDefault());
    canvas.addEventListener(
      'wheel',
      (event) => {
        event.preventDefault();
        this.onWheel(event, point(event));
      },
      { passive: false },
    );
    canvas.addEventListener('mousedown', (event) => this.onMouseDown(event, point(event)));
    canvas.addEventListener('mousemove', (event) => this.onMouseMove(event, point(event)));
    canvas.addEventListener('mouseleave', () => {
      if (this.pan || this.measureDrag || this.overviewDrag) return;
      if (this.hover) {
        this.hover = null;
        this.invalidate();
      }
    });
    canvas.addEventListener('click', (event) => this.onClick(event, point(event)));
    canvas.addEventListener('dblclick', () => {
      if (this.model.mode === 'whole-file') this.fitCapture();
      else this.resumeFollow();
    });
    window.addEventListener('mouseup', (event) => this.onMouseUp(event, point(event)));
    window.addEventListener('resize', () => this.invalidate());
  }

  timeToX(time, geometry) {
    const width = geometry.viewEnd - geometry.viewStart || 1;
    return geometry.plotLeft + ((time - geometry.viewStart) / width) * geometry.plotWidth;
  }

  xToTime(x, geometry) {
    const width = geometry.plotWidth || 1;
    return (
      geometry.viewStart +
      ((x - geometry.plotLeft) / width) * (geometry.viewEnd - geometry.viewStart)
    );
  }

  latestTime(layout) {
    const frames = this.model.frames;
    if (frames.length) return frames[frames.length - 1].end;
    let latest = 0;
    for (const thread of layout.threads) {
      if (!thread.store || !thread.store.count) continue;
      const last = thread.store.count - 1;
      latest = Math.max(latest, thread.store.end[last]);
    }
    return latest;
  }

  onWheel(event, point) {
    if (!this.geometry) return;
    const geometry = this.geometry;
    if (point.x < geometry.plotLeft || point.x > geometry.plotLeft + geometry.plotWidth) {
      return;
    }
    const factor = Math.exp(event.deltaY * WHEEL_ZOOM_RATE);
    const currentWidth = geometry.viewEnd - geometry.viewStart || 1;
    const range = captureTimeRange(this.model);
    const maximumWidth = Math.max(range.end - range.start, currentWidth) * 4 + 1_000_000;
    const nextWidth = clamp(currentWidth * factor, MIN_VIEW_WIDTH_NS, maximumWidth);
    const fraction = (point.x - geometry.plotLeft) / geometry.plotWidth;
    const anchor = geometry.viewStart + fraction * currentWidth;
    this.follow = false;
    this.viewStart = anchor - fraction * nextWidth;
    this.viewEnd = this.viewStart + nextWidth;
    this.invalidate();
  }

  threadGeometryAt(y) {
    if (!this.geometry) return null;
    for (const entry of this.geometry.threads) {
      const bottom = entry.headerTop + entry.headerHeight + entry.rowsHeight;
      if (y >= entry.headerTop && y < bottom) return entry;
    }
    return null;
  }

  markerAt(x, y) {
    for (const marker of this.markers) {
      if (
        x >= marker.x &&
        x <= marker.x + marker.width &&
        y >= marker.y &&
        y <= marker.y + marker.height
      ) {
        return marker;
      }
    }
    return null;
  }

  onMouseDown(event, point) {
    if (!this.geometry) return;
    const geometry = this.geometry;
    if (event.button === 2) {
      event.preventDefault();
      this.pan = {
        x: point.x,
        viewStart: geometry.viewStart,
        viewEnd: geometry.viewEnd,
      };
      this.follow = false;
      this.measureDrag = null;
      return;
    }
    if (event.button !== 0) return;
    const marker = this.markerAt(point.x, point.y);
    if (marker) {
      this.options.onOpenRenderGraph?.(marker.surface, marker.frame);
      return;
    }
    if (
      point.y >= geometry.overviewTop &&
      point.y < geometry.overviewTop + geometry.overviewHeight &&
      point.x >= geometry.plotLeft &&
      point.x <= geometry.plotLeft + geometry.plotWidth
    ) {
      const time = this.overviewXToTime(point.x, geometry);
      this.overviewDrag = {
        anchor: time,
        startX: point.x,
        viewWidth: geometry.viewEnd - geometry.viewStart,
        moved: false,
      };
      this.follow = false;
      return;
    }
    if (
      point.y >= geometry.threadRowsTop &&
      point.x >= geometry.plotLeft &&
      point.x <= geometry.plotLeft + geometry.plotWidth
    ) {
      const header = this.threadGeometryAt(point.y);
      if (header && point.y < header.headerTop + header.headerHeight) {
        this.headerClick = header.thread.id;
        return;
      }
      const time = clamp(this.xToTime(point.x, geometry), geometry.viewStart, geometry.viewEnd);
      this.measure = { start: time, end: time };
      this.measureDrag = { anchor: time };
      this.headerClick = null;
      return;
    }
  }

  onMouseMove(event, point) {
    if (!this.geometry) return;
    const geometry = this.geometry;
    if (this.pan) {
      const delta = point.x - this.pan.x;
      const shift = (-delta / geometry.plotWidth) * (this.pan.viewEnd - this.pan.viewStart);
      this.viewStart = this.pan.viewStart + shift;
      this.viewEnd = this.pan.viewEnd + shift;
      this.follow = false;
      this.invalidate();
      return;
    }
    if (this.overviewDrag) {
      const time = this.overviewXToTime(point.x, geometry);
      this.overviewDrag.moved = Math.abs(point.x - this.overviewDrag.startX) > 2;
      this.viewStart = Math.min(this.overviewDrag.anchor, time);
      this.viewEnd = Math.max(this.overviewDrag.anchor, time);
      if (this.viewEnd - this.viewStart < this.overviewDrag.viewWidth) {
        const center = (this.viewStart + this.viewEnd) / 2;
        this.viewStart = center - this.overviewDrag.viewWidth / 2;
        this.viewEnd = center + this.overviewDrag.viewWidth / 2;
      }
      this.follow = false;
      this.invalidate();
      return;
    }
    if (this.measureDrag) {
      this.measure.end = clamp(
        this.xToTime(point.x, geometry),
        geometry.viewStart,
        geometry.viewEnd,
      );
      this.invalidate();
      return;
    }
    this.updateHover(point, geometry);
  }

  onMouseUp(event, point) {
    const dragged = this.pan || this.overviewDrag || this.measureDrag;
    if (this.overviewDrag && !this.overviewDrag.moved) {
      const geometry = this.geometry;
      if (geometry) {
        const time = this.overviewXToTime(point.x, geometry);
        const width = this.overviewDrag.viewWidth;
        this.viewStart = time - width / 2;
        this.viewEnd = time + width / 2;
      }
    }
    this.pan = null;
    this.overviewDrag = null;
    this.measureDrag = null;
    if (dragged) this.invalidate();
    void event;
  }

  onClick(event, point) {
    if (!this.geometry) return;
    const geometry = this.geometry;
    const marker = this.markerAt(point.x, point.y);
    if (marker) {
      this.options.onOpenRenderGraph?.(marker.surface, marker.frame);
      return;
    }
    if (this.headerClick !== null && this.headerClick !== undefined) {
      const header = this.threadGeometryAt(point.y);
      if (header && header.thread.id === this.headerClick) {
        const id = header.thread.id;
        if (this.collapsedThreads.has(id)) this.collapsedThreads.delete(id);
        else this.collapsedThreads.add(id);
        this.headerClick = null;
        this.invalidate();
      }
    }
    if (point.y >= geometry.metricRowsTop && point.x < geometry.plotLeft) {
      const row = geometry.metricRows.find(
        (entry) => point.y >= entry.top && point.y < entry.top + entry.height,
      );
      if (row?.kind === 'channel') {
        if (this.collapsedChannels.has(row.channel)) this.collapsedChannels.delete(row.channel);
        else this.collapsedChannels.add(row.channel);
        this.invalidate();
      } else if (row?.kind === 'series') {
        if (this.collapsedSeries.has(row.name)) this.collapsedSeries.delete(row.name);
        else this.collapsedSeries.add(row.name);
        this.invalidate();
      }
    }
    this.headerClick = null;
    void event;
  }

  overviewXToTime(x, geometry) {
    const range = this.geometry.captureRange;
    const fraction = clamp((x - geometry.plotLeft) / geometry.plotWidth, 0, 1);
    return range.start + fraction * (range.end - range.start);
  }

  overviewTimeToX(time, geometry) {
    const range = geometry.captureRange;
    const width = range.end - range.start || 1;
    return geometry.plotLeft + ((time - range.start) / width) * geometry.plotWidth;
  }

  updateHover(point, geometry) {
    let hover = null;
    if (point.y >= geometry.frameRowTop && point.y < geometry.frameRowTop + geometry.frameRowHeight) {
      if (point.x >= geometry.plotLeft && point.x <= geometry.plotLeft + geometry.plotWidth) {
        const time = this.xToTime(point.x, geometry);
        const frame = frameAtTime(this.model.frames, time);
        if (frame) {
          hover = {
            kind: 'frame',
            lines: [
              `frame #${frame.index}`,
              `length ${formatDurationNs(frame.end - frame.begin)}`,
              ...(frame.drops ? [`dropped scopes ${frame.drops}`] : []),
            ],
          };
        }
      }
    } else if (point.y >= geometry.threadRowsTop && point.y < geometry.metricRowsTop) {
      if (point.x >= geometry.plotLeft && point.x <= geometry.plotLeft + geometry.plotWidth) {
        const layout = geometry.layout;
        const hit = hitTestTimeline(layout, {
          x: point.x,
          y: point.y,
          viewStart: geometry.viewStart,
          viewEnd: geometry.viewEnd,
          plotLeft: geometry.plotLeft,
          plotWidth: geometry.plotWidth,
          top: geometry.threadRowsTop,
          headerHeight: THREAD_HEADER_HEIGHT,
          rowHeight: DEPTH_ROW_HEIGHT,
          collapsedThreads: this.collapsedThreads,
        });
        if (hit?.kind === 'scope') {
          const blocks = this.blocksByRow.get(`${hit.threadId}:${hit.depth}`);
          const block = blocks?.find((entry) => hit.time >= entry.begin && hit.time < entry.end);
          if (block?.block.merged) {
            hover = {
              kind: 'merged',
              lines: [
                `${block.block.count} scopes merged`,
                `total ${formatDurationNs(block.block.totalNanoseconds)}`,
                `thread ${hit.thread.name}`,
              ],
            };
          } else {
            const info = this.model.nodeInfo(hit.node);
            const statistics = this.model.nodeStatisticsFor(hit.node);
            const duration = hit.end - hit.begin;
            const percent =
              statistics.meanInclusiveNanoseconds > 0
                ? (duration / statistics.meanInclusiveNanoseconds) * 100
                : 0;
            const text = this.model.scopeText(hit.textIndex);
            const lines = [
              info.name,
              `${info.file}:${info.line}  ${info.function}`,
              `thread ${hit.thread.name}`,
              `time ${formatDurationNs(duration)} (${percent.toFixed(0)}% of mean)`,
              `self ${formatDurationNs(hit.selfNanoseconds)}`,
            ];
            for (const line of text.split('\n')) if (line) lines.push(line);
            hover = { kind: 'scope', lines };
          }
        } else if (hit?.kind === 'thread') {
          hover = {
            kind: 'thread',
            lines: [`thread ${hit.thread.name}`, `${hit.thread.scopeCount} scopes`],
          };
        }
      }
    } else if (point.y >= geometry.metricRowsTop) {
      const row = geometry.metricRows.find(
        (entry) => point.y >= entry.top && point.y < entry.top + entry.height,
      );
      if (row?.kind === 'channel') {
        hover = {
          kind: 'channel',
          lines: [`channel ${row.channel}`, `${row.seriesCount} series`],
        };
      } else if (row?.kind === 'series') {
        if (row.collapsed) {
          hover = { kind: 'plot', lines: [row.name, 'collapsed'] };
        } else if (point.x >= geometry.plotLeft && point.x <= geometry.plotLeft + geometry.plotWidth) {
          const time = clamp(
            this.xToTime(point.x, geometry),
            geometry.viewStart,
            geometry.viewEnd,
          );
          const sample = nearestSeriesSample(this.model, row.series, time);
          if (sample) {
            hover = {
              kind: 'plot',
              lines: [
                row.name,
                `time ${formatDurationNs(sample.time)}`,
                `value ${formatMetricValue(sample.value, row.name)}`,
                `change ${formatMetricChange(sample.change, row.name)}`,
              ],
            };
          }
        }
      }
    }
    const nextKey = hover ? `${hover.kind}:${hover.lines.join('|')}` : '';
    const previousKey = this.hover ? `${this.hover.kind}:${this.hover.lines.join('|')}` : '';
    if (nextKey !== previousKey || point.x !== this.hoverPointX || point.y !== this.hoverPointY) {
      this.hover = hover;
      this.hoverPointX = point.x;
      this.hoverPointY = point.y;
      this.invalidate();
    }
  }

  draw() {
    const layout = this.layoutCache.sync();
    const width = this.overlayCanvas.clientWidth || 800;
    const rootStyle = window.getComputedStyle(document.documentElement);
    const background = rootStyle.getPropertyValue('--surface').trim() || '#111';
    const textColor = rootStyle.getPropertyValue('--text-muted').trim() || '#999';
    const borderColor = rootStyle.getPropertyValue('--border').trim() || '#333';
    const strongColor = rootStyle.getPropertyValue('--text-primary').trim() || '#fff';
    const plotLeft = LABEL_WIDTH;
    const plotWidth = Math.max(1, width - plotLeft - RIGHT_PADDING);
    if (this.follow) {
      const latest = this.latestTime(layout);
      this.viewEnd = latest;
      this.viewStart = latest - this.followWidthNs;
    } else if (!(this.viewEnd > this.viewStart)) {
      const range = captureTimeRange(this.model);
      this.viewStart = range.start;
      this.viewEnd = range.end;
    }
    const viewStart = this.viewStart;
    const viewEnd = Math.max(this.viewEnd, viewStart + MIN_VIEW_WIDTH_NS);
    this.viewEnd = viewEnd;
    const threadRowsTop = AXIS_HEIGHT + OVERVIEW_HEIGHT + FRAME_ROW_HEIGHT;
    let cursor = threadRowsTop;
    const threads = layout.threads.map((thread) => {
      const collapsed = this.collapsedThreads.has(thread.id);
      const depthCount = collapsed ? 0 : thread.depths.length;
      const entry = {
        thread,
        collapsed,
        headerTop: cursor,
        headerHeight: THREAD_HEADER_HEIGHT,
        rowsHeight: depthCount * DEPTH_ROW_HEIGHT,
        depthTops: [],
      };
      cursor += THREAD_HEADER_HEIGHT;
      for (let depth = 0; depth < depthCount; depth += 1) {
        entry.depthTops.push(cursor);
        cursor += DEPTH_ROW_HEIGHT;
      }
      return entry;
    });
    const metricLayout = buildMetricRows(this.model, {
      collapsedChannels: this.collapsedChannels,
      collapsedSeries: this.collapsedSeries,
    });
    const metricRowsTop = cursor;
    let metricCursor = metricRowsTop;
    const metricRows = metricLayout.rows.map((row) => {
      const entry = { ...row, top: metricCursor };
      metricCursor += row.height;
      return entry;
    });
    const height = Math.max(240, metricCursor + BOTTOM_PADDING);
    this.resizeCanvases(width, height);
    const dpr = window.devicePixelRatio || 1;
    const geometry = {
      width,
      height,
      plotLeft,
      plotWidth,
      viewStart,
      viewEnd,
      threadRowsTop,
      threads,
      layout,
      frameRowTop: AXIS_HEIGHT + OVERVIEW_HEIGHT,
      frameRowHeight: FRAME_ROW_HEIGHT,
      overviewTop: AXIS_HEIGHT,
      overviewHeight: OVERVIEW_HEIGHT,
      captureRange: captureTimeRange(this.model),
      metricRowsTop,
      metricRows,
      dpr,
    };
    this.geometry = geometry;
    this.buildInstances(geometry);
    this.drawWebGl(geometry);
    this.drawOverlay(geometry, { background, textColor, borderColor, strongColor });
    this.dirty = false;
  }

  resizeCanvases(width, height) {
    const dpr = window.devicePixelRatio || 1;
    for (const canvas of [this.glCanvas, this.overlayCanvas]) {
      const pixelWidth = Math.max(1, Math.round(width * dpr));
      const pixelHeight = Math.max(1, Math.round(height * dpr));
      if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
        canvas.width = pixelWidth;
        canvas.height = pixelHeight;
      }
      canvas.style.height = `${height}px`;
    }
    if (this.overlayCanvas.parentElement) {
      this.overlayCanvas.parentElement.style.height = `${height}px`;
    }
    this.overlay.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  threadColorIndex(threadId) {
    const threads = this.layoutCache.layout.threads;
    const index = threads.findIndex((thread) => thread.id === threadId);
    return index >= 0 ? index : 0;
  }

  buildInstances(geometry) {
    const collapsedKey = [...this.collapsedThreads].sort((a, b) => a - b).join(',');
    const metricKey = geometry.metricRows
      .map((row) =>
        row.kind === 'channel'
          ? `c:${row.channel}:${row.collapsed}`
          : `s:${row.name}:${row.collapsed}:${row.top}:${row.height}`,
      )
      .join(',');
    const key = `${geometry.viewStart}|${geometry.viewEnd}|${geometry.plotWidth}|${geometry.width}|${
      geometry.layout.version
    }|${geometry.threads.map((entry) => `${entry.thread.id}:${entry.depthTops.length}`).join(',')}|${collapsedKey}|${
      this.model.seriesRevision
    }|${metricKey}`;
    if (key === this.instanceKey) return;
    this.instanceKey = key;
    const floats = [];
    const labels = [];
    const blocksByRow = new Map();
    for (const entry of geometry.threads) {
      if (entry.collapsed) continue;
      const thread = entry.thread;
      const store = thread.store;
      if (!store || !store.count) continue;
      const threadRgb = hexToRgb(THREAD_COLORS[this.threadColorIndex(thread.id) % THREAD_COLORS.length]);
      for (let depth = 0; depth < entry.depthTops.length; depth += 1) {
        const row = thread.depths[depth];
        if (!row || !row.indices.length) continue;
        const blocks = visibleBlocks(store, row, geometry.viewStart, geometry.viewEnd, geometry.plotWidth);
        const rowBlocks = [];
        const top = entry.depthTops[depth] + 1;
        const blockHeight = Math.max(1, DEPTH_ROW_HEIGHT - 2);
        for (const block of blocks) {
          const left = Math.max(geometry.plotLeft, this.timeToX(block.begin, geometry));
          const right = Math.min(
            geometry.plotLeft + geometry.plotWidth,
            this.timeToX(block.end, geometry),
          );
          if (right < geometry.plotLeft || left > geometry.plotLeft + geometry.plotWidth) continue;
          const width = Math.max(1, right - left);
          let rgb = threadRgb;
          if (!block.merged) {
            const explicit = this.model.nodeColor(store.node[block.firstRow]);
            if (explicit) rgb = explicitColorRgb(explicit);
          }
          floats.push(left, top, width, blockHeight, rgb[0], rgb[1], rgb[2], block.merged ? 0.72 : 0.9);
          rowBlocks.push({ begin: block.begin, end: block.end, block, left, right });
          if (width >= 22) {
            const label = block.merged
              ? `${block.count}×`
              : this.model.nodeNameForId(store.node[block.firstRow]);
            if (label.length) labels.push({ x: left + 3, y: top + 1, width, height: blockHeight, text: label });
          }
        }
        blocksByRow.set(`${thread.id}:${depth}`, rowBlocks);
      }
    }
    const lineFloats = [];
    const pointFloats = [];
    const plotLeft = geometry.plotLeft;
    const plotRight = plotLeft + geometry.plotWidth;
    for (const row of geometry.metricRows) {
      if (row.kind !== 'series') continue;
      const colorHex = seriesColor(row.name);
      row.color = colorHex;
      if (row.collapsed) {
        row.minimum = null;
        row.maximum = null;
        continue;
      }
      const series = row.series;
      const range = visibleSeriesRange(this.model, series, geometry.viewStart, geometry.viewEnd);
      row.minimum = range.minimum;
      row.maximum = range.maximum;
      if (range.minimum === null) continue;
      let minimum = range.minimum;
      let maximum = range.maximum;
      if (minimum === maximum) {
        const padding = Math.abs(minimum) * 0.1 || 1;
        minimum -= padding;
        maximum += padding;
      } else {
        const padding = (maximum - minimum) * 0.1;
        minimum -= padding;
        maximum += padding;
      }
      const graphTop = row.top + 4;
      const graphHeight = Math.max(4, row.height - 8);
      const yFor = (value) =>
        graphTop + graphHeight - ((value - minimum) / (maximum - minimum)) * graphHeight;
      const rgb = hexToRgb(colorHex);
      const pushLine = (x0, y0, x1, y1) => {
        lineFloats.push(x0, y0, rgb[0], rgb[1], rgb[2], 0.95, x1, y1, rgb[0], rgb[1], rgb[2], 0.95);
      };
      const pushPoint = (x, y) => {
        pointFloats.push(x, y, rgb[0], rgb[1], rgb[2], 0.95);
      };
      const frames = series.frames;
      const values = series.values;
      const clampX = (time) => clamp(this.timeToX(time, geometry), plotLeft, plotRight);
      if (row.type === 'gauge') {
        let previousValue = range.previous >= 0 ? values[range.previous] : null;
        let previousX = plotLeft;
        let previousY = Number.isFinite(previousValue) ? yFor(previousValue) : null;
        if (range.first >= range.last) {
          if (Number.isFinite(previousValue)) {
            pushLine(plotLeft, previousY, plotRight, previousY);
          }
          continue;
        }
        for (let index = range.first; index < range.last; index += 1) {
          const value = values[index];
          if (!Number.isFinite(value)) continue;
          const x = clampX(seriesSampleTime(this.model, frames[index]));
          const y = yFor(value);
          if (previousY !== null) {
            pushLine(previousX, previousY, x, previousY);
            pushLine(x, previousY, x, y);
          }
          pushPoint(x, y);
          previousX = x;
          previousY = y;
          previousValue = value;
        }
        if (previousY !== null) pushLine(previousX, previousY, plotRight, previousY);
        void previousValue;
      } else {
        let previousX = null;
        let previousY = null;
        for (let index = range.first; index < range.last; index += 1) {
          const value = values[index];
          if (!Number.isFinite(value)) continue;
          const x = clampX(seriesSampleTime(this.model, frames[index]));
          const y = yFor(value);
          if (previousX !== null) pushLine(previousX, previousY, x, y);
          pushPoint(x, y);
          previousX = x;
          previousY = y;
        }
      }
    }
    this.instanceData = Float32Array.from(floats);
    this.instanceCount = floats.length / 8;
    this.lineData = Float32Array.from(lineFloats);
    this.lineCount = lineFloats.length / 6;
    this.pointData = Float32Array.from(pointFloats);
    this.pointCount = pointFloats.length / 6;
    this.labels = labels;
    this.blocksByRow = blocksByRow;
  }

  drawWebGl(geometry) {
    const renderer = this.glRenderer;
    if (!renderer) return;
    const { gl } = renderer;
    gl.viewport(0, 0, this.glCanvas.width, this.glCanvas.height);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    if (this.instanceCount) {
      gl.useProgram(renderer.program);
      gl.uniform2f(renderer.resolutionLocation, geometry.width, geometry.height);
      gl.bindVertexArray(renderer.vao);
      gl.bindBuffer(gl.ARRAY_BUFFER, renderer.instanceBuffer);
      if (this.uploadedInstanceKey !== this.instanceKey) {
        gl.bufferData(gl.ARRAY_BUFFER, this.instanceData, gl.DYNAMIC_DRAW);
        this.uploadedInstanceKey = this.instanceKey;
      }
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this.instanceCount);
      gl.bindVertexArray(null);
    }
    if (this.lineCount || this.pointCount) {
      gl.useProgram(renderer.lineProgram);
      gl.uniform2f(renderer.lineResolutionLocation, geometry.width, geometry.height);
      if (this.lineCount) {
        gl.bindVertexArray(renderer.lineVao);
        gl.bindBuffer(gl.ARRAY_BUFFER, renderer.lineBuffer);
        if (this.uploadedLineKey !== this.instanceKey) {
          gl.bufferData(gl.ARRAY_BUFFER, this.lineData, gl.DYNAMIC_DRAW);
        }
        gl.drawArrays(gl.LINES, 0, this.lineCount);
      }
      if (this.pointCount) {
        gl.bindVertexArray(renderer.pointVao);
        gl.bindBuffer(gl.ARRAY_BUFFER, renderer.pointBuffer);
        if (this.uploadedPointKey !== this.instanceKey) {
          gl.bufferData(gl.ARRAY_BUFFER, this.pointData, gl.DYNAMIC_DRAW);
        }
        gl.drawArrays(gl.POINTS, 0, this.pointCount);
      }
      this.uploadedLineKey = this.instanceKey;
      this.uploadedPointKey = this.instanceKey;
      gl.bindVertexArray(null);
    }
  }

  drawOverlay(geometry, colors) {
    const target = this.overlay;
    const { width, height, plotLeft, plotWidth, viewStart, viewEnd } = geometry;
    target.clearRect(0, 0, width, height);
    target.font = '11px system-ui, sans-serif';
    target.fillStyle = colors.textColor;
    if (!this.glRenderer) {
      target.textAlign = 'center';
      target.textBaseline = 'middle';
      this.message = 'WebGL2 is required to draw the timeline';
      this.summary = '';
      target.fillText(this.message, plotLeft + plotWidth / 2, height / 2);
      this.updateChrome('');
      return;
    }
    const timeToX = (time) => plotLeft + ((time - viewStart) / (viewEnd - viewStart || 1)) * plotWidth;
    const plotRight = plotLeft + plotWidth;
    target.fillStyle = 'rgba(255,255,255,0.025)';
    target.fillRect(plotLeft, geometry.overviewTop, plotWidth, height - geometry.overviewTop - BOTTOM_PADDING);
    target.strokeStyle = colors.borderColor;
    target.lineWidth = 1;
    target.strokeRect(plotLeft, geometry.overviewTop, plotWidth, height - geometry.overviewTop - BOTTOM_PADDING);

    const trimmed = this.model.trimmedScopeRange;
    if (trimmed && trimmed.start !== null && trimmed.end !== null) {
      const left = Math.max(plotLeft, timeToX(trimmed.start));
      const right = Math.min(plotRight, timeToX(trimmed.end));
      if (right > left) {
        target.fillStyle = 'rgba(255, 120, 90, 0.12)';
        target.fillRect(left, geometry.overviewTop, right - left, height - geometry.overviewTop - BOTTOM_PADDING);
      }
    }

    this.drawOverview(geometry, colors);
    const tickStep = niceTickStep(viewEnd - viewStart);
    const firstTick = Math.ceil(viewStart / tickStep) * tickStep;
    target.strokeStyle = 'rgba(255,255,255,0.08)';
    target.fillStyle = colors.textColor;
    target.textAlign = 'center';
    target.textBaseline = 'top';
    for (let tick = firstTick; tick <= viewEnd; tick += tickStep) {
      const x = timeToX(tick);
      target.beginPath();
      target.moveTo(x, AXIS_HEIGHT);
      target.lineTo(x, height - BOTTOM_PADDING);
      target.stroke();
      target.fillText(formatDurationNs(tick), x, 2);
    }

    this.drawFrameRow(geometry, colors);
    this.drawMarkers(geometry, colors);
    this.drawThreadHeaders(geometry, colors);
    this.drawMetricRows(geometry, colors);
    this.drawLabels(target);
    this.drawMeasure(geometry, colors);
    this.drawTooltip(geometry, colors);
    const status = this.model.timelineStatus();
    if (status.state !== 'present' && geometry.layout.scopeCount === 0) {
      const message = status.reason || 'waiting for scopes…';
      target.fillStyle = colors.textColor;
      target.textAlign = 'center';
      target.textBaseline = 'middle';
      target.fillText(message, plotLeft + plotWidth / 2, geometry.threadRowsTop + 24);
      this.message = message;
    } else {
      this.message = '';
    }
    const frames = this.model.frames;
    const visibleFrameCount =
      frames.length === 0
        ? 0
        : upperBoundFrameBegin(frames, viewEnd) - lowerBoundFrameEnd(frames, viewStart);
    this.summary = `${formatDurationNs(viewEnd - viewStart)} · ${Math.max(0, visibleFrameCount)} frames · ${geometry.layout.scopeCount.toLocaleString()} scopes${
      this.follow ? ' · following' : ''
    }`;
    this.updateChrome(this.summary);
  }

  updateChrome(summaryText) {
    if (this.options.summaryElement) this.options.summaryElement.textContent = summaryText || '';
    if (this.options.messageElement) this.options.messageElement.textContent = this.message || '';
    if (this.options.followButton) {
      this.options.followButton.setAttribute('aria-pressed', this.follow ? 'true' : 'false');
      this.options.followButton.classList.toggle('active', this.follow);
      this.options.followButton.textContent = this.follow ? 'Following' : 'Follow';
    }
  }

  drawOverview(geometry, colors) {
    const target = this.overlay;
    const range = geometry.captureRange;
    const top = geometry.overviewTop;
    const height = geometry.overviewHeight;
    target.fillStyle = 'rgba(255,255,255,0.04)';
    target.fillRect(geometry.plotLeft, top, geometry.plotWidth, height);
    target.strokeStyle = colors.borderColor;
    target.strokeRect(geometry.plotLeft, top, geometry.plotWidth, height);
    const timeToOverviewX = (time) =>
      geometry.plotLeft + ((time - range.start) / (range.end - range.start || 1)) * geometry.plotWidth;
    const frames = this.model.frames;
    if (frames.length) {
      target.fillStyle = 'rgba(120, 160, 220, 0.45)';
      const stride = Math.max(1, Math.floor(frames.length / Math.max(1, geometry.plotWidth)));
      for (let index = 0; index < frames.length; index += stride) {
        const frame = frames[index];
        const left = timeToOverviewX(frame.begin);
        const right = timeToOverviewX(frame.end);
        target.fillRect(left, top + 4, Math.max(1, right - left), height - 8);
      }
    }
    const brushLeft = clamp(timeToOverviewX(geometry.viewStart), geometry.plotLeft, geometry.plotLeft + geometry.plotWidth);
    const brushRight = clamp(timeToOverviewX(geometry.viewEnd), geometry.plotLeft, geometry.plotLeft + geometry.plotWidth);
    target.strokeStyle = colors.strongColor;
    target.lineWidth = 1;
    target.strokeRect(
      Math.min(brushLeft, brushRight),
      top + 1,
      Math.max(2, Math.abs(brushRight - brushLeft)),
      height - 2,
    );
  }

  drawFrameRow(geometry, colors) {
    const target = this.overlay;
    const top = geometry.frameRowTop;
    const height = geometry.frameRowHeight;
    const frames = this.model.frames;
    const first = lowerBoundFrameEnd(frames, geometry.viewStart);
    const last = upperBoundFrameBegin(frames, geometry.viewEnd);
    target.fillStyle = 'rgba(255,255,255,0.03)';
    target.fillRect(geometry.plotLeft, top, geometry.plotWidth, height);
    for (let index = first; index < last; index += 1) {
      const frame = frames[index];
      const left = Math.max(geometry.plotLeft, this.timeToX(frame.begin, geometry));
      const right = Math.min(geometry.plotLeft + geometry.plotWidth, this.timeToX(frame.end, geometry));
      if (right <= left) continue;
      if ((index - first) % 2 === 1) {
        target.fillStyle = 'rgba(255,255,255,0.035)';
        target.fillRect(left, top, right - left, height);
      }
      target.strokeStyle = 'rgba(255,255,255,0.12)';
      target.beginPath();
      target.moveTo(left, top);
      target.lineTo(left, top + height);
      target.stroke();
      if (right - left > 42) {
        target.fillStyle = colors.textColor;
        target.textAlign = 'left';
        target.textBaseline = 'middle';
        const length = formatDurationNs(frame.end - frame.begin);
        target.fillText(
          right - left > 86 ? `#${frame.index} ${length}` : `#${frame.index}`,
          left + 4,
          top + height / 2,
        );
      }
      if (frame.drops) {
        target.fillStyle = '#ff5c5c';
        const markerX = clamp(right - 3, left, right);
        target.beginPath();
        target.moveTo(markerX, top + height - 9);
        target.lineTo(markerX + 4, top + height - 2);
        target.lineTo(markerX - 4, top + height - 2);
        target.closePath();
        target.fill();
        if (right - left > 64) {
          target.fillStyle = '#ff9a9a';
          target.textAlign = 'right';
          target.textBaseline = 'top';
          target.fillText(`↓${frame.drops}`, right - 4, top + 2);
        }
      }
    }
    target.strokeStyle = colors.borderColor;
    target.strokeRect(geometry.plotLeft, top, geometry.plotWidth, height);
  }

  drawMarkers(geometry, colors) {
    this.markers = [];
    const target = this.overlay;
    const selected = this.options.getSelectedRenderGraph?.() || null;
    for (const version of this.model.renderGraphVersions()) {
      const frame = this.model.findFrame(version.frame);
      if (!frame) continue;
      const x = this.timeToX(frame.end, geometry);
      if (x < geometry.plotLeft || x > geometry.plotLeft + geometry.plotWidth) continue;
      const top = geometry.frameRowTop;
      const size = 10;
      const marker = {
        surface: version.surface,
        frame: version.frame,
        x: x - size / 2,
        y: top + geometry.frameRowHeight - size - 1,
        width: size,
        height: size,
      };
      this.markers.push(marker);
      const active = selected && selected.surface === version.surface && selected.frame === version.frame;
      target.fillStyle = active ? colors.strongColor : '#d7744a';
      target.beginPath();
      target.moveTo(x, top + geometry.frameRowHeight - size - 1);
      target.lineTo(x + size / 2, top + geometry.frameRowHeight - 1);
      target.lineTo(x - size / 2, top + geometry.frameRowHeight - 1);
      target.closePath();
      target.fill();
    }
  }

  drawThreadHeaders(geometry, colors) {
    const target = this.overlay;
    geometry.threads.forEach((entry, index) => {
      const top = entry.headerTop;
      target.fillStyle = 'rgba(255,255,255,0.045)';
      target.fillRect(0, top, geometry.width, entry.headerHeight);
      target.strokeStyle = colors.borderColor;
      target.beginPath();
      target.moveTo(0, top + entry.headerHeight);
      target.lineTo(geometry.width, top + entry.headerHeight);
      target.stroke();
      const color = THREAD_COLORS[index % THREAD_COLORS.length];
      target.fillStyle = color;
      target.fillRect(8, top + 5, 8, 10);
      target.fillStyle = colors.strongColor;
      target.textAlign = 'left';
      target.textBaseline = 'middle';
      target.fillText(entry.collapsed ? '▸' : '▾', 24, top + entry.headerHeight / 2);
      const countText = entry.thread.scopeCount.toLocaleString();
      target.fillStyle = colors.textColor;
      target.textAlign = 'right';
      target.fillText(countText, geometry.plotLeft - 8, top + entry.headerHeight / 2);
      const countWidth = target.measureText(countText).width;
      const nameX = 40;
      const available = geometry.plotLeft - 8 - countWidth - 10 - nameX;
      const name = entry.thread.name || `thread ${entry.thread.id}`;
      target.fillStyle = colors.strongColor;
      target.textAlign = 'left';
      target.fillText(fitText(target, name, available), nameX, top + entry.headerHeight / 2);
    });
  }

  drawMetricRows(geometry, colors) {
    const target = this.overlay;
    for (const row of geometry.metricRows) {
      if (row.kind === 'channel') {
        target.fillStyle = 'rgba(255,255,255,0.065)';
        target.fillRect(0, row.top, geometry.width, row.height);
        target.strokeStyle = colors.borderColor;
        target.beginPath();
        target.moveTo(0, row.top + row.height - 0.5);
        target.lineTo(geometry.width, row.top + row.height - 0.5);
        target.stroke();
        target.fillStyle = colors.strongColor;
        target.textAlign = 'left';
        target.textBaseline = 'middle';
        target.fillText(row.collapsed ? '▸' : '▾', 8, row.top + row.height / 2);
        target.fillText(
          fitText(target, row.channel, geometry.plotLeft - 80),
          24,
          row.top + row.height / 2,
        );
        target.fillStyle = colors.textColor;
        target.textAlign = 'right';
        target.fillText(`${row.seriesCount}`, geometry.plotLeft - 8, row.top + row.height / 2);
        continue;
      }
      target.fillStyle = 'rgba(255,255,255,0.02)';
      target.fillRect(0, row.top, geometry.plotLeft, row.height);
      target.strokeStyle = colors.borderColor;
      target.beginPath();
      target.moveTo(0, row.top + 0.5);
      target.lineTo(geometry.width, row.top + 0.5);
      target.stroke();
      target.fillStyle = row.color || colors.textColor;
      target.fillRect(8, row.top + 5, 8, row.height - (row.collapsed ? 10 : 12));
      target.fillStyle = colors.strongColor;
      target.textAlign = 'left';
      target.textBaseline = 'middle';
      target.fillText(row.collapsed ? '▸' : '▾', 24, row.top + row.height / 2);
      const labelWidth = geometry.plotLeft - 40;
      if (row.collapsed) {
        target.fillText(fitText(target, row.name, labelWidth), 40, row.top + row.height / 2);
        continue;
      }
      target.fillText(fitText(target, row.name, labelWidth), 40, row.top + 11);
      target.fillStyle = colors.textColor;
      const rangeMinimum = formatMetricValue(row.minimum, row.name);
      const rangeMaximum = formatMetricValue(row.maximum, row.name);
      target.fillText(
        fitText(target, `${rangeMinimum} … ${rangeMaximum}`, labelWidth),
        40,
        row.top + row.height - 9,
      );
    }
  }

  drawLabels(target) {
    target.textAlign = 'left';
    target.textBaseline = 'middle';
    target.fillStyle = 'rgba(255,255,255,0.92)';
    for (const label of this.labels) {
      if (label.width < 22) continue;
      const width = target.measureText(label.text).width;
      const text = width + 6 <= label.width ? label.text : label.text.length > 1 && label.width > 30 ? `${label.text.slice(0, Math.max(1, Math.floor(label.text.length * (label.width - 6) / width)))}…` : '';
      if (!text) continue;
      target.save();
      target.beginPath();
      target.rect(label.x - 3, label.y, label.width - 3, label.height);
      target.clip();
      target.fillText(text, label.x, label.y + label.height / 2);
      target.restore();
    }
  }

  drawMeasure(geometry, colors) {
    if (!this.measure) return;
    const left = this.timeToX(Math.min(this.measure.start, this.measure.end), geometry);
    const right = this.timeToX(Math.max(this.measure.start, this.measure.end), geometry);
    const target = this.overlay;
    target.fillStyle = 'rgba(120, 190, 255, 0.16)';
    target.fillRect(left, geometry.threadRowsTop, Math.max(1, right - left), geometry.height - geometry.threadRowsTop - BOTTOM_PADDING);
    target.strokeStyle = 'rgba(160, 210, 255, 0.8)';
    target.beginPath();
    target.moveTo(left, geometry.threadRowsTop);
    target.lineTo(left, geometry.height - BOTTOM_PADDING);
    target.moveTo(right, geometry.threadRowsTop);
    target.lineTo(right, geometry.height - BOTTOM_PADDING);
    target.stroke();
    const duration = Math.abs(this.measure.end - this.measure.start);
    target.fillStyle = colors.strongColor;
    target.textAlign = 'center';
    target.textBaseline = 'bottom';
    target.fillText(formatDurationNs(duration), (left + right) / 2, geometry.height - BOTTOM_PADDING - 2);
  }

  drawTooltip(geometry, colors) {
    if (!this.hover || !this.hover.lines.length) return;
    const target = this.overlay;
    target.font = '11px system-ui, sans-serif';
    const padding = 7;
    const lineHeight = 15;
    let boxWidth = 0;
    for (const line of this.hover.lines) {
      boxWidth = Math.max(boxWidth, target.measureText(line).width);
    }
    boxWidth += padding * 2;
    const boxHeight = this.hover.lines.length * lineHeight + padding * 2;
    const pointX = this.hoverPointX ?? geometry.plotLeft;
    const pointY = this.hoverPointY ?? geometry.threadRowsTop;
    const left = clamp(pointX + 12, 4, Math.max(4, geometry.width - boxWidth - 4));
    const top = clamp(pointY + 12, 4, Math.max(4, geometry.height - boxHeight - 4));
    target.fillStyle = 'rgba(18, 20, 26, 0.96)';
    target.strokeStyle = colors.borderColor;
    target.fillRect(left, top, boxWidth, boxHeight);
    target.strokeRect(left, top, boxWidth, boxHeight);
    target.fillStyle = colors.strongColor;
    target.textAlign = 'left';
    target.textBaseline = 'top';
    this.hover.lines.forEach((line, index) => {
      target.fillText(line, left + padding, top + padding + index * lineHeight);
    });
  }
}

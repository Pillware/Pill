// Node checks for the live page's capture model. `pill-mark.py self-test`
// runs this script with the checked-in sample capture and synthetic captures.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  MAXIMUM_RENDER_GRAPHS,
  WHOLE_FILE_BUDGET_LABEL,
  createCaptureModel,
  wholeFileBudgetRefusal,
} from '../viewer/capture_model.mjs';
import {
  DEPTH_ROW_HEIGHT,
  METRIC_SERIES_COLLAPSED_HEIGHT,
  THREAD_HEADER_HEIGHT,
  buildMetricRows,
  buildTimelineLayout,
  hitTestTimeline,
  nearestSeriesSample,
  visibleBlocks,
  visibleSeriesRange,
} from '../viewer/timeline_layout.mjs';
import {
  buildRenderGraphViewModel,
  emptyRenderGraphViewModel,
  livePopoutUrl,
  loadedFilePopoutUrl,
} from '../viewer/render-graph.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const samplePath = path.join(here, '..', 'sample_capture.jsonl');

function check(condition, message) {
  if (!condition) throw new Error(message);
}

function feedLines(model, lines) {
  for (const line of lines) {
    if (line) model.handleRecordLine(line);
  }
}

function checkSampleCapture() {
  const lines = fs.readFileSync(samplePath, 'utf-8').split(/\r?\n/);
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, lines);
  const result = model.finishCapture();
  check(result.frames >= 1, `sample capture frames: ${result.frames}`);
  check(model.frames[model.frames.length - 1].index === 12, 'sample last frame is not 12');
  check(model.header?.format === 'pill-capture' && model.header?.version === 3, 'sample header was not read');
  const sampleStore = model.scopeStore(0);
  check(sampleStore && sampleStore.count === 2, 'sample scope_batch was not read');
  check(model.nodeNameForId(2) === 'physics', `sample scope_node name: ${model.nodeNameForId(2)}`);
  check(model.nodeColor(2) === 16711680, `sample scope_node color: ${model.nodeColor(2)}`);
  check(model.scopeText(sampleStore.textIndex[1]) === 'bodies=64', 'sample scope text was not read');
  check(model.droppedScopesByFrame.get(12) === 4, 'sample dropped record was not read per frame');

  const channels = model.channelRows();
  check(channels.length === 3, `sample channels: ${JSON.stringify(channels)}`);
  check(channels.every((channel) => channel.state === 'gathered'), JSON.stringify(channels));

  const gauge = 'ecs.entities';
  check(model.series.has(gauge), 'sample gauge series is missing');
  check(model.seriesIsGauge(gauge), 'sample gauge is not marked as a gauge');
  const gaugeSeries = model.seriesOf(gauge);
  check(gaugeSeries.frames.length === 1 && gaugeSeries.frames[0] === 12, JSON.stringify(gaugeSeries));
  check(gaugeSeries.values[0] === 256, JSON.stringify(gaugeSeries));
  check(model.series.has('engine.frame_time_ms'), 'sample histogram series is missing');
  check(model.series.has('renderer.gpu_pass_ms{pass=opaque}'), 'sample labelled histogram is missing');

  const timeline = model.timelineStatus();
  check(timeline.state === 'present' && timeline.reason === null, JSON.stringify(timeline));
  const frameTimeSeries = model.seriesOf('engine.frame_time_ms');
  check(frameTimeSeries.frames[0] === 12 && frameTimeSeries.values[0] === 16.5, JSON.stringify(frameTimeSeries));
  check(gaugeSeries.frames[0] === 12 && gaugeSeries.values[0] === 256, JSON.stringify(gaugeSeries));
}

function checkWholeFileLimit() {
  const refusal = wholeFileBudgetRefusal(150 * 1024 * 1024);
  check(refusal && refusal.includes(WHOLE_FILE_BUDGET_LABEL), `budget refusal: ${refusal}`);
  check(wholeFileBudgetRefusal(1024) === null, 'a small file was refused');
  check(wholeFileBudgetRefusal(64 * 1024 * 1024) === null, 'the exact budget was refused');
}

function checkSyntheticCapture() {
  const model = createCaptureModel();
  model.beginWholeFile();
  const lines = [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 3, source: 'trace', trace: 'synthetic' }),
    JSON.stringify({ kind: 'channel', name: 'frame_time', state: 'gathered' }),
    JSON.stringify({
      kind: 'channel',
      name: 'scopes',
      state: 'missing',
      reason: 'this build has no scope recording',
    }),
    JSON.stringify({
      kind: 'metric',
      id: 1,
      name: 'engine.frame_time_ms',
      type: 'histogram',
      unit: 'ms',
      channel: 'frame_time',
    }),
    JSON.stringify({
      kind: 'metric',
      id: 2,
      name: 'ecs.entities',
      type: 'gauge',
      unit: 'count',
      channel: 'entity_count',
    }),
  ];
  const frameCount = 150000;
  const gaugeChanges = new Map([
    [0, 10],
    [50000, 20],
    [120000, 30],
  ]);
  for (let frame = 0; frame < frameCount; frame += 1) {
    const values = [[1, frame / 10]];
    if (gaugeChanges.has(frame)) values.push([2, gaugeChanges.get(frame)]);
    lines.push(JSON.stringify({ kind: 'frame', n: frame, t_ns: frame * 1000000, values }));
  }
  lines.push(JSON.stringify({ kind: 'end', frames: frameCount }));
  feedLines(model, lines);
  model.finishCapture();

  check(model.frames.length === frameCount, `whole-file frames trimmed: ${model.frames.length}`);
  check(model.frames[0].index === 0 && model.frames[frameCount - 1].index === frameCount - 1, 'frame range wrong');
  const frameSeries = model.seriesOf('engine.frame_time_ms');
  check(frameSeries.frames.length === frameCount, `whole-file series trimmed: ${frameSeries.frames.length}`);
  check(frameSeries.frames[0] === 0 && frameSeries.frames[frameCount - 1] === frameCount - 1, 'series range wrong');

  const range = model.frameRange();
  check(range.first === 0 && range.last === frameCount - 1, JSON.stringify(range));
  const entitySeries = model.seriesOf('ecs.entities');
  check(
    JSON.stringify(entitySeries.frames) === '[0,50000,120000]' &&
      JSON.stringify(entitySeries.values) === '[10,20,30]',
    JSON.stringify(entitySeries),
  );

  const timeline = model.timelineStatus();
  check(timeline.state === 'empty', JSON.stringify(timeline));
  check(
    timeline.reason === 'missing: this build has no scope recording',
    `timeline reason: ${timeline.reason}`,
  );
  const channels = model.channelRows();
  const scopesChannel = channels.find((channel) => channel.name === 'scopes');
  check(
    scopesChannel?.state === 'missing' && scopesChannel.reason === 'this build has no scope recording',
    JSON.stringify(channels),
  );
}

function graphDocument(surface, options = {}) {
  const nodeCount = options.nodeCount ?? 3;
  const droppedCount = options.droppedCount ?? 1;
  const bytesPerPixel = options.bytesPerPixel ?? 1.5;
  const captured = Boolean(options.captured);
  const nodes = Array.from({ length: nodeCount }, (_, index) => ({
    name: `node_${index}`,
    kind: 'pass',
    order: index,
    once_per_frame: false,
    reads: [],
    writes: [],
    state: index < droppedCount ? 'dropped' : 'ran',
    execution_order: index < droppedCount ? null : index - droppedCount,
    reason: index < droppedCount ? 'not needed' : null,
  }));
  return {
    schema_version: 1,
    timings: { frame_sequence: options.timingsFrameSequence ?? null },
    surfaces: [
      {
        surface_id: surface,
        budget_bytes_per_pixel: 4,
        bytes_per_pixel: bytesPerPixel,
        within_budget: true,
        captured,
        frame_context: captured
          ? {
              frame_sequence: options.captureFrameSequence ?? 0,
              surface_id: surface,
              size: [64, 64],
            }
          : null,
        nodes,
        resources: [],
        edges: [],
        once_per_frame: [],
        passes: captured ? [{ node: 'node_1', execution_order: 0 }] : [],
      },
    ],
  };
}

function checkRenderGraphCapture() {
  const model = createCaptureModel();
  model.beginWholeFile();
  const structure = graphDocument(0, { nodeCount: 3, droppedCount: 1, bytesPerPixel: 1.5 });
  const detail = graphDocument(0, {
    nodeCount: 3,
    droppedCount: 1,
    bytesPerPixel: 1.5,
    captured: true,
    timingsFrameSequence: 12,
    captureFrameSequence: 12,
  });
  const later = graphDocument(0, { nodeCount: 4, droppedCount: 2, bytesPerPixel: 1.8 });
  const otherSurface = graphDocument(1, { nodeCount: 2, droppedCount: 0, bytesPerPixel: 0.5 });
  feedLines(model, [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 3, source: 'trace' }),
    JSON.stringify({ kind: 'render_graph', n: 10, surface: 0, graph: structure }),
    JSON.stringify({ kind: 'render_graph', n: 10, surface: 0, graph: detail }),
    JSON.stringify({ kind: 'render_graph', n: 10, surface: 0, graph: structure }),
    JSON.stringify({ kind: 'render_graph', n: 20, surface: 0, graph: later }),
    JSON.stringify({ kind: 'render_graph', n: 10, surface: 1, graph: otherSurface }),
  ]);
  model.finishCapture();

  check(model.hasRenderGraphs(), 'render graph versions were not kept');
  check(model.renderGraphCount === 5, `received graph records: ${model.renderGraphCount}`);
  check(model.renderGraphKeptCount === 3, `kept graph versions: ${model.renderGraphKeptCount}`);
  check(JSON.stringify(model.renderGraphSurfaceIds()) === '[0,1]', JSON.stringify(model.renderGraphSurfaceIds()));

  const first = model.renderGraphAt(0, 10);
  check(first && first.captured, 'detail document did not replace structure');
  check(first.document.timings.frame_sequence === 12, JSON.stringify(first.document.timings));
  check(first.summary === 'first graph: 3 nodes, 1 dropped, 1.5 bytes per pixel', first.summary);
  const changed = model.renderGraphAt(0, 20);
  check(
    changed.summary.includes('+1 node') &&
      changed.summary.includes('+1 dropped') &&
      changed.summary.includes('bytes per pixel 1.5 -> 1.8'),
    changed.summary,
  );
  check(model.renderGraphAt(0, 10) === first, 'lookup by frame returned a different version');
  check(model.renderGraphsAtFrame(10).length === 2, JSON.stringify(model.renderGraphsAtFrame(10)));
  check(model.latestRenderGraph(0).frame === 20, JSON.stringify(model.latestRenderGraph(0)));
  check(model.latestRenderGraph().frame === 20, JSON.stringify(model.latestRenderGraph()));
  check(
    JSON.stringify(model.renderGraphVersionsForSurface(0).map((entry) => entry.frame)) === '[10,20]',
    JSON.stringify(model.renderGraphVersionsForSurface(0).map((entry) => entry.frame)),
  );
  check(model.frameRange().first === 10 && model.frameRange().last === 20, JSON.stringify(model.frameRange()));
  check(
    model.renderGraphVersions().map((entry) => `${entry.surface}:${entry.frame}`).join(',') ===
      '0:10,1:10,0:20',
    JSON.stringify(model.renderGraphVersions().map((entry) => `${entry.surface}:${entry.frame}`)),
  );

  const capped = createCaptureModel();
  capped.beginWholeFile();
  for (let frame = 0; frame < MAXIMUM_RENDER_GRAPHS + 5; frame += 1) {
    capped.handleRecordLine(
      JSON.stringify({
        kind: 'render_graph',
        n: frame,
        surface: 0,
        graph: graphDocument(0, { nodeCount: 1, droppedCount: 0, bytesPerPixel: 1 }),
      }),
    );
  }
  const cap = capped.renderGraphCapInfo();
  check(cap.capped && cap.kept === MAXIMUM_RENDER_GRAPHS && cap.dropped === 5, JSON.stringify(cap));
  check(capped.renderGraphAt(0, 0) !== null, 'the first graph was not kept');
  check(capped.renderGraphAt(0, MAXIMUM_RENDER_GRAPHS) === null, 'a graph over the cap was kept');
  capped.handleRecordLine(
    JSON.stringify({
      kind: 'render_graph',
      n: 0,
      surface: 0,
      graph: graphDocument(0, {
        nodeCount: 1,
        droppedCount: 0,
        bytesPerPixel: 1,
        captured: true,
      }),
    }),
  );
  check(capped.renderGraphAt(0, 0).captured, 'a detail upgrade over the cap was refused');
  check(capped.renderGraphKeptCount === MAXIMUM_RENDER_GRAPHS, `cap grew to ${capped.renderGraphKeptCount}`);
}

function capturedGraphDocument(surface) {
  return {
    schema_version: 1,
    timings: { frame_sequence: 12 },
    surfaces: [
      {
        surface_id: surface,
        budget_bytes_per_pixel: 4,
        bytes_per_pixel: 1.5,
        within_budget: true,
        captured: true,
        frame_context: {
          frame_sequence: 12,
          surface_id: surface,
          surface_kind: 'game',
          size: [64, 64],
          camera: { position: [0, 0, 5], near: 0.1, far: 1000, projection: 'perspective' },
          role_toggles: { shadow: true, reflection: false, indirect: false },
          provider_gate: { runs: true, answer: 'on', reason: null },
          ray_tracing: { on: true, reason: null },
          gbuffer_debug_view: null,
          resolution: { cache_hit: false, rebuilt: true, changed_fields: ['initial'] },
          timings_frame_sequence: null,
        },
        nodes: [
          {
            name: 'opaque',
            kind: 'rendering_chain_pass',
            order: 0,
            once_per_frame: false,
            reads: [],
            writes: ['surface'],
            state: 'ran',
            execution_order: 0,
            reason: null,
          },
          {
            name: 'overlay',
            kind: 'overlay_and_ui',
            order: 1,
            once_per_frame: false,
            reads: ['surface'],
            writes: [],
            state: 'ran',
            execution_order: 1,
            reason: null,
          },
          {
            name: 'spatial',
            kind: 'spatial_filter',
            order: 2,
            once_per_frame: false,
            reads: ['gbuffer'],
            writes: [],
            state: 'dropped',
            execution_order: null,
            reason: 'no traced reflection',
          },
        ],
        resources: [
          {
            name: 'surface',
            kind: 'texture',
            format: 'bgra8unorm',
            width: 64,
            height: 64,
            bytes: 16384,
            bytes_per_pixel: 4,
            external: true,
            previous_frame: false,
            producer: 'opaque',
            writers: ['opaque'],
            readers: ['overlay'],
            first_use: 0,
            last_use: 1,
            alias: null,
            allocation: { bytes: 16384 },
            this_frame: { bytes: 16384 },
            history: null,
          },
        ],
        edges: [{ from: 'opaque', to: 'overlay', resource: 'surface', kind: 'read' }],
        once_per_frame: [],
        passes: [
          {
            node: 'opaque',
            kind: 'rendering_chain_pass',
            execution_order: 0,
            chain_pass: { index: 0, label: 'Opaque', pass_kind: 'geometry' },
            shader: {},
            pipeline: {},
            attachments: [],
            bindings: [],
            work: {},
            cost: { cpu_record_ms: 0.2, gpu_ms: null, pipeline_statistics: null, gpu_frame_sequence: null },
          },
        ],
      },
    ],
  };
}

function checkRenderGraphView() {
  const structure = graphDocument(0, { nodeCount: 3, droppedCount: 1, bytesPerPixel: 1.5 });
  structure.surfaces[0].edges = [{ from: 'node_1', to: 'node_2', resource: 'surface', kind: 'read' }];
  const structureView = buildRenderGraphViewModel(structure, 0, 10, 'first graph: 3 nodes');
  check(structureView.hasGraph && !structureView.captured, 'structure view was not recognised');
  check(structureView.structureOnlyNote?.includes('Per-pass detail was not captured'), structureView.structureOnlyNote);
  check(structureView.passes.length === 0, JSON.stringify(structureView.passes));
  check(structureView.frameContext === null, JSON.stringify(structureView.frameContext));
  check(structureView.layout.nodes.length === 3, JSON.stringify(structureView.layout.nodes));
  check(
    structureView.layout.edges.length === 1 && structureView.layout.edges[0].label === 'surface',
    JSON.stringify(structureView.layout.edges),
  );
  check(structureView.timingNote.includes('change frame 10'), structureView.timingNote);
  check(structureView.gpuCostNote === null, structureView.gpuCostNote);

  const capturedView = buildRenderGraphViewModel(capturedGraphDocument(0), 0, 10, 'first graph: 3 nodes');
  check(capturedView.hasGraph && capturedView.captured, 'captured view was not recognised');
  check(capturedView.structureOnlyNote === null, capturedView.structureOnlyNote);
  check(capturedView.passes.length === 1 && capturedView.passes[0].node === 'opaque', JSON.stringify(capturedView.passes));
  check(capturedView.frameContext?.frameSequence === 12, JSON.stringify(capturedView.frameContext));
  check(capturedView.timingNote.includes('timings.frame_sequence 12'), capturedView.timingNote);
  check(capturedView.gpuCostNote?.includes('gpu_pass_times'), capturedView.gpuCostNote);
  check(capturedView.layout.edges[0].label === 'surface', JSON.stringify(capturedView.layout.edges));
  check(
    capturedView.resources.length === 1 && capturedView.resources[0].bytes === 16384,
    JSON.stringify(capturedView.resources),
  );
  const dropped = capturedView.nodes.find((node) => node.name === 'spatial');
  check(dropped?.state === 'dropped' && dropped.reason === 'no traced reflection', JSON.stringify(dropped));

  const empty = emptyRenderGraphViewModel();
  check(!empty.hasGraph && empty.message.includes('renderer'), empty.message);
  check(
    loadedFilePopoutUrl('a b.jsonl', 2, 9).includes('file=a+b.jsonl') &&
      loadedFilePopoutUrl('a b.jsonl', 2, 9).includes('n=9') &&
      loadedFilePopoutUrl('a b.jsonl', 2, 9).includes('surface=2'),
    loadedFilePopoutUrl('a b.jsonl', 2, 9),
  );
  check(livePopoutUrl() === 'render-graph.html?live=1', livePopoutUrl());
}

function checkNoScopesReason() {
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, [
    JSON.stringify({ kind: 'channel', name: 'scopes', state: 'gathered' }),
    JSON.stringify({ kind: 'metric', id: 1, name: 'engine.frame_time_ms', type: 'histogram' }),
    JSON.stringify({ kind: 'frame', n: 0, t_ns: 0, values: [[1, 4]] }),
    JSON.stringify({ kind: 'frame', n: 1, t_ns: 1000000, values: [[1, 5]] }),
  ]);
  model.finishCapture();
  const timeline = model.timelineStatus();
  check(timeline.state === 'empty' && timeline.reason === 'no scopes recorded', JSON.stringify(timeline));
}

function checkVersionRefusal() {
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 2, source: 'trace' }),
    JSON.stringify({ kind: 'frame', n: 0, t_ns: 0, values: [] }),
  ]);
  check(model.refusal && model.refusal.includes('version 2'), `v2 refusal: ${model.refusal}`);
  check(model.header === null, 'a refused header was kept');
  check(model.frames.length === 0, 'records after a refusal were ingested');
}

function checkScopeColumnStore() {
  const model = createCaptureModel();
  model.beginWholeFile();
  const lines = [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 3, source: 'trace' }),
    JSON.stringify({ kind: 'thread', id: 1, name: 'pill worker 0', root: 'other' }),
    JSON.stringify({ kind: 'thread', id: 0, name: 'main', root: 'frame' }),
    JSON.stringify({ kind: 'call_site', id: 1, name: 'frame', function: 'run', file: 'src/lib.rs', line: 10, lane: 'coarse' }),
    JSON.stringify({ kind: 'call_site', id: 2, name: 'physics', function: 'step', file: 'src/physics.rs', line: 20, lane: 'coarse' }),
    JSON.stringify({ kind: 'call_site', id: 3, name: 'inner', function: 'work', file: 'src/inner.rs', line: 5, lane: 'coarse' }),
    JSON.stringify({ kind: 'scope_node', node: 1, parent: 0, call_site: 1 }),
    JSON.stringify({ kind: 'scope_node', node: 2, parent: 1, call_site: 2, color: 255 }),
    JSON.stringify({ kind: 'scope_node', node: 3, parent: 2, call_site: 3 }),
  ];
  const frames = [
    { n: 0, t_ns: 2000, main: [[1, 2, 3, 4]], nodes: [1, 2, 3, 3], parents: [0, 1, 2, 2], begins: [0, 10, 20, 40], ends: [100, 80, 40, 60], text: [[1, 'bodies=64']], worker: [1, 2, 0, 0, 100] },
    { n: 1, t_ns: 2100, main: [[5]], nodes: [1], parents: [0], begins: [0], ends: [50], worker: null },
    { n: 2, t_ns: 3200, main: [[6]], nodes: [1], parents: [0], begins: [0], ends: [100], worker: null },
  ];
  for (const frame of frames) {
    lines.push(JSON.stringify({
      kind: 'scope_batch',
      n: frame.n,
      th: 0,
      t0: frame.n === 0 ? 1000 : frame.n === 1 ? 2000 : 3000,
      s: frame.main[0],
      node: frame.nodes,
      p: frame.parents,
      b: frame.begins,
      e: frame.ends,
      ...(frame.text ? { text: frame.text } : {}),
    }));
    if (frame.worker) {
      lines.push(JSON.stringify({
        kind: 'scope_batch',
        n: frame.n,
        th: 1,
        t0: 1000,
        s: [frame.worker[0]],
        node: [frame.worker[1]],
        p: [frame.worker[2]],
        b: [frame.worker[3]],
        e: [frame.worker[4]],
      }));
    }
    lines.push(JSON.stringify({ kind: 'frame', n: frame.n, t_ns: frame.t_ns, values: [] }));
  }
  lines.push(JSON.stringify({ kind: 'end', frames: frames.length }));
  feedLines(model, lines);
  model.finishCapture();

  check(model.storedScopeCount() === 7, `stored scopes: ${model.storedScopeCount()}`);
  check(model.scopeRecordCount === 7, `scope records: ${model.scopeRecordCount}`);
  const mainStore = model.scopeStore(0);
  check(mainStore && mainStore.count === 6, `main store count: ${mainStore?.count}`);
  check(mainStore.begin[0] === 1000 && mainStore.end[0] === 1100, 'absolute begin/end wrong');
  check(mainStore.depth[0] === 0 && mainStore.depth[1] === 1 && mainStore.depth[2] === 2 && mainStore.depth[3] === 2, `depths: ${mainStore.depth}`);
  check(mainStore.parent[0] === -1 && mainStore.parent[1] === 0 && mainStore.parent[2] === 1 && mainStore.parent[3] === 1, `parents: ${mainStore.parent}`);
  check(model.scopeText(mainStore.textIndex[1]) === 'bodies=64', 'scope text column wrong');
  check(mainStore.textIndex[0] === -1, 'a scope without text got a text index');
  check(model.nodeInfo(2).file === 'src/physics.rs' && model.nodeInfo(2).function === 'step' && model.nodeInfo(2).line === 20, JSON.stringify(model.nodeInfo(2)));
  check(model.nodeColor(2) === 255, `node color: ${model.nodeColor(2)}`);
  check(model.nodeStatisticsFor(2).count === 2 && model.nodeStatisticsFor(2).meanInclusiveNanoseconds === 85, JSON.stringify(model.nodeStatisticsFor(2)));
  check(model.nodeStatisticsFor(3).count === 2 && model.nodeStatisticsFor(3).meanInclusiveNanoseconds === 20, JSON.stringify(model.nodeStatisticsFor(3)));

  const layout = buildTimelineLayout(model);
  check(layout.threads.length === 2 && layout.threads[0].id === 0 && layout.threads[1].id === 1, 'thread order is not frame thread first');
  check(layout.threads[0].name === 'main' && layout.threads[1].name === 'pill worker 0', 'thread names wrong');
  const mainLayout = layout.threads[0];
  check(mainLayout.depths.length === 3, `depth rows: ${mainLayout.depths.length}`);
  check(mainLayout.depths[0].indices.length === 3 && mainLayout.depths[1].indices.length === 1 && mainLayout.depths[2].indices.length === 2, 'depth row counts wrong');
  check(mainLayout.selfNanoseconds[0] === 30 && mainLayout.selfNanoseconds[1] === 30 && mainLayout.selfNanoseconds[2] === 20, `self times: ${mainLayout.selfNanoseconds}`);

  const view = { viewStart: 1000, viewEnd: 2000, plotLeft: 0, plotWidth: 1000 };
  const depthOneY = THREAD_HEADER_HEIGHT + DEPTH_ROW_HEIGHT + DEPTH_ROW_HEIGHT / 2;
  const physicsHit = hitTestTimeline(layout, { ...view, x: 50, y: depthOneY });
  check(physicsHit?.kind === 'scope' && physicsHit.threadId === 0 && physicsHit.depth === 1 && physicsHit.node === 2, JSON.stringify(physicsHit));
  check(physicsHit.selfNanoseconds === 30, `hit self time: ${physicsHit.selfNanoseconds}`);
  const mainBottom = THREAD_HEADER_HEIGHT + mainLayout.depths.length * DEPTH_ROW_HEIGHT;
  const workerHit = hitTestTimeline(layout, {
    ...view,
    x: 90,
    y: mainBottom + THREAD_HEADER_HEIGHT + DEPTH_ROW_HEIGHT / 2,
  });
  check(workerHit?.kind === 'scope' && workerHit.threadId === 1 && workerHit.depth === 0, JSON.stringify(workerHit));
  check(hitTestTimeline(layout, { ...view, x: 500, y: depthOneY }) === null, 'empty time hit a scope');
  const headerHit = hitTestTimeline(layout, { ...view, x: 50, y: THREAD_HEADER_HEIGHT / 2 });
  check(headerHit?.kind === 'thread' && headerHit.threadId === 0, JSON.stringify(headerHit));
}

function checkScopeTrimming() {
  const model = createCaptureModel();
  model.beginWholeFile();
  const lines = [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 3, source: 'stream' }),
    JSON.stringify({ kind: 'metric', id: 1, name: 'engine.frame_time_ms', type: 'histogram', unit: 'ms' }),
    JSON.stringify({ kind: 'scope_node', node: 1, parent: 0, call_site: 1 }),
  ];
  for (let frame = 0; frame < 3; frame += 1) {
    if (frame === 0) {
      lines.push(JSON.stringify({ kind: 'dropped', n: 0, count: 7, total: 7 }));
    }
    lines.push(JSON.stringify({
      kind: 'scope_batch',
      n: frame,
      th: 0,
      t0: frame * 20,
      s: [1],
      node: [1],
      p: [0],
      b: [0],
      e: [10],
    }));
    lines.push(JSON.stringify({
      kind: 'frame',
      n: frame,
      t_ns: frame * 20 + 10,
      values: [[1, frame + 1]],
    }));
  }
  feedLines(model, lines);
  model.finishCapture();
  check(model.frames.length === 3 && model.storedScopeCount() === 3, 'trim setup wrong');
  const oneFrameBytes = model.scopeBytesEstimate() / 3;
  model.setScopeBudget(Math.floor(oneFrameBytes));
  const info = model.scopeBudgetInfo();
  check(model.frames.length === 3, `frames trimmed: ${model.frames.length}`);
  check(model.storedScopeCount() === 1, `scopes kept: ${model.storedScopeCount()}`);
  check(info.trimmedCount === 2 && model.scopeRecordCount === 3, JSON.stringify(info));
  check(info.trimmedRange.start === 0 && info.trimmedRange.end === 30, JSON.stringify(info.trimmedRange));
  check(model.frames[0].scopeTrimmed && !model.frames[2].scopeTrimmed, 'frame trim flags wrong');
  check(model.frames[0].drops === 7, `frame drops: ${model.frames[0].drops}`);
  const trimmedStore = model.scopeStore(0);
  check(trimmedStore.count === 1 && trimmedStore.droppedPrefix === 2, `trimmed store: ${trimmedStore.count}/${trimmedStore.droppedPrefix}`);
  check(model.seriesOf('engine.frame_time_ms').frames.length === 3, 'metrics were trimmed with scopes');
  check(model.scopeBudgetBytes === Math.floor(oneFrameBytes), 'budget not settable');
}

function checkScopeMerging() {
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 3, source: 'trace' }),
    JSON.stringify({ kind: 'thread', id: 0, name: 'main', root: 'frame' }),
    JSON.stringify({ kind: 'scope_node', node: 1, parent: 0, call_site: 1 }),
    JSON.stringify({
      kind: 'scope_batch',
      n: 0,
      th: 0,
      t0: 0,
      s: [1, 2, 3, 4, 5, 6],
      node: [1, 1, 1, 1, 1, 1],
      p: [0, 0, 0, 0, 0, 0],
      b: [0, 1000, 2000, 3000, 4000, 5000],
      e: [1000, 2000, 3000, 4000, 5000, 10000],
    }),
    JSON.stringify({ kind: 'frame', n: 0, t_ns: 10000, values: [] }),
  ]);
  const layout = buildTimelineLayout(model);
  const thread = layout.threads[0];
  const row = thread.depths[0];
  const zoomedOut = visibleBlocks(thread.store, row, 0, 10000, 4);
  check(zoomedOut.length === 2, `zoomed-out blocks: ${JSON.stringify(zoomedOut)}`);
  check(zoomedOut[0].count === 5 && zoomedOut[0].merged && zoomedOut[0].begin === 0 && zoomedOut[0].end === 5000, JSON.stringify(zoomedOut[0]));
  check(zoomedOut[1].count === 1 && !zoomedOut[1].merged && zoomedOut[1].begin === 5000 && zoomedOut[1].end === 10000, JSON.stringify(zoomedOut[1]));
  const zoomedIn = visibleBlocks(thread.store, row, 0, 10000, 5000);
  check(zoomedIn.length === 6 && zoomedIn.every((block) => block.count === 1 && !block.merged), `zoomed-in blocks: ${JSON.stringify(zoomedIn)}`);
  const range = visibleBlocks(thread.store, row, 1000, 3000, 2000);
  check(range.length === 3 && range[0].begin === 1000 && range[2].end === 4000, `visible range blocks: ${JSON.stringify(range)}`);
}

function checkMetricRows() {
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, [
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 3, source: 'trace' }),
    JSON.stringify({ kind: 'metric', id: 1, name: 'engine.frame_time_ms', type: 'histogram', unit: 'ms', channel: 'frame_time' }),
    JSON.stringify({ kind: 'metric', id: 2, name: 'engine.loop_period_ms', type: 'histogram', unit: 'ms', channel: 'frame_time' }),
    JSON.stringify({ kind: 'metric', id: 3, name: 'ecs.entities', type: 'gauge', unit: 'count', channel: 'entity_count' }),
    JSON.stringify({ kind: 'frame', n: 0, t_ns: 1000, values: [[1, 10], [2, 16], [3, 5]] }),
    JSON.stringify({ kind: 'frame', n: 1, t_ns: 2000, values: [[1, 20], [2, 14], [3, 7]] }),
    JSON.stringify({ kind: 'frame', n: 2, t_ns: 3000, values: [[1, 30], [2, 18]] }),
    JSON.stringify({ kind: 'frame', n: 3, t_ns: 4000, values: [[1, 40], [2, 20], [3, 9]] }),
  ]);
  model.finishCapture();

  const layout = buildMetricRows(model);
  check(layout.rows.length === 5, JSON.stringify(layout.rows.map((row) => row.kind)));
  check(layout.rows[0].kind === 'channel' && layout.rows[0].channel === 'frame_time' && layout.rows[0].seriesCount === 2, JSON.stringify(layout.rows[0]));
  check(layout.rows[1].kind === 'series' && layout.rows[1].name === 'engine.frame_time_ms' && !layout.rows[1].collapsed, JSON.stringify(layout.rows[1]));
  check(layout.rows[2].kind === 'series' && layout.rows[2].name === 'engine.loop_period_ms', JSON.stringify(layout.rows[2]));
  check(layout.rows[3].kind === 'channel' && layout.rows[3].channel === 'entity_count' && layout.rows[3].seriesCount === 1, JSON.stringify(layout.rows[3]));
  check(layout.rows[4].kind === 'series' && layout.rows[4].name === 'ecs.entities' && layout.rows[4].type === 'gauge', JSON.stringify(layout.rows[4]));
  check(layout.height === layout.rows.reduce((total, row) => total + row.height, 0), 'metric layout height wrong');

  const collapsedChannel = buildMetricRows(model, { collapsedChannels: new Set(['frame_time']) });
  check(collapsedChannel.rows.length === 3 && collapsedChannel.rows[0].collapsed, JSON.stringify(collapsedChannel.rows.map((row) => row.kind)));
  const collapsedSeries = buildMetricRows(model, { collapsedSeries: new Set(['engine.frame_time_ms']) });
  check(
    collapsedSeries.rows[1].collapsed &&
      collapsedSeries.rows[1].height === METRIC_SERIES_COLLAPSED_HEIGHT,
    JSON.stringify(collapsedSeries.rows[1]),
  );

  const frameSeries = model.seriesOf('engine.frame_time_ms');
  const first = nearestSeriesSample(model, frameSeries, 1400);
  check(first.frame === 0 && first.value === 10 && first.change === null, JSON.stringify(first));
  const second = nearestSeriesSample(model, frameSeries, 1700);
  check(second.frame === 1 && second.value === 20 && second.change === 10, JSON.stringify(second));
  const gaugeSeries = model.seriesOf('ecs.entities');
  const gaugeSample = nearestSeriesSample(model, gaugeSeries, 2800);
  check(gaugeSample.frame === 1 && gaugeSample.value === 7 && gaugeSample.change === 2, JSON.stringify(gaugeSample));
  const laterGauge = nearestSeriesSample(model, gaugeSeries, 3500);
  check(laterGauge.frame === 3 && laterGauge.value === 9 && laterGauge.change === 2, JSON.stringify(laterGauge));

  const histogramRange = visibleSeriesRange(model, frameSeries, 1500, 3200);
  check(
    histogramRange.first === 1 &&
      histogramRange.last === 3 &&
      histogramRange.minimum === 20 &&
      histogramRange.maximum === 30 &&
      histogramRange.count === 2,
    JSON.stringify(histogramRange),
  );
  const gaugeRange = visibleSeriesRange(model, gaugeSeries, 1500, 2500);
  check(
    gaugeRange.first === 1 &&
      gaugeRange.last === 2 &&
      gaugeRange.previous === 0 &&
      gaugeRange.minimum === 5 &&
      gaugeRange.maximum === 7,
    JSON.stringify(gaugeRange),
  );
}

checkSampleCapture();
checkWholeFileLimit();
checkSyntheticCapture();
checkScopeColumnStore();
checkScopeTrimming();
checkScopeMerging();
checkMetricRows();
checkRenderGraphCapture();
checkRenderGraphView();
checkNoScopesReason();
checkVersionRefusal();
console.log('live page checks passed');

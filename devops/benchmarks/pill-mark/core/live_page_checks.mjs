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
  check(model.header?.format === 'pill-capture' && model.header?.version === 2, 'sample header was not read');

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

  model.yMetric = 'engine.frame_time_ms';
  const chart = model.chartPoints();
  check(chart.points.length === 1 && chart.points[0].x === 12 && chart.points[0].y === 16.5, JSON.stringify(chart));
  model.yMetric = gauge;
  const steps = model.gaugeStepPoints();
  check(steps.length === 1 && steps[0].x === 12 && steps[0].y === 256, JSON.stringify(steps));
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
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 2, source: 'trace', trace: 'synthetic' }),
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
  model.yMetric = 'engine.frame_time_ms';
  const chart = model.chartPoints();
  check(chart.points.length === frameCount, `overview chart points: ${chart.points.length}`);
  check(chart.points[0].x === 0 && chart.points[chart.points.length - 1].x === frameCount - 1, 'chart range wrong');

  model.yMetric = 'ecs.entities';
  const steps = model.gaugeStepPoints();
  const expected = [
    { x: 0, y: 10 },
    { x: 50000, y: 20 },
    { x: 120000, y: 30 },
    { x: frameCount - 1, y: 30 },
  ];
  check(JSON.stringify(steps) === JSON.stringify(expected), `gauge steps: ${JSON.stringify(steps)}`);

  model.view = { set: true, start: 60000, end: 100000 };
  const brushed = model.gaugeStepPoints();
  check(
    JSON.stringify(brushed) === JSON.stringify([{ x: 60000, y: 20 }, { x: 100000, y: 20 }]),
    `brushed gauge steps: ${JSON.stringify(brushed)}`,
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
  model.yMetric = 'engine.frame_time_ms';
  const chartPointsStill = model.chartPoints();
  check(chartPointsStill.points.length === 40001, `brushed histogram points: ${chartPointsStill.points.length}`);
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
    JSON.stringify({ kind: 'header', format: 'pill-capture', version: 2, source: 'trace' }),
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

function checkNoSpansReason() {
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
  check(timeline.state === 'empty' && timeline.reason === 'no spans recorded', JSON.stringify(timeline));
}

checkSampleCapture();
checkWholeFileLimit();
checkSyntheticCapture();
checkRenderGraphCapture();
checkRenderGraphView();
checkNoSpansReason();
console.log('live page checks passed');

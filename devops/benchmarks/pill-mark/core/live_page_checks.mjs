// Node checks for the live page's capture model. `pill-mark.py self-test`
// runs this script with the checked-in sample capture and synthetic captures.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  WHOLE_FILE_BUDGET_LABEL,
  createCaptureModel,
  wholeFileBudgetRefusal,
} from '../viewer/capture_model.mjs';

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

function checkLegacySpansChannelName() {
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, [
    JSON.stringify({
      kind: 'channel',
      name: 'spans',
      state: 'missing',
      reason: 'this build has no scope recording',
    }),
    JSON.stringify({ kind: 'metric', id: 1, name: 'engine.frame_time_ms', type: 'histogram' }),
    JSON.stringify({ kind: 'frame', n: 0, t_ns: 0, values: [[1, 4]] }),
  ]);
  model.finishCapture();
  const timeline = model.timelineStatus();
  check(
    timeline.state === 'empty' && timeline.reason === 'missing: this build has no scope recording',
    JSON.stringify(timeline),
  );
}

function checkVersionOneLines() {
  const model = createCaptureModel();
  model.beginWholeFile();
  feedLines(model, [
    JSON.stringify({ kind: 'histogram', metric: 'frame_ms', frame: 0, values: [1.5, 2.5, 3.5] }),
  ]);
  const series = model.seriesOf('frame_ms');
  check(series && series.frames.length === 3, JSON.stringify(series));
  check(series.frames[0] === 0 && series.frames[2] === 2, JSON.stringify(series.frames));
  check(series.values[2] === 3.5, JSON.stringify(series.values));
}

checkSampleCapture();
checkWholeFileLimit();
checkSyntheticCapture();
checkNoSpansReason();
checkLegacySpansChannelName();
checkVersionOneLines();
console.log('live page checks passed');

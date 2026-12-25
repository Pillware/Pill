// DESCRIPTION: The PillMark viewer's charts, drawn as plain SVG in the look
//   the earlier Chart.js dashboard had: small grey axis text, faint grid
//   lines, a legend of small boxes along the top, and the same marks -
//
//     samplesChart    every sample in the order it was taken, the 95%
//                     interval shaded behind it, a dashed median line, IQR
//                     outliers as red crosses and the baseline's samples in grey
//     histogramChart  the sample distribution in Sturges' bins
//     barChart        horizontal bars, this run in blue against the baseline
//                     in grey (red stays reserved for regressions and outliers)
//     trendChart      one metric's median across every stored run
//     sparkline       the faint line the sidebar shows beside each metric
//
//   Every chart takes plain numbers and returns an SVG element; none fetches
//   data or computes a verdict. Colours come from CSS custom properties
//   (styles.css), so the stylesheet stays the one place a colour is defined.
//   The hover layer is one tooltip element the page owns (`setTooltipHost`).
//
// --- SCRIPT ---

const SVG_NAMESPACE = 'http://www.w3.org/2000/svg';

let tooltipElement = null;

/** Hands the charts the page's one tooltip element. */
export function setTooltipHost(element) {
  tooltipElement = element;
}

/** Shows the tooltip near the pointer: `rows` are `{ value, label, swatch }`. */
export function showTooltip(event, title, rows) {
  if (!tooltipElement) return;
  tooltipElement.replaceChildren();
  if (title) {
    const heading = document.createElement('div');
    heading.className = 'tooltip-title';
    heading.textContent = title;
    tooltipElement.appendChild(heading);
  }
  for (const row of rows) {
    const line = document.createElement('div');
    line.className = 'tooltip-row';
    if (row.swatch) {
      const key = document.createElement('span');
      key.className = 'tooltip-key';
      key.style.background = row.swatch;
      line.appendChild(key);
    }
    const value = document.createElement('strong');
    value.textContent = row.value;
    line.appendChild(value);
    if (row.label) {
      const label = document.createElement('span');
      label.className = 'tooltip-label';
      label.textContent = row.label;
      line.appendChild(label);
    }
    tooltipElement.appendChild(line);
  }
  tooltipElement.hidden = false;
  // Keep the tooltip inside the viewport: flip left of the pointer near the edge.
  const margin = 14;
  const box = tooltipElement.getBoundingClientRect();
  let left = event.clientX + margin;
  let top = event.clientY + margin;
  if (left + box.width > window.innerWidth - 8) left = event.clientX - box.width - margin;
  if (top + box.height > window.innerHeight - 8) top = event.clientY - box.height - margin;
  tooltipElement.style.left = `${Math.max(8, left)}px`;
  tooltipElement.style.top = `${Math.max(8, top)}px`;
}

/** Hides the tooltip. */
export function hideTooltip() {
  if (tooltipElement) tooltipElement.hidden = true;
}

/** A CSS custom property's value on the root element. */
export function cssColor(name) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

/** Creates an SVG element with attributes. */
function svgElement(tag, attributes = {}) {
  const element = document.createElementNS(SVG_NAMESPACE, tag);
  for (const [key, value] of Object.entries(attributes)) {
    if (value !== undefined && value !== null) element.setAttribute(key, String(value));
  }
  return element;
}

/** An SVG root sized by its viewBox, scaling to its container's width. */
function svgRoot(width, height, className) {
  return svgElement('svg', {
    viewBox: `0 0 ${width} ${height}`,
    width: '100%',
    preserveAspectRatio: 'xMinYMin meet',
    class: className,
    role: 'img',
  });
}

/** Adds a text node to an SVG parent. */
function svgText(parent, x, y, text, attributes = {}) {
  const element = svgElement('text', { x, y, ...attributes });
  element.textContent = text;
  parent.appendChild(element);
  return element;
}

/**
 * Round tick values covering [minimum, maximum], about `count` of them. The
 * first tick is at or below `minimum` and the last at or above `maximum`, so
 * an axis built from them always holds the data.
 */
export function niceTicks(minimum, maximum, count = 5) {
  if (!Number.isFinite(minimum) || !Number.isFinite(maximum)) return [0];
  if (minimum === maximum) {
    const pad = Math.abs(minimum) * 0.1 || 1;
    minimum -= pad;
    maximum += pad;
  }
  const rawStep = (maximum - minimum) / Math.max(1, count);
  const magnitude = 10 ** Math.floor(Math.log10(rawStep));
  const normalized = rawStep / magnitude;
  const step = (normalized >= 5 ? 10 : normalized >= 2 ? 5 : normalized >= 1 ? 2 : 1) * magnitude;
  const ticks = [];
  const last = Math.ceil(maximum / step - 1e-9) * step;
  for (let value = Math.floor(minimum / step + 1e-9) * step; value <= last + step * 1e-9; value += step) {
    ticks.push(Math.abs(value) < step * 1e-9 ? 0 : value);
  }
  return ticks;
}

/** A linear scale from a domain onto a pixel range. */
function linearScale(domainLow, domainHigh, rangeLow, rangeHigh) {
  const width = domainHigh - domainLow || 1;
  return (value) => rangeLow + ((value - domainLow) / width) * (rangeHigh - rangeLow);
}

/** A quantile of already sorted values, linearly interpolated. */
function quantile(sorted, fraction) {
  if (!sorted.length) return NaN;
  const position = fraction * (sorted.length - 1);
  const lower = Math.floor(position);
  const upper = Math.min(lower + 1, sorted.length - 1);
  return sorted[lower] + (sorted[upper] - sorted[lower]) * (position - lower);
}

/** The legend along the top: a small box and a name per series, centred. */
function drawLegend(svg, width, entries) {
  const legend = svgElement('g', { class: 'chart-legend' });
  const itemWidths = entries.map((entry) => 18 + entry.name.length * 5.6 + 14);
  let x = (width - itemWidths.reduce((sum, value) => sum + value, 0)) / 2;
  entries.forEach((entry, index) => {
    legend.appendChild(svgElement('rect', { x, y: 6, width: 10, height: 10, fill: entry.color, rx: 1 }));
    svgText(legend, x + 15, 15, entry.name, { class: 'legend-label' });
    x += itemWidths[index];
  });
  svg.appendChild(legend);
}

/** Horizontal grid lines with value labels on the left. */
function drawValueGrid(svg, ticks, y, left, right, format) {
  const grid = svgElement('g', { class: 'grid' });
  for (const tick of ticks) {
    grid.appendChild(svgElement('line', { x1: left, x2: right, y1: y(tick), y2: y(tick) }));
    svgText(grid, left - 8, y(tick) + 3.5, format(tick), { 'text-anchor': 'end', class: 'axis-label' });
  }
  svg.appendChild(grid);
}

/** A rotated axis title along the left edge. */
function drawYTitle(svg, text, top, bottom) {
  const middle = (top + bottom) / 2;
  svgText(svg, 12, middle, text, { class: 'axis-title', 'text-anchor': 'middle', transform: `rotate(-90 12 ${middle})` });
}

// =============================================================================
// Samples: every sample in the order it was taken
// =============================================================================

/**
 * The per-sample scatter: regular samples, IQR outliers drawn as red crosses,
 * the 95% interval of the median shaded behind them, a dashed median line,
 * and the baseline's samples in grey when one is selected.
 */
export function samplesChart({ current, baseline, interval, median, format, unitLabel, valueTitle }) {
  const width = 640;
  const height = 300;
  const left = 74;
  const right = 14;
  const top = 26;
  const bottom = 40;
  const svg = svgRoot(width, height, 'chart samples-chart');
  const series = [current || [], baseline || []];
  const all = series.flat();
  if (!all.length) return svg;
  // The axis starts at zero unless the samples sit in a narrow band far from
  // it; then it zooms to the band, or every sample would land on one line.
  const dataHigh = Math.max(...all, interval ? interval[1] : -Infinity);
  const dataLow = Math.min(...all, interval ? interval[0] : Infinity);
  const narrow = dataHigh > 0 && (dataHigh - dataLow) / dataHigh < 0.25;
  const padding = (dataHigh - dataLow) * 0.15 || Math.abs(dataHigh) * 0.02 || 1;
  const ticks = narrow ? niceTicks(dataLow - padding, dataHigh + padding, 5) : niceTicks(0, dataHigh * 1.05, 5);
  const yLow = ticks[0];
  const yHigh = ticks[ticks.length - 1];
  const count = Math.max(current.length, (baseline || []).length, 2);
  const x = linearScale(1, count, left + 8, width - right - 8);
  const y = linearScale(yLow, yHigh, height - bottom, top);
  const sampleFill = cssColor('--chart-sample');
  const sampleStroke = cssColor('--chart-sample-border');
  const baselineFill = cssColor('--chart-baseline');

  // The interval band sits behind everything else.
  if (interval && interval[0] !== interval[1]) {
    svg.appendChild(
      svgElement('rect', {
        x: left,
        y: y(interval[1]),
        width: width - left - right,
        height: Math.max(1, y(interval[0]) - y(interval[1])),
        fill: cssColor('--chart-band'),
      }),
    );
  }
  drawValueGrid(svg, ticks, y, left, width - right, format);
  const xGrid = svgElement('g', { class: 'grid' });
  for (const tick of niceTicks(1, count, Math.min(8, count - 1))) {
    if (tick < 1 || tick > count || !Number.isInteger(tick)) continue;
    xGrid.appendChild(svgElement('line', { x1: x(tick), x2: x(tick), y1: top, y2: height - bottom }));
    svgText(xGrid, x(tick), height - bottom + 14, String(tick), { 'text-anchor': 'middle', class: 'axis-label' });
  }
  svg.appendChild(xGrid);
  svgText(svg, (left + width - right) / 2, height - 6, 'Sample', { 'text-anchor': 'middle', class: 'axis-title' });
  drawYTitle(svg, valueTitle || unitLabel || 'Value', top, height - bottom);

  // Outliers by the 1.5 IQR rule, from the current run only.
  const sorted = [...current].sort((first, second) => first - second);
  const lowerFence = quantile(sorted, 0.25) - 1.5 * (quantile(sorted, 0.75) - quantile(sorted, 0.25));
  const upperFence = quantile(sorted, 0.75) + 1.5 * (quantile(sorted, 0.75) - quantile(sorted, 0.25));
  const hasOutliers = current.length >= 4 && current.some((value) => value < lowerFence || value > upperFence);

  const legendEntries = [{ name: 'This run', color: sampleStroke }];
  if (hasOutliers) legendEntries.push({ name: 'Outliers', color: cssColor('--chart-outlier') });
  if (baseline && baseline.length) legendEntries.push({ name: 'Baseline', color: baselineFill });
  if (legendEntries.length > 1) drawLegend(svg, width, legendEntries);

  const drawPoint = (value, index, kind) => {
    const cx = x(index + 1);
    const cy = y(value);
    const group = svgElement('g', { class: 'sample-point' });
    group.appendChild(svgElement('circle', { cx, cy, r: 10, class: 'hit-area' }));
    if (kind === 'outlier') {
      const size = 3.5;
      const color = cssColor('--chart-outlier-border');
      group.appendChild(svgElement('line', { x1: cx - size, y1: cy - size, x2: cx + size, y2: cy + size, stroke: color, 'stroke-width': 1.5 }));
      group.appendChild(svgElement('line', { x1: cx - size, y1: cy + size, x2: cx + size, y2: cy - size, stroke: color, 'stroke-width': 1.5 }));
    } else if (kind === 'baseline') {
      group.appendChild(svgElement('circle', { cx, cy, r: 2.5, fill: baselineFill, stroke: cssColor('--chart-baseline-border'), 'stroke-width': 1 }));
    } else {
      group.appendChild(svgElement('circle', { cx, cy, r: 3, fill: sampleFill, stroke: sampleStroke, 'stroke-width': 1 }));
    }
    group.addEventListener('pointermove', (event) =>
      showTooltip(event, `sample ${index + 1}`, [{ value: format(value), label: kind === 'baseline' ? 'baseline' : kind === 'outlier' ? 'outlier' : 'this run' }]),
    );
    group.addEventListener('pointerleave', hideTooltip);
    svg.appendChild(group);
  };
  (baseline || []).forEach((value, index) => drawPoint(value, index, 'baseline'));
  current.forEach((value, index) => drawPoint(value, index, value < lowerFence || value > upperFence ? (hasOutliers ? 'outlier' : 'sample') : 'sample'));

  // The dashed median line, labelled at its left end where no sample sits.
  if (Number.isFinite(median)) {
    const lineY = y(median);
    const color = cssColor('--chart-mean');
    svg.appendChild(svgElement('line', { x1: left, x2: width - right, y1: lineY, y2: lineY, stroke: color, 'stroke-width': 1, 'stroke-dasharray': '6 3' }));
    svgText(svg, left + 4, lineY - 5, `median ${format(median)}`, { 'text-anchor': 'start', class: 'mean-label' });
  }
  return svg;
}

// =============================================================================
// Distribution: a histogram in Sturges' bins
// =============================================================================

/** The sample distribution; the bin count follows Sturges' rule, at least five bins. */
export function histogramChart({ current, format, unitLabel, valueTitle }) {
  const width = 640;
  const height = 300;
  const left = 54;
  const right = 14;
  const top = 18;
  const bottom = 40;
  const svg = svgRoot(width, height, 'chart histogram-chart');
  if (!current.length) return svg;
  const binCount = Math.max(5, Math.ceil(Math.log2(current.length) + 1));
  const minimum = Math.min(...current);
  const maximum = Math.max(...current);
  const range = maximum - minimum || 1;
  const binWidth = range / binCount;
  const bins = new Array(binCount).fill(0);
  for (const value of current) {
    bins[Math.min(Math.floor((value - minimum) / binWidth), binCount - 1)] += 1;
  }
  const countTicks = niceTicks(0, Math.max(...bins), 4).filter((tick) => Number.isInteger(tick));
  const yHigh = Math.max(countTicks[countTicks.length - 1], Math.max(...bins));
  const y = linearScale(0, yHigh, height - bottom, top);
  const slot = (width - left - right) / binCount;
  drawValueGrid(svg, countTicks, y, left, width - right, (value) => String(value));
  drawYTitle(svg, 'Count', top, height - bottom);
  svgText(svg, (left + width - right) / 2, height - 6, valueTitle || unitLabel || 'Value', { 'text-anchor': 'middle', class: 'axis-title' });
  const labelEvery = Math.ceil(binCount / 8);
  bins.forEach((count, index) => {
    const binLow = minimum + index * binWidth;
    const barX = left + index * slot;
    const group = svgElement('g', { class: 'histogram-bin' });
    group.appendChild(svgElement('rect', { x: barX, y: top, width: slot, height: height - bottom - top, class: 'hit-area' }));
    if (count > 0) {
      group.appendChild(
        svgElement('rect', {
          x: barX + 0.5,
          y: y(count),
          width: Math.max(1, slot - 1),
          height: height - bottom - y(count),
          fill: cssColor('--chart-bar'),
          stroke: cssColor('--chart-sample-border'),
          'stroke-width': 1,
        }),
      );
    }
    if (index % labelEvery === 0) {
      svgText(svg, barX + slot / 2, height - bottom + 14, format(binLow), { 'text-anchor': 'middle', class: 'axis-label' });
    }
    group.addEventListener('pointermove', (event) =>
      showTooltip(event, `${format(binLow)} – ${format(binLow + binWidth)}`, [{ value: `${count}`, label: count === 1 ? 'sample' : 'samples' }]),
    );
    group.addEventListener('pointerleave', hideTooltip);
    svg.appendChild(group);
  });
  return svg;
}

// =============================================================================
// Bars: this run against the baseline
// =============================================================================

/**
 * Horizontal bars, one category per row: this run in blue and the baseline in
 * grey below it, on one shared value axis.
 *
 * categories: [{ label, current, baseline }]
 */
export function barChart({ categories, format, axisTitle }) {
  const width = 900;
  const left = 170;
  const right = 24;
  const hasBaseline = categories.some((category) => category.baseline !== null && category.baseline !== undefined);
  const rowHeight = hasBaseline ? 56 : 36;
  const top = 34;
  const bottom = 44;
  const height = top + categories.length * rowHeight + bottom;
  const svg = svgRoot(width, height, 'chart bar-chart');
  const values = categories.flatMap((category) => [category.current, category.baseline]).filter((value) => Number.isFinite(value));
  if (!values.length) return svg;
  const ticks = niceTicks(0, Math.max(...values), 8);
  const xHigh = ticks[ticks.length - 1];
  const x = linearScale(0, xHigh, left, width - right);
  const currentColor = cssColor('--series-this-run');
  const baselineColor = cssColor('--series-baseline');
  drawLegend(svg, width, hasBaseline ? [{ name: 'This run', color: currentColor }, { name: 'Baseline', color: baselineColor }] : [{ name: 'This run', color: currentColor }]);

  const grid = svgElement('g', { class: 'grid' });
  for (const tick of ticks) {
    grid.appendChild(svgElement('line', { x1: x(tick), x2: x(tick), y1: top, y2: height - bottom }));
    svgText(grid, x(tick), height - bottom + 16, format(tick), { 'text-anchor': 'middle', class: 'axis-label' });
  }
  svg.appendChild(grid);
  svgText(svg, (left + width - right) / 2, height - 8, axisTitle, { 'text-anchor': 'middle', class: 'axis-title' });

  categories.forEach((category, index) => {
    const rowTop = top + index * rowHeight;
    const barHeight = hasBaseline ? 18 : 20;
    const group = svgElement('g', { class: 'bar-row' });
    group.appendChild(svgElement('rect', { x: 0, y: rowTop, width, height: rowHeight, class: 'hit-area' }));
    svgText(group, left - 10, rowTop + rowHeight / 2 + 3.5, category.label, { 'text-anchor': 'end', class: 'axis-label category-label' });
    const firstY = rowTop + (rowHeight - (hasBaseline ? barHeight * 2 + 4 : barHeight)) / 2;
    if (Number.isFinite(category.current)) {
      group.appendChild(svgElement('rect', { x: left, y: firstY, width: Math.max(1, x(category.current) - left), height: barHeight, fill: currentColor }));
    }
    if (hasBaseline && Number.isFinite(category.baseline)) {
      group.appendChild(svgElement('rect', { x: left, y: firstY + barHeight + 4, width: Math.max(1, x(category.baseline) - left), height: barHeight, fill: baselineColor }));
    }
    group.addEventListener('pointermove', (event) =>
      showTooltip(event, category.label, [
        { value: format(category.current), label: 'this run', swatch: currentColor },
        ...(hasBaseline ? [{ value: format(category.baseline), label: 'baseline', swatch: baselineColor }] : []),
      ]),
    );
    group.addEventListener('pointerleave', hideTooltip);
    svg.appendChild(group);
  });
  return svg;
}

// =============================================================================
// History: one metric's median across every stored run
// =============================================================================

/**
 * One point per stored run, oldest left, with the 95% interval as a band.
 * The selected run is marked in blue and the baseline in grey; clicking (or
 * focusing and pressing Enter) a point selects it (shift-click: as the baseline).
 */
export function trendChart({ points, format, currentRunId, baselineRunId, onSelectRun, compact = false }) {
  const width = 640;
  const height = compact ? 220 : 300;
  const left = 74;
  const right = 18;
  const top = 18;
  const bottom = compact ? 30 : 40;
  const svg = svgRoot(width, height, 'chart trend-chart');
  const valid = points.filter((point) => point.median !== null && point.median !== undefined);
  if (!valid.length) return svg;
  const lows = valid.map((point) => point.confidence_low ?? point.median);
  const highs = valid.map((point) => point.confidence_high ?? point.median);
  const ticks = niceTicks(Math.min(...lows), Math.max(...highs), 4);
  const yLow = Math.min(ticks[0], ...lows);
  const yHigh = Math.max(ticks[ticks.length - 1], ...highs);
  const x = linearScale(0, Math.max(1, valid.length - 1), left + 10, width - right - 10);
  const y = linearScale(yLow, yHigh, height - bottom, top);
  const lineColor = cssColor('--chart-sample-border');
  drawValueGrid(svg, ticks, y, left, width - right, format);
  svgText(svg, (left + width - right) / 2, height - 8, 'Stored runs, oldest to newest', { 'text-anchor': 'middle', class: 'axis-title' });

  if (valid.length > 1) {
    const upper = valid.map((point, index) => `${x(index)},${y(point.confidence_high ?? point.median)}`);
    const lower = valid.map((point, index) => `${x(index)},${y(point.confidence_low ?? point.median)}`).reverse();
    svg.appendChild(svgElement('polygon', { points: [...upper, ...lower].join(' '), fill: cssColor('--chart-band') }));
    svg.appendChild(
      svgElement('polyline', {
        points: valid.map((point, index) => `${x(index)},${y(point.median)}`).join(' '),
        fill: 'none',
        stroke: lineColor,
        'stroke-width': 1.5,
        'stroke-linejoin': 'round',
      }),
    );
  }
  valid.forEach((point, index) => {
    const isCurrent = point.run_id === currentRunId;
    const isBaseline = point.run_id === baselineRunId;
    const color = isCurrent ? cssColor('--series-this-run') : isBaseline ? cssColor('--series-baseline-solid') : lineColor;
    const group = svgElement('g', {
      class: 'trend-point',
      tabindex: onSelectRun ? 0 : null,
      role: onSelectRun ? 'button' : null,
      'aria-label': onSelectRun ? `${point.label || point.run_id}: ${format(point.median)}. Enter selects the run, Shift+Enter makes it the baseline.` : null,
    });
    group.appendChild(svgElement('circle', { cx: x(index), cy: y(point.median), r: 12, class: 'hit-area' }));
    group.appendChild(svgElement('circle', { class: 'trend-dot', cx: x(index), cy: y(point.median), r: isCurrent || isBaseline ? 5 : 3, fill: color, stroke: cssColor('--surface-elevated'), 'stroke-width': 1.5 }));
    group.addEventListener('pointermove', (event) =>
      showTooltip(event, point.label || point.run_id, [
        { value: format(point.median), label: 'median', swatch: color },
        ...(point.confidence_low !== null && point.confidence_low !== undefined
          ? [{ value: `${format(point.confidence_low)} – ${format(point.confidence_high)}`, label: '95% interval' }]
          : []),
        { value: `${point.git_commit_short}${point.git_dirty ? '*' : ''}`, label: (point.timestamp || '').replace('T', ' ').slice(0, 16) },
        ...(isCurrent ? [{ value: 'selected run', label: '' }] : isBaseline ? [{ value: 'baseline', label: '' }] : []),
      ]),
    );
    group.addEventListener('pointerleave', hideTooltip);
    if (onSelectRun) {
      group.style.cursor = 'pointer';
      group.addEventListener('click', (event) => onSelectRun(point.run_id, event.shiftKey));
      group.addEventListener('keydown', (event) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        onSelectRun(point.run_id, event.shiftKey);
      });
    }
    svg.appendChild(group);
  });
  return svg;
}

// =============================================================================
// Sparkline: the faint history line in the sidebar
// =============================================================================

/** A tiny line through `values`, thinned to at most 200 points. */
export function sparkline(values, width = 80, height = 20) {
  const finite = values.filter((value) => Number.isFinite(value));
  if (finite.length < 2) return null;
  const minimum = Math.min(...finite);
  const maximum = Math.max(...finite);
  const range = maximum - minimum || 1;
  const step = finite.length > 200 ? Math.floor(finite.length / 200) : 1;
  const thinned = finite.filter((_, index) => index % step === 0);
  const xScale = (width - 2) / (thinned.length - 1);
  const yScale = (height - 2) / range;
  const points = thinned.map((value, index) => `${(1 + index * xScale).toFixed(1)},${(height - 1 - (value - minimum) * yScale).toFixed(1)}`).join(' ');
  const svg = svgElement('svg', { width, height, viewBox: `0 0 ${width} ${height}`, class: 'sparkline-svg', 'aria-hidden': 'true' });
  svg.appendChild(
    svgElement('polyline', {
      fill: 'none',
      stroke: 'currentColor',
      'stroke-width': 1.2,
      'stroke-linecap': 'round',
      'stroke-linejoin': 'round',
      opacity: 0.4,
      points,
    }),
  );
  return svg;
}

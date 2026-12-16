// Formatting and verdict wording for the Pill Lab report page.

export const MILLISECONDS_PER_UNIT = { ns: 1e-6, us: 1e-3, ms: 1, s: 1000 };

/**
 * A duration in milliseconds as the dashboard writes it: 300 µs, 4.00 ms,
 * 53.2 ms, 430 ms, 1.30 s. The tens of milliseconds keep one decimal because
 * frame times live there and a whole number would hide a 2% change.
 */
export function formatMilliseconds(milliseconds) {
  const magnitude = Math.abs(milliseconds);
  if (magnitude === 0) return '0 ms';
  if (magnitude < 0.001) return `${(milliseconds * 1e6).toFixed(0)} ns`;
  if (magnitude < 1) return `${(milliseconds * 1000).toFixed(0)} µs`;
  if (magnitude < 10) return `${milliseconds.toFixed(2)} ms`;
  if (magnitude < 100) return `${milliseconds.toFixed(1)} ms`;
  if (magnitude < 1000) return `${milliseconds.toFixed(0)} ms`;
  if (magnitude < 60000) return `${(milliseconds / 1000).toFixed(2)} s`;
  const minutes = Math.floor(milliseconds / 60000);
  return `${minutes}m ${((milliseconds - minutes * 60000) / 1000).toFixed(0)}s`;
}

/** A value in its unit. */
export function formatValue(value, unit) {
  if (value === null || value === undefined || Number.isNaN(value)) return '-';
  if (unit in MILLISECONDS_PER_UNIT) return formatMilliseconds(value * MILLISECONDS_PER_UNIT[unit]);
  if (unit === 'percent') return `${value.toFixed(1)}%`;
  if (unit === 'fps') return `${value.toFixed(1)} fps`;
  if (unit === 'ratio') return `${value.toFixed(2)}x`;
  if (unit === 'bytes') {
    if (Math.abs(value) >= 1024 ** 3) return `${(value / 1024 ** 3).toFixed(1)} GB`;
    if (Math.abs(value) >= 1024 ** 2) return `${(value / 1024 ** 2).toFixed(1)} MB`;
    if (Math.abs(value) >= 1024) return `${(value / 1024).toFixed(1)} KB`;
    return `${value.toFixed(0)} B`;
  }
  return Number.isInteger(value) ? value.toLocaleString('en-US') : value.toLocaleString('en-US', { maximumFractionDigits: 2 });
}

/** The unit suffix a value gets. */
export function unitLabel(unit) {
  return { ns: 'ns', us: 'µs', ms: 'ms', s: 's', fps: 'fps', count: 'count', percent: '%', bytes: 'bytes', ratio: 'x' }[unit] || unit;
}

/** The full axis title naming the quantity and its unit, not just the unit. */
export function valueAxisTitle(unit) {
  const quantity = { ns: 'Time', us: 'Time', ms: 'Time', s: 'Time', fps: 'Frame rate', count: 'Count', percent: 'Percent', bytes: 'Size', ratio: 'Ratio' }[unit] || 'Value';
  if (unit === 'count') return quantity;
  return `${quantity} (${unitLabel(unit)})`;
}

/** A signed relative change: `+3.89%`. */
export function formatRatioPercent(ratio) {
  if (ratio === null || ratio === undefined) return '-';
  return `${(ratio * 100).toFixed(2).replace(/^(?!-)/, '+')}%`;
}

/** `2026-11-28T23:41:07+01:00` -> `2026-11-28 23:41:07`. */
export function formatTimestamp(iso) {
  return (iso || '').replace('T', ' ').slice(0, 19);
}

// The verdicts as words; a verdict never rests on colour alone.
export const VERDICT_WORDS = {
  regressed: 'regressed',
  improved: 'improved',
  noise: 'within noise',
  too_few_samples: 'too few samples',
  unchanged: 'unchanged',
  only_current: 'new',
  only_baseline: 'gone',
  informational: 'reported only',
  single: '',
};
export const CHANGED_VERDICTS = new Set(['regressed', 'improved', 'noise', 'too_few_samples', 'only_current', 'only_baseline']);

/** The short phrase a tile or header shows beside a change, from the server's verdict text. */
export function shortVerdict(row) {
  return row.verdict_text || VERDICT_WORDS[row.verdict] || '';
}



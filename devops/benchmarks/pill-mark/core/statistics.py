"""
The statistics behind every PillMark summary and comparison.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    Benchmark timings on a developer machine are skewed (a run is never faster
    than the machine allows, but it can be arbitrarily slower) and come in
    small batches, so every estimate here is distribution-free:

      * the centre of a metric is its median, not its mean;
      * its uncertainty is a bootstrap percentile interval of the median;
      * two runs are told apart with the two-sided Mann-Whitney U test, exact
        for small tie-free samples and the normal approximation otherwise;
      * the size of a change is the relative change of the medians, with its
        own bootstrap interval.

    Every resampling uses a fixed seed, so the same two files always produce
    the same verdict - in the CLI, in the viewer and in a later session.

--- SCRIPT ---
"""

# Standard library
import math
import random
from typing import Dict, List, Optional, Sequence, Tuple

# The interval every summary and comparison reports.
CONFIDENCE_LEVEL = 0.95
# Bootstrap resamples. Large samples get fewer: their interval is already tight
# and the resampling cost grows with the sample count.
BOOTSTRAP_RESAMPLES = 2000
BOOTSTRAP_RESAMPLES_LARGE = 600
LARGE_SAMPLE_COUNT = 200
# A fixed seed keeps every interval reproducible across tools and sessions.
BOOTSTRAP_SEED = 7919
# The exact Mann-Whitney distribution is enumerated up to this many samples per
# side; above it the normal approximation is accurate.
EXACT_RANK_TEST_LIMIT = 30


def median(values: Sequence[float]) -> float:
    """The median of `values`, which must not be empty."""
    ordered = sorted(values)
    return percentile_of_sorted(ordered, 0.5)


def percentile_of_sorted(ordered: Sequence[float], fraction: float) -> float:
    """The `fraction` percentile of already sorted values, linearly interpolated."""
    if not ordered:
        raise ValueError("percentile of an empty sample")
    if len(ordered) == 1:
        return float(ordered[0])
    position = fraction * (len(ordered) - 1)
    lower_index = int(math.floor(position))
    upper_index = min(lower_index + 1, len(ordered) - 1)
    weight = position - lower_index
    return float(ordered[lower_index]) * (1.0 - weight) + float(ordered[upper_index]) * weight


def _resample_count(sample_count: int) -> int:
    """How many bootstrap resamples a sample of `sample_count` values gets."""
    return BOOTSTRAP_RESAMPLES_LARGE if sample_count > LARGE_SAMPLE_COUNT else BOOTSTRAP_RESAMPLES


def bootstrap_median_interval(values: Sequence[float]) -> Optional[Tuple[float, float]]:
    """The bootstrap percentile interval of the median, or None below three samples."""
    if len(values) < 3:
        return None
    generator = random.Random(BOOTSTRAP_SEED)
    sample = list(values)
    count = len(sample)
    medians: List[float] = []
    # Each resample draws `count` values with replacement and keeps its median.
    for _ in range(_resample_count(count)):
        resample = sorted(generator.choice(sample) for _ in range(count))
        medians.append(percentile_of_sorted(resample, 0.5))
    medians.sort()
    tail = (1.0 - CONFIDENCE_LEVEL) / 2.0
    return percentile_of_sorted(medians, tail), percentile_of_sorted(medians, 1.0 - tail)


def bootstrap_relative_change_interval(
    current: Sequence[float], baseline: Sequence[float]
) -> Optional[Tuple[float, float]]:
    """The bootstrap interval of `(median(current) - median(baseline)) / |median(baseline)|`.

    Both sides are resampled independently. Returns None when either side has
    fewer than three samples, or when a resampled baseline median is zero.
    """
    if len(current) < 3 or len(baseline) < 3:
        return None
    generator = random.Random(BOOTSTRAP_SEED)
    current_sample = list(current)
    baseline_sample = list(baseline)
    ratios: List[float] = []
    resamples = _resample_count(max(len(current_sample), len(baseline_sample)))
    # Each round resamples both runs and records the relative change of medians.
    for _ in range(resamples):
        current_resample = sorted(generator.choice(current_sample) for _ in current_sample)
        baseline_resample = sorted(generator.choice(baseline_sample) for _ in baseline_sample)
        baseline_median = percentile_of_sorted(baseline_resample, 0.5)
        if baseline_median == 0:
            return None
        current_median = percentile_of_sorted(current_resample, 0.5)
        ratios.append((current_median - baseline_median) / abs(baseline_median))
    ratios.sort()
    tail = (1.0 - CONFIDENCE_LEVEL) / 2.0
    return percentile_of_sorted(ratios, tail), percentile_of_sorted(ratios, 1.0 - tail)


def summarize(samples: Sequence[float]) -> Optional[Dict[str, float]]:
    """The summary block a measurement file stores beside a metric's samples.

    Returns None for an empty sample. The interval fields are absent below
    three samples, where a bootstrap interval would only restate the values.
    """
    values = [float(value) for value in samples if value is not None and math.isfinite(value)]
    if not values:
        return None
    ordered = sorted(values)
    count = len(ordered)
    mean = sum(ordered) / count
    variance = sum((value - mean) ** 2 for value in ordered) / (count - 1) if count > 1 else 0.0
    standard_deviation = math.sqrt(variance)
    summary: Dict[str, float] = {
        "count": count,
        "median": percentile_of_sorted(ordered, 0.5),
        "mean": mean,
        "minimum": ordered[0],
        "maximum": ordered[-1],
        "standard_deviation": standard_deviation,
        "quartile_low": percentile_of_sorted(ordered, 0.25),
        "quartile_high": percentile_of_sorted(ordered, 0.75),
        "percentile_90": percentile_of_sorted(ordered, 0.9),
        "percentile_95": percentile_of_sorted(ordered, 0.95),
        "percentile_99": percentile_of_sorted(ordered, 0.99),
        # The spread relative to the centre: what "noisy" means for this metric.
        "relative_spread": (standard_deviation / abs(mean)) if mean else 0.0,
    }
    interval = bootstrap_median_interval(ordered)
    if interval is not None:
        summary["confidence_low"], summary["confidence_high"] = interval
    return summary


def _exact_rank_distribution(first_count: int, second_count: int) -> List[int]:
    """How many orderings produce each U value, for tie-free samples of these sizes.

    `counts[u]` is the number of the `C(m + n, m)` arrangements whose U
    statistic equals `u`, built with the standard recurrence over the sample
    sizes: the largest value belongs to the first sample (adding `n` to U) or
    to the second (adding nothing).
    """
    # table[first_size][second_size] holds the distribution for those sizes,
    # built bottom up from the empty samples.
    table: List[List[List[int]]] = [
        [[] for _ in range(second_count + 1)] for _ in range(first_count + 1)
    ]
    for first_size in range(first_count + 1):
        for second_size in range(second_count + 1):
            if first_size == 0 or second_size == 0:
                table[first_size][second_size] = [1]
                continue
            distribution = [0] * (first_size * second_size + 1)
            # The largest value comes from the first sample: it outranks every
            # value of the second one.
            for u_value, ways in enumerate(table[first_size - 1][second_size]):
                distribution[u_value + second_size] += ways
            # The largest value comes from the second sample: U is unchanged.
            for u_value, ways in enumerate(table[first_size][second_size - 1]):
                distribution[u_value] += ways
            table[first_size][second_size] = distribution
    return table[first_count][second_count]


def mann_whitney_p_value(first: Sequence[float], second: Sequence[float]) -> Optional[float]:
    """The two-sided Mann-Whitney U p-value for `first` against `second`.

    Exact for tie-free samples of up to `EXACT_RANK_TEST_LIMIT` values per
    side; otherwise the normal approximation with the tie correction and a
    continuity correction. Returns None when either side is empty.
    """
    first_count = len(first)
    second_count = len(second)
    if first_count == 0 or second_count == 0:
        return None

    # Rank the pooled values, giving tied values the mean of their ranks.
    pooled = sorted(
        [(float(value), 0) for value in first] + [(float(value), 1) for value in second]
    )
    ranks = [0.0] * len(pooled)
    tie_correction_sum = 0.0
    index = 0
    has_ties = False
    while index < len(pooled):
        run_end = index
        while run_end + 1 < len(pooled) and pooled[run_end + 1][0] == pooled[index][0]:
            run_end += 1
        tied_count = run_end - index + 1
        if tied_count > 1:
            has_ties = True
            tie_correction_sum += tied_count ** 3 - tied_count
        mean_rank = (index + run_end) / 2.0 + 1.0
        for tied_index in range(index, run_end + 1):
            ranks[tied_index] = mean_rank
        index = run_end + 1

    first_rank_sum = sum(rank for rank, (_, side) in zip(ranks, pooled) if side == 0)
    u_first = first_rank_sum - first_count * (first_count + 1) / 2.0
    u_second = first_count * second_count - u_first
    u_statistic = min(u_first, u_second)

    # Small tie-free samples: enumerate the exact distribution of U.
    exact_allowed = first_count <= EXACT_RANK_TEST_LIMIT and second_count <= EXACT_RANK_TEST_LIMIT
    if not has_ties and exact_allowed:
        distribution = _exact_rank_distribution(first_count, second_count)
        total = sum(distribution)
        lower_tail = sum(distribution[: int(round(u_statistic)) + 1])
        return min(1.0, 2.0 * lower_tail / total)

    # The normal approximation, with the variance reduced for tied ranks.
    total_count = first_count + second_count
    mean_u = first_count * second_count / 2.0
    variance_u = (first_count * second_count / 12.0) * (
        (total_count + 1) - tie_correction_sum / (total_count * (total_count - 1))
    )
    if variance_u <= 0:
        return 1.0
    z_score = (abs(u_statistic - mean_u) - 0.5) / math.sqrt(variance_u)
    z_score = max(z_score, 0.0)
    return min(1.0, math.erfc(z_score / math.sqrt(2.0)))

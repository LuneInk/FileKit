import type { ScanMarkerHit, ScanSplitOptions } from "../../shared/api-types";
import { reviewSegments } from "./pdf-workbench";

export type MarkerPolicy = Required<Pick<ScanSplitOptions, "marker_as_first_page" | "exclude_marker_page">>;
export const markerPolicies = {
  first: { marker_as_first_page: true, exclude_marker_page: false },
  previous: { marker_as_first_page: false, exclude_marker_page: false },
  exclude: { marker_as_first_page: false, exclude_marker_page: true },
} satisfies Record<string, MarkerPolicy>;
export type MarkerMode = keyof typeof markerPolicies;

export function markerMode(options: ScanSplitOptions): MarkerMode {
  return options.exclude_marker_page ? "exclude" : options.marker_as_first_page === false ? "previous" : "first";
}

export type ReviewPlan = {
  markers: number[];
  segments: number[][];
  // A merged marker still has an identity and may still be excluded from output.
  merged: ReadonlySet<number>;
};

function split(total: number, markers: number[], options: ScanSplitOptions, merged: ReadonlySet<number>): ReviewPlan {
  return {
    markers,
    merged,
    segments: reviewSegments(total, markers, options.marker_as_first_page !== false, !!options.exclude_marker_page, merged),
  };
}

// Store merges by marker, even when a new policy temporarily puts the cut at
// the beginning or end of the document, where no boundary is visible.
export function regroupReview(plan: ReviewPlan, total: number, mode: MarkerMode): ReviewPlan {
  return split(total, plan.markers, markerPolicies[mode], plan.merged);
}

// Restored groups must contain each retained page exactly once, in document order.
function validPartition(total: number, groups: number[][], excluded: Set<number>) {
  let next = 0;
  for (const group of groups) {
    if (!Array.isArray(group) || !group.length) return false;
    for (const index of group) {
      while (excluded.has(next)) next++;
      if (index !== next || index >= total) return false;
      next++;
    }
  }
  while (excluded.has(next)) next++;
  return next === total;
}

// Persisted reviews store final page groups. A marker whose cut falls inside
// a group was merged. Adjacent excluded pages may describe the same cut.
export function mergedBoundaries(markers: number[], groups: number[][], options: ScanSplitOptions) {
  const merged = new Set<number>();
  let index = 0;
  for (const page of markers) {
    const cut = page + (options.marker_as_first_page === false ? 1 : 0);
    while (index < groups.length && groups[index][groups[index].length - 1] < cut) index++;
    if (groups[index]?.[0] < cut) merged.add(page);
  }
  return merged;
}

export function restoreReview(total: number, initial: number[], options: ScanSplitOptions, groups?: number[][]): ReviewPlan {
  const markers = [...new Set(initial.filter(i => Number.isInteger(i) && i >= 0 && i < total))].sort((a, b) => a - b);
  if (!groups || !validPartition(total, groups, new Set(options.exclude_marker_page ? markers : []))) {
    return split(total, markers, options, new Set());
  }
  return { markers, segments: groups.map(group => [...group]), merged: mergedBoundaries(markers, groups, options) };
}

export function mergeReview(plan: ReviewPlan, index: number, options: ScanSplitOptions): ReviewPlan {
  const left = plan.segments[index], right = plan.segments[index + 1];
  if (!left || !right) return plan;
  const merged = new Set(plan.merged);
  const end = left[left.length - 1];
  if (options.exclude_marker_page) {
    for (let page = end + 1; page < right[0]; page++) merged.add(page);
  } else {
    merged.add(options.marker_as_first_page === false ? end : right[0]);
  }
  const segments = [...plan.segments];
  segments.splice(index, 2, [...left, ...right]);
  return { markers: plan.markers, segments, merged };
}

export function toggleReviewMarker(plan: ReviewPlan, page: number, total: number, options: ScanSplitOptions): ReviewPlan {
  if (!Number.isInteger(page) || page < 0 || page >= total) return plan;
  const merged = new Set(plan.merged);
  merged.delete(page);
  const markers = plan.markers.includes(page)
    ? plan.markers.filter(i => i !== page)
    : [...plan.markers, page].sort((a, b) => a - b);
  return split(total, markers, options, merged);
}

export function restoreBoundary(plan: ReviewPlan, page: number, total: number, options: ScanSplitOptions): ReviewPlan {
  if (!plan.merged.has(page)) return plan;
  const merged = new Set(plan.merged);
  merged.delete(page);
  // Consecutive excluded pages describe one gap in the output.
  if (options.exclude_marker_page) {
    for (const step of [-1, 1]) {
      let index = page + step;
      while (merged.delete(index)) index += step;
    }
  }
  return split(total, plan.markers, options, merged);
}

const short = { label: "过短", detail: "短于设定页数，请检查是否误拆" };
const long = { label: "过长", detail: "长于设定页数，请检查是否漏检" };

// Only suggest outliers on long, repetitive batches. Quartile fences tolerate
// ordinary variation and a short cover page. These limits never create cuts.
export function reviewLengthHints(groups: number[][], options: ScanSplitOptions) {
  if (options.min_segment_pages || options.max_segment_pages || groups.length < 20) return null;
  const lengths = groups.map(group => group.length).sort((a, b) => a - b);
  if (lengths.reduce((sum, n) => sum + n, 0) < 100) return null;
  const q = (fraction: number) => lengths[Math.floor((lengths.length - 1) * fraction)];
  const low = q(0.25), high = q(0.75);
  if (low < 1 || high > low * 3) return null;
  const margin = Math.max(1, Math.ceil((high - low) * 1.5), Math.round(q(0.5) * 0.4));
  const min = Math.max(1, low - margin), max = high + margin;
  if (lengths[0] >= min && lengths[lengths.length - 1] <= max) return null;
  return {
    typical: low === high ? String(low) : `${low}–${high}`,
    min_segment_pages: min, max_segment_pages: max,
  };
}

export function segmentWarning(length: number, options: ScanSplitOptions) {
  if (options.min_segment_pages && length < options.min_segment_pages) return short;
  if (options.max_segment_pages && length > options.max_segment_pages) return long;
  return null;
}

export function pageRange(group: number[]) {
  const start = group[0] + 1, end = group[group.length - 1] + 1;
  return start === end ? `第 ${start} 页` : `第 ${start}–${end} 页`;
}

// Bounds are normalized to the original page, including any ROI offset.
export function markerBox(hit: ScanMarkerHit) {
  if (!Array.isArray(hit.bbox) || hit.bbox.length !== 4 || !hit.bbox.every(Number.isFinite)) return null;
  const [x, y, width, height] = hit.bbox;
  if (x < 0 || x >= 1 || y < 0 || y >= 1 || width <= 0 || height <= 0) return null;
  return {
    left: `${100 * x}%`, top: `${100 * y}%`,
    width: `${100 * Math.min(width, 1 - x)}%`, height: `${100 * Math.min(height, 1 - y)}%`,
  };
}

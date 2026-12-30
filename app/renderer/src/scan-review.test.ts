import { describe, expect, it } from "vitest";
import {
  markerBox, markerMode, markerPolicies, mergedBoundaries, mergeReview, regroupReview,
  restoreBoundary, restoreReview, reviewLengthHints, segmentWarning, toggleReviewMarker,
} from "./scan-review";
import { reviewSegments } from "./pdf-workbench";

describe("review edits", () => {
  it("flags exceptional lengths without inferring boundaries or overriding explicit limits", () => {
    const groups = [...Array.from({ length: 50 }, () => [1, 2, 3, 4]), [1], Array(9).fill(0)];
    const before = JSON.stringify(groups);
    const hints = reviewLengthHints(groups, {});
    expect(hints?.typical).toBe("4");
    expect(segmentWarning(1, hints!)?.label).toBe("过短");
    expect(segmentWarning(9, hints!)?.label).toBe("过长");
    expect(segmentWarning(5, hints!)).toBeNull();
    expect(reviewLengthHints(groups, { max_segment_pages: 15 })).toBeNull();
    expect(reviewLengthHints(groups.slice(0, 18), {})).toBeNull();
    expect(reviewLengthHints(groups.slice(0, 50), {})).toBeNull();
    expect(JSON.stringify(groups)).toBe(before);
  });
  it("retains manual markers and merged cuts even if changing the marker policy hides them", () => {
    expect(markerMode({})).toBe("first");
    expect(markerMode({ marker_as_first_page: true, exclude_marker_page: true })).toBe("exclude");
    const original = restoreReview(6, [0, 2], markerPolicies.previous);
    const joined = mergeReview(original, 0, markerPolicies.previous);
    const edited = toggleReviewMarker(joined, 4, 6, markerPolicies.previous);
    expect(edited.segments).toEqual([[0, 1, 2], [3, 4], [5]]);
    const excluded = regroupReview(edited, 6, "exclude");
    expect(excluded.segments).toEqual([[1], [3], [5]]);
    const first = regroupReview(excluded, 6, "first");
    expect(first.segments).toEqual([[0, 1], [2, 3], [4, 5]]);
    expect(regroupReview(first, 6, "previous")).toEqual(edited);
    expect(edited.markers).toEqual([0, 2, 4]);
    expect(original.segments).toEqual([[0], [1, 2], [3, 4, 5]]);
  });

  it("keeps merged runs of consecutive excluded markers together in both retained-page policies", () => {
    const start = restoreReview(7, [1, 2, 4], markerPolicies.exclude);
    const joined = mergeReview(start, 0, markerPolicies.exclude);
    expect(joined.segments).toEqual([[0, 3], [5, 6]]);
    const previous = regroupReview(joined, 7, "previous");
    expect(previous.segments).toEqual([[0, 1, 2, 3, 4], [5, 6]]);
    const first = regroupReview(previous, 7, "first");
    expect(first.segments).toEqual([[0, 1, 2, 3], [4, 5, 6]]);
    expect(regroupReview(first, 7, "exclude")).toEqual(joined);
  });

  it.each([
    { first: true, markers: [0, 2, 5], merged: [2] },
    { first: false, markers: [1, 4, 6], merged: [1] },
  ])("keeps merged boundaries after unrelated edits (marker first = $first)", ({ first, markers, merged }) => {
    const options = { marker_as_first_page: first };
    const start = restoreReview(7, markers, options);
    const joined = mergeReview(start, 0, options);
    const restored = restoreReview(7, joined.markers, options, joined.segments);
    expect([...restored.merged]).toEqual(merged);
    const added = toggleReviewMarker(restored, 3, 7, options);
    expect(added.segments).toEqual(first ? [[0, 1, 2], [3, 4], [5, 6]] : [[0, 1, 2, 3], [4], [5, 6]]);
    expect(toggleReviewMarker(added, 3, 7, options)).toEqual(restored);
    expect(start.segments).toHaveLength(3);
  });

  it.each([true, false])("never reinserts excluded separators on merge or restore (first = %s)", (first) => {
    const options = { marker_as_first_page: first, exclude_marker_page: true };
    const plan = restoreReview(9, [0, 2, 3, 6, 8], options);
    const joined = mergeReview(plan, 0, options);
    expect(joined.segments).toEqual([[1, 4, 5], [7]]);
    const restored = restoreReview(9, joined.markers, options, joined.segments);
    expect([...restored.merged]).toEqual([2, 3]);
    expect(restoreBoundary(restored, 3, 9, options)).toEqual(plan);
    const added = toggleReviewMarker(restored, 5, 9, options);
    expect(added.segments).toEqual([[1, 4], [7]]);
    const removed = toggleReviewMarker(added, 6, 9, options);
    expect(removed.segments).toEqual([[1, 4], [6, 7]]);
    expect(toggleReviewMarker(removed, 2, 9, options).segments).toEqual([[1, 2, 4], [6, 7]]);
  });

  it("keeps a merged gap while temporarily excluding the page on one of its sides", () => {
    const options = { exclude_marker_page: true };
    const plan = mergeReview(restoreReview(5, [1, 3], options), 0, options);
    const hidden = toggleReviewMarker(plan, 0, 5, options);
    expect(hidden.segments).toEqual([[2], [4]]);
    expect(mergedBoundaries(hidden.markers, hidden.segments, options).size).toBe(0);
    expect(toggleReviewMarker(hidden, 0, 5, options)).toEqual(plan);
  });

  it("rejects stale or malformed saved ranges that would leak excluded pages or drop content", () => {
    const options = { exclude_marker_page: true };
    for (const invalid of [[[0, 1, 2]], [[0]], [[2, 0]], [[0], [0, 2]], [[0], [], [2]], []]) {
      const review = restoreReview(3, [1, 1, -1, 3], options, invalid);
      expect(review.markers).toEqual([1]);
      expect(review.segments).toEqual([[0], [2]]);
    }
    expect(restoreReview(3, [0, 1, 2], options).segments).toEqual([]);
    expect(restoreReview(3, [], options).segments).toEqual([[0, 1, 2]]);
  });

  it("makes every single merge round-trip through a saved workspace without empty groups or duplicate pages", () => {
    for (const first of [true, false]) {
      for (const exclude of [true, false]) {
        const options = { marker_as_first_page: first, exclude_marker_page: exclude };
        const pages = [0, 1, 2, 3, 4, 5, 6];
        for (let mask = 0; mask < 128; mask++) {
          const markers = pages.filter(i => mask & (1 << i));
          const original = restoreReview(pages.length, markers, options);
          for (let i = 0; i < original.segments.length - 1; i++) {
            const joined = mergeReview(original, i, options);
            const restored = restoreReview(pages.length, markers, options, joined.segments);
            expect(reviewSegments(pages.length, markers, first, exclude, restored.merged)).toEqual(joined.segments);
            expect(joined.segments.flat()).toEqual(pages.filter(p => !exclude || !markers.includes(p)));
          }
        }
      }
    }
  });

  it("only flags out-of-range segment lengths when the relevant limit is enabled", () => {
    const options = { min_segment_pages: 3, max_segment_pages: 5 };
    expect(segmentWarning(2, options)?.label).toBe("过短");
    expect(segmentWarning(3, options)).toBeNull();
    expect(segmentWarning(5, options)).toBeNull();
    expect(segmentWarning(6, options)?.label).toBe("过长");
    expect(segmentWarning(1, {})).toBeNull();
  });

  it("keeps evidence inside the page and ignores invalid detections", () => {
    expect(markerBox({ kind: "qrcode", bbox: [0.75, 0, 0.5, 0.25] })).toEqual({
      left: "75%", top: "0%", width: "25%", height: "25%",
    });
    expect(markerBox({ kind: "stamp", bbox: [0, 1, 0.3, 0.2] })).toBeNull();
    expect(markerBox({ kind: "feature", bbox: [Number.NaN, 0, 1, 1] })).toBeNull();
    expect(markerBox({ kind: "qrcode" })).toBeNull();
  });
});

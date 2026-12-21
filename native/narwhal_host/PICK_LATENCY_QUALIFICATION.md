# Pick, hover and box selection latency (#1265)

The native host with 5,000 solids and 5,000 curves on a 100 x 100 grid: 960,000 display
triangles, 20,000 polylines, 795,000 points. The solids are cylinders as display data only
(192 triangles and 3 edge lines each), so no kernel is needed; the curves are exact cubics.

Run it with

```
cargo +1.95.0 test --release --lib --locked pick_latency -- --ignored --nocapture
```

It replays a scripted path of 1,000 cursor positions in each view. `PICK_STEP=20` takes
every 20th, which the old code needs to finish in minutes.

## Times

Windows 10, AMD Ryzen Threadripper 1900X, one 640 x 400 window, milliseconds. Before is
main at 025519ba. Hover before: 50 positions of the path; hover after: all 1,000. Box
rows: 9 runs each, from the mouse release to the updated panels.

| 95th percentile | Before | After | Target |
|---|---|---|---|
| Hover query, Perspective | 4716 | 0.91 | 2 |
| Hover query, Top | 2104 | 0.69 | 2 |
| Hover query, Front | 192 | 0.59 | 2 |
| Hover query, Right | 209 | 0.63 | 2 |
| Cursor event while a command asks for objects | 2056 | 1.11 | |
| Window, 10 / 100 / 1,000 hits | 945 / 1741 / 992 | 4.0 / 4.6 / 14.6 | 20 (1,000) |
| Crossing, 10 / 100 / 1,000 hits | 1338 / 1926 / 1059 | 4.0 / 4.2 / 16.3 | 20 (1,000) |
| Cursor event during a rectangle drag | 887 | 18.8 | |

The first pick after the display changes also builds the boxes: 18 ms (first pick before:
117 ms). In the Front and Right views, where the whole grid is seen edge on, only 12 of
1,000 positions are on an object, and the slowest of those take 4 to 6 ms.

## Hot spots

1. Each wire within 6 px of the cursor was tested for occlusion against every triangle.
   Now the nearest wire is tested first, the test stops at the first face in front, and
   it skips groups of triangles whose box the ray misses.
2. Every hover copied and projected every wire point. Now only wires whose box is near
   the cursor.
3. Every mouse event of a rectangle drag, and its release, copied the whole display into
   the selection scene, with sub-objects. Now only what the gesture needs.
4. Each click candidate projected every face of that scene again. Now once.
5. Group expansion scanned all objects for every hit.

Left as they are: with 1,000 objects selected, about 11 ms of a release or a drag event is
spent after the selection, updating the panels and the Gumball's box.

## Same results

`app/pick_latency.rs` keeps the old searches for comparison only. In all four views at
three zooms, the hover hits on the path, and the click candidates and rectangle hits with
locked objects, groups, points and wireframe, are those of a search of everything.
`host_select` has the same check for hidden candidates and group order.

One known difference: a ray lying exactly in a triangle's own plane has no meaningful hit
there, and rounding could report one outside the triangle. Such a hit is no longer found.

Picking worked on the display mesh and wires before this change and still does. No
document geometry is read differently or changed.

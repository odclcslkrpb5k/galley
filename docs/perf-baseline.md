# Performance baseline

Numbers from `scripts/bench-startup` and `--bench-scroll` on the target host (docs/plan.md §6).
Each milestone appends a section; a median more than 20% worse than the previous one is flagged.

Host: Xubuntu 26.04, X11, xfwm4 4.20 compositing, Intel UHD 620 (Mesa 26), 1080p 60 Hz.
Warm disk cache. "First frame" is frame *submitted* (xfwm4 reports no presentation times),
measured from process spawn (`--t0`) to the first `after-paint` after the document is drawn.

## M0 (2026-10-11): spike, plain-text paragraphs

### Where the floor goes (empty window, Cairo with GL disabled, plain init)

| Phase | Time |
|---|---|
| spawn → `main` (dynamic loading of the GTK stack) | ~30 ms |
| `gtk::init` | 12-30 ms (GL path: 70-80 ms) |
| window built and presented | 60-150 ms, varies run to run |
| presented → first frame | 30-70 ms |

The main thread spends most of "presented" and "first frame" blocked on the X connection, after
ReparentNotify / ConfigureNotify / PropertyNotify: xfwm4 framing and mapping the window. That
latency is the window manager's; nothing paints before the window is mapped. Overriding the GTK
theme (`GTK_THEME=Adwaita`, `Default`) and disabling accessibility changed nothing measurable.
A CPU profile was not possible: `kernel.perf_event_paranoid` is 4.

### First frame, median of 10 runs (ms)

| Fixture | GL, `gtk::Application` | GL, plain init | Cairo no-GL, `gtk::Application` | Cairo no-GL, plain init |
|---|---|---|---|---|
| empty window (floor) | 349 | 332 | 253 | 208 |
| ripgrep README, 22 KB | 386 | 360 | 283 | 260 |

Later runs, plain init (the default since M0):

| Fixture | GL | Cairo no-GL | Leaves laid out before first frame |
|---|---|---|---|
| empty window | 249 | 188 | 0 |
| ripgrep README, 22 KB | 302 | 215 | 24 |
| readme-200kb (144 KB) | 317 | 235 | 39 |
| list-1mb (awesome-rust ×3) | 309 | 239 | 5 |
| table-1mb, code-1mb | 21 000, 35 000 | not run | 2 (one paragraph each) |

Run-to-run spread is wide (the floor alone ranged 175-235 ms over these sessions), so compare
medians of 10+ runs taken together, not across sessions.

Our added cost over the floor is 25-50 ms on normal documents. The 1 MB table and code fixtures
show the red-team blocker: to the spike each is one paragraph, and Pango lays out 1 MB in 20-35 s.
The flat leaf model (M1/M2) is the fix.

### Scroll, `--bench-scroll` at 3000 px/s, two runs each

| Fixture | Renderer | Frames | Dropped | p99 our snapshot | Layouts during scroll |
|---|---|---|---|---|---|
| readme-200kb | GL | ~1195 | 18, 20 | 1.8-1.9 ms | 879 |
| readme-200kb | Cairo no-GL | ~1157 | 50, 63 | 0.9 ms | 879 |
| list-1mb | GL | 3000 | 108, 153 | 3.2 ms | ~440 |
| list-1mb | Cairo no-GL | 3000 | 114, 117 | 2.3-2.5 ms | ~436 |

Both renderers drop frames while the spike creates Pango layouts on the main thread during the
scroll; M2 moves that off the scroll path. GSK render time is not in "our snapshot".

### Build

| | Clean release build | Binary | First frame (empty / ripgrep, Cairo, median 15) |
|---|---|---|---|
| fat LTO, 1 CGU | 1 m 23 s | 421 KB | 193 / 216 ms |
| no LTO, 16 CGU | 1 m 18 s | 483 KB | 198 / 218 ms |

No measurable startup difference; fat LTO kept for size.

### Decisions

- **Plain `gtk::init`** is the default (`--application` keeps the other path for measurement):
  20-45 ms faster to first frame.
- **Renderer: open.** Cairo with GL disabled is 60-100 ms faster to first frame; scroll is
  inconclusive until M2 removes layout work from the scroll path. Recorded as a decision for the
  user in docs/plan.md §11.
- **Fat LTO** kept.

## M0 review follow-up (2026-10-11)

Three independent reviews (correctness, performance, coherence) checked M0. Corrections to the
section above:

- **The phase table overstates what it shows.** "Presented" and "presented → first frame" are
  bimodal and move in opposite directions (~55/110 ms and ~70/20 ms): one ~50 ms wait lands on
  either side of `present()`. Only the total and `since_main` are reliable. That xfwm4's map
  latency dominates the floor is a belief: no control run (compositor off, or no window
  manager) has been done.
- **The startup tables used n=10, not interleaved, across sessions.** `scripts/bench-startup`
  is now a Python harness: configurations interleave run by run, the spawn time is taken just
  before spawning (the old `date` call added 5-7 ms), medians come with a bootstrap 95% CI on
  differences, and it refuses to run under load unless forced.
- **The empty window is the wrong floor.** It pays no text start-up (font loading, first Pango
  context); a one-line file costs ~15 ms more. `target/fixtures/one-line.md` is the floor now.
- **The scroll table measured partial scrolls and the wrong things.** The list-1mb rows stopped
  at the 3000-frame cap (now 6000, and a run that stops short exits 4 with
  `reached_end=false`). Dropped frames were judged against the median interval, not the
  refresh interval; "our snapshot" missed layout (done in `value-changed`) and GSK rendering.
  The probe now judges against the monitor's refresh interval and reports each frame's
  main-thread busy time, before-paint to after-paint.

### First-screen layout during the window map (`prepare`)

The view now lays out the first screen right after `present()`, at the default size, so the
work overlaps the window manager mapping the window instead of following it. Interleaved,
n=20, Cairo with GL disabled; taken under heavy memory pressure (swap full, load 3.8), so the
differences hold but the absolute numbers are not comparable with the section above:

| Fixture | `prepare` | `--no-prepare` | Difference (95% CI) |
|---|---|---|---|
| ripgrep README | 203.0 ms | 213.1 ms | −10.1 ms (−20.3 .. −0.9) |
| readme-200kb | 202.6 ms | 226.6 ms | −24.1 ms (−35.8 .. −10.9) |

`width_resets_before_first_frame` stayed 1 (the window manager gave the expected width), and
`loader_wait_us` is 0-1: the loader always finishes before the window is presented.

### Scroll, corrected probe (same memory-pressure conditions; qualitative only)

| Fixture | Renderer | Dropped (two runs) | p50 / p99 busy |
|---|---|---|---|
| control-words (3000 one-word paragraphs) | GL | 58, 73 | 12-13 / 23-25 ms |
| control-words | Cairo | 105, 119 | 11 / 40-45 ms |
| readme-200kb | GL | 100, 65 | 10-13 / 27-29 ms |
| readme-200kb | Cairo | 99, 91 | 11 / 38-39 ms |
| list-1mb | GL | 297, 334 | 12-13 / 29-32 ms |
| list-1mb | Cairo | 169, 21 | 11 / 20-37 ms |

Not usable for a decision: run-to-run spread is as large as the differences (list-1mb Cairo: 169
then 21), and "control-words" is not a zero-work control, since each one-word paragraph is laid
out as it scrolls in (2931 layouts). The ~11 ms median busy time even for the control suggests
before-paint → after-paint includes waiting (for example on the X server), not only our work;
to be checked before the metric is trusted. Renderer decision stays with M2 (plan §11).

## M1 (2026-10-11): `core::load` time

`cargo run --release -p galley-core --example load_time`, in the build container, 15 runs:

| Input | Size | Leaves | Median |
|---|---|---|---|
| ripgrep README | 21 KiB | 148 | 0.6 ms |
| readme-200kb | 200 KiB | 1834 | 5.6 ms |
| awesome-rust | 390 KiB | 2355 | 6.4 ms |
| list-1mb | 1 MiB | 6132 | 26.6 ms |
| code-1mb | 1 MiB | 106 | 2.9 ms |
| table-1mb | 1 MiB | 237 | 75.2 ms |

`load` runs on the loader thread while GTK starts and the window maps (60-150 ms here), so these
stay off the critical path except possibly table-1mb. Where table-1mb's time goes (comrak's table
parsing or our lowering) is for M2 to find. The flat model removes M0's 20-35 s layout of the
1 MB table and code fixtures: both are now chunked into leaves of ≤ 50 rows / 200 lines.


### M1 review follow-up (2026-10-11): `load` time after the fixes

Same method; machine load 3.6 (noisy, compare within the table only):

| Input | Leaves | Median before | Median after |
|---|---|---|---|
| ripgrep README | 148 | 0.6 ms | 0.5 ms |
| readme-200kb | 1829 | 5.6 ms | 5.2 ms |
| awesome-rust | 2355 | 6.4 ms | 7.4 ms |
| list-1mb | 6132 | 26.6 ms | 19.9 ms |
| code-1mb | 106 | 2.9 ms | 1.8 ms |
| table-1mb | 237 | 75.2 ms | 82.5 ms (min 66.0) |

The walker borrows comrak's nodes instead of cloning them (the review measured 25-35% fewer
allocations). table-1mb is ~80% comrak's own table parsing (review profile: 57-60 ms of
72-88 ms); our share is ~13-15 ms. It runs on the loader thread during the window map; M2's
`loader_wait_us` shows whether it ever reaches the critical path.

Pathological inputs that took 0.5-19 s before (unclosed tags across blocks, stray closing
tags) are now linear: the HTML stack caches its state per entry, rejects unmatched closers in
O(1) and is capped at 256 deep. `crates/core/tests/scaling.rs` gates this (4× input must take
< 8× time; a planted quadratic bug measured 15-16×).

## M2 (2026-10-11): renderer v1

Real renderer: `LeafPaint`s built on the loader thread, first screen laid out in `prepare`,
heights from the worker, prefetch after each frame. Host load 4.5-4.8 (`--force`), so absolute
numbers are noisy; the GL/Cairo comparisons are interleaved and comparable.

### First frame, `bench-startup -n 20`, interleaved (ms)

| Fixture | GL median | Cairo median | Cairo vs GL (95% CI) | Laid out before first frame |
|---|---|---|---|---|
| one-line | 284.6 | 210.1 | -74.5 (-98.4 .. -60.6) | 1 leaf, 9 B |
| ripgrep README | 340.0 | 248.5 | -91.6 (-110.1 .. -70.3) | 29 leaves, 2.0 KiB |
| list-1mb | 322.7 | 233.3 | -89.5 (-110.5 .. -65.4) | 59 leaves, 559 B |
| table-1mb | 325.7 | 257.8 | -67.9 (-89.4 .. -35.2) | 2 leaves, 2.9 KiB |

`loader_wait_us` ≤ 6 everywhere: `load` + paint (even table-1mb's ~80 ms) finishes while GTK
maps the window. Our added cost over the M0 floor is within noise; time to first frame is GTK.

### Scroll, `--bench-scroll`, three interleaved runs each (dropped frames)

| Fixture | Frames | GL | Cairo |
|---|---|---|---|
| readme-200kb | ~1730 | 75, 48, 40 | 90, 79, 94 |
| list-1mb | ~2900 | 75, 64, 41 | 128, 173, 127 |
| code-1mb | ~2800 | 143, 170, 177 | 167, 108, 163 |
| table-1mb | ~2780 | 157, 177, 217 | 165, 174, 201 |

`layouts_in_scroll_frames=0` in every run: scroll frames only append cached render nodes.
GL drops fewer frames on prose and lists; code and table are even. An earlier non-interleaved
set (same day, same load) had Cairo ahead on scrolling, so that set was a load artefact.
The remaining drops (2-7%) are not layout; where they go (snapshot of many nodes, X server
waits) is open.

### Renderer trade-off (superseded by the review follow-up below)

Cairo with GL disabled: 70-90 ms faster first frame (goal 1). GL: fewer dropped frames on
prose and long lists (goal 2), even on code and tables. The performance review showed both
scroll results were dominated by GtkScrollbar's X round trips and slow large leaves, not by
the renderer.

## M2 review follow-up (2026-10-11)

Changes: own scroll indicator instead of GtkScrollbar, paints capped (2 KiB at line breaks or
unbreakable runs, 16 KiB prose), fonts warmed while waiting on the loader. Busy time now runs to
the end of the after-frame prefetch (it used to stop before it). Load 2-3.

### Scroll, `--bench-scroll`, three interleaved runs each

| Fixture | Frames | GL dropped | Cairo dropped | GL / Cairo p50 busy | before (GL / Cairo dropped) |
|---|---|---|---|---|---|
| readme-200kb | ~1807 | 1, 2, 1 | 1, 0, 8 | 5.7-7.2 / 5.7-8.3 ms | 40-75 / 79-94 |
| list-1mb | ~3000 | 0, 0, 0 | 1, 2, 1 | 6.6-7.0 / 5.7-5.8 ms | 41-75 / 127-173 |
| code-1mb | ~2995 | 0, 0, 0 | 7, 7, 7 | 6.0-8.5 / 8.7-8.8 ms | 143-177 / 108-167 |
| table-1mb | ~2982 | 15, 20, 18 | 13, 11, 18 | 5.4-6.3 / 6.0-6.1 ms | 157-217 / 165-201 |

`layouts_in_scroll_frames=0` in every run. Remaining drops are mostly table-1mb on both
renderers (its 2 KiB pieces are slow to rasterise: many short styled runs) and code-1mb on
Cairo. Next lever for both: per-leaf textures (plan §4.5 "Not yet").

### First frame of pathological inputs (host, one run each)

| Fixture | Before | After |
|---|---|---|
| huge-line (one 2 MB code line) | no frame in 120 s | 252 ms |
| huge-cells (50 rows, 40 KB cells) | 67.7 s | 247 ms |
| huge-heading (1 MB) | ~1.0 s | 236 ms |

All at the GTK floor; the smoke now runs them with a 5 s first-frame bound.

### Renderer trade-off, revised (for the user's decision, plan §11)

Scrolling no longer separates the renderers: GL drops 0-2 frames per run on prose, lists and
code, Cairo 0-8; both drop 11-20 on table-1mb. First frame still favours Cairo by 70-90 ms
(M2 table above). On goal order (first paint first), Cairo with GL disabled is favoured.

## M3 (2026-10-12): GFM completeness

Tables became grids (one layout per cell), links, `<details>`, HTML tables. Cairo (the
default). Load 1.3-2.0.

### First frame, `bench-startup -n 20` (ms)

| Fixture | Median | p90 | M2 Cairo median | Laid out before first frame |
|---|---|---|---|---|
| one-line | 223.1 | 238.0 | 210.1 | 1 layout, 9 B |
| ripgrep README | 248.4 | 259.3 | 248.5 | 100 layouts, 2.3 KiB |
| list-1mb | 229.0 | 251.0 | 233.3 | 59 layouts, 559 B |
| table-1mb | 254.1 | 266.0 | 257.8 | 258 layouts, 2.3 KiB |
| wide-table (100 columns) | 236.4 (n=10) | 249.9 | — | 355 layouts, 847 B |

Unchanged within noise: M3's extra work (column samples, more layouts per table screen,
link resolution on the loader thread) is hidden under GTK's floor. wide-table first made 1600
layouts (cells off the right edge); cells starting past it are no longer laid out. The smoke
now budgets layouts before the first frame at 1000.

### Scroll, `--bench-scroll`, three interleaved runs each

| Fixture | Frames | Dropped | p50 busy | M2 follow-up Cairo dropped |
|---|---|---|---|---|
| readme-200kb | 1840 | 1, 1, 1 | 6.5-6.8 ms | 1, 0, 8 |
| list-1mb | 3000 | 0, 0, 0 | 5.9-6.1 ms | 1, 2, 1 |
| code-1mb | ~2985 | 11, 12, 19 | 8.4 ms | 7, 7, 7 |
| table-1mb | ~2998 | 2, 1, 3 | 5.7-5.8 ms | 13, 11, 18 |
| wide-table | 596 | 0, 0, 0 | 6.1-6.4 ms | — |

`layouts_in_scroll_frames=0` in every run. table-1mb drops far fewer frames as grids: its
pieces are now at most 64 cells, cheaper to rasterise than M2's 2 KiB styled text runs.
code-1mb is unchanged code; its 11-19 against M2's 7 is within this load's noise (watch it;
per-leaf textures remain the lever, plan §4.5).

## M4 (2026-10-12): images

Images are boxes from their placeholder size until decoded, loaded on worker threads only while
the view is still, and re-laid-out between frames. Every benchmark runs `--offline` (local files
load; remote images stay placeholders). Release binary 2.7 → 4.3 MB (ureq, rustls, ring).

### First frame

`bench-startup -n 20`, M3 against M4 interleaved: unchanged within 1 ms on every fixture. The
gallery is built on the loader thread and nothing is fetched before the first frame.

### Scroll, `--bench-scroll`, three interleaved runs each, then a fourth for busy times

| Fixture | Frames | Dropped | p50 busy | M3 dropped | M3 p50 busy |
|---|---|---|---|---|---|
| readme-200kb | 1696 | 0, 1, 0 (2) | 8.0 ms | 1, 1, 1 | 6.5-6.8 ms |
| list-1mb | 3000 | 0, 0, 0 (0) | 8.0 ms | 0, 0, 0 | 5.9-6.1 ms |
| code-1mb | 2998 | 0, 0, 0 (1) | 8.6 ms | 11, 12, 19 | 8.4 ms |
| table-1mb | ~2996 | 0, 0, 3 (1) | 7.3 ms | 2, 1, 3 | 5.7-5.8 ms |
| wide-table | 323 | 0, 0, 0 (0) | 7.8 ms | 0, 0, 0 | 6.1-6.4 ms |
| images | 73 | 0, 0, 0 (0) | 6.0 ms | — | — |

`layouts_in_scroll_frames=0` in every run. Shorter documents than M3: readme-200kb's images are
boxes rather than alt text, and wide-table's narrow columns keep their natural widths (its
heights check: 0 mismatches). Dropped frames are at or below M3's, code-1mb's markedly so.

Busy times sit 1-2 ms above the M3 table, but M3's binary, rebuilt and interleaved with M4's
on the same day, matches them, so the machine has slowed and M4 has not:

| Fixture, four interleaved runs | M3 p50 busy | M4 p50 busy | M3 dropped | M4 dropped |
|---|---|---|---|---|
| list-1mb | 8.1-8.7 ms | 8.4-8.8 ms | 0, 0, 1, 1 | 0, 0, 0, 1 |
| table-1mb | 7.0-7.4 ms | 7.1-7.3 ms | 0, 1, 1, 2 | 3, 2, 2, 3 |

table-1mb drops slightly but consistently more on M4 (2.5 against 1 per ~3000 frames, every M4
run at or above every M3 run) with the same median busy time: a tail effect, not a per-frame
cost. Watch item for M5: its p99 busy time, interleaved against this M4 binary.

## M5 (2026-10-12): syntax highlighting

Highlighting starts after the first frame, so first-frame screenshots are unchanged from M4 (all
32 identical); code is coloured about 60 ms later. Release binary 4.3 -> 7.2 MB (bat's 213
grammars through two-face).

### First frame, `bench-startup -n 5`, four rounds alternating M4 and M5 binaries (median of medians, ms)

| Fixture | M4 | M5 |
|---|---|---|
| one-line | 143.2 | 143.1 |
| ripgrep README | 166.4 | 162.2 |
| code-1mb | 149.4 | 151.8 |
| code.md | 149.6 | 145.4 |

Unchanged: every difference is within the rounds' spread, in both directions. The loader
copies the named code (0.5 ms for 1 MB, off the main thread).

### Scroll, `--bench-scroll`, three rounds alternating M4 and M5

| Fixture | M4 dropped | M5 dropped | M4 p50 / p99 busy | M5 p50 / p99 busy |
|---|---|---|---|---|
| code-1mb (final) | 0, 0, 0 | 0, 0, 1 | 8.4-8.6 / 14.6-14.8 ms | 6.9-7.0 / 17.6-18.0 ms |
| code.md (final) | 0, 0, 0 | 0, 0, 3 | 8.6-8.7 / 13.5-14.3 ms | 6.2-8.1 / 14.7-15.4 ms |
| readme-200kb | 0, 0, 1 | 1, 0, 1 | 7.9-8.7 / 12.4-14.4 ms | 8.0-8.3 / 13.7-14.0 ms |
| list-1mb | 0, 3, 2 | 2, 3, 1 | 7.7-8.3 / 13.6-15.8 ms | 7.5-8.2 / 14.0-15.7 ms |
| table-1mb | 10, 13, 0 | 6, 5, 2 | 6.0-7.0 / 18.3-22.1 ms | 5.8-7.0 / 18.5-21.1 ms |

`layouts_in_scroll_frames=0` in every run. Before the final read-ahead rule (ask again at half
the read-ahead), code-1mb recoloured 70 paints and dropped 2, 26 and 2 frames: the edge paint
was laid out before its colours arrived once every 16 KiB. Now 7 recolours, 580 layouts
during the scroll (M4: 573). code.md's 10 recolours are its first screen, coloured ~60 ms after
the first frame, while the benchmark is already scrolling.

Watch item: highlighted code's p99 busy time is about 3 ms above M4's (p50 is lower). Coloured
text is drawn as many more glyph runs than plain, so the heaviest frames cost more. Per-leaf
textures (§4.5) remain the lever. table-1mb (M4's watch item): M5 drops no more than M4 in the
same rounds, with the same p99.

## M6 (2026-10-12): keys, zoom, light or dark, reload, install

Nothing new runs before the first frame: the file monitor starts after it, and `--theme`
goes through `GTK_THEME` before GTK starts. Release binary 7.18 -> 7.23 MB. All 34 earlier
smoke screenshots identical to M5's; new: zoomed, dark, notice.

### First frame, `bench-startup -n 5`, three rounds alternating M5 and M6 (median of medians, ms)

| Fixture | M5 | M6 |
|---|---|---|
| one-line | 163.4 | 160.1 |
| ripgrep README | 183.0 | 178.4 |
| code-1mb | 169.6 | 173.8 |

Unchanged (both directions, within the rounds' spread). The machine was slower than for the
M5 table (load 1-1.5, other work running). Theme, same rounds, ripgrep README: default 172.1,
`--theme=dark` 173.6, `--theme=light` 172.4. Before the review fix, setting the colour scheme
after GTK started cost 15-33 ms (GTK parsed its theme again).

### Scroll, code-1mb, ABBA order (M6, M5, M5, M6, twice)

| | dropped | p50 busy | p99 busy |
|---|---|---|---|
| M5 | 8, 3, 8, 2 | 6.3-6.4 ms | 17.1-19.5 ms |
| M6 | 6, 5, 15, 5 | 6.3-6.6 ms | 17.2-19.9 ms |

The same. A first run alternating M5 then M6 in that order, while the machine's load rose from
4 to 7, had M6 dropping twice M5's frames in every round (23/13, 82/46, 100/55): the order, not
M6. Lesson: alternate ABBA when load can drift. readme-200kb at 200% zoom: 1 dropped, p99
14.7 ms, `layouts_in_scroll_frames=0`.

### Zoom and reload (M6 performance review, host)

- One zoom step re-estimates every leaf and restarts the height worker (as a resize or DPI
  change does); no measurable wall time against a key that changes nothing, and
  `--check-heights` after it finds 0 mismatches.
- A reload, from the reading thread's end to the reloaded frame: 28-42 ms of main-thread time
  on the 1 MB fixtures and readme-200kb (measured under strace, so inflated; up to 16 ms of it
  is the poll interval). Nothing that startup does on the loader thread moved to the main
  thread. Images shown and code highlighted are now kept across it.

## Stage 0 of the paranoid-ui plan (2026-12-23): what the floor is

On the user's desktop (xfwm4, compositing), **on battery**, governor `powersave`, load 0.9 to 2.5 with
the user's programs open. From spawn to the first text in the window, seen from outside by one observer for
all (DAMAGE events, then the window's pixels). `one-line.md`, 900x1000, random order within each of 20
rounds, medians in ms; Galley 96b31bd, paranoid-ui b42a347.

| Program | Window made | Mapped | Text seen | min, p90 |
|---|---|---|---|---|
| a bare X window drawing one rectangle, no toolkit or font | 4 | 43 | **56** | 24, 99 |
| paranoid-ui, one line | 65 | 85 | **136** | 106, 147 |
| paranoid-ui, with bold and the mono family too | 59 | 79 | **137** | 110, 157 |
| Galley (GTK) | 82 | 111 | **178** | 145, 209 |

- **The toolkit is 42 ms sooner than Galley** (95%: 33 to 52). A run of 20 rounds just before, without the
  bare window, gave 42 as well (31 to 61).
- **The desktop's own part is about 56 ms** of Galley's 178. So the belief in "M0 review" that
  the window manager dominates the floor is wrong: about 120 ms is GTK's and ours.
- **The toolkit spends some 80 ms of its own,** 65 before it has a window. Four `fc-match`
  at once, as it asks for a family, take 45 ms here (median of 20; 17 at best), so most of it is likely that.
- The observer first missed windows whose page is not white or whose `WM_CLASS` is empty; the runs above
  are after that was put right. Galley's `WM_CLASS` is in fact empty.

### Stage 0 again, with fonts remembered (2026-12-23, paranoid-ui b8d7bbd)

The toolkit now starts with the fonts of its last start and asks fontconfig a second later. Same method
and Galley; its cache kept inside the repository and written by a start of 2.5 s before the runs. No
`fc-match` starts before the first frame (`strace`), but for a character that the usual font lacks. Load
1.6 to 2.4. The power cable was in at the start and end of run 1, and out at the end of run 2.

| Program | Run 1, n=20: text seen | sooner than Galley (95%) | Run 2, n=28: text seen | sooner (95%) |
|---|---|---|---|---|
| Galley (GTK) | 178 | | 176 | |
| a bare X window | 74 | 104 (68 to 126) | | |
| paranoid-ui, one line | 113 | **66** (48 to 87) | 98 | **78** (58 to 87) |
| with bold and the mono family | 115 | 63 (51 to 77) | 95 | 82 (55 to 96) |
| a line with an arrow (font fallback) | 127 | 51 (40 to 77) | | |
| the first start ever, nothing remembered | 155 | 23 (10 to 54) | | |

**The mark of 50 ms is met.** The window is made after 14 ms instead of 65. What is left is mostly the
desktop's: a bare window took 74 in the same run, and 56 in the one before.

A third time, with 809304c, which also remembers fonts for characters the usual one lacks (2026-12-23,
n=22, load about 2): Galley 182, one line 80 (sooner by **102**; 82 to 122), a line with an arrow 100 (sooner by
**82**; 67 to 105). No `fc-match` at the start of either.

## Stage 1 of the paranoid-ui plan (2026-12-23): galley-view split off

dd589e6 against 96b31bd in turns, n=30, seen from outside as in stage 0: 181 and 184 ms (difference 2; -11
to 10), so no change. All 45 smoke screenshots are equal to the pixel.

## Stage 2 of the paranoid-ui plan (2026-12-23): the trial, `galley-next`

User's desktop, on mains, load 1.6 to 2.9 (other programs open), the two programs in random turns, both
`--offline --theme=light`, 900x1000, fonts remembered. Toolkit 809304c. Harness: target/trial/measure.py and
target/stage0/observer (not committed). The trial draws no code colours and no images; Galley was not
colouring yet at the first frame either, but does while it scrolls.

**From spawn to text in the window** (seen from outside through DAMAGE; medians of 20, ms):

| | Galley | trial | sooner (95%) |
|---|---|---|---|
| one line | 168 | 85 | 83 (70 to 95) |
| ripgrep README | 205 | 83 | 122 (103 to 136) |
| list-1mb | 199 | 116 | 82 (63 to 107) |
| table-1mb | 215 | 215 | 0 (-22 to 23) |
| code-1mb | 183 | 90 | 93 (75 to 110) |

An earlier run the same hour gave 100, 119, 86, 21 and 103. In table-1mb the trial's window waits 80 to
140 ms for the file to be read and parsed, code that both share.

**Start to the whole document laid out** (medians of 7, ms): list-1mb 531 against 93; table-1mb 1256, 175;
code-1mb 607, 51; awesome-rust 309, 57; huge-line 2824, 74; huge-cells 510, 52. The trial uses four threads,
Galley one.

**A wheel step to the window's change** (readme-200kb, 1920x1015, 95 steps): median 13.7 against 9.7 ms, sooner
by 4.0 (-2.9 to 7.8); 90th percentile 23.5 against 17.4.

**Private memory, MB**, at rest, then the last sample while scrolling to the end:

| | Galley | trial |
|---|---|---|
| one line | 20 | 6 |
| awesome-rust | 28 | 14 |
| list-1mb | 36, 43 | 20, 25 |
| table-1mb | 44, 48 | 24, 46 |
| code-1mb | 37, 43 | 11, 20 |
| readme-200kb | -, 66 | -, 21 |

With every layout kept, table-1mb took 58 MB at rest; only those near the view are kept since.

**Scrolling** at 3000 px/s or faster. Each program's own report, 99th percentile of the work per frame, ms
(three runs each, range):

| | Galley | trial |
|---|---|---|
| ripgrep README | 9.8 to 13.1 | 9.5 to 12.7 |
| images.md | 8.3 to 12.4 | 6.6 to 11.5 |
| readme-200kb | 10.2 to 10.7 | 8.7 to 9.2 |
| list-1mb | 11.0 to 12.0 | 10.2 to 10.8 |
| table-1mb | 17.9 to 19.6 | 7.1 to 7.5 |
| code-1mb | 13.0 to 15.6 | 9.5 to 10.2 |

The programs' own counts of dropped frames cannot be compared: GTK's are of its frame clock's times, the trial's
of when frames were sent (its counts are 0 to 7 a run, Galley's 0 to 3). Seen from outside, alike for both, gaps
over 25 ms in one run: readme-200kb 5 against 0; list-1mb 4, 2; table-1mb 111, 5; code-1mb 15, 1 (of 1800 to
3000 frames). images.md and the ripgrep README were not counted this way.

## Stage 3 of the paranoid-ui plan (2026-12-23): `galley-next` with images, colours, links and reload

As for stage 2 (same desktop, harness and toolkit), load 1.8 to 3.6. Both programs now colour code and load images.

**From spawn to text in the window** (medians of 20, ms):

| | Galley | trial | sooner (95%) |
|---|---|---|---|
| one line | 177 | 90 | 88 (71 to 103) |
| ripgrep README | 202 | 100 | 102 (86 to 126) |
| list-1mb | 205 | 116 | 89 (62 to 114) |
| table-1mb | 223 | 215 | 7 (-7 to 38) |
| code-1mb | 189 | 84 | 104 (72 to 139) |

Against the stage 2 build in random turns (medians of 30): one line 97 before, 86 now; ripgrep README 85 before,
90 now. Quartiles are 30 to 45 ms apart, so stage 3 made no difference that can be seen.

**A wheel step to the window's change** (95 steps): median 12.0 against 11.7 ms (no difference); 90th percentile
23.9 against 18.0.

**Private memory, MB**, at rest: one line 20 against 8; awesome-rust 28, 16; list-1mb 36, 22; table-1mb 46, 25;
code-1mb 37, 20. After scrolling to the end: readme-200kb 66, 48; code-1mb 44, 47: the colours of all the code passed
are kept, and are what the trial did not have in stage 2 (21 and 20 there).

**Scrolling:** seen from outside, gaps over 25 ms on readme-200kb: 6 against 3. Work per frame, 99th percentile, ms:
ripgrep README 10.1 against 11.3; images.md 8.8, 7.9; readme-200kb 10.6, 8.9; code-1mb 15.3, 9.7.

## Stage 4 of the paranoid-ui plan (2026-12-23): `galley-next` with copying, selection, find and other programs

**From spawn to text in the window**, against the stage 3 build in random turns (medians of 60, ms):
one line 82 before, 88 now; ripgrep README 84 before, 86 now. Quartiles are 29 to 80 ms apart, so a difference of
this size cannot be told from none; four medians of four are a little later, though (20 rounds gave 7 and 6 ms).
Stage 5 measures it all again.

**Selecting**, by a real drag (Xvfb, `--report-after`'s `laid_out`, `frames`, `longest_us`): dragging within the view
lays out nothing on list-1mb, table-1mb and code-1mb; the longest of about 60 to 80 frames took 7.0, 7.5 and 12.8 ms.
Held below the window for 2 s, so that it scrolls, only what comes into sight is laid out, and the longest frame
took 9.0, 12.5 and 18.0 ms: one of 128 was over 16.7 ms, in code-1mb. Smoke checks that dragging lays nothing out.

## Stage 5 of the paranoid-ui plan (2026-12-23): Galley and `galley-next` side by side

`scripts/side-by-side`, on the user's desktop, in random turns, load 1.6 to 3.1. This is `galley-next` as stage 4 left it,
before the fixes of the reviews; what they changed is below.

| Medians | Galley | `galley-next` | sooner by (95 %) |
|---|---|---|---|
| spawn to first text, ms: one line | 169 | 68 | 101 (73 to 134) |
| ripgrep README | 187 | 72 | 115 (83 to 149) |
| list-1mb | 188 | 129 | 58 (48 to 82) |
| table-1mb | 221 | 195 | 26 (1 to 47) |
| code-1mb | 183 | 87 | 96 (71 to 119) |
| start to all laid out, ms: list-1mb | 544 | 96 | 448 (374 to 470) |
| table-1mb | 1273 | 185 | 1087 (1070 to 1206) |
| code-1mb | 646 | 43 | 603 (567 to 685) |
| awesome-rust | 336 | 64 | 272 (239 to 336) |
| huge-line | 3099 | 66 | 3034 (2993 to 3092) |
| huge-cells | 506 | 45 | 461 (436 to 537) |
| wheel step to damage, ms, readme-200kb | 15.6 | 14.9 | 0.7 (-5.4 to 7.8): the same |

First text has 20 runs each, whole layout 7, the wheel 95 steps.

| Private memory, MB | at rest: Galley | `galley-next` | after scrolling to the end: Galley | `galley-next` |
|---|---|---|---|---|
| one line | 20.2 | 7.9 | | |
| awesome-rust | 28.0 | 16.9 | | |
| list-1mb | 36.7 | 23.1 | 43.2 | 28.0 |
| table-1mb | 44.3 | 25.9 | 45.1 | **49.6** |
| code-1mb | 36.9 | 20.6 | 43.6 | **47.7** |

| Scrolling, one run each | dropped: Galley | `galley-next` | p99 busy, ms: Galley | `galley-next` |
|---|---|---|---|---|
| ripgrep README | 0 | 1 | 11.3 | 10.0 |
| images | 0 | 1 | 10.8 | 8.6 |
| readme-200kb | 0 | 0 | 10.5 | 8.4 |
| list-1mb | 1 | 2 | 11.2 | 9.5 |
| table-1mb | 5 | 1 | 18.5 | 7.4 |
| code-1mb | 3 | 3 | 14.1 | 9.9 |

Each program counts its own dropped frames, in its own way. Seen by another client (`pace`, readme-200kb): 2 late of 1835
for Galley, none of 2017 for `galley-next`; the longest gap 57.6 and 24.4 ms.

**After the fixes**, against the build above in random turns, load 2 (15 rounds, spawn to first text, medians in ms):
list-1mb 129 before, 121 now; table-1mb 218, 194; code-1mb 112, 104; one line 80, 117; ripgrep README 91, 99. Quartiles
are 30 to 130 ms apart, so none of these differences can be told from none. By the program's own clock on Xvfb, 60 runs
each, one line took 49.0 before and 47.8 now, code.md 58.6 and 57.3, list-1mb 66.0 and 67.0: the same.


Memory after scrolling to the end, after the fixes (fewer layouts are kept out of sight): table-1mb 34.5 MB, code-1mb 32.3,
list-1mb 27.8, readme-200kb 47.6, less than Galley on every document. Measured at load 10 to 15, which memory does not
mind much; the frames of that run say nothing. Those of a quieter one, one run each against the build before (load 2):
table-1mb dropped 1 before and none after, code-1mb 2 and 2, readme-200kb 3 and 2; p99 busy 7.2, 9.4 and 8.5 ms after.

**Kerning** (paranoid-ui 72176d7 to bd4076b, same evening), spawn to first text, 25 rounds in random turns, load 5, medians
in ms: one line 40 without, 39 with; ripgrep README 49, 49; table-1mb 207, 203. No cost to be seen. Each build needs a font
cache of its own for this: the older one writes the file in another format, so in a shared folder the newer started cold
every time, and looked 100 to 150 ms slower. The observer also ends a program before it has written its cache: fill it first.

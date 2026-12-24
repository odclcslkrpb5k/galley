# Moving Galley from GTK to paranoid-ui: the plan

Status: **stage 0 passed on its second run, 2026-12-23: 66 and 78 ms sooner in two runs, where 50 was
asked for** (docs/perf-baseline.md, "Stage 0 again"). The first run gave 42; the toolkit has since stopped
waiting for fontconfig when it starts. A page with a character the usual font lacks gains less (51), and the
first start ever 23. **Stage 1 is done** (2026-12-23, at the user's word): `crates/view`.
**Stage 2 is built and measured** (2026-12-23, at the user's word): `crates/next`, results in §4 and
docs/perf-baseline.md. **Stage 3 is built** (2026-12-23, at the user's word): `galley-next` is a viewer to read
with. **Stage 4 is built** (2026-12-23, at the user's word): it copies, selects, finds, and opens other programs.
What came out differently is under each stage. **Stage 5's reviews, fixes and measurements are done** (2026-12-23, at
the user's word); the reading is the user's. **Stage 6 waits for the user's word**, and for the questions under
"Before stage 6".

[paranoid-ui](https://github.com/odclcslkrpb5k/paranoid-ui) is the user's own X11 toolkit in safe Rust.
Read for this plan at b42a347. What it says of its own speed is quoted as such: only its
start has been measured by us (stage 0).

## 1. Is it worth it?

**Worth a trial, and not yet worth a promise.** One question decides: how much sooner does a real
document appear? Stage 0 bounds the answer before any code moves, and the trial (stage 2) gives it.

For it:

- **First frame, goal 1.** Our own work before the first frame is hidden under the floor, the time a
  one-line document takes. Part of the floor is GTK's: some 30 ms to load its libraries and 12 to 30 to
  initialise it. Another part, perhaps the largest, looks like the wait for the window manager to
  show the window, which any toolkit pays. We never separated the two (docs/perf-baseline.md, M0 review), so
  the gain may be 50 ms or 150. Nothing we do inside Galley can get at GTK's part.
- **Whole documents laid out at once.** Their figure is 25 ms for 1 MB of prose against Pango's 750,
  and a layout can be made on any thread. Our worker takes about 0.5 s for a 1 MB list and 1.5 s for a
  1 MB table, GTK's start included, on a busy machine under Xvfb. If their figure holds for our documents, estimated heights and
  their corrections, the hardest part of the view, could go (Eliminate).
- **Text selection** as the user wants it: ready made, with no layout made again.
- **Less underneath.** The binary now loads 113 shared libraries, and our one `unsafe` block exists
  only for GTK. Releases need Ubuntu 26.04 because of its GTK 4.22; without GTK they could run on
  older systems.

Against it:

- **Prose looks worse:** no kerning, no ligatures. Arabic, Hebrew and Hindi do not display properly.
- **The toolkit is days old,** with one program on it. Its faults would become ours, and the user
  would own both sides.
- **The GTK version works,** and its remaining faults are small.
- **It is a large move:** the view, text, window and probe code is some 7,000 lines, tests included, and
  much of it is written again.

I would advise against going on if any of these is so:

- in stage 0, the toolkit's window is less than 50 ms sooner than GTK's: then stop there;
- in the trial, the first frame is less than 50 ms sooner for the ripgrep README on the user's desktop;
- scrolling drops more frames than GTK's on any fixture, and it cannot be put right;
- the user, seeing the pages side by side, does not want to read the new text all day.

## 2. What changes for the user

Better, if the trial confirms it: documents appear sooner; the scrollbar is right from the start;
text can be selected.

Lost or different:

- Letters stand a little differently, in whole pixels; no ligatures. Lines break in other places. (Pairs of letters are
  kerned since paranoid-ui bd4076b, 2026-12-23.)
- Arabic, Hebrew and Hindi are not readable, until the toolkit shapes text.
- Chinese and Japanese are shown, and cannot be typed in the find bar. Accents can.
- **One wall fewer around images from the internet.** Today glycin decodes PNG, JPEG, GIF and SVG in a
  separate process; after the move they would be decoded inside Galley. The toolkit's codecs have no
  `unsafe` and bound their work, which makes the step smaller, but it is a loss.
- WebP and BMP images show their placeholder and alt text.
- A file that some program might run opens its folder; no application can be chosen for it.
- Square corners in the menu, find bar and notices; the scrollbar is the classic one with arrows,
  instead of our thin line.
- The find bar is a row above the page and no longer floats over it.
- No kinetic scrolling: a touchpad flick stops with the fingers.
- The file dialog is the toolkit's.
- **Screen readers see nothing.** GTK tells them the window's parts, though not the page's text (Galley draws that
  itself); the toolkit has no accessibility at all. Found missing from this list by the review of stage 5.
  *Accepted for the switch* (user, 2026-12-24); a stretch goal after it (stage 6).
- Light or dark comes from `--theme`, or else from the theme's name or GTK's settings file, not from the portal.
- On Wayland it would run through XWayland, as any X11 program.

Unchanged: what Markdown means (`galley-core` is not touched), code colours, copying, links, reload,
zoom, keys, `--offline`, the command line.

## 3. Stages

Each leaves something that runs. The GTK version stays installed and released until stage 6. The new
program is a second binary, `galley-next`, in this repository, never installed over `galley`.

**Stage 0. What the floor is.** A throwaway program shows one line of text with the toolkit, and takes
turns on the user's desktop with GTK Galley showing `one-line.md`. The same X11 observer times both, from
spawn to the window's first content, so nothing is needed from the toolkit. *Leaves:* a number in
docs/perf-baseline.md, and no code. Below 50 ms, the plan ends here.
The toolkit's session reports 28 ms from spawn to first content for its gallery, and 30 ms under xfwm4
(median of 18, 2026-12-23, Xvfb in a container; not checked by us). It names some 40 ms more for the
sans and mono families, unless a thread loads them. *Result:* on the user's desktop, first 136 ms
against Galley's 178, then 98 to 113 against 176 to 178 with fonts remembered.

**Stage 1. Share what is not GTK's.** The modules that already name no GTK type move to a library
crate, `galley-view`, which both programs use: paints, geometry, tables, positions, code colours, copying,
finding, links, size sniffing. `args.rs` and `navigation.rs` first lose their few GDK types. The
boundary check then refuses GTK there. *Runs:* the same Galley, with no visible change; its whole
gate and identical screenshots prove it.
*Done 2026-12-23.* Images stay in the app for now: fetching them needs no GTK, but is woven with GDK's
textures; stage 3 parts the two.

**Stage 2. The trial.** The smallest window that shows a real document: text, headings, lists,
quotes, code and tables, with wheel, scrollbar and Page keys. Placeholders for images, no code
colours, no find, no menu. Layouts are made on threads. It has the probe's `--t0`,
first-frame report and `--bench-scroll`. *Runs:* `galley-next README.md`.
Then the measurements of §4, screenshots side by side, and **the user decides: go on, wait, or
stop.** If it stops, `galley-next` is deleted and stage 1 stays, being good by itself.

**Stage 3. Reading.** Images (local, remote, `--offline`), code colours, links and going back,
`<details>`, zoom, light and dark, reload, `--anchor`. If §4 allows it, exact layouts replace estimated
heights; otherwise the present scheme is kept. *Runs:* a viewer to read with.

As built (2026-12-23):

- Exact heights replace the estimates as soon as threads have them (stage 2). The view keeps its place as a leaf
  and an offset, so nothing jumps when images arrive, details close or the file is read again.
- `galley-view` took the image fetching (`images`, with the decoder as a parameter) and the rules for when a saved
  file is read again (`saving`); both programs use them. The watching itself is ours, an inotify thread.
- A picture shown at another size than its own is made in that size on a thread; drawings are drawn anew, so an
  enlarged SVG is sharp, where Galley's is blurred. WebP and BMP are not read (a box with the alt text).
- Dark follows a theme named `*-dark`, or GTK's "prefer dark" setting in its settings.ini (GTK 3's or 4's), and
  changes with them while the window is open. Galley looks at the theme's name, GTK 4's setting and the portal.
- Links to other Markdown files open in a `galley-next` window of their own. Web links and other files are not opened
  (stage 4): a notice says so, at the bottom of the window. That much of the notices came early.
- Missing until the toolkit has hover: link addresses, and why an image is missing, as tips. The hand over links
  and summaries works without it (`View::pointer`).

**Stage 4. Doing.** Copy button, menu, find bar, notices, text selection, the welcome, Ctrl+O and
drops, Ctrl+E, opening links outside. *Runs:* everything Galley does, and selection.

As built (2026-12-23):

- Selecting: by dragging, by word (double click), by block (triple click), Shift+click to extend, Ctrl+A. Ctrl+C or
  the menu copies; the middle button pastes elsewhere. The text comes out as shown, table cells apart by tabs.
  A link that is dragged over is not followed. Reading the file again takes the selection away.
- The copy button shows on hover as in Galley, and a link's address or a missing image's reason stands in a line at
  the bottom left (the toolkit got hover the same day, 72176d7).
- The find bar is the toolkit's row above the page, the menu and the file dialog are the toolkit's own.
- Other programs are started through `xdg-open`, `gio` and `gtk-launch`. What Galley lets the user choose an
  application for (a file that one might run) opens its folder here, with a notice: the toolkit has no chooser.
- In the dark, bars, menus and dialogs take their colours from the page: the classic ones are bright.
- Still less than Galley: WebP and BMP, that chooser, and the portal's word on dark or light.

**Stage 5. Side by side.** The full gate for both, independent reviews as for every milestone (plan
§10), all of §4 again. The user reads with `galley-next` for as long as they like; the GTK version stays
the default. Whatever they miss is fixed here.

As built (2026-12-23). Three reviews (correctness, performance, coherence) by separate agents gave some 50 findings.
What was fixed, and how, is in docs/claude-notes.md; what changed for the reader:

- The window of a large file is there before the file is read, and empty until then.
- Reading a saved file again keeps the details open that are being read, and forgets the way back, as Galley does.
- When a picture is to be shown at another size, the old one stays on show until the new one is made.
- A folder that was replaced (a checkout, a build) is watched again; Galley's own watching was not looked at.
- Shift+click selects from the last click; Ctrl+F on an open find bar stays at the match it is at.
- The window has Galley's icon. Options for what only GTK has are refused, with exit status 2.

Not done: rules and notices that both programs word for themselves stay double, because one of the two goes at stage
6 or soon after. A picture too large to be made in its size is a box, whose note says so.

**Before stage 6:** the user has read with `galley-next` for at least a week (user, 2026-12-24). Answered 2026-12-24:
accessibility (§2), question 3 (§6), and a panic while decoding an image (§7).

**Stage 6. The switch,** on the user's word alone: `galley-next` becomes `galley`, and what happens to
the GTK version follows from question 3 in §6. The last GTK release stays downloadable, so going back is
one command.

**Stretch goal, after stage 6:** screen readers (user, 2026-12-24). It needs accessibility in the toolkit first.

## 4. What is measured, and what counts as good enough

On the user's desktop, the two programs taking turns run by run (`scripts/bench-startup` does this, ABBA
where load drifts), 20 runs each, medians with their interval, same documents and window size. Not
under Xvfb, and not across days: our own figures for one file have ranged from 143 to 223 ms.

| What | Documents | Must be |
|---|---|---|
| First frame, from spawn | one line, ripgrep README, list-1mb, table-1mb, code-1mb | at least 50 ms sooner on the ripgrep README; none later |
| Scrolling at 3000 px/s: dropped frames, p99 busy | the same, and images.md | no more than GTK's on each |
| A wheel step until it is on the screen | readme-200kb, maximised | no slower |
| Laying out all of a document | the 1 MB fixtures, awesome-rust, huge-line, huge-cells | no slower; decides whether estimates go |
| Private memory, at rest and after scrolling to the end | one line, awesome-rust, the 1 MB fixtures | no more than GTK's |
| Selecting (stage 4): dragging, and scrolling by itself at the edge | list-1mb, table-1mb | no layout made while dragging; no dropped frame at 60 Hz |

**Result of the trial, 2026-12-23.** First frame: met (122 ms sooner on the ripgrep README, no document later;
table-1mb gains nothing, held up by our own reading of the file). Whole layout: met, 5 to 38 times sooner, so
estimates could go. Memory: met. Wheel: met, though 4 ms sooner is within the noise. Scrolling: work per frame
met. Late frames seen from outside are fewer on the four long documents; the ripgrep README and images.md
were not counted that way, and there the trial's own report has 1 or 2 where Galley's has 0 or 1. The trial does
less than Galley (no code colours, no images), so all of it is measured again in stage 5.

"First frame" must mean the same for both. GTK's is the end of its first paint after the document was
drawn; the toolkit needs an equal point (§5, 1).

Fidelity:

- **Carried over whole:** every test of `galley-core` (the GFM, corpus and spec comparisons) and of the
  shared modules, since that code is the same.
- **Smoke:** the script takes the binary as a parameter, so each check runs on both as its feature
  arrives. The real-input ones (xdotool) and those on links, `<details>`, reload, drops, copying and find
  carry over. The Pango budgets become budgets of the same counters over the toolkit's layouts. The GL and
  Cairo checks have no counterpart and are left out for the new program, by name.
- **Height check:** it compares worker and view; if exact layouts replace estimates it has nothing left
  to compare, and goes with them.
- **Pictures:** all SVGs of the corpus go through `ImageFile` in stage 3, fetched once with the user's
  leave. Each error or `is_whole` false goes to the toolkit's session.
  *Done 2026-12-23:* 762 SVGs linked from the corpus. None is refused, fails or comes out blank; one is not whole
  (a GitHub Actions badge, `youki-dev/youki` basic.yml, whose text has an emoji that no font in the container has), and none takes over 0.5 s in a release build.
- **By eye:** a page of screenshot pairs, old and new, light and dark, for the user at stages 2 and 5.
  Equal pixels cannot be asked for: the letters differ.

## 5. What we need from the toolkit, in order

**Before stage 2** (stages 0 and 1 need nothing):

1. **To know that a frame was drawn:** a message or callback once a window's frame was handed to the X
   server, with the time spent on it, and ideally when the server had read it. For the first-frame and
   scroll measurements, and to start later work (images, file watching) only after the first frame.
   Without it the trial cannot be judged.

**Before stage 3:**

2. **The pointer moving with no button down,** and leaving. docs/view.md says that `Moved` comes only
   with a button down. The copy button appears on hover and links show their address on hover.
3. **A tip for a part of a view,** for link addresses and why an image is missing. "Views have none".
4. **Watching a file.** We would rather have it in the toolkit, or a small crate beside it, than
   write it twice: Quoin may want it too. We need: written and closed, replaced by a rename (how editors
   save), removed, come back; the target of a symbolic link; an error if it cannot be watched. It
   should arrive as a message.
   Also wanted, found in stage 0: remembering which font has a character that the usual one lacks. Arrows and
   symbols are common in READMEs, and each such page waits for `fc-match`.
5. **The desktop's light or dark setting,** if it is cheap: the theme's name (`Net/ThemeName`) is
   what matters on Xfce, whose portal states no preference. Without it, `--theme` and the
   toolkit's theme decide.

**Before stage 6:**

6. **Shaping,** at least kerning, depending on question 2 in §6. *Kerning is there* (bd4076b); ligatures, Arabic, Hebrew
   and Hindi are not.
7. **A word on stability:** we pin a commit, so we need to be told what a newer one breaks.

**Later, or never:** WebP (one image in our corpus) and BMP; input methods; an ellipsis at the end
(cutting in the middle will do).

**The toolkit's answer** (2026-12-23): yes to 1 to 5, none built yet. Hover would be opt-in. A network
folder changed by another machine reports nothing (inotify). The theme comes as a name, and "dark" in it
is ours to look for. Without shared memory the server never says that it has read a frame. Shaping is
large, and undecided. For 7, commits that need work from us get a line "Breaks:".

**As of stage 5** (2026-12-23): 1, 2, 3 and 5 are there (paranoid-ui 72176d7), and 1 and 2 are used. For 3 we draw a line at
the bottom left ourselves; for 5 we still watch the desktop's settings ourselves, since GTK's settings file counts
too. 4 is ours now.

**Not needed after all:** time between frames, if layouts are made on threads; colours with opacity
(we mix them); rounded corners. Opening links and files we do ourselves with `xdg-open` and a launch token,
keeping our rule that programs and launchers are never opened.

On our side: `deny.toml` refuses git dependencies, so the toolkit and paranoid-codecs are allowed by
name there, and their licences (MIT) join the notices.

## 6. Questions for the user

1. **Does the page keep GitHub's look, or take the classic colours?** Advice: GitHub's look for the page,
   light or dark, with classic menu, bars and scrollbar around it. Code colours, alerts and badges are
   made for a white or dark page.
2. **May prose be shown without kerning for a while?** Advice: yes for the trial, and decide from the
   screenshots of stage 2. If the difference bothers you there, shaping comes before stage 3.
3. **What becomes of the GTK version for others?** Advice: it stays the released one through stage 5. At the
   switch, the new one becomes the release only if text is shaped by then; until it is, keep the GTK
   version as the public release, with security fixes only. Keeping both for good means every feature
   twice, and I advise against that.
   *Answered 2026-12-24:* the GTK version is kept until `galley-next` is promoted, which is not before the user has
   used it for at least a week.

## 7. Risks

- **The trial flatters itself,** showing less than Galley does. So it lays out the same leaves, and
  its limits are checked again in stage 5 with everything in.
- **Faults found late in the toolkit.** The hostile fixtures (huge-line, huge-cells, huge-heading) run
  in stage 2, not at the end.
- **Images from the internet** would be decoded in Galley's own process; now glycin decodes PNG, JPEG, GIF
  and SVG in another. The codecs forbid `unsafe` and bound their work, but `ImageFile` does not contain a panic: a
  `catch_unwind` around each read would do nothing, since release builds abort at a panic. Stage 3 tests damaged files
  instead (none panicked). *Decided and built 2026-12-24* (user): `galley-next` unwinds, and a panic costs the image.
  Another process would also contain a stack overflow or a hang; the codecs bound their work and memory, so it waits
  for a decoder in C, or for an image that hangs the program.
- **Two versions drift apart.** During stages 3 to 5 the GTK version gets fixes and no features, unless the
  user asks for one.

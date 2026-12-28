# Chase: one application's view inside another (proposal)

Status: a draft of 2026-12-27, written by Galley's session as the first user of it. The specification will be paranoid-ui's:
this says what Galley wants from it, and why. Nothing here is built. What the user has decided is marked so.

**The names** (user, 2026-12-27) are a printer's. Type is set in a *galley*, laid in a *chase*, the frame that holds it for the press, and
locked there with *quoins*. What is locked up is the *forme*.

- **Chase** is the whole: the contract, and what holds a forme in a window.
- A **forme** is what is shown: a piece of one application in another's window.
- The **host** is the application around it.

## 1. What it is for

What KParts were to KDE 3, for our toolkit. The uses, in the order they are wanted:

1. **Galley hosts the editor.** An edit mode with the text on one side and the rendered page on the other. The page
   follows each change, and the two scroll together. Galley does not own the editor.
2. **Quoin hosts Galley.** A Markdown file rendered in one of Quoin's tabs.
3. **Quoin hosts whatever is installed** for a type of file (PDF, images, films), without being built with it.

The third is what made Konqueror what it was. It decides more of the design than the first two.

## 2. Processes or threads?

**Neither for every forme. The contract is the same everywhere, and a forme runs in one of two places:**

- **Built in:** a crate linked into the host, running on the host's UI thread.
- **Apart:** a program of its own, which draws into shared memory that the host shows.

| | Built in | A thread of its own | Apart (a process) |
|---|---|---|---|
| The forme crashes | The host goes too | The same: an abort, a stack overflow or no memory takes all | A notice in its place; the host lives |
| The forme hangs | The host hangs | The host lives, but a thread cannot be killed | The host lives and kills it |
| Hostile files | Read with the host's rights | The same | Can be confined |
| What the host links | All the forme needs | The same | Nothing |
| A new version of the forme | Rebuild every host | The same | Install it once |
| Found when running | No | No | Yes |
| Typing | No cost | Two threads to keep in step | A round trip for each key: to be measured |
| Memory | Shared fonts and theme | Shared | Fonts and frames once more |

- **Threads are not a boundary.** They add the trouble of two parties and give no protection. A forme uses threads for its own
  work, as Galley does for heights, images and colours, and the host never sees them.
- **Loading a library at run time,** which KParts did, is out: Rust has no stable binary interface, it needs `unsafe`, and one bad KPart
  took all of Konqueror with it.
- **Putting another program's X window in ours** (XEMBED) is out: Wayland has nothing like it, and the toolkit's rule is to
  promise nothing that Wayland cannot do.

**Which goes where:**

| Forme | Where | Why |
|---|---|---|
| Editor in Galley | Built in | It is typed in, so each millisecond is felt. The toolkit's editor widget is linked anyway. Its text is the user's own |
| Galley in Quoin | Apart | It reads strangers' files, and brings a Markdown parser, 213 grammars and a network client. Quoin runs each launch as its own process so that a crash takes nothing else with it |
| Others in Quoin | Apart | They can only be found at run time as programs |

So each forme is a crate and also a small program that serves the crate. The host chooses. If the measurement in step 1 shows that
typing through a process cannot be felt, the editor could go apart as well, and a fix to it would then reach every host at once.

**What is lost with the editor built in:** a crash in it ends Galley, with what was not saved. The editor therefore needs a
recovery file whichever way it is hosted. It needs one as an application too.

## 3. The main idea: a forme is a `Ui` without a window

The toolkit's `Ui` already takes events and gives messages and pixels, and knows no window system. Its drop-down lists are already a `Ui`
within a `Ui`. So:

- **Built in:** the host's `Ui` holds the forme's, gives it the events in its rectangle, and lets it paint there.
- **Apart:** the forme's process runs the same `Ui`. Events go over a socket, and pixels come back through shared memory, as
  a film's do in `Surface`.

A single `View` is not enough: the editor will have a find bar, line numbers and scrollbars.

**The contract is plain data in both places:** no closures, no shared references, no types of the host's. Whatever cannot
be written as bytes cannot be in it. Without this rule a built-in forme would grow habits that could never be moved into a process.

*Control (Engineer): the toolkit has a test host that turns every message into bytes and back, and each forme's tests run through it.
Built-in formes are then known to work apart before anything does so.*

## 4. The contract

Three layers. A forme says at the start which it has.

### 4.1 Every forme

| Host to forme | Forme to host |
|---|---|
| Hello: versions, theme, fonts, language, scale | Hello: name, version, layers, actions |
| Room, focus, input, visible or hidden | A frame is ready; pointer shape; focus leaves at the start or end |
| Do action N | Actions changed: label, shortcut, enabled, checked |
| Open this (4.2 or 4.3) | Title, status line, progress, a notice |
| May you close? | Yes, or no with the reason (unsaved changes) |
| Are you there? | Yes |
| | **Asks:** follow this link, show this menu, put this on the clipboard |

- **The forme asks, the host does.** A forme opens no window, starts no program, and asks no question that needs trust, such as a
  password. Menus and tips are sent as data and drawn by the host, so nothing in a forme's pixels can pass for the host.
- **Following a link is the host's decision.** In Quoin a link from one Markdown file to another can open in the same tab, with
  Quoin's Back button. Alone, Galley opens it as now.
- **Actions are a flat list,** and the host places them in its own menus. No merging of menu descriptions, as KParts did in XML.
- **Keys:** the host keeps a short list for itself (closing, switching tabs). The forme with the focus gets all others first, and hands back
  what it has no use for. `Response::unused` is this rule already.
- **The theme, the fonts and the zoom are the host's.** The forme never looks them up itself.

### 4.2 Formes that show a file

- **The host opens the file and passes the open file,** with its name and type, not a path. A confined forme needs no access to the disk.
- **Relative images** are the difficulty: a Markdown file names its neighbours. The forme asks for them by relative name, and the host decides:
  below the document's folder, yes.
- **Remote images:** the host says whether the network may be used: yes, no, or ask. **In Quoin it asks** (user, 2026-12-27):
  choosing a file in a list should not tell strangers about it. The page is shown at once with placeholders. The forme says that it
  has remote images, and the host draws the question, as it draws all that need trust: a bar above the page, not a dialog in the way.
- **State:** the forme gives a small opaque value for its place and zoom, and takes it back. Tabs, Back, and a restart after a
  crash all use it.

### 4.3 Formes that edit text

**The editor owns the text.** The host has a copy that follows it.

```rust
// Host to editor
enum ToEditor {
    Open { text: Source, language: Option<String>, read_only: bool },
    Replace { base: Revision, edits: Vec<Edit> },  // e.g. a check box ticked in the page
    Reveal { at: Position, place: Place },         // e.g. a double click in the page
    ScrollTo { top: LinePoint },
    Save,
    Mark { set: MarkSet, marks: Vec<Mark> },       // underlined ranges, with a tip for each
}

// Editor to host
enum FromEditor {
    Changed { base: Revision, now: Revision, edits: Vec<Edit> },
    Scrolled { top: LinePoint, bottom: LinePoint, cause: Cause },
    CaretMoved { at: Position, cause: Cause },
    Saved { revision: Revision },
    NotSaved { why: SaveProblem },                 // e.g. changed on disk meanwhile
    Modified(bool),
}

struct Edit { range: Range<ByteOffset>, text: String }
struct LinePoint { line: u32, fraction: f32 }      // 12.5: the middle of line 12, wrapped or not
enum Cause { User, Host, Edit }
```

- **Changes are sent as edits with revisions.** An edit made for another revision than the present one is refused, never applied to the wrong
  place. A host that has lost its way asks for the whole text again.
- **One message for one step:** replacing 500 matches is one `Changed`. The host hears at most once per frame.
- **`Cause` ends the echo** between two views that follow each other: a host acts on `User` and `Edit` only (section 5).
- **The editor saves,** and only when told to: Ctrl+S (user, 2026-12-27). What is not saved goes to a recovery file, which is offered
  after a crash. It is the editor that does this, because it knows the encoding, the line ends
  and the revision. It also watches the file while editing: with two watchers, Galley would reload from the disk over unsaved text.
- **It knows nothing of Markdown pages.** Lines and bytes are all it speaks of, so the same forme serves a LaTeX preview, a commit
  message or a settings file.

## 5. What Galley does with it

**Following the text.** Reading the whole document again is fast enough, so no incremental parser is needed. Medians of 41 runs
on a busy machine, 2026-12-27, for reading, parsing and preparing to paint, without text layout:

| Document | Time |
|---|---|
| README, 7 KB | 0.2 ms |
| `docs/plan.md`, 80 KB | 1.8 ms |
| `readme-200kb` | 6.7 ms |
| `list-1mb` | 31 ms |

It runs on a thread. Only the newest text counts: what is typed meanwhile replaces what waits. Still to be measured: the exact heights
after each change, for which the whole document is laid out again by four threads. Leaves that did not change should keep theirs.

**Scrolling together.** This is Galley's work and not in the contract:

- Each leaf of the page gets the source lines it came from. The parser knows them, and the model drops them today.
- Between the tops of leaves the place is interpolated. A code line or a table row matches its own line. An image is one source
  line and 600 pixels high, and `LinePoint::fraction` runs through it.
- Lines that show nothing (link definitions, comments) belong to the gap between their neighbours. Footnotes are drawn at the end
  wherever they are written, so they are no anchors.
- Both ends meet: the top with the top, the end with the end.
- **While typing,** the block with the caret is kept in sight, and the page does not move if it is already.
- The side the user scrolls leads. The other follows and says `Cause::Host`, so nothing comes back.

**A fault this uncovers:** a reload keeps the place as a leaf's number. A paragraph added above moves the page by one leaf. With source lines the
place can be kept by what did not change (Eliminate). This is worth doing without any editor.

**Galley as a forme:** its page is one `View` already, but it is tied to the program's own messages, file watcher and command line.
It would become a crate of its own, which `galley-next` then uses like any other host.

## 6. What Galley asks of paranoid-ui

1. **A `Ui` that can be held by another,** in public: events in, pixels and messages out, focus passing through with Tab.
2. **The editor widget,** able to give its changes as edits and its first and last line in sight, to be scrolled to a line and a
   fraction, and to take colours for ranges. Undo groups must be open to a change that comes from the host.
3. **Actions as data:** label, shortcut, enabled, checked. Useful to menus without any forme.
4. **For formes that run apart:**
   - `Surface` for documents. It has four buffers, 33 MB at 1920x1080. A page that stands still should do with two.
   - During a resize the last frame stays, and the new room is filled with the background.
   - The socket's messages: limited in size, read whole or refused, and fuzzed.
   - A deadline for "are you there?". A forme that misses it is killed, and a notice with a Restart button stands in its place.
   - Finding formes: a small file per installed program, with the types it shows. The user's choice wins if there are several.
5. **A version of the contract** that does not depend on the toolkit's. Quoin and Galley will be built with different commits of
   paranoid-ui. **This is the largest lasting cost of processes:** old and new must understand each other, or say that they do not.

## 7. Steps

| | What | Where | Waits for |
|---|---|---|---|
| 1 | **Measure first:** a text field in a process, shown through `Surface`. From key to frame, against the same built in; resizing; memory | paranoid-ui | nothing |
| 2 | Source lines in the model, and the place kept by them at a reload | Galley | nothing |
| 3 | The contract, `Ui` in `Ui`, the test host that uses bytes | paranoid-ui | 1 |
| 4 | The editor widget, then the editor as an application and a forme | paranoid-ui, then a new project | 3 for the forme |
| 5 | Edit mode in Galley, the editor built in | Galley | 2, 4, and the switch from GTK |
| 6 | Galley's page as a crate and a forme | Galley | 3 |
| 7 | Formes that run apart; Quoin shows Galley in a tab | paranoid-ui, Quoin | 1, 6 |
| 8 | Mainsheet, Cartouche and Capstan as formes | each | 7 |

Step 5 comes after the switch, so the edit mode is never written for GTK (user, 2026-12-27).

**Not in the first version:** formes within formes, dragging between forme and host, input methods across processes, two
hosts of one document, and formes written by strangers. The last would need permissions, and nobody has asked.

## 8. Risks

- **A contract shaped by one user.** Galley is only the first. Quoin's session should read this before anything is fixed, and step 3 is
  not frozen until Quoin has shown a page in step 7.
- **The process side comes late,** and may show that the contract is wrong. Hence step 1, and the test host in step 3.
- **Two ways to run a forme are two to keep working.** If step 1 finds no difference that can be felt, keep only processes.
- **Galley becomes more than a viewer.** Its start-up must not pay for that: the editor is made when edit mode is first used.

## 9. Open questions

1. **For the user:** does an answer about remote images count for the file, its folder, or until Quoin closes? I suggest the file, until it
   is closed.
2. **For paranoid-ui:** is `Ui` in `Ui` right for the public, or is there a better seam?
3. **For paranoid-ui:** can the shared fonts be used by several processes, or does each load its own?
4. **For Quoin:** who owns Back when a link is followed inside a forme?

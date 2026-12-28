# Chase: one application's view inside another (proposal)

Status: a draft of 2026-12-27, written by Galley's session as the first user of it. The specification will be paranoid-ui's:
this says what Galley wants from it, and why. Nothing here is built. What the user has decided is marked so.

**Second draft,** after paranoid-ui's review the same day. The first had formes linked into the host as well as formes in processes, under one
contract. The first kind is gone: a linked editor is a widget and needs no contract. What is marked *paranoid-ui* came from that review.

**The names** (user, 2026-12-27) are a printer's. Type is set in a *galley*, laid in a *chase*, the frame that holds it for the press, and
locked there with *quoins*. What is locked up is the *forme*.

- **Chase** is the whole: the contract, and what holds a forme in a window.
- A **forme** is what is shown: a piece of one application in another's window.
- The **host** is the application around it.

## 1. What it is for

What KParts were to KDE 3, for our toolkit. The uses, in the order they are wanted:

1. **An editor in Galley.** An edit mode with the text on one side and the rendered page on the other. The page
   follows each change, and the two scroll together. Galley does not own the editor. **This needs no Chase:** see section 3.
2. **Quoin hosts Galley.** A Markdown file rendered in one of Quoin's tabs.
3. **Quoin hosts whatever is installed** for a type of file (PDF, images, films), without being built with it.

The third is what made Konqueror what it was, and it decides the design.

## 2. Processes or threads?

**A forme is a process.** It draws into shared memory, which the host hands to the X server.

| | Linked into the host | A thread of its own | A process |
|---|---|---|---|
| It crashes | The host goes too | The same: an abort, a stack overflow or no memory takes all | A notice in its place; the host lives |
| It hangs | The host hangs | The host lives, but a thread cannot be killed | The host lives and kills it |
| Hostile files | Read with the host's rights | The same | The same, until it is confined (section 6) |
| What the host links | All that it needs | The same | Nothing |
| A new version | Rebuild every host | The same | Install it once |
| Found when running | No | No | Yes |
| Typing | No cost | Two threads to keep in step | A round trip for each key: to be measured |

- **Threads are not a boundary.** They add the trouble of two parties and give no protection. A forme uses threads for its own
  work, as Galley does for heights, images and colours, and the host never sees them.
- **Loading a library at run time,** which KParts did, is out: Rust has no stable binary interface, it needs `unsafe`, and one bad KPart
  took all of Konqueror with it.
- **Putting another program's X window in ours** (XEMBED) is out: Wayland has nothing like it, and the toolkit's rule is to
  promise nothing that Wayland cannot do.
- **What an application wants to link, it links,** as ordinary Rust: a crate with a `View`. That is no forme.

## 3. The editor is a widget

paranoid-ui's `Editor` is one `View` with its scrollbars and line numbers, and its find bar goes into the application's own window
(paranoid-ui 1fa849e, read and not yet tried). So Galley adds it as it would add a table, and each application that needs
an editing surface does the same. The code editor that comes later is an application around the same widget.

**Between the widget and the applications goes a crate for documents,** which each of them would write otherwise: opening, encodings, saving
in one step, noticing that the file changed on disk, and the recovery file. It lives in paranoid-ui's repository, as a crate of its own
(user, 2026-12-27). The toolkit's own crates will not do this, on purpose: it writes nothing to
disk that tells what a program showed (*paranoid-ui*). Saving is by Ctrl+S only, with a recovery file for accidents (user, 2026-12-27).
While a file is edited this crate watches it, and Galley's own watcher rests: otherwise Galley would reload from the disk over
unsaved text.

**A crash in the linked editor ends Galley.** The recovery file is what protects the text.

What Galley needs of the widget, beside what it has:

| Need | State (*paranoid-ui*) |
|---|---|
| Changes as edits with a revision; one message for one step | built, in its checks |
| The first and last line in sight, as a line and a fraction of it | built, in its checks |
| Scrolling to a line and a fraction | built, in its checks |
| One undo step for a change that Galley makes, such as a ticked check box | there |
| Colours for the text | in part: `style` is told a line's text and not its number, so it cannot know a code block of many lines. Asked for |
| Marking a revision as saved, not "as it is now" | asked for: text typed while a thread writes would count as saved |
| Ranges with a tip that move with the text | not there, and not needed for a first edit mode |

What the application does to a widget sends no message back, only what the user does. So two views that follow each other cannot
echo, and the first draft's `Cause` is gone.

## 4. The contract of a forme

| Host to forme | Forme to host |
|---|---|
| Hello: versions, theme, font files, language, scale | Hello: name, version, actions |
| Room, focus, input, visible or hidden | A frame is ready; pointer shape; focus leaves at the start or end |
| Do action N | Actions changed: label, shortcut, enabled, checked |
| Open this file; the state from before | Title, status line, progress, a notice; the state now |
| May you close? | Yes, or no with the reason (unsaved changes) |
| Are you there? | Yes |
| | **Asks:** follow this link, show this menu, list or tip, put this on the clipboard, open this neighbour |

- **The forme asks, the host does.** A forme opens no window. Menus, tips and drop-down lists are sent as data and drawn by the host. The
  last two are drawn by the inner `Ui` today and may be larger than the forme (*paranoid-ui*), so the toolkit has to be able to give
  them as data. Galley's page needs menus and tips only, so lists can wait.
- **The host marks what is a forme's.** A forme can draw a password dialog within its own rectangle, and nothing prevents that
  (*paranoid-ui*). Only what is outside is certain to be the host's, so that is where the host asks its questions.
- **Following a link is the host's decision.** In Quoin a link from one Markdown file to another can open in the same tab, with
  Quoin's Back button. Alone, Galley opens it as now.
- **Actions are a flat list,** and the host places them in its own menus. No merging of menu descriptions, as KParts did in XML.
- **Keys:** the host keeps a short list for itself (closing, switching tabs). The forme with the focus gets all others first, and hands back
  what it has no use for.
- **The theme, the fonts and the zoom are the host's.** It sends which font files it chose, which saves finding them. Each process still opens its
  own: some 17 ms for finding and opening the first four, and 35 for eight more (*paranoid-ui*).
- **The host opens the file and passes the open file,** with its name and type, not a path.
- **State:** the forme gives a small opaque value for its place and zoom, and takes it back. Tabs, Back, and a restart after a
  crash all use it.
- **Resizing:** the old frame stays at the top left until the new one is there, and nothing is stretched. The rest is background.
- **Frames:** before the host hands a frame file on, it checks that the file is sealed against getting shorter, and long enough.

**Relative images.** A Markdown file names its neighbours, and the forme asks for them by the name as written:

- The host resolves the name from the document's folder, or for `/name` from the repository's root, as Galley does alone.
- `..` is allowed within the repository, since `../images/logo.png` is common there. Without a repository the document's folder is the limit.
- A symbolic link that leads out of that is refused. The kernel can hold to it while it opens the file (`openat2`), so that nothing can be
  exchanged between a check and the opening (Eliminate).
- Only plain files are opened. What is refused shows as a missing image, with the reason.

**Remote images.** The host says whether the network may be used: yes, no, or ask. **In Quoin it asks** (user, 2026-12-27):
choosing a file in a list should not tell strangers about it. The page is shown at once with placeholders, the forme says that it
has remote images, and the host draws the question as a bar above the page.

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

**Scrolling together.** This is Galley's work and not the widget's:

- Each leaf of the page gets the source lines it came from. The parser knows them, and the model drops them today.
- Between the tops of leaves the place is interpolated. A code line or a table row matches its own line. An image is one source
  line and 600 pixels high, and the fraction of the line runs through it.
- Lines that show nothing (link definitions, comments) belong to the gap between their neighbours. Footnotes are drawn at the end
  wherever they are written, so they are no anchors.
- Both ends meet: the top with the top, the end with the end.
- **While typing,** the block with the caret is kept in sight, and the page does not move if it is already.
- The side the user scrolls leads, and the other follows.

**A fault this uncovers:** a reload keeps the place as a leaf's number. A paragraph added above moves the page by one leaf. With source lines the
place can be kept by what did not change (Eliminate). This is worth doing without any editor.

**Galley as a forme:** its page is one `View` already, but it is tied to the program's own messages, file watcher and command line.
It would become a crate of its own, which `galley-next` then uses like any other host.

## 6. Confinement

A process of the same user can read the disk and open the display by itself. **Until something forbids that, a forme protects the host
from crashes and hangs, and not from hostile files** (*paranoid-ui*; the first draft took it for granted). It is a step of its own.

Galley's page needs little: the open file, neighbours that the host opens, font files, and a socket. The network is the exception. Either
the host fetches remote images, once the user has said yes, or the forme starts again with the right to do so. The first is cleaner,
and gives Quoin a network client that it does not have now. This is open.

## 7. Steps

| | What | Where | Waits for |
|---|---|---|---|
| 1 | **Edit mode's groundwork:** source lines in the model, and the place kept by them at a reload | Galley | nothing |
| 2 | The editor widget, with the three additions of section 3 | paranoid-ui | under way |
| 3 | The crate for documents | paranoid-ui's repository | 2 |
| 4 | Edit mode in Galley | Galley | 1 to 3, and the switch from GTK (user, 2026-12-27) |
| 5 | **Measure a forme:** below | Galley, with what Capstan's session knows of `Surface` | nothing |
| 6 | The contract | paranoid-ui, read by Quoin first | 5 |
| 7 | Galley's page as a crate, and a forme | Galley | 6 |
| 8 | Confinement | paranoid-ui, Galley | 7 |
| 9 | Quoin shows Galley in a tab | Quoin | 8 |
| 10 | Mainsheet, Cartouche and Capstan as formes | each | 9 |

Steps 1 to 4 and 5 to 10 do not wait for each other. The code editor as an application needs 2 and 3 only.

**What step 5 measures,** each against the same view linked in, on a real desktop with its compositor:

- from a key to the frame shown;
- from choosing a file to its first frame: a new process with its fonts, which is what the user waits for at each file;
- resizing;
- memory for each forme.

**Not in the first version:** formes that edit, formes within formes, dragging between forme and host, input methods, two
hosts of one document, and formes written by strangers. The last would need permissions, and nobody has asked.

## 8. Risks

- **Starting a process for each file may be too slow** to walk through a folder with the arrow keys. One could be kept ready, or used
  again for the next file. Step 5 tells.
- **Old and new must understand each other.** Quoin and Galley will be built with different commits of paranoid-ui, so the contract has a
  version of its own. This is the largest lasting cost.
- **A contract shaped by one user.** Galley is only the first. It is not frozen until Quoin has shown a page.
- **Galley becomes more than a viewer.** Its start-up must not pay for that: the editor is made when edit mode is first used.

## 9. Open questions

1. **For the user:** does an answer about remote images count for the file, its folder, or until Quoin closes? I suggest the file, until it
   is closed.
2. **For Quoin:** who owns Back when a link is followed inside a forme? Who fetches remote images?

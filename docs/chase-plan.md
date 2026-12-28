# Chase: one application's view inside another

Status: **approved by the user on 2026-12-27.** Written by Galley's session as the first user of it. The specification will be paranoid-ui's:
this says what it is to do, and why. Nothing here is built. What the user has decided by itself is marked so.

**Third draft,** with what the other sessions said of the second: paranoid-ui, Quoin, Cartouche, Capstan and Mainsheet (2026-12-27). A name in *italics* says whose point it is. "Known" is what that
project has built or measured; the rest is judgement.

**In one sentence** (*Mainsheet*): a forme gets everything as open files, makes nothing, is locked in before it hears of a file, and nothing it says is
believed.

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
| It hangs | The host hangs | The host lives, but a thread cannot be killed | The host lives and ends it |
| Hostile files | Read with the host's rights | The same | The same, until it is confined (section 6) |
| What the host links | All that it needs | The same | Nothing |
| A new version | Rebuild every host | The same | Install it once |
| Found when running | No | No | Yes |
| Typing | No cost | Two threads to keep in step | Under 0.1 ms more (section 7) |

- **Threads are not a boundary.** They add the trouble of two parties and give no protection. A forme uses threads for its own
  work, as Galley does for heights, images and colours, and the host never sees them.
- **Loading a library at run time,** which KParts did, is out: Rust has no stable binary interface, it needs `unsafe`, and one bad KPart
  took all of Konqueror with it.
- **Putting another program's X window in ours** (XEMBED) is out: Wayland has nothing like it, and the toolkit's rule is to
  promise nothing that Wayland cannot do.
- **What an application wants to link, it links,** as ordinary Rust: a crate with a `View`. That is no forme.

**Each file gets a new process,** without exception (user, 2026-12-27; *Quoin, Mainsheet*), so that nothing of one file reaches the next. The next file in a folder can still come at once: the
host starts its forme ahead and keeps it hidden (*Cartouche*). Measured, that is as quick as using one process again (section 7), and no
forme has to say how it parses, nor anybody to believe it.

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
| Colours for the text, also in a code block of many lines | built, in its checks: `style` is told which line it is |
| Marking a version as saved, not "as it is now", or what is typed while a thread writes would count as saved | built, in its checks |
| Ranges with a tip that move with the text | not there, and not needed for a first edit mode |

What the application does to a widget sends no message back, only what the user does. So two views that follow each other cannot
echo, and the first draft's `Cause` is gone.

## 4. The contract of a forme

**It is written down as bytes, not as Rust types** (*Cartouche*, which does not use the toolkit): framing, version, limits, layout of the pixels, colour space (sRGB),
scale. A key is its symbol, the modifiers, and the text it types. A small crate has the protocol alone, without the toolkit.

### 4.1 The order

1. The host starts the forme, on a thread that lives as long as the host and is not the window's (*Capstan, Cartouche*; both known). None of the host's own files,
   such as its connection to X, goes along (*Mainsheet*, known).
2. **Hello,** both ways: the version, theme, language, scale, and the font files, opened; name, actions. The version is one number, and any other is refused with a plain
   sentence, until two really exist (*Mainsheet*).
3. The host passes **the frame buffers, which it has made and sealed itself** (*Capstan*, known; *Mainsheet*). Nothing that a forme says can then make one shorter or larger, so there is
   nothing to check (Eliminate).
4. The forme starts its threads, reads its fonts, and is locked in (section 6).
5. The forme says **ready,** and the host checks that it is locked in.
6. Only now does the host pass **the file,** and the state from before if there is one. Before this the forme has not even heard its name (*Mainsheet*, known).

This order is the main request of *Quoin* and *Mainsheet*: without it confinement cannot be added later. A forme that waits at step 5 has seen no file, so one can be kept ready for any.

### 4.2 What is said

| Host to forme | Forme to host |
|---|---|
| Here is the file, opened; here is a newer one | Busy, done; title, status line, progress, a notice; page N of M |
| Here is the password | It needs a password; that one was wrong; it is damaged; it is not my kind of file |
| Room, scale, focus, input; frames are wanted or not | Frame N, of this request, is in buffer B: not before T, or at once |
| Frame N was shown at T; buffer B is yours again | Pointer shape; how a frame is anchored; the background colour |
| Do action N | Actions changed: label, shortcut, enabled, checked |
| Go back to this state | I moved, and this was my state |
| May you close? | Yes, or no with the reason (unsaved changes) |
| | **Asks:** follow this link, show this menu or tip, put this on the clipboard, open these neighbours, fetch these images |

**Requests and frames**

- **Every request has a number, and the answer repeats it** (*Capstan*, known). Late answers are dropped, and impossible ones end the forme. A frame also names the
  room it was drawn for (*Cartouche*, known).
- **A new request of a kind replaces the one that waits;** they never queue. This keeps resizing smooth (*Capstan*, known).
- **A buffer is the forme's again only when the host says so,** after the X server is done with it (*Cartouche*: the second draft had forgotten this).
- **One way to show a frame,** with a time or at once (*Capstan*). Whether the host copies or presents is its own affair.
- **The old frame stays until the new one is there,** from one size to the next and from one file to the next. The title changes with the frame, not before it
  (*Cartouche*, known). Nothing is stretched. The forme says where the old frame is held: a page at the top left, an image in the middle.
- **Without a first frame** the background is shown, and after 200 ms what is being opened.
- **Hidden means that no frames are wanted,** and not "stop": a film's sound goes on (*Capstan*). What moves by itself rests.

**Who decides**

- **The forme asks, the host does.** A forme opens no window, starts no program that the user would see, and takes no focus unasked. The clipboard and the primary
  selection may be set only shortly after input that the host passed on, which the host can check (*Quoin, Mainsheet*), and a forme can never read them: what is pasted
  is input that the host sends. Large contents go by an open file.
- **Links are judged by the host,** once and for all formes (*Mainsheet*, known): only http, https and mailto, no user name before the server's, nothing that attaches a
  file to a mail. The user sees the very address that is opened. It takes a click that the host saw, and not a message that there was one.
- **The host asks for passwords** (*Mainsheet*), and does not offer to remember them.
- **The host marks what is a forme's.** A forme can draw a password dialog within its own rectangle, and nothing prevents that (*paranoid-ui*). Only what is outside is
  certain to be the host's, so that is where the host asks its questions. It decides nothing by looking at the pixels, which a forme can change at any time
  (*Cartouche*).
- **Back is the host's, always** (*Quoin*). An entry is a place and the forme's state. For a link to another file the forme asks, and the host decides. For a jump within
  the document the forme says that it moved, and the host makes an entry of that too, so that Back has one meaning.
- **Next and previous file are the host's** (*Cartouche*): it has the list and its order.
- **Keys:** closing, tabs, Alt with the arrows and Ctrl+L are always the host's. The forme with the focus gets all others first and hands back what it has no use for.
- **While a forme has the focus, no key acts on the file itself** (*Quoin*): Delete, F2 and Ctrl+X. Otherwise Delete in a text field puts the document in the trash.
- **Actions are a flat list,** which the host shows in a menu named after the application: a label says what a click will do, so it must be plain whose it is. No merging of menus, as KParts did in XML.
- **Zoom is two things** (*Cartouche*): the scale of text is the host's; the zoom of an image or a page is the forme's, offered as actions and kept in its state.
- **Tips, menus and drop-down lists** are data, drawn by the host. The toolkit draws tips and lists inside today (*paranoid-ui*). Galley needs no lists.

**What a forme says is a stranger's input** (*Quoin, Cartouche, Capstan, Mainsheet*): titles, notices and labels come from the document

- Limits, with planted tests for each: messages of at most 64 KiB, read whole or refused, with nothing after the last field; messages and frames in a second; number of actions; size
  of menus. In titles, notices and labels: the length, and signs that are invisible or turn the direction of writing are shown (*Capstan*, known).
- **State** is at most 4 KiB. The forme checks it when it comes back: it may be from another version, or from a forme that was taken over.

**When something goes wrong** (*Capstan* and *Cartouche*, known from their helpers)

- **Each request has a deadline,** and "busy" at a step of long work moves it, up to a limit. It is a point in time and not a time for each read, or a peer that sends a
  byte now and then lives for ever. Mainsheet gives 5 s for small requests and 20 for a page. The second draft had an "are you there?" as well. It is gone: a thread
  can answer it while the page hangs (*Mainsheet*).
- The new forme gets the request that the old one failed over. Two failures over one request give that request up. Four in a row without a frame end it, or
  a file that crashes formes would start them for ever.
- The host ends a forme and waits for that on a thread, never in the window's. The notice tells apart: died, no answer, nonsense.
- **With unsaved changes the host asks the user** before it ends one that does not answer (*Quoin*).
- A forme and its helpers end with the host. The kernel's signal for that follows the thread that started them (*Cartouche*, a bug they shipped), so a closed socket
  counts as well.

### 4.3 Files

- **The host opens the file and passes it open,** with its name and type and not its path: a plain file, only to be read, that can be read at any place. It is opened
  anew for each forme.
- **The host watches it** (*Quoin*). Programs save by putting a new file in the place of the old, and an open one goes on showing the old. So the host passes the new one.
  Renamed or deleted: the host says so.
- **Not here yet, N of M bytes** is a state that the host draws. Over ssh Quoin fetches a whole file first; it cannot read at a place there (*Quoin*, known). That is
  well for a page, slow for a PDF, and useless for a film.

**Neighbours,** such as a page's images. The forme asks for them by the names as written, for all at once, since each costs a round trip over ssh (*Quoin*):

- The host resolves a name from the document's folder, or for `/name` from the repository's root, as Galley does alone. `..` is allowed within the repository, as
  `../images/logo.png` is common. Without a repository the document's folder is the limit. Quoin's server knows no repositories yet.
- **No symbolic link is followed below that folder,** here or over ssh (agreed with *Quoin*, whose server does so today). The way to the folder may lead through links, as
  people keep projects behind one. The kernel holds to it while it opens the file (`openat2`), so nothing can be exchanged between a check and the opening (Eliminate).
- They are passed as sealed copies, since a plain file can be cut short while it is read from memory (*Mainsheet*).
- What is refused shows as a missing image that says why.

**Remote images.** In Quoin the host asks (user, 2026-12-27), as a bar above the page, which is shown at once with placeholders. Choosing a file should not tell strangers
about it.

- **Who fetches them: a small program of its own,** which the host starts after the yes (user, 2026-12-27; *Quoin*). Not the host, which has no network code today. Not the forme, which has
  the document and could send it out in an address. It takes addresses and gives bytes, with limits on size, time and redirects. It sends no cookies and no referrer, and
  refuses addresses of the local network. It comes with Chase, so that no host writes one.
- **They are a way out** (*Mainsheet*): a forme that was taken over can write what it has read into an image's address. So the question names the servers. A yes counts until
  the file is closed, for the addresses that were there when it was asked (user, 2026-12-27). One that comes later is asked for again.

### 4.4 Finding formes

What is installed names a program to be started, so it is a way in (*Mainsheet*). One fixed folder has a small file for each program that can be a forme: which types it
shows, how it is started, and which kind it is (section 6). It is never looked for in `PATH`. If there are several for a type, the user's default application decides
(*Quoin*). The host finds out the type itself, from the first bytes; for text, such as Markdown, only the name can tell.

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
from crashes and hangs, and not from hostile files** (*paranoid-ui*). This is as true of a new process for each file (*Cartouche*). So **Quoin shows no file in a forme that
is not confined** (*Mainsheet*), and what a forme may do is decided with the contract, though the filter is built later.

**Two kinds of forme** (*Mainsheet*). The host knows which from what is installed, and not from what the forme says:

| | Confined itself | Keeps the document in confined helpers |
|---|---|---|
| Which | Galley | Mainsheet, Cartouche, Capstan |
| Who reads the file | The forme | Only its helpers |
| May it start processes? | No | Yes: a new renderer after a crash, a new decoder for each image |
| What it takes to be one | The lock below | That its own process reads nothing of the document. Cartouche is not there yet: its viewer looks into files to find images, and its decoder is not confined (*Cartouche*) |

**The lock, for the first kind** (*Mainsheet*'s proposal, not tried):

- **Landlock:** no files at all after the start. **A list of system calls** that are allowed: reading, writing and passing on what is open, memory that cannot be run as code,
  waiting, the clock, closing, ending. Not on it: opening, connecting, starting programs, looking into other processes.
- **Easily forgotten:** connecting, since the X server and the session bus are the ways out, and the memory of the user's other programs (`ptrace`, `/proc/PID/mem`).
- **Applied by paranoid-ui's library** before the forme's own code reads anything, so that no forme can forget it (Eliminate).
- **The host checks** that each thread has a filter, and one more than the host itself has (known from *Mainsheet*; *Capstan* checks each thread too). That shows that there
  is a filter, and not which. It is enough against a mistake in our own programs, and proves nothing of a stranger's.

**What they learned, and we need not learn again:**

- The first panic makes a call that a good run does not, so one is caught before the lock (*Mainsheet, Quoin*). glibc does things unasked, such as `clone3` (*Capstan*).
- Each call that exists is tried against the filter on the real kernel (*Mainsheet*), from outside, with planted breakages. A test that cannot run must fail: one of Quoin's
  had passed for four days without running.
- **Memory** has one limit for all formes together, which counts those given up until they are gone (*Cartouche*, known).
- **A buffer is not given to another file's forme** unless it is emptied: the last picture is still in it.

**What it means for Galley:** its threads must be there before the lock. Today it starts new ones for the heights of each layout, so it needs a fixed set. Its code grammars must
be loaded, and what fetches images left out.

## 7. Steps, and what was measured

| | What | Where | Waits for |
|---|---|---|---|
| 1 | **Edit mode's groundwork:** source lines in the model, and the place kept by them at a reload | Galley | nothing |
| 2 | The editor widget, with what section 3 asks | paranoid-ui | under way |
| 3 | The crate for documents | paranoid-ui's repository | 2 |
| 4 | Edit mode in Galley | Galley | 1 to 3, and the switch from GTK (user, 2026-12-27) |
| 5 | **Measuring,** on a virtual screen (done) and on a real desktop | Galley, paranoid-ui | the user's desktop |
| 6 | The contract, **with the order of 4.1 and what a forme may do,** read by Quoin and Mainsheet before 7 begins | paranoid-ui | 5 |
| 7 | Galley's page as a crate, and a forme | Galley | 6 |
| 8 | Confinement, and the program that fetches images | paranoid-ui, Galley | 7 |
| 9 | Quoin shows Galley in a tab | Quoin | 8, and its own switch from C |
| 10 | Mainsheet, Cartouche and Capstan as formes | each, if the user wants it | 9 |

Steps 1 to 4 and 5 to 10 do not wait for each other. The code editor as an application needs 2 and 3 only.

**Step 9 is larger than it looks** (*Quoin*): a tab there is a folder today, and its path bar, status line and menus all read from that. A forme is started only for a file that is
opened (user, 2026-12-27). Quoin has no preview pane; if one comes, only after a pause of 100 to 150 ms without a key. **Step 10** is real work for Cartouche, whose window, keys and
presenting would need a second way out. For Mainsheet it is a moderate change, after XPS and EPUB.

**Measured on Xvfb, 2026-12-27.** From a key pressed by a program of its own until the screen has changed; no compositor; medians in ms; a window of 900x650 with a plain
text view, so Galley's page will take longer to start:

| | Linked in | In a process |
|---|---|---|
| A key | 0.4 | 16.6 |
| Another size | 3.1 | 13.1 |
| The next file | 2.3 | 37.7 new; 22.6 kept ready without a file; 17.6 used again; **16.6 new, started ahead** |

- **Those 16 ms are not the process's.** A thread of the host's that draws in the same way takes 16.6 as well. It is `Surface`, made for films, which waits for the
  screen's next refresh.
- **paranoid-ui has since made it show a frame at once:** 0.26 ms for a key drawn by a process, 0.19 drawn by the host, until the X server has copied it (its own
  measurement, with a compositor). In checks, and not yet in our program.
- **For comparison:** Mainsheet shows a PDF's first page 20 to 25 ms after its start, with a helper started and locked in. Fonts and the toolkit cost time; the process and the
  lock hardly do (*Mainsheet*, known).
- **Memory:** 6.4 MB for each forme, and its frames: 2.3 MB each at that size, 8.3 MB at 1920x1080.

**Not in the first version:** formes that edit, formes within formes, dragging between forme and host, input methods, screen readers, selected text as primary
selection, a second layer with transparency over a frame (*Capstan*: subtitles and controls), finding from the host's own box, printing,
two hosts of one document, and formes written by strangers.

## 8. Risks

- **Old and new must understand each other.** Quoin and Galley will be built with different commits of paranoid-ui, so the contract has a
  version of its own. This is the largest lasting cost.
- **Confinement may turn out harder than the contract allows for.** Hence the order in 4.1, now.
- **A contract shaped by one user.** Galley is only the first. It is not frozen until Quoin has shown a page.
- **It is large.** Section 4 has grown by what five projects learned the hard way. The first version is what Galley in Quoin needs; what only films or images need is
  left room for, and not built.
- **Galley becomes more than a viewer.** Its start-up must not pay for that: the editor is made when edit mode is first used.

## 9. Open questions

1. *paranoid-ui:* the lock needs system calls that Rust offers only as `unsafe`, or a crate that has it inside. Mainsheet has its own. Whose is used?
2. *paranoid-ui:* `Buffers` may grow, on purpose, for another size. With buffers made by the host, are new ones for a larger room better, sealed for good?
3. *Capstan:* may a forme ask which neighbours begin with a name, as subtitles do? It tells the forme what lies beside the file.
4. *Quoin, Mainsheet:* PDFs are read at any place, and Quoin fetches whole files over ssh. Is waiting for a large one good enough?

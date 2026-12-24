# Roadmap

Ideas for KRATOS, one list. An idea here is not a promise and, unless marked **in the tree**, not a feature.

Rules every item follows: local first, light at idle, one off switch, works by voice and by text, no new way around approvals or
Stop. Facts are measured or said to be unknown. Text from other apps, pages and files is data, never an order.

Status words: **in the tree** = the code is in this repository; **planned** = designed, not here yet; **later** = needs something else first.

## 1. Hands and memory

| Idea | What you get | Status |
|---|---|---|
| This and there | "Move this over there", "close that one" while pointing. A two-second trail of the mouse is matched to the moment each word was said | planned |
| Rewind | Each action is kept with its opposite: "undo that", "undo the last five minutes", "what did you change?" What cannot be undone is said before, not after. Today only *organize* can be undone and trashed files restored | planned |
| Desks | "Save this desk as physics": apps, windows, positions, folders and links, rebuilt on whichever screens exist | planned |
| Cloak | Windows vanish, sound mutes, media pauses, alerts hold; "uncloak" restores all of it | planned |
| Receipts | Each finished task keeps what was asked, what was done, how it was checked and what is unsure | planned |

## 2. Light

| Idea | What you get | Status |
|---|---|---|
| Orbiting tasks | Running work is a satellite on the core that docks when done and changes when it needs you | drawing in the tree, not connected to real tasks yet |
| Flight plan | Before a multi-step job the cursor path is drawn faintly and numbered; say "go" or "skip two" | drawing in the tree, nothing feeds it yet |
| Honest cursor | Solid ring = the control was identified; dashed = best guess from pixels | drawing in the tree, nothing feeds it yet |
| Core with a pulse | The core shows listening, thinking, speaking and halting from real audio and state | in the tree |
| Take it apart | "Where did my disk go?" The core's particles settle into clusters sized by real folders. Partial counts are labelled as partial; labels stay sharp text | planned |
| Rings | One thin ring per week you worked together, shown only on request, built from daily summaries. Counts work done with KRATOS, never app usage or streaks | planned |

## 3. Senses

| Idea | What you get | Status |
|---|---|---|
| Natural pause | Alerts wait until you stop typing or switch apps; critical ones never wait | in the tree |
| Sound of KRATOS | A few short cues, synthesised in code, one switch | in the tree |
| Three times is a habit | After the same request on three occasions it offers a short phrase for it | in the tree |
| Real ETAs | "About 40 s, usually", from how long the task took on this PC before | in the tree |
| While you were away | One summary: what finished, what waits, what failed | in the tree |
| Clipboard guard | Warns when a copied wallet, IBAN, UPI or account number changes by itself | in the tree |
| Throw | "Throw this to the other screen" | in the tree |
| Circle to ask | Hold a key, lasso anything on screen, talk about it | planned |
| Whisper back | Speak quietly and it answers quietly, or in text only | planned |
| Read with me | Reads a page aloud while a light follows the words | planned |
| Hand over | "Continue on my phone", and back | later: needs the phone apps |

## 4. Working together

| Idea | What you get | Status |
|---|---|---|
| Two hands | KRATOS works in one window while you type in another; it asks for the pointer only when a step needs it | planned |
| Show me once | You do a task once; it records controls (never pixels or typed secrets), reads the steps back and repeats them with other values | planned |
| Time machine | A strip of today's actions; pick a moment and go back to it | later: needs Rewind |
| Second opinion | Before a risky step a second model compares the plan with your request; a disagreement is shown, not acted on | planned |
| Watchtower | "Tell me when this changes": point at a number, button or download. Long tasks can already watch text, regions and window titles | planned |
| Tiny tools | "Make me a timer that also mutes Discord": builds a reusable command and shows its steps before saving | planned |
| Focus shield | Name a goal and a time; it holds alerts and gives one honest summary at the end | planned |
| Teach mode | Guides you with marks in the real app, checks each step, never touches the mouse | planned |
| Voice bookmarks | "Remember this moment": window, page, time and a spoken note | planned |
| Calm failure | When stuck it shows the exact spot and offers two ways on | planned |

## 5. Pilot

Playbooks from checked runs, a practice gym with a score per model, learned failures, a night coach, teacher and driver, and a
share pack. All planned; the design is in [PILOT.md](PILOT.md).

## 6. Explaining the PC

**What was that?** A window flashes or a sound plays; KRATOS names the app that did it, and lists which apps used the microphone
today. *Build:* a short in-memory log of window, focus and audio-session events, plus the Windows consent store for microphone and
camera use. *Limits:* very short processes can be gone before their name is read, and many sounds share one system session; then it
says so. Titles stay in memory and are wiped on lock. Off by default. *Proof:* a test program opens a console for 100 ms and must be
named with its parent and lifetime.

**It worked yesterday.** "My mic stopped working" is answered with what changed just before. *Build:* a small daily fingerprint of
drivers, installed programs, startup entries, audio defaults, consent, proxy and DNS; only differences are kept, for 30 days.
*Limits:* order in time is not proof, so it says "changed just before", never "this broke it", and it knows nothing before its first
day. *Proof:* one planted cause among 30 harmless changes must rank in the top two.

**The story of a file.** "Where is this PDF from?" *Build:* the download origin Windows attaches to files, joined with arrival time
and the window in front at that minute. *Limits:* only site and path are kept, never the query part of an address, which can hold a
token; some files carry no origin. "Forget my activity" removes these lines too.

**Power orders.** "I need this laptop until six." *Build:* measure the drain, then take the gentlest step first and re-measure;
every change is written down and put back. *Limits:* forecasts are ranges, and "this will not reach six" is a valid answer. The front
app, audio, calls and system processes are never slowed.

## 7. Getting things back

**Unlost.** Restores text typed in an app that died. *Build:* reads the focused field after a quiet moment, never keys, into a small
in-memory ring. *Limits:* this is the most sensitive idea on the list. Off until switched on, visible while on, wiped on lock and
quit, closed to phones and MCP clients, never password fields, private windows or anything that looks like a card, code or key.
*Proof:* a marker word typed in the test must appear in no file or log.

**Say that again.** "What did he just say?" from the last minute the PC played. *Build:* an in-memory loopback capture, sent once,
only on request, to a local Whisper server or Gemini. *Limits:* calls contain other people, so it is off by default, shows an
indicator and never saves audio.

**Back to my line.** "Where was I?" returns to the window, tab and paragraph left ten minutes ago. *Build:* a ring of the last places
in memory. *Limits:* some editors expose no text; then it says it found the page, not the line.

**The line you left.** After a break a soft light rests on the line you were writing. *Build:* the caret rectangle, never its text.
*Limits:* any scroll, resize or missing caret means no light, because a light on the wrong line is worse than none.

## 8. Joining things

**Live wire.** Joins a value in one app to a field in another and keeps it in step. *Limits:* one short line of data, no formulas, no
loops, and never into a password field, terminal, address bar, message box or send control. It stops when either side changes.

**Paper to screen.** The phone photographs a paper form and KRATOS fills the form on screen. *Limits:* later, it needs the phone apps.
Unsure values stay empty and marked, submit is never pressed, the photo stays in memory.

## 9. Presence

**Under the music.** Other audio dips while KRATOS speaks and returns to exactly the level it had, also after a crash. Call apps are
never lowered.

**How did it go?** Asks once about a dated event you mentioned, only in a conversation you started. Health, loss, court, break-ups and
money are never asked about.

**Pre-flight.** The meeting reminder adds at most two measured problems, such as a muted microphone or a low battery. It never says
"you are ready", because it cannot see a mute button inside another app.

**Earned wit.** At most one dry line a day about something that really happened, never after a failure, an approval or a stop.

**Learns when to be quiet.** An alert you never act on is spoken less, and KRATOS says that it changed. Critical battery, reminders,
approvals and safety messages are never lowered.

## 10. Speed

These come from reading the code. The gains are expected, not measured; each starts with a measurement in `kratos bench`.

**Finish line.** A complete, reversible command may close the turn early; a sentence ending in "and" or "to" gets more time. Check
first: whether the local fast path starts at all in one-turn listening (`Alt+Space`, wake word), where the end of speech does not
appear to be recorded.

**Side lane.** "Louder, and a ten minute timer" runs while a long task keeps going. Only actions that need no focus, pointer or
keyboard qualify. Stop ends both.

**Say what you see.** "Click Reply" resolves locally, without a model. Two matches get numbered marks instead of a guess, and Send,
Delete and Pay keep their hold.

**First sentence first.** Typed replies and local models stream, so speech can start with the first finished sentence. Text is held
until it is clear that it is neither reasoning nor the lead-in to a tool call.

**Already looked.** "Explain this" carries the selected text with the request. *Limits:* only when the words ask for it, behind a
switch, shown on the pill, fenced as data, never from password fields, kept for that turn only.

**The next one.** Offers the usual next step when you summon KRATOS, only when it has been right often enough. Stores reversible
actions only, never message or search text.

**Ghost in the game.** In a full-screen game the orb hides, its GPU memory is released and a cue confirms commands. KRATOS sends no
click or key to the game. *Proof:* measure the idle cost before and after, and publish it even if the gain is small.

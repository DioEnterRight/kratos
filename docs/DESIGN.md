# KRATOS product design target (Mark III)

This is a target, not a description of the current build. [UI-SPEC.md](UI-SPEC.md) turns it into rows, screens and wording.

The bar: a flagship product. One living core, calm and competent, plus an assistant you can watch: talk or type, see it work
on your real screen, point at things, steer it mid-task. Original work only:
no film or OpenAI assets, names, sounds or logos.

## Problems this design removes (seen in real 1600x900 renders of 0.2.5)
1. Text you cannot read: dark violet labels on near-black, tiny tracked caps, blurred and chromatically split wing text.
2. Decoration posing as information: scrolling hex columns, barcode, EVT/SEQ, "TGT EEC2 LOCK", OSC/MIC IN CONTACTS radar,
   sample counts, 01..07 indexes, "INTEGRITY CRITICAL" beside the same numbers shown twice elsewhere (CPU appears 4 times).
3. Streak particles and light leaks drawn over text.
4. Machine words for people: "ollama · llama3.2", "x86_64-pc-windows-msvc", "Chronos", "Telemetry", "Prometheus", "null trace".
5. Internal model reasoning can end up in the caption.
6. Settings: four cramped columns, truncated labels ("Ghost cursor shows..."), sub-sheets behind buttons in random corners,
   empty panes, setup hints in the least readable colour.

## Keep: this is a hologram, not a dashboard
The direction is settled: a film-grade reactor core and holographic HUD with glass
optics. If a screenshot could be mistaken for a web or SaaS page, it is wrong. So: structure is made of light (rules that
fade out, ticks, arcs, leader lines, depth), live gauges and telemetry rings stay on the core, wings stay in perspective,
glass keeps refraction and a thin specular rim. We fix legibility, honesty, duplication and wording inside that language.
Dense instrument detail is not deleted but moved behind `[hud] density = "calm" | "full"` (default calm, switch in
Appearance): margin columns, session ids, scope, extra callouts show only in full, and only if they show real data.

## Principles
- One hero. The core is the only spectacular thing. Everything else is quiet, sharp, aligned.
- Every pixel of text earns its place: it answers "what is KRATOS doing, what did it just do, what needs me, what is next?"
  If nobody would miss it, delete it. Never the same fact twice on one screen.
- Plain language. "Ready", "Listening", "Thinking", "Opening Chrome", "Needs your OK", "Done". Name things as a person would.
- Honest state. Real data or nothing. Unknown is an em dash or a useful sentence. An empty area says what to do next.
- Motion explains: state change, cause and effect. 120-220 ms UI, springs without bounce for surfaces, up to 600 ms only for
  the core. Every motion can be interrupted and has a reduced-motion form. Nothing loops near text.
- Quiet by default: idle costs no attention and almost no GPU.

## Tokens
- Type: text face for everything people read, display face only for the wordmark and the state word, mono only for
  numbers that change. Sizes at 900 px height: 12 minimum, 13 secondary, 15 body, 18 title, 28 state word. Sentence case.
  Tracking 0 on text; wide tracking only on the wordmark.
- Contrast on the real rendered background: body 7:1, secondary 4.5:1, disabled 3:1. Accent colour is never body text
  unless it passes 4.5:1; derive a lighter tint of the accent for text.
- Accent: the user's orb colour drives accent, core, cursor, phone. One accent per screen. Green, amber and red mean
  success, attention and danger, nothing else.
- Space: 4 px grid (4 8 12 16 24 32 48). Common left edges. Radius: 20 surfaces, 12 controls, full for pills.
- Surface: dark neutral glass (accent tint at most 6%), 1 px inner top highlight, one soft shadow, real blur. No purple slabs,
  no thick glowing outlines. Glow belongs to the core, light rules, the active control and alerts. Chromatic dispersion only on
  glass rims and the core, never on text.
- Icons: one stroke weight, one family, always with a label or tooltip.

## Desktop HUD
- Centre: core, state word under it, one status line, then the conversation (last exchange, you dim and KRATOS bright,
  at most 3 lines, 640 px measure). Time and date above the core. At most four live
  callouts on the core (CPU, memory, network, and one that matters now); in calm density they fade in on hover or a problem.
- Left wing "Now": the current task with its live steps (done, doing, next) and Stop; when idle, up next (reminders, timers,
  calendar) and one useful suggestion. Below: a compact machine line (CPU, memory, disk, network) that expands only on hover
  or when something is wrong.
- Right wing "Activity": what KRATOS did, newest first, in human sentences with time and outcome (checked, unverified, failed)
  and what it needs from you. Below: connection status in words (voice, brain, phone, connectors), problems first.
- Wings keep a slight perspective and depth, but text stays pin sharp: no blur, chroma split, scanlines or flicker on text;
  yaw reduced until 13 px text is crisp; particles never pass in front of text.
- Command bar: mic, text field, send when there is text, and one overflow for the rest; Stop appears while something runs.
- Approval: one surface that says exactly what will happen, to what, and whether it can be undone. Hold to approve.

## Overlay (what people see most while KRATOS works)
- Orb plus a small live pill: state word and current step ("Opening Chrome"). It never covers the control being used.
- KRATOS cursor: own arrow, distinct from the system one, with a short label chip ("Click Search"). Moves on natural curves,
  slows into the target, presses visibly, fades when done. Obeys the pacing preset.
- Guidance: circles, arrows, underlines and anchored notes that track their control, clear by voice ("clear"), Esc or timeout.
- Steering: speaking or typing during a task changes the unfinished part; Stop is instant; touching the mouse takes over and
  the pill says "You have control. Say continue."
- While the screen is being looked at, a clear indicator is on.

## Settings (one place, no sub-sheet maze)
- A holographic section rail made of light (tick scale with a sliding active marker and labels, no boxed sidebar): General, Voice, Brain, Accounts and keys, Connectors, Memory, Routines and alerts, Phone,
  Privacy and safety, Appearance, About. Beside it: one column, scrollable, max 640 px.
- Row: label, one line saying what it does, control on the right. Nothing truncated. Changes apply at once, no Save
  except for secrets. Connected states say what is connected and offer Disconnect. Empty states carry the one next action.
- Full keyboard and mouse wheel use, visible focus, Esc closes, last section remembered.

## Phones
Own native UIs, same language: near-black neutral, one orb, the paired accent, platform type and controls, sentence case,
no HUD cosplay. First screen usable within 10 seconds without a key or a PC.

## Words
Short, calm, certain. British-butler restraint, no hype, no emoji, no exclamation marks. Say what happened, then what is next.
Errors: what failed, why if known, what to do. Never raw error codes, stack words, model reasoning or internal names in the UI;
details go to the log and to About > Diagnostics.

## Done means
Renders at 1280x720, 1600x900, 2560x1440 for idle, listening, thinking, executing, speaking, halted, approval and every
settings section, looked at one by one against this file. Long names, long replies, zero data and full data (test-only fixtures; the product and `kratos snapshot` never show fake data)
all hold up. Hindi in Devanagari needs shaping and a font we do not bundle: show it correctly or fall back to romanised text, never boxes. If a screen would not pass as a finished product to a stranger, it is not done.

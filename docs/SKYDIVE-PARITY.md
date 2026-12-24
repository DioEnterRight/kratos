# KRATOS next to OpenAI's Skydive

Source: OpenAI's public announcement, December 2026. Speed figures there are OpenAI's own and are not targets we claim.
"KRATOS today" describes the tree this file was committed with. "Do" is planned work, not a feature.

| Skydive does | KRATOS today | Do |
|---|---|---|
| Sends a continuous live picture of the desktop, also while acting; no screenshot request loop | screenshot tool per step | stream screen frames into the Gemini Live session next to the audio |
| Starts step one while you are still describing the task | prewarm only | early start for safe, reversible first steps only (open/focus an app or site); never sends, types or deletes early; a changed sentence cancels it |
| Talk or type in one session, change direction mid-task | exists; needs work | corrections that change only the unfinished part, longer sessions |
| Text, drawings, notes on the screen; colours change on request | exists partly | "make the text yellow", "darker background" for captions and notes |
| Stop: button, Esc twice, or the same shortcut that starts a session | first two | shortcut toggles the session |
| Adjustable mouse speed | not yet | a pace preset, then live control: "slower", "faster" |
| Your mouse always wins | exists | keep |
| Pauses a few seconds for review before sending a message or deleting | hold to approve | with Autopilot on: a visible 3 s countdown before a message is sent, Esc or "wait" stops it. Permanent delete and payment keep the hold |
| Real-time safety check of what it is about to do | rule-based gates | keep local rules; second opinion ([roadmap](ROADMAP.md)) for risky steps |
| Never stores screen or audio | captures folder for explicit screenshots | live frames stay in memory only |
| Waits for slow apps | winwatch, verify | keep |

Planned measure: a `kratos bench` row "see to click": a changed target in our own test window until the click lands, median and p95,
split into capture, model and input time.

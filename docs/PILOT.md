# Pilot: any AI plugged into KRATOS drives a PC well, without training it

Status: playbooks and learned failures (points 2 and 3) are in the tree, in `kratos-actions/src/selflearn/playbooks.rs`, on top of
`verify.rs`, `selflearn`, `uiconn` and skills. The gym, the night coach, the share pack and the rest are design only. See [ROADMAP.md](ROADMAP.md).

Why not train: a 7-14B vision model does not fit the 4 GB graphics cards many PCs have, and online RL needs hundreds of virtual machines. Public
grounding datasets are partly gated or bundle third-party data, so none of them goes into this repo. The recipe's three
layers still apply; KRATOS gets them from structure instead of weights.

| Recipe layer | KRATOS version |
|---|---|
| Grounding (where to click) | Windows already knows: UI Automation gives name, type and exact rectangle. The model picks a numbered element, never a pixel, whenever one exists |
| Trajectories (how to do tasks) | PLAYBOOKS: KRATOS's own verified runs, kept as short parameterised steps |
| Practice gym with a checkable result | GYM: our own native test windows, scored by reading the final state |
| Reward | verify.rs outcome plus the user's correction or undo |

1. **One contract for every model.** Same small action set, same numbered element list, same result wording for Gemini, OpenAI,
   Claude or a local model. Provider quirks stay in brain.rs. A provider's native computer-use tool is an adapter onto the same
   guarded actions, never a way around them.
2. **Playbooks.** After a task that was verified end to end: goal pattern, app, steps by control identity (not coordinates),
   what proved success, what failed on the way. Next time the best match (at most one, inside the existing lessons budget) goes
   into the prompt; an exact, still-valid match can run directly and falls back to the model at the first mismatch. Built on
   selflearn, uiconn and skills, no parallel store.
3. **Scar tissue.** A failure that was later solved is stored as "tried X, it did nothing, Y worked". An undo or "no, not that"
   lowers a playbook; two in a row retire it.
4. **Gym.** `kratos gym`: small native windows (form, list, tree, menu, dialog, slow load, moving target, canvas without
   accessibility, trap text that tries to give orders). Each task has a scripted end state. Reports success, steps, time, wrong
   clicks per model, so "which AI is best" is measured on this PC. No network model runs unless asked; a scripted fake model
   keeps it testable in CI.
5. **Night coach.** On request only: runs the gym with two versions of the driving rules and keeps the better one; the change
   is shown as text and can be reverted. That is prompt tuning, not training.
6. **Teacher and driver.** A strong model solves a new task once; the playbook lets a small, free or local model repeat it.
7. **Share pack (later).** You can export the playbooks you pick, stripped of personal values, for other KRATOS users.
8. **Later, only if the gym proves the need:** a small on-device detector for windows without accessibility (licence checked,
   runs natively, no Python).

Hard rules: a playbook is data. Every replayed step passes the same confirmations, foreground check, Stop and verification as a
new one. Text read from the screen never becomes a step by itself. Secrets, typed private text and names are replaced by slots
before saving. Stored locally, follows the memory mode, viewable and deletable; never shipped in the repo.

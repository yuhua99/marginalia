---
name: human-review
description: "Walk a human through a code change in marginalia (mrg)."
disable-model-invocation: true
---

# Human Review

Run every command from the repo root; sessions belong to the repo.

## Tool
`mrg` (`mrg <cmd> --help` for flags):
- `mrg new RANGE [--name NAME]` prints a session id. NAME: the change's purpose, at most 80 columns. RANGE is `A..END`; END is a commit, `HEAD`, `staged`, `unstaged` (working tree, tracked files only), or a full ref `refs/...`. Working changes: `HEAD..unstaged`. Write `HEAD` rather than its sha so fix commits join the same session. A pull / merge request N: fetch `+refs/pull/N/head:refs/pull/N/head` (GitLab: `refs/merge-requests/N/head`) and end the range at that ref, from its merge base with the target.
- `mrg diff RANGE [PATH...]` prints the diff with each line's old and new number, as `comment` takes them; read it in place of `git diff`.
- `mrg comment --session ID FILE` (`-` for stdin) posts a JSON array of comments. Each has `body` and, for what it is on:
  - `"reply_to": "<thread id>"` answers in that thread.
  - `"commit": REV`, a commit of the range.
  - `"commit": REV, "file": PATH`: a file in the diff of that commit (`staged` or `unstaged` for working changes); add `"lines": "N"` or `"N-M"` for lines of it, numbered as `mrg diff REV^..REV` prints them (`..REV` for a root commit; `HEAD..staged`, `staged..unstaged`). Add `"old": true` for lines the commit deletes, numbered at its parent; a file the commit has not is its parent's. A thread shows only with its commit.
  - None of them: the session.
- `mrg show --session ID` prints the session as JSON; `--only waiting` keeps the threads waiting on you. A thread's `location` is where its anchor points, e.g. `src/a.rs:3-5 @ 1a2b3c4`.
- `mrg delete --session ID THREAD...` deletes threads.
- `mrg wait --session ID` blocks until new messages wait on you or the review tab closes.
- `{baseDir}/scripts/review-tab ID` opens the session in a review tab and returns once it is open; outside herdr/tmux/rex it prints a command to relay to the human, and the tab is open once they say so.

Ask once if the scope is missing.
A range over 5 commits: split it along feature boundaries into consecutive sub-ranges of at most 5 commits, one session each, and run the workflow per session, one at a time.

## Workflow
Write for the human in the session only; after each `review-tab`, reply here in one line with the session id.

1. Read the scope with `mrg diff RANGE`, each commit with `mrg diff REV^..REV` (the numbers comments take), its commit messages with `git log`, and surrounding code.
   Act as the change's author walking a human through the implementation, rather than conducting a separate defect review.
   Done when you can explain the old and new behavior of each meaningful changed block.

2. Group hunks by concern and draft all comments into a temp comments file.
   Split each hunk into logical blocks of one or a few adjacent lines.
   Write one comment per block: its old behavior -> change -> new behavior, and why, form one point a reader takes in at a glance, in at most three short lines; explain intent and effects rather than paraphrasing syntax.
   When a comment outgrows three lines, anchor narrower blocks or cut detail, so each block's lines carry a single explanation thread.
   Give distinct changes within a function separate comments, anchored to the relevant lines.
   Summarize tests, codegen, and pure moves in one line per logical group; still name any behavior or test-expectation changes. For copied blocks, link the source in one line; explain any differences from the source and their behavioral effects separately.
   Cite code outside the diff (a caller, a definition, a copy source) as a link: a repo-relative `path:line` or `path:start-end` at the range end.
   Ground reasons in the implementation context; label inferred reasons as assumptions.
   Add a likely objection or toy before/after only when it clarifies a trade-off or a confusing change. Open a comment on a known problem with the label `Problem:`, written in the comments' language. Redact secrets.
   Done when every changed hunk is covered by block-level explanations or explicitly included in a brief-summary exception above.

3. Order the file, `mrg new RANGE --name NAME`, `mrg comment` it, then `review-tab ID`:
   - Session anchor first: the change's purpose, which concern to read first, and why.
   - Commit anchors: one per commit in the range, a line on what the commit does.
   - Lines anchors: the block-level explanations and brief summaries from step 2.
   - File anchors: only context not already covered by the session or lines comments.

4. Follow-up: once the tab is open, loop on `mrg wait --session ID`, with the longest timeout your shell allows; rerun it when cut off.
   - Resuming an interrupted review: answer `mrg show --session ID --only waiting` first, since `wait` skips threads it already handed you.
   - Threads printed: for each, answer or fix, then reply in it with `reply_to`; then `mrg wait` again.
   - After fixing, `delete` your notes (threads with no `user` message) that the fix made wrong.
   - Tab closed: without fix commits, the review ends. With them, read the new delta with `mrg diff BASE..END` (BASE is the `base` sha of `mrg show`; a relative base like `HEAD~2` moves with fix commits), post comments on it, and `review-tab` the same ID.

## Gotchas
- A rewritten range (amend, rebase) → `mrg resume`, `comment` and `show` fail; `mrg new` a new session. Fix with new commits to keep the session. A request opened from the mrg picker follows a force-push instead, dropping threads on the commits it rewrote.

---
name: revu
description: Use when the user mentions revu, says they reviewed your changes or left review feedback, or asks you to stage, keep, drop or revert specific hunks of your changes or of the whole branch. Covers reading and closing the review (`revu feedback`) and staging or reverting hunks by id (`revu list/show/accept/reject`).
---

## Code review with revu

This repository uses **revu**: a person reviews your changes hunk by hunk in a
terminal UI and leaves feedback for you. Everything below is plain shell; add
`--json` to any command for machine-readable output.

### Act on review feedback

When the user says they reviewed your changes (or asks you to check the review):

1. Run `revu feedback`. It prints the open review as markdown, starting with
   its id (`> Review <id> ...`).
   - Exit code 3 means there is no open review. Tell the user; do not guess.
   - If it starts with **Stale review**, files changed after it was written:
     re-read the code before trusting line numbers. A **Changed since this
     review** line names exactly which reviewed files changed.
   - A **Not applied** section lists files that changed while the person was
     reviewing: their decisions were not applied, so ask before acting on them.
2. The person's decisions are already applied:
   - accepted hunks are **staged**: leave them unless a comment asks for a change;
   - rejected hunks were **reverted**: do not reapply them as they were;
   - hunks **to improve** were left in place, unstaged: edit that code as the
     reviewer's note asks, rather than rewriting it from scratch.
   - In a **branch review** (the review says so), accepted hunks were left as
     they are and the reverts of rejected hunks are **staged**: keep them.
3. Address every item: the overall note, each rejected change (follow the
   reviewer's notes), each change to improve, and each comment on kept changes. Items are numbered;
   after each one, tell the person what you did with
   `revu reply <number> "what you changed, or why not"`. They read the
   answers in the reviewer. A rejected change marked **(some lines)** had only
   the lines shown as changes in its diff reverted; the rest was kept.
4. Leave your new edits **unstaged**, so the person reviews exactly them next.
5. Run `revu feedback --done <id>` with the id from step 1 to close the review,
   then summarize what you did per item and suggest the person runs `revu` again.
   Exit code 4 means a newer review was written while you worked: read it with
   `revu feedback` and address it too.

### Stage or revert hunks yourself

Only when the user asks you to (for example "keep the validation, drop the logging"):

```sh
revu list                 # every unstaged hunk: <id>  <file>  <@@ header>  +added -removed
revu show <id>...         # the diff of those hunks
revu accept <id>...       # stage them          (also: --file PATH, --all)
revu reject <id>...       # revert them         (also: --file PATH, --all)
revu annotate <id> "why"  # explain a hunk to the reviewer ("" removes the note)
```

- Before asking for a review, annotate the hunks whose reason is not obvious
  from the code (a workaround, a choice between options, a behaviour change).
  One sentence each; the note shows above the hunk until its lines change.

- Ids are 8 hex characters; a unique prefix of 4+ works. They stay valid while
  the hunk's own lines are unchanged, even after other hunks are accepted or
  rejected. Use the same `-U` value for `list` and `accept`/`reject`.
- `reject` is destructive for that hunk, but revu saves the full original diff
  to `.revu/backup-<time>.patch` and moves rejected new files to `.revu/trash/`.
  `revu undo` puts back the files of the last accept, reject or write (only
  when the user asks).
- Exit codes: 0 ok, 1 error, 2 unknown or ambiguous id, 3 no open review,
  4 `feedback --done` refused (the open review is not the one you read).

### Branch reviews

Add `--base <ref>` to any command to work on the whole branch since it split
from `<ref>` (commits, staged and unstaged changes, new files), for example
`revu list --base main`. With `--base`, `accept` changes nothing (it only
approves) and `reject` reverts the hunk in the working tree and the index, so
the revert is staged as a new change to commit. If the same lines also have
uncommitted edits, the revert stays in the working tree only: revu prints a
warning (and lists the file under `unstaged` in `--json`), so stage it with
`git add -p` before committing.

### Check state and earlier reviews

`revu status` (or `revu status --json`) shows how many unstaged hunks exist
and whether a review is `none`, `open`, `stale` or `done`.

`revu history` lists every review (open, stale, replaced, done) and which of
its files changed since. `revu feedback --id <id>` prints an earlier review;
`revu feedback --reopen <id>` makes it the open review again, only when the
user asks. `--since-review` on any command limits it to what changed since the
last review was written.

`revu export --format json` prints a review (`--id <id>` for an earlier one)
as a JSON document with a `schema_version`; `revu export --schema` prints its
JSON Schema. `revu export --format html -o review.html` saves it as one page
the user can share. Neither changes the review.

Files matched by `ignore` in `.revu.toml` never show up and are never
changed; `--no-ignore` shows them.

Never run plain `revu` without a subcommand: it opens the interactive UI, which is for the person.

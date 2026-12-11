---
description: Act on the code review you wrote in revu
argument-hint: "[extra instructions]"
allowed-tools: Read, Edit, Write, Glob, Grep, Bash(revu feedback:*), Bash(revu reply:*), Bash(revu status:*), Bash(revu list:*), Bash(revu show:*), Bash(git diff:*), Bash(git status:*)
---

The user reviewed your changes in **revu**, a terminal diff reviewer, and left feedback for you.

1. Run `revu feedback`. Note the review id on its first line.
   - Exit code 3 means there is no open review: tell the user to run `revu` in their terminal
     and press `w`, then stop.
   - If the output starts with **Stale review**, files changed after the review was written;
     re-read the code before trusting line numbers. **Changed since this review** names the files.
   - A **Not applied** section lists files that changed while the user was reviewing: their
     decisions were not applied. Ask the user before acting on those.
2. Their decisions are already applied:
   - Accepted hunks are **staged**. Leave them alone unless a comment asks for a change.
   - Rejected hunks were **reverted**. Do not reapply them as they were.
   - If the review says it is a **branch review**, accepted hunks were left as they are and the
     reverts of rejected hunks are **staged**: keep them staged, and commit them only if the user
     asks.
3. Address every item, in order: the overall note, each rejected change (follow the reviewer's
   notes, or drop the change if they gave no reason and it is not needed), and each comment on
   kept changes. Read the surrounding code before editing. After each item, answer it with
   `revu reply <number> "what you did"`: the user reads these in the reviewer.
4. Leave your new edits **unstaged**, so the user can review exactly them with `revu` again.
5. Run `revu feedback --done <id>` with that id to close the review. Exit code 4 means the user
   wrote a newer review meanwhile: run `revu feedback` again and address it as well.
6. Reply with a short checklist: each feedback item → what you changed, and anything you could
   not do and why. End with: "Run `revu` to review these changes."

Extra instructions from the user (may be empty): $ARGUMENTS

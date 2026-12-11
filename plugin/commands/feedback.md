---
description: Act on the code review you wrote in revu (.revu/feedback.md)
argument-hint: "[extra instructions]"
allowed-tools: Read, Edit, Write, Glob, Grep, Bash(git rev-parse:*), Bash(git diff:*), Bash(git status:*), Bash(mv .revu/feedback.md:*)
---

The user reviewed your changes in **revu**, a terminal diff reviewer, and left feedback for you.

1. Run `git rev-parse --show-toplevel` and read `.revu/feedback.md` at that root.
   If it does not exist, tell the user to run `revu` in their terminal first, and stop.
2. Their decisions are already applied:
   - Accepted hunks are **staged**. Leave them alone unless a comment asks for a change.
   - Rejected hunks were **reverted** in the working tree. Do not reapply them as they were.
3. Address every item, in order:
   - the **Overall note**, if present;
   - each **Rejected change**: follow the reviewer's notes (implement their alternative, or
     drop the change if they gave no reason and it is not needed);
   - each **Comment on kept changes**.
   Read the surrounding code before editing; line numbers in the file refer to the current
   working tree for kept changes and to the pre-change file for rejected ones.
4. Leave your new edits **unstaged**, so the user can review exactly them with `revu` again.
5. When done, run `mv .revu/feedback.md .revu/feedback.done.md` (from the repo root) so the
   same feedback is not applied twice.
6. Reply with a short checklist: each feedback item → what you changed, and anything you
   could not do and why. End with: "Run `revu` to review these changes."

Extra instructions from the user (may be empty): $ARGUMENTS

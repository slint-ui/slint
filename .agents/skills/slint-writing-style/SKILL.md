---
name: slint-writing-style
description: Check comments, doc comments, diagnostics, Markdown and commit messages against the Slint writing style guide. Use when writing or reviewing any prose, such as before committing, while reviewing a diff or PR, or whenever a change adds or edits a comment.
---

# Instructions

Check written text against the repository's writing style guide.
That covers code comments, doc comments, compiler diagnostics, Markdown,
documentation pages, commit messages, and pull request descriptions.

This is a prose pass, not a correctness review.
Pair it with a real code review.

## 1. Read the Guide

The guide, `docs/internal/writing-style-guide.md`, is the source of truth.
Read it in full before judging anything, and quote it when reporting.
Never work from memory.

Apply the project's `AGENTS.md` too where it adds rules the guide doesn't cover.

## 2. Pick the Scope

- Uncommitted work, including text you've just written: `git diff` and `git diff --cached`.
- Reviewing a branch or PR: the diff against its merge base.

Only lines the diff adds or changes are in scope, as the guide's introduction says.

## 3. Apply the Matching Sections

Apply the sections the guide's introduction maps to each kind of text.

Code Comments rules 4, 6, and 7 carry most of the weight in code review,
so check them on every added comment.

The answer to a rule 6 question often sits a function away.
Grep for the names and fields a comment mentions before concluding it carries something new.
When rule 6 is in question, deletion is the default and keeping needs the argument.

## 4. Sort the Findings

Split the findings into clear violations and close calls.

- Clear: the rule plainly applies, and the fix is obvious.
  A code-level fix, such as renaming an identifier or adding a constant, can be clear too.
- Close: two readings are genuinely defensible,
  or the rewrite would change what the text claims.

A rule 6 call isn't close just because the comment is true.
Deletion isn't the "strict" reading of the rule; it's the plain one.

## 5. Resolve or Report

For uncommitted changes, apply the clear fixes directly, without asking first.
Then list what changed as file:line, the rule by section and number, and the fix,
so the user can check it in `git diff`.

For a branch or PR, apply nothing; report every finding instead.

Present each close call as file:line, the text, the rule in question,
both readings, and the rewrite each one implies.
Let the user decide; don't pick silently.
If there are none, say so in one line.

## 6. Verify

If edits touched code, run the build and tests that `AGENTS.md` prescribes.
Confirm they pass before handing the change back.

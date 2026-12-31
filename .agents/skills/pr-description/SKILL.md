---
name: pr-description
description: Use when creating a pull request or drafting or updating its description. With the user's consent, summarize consequential human and agent decisions from the development session.
---

# Pull Request Description

Draft a concise PR description that helps reviewers understand the change and the decisions behind it.
Follow `docs/internal/writing-style-guide.md`, `scripts/commit-template.txt`, and the PR template.
The description may become a squash commit message, so make it useful to future readers too.

## Ask for Consent

The development session can hold private details, so don't use it without permission.

- Before gathering evidence, ask the user for explicit consent to summarize the session's decisions in the description.
- Save the answer to memory, so later descriptions follow it without asking again.
- If the user declines, don't ask again.
  Write the description from the diff and PR context only, without the **Discussed with the author** and **Agent decisions** sections.

## Gather Evidence

- Review the current session, including user instructions, corrections, questions, and decisions, as far as they are available.
  Check the final diff and relevant PR context to identify which decisions still apply.
- Distinguish a user's stated requirement or explicit choice from an agent's proposal that the user explicitly accepted.
  Neither a request for a result nor silence about implementation details implies approval of every implementation choice.
- Identify consequential choices the agent made without a recorded user decision.
  A choice can be deliberate without having been discussed with the user.
- For each consequential decision, look back for alternatives discussed before the final choice, including in proposals and earlier turns.
  Capture the alternative and the stated reason it was rejected or not pursued.
  Distinguish a user's choice from an agent's recommendation that the user accepted.
  Don't infer motives, agreement, alternatives, or human review from the code or commit history.
- If the available session is incomplete, say so briefly and describe attribution as unconfirmed rather than claiming that a decision wasn't discussed.
  Ask the user only if a missing decision matters to the description and can't be established from available evidence.

## Write the Description

Lead with the problem and resulting behavior, following the repository's commit-message structure.
Use the following structure under `== Implementation Notes ==`:

```markdown
**Discussed with the author**

- Consequential requirements, choices, and accepted trade-offs.

**Agent decisions**

- Consequential choices made without a recorded user decision, and their rationale when known.

**Validation**

- Relevant checks and their results or limitations.
```

Use each bold header on its own line, followed by bullet points.
Omit sections with no useful content.

For consequential alternatives discussed in the session, name the alternative and explain why the chosen approach was preferred.
Include this context with the decision, even when the alternative isn't visible in the final diff.
If the reason wasn't recorded, say so rather than inventing one.
Group related decisions, omit routine implementation details and alternatives that don't help explain the final change, and avoid repeating the diff.
Prioritize decisions a reviewer might reasonably question or mistake for a user's explicit choice.
Don't fill the sections with boilerplate.
Include issue references and trailers when appropriate.
Preserve required PR-template content and existing material that remains accurate when updating a description.

Present the draft to the user for review.
Don't include private session details, quotations, or links unless they are necessary and the user has authorized sharing them.

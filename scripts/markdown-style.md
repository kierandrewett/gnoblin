# Gnoblin Markdown rules

These rules cover Gnoblin documentation, the API reference, examples and screenshots. `scripts/markdown-style.py` sends
each level-two section below to Jev as one rule, so each section stands alone. Keep editorial rules here, not in code.

## Make the page easy to scan

- Give each paragraph one main idea. Start a new paragraph when the subject, explanation or reader action changes.
- Several settings, options, caveats or steps chained into one paragraph belong in paragraphs, a list or a table.
- Line wrapping in the source does not make a paragraph break. Put a blank line between paragraphs.
- Use headings for concepts and tasks, bullets for independent items, numbered lists for ordered steps, and tables to
  compare settings or values. Do not add structure to a short, simple fact.
- Do not bury a long list of events, enum values, options or actions in a sentence. Use bullets or a table, grouped by
  purpose when that helps the reader choose.
- Use inline code for identifiers, setting names, keys, commands and literal values. Use fenced code blocks for runnable
  examples and multi-line configuration.
- Write link text that says what the link opens.
- Give each page one job. Open with the task or answer, then go from a small working example to the details.
- Keep each section on one decision or step under a short, task-based heading. Split it when it answers a second
  question.
- Put explanation next to the example it explains, not in a separate block.
- Use tables for compact comparisons whose cells are short values or phrases. Keep every table cell at or below 24 prose
  words. If cells become sentences, use grouped bullets, or split the table by topic.
- Do not explain a table's rows again in prose. Prose after a table adds interactions, limits, discovery steps or
  choices that the table does not state. Keep each definition in one place.

## Explain settings and accepted values

This section applies to user documentation: `docs/`, the documentation site and README files. Maintainer files
(`AGENTS.md`, `ARCHITECTURE.md`, `CONTRIBUTING.md`, crate notes) are exempt.

- For each documented option, state its type, accepted values, default and effect. Say when a change takes effect:
  at once, on reload or at the next login.
- Define each API term whose meaning or values are not clear from its name. Say what it controls and what the reader can
  put there.
- Separate closed choices from user-defined values. List every enum value and say what each does and when it applies.
  For an open value, give the format, the constraints and how to find a valid value on the reader's system (application
  IDs, window titles, keyboard layouts, protocol globals).
- Give each setting or field its own table row or list item. A compact table (`Field`, `Accepted values`, `Default`,
  `Meaning`) with a short example that uses several values together works well.
- Say when a platform, version or session type changes or disables an option.
- When an external specification defines the values, explain which part the option uses and link to the exact section.
- Never guess accepted values or defaults. Check the code or an authoritative source, and say plainly what you could
  not confirm.

## Keep API reference current and complete

This section applies to user documentation: `docs/`, the documentation site and README files. Maintainer files
(`AGENTS.md`, `ARCHITECTURE.md`, `CONTRIBUTING.md`, crate notes) are exempt.

- Document the current public API with complete examples. Show where code or configuration goes and when it takes
  effect.
- For an API with several fields or modes, document the required and optional fields, accepted values, defaults and a
  realistic example.
- Describe only the current API. Remove deprecated, legacy, old-syntax and migration text.
- Check names and behaviour against the current source. Similar names do not mean similar behaviour.

## Make examples useful

This section applies to user documentation: `docs/`, the documentation site and README files. Maintainer files
(`AGENTS.md`, `ARCHITECTURE.md`, `CONTRIBUTING.md`, crate notes) are exempt.

- Give an example for each feature that helps the reader complete a task: configuration, plugins and session
  services.
- Keep examples runnable, or label pseudocode clearly. Name the prerequisites, where the code goes and what runs it.
- Prefer a small, complete example to a fragment that omits required context. Explain only what the reader needs to
  adapt it.
- Give code examples short comments written for a person.
- Make every claim match the example and the current code. Never invent API names, behaviour, output or screenshots.

## Use screenshots to show the real result

This section applies to user documentation: `docs/`, the documentation site and README files. Maintainer files
(`AGENTS.md`, `ARCHITECTURE.md`, `CONTRIBUTING.md`, crate notes) are exempt.

- When a configuration example has a visible result, show it running in Gnoblin or in the application it configures.
- Capture the real interface. Never make a fake UI, test report or terminal screen to stand in for a feature.
- Do not use terminal text in place of prose or to narrate another screenshot. Explain the steps in the page.
- A caption may give context the image cannot show. It does not repeat visible labels.
- Keep useful screenshots when you edit a page. Replace one only with an image that is accurate, clearer and real.

## Write for the person who uses Gnoblin

This section applies to user documentation: `docs/`, the documentation site and README files. Maintainer files
(`AGENTS.md`, `ARCHITECTURE.md`, `CONTRIBUTING.md`, crate notes) are exempt.

Documentation pages are for people who install, configure and use Gnoblin. `scripts/markdown-style.py lint` checks the
rules in this section that a pattern can find, and the review checks the rest.

- **Say only what the reader must do or know.** Remove build internals, CI and signing detail, maintainer notes, test
  results and notes on how a page came to be. Maintainer material goes in a source comment or `ARCHITECTURE.md`.
- **Never mention GNOME Shell, GJS or GNOME extensions.** Gnoblin is not based on GNOME Shell. Do not say what Gnoblin
  does not ship, replace or require from it.
- **Do not compare Gnoblin with GNOME or describe how they coexist.** Do not write that Gnoblin installs next to GNOME,
  that a GNOME session stays available, or that the reader should keep another session. Notes about GNOME applications
  and libraries go in a collapsed `::: details` block. Names the reader must type or install, such as
  `org.gnome.desktop.session`, are fine.
- **Write nothing that can go out of date.** No version numbers, release or codename lists, dates, architecture lists,
  counts, or words such as "currently", "not yet", "newest" and "no longer". Do not list the systems or releases
  Gnoblin supports.

    Link to the page or file that holds the fact instead: platform support, the releases page, or the file in the source
    tree. Distribution names, commands, file paths, package names and the signing key fingerprint are fine. An API
    reference page may mark the API version that added a feature, such as "API 1.29+".

- **Keep install pages to the steps.** An install page has the steps to install, update and remove, and a link to
  troubleshooting. It has no troubleshooting sections of its own.
- **Follow the normal process.** Install pages use the steps each distribution documents for its package manager. Read
  release names and architectures from the system with `$(...)` instead of writing them.
- **Send readers to the maintained source.** For a tool, library or package manager, link to its own documentation in a
  short "More information" list. Prefer an exact page to a project homepage.
- **Keep one source of truth.** If a fact is on another page, link to it. Do not copy it.

## Keep prose direct and accurate

- Lead with the action or answer. Use short, specific sentences and plain words.
- Remove repetition, throat-clearing, generic introductions, conclusions that restate the page, marketing and filler.
- Make claims match the evidence. Do not make prose sound more certain than the work behind it.
- Do not write prose blobs of many inline-code terms joined by commas or semicolons. Turn independent facts into
  headings, lists or tables.
- Do not describe what a screenshot plainly shows, and do not talk down to the reader.
- Keep the technical meaning when you edit. Do not drop examples or change API behaviour to shorten prose.
- Keep comparisons with other projects factual and respectful.
- A paragraph stays at or below 60 prose words.
- The Markdown validator checks the counts exactly. It fails on a paragraph over 60 prose words, on a paragraph of 30
  or more prose words with six or more distinct inline-code terms, and on a table cell over 24 prose words. Do not flag
  a paragraph or cell that the validator accepts as too long or too dense; the review judges structure and wording, not
  word counts.

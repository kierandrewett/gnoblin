# Product

## Register

product

## Users

- Plugin authors who write Gnoblin plugins in Rust. They read a page with an editor open, copy an example, change it and
  run it. They return to the API reference many times a day.
- People who use Gnoblin as their desktop session. They follow the install page for their distribution, then look up
  one setting or one troubleshooting step at a time.

Both groups arrive with a specific question. The site succeeds when they find the answer and leave to act on it, in as
few steps as possible.

## Product Purpose

gnoblin.org documents how to install, configure and use Gnoblin, write plugins for it, and use its public APIs. Every
page helps a reader through a supported interface. Internal design notes, test plans and release evidence stay off the
site.

Success: a new reader gets from the home page to a running desktop without a dead end; a returning reader finds an API
member by search or the sidebar in seconds; no page scrolls sideways on a phone.

## Brand Personality

Plain, exact, quiet. An experienced engineer who explains a thing once, correctly, and gets out of the way. Confidence
comes from accurate, complete, runnable examples, not from decoration or claims.

## Anti-references

- Marketing-style documentation: hero panels on content pages, slogans, feature-card grids, gradients.
- Decoration in place of content: ornamental callouts, oversized labels, staged terminal screenshots, captions that
  repeat the image.
- Layouts that hide content: tables or code that scroll the whole page sideways, navigation that works only on desktop.
- Gratuitous comparison with other projects.

## Design Principles

- Answer first: the task or the fact leads the page, and context follows only as far as the reader needs it.
- Navigation is content: the sidebar, page order, titles and URLs agree, and every page links to the next step.
- Show the real product: examples are complete and checked, and screenshots show real Gnoblin states.
- Nothing breaks on a small screen: wide tables and code scroll inside their own box.
- Little prose, one reference: the written pages are install steps and guides. Every class, member, event, record and
  error is in the one API reference generated from the schema.
- Public entries only: examples use `gnoblin` and `gnoblin::stdlib`, never generated or internal modules.

## Accessibility & Inclusion

WCAG 2.2 AA: text contrast at least 4.5:1 (3:1 for large text), visible focus on every control, full keyboard navigation
including tabs, search and the mobile menu, respect for `prefers-reduced-motion` and `prefers-color-scheme`, and no
meaning carried by colour alone.

# Architecture

## The three rules

1. **Redaction and trust happen once, at ingest.** A transport produces a
   recording in Chrome's own shape (frame tree, every frame's accessibility
   tree, a few DOM facts). `si_page::ingest` is the only code that turns a
   recording into a `PageSnapshot`, and it removes credential values,
   URL passwords and secret-shaped tokens, tags every node with its frame's
   trust class, and folds layout away. Nothing downstream can leak what it
   never receives.
2. **The gate decides, not the model.** A verb is classified against the
   page it would act on (`si_browser::verb::classify`), checked against
   the host policy, then against the gate in a fixed order: latched,
   blocked, allowed, granted, needs-grant. The order is tested because the
   order is the security property.
3. **Every transport gives the same snapshot.** `PageSource` is
   implemented by a live Chrome, a recording, a replay over recordings and
   a mock browser; the tests build the same room from each and compare.

## The room

A `Room` is built from a snapshot, a goal and the navigation history under
a `RoomBudget`. Exits are scored `2 × lexical(goal, name + URL) + region
prior − visited penalty`, rounded, then labelled `+1` / `0` / `-1`. Region
priors: main content 0.6, navigation 0.2, header and sidebar 0, footer
−0.4, third-party frames −1. A link the agent has already followed loses
1.0. Ids follow document order so they do not move when the goal changes.

Text runs are folded into their nearest kept ancestor; a run's layout box
is not folded again. Chrome names a form by concatenating its labels, so
a form with two or more fields is shown as `(N fields)`. Alerts are shown
as `!` lines once.

Progressive disclosure: `look <id>` expands an exit (full target, the
surrounding text), a form (every field and option) or a field;
`read <offset>` pages through the main text; `look exits` lists every exit.

## The decider cascade

`CascadeDecider` answers with an approved macro whose start URL matches,
otherwise it defers: `HeuristicDecider` (follow the best `+1` exit that
is not the current document, else `done`) or `HttpDecider` (an
OpenAI-compatible chat endpoint; the system prompt is
`si_browser::decider::CONTRACT`). The model's answer is scanned line by
line for the first verb or `need <class> <why>`.

## What is deliberately absent

- No verb runs JavaScript. Actions are click, fill, select, press, scroll,
  history.
- The MCP server has no grant and no abort tool.
- `file:` is not an allowed scheme unless the session starts on a local
  file.
- `ws://` only, loopback only, for the DevTools endpoint; `http://` only
  for the model endpoint.

## Seams for what comes next

- **The shared-memory arena (H3).** A third `PageSource` that reads a
  `#[repr(C, align(64))]` arena written by a Chromium hook. The contract
  is the recording format: whatever writes frames, trees and DOM facts in
  that shape gets redaction and rooms for free. Write it after a
  model-driven run shows what the room actually needs.
- **In-process hooks.** Each is a numbered patch with a contract file
  (`thor/patches/`), flag-gated, shadow mode first. H1 (the scheduler
  governor) can be shadowed without any patch by freezing tabs from the
  runtime.
- **Telemetry.** `RoomStats` and `bench` already give tokens per page; a
  model tokenizer would turn the estimate into a measurement.

## Deviations from the original architecture

- H2 (snapping layout constraints to a lattice) is not planned: Blink
  already lays out in fixed point at 1/64 pixel, and reusing a result laid
  out for another width changes layout.
- H4 (a bitboard in the pre-paint walk) largely repeats early-outs the
  walk already has; it needs a measurement first.
- The federated patch exchange is deferred until there is a benchmark
  suite with fixed seeds and a second Thor to reproduce it.

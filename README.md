# si-chromium

An agent browser that a small local model can afford to drive, and that an
operator can trust: every page becomes a few hundred tokens, and every
action that could change the world needs a grant.

It runs against stock Chrome today, over the DevTools Protocol, on any
machine. On a Jetson Thor it is meant to run against a Chromium built for
the device (`thor/`); the build kit is written but has not been run on the
hardware yet.

```
page  ──ingest──▶  snapshot         ──project──▶  room            ──decide──▶  verb
       redact        trust-tagged                 exits ranked                  gate
       classify      compacted                    against the goal              audit
```

## Why

An accessibility tree of an ordinary page is tens of kilobytes of JSON; a
competent agent framework still sends thousands of tokens per step. Here a
page becomes a *room*: a title, the exits ranked against what the agent is
trying to do, the forms and controls, the main text within a budget, and a
note when the agent is going in circles. The rest is one `look` away.

Measured on the six recorded pages in `fixtures/raw` (`si-browser bench`):

| | raw recordings | rooms |
|---|---|---|
| bytes | 272,784 | 4,714 characters |
| nodes | 286 raw | 104 kept |

The sign-in page: 107 accessibility nodes, 46 KB of tree JSON, become a
room of 1,229 characters, about 300 tokens by the `chars / 4` estimate.
The estimate is labelled as one: measure with your model's tokenizer
before quoting a ratio.

## Safety model

- **Reads are free.** `look`, `read`.
- **Navigation is free within the host policy.** Blocked hosts, an
  allow-list, and a scheme list that does not include `file:` unless the
  session was opened on a local file.
- **Typing into an ordinary field is free.**
- **These need a grant an operator gives:** typing into a credential field,
  submitting a form, pressing Enter in a form, clicking a control whose
  name says it changes something ("Delete", "Buy", "Send"), acting inside
  a third-party frame, following a download link.
- **`abort` latches the gate** and drops every grant until an operator
  clears it. Reads keep working.
- **Every attempt is sealed into a SHA-256 chain.** Credential values and
  URL passwords never enter it. `si-browser conformance` checks that an
  edited record fails verification.
- **The page is untrusted.** Chrome reports a password box exactly like a
  username box, so credentials are found by joining the accessibility tree
  against the DOM (`type=password`, `autocomplete`, the field name, the
  label). Every node carries its frame's trust class; controls inside
  cross-origin or sandboxed frames are not reachable from the room at all,
  and links into them rank last.

The model can be talked into anything by a page. That is why the gate, not
the model, decides what is allowed.

## Install

```sh
cargo build --release            # builds si-page, si-cdp, si-browser, and si-cli
export SI_CHROME=/path/to/chrome # any Chrome or Chromium, 159 or later recommended
```

Without `SI_CHROME` everything runs on recordings: the tests that need a
browser report a skip and the rest still pass.

## Use

```sh
# a page as a room
si-browser room --goal "reset my password" --url https://example.org/login

# let a decider drive: the heuristic needs no model
si-browser run --goal "show the products" --url https://example.org/ --json

# a local model behind an OpenAI-compatible endpoint (llama.cpp, ollama, vLLM)
si-browser run --goal "find the docs" --url https://example.org/ \
  --decider http://127.0.0.1:8080 --model local

# record a trace once, replay it without a model, approve its gated steps
si-browser macro record signin macros/signin.json --url https://example.org/login \
  --step 'fill i2 hunter2' --step 'click b1'
si-browser macro approve macros/signin.json --approvals approvals.json
si-browser macro run macros/signin.json --approvals approvals.json --arg email=ada@example.org

# an agent harness: MCP over stdio, with the grant decided at launch
si-browser mcp --url https://example.org/ --allow commit
```

The MCP server has five tools (`browser_room`, `browser_act`,
`browser_read`, `browser_run`, `browser_status`) and no grant tool. The
wire server (`si-browser serve`) also has the operator verbs. See
[docs/AGENT-GUIDE.md](docs/AGENT-GUIDE.md).

## Layout

| crate | what |
|---|---|
| `si-page` | snapshots (redacted, trust-tagged, compacted), rooms, navigation history, URL handling |
| `si-cdp` | Chrome over the DevTools Protocol: a from-scratch WebSocket client, page recording, input, a mock browser, replay |
| `si-browser` | the session: verbs, the gate, the audit chain, macros, deciders |
| `si-cli` | `si-browser`: room, record, run, macro, bench, serve, mcp, conformance |
| `thor/` | the Thor build kit: fetch, build, launch, sandbox profile, patch queue, benchmark |

## Development

```sh
cargo test                                   # live ones skip without SI_CHROME
SI_CHROME=/path/to/chrome cargo test         # everything, against a real browser
cargo run -p si-cli -- bench --recordings fixtures/raw
cargo run -p si-cli -- conformance           # the self-checks, as a command
cargo run -p si-cdp --example record -- fixtures/raw fixtures/pages/signin.html https://example.org/
```

Recordings in `fixtures/raw/` were made with Chrome for Testing
159.0.8154.112 (DevTools Protocol 1.3); `protocol/browser_protocol.json` is
that browser's protocol definition, SHA-256
`5df78bd46b23acfc0ca9fb56c6d5a36ed5be6a89d0f6fe8bc0fca5de2b3ba4dc`.

The design notes are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); what
is left to do on the Thor, in order, is in
[docs/THOR-HANDOFF.md](docs/THOR-HANDOFF.md).

## Status

Working and tested: recording, redaction, trust classification, rooms,
the gate, the audit chain, macros, the heuristic and HTTP deciders, the
CLI, both servers. On this Thor, stock Chromium 156 launched headless
after an AppArmor userns profile, and the live protocol tests passed.
Not done: a model-driven end-to-end run on real sites, the Thor Chromium
rebuild, any in-process Chromium hook, and the shared-memory arena. See
the handoff.

License: Apache-2.0.

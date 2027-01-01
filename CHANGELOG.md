# Changelog

## 0.1.0 (2027-01-01)

First build. Against stock Chrome over the DevTools Protocol.

- `si-page`: redacted, trust-tagged, compacted page snapshots; rooms ranked
  against a goal and the navigation history; loop detection.
- `si-cdp`: a from-scratch WebSocket client; page recording (frames, every
  frame's accessibility tree, DOM facts with sandboxed iframes mapped by
  document order); click, fill, select, press, scroll, history; a mock
  browser and a replay transport for tests without Chrome.
- `si-browser`: the session; verb grammar; capability gate with grants,
  host policy and abort latch; SHA-256 audit chain; macros with anchors,
  slots and approval; heuristic and HTTP deciders behind a cascade.
- `si-cli`: `room`, `record`, `run`, `macro`, `bench`, `serve`, `mcp`,
  `conformance`.
- `thor/`: the Thor build kit. The Chromium rebuild is unverified on
  hardware. Stock Chromium 156 on Thor was launched after an AppArmor
  userns profile.
- Frame sandbox flags follow the iframe URL. A missing sandboxed frame
  no longer marks the next frame sandboxed.
- A failed browser launch includes the browser stderr tail.
- `thor/fetch.sh` stops when the pinned tag is missing.

# Security

The threat model: the agent is honest but gullible; the page is hostile;
the model may be small.

- **Untrusted input.** Everything a page supplies (names, values, URLs,
  text) is data. It is sanitized, capped and quoted, and never parsed as a
  verb.
- **Credentials.** Found by joining the accessibility tree against DOM
  facts; values removed at ingest; typing into one needs a grant; values
  never reach the audit chain.
- **Navigation.** Host block list, optional allow-list, scheme list; URL
  passwords and sensitive query values redacted; `file:` only for sessions
  that start on a local file.
- **Frames.** Every node carries its frame's trust. Controls in
  cross-origin or sandboxed frames are not reachable; links into them rank
  last and are host-checked.
- **Commits.** Form submission, Enter in a form, controls named for
  destructive actions, anything in a third-party frame, downloads: gated.
- **Audit.** SHA-256 chain over every attempt; `verify` detects edits,
  removals and reordering.
- **Endpoints.** DevTools over `ws://` on loopback only; the model endpoint
  over `http://` only (keep it local).
- **Sandbox.** The browser keeps its sandbox. On Ubuntu 24.04 a missing
  userns profile makes Chromium exit; install the AppArmor profile rather
  than passing `--no-sandbox`.
- **Frames.** Sandbox flags follow the iframe URL. A sandboxed frame that
  the browser omitted from the frame tree is not used to retag the next
  frame.
- **Limits.** Step limit per session; grants expire; messages over 256 MiB
  are refused; text is capped at ingest.

Report a vulnerability by opening a private security advisory on the
repository. Please do not open a public issue with a working bypass.

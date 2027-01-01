# Thor handoff

The Rust crates were first built against Chrome for Testing 159. The
Thor rebuild in `thor/` has still not been run. Stock Chromium on this
Thor was measured on 2026-12-31; those facts are in the section below.
Each rebuild script still carries a `T-n` tag. Work in this order.

## 1. Toolchain and disk (hour 1)

- Rust stable (`rustup`), `git`, `python3`. About 10 GB for the Rust build.
- Chromium: 35 GB with history (17 GB with `--no-history`), plus 30–60 GB
  for `headless_shell` or 80–120 GB for `chrome`. 200 GB is enough for
  `headless_shell` and tight for `chrome`; use NVMe.
- Record the real build time in `thor/TIMES.md`. That number decides how
  often the overnight loop can run.

## 2. Build and verify (hours 1–5)

```sh
thor/fetch.sh thor/out --no-history
thor/build.sh thor/out --target headless_shell
thor/verify.sh thor/out
```

`verify.sh` runs the live protocol tests against the built browser and
compares a recording of `fixtures/pages/signin.html` with the one made
here. If the node count differs, the accessibility tree changed between
Chrome 159 and the pin: re-record (`si-browser record`) and re-run.

Likely problems, in order of likelihood: the sandbox (install
`thor/apparmor/si-chromium`; do not use `--no-sandbox`), GPU compositing
(`thor/launch.sh` passes ANGLE/GL flags; try `--use-gl=egl` or
`--disable-gpu` to isolate), and missing system libraries (`ldd` on the
binary).

## 3. A model-driven run on real sites (day 2)

No model ran here. Point a local server at the HTTP decider:

```sh
llama-server -m model.gguf --port 8080   # or ollama serve, vllm
si-browser run --goal "find the pricing page and report the three tiers" \
  --url https://example.org/ --decider http://127.0.0.1:8080 --model local \
  --json --audit run.jsonl
```

Measure, then decide: tokens per step with a real tokenizer
(`RoomStats::est_tokens` is `chars / 4`), task completion on a fixed list
of sites, and where the small model fails. The room's fields should follow
what that run shows, not what this document guessed.

## 4. The corpus and the benchmark (day 2–3)

```sh
si-browser record fixtures/raw https://github.com/<you> https://docs.rs/ ...
thor/bench.sh thor/out --recordings fixtures/raw
```

Keep the recordings in the repository: they are the fixtures every later
change is checked against.

## 5. Then, in this order

1. The shared-memory arena as a third `PageSource`, with the recording
   format as its contract; then the H3 hook that writes it, as a numbered
   patch with a contract file, flag-gated, shadow mode first.
2. Tab freezing from the runtime as the shadow of H1; measure whether an
   LLM burst slows the browser or the other way round before patching the
   scheduler.
3. Hardware video decode: research; NVIDIA exposes the decoder through
   V4L2 and Chromium's stateless decoder may not accept Jetson's formats.
4. The overnight loop: `thor/patches/apply.sh` already runs with an empty
   queue; add the build and the benchmark to it once TIMES.md has numbers.

## Measured on this Thor, 2026-12-31

- Distro Chromium is `156.0.8078.159` at `/usr/lib/chromium/chromium`.
- `kernel.apparmor_restrict_unprivileged_userns` is 1. The package ships
  no setuid `chrome-sandbox`. Headless launch exits with `No usable
  sandbox` until an AppArmor profile grants `userns` to that binary.
  The measured profile is `thor/apparmor/si-chromium-distro`.
- After that profile, `SI_CHROME=/usr/lib/chromium/chromium` launched
  headless with the sandbox on. `--no-sandbox` was not required.
- Live sign-in recording still had 107 raw accessibility nodes.
- `fixtures/pages/frames.html` exposed three frames: main, same-origin
  child, and the `data:` frame. The sandboxed `child.html` iframe was
  absent from `Page.getFrameTree` and from `Target.getTargets`.
- A positional sandbox map then marked the `data:` frame sandboxed.
  The recorder now matches iframe hosts by URL.
- The Chromium rebuild, `thor/TIMES.md`, and a model-driven run are
  still unmeasured.

## Known gaps

- `select` sets the value through a script call rather than keyboard
  events; pages that listen only to raw key events will not notice.
- `press` handles one key at a time; there are no chords except
  `Shift+Tab`, and no file upload verb at all.
- Cross-origin frames are visible only as exits; their forms cannot be
  driven.
- The replay transport is a test double: it does not execute page scripts.

# The patch queue

Numbered `git format-patch` files applied on top of the pinned Chromium
release, thinnest first. Today the queue is **empty** on purpose: the
overnight loop (`apply.sh`) runs against upstream with nothing to apply,
so the harness exists before it has anything to measure.

Adding a hook:
1. One file per hook: `NNNN-<hook>.patch`, where `NNNN` is the order.
2. Next to it, `NNNN-<hook>.CONTRACT.md`: the file touched, the call
   sequence, the invariant the hook promises, and the benchmark that
   shows it pays. A patch without a contract is not applied.
3. Flag-gate the hook behind a `--enable-features=Si<Name>` switch; the
   default build must behave exactly like upstream.
4. Shadow mode first: the hook records what it *would* do and the
   benchmark compares, before anything is switched on.

Budget from the architecture: about 600 lines of C++ across all hooks.

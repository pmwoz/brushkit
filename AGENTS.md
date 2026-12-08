# brushkit

Everything written down is English: code, comments, commits, issues, pull
requests and docs.

- Readers parse untrusted bytes. Check every size, count and dimension read
  from a file against a limit before allocating for it.
- A claim about what real brush files contain needs a test on a real file.
  Real packs are copyrighted and never committed, so such a test reads
  `BRUSHKIT_CORPUS_DIR` and is skipped when it is unset. Keep a synthetic
  fixture for the mechanics.
- This workspace reads and renders brush files. It does not convert or write
  them.
- Release when a consumer needs the changes: a `chore: release X.Y.Z` pull
  request, then the tag `vX.Y.Z` and `cargo publish`.

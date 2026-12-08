---
name: verify-brushkit
description: Prove a brushkit reader or renderer change on real or synthetic brush files through the public API, the way a downstream Rust consumer sees it. Runs a probe crate that writes JSON summaries and tip PNGs. Use beyond `cargo test`, for claims about real files.
---

# verify-brushkit

`probe/` is a consumer crate that depends on `crates/brushkit` by path and
calls only public API. The helper builds and runs it from the repo root:

```sh
H=.claude/skills/verify-brushkit/scripts/verify-brushkit
$H doctor
RUN_ID=<id> $H run <label> <command> <file> [flags]
```

`$H run <label>` with no command prints the commands, flags and exit codes.
Each run writes `command.txt`, `summary.json`, `exit_code.txt` and PNGs to
`/tmp/verify-brushkit/<RUN_ID>/<label>/`.

- Real files live in `BRUSHKIT_CORPUS_DIR`. Ask the user for it when it is
  unset. The seeds under `fuzz/corpus/` prove mechanics only.
- Open `sheet.png` and check the tips are the right shapes. Report counts
  from `summary.json`.
- For a fix, run the same input before and after under two labels and
  compare the two `summary.json` files.
- The corpus is copyrighted and the repository is public. Renders, brush
  names, file names and paths from a real file stay local. Post only counts,
  sizes and a description of what the render shows.

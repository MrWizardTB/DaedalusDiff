<p align="center">
  <img src="brand/icon-64.png" alt="" width="40" align="middle">&nbsp;
  <b>Daedalus Diff</b>: compare files and folders, merge three-way.
</p>

Daedalus Diff is the diff and merge tool of the Daedalus family. It is a small native app (Rust +
egui) built on the Daedalus platform: the IDEs' line diff (Myers), their theme and the Labyrinth
brand. Offline, no AI, nothing downloaded.

## What it does

- **Two files, side by side**: changed lines paired with their replacements, word-level highlights
  inside changed lines, line numbers, F7 / Shift+F7 to jump between changes.
- **Unified view** (`diff -u` format), and Copy patch.
- **Folder compare**: every file of both trees, marked changed, only left, only right or the same
  (compared by content; `.git`, `.hg`, `.svn` skipped). Click a file to open its diff, then
  ← Folders to go back.
- **Three-way merge**: the common ancestor (base) and both sides are split into stable runs and
  hunks (diff3). One-sided changes are taken automatically; conflicts are outlined in red. Per hunk:
  Accept Local, Accept Remote, Both (local then remote) or Base. Show result previews the file;
  unresolved conflicts are written with `<<<<<<< LOCAL` / `||||||| BASE` / `=======` /
  `>>>>>>> REMOTE` markers. Save with Ctrl+S.
- A missing file compares as empty (added or deleted files); binary and non-UTF-8 files are
  reported, not shown.

## Command line

```sh
daedalus-diff                                    # start screen (paths, Compare, Merge)
daedalus-diff old.txt new.txt                    # two files
daedalus-diff dir-a dir-b                        # two folders
daedalus-diff --unified old.txt new.txt          # print a unified diff; exit 1 if they differ
daedalus-diff --merge LOCAL BASE REMOTE -o OUT   # three-way merge into OUT (default: LOCAL)
```

## As a git difftool and mergetool

```sh
git config --global diff.tool daedalus
git config --global difftool.daedalus.cmd 'daedalus-diff "$LOCAL" "$REMOTE"'
git config --global difftool.prompt false

git config --global merge.tool daedalus
git config --global mergetool.daedalus.cmd 'daedalus-diff --merge "$LOCAL" "$BASE" "$REMOTE" -o "$MERGED"'
git config --global mergetool.daedalus.trustExitCode true
```

Then `git difftool` (or `git difftool --dir-diff` for the folder view) and `git mergetool`. With
`trustExitCode`, the merge counts as done only when you saved it with every conflict resolved
(exit code 0); closing the window without saving, or saving with conflicts left, exits with 1.

## Build

Diff uses the platform crates by path (`../../IDEs/DaedalusIDEA/platform/daedalus-{core,ui}`),
like Daedalus Pad and HUB. Build through the platform's memory-capped wrapper, one build at a time:

```sh
export CARGO_TARGET_DIR=../../.shared-target/v6
flock /tmp/daedalus-build.lock ../../IDEs/DaedalusIDEA/scripts/cargo-safe build --release --offline
flock /tmp/daedalus-build.lock ../../IDEs/DaedalusIDEA/scripts/cargo-safe test --offline
flock /tmp/daedalus-build.lock ../../IDEs/DaedalusIDEA/scripts/cargo-safe clippy --offline --all-targets -- -D warnings
```

Layout: `src/main.rs` (command line, window), `src/model.rs` (word diff, unified text, folder
compare, diff3 merge; unit tests), `src/app.rs` (the views).

## License

MIT or Apache-2.0, at your option.

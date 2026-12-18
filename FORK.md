# lognd/mdcat: a fork of mdcat

This repository is [lognd/mdcat](https://github.com/lognd/mdcat), a permanent fork of
[BIRSAx2/mdcat](https://github.com/BIRSAx2/mdcat) (itself the maintained continuation of the
archived [swsnr/mdcat](https://github.com/swsnr/mdcat)). It adds features for reading long sets of
documentation in the terminal, and it follows upstream: every upstream release is merged in.
Nothing here is sent upstream as a pull request.

Everything in [README.md](README.md) still applies; this page covers only what the fork adds and
how the fork is kept up to date. The fork's binary reports itself with a `+lognd` version suffix,
for example `mdcat 2.18.0+lognd`.

## What the fork adds

### Reading a book

Point `mdcat` at a directory, or pass `--book` (`-b`) with an [mdBook]-style `SUMMARY.md` or an
index file, to read a whole set of documents in order:

```console
$ mdcat docs                  # read docs/ in its detected reading order
$ mdcat --book docs/SUMMARY.md
$ mdcat --order path docs     # ignore SUMMARY.md, indexes and weights; go by name
```

Each directory is ordered on its own, by the most explicit source it has:

1. the links in its `SUMMARY.md`, depth-first;
2. else the order its `README.md` (or `index.md`) lists the directory's documents in tables or
   lists, if it names most of them, with the ones it leaves out appended as unlisted. Links in
   intro prose or quotes do not count when it has tables or lists. An index that merely lists
   its files in string order reads in natural order, a listed document inside a subdirectory
   places that subdirectory's README first, and a `README.md` covered by an `index.md` comes
   before it;
3. else its `README.md` first, then documents by frontmatter weight (`nav_order`, `weight` or
   `sidebar_position`);
4. then the rest by name, in natural order (`ch2.md` before `ch10.md`).

`--order auto|summary|index|frontmatter|path` (or `defaults.book_order` in the config file)
chooses one source up front. Piped or redirected, every document is rendered in reading order.

### The book pager

On a terminal a book opens in a built-in pager:

| Key | Action |
|---|---|
| <kbd>p</kbd>/<kbd>n</kbd>, <kbd>[</kbd>/<kbd>]</kbd> | previous or next document |
| <kbd>Left</kbd>/<kbd>Right</kbd>, <kbd>h</kbd>/<kbd>l</kbd> | pan sideways over clipped lines |
| <kbd>Up</kbd>/<kbd>Down</kbd>, <kbd>PgUp</kbd>/<kbd>PgDn</kbd>, <kbd>Space</kbd> | scroll |
| <kbd>g</kbd>/<kbd>G</kbd> | top or bottom of the document |
| <kbd>f</kbd> | list the document's links: arrows select, <kbd>Enter</kbd> follows a link to another book document (anchors are not jumped to; web and outside links only get a status message), <kbd>f</kbd>/<kbd>Esc</kbd> close |
| <kbd>b</kbd> / <kbd>Backspace</kbd> | back to the document a link was followed from |
| <kbd>/</kbd> | search the open document, ignoring case: matches highlight and the view follows as you type; <kbd>Enter</kbd> keeps the search, <kbd>Esc</kbd> cancels it and restores the scroll position |
| <kbd>.</kbd> / <kbd>,</kbd> | next / previous match of the kept search, wrapping; <kbd>Esc</kbd> clears the highlights (the status line shows the query and `k/n`) |
| <kbd>Tab</kbd> | table of contents: arrows and <kbd>Enter</kbd> jump, <kbd>Right</kbd>/<kbd>Left</kbd> unfold or fold a group, <kbd>Tab</kbd>/<kbd>Esc</kbd> close |
| <kbd>N</kbd> | cycle windows of recently changed documents (all, 1d, 1w, 30d) |
| <kbd>o</kbd> | switch to the next reading order that applies |
| wheel, touchpad | scroll and pan; never changes document |
| <kbd>m</kbd> | release or capture the mouse (<kbd>Shift</kbd>+drag selects while captured) |
| <kbd>q</kbd> | quit |
| <kbd>Ctrl-b</kbd> <kbd>%</kbd> / <kbd>"</kbd> | split the pane side by side / top and bottom |
| <kbd>Ctrl-b</kbd> arrows / <kbd>o</kbd>, or click | focus another pane |
| <kbd>Ctrl-b</kbd> <kbd>x</kbd> / <kbd>z</kbd> | close / zoom the focused pane |

Documents fill the width of the terminal unless `--columns` (or `defaults.columns`) caps it.

The pager honours `--smart-punctuation`, `--emoji`, `--toc` and `--no-colour` (and the matching
`defaults`) like the single-file renderer.

Each document remembers where you left it. A status line shows the document's title, its position
in the book, where the order came from, and how far down you are, with `(END) -> next title` at
the bottom of a document. Inline images render on kitty, iTerm2 and sixel terminals.

`mdcat --book DIR --since 1w` reads only the documents changed in the last week (a duration, a date
or a git revision; file mtimes outside git; uncommitted edits count as now). The Tab contents shows
each document's change age, marks those changed within a week with `*`, and lists only the changed
documents while a window is active.

The contents is a display of the reading order, never a change to it. Runs of three or more
generated pages (first line `GENERATED`, `Auto-generated` or `@generated`, or frontmatter
`generated: true`) fold into one dim `> N generated pages` row: <kbd>Right</kbd> unfolds it,
<kbd>Left</kbd> folds it (also from inside it), and <kbd>Enter</kbd> on it opens its first page. The
group holding the current document starts unfolded. A directory without a README gets a dim
heading. Titles lose a trailing parenthetical, are cut at 40 characters, and titles still shared
by several documents gain their directory in parentheses. Documents whose `Status:` header or
frontmatter says historical, superseded or obsolete are dimmed, and in a directory ordered by path
they come after the live ones.

The full reference is the `Reading a book` section of `man 1 mdcat` ([mdcat.1.adoc](mdcat.1.adoc)).

[mdBook]: https://rust-lang.github.io/mdBook/format/summary.html

## Installing the fork

```console
$ cargo install --git https://github.com/lognd/mdcat mdcat
```

or, from a checkout, `cargo install --path . --locked`. The fork is not published to crates.io;
`cargo install mdcat` installs upstream.

## Reporting issues

Problems with book mode, the book pager or anything else this page lists belong in
[lognd/mdcat issues](https://github.com/lognd/mdcat/issues). Everything else is upstream's code:
check whether upstream mdcat has the same problem, and if so report it to
[BIRSAx2/mdcat](https://github.com/BIRSAx2/mdcat/issues).

## Keeping up with upstream

The `upstream` remote points at BIRSAx2/mdcat. To merge an upstream release:

```console
$ scripts/sync-upstream.sh              # merge upstream/main
$ scripts/sync-upstream.sh mdcat-2.19.0 # or a specific upstream tag
$ git push origin main
```

The script fetches upstream, merges it into `main` (a merge, never a rebase: `main` is
published), resolves the conflicts the fork expects, then builds, lints and tests before it commits
the merge. It never pushes. It stops and leaves the merge in progress, listing the files, when a
conflict needs a person; resolve them, `git add` them, and run it again with `--continue`.

The conflicts it resolves on its own:

| File | Conflict | Resolution |
|---|---|---|
| `Cargo.toml` | upstream bumped `version` | upstream's version plus `+lognd` |
| `Cargo.lock` | any | upstream's lockfile, then cargo adds what the fork needs, upgrading nothing |
| `README.md` | the fork note at the top | upstream's README with the note put back on top |
| anything | a conflict resolved by hand before | replayed by `git rerere`, which the script enables |

Where to expect the rest: `src/main.rs` and `src/args.rs` (the fork adds a few lines where book
mode hooks in, and its options at the end of `CommonArgs`), `src/config.rs` (`book_order` at the
end of `Defaults`), and `mdcat.1.adoc` (the book sections). Everything else the fork adds lives in
files upstream does not have: `src/book/`, `tests/book.rs`, `tests/book/`, this page.

### Release tags

Fetching upstream brings its `mdcat-*` release tags along. Upstream's
`.github/workflows/release.yml` builds a release for every pushed `mdcat-*` tag, so it is disabled
on this fork; never push upstream's tags anyway (no `git push --tags`).

## How this fork is worked

Work is tracked with frob: tickets live in `tickets/`, user-facing
changes are one changelog fragment each in `changelog.d/` (upstream's `CHANGELOG.md` stays
upstream's, so it never conflicts), and `frob.toml` holds the settings. New code follows upstream's
style, tooling and licence (MPL-2.0), and goes in new files where it can, so that upstream merges
stay clean.

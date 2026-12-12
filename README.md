# binyl

Terminal music library. Completes and validates metadata, writes it back into
the files so any player shows them right, keeps a history of every song you
have owned, and replicates the library across plain folders.

Work in progress.

## Usage so far

```sh
binyl scan ~/Music        # catalog in place; reads tags, never writes
binyl list                # artists
binyl list metallica      # one artist's releases
binyl show "master of"    # a release with its tracks, bitrate and guests
binyl stats               # size, quality, missing metadata, problems
```

The catalog lives in the platform data dir (`~/.local/share/binyl/catalog.db`
on Linux); set `BINYL_DB` to use another file.

Tags that `lofty` refuses to parse (an empty `TIPL` frame is common) are read
with `ffprobe` instead, so it should be on your `PATH`.

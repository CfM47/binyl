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
binyl match               # find every release on MusicBrainz (resumable)
binyl review              # accept or reject the uncertain matches
```

`match` looks up the album (release group) and scores every edition of it
against your files by title, length and position: two requests per release.
MusicBrainz allows one request a second, so a first pass over a large library
takes a while; it is resumable, keeps everything it fetches in the catalog,
and `review` can run alongside it, picking up new matches as they land.
Matches scoring 0.90 or more are taken automatically.

The catalog lives in the platform data dir (`~/.local/share/binyl/catalog.db`
on Linux); set `BINYL_DB` to use another file.

Tags that `lofty` refuses to parse (an empty `TIPL` frame is common) are read
with `ffprobe` instead, so it should be on your `PATH`.

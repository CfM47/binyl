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
binyl issues -o list.md   # checklist of what to tidy by hand, by folder
binyl apply --dry-run     # take the matches into the catalog (files untouched)
binyl write "fever" --dry-run   # what each file's tags would become
binyl write "fever"       # write them
binyl organize ~/Music/Musica --dry-run   # every move, before making it
binyl sync /run/media/you/Disk/Music   # make or update a copy; `binyl sync` updates all connected
```

Once the folders are set, most commands need no paths, and one command does
the whole round after adding or changing music:

```sh
binyl config library ~/Music
binyl config ledger ~/binyl-ledger
binyl update     # scan, match, review, apply, write, organize, export, sync
```

Commands that change files or the catalog show what they will do and ask
first; `--yes` goes ahead without asking, `--dry-run` only shows. Lists are
cut to the first lines; `-v` shows them whole. Progress bars with the time
left appear only in a terminal, and colours follow `NO_COLOR`.

`match` looks up the album (release group) and scores every edition of it
against your files by title, length and position: two requests per release.
MusicBrainz allows one request a second, so a first pass over a large library
takes a while; it is resumable, keeps everything it fetches in the catalog,
and `review` can run alongside it, picking up new matches as they land.
Matches scoring 0.90 or more are taken automatically. When the search
cannot find an album, name it: `binyl match "S & M" --release <MusicBrainz
release or album page>` takes it as accepted, its best-fitting edition when
given an album.

`write` only touches releases taken in with `apply`, and only the fields
binyl owns: titles, artists and guests, album, numbering, original year,
label, release type, sort names and MusicBrainz ids. Genre, comments,
lyrics and existing cover art stay as they are. A song without cover art
gets its album's front: from another song of the album, else the Cover Art
Archive, else a front-cover image in its folder. A second ID3v2 tag stacked behind the
first is folded into it, and a save goes through a copy in the same folder
that replaces the file only once it is complete.

`organize` files identified songs as `Artist/Artist - Year - Album/NN Title`
(`1-01`, `2-01` on several discs), singles and lone songs as
`Artist/Singles/Title`, and compilations as `Varios/Year - Album`. Folders
end up with songs only: images, playlists, `desktop.ini` and the like go to
`bin/<date>` beside the catalog, where they can be taken back from. A folder
keeps its images while a song in it lacks a cover (run `write` first), and
songs MusicBrainz does not know go under `Uncatalogued/Artist/Artist - Year -
Album/` (singles in `Uncatalogued/Artist/Singles/`, songs without tags under
their old folder's name), keeping their file names and every file beside
them: nothing there goes to the bin. Emptied
folders are removed and the catalog follows every move.

`gaps` lists the studio albums you lack by artists whose studio albums you
mostly have (60% by default, `--share`), new ones since 2022 marked
(`--since`). Albums you had and let go are listed too, marked, and count
as known towards the share, even those binyl never identified; each
artist's list is asked of MusicBrainz again once a week. It ends with the
albums you have mostly below 128 kbps (`--low`), to find again.

`scan` recognises a song whose file was renamed or moved (same length and
artist) and keeps its history instead of logging it as gone.

## Copies on other disks

`sync` keeps a copy of the library folder on another disk, one way: the
library is the original. New and changed files are copied (through a partial
file renamed into place), renamed and moved files are moved on the copy
instead of copied again, and files gone from the library go to the copy's
`.binyl/bin/<date>`. Each copy gets an id in `.binyl/mirror.json`, so any
number of disks can be kept, wherever they mount; `stats` says how far behind
each one is. Names that differ only in case are reported, since a
Windows-formatted disk holds only one of them.

Every sync also leaves a snapshot of the catalog in `.binyl/catalog.db`. On a
new computer, `binyl restore /run/media/you/Disk/Musica ~/Music/Musica` copies
the music back, installs that catalog and moves its paths to the new folder;
a `binyl scan` then confirms it, history included.

## Moving the library

Move the folder as you like (`mv`, a file manager, another disk), then
`binyl relocate ~/Music/Musica /new/place/Musica` points the catalog there:
songs, album folders and copies keep their history. It first checks the
songs are really at the new place (`--dry-run` only checks). A `binyl scan`
of the new folder then confirms it.

## History in git

`binyl export ~/binyl-ledger` writes what nothing else can give back as one
small tab-separated file, `ledger.tsv` (about 700 KB for 7000 songs): the
songs you have and had, when each came and went, the title and artist of
the ones you no longer have, each album's MusicBrainz release and what was
decided about it, and the copies on other disks. Tags, lengths and
MusicBrainz' answers are left out: they come back from the files and from
MusicBrainz. With `--commit`, binyl commits the file when the folder is a
git repository (`git init ~/binyl-ledger` once).

`binyl import ~/binyl-ledger` rebuilds the catalog from it, into an empty
catalog: it reads the ledger, scans the library folder it names (or
`--library`), fetches each matched album's release by its id (one request a
second, no searching or reviewing again) and applies them. Lost on the way:
the per-song year, recording id and label of songs you no longer have.

The catalog lives in the platform data dir (`~/.local/share/binyl/catalog.db`
on Linux); set `BINYL_DB` to use another file.

Tags that `lofty` refuses to parse (an empty `TIPL` frame is common) are read
with `ffprobe` instead, so it should be on your `PATH`.

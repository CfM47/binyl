# 🎵 binyl

[![crates.io](https://img.shields.io/crates/v/binyl-music.svg)](https://crates.io/crates/binyl-music)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

> 🦀 A **blazingly fast**, **memory safe** music library for your terminal, written in Rust.
> Correct metadata, every song you ever owned, plain folders. Zero cloud. Zero lock-in. 🚀

---

## 🤔 Why binyl?

You have a music folder that grew over the years. Rips from CDs, downloads,
files copied from friends. It looks like this:

- 🏷️ **Tags are a mess.** "Metallica", "metallica", "Metallica feat. ..."; albums
  without years; track numbers missing; half the songs without cover art.
- 📂 **Folders are a mess.** `New Folder (3)`, `Album [320kbps]`,
  `desktop.ini`, playlists from 2009, singles mixed with albums.
- 🕳️ **You forget what you had.** Delete a badly ripped album and it is gone
  from memory too: nothing tells you to find it again.
- 💾 **Backups drift.** The copy on the external disk is months old, or a
  full re-copy of hundreds of gigabytes every time.
- 🔍 **You miss new releases** from the bands you love most.

Streaming apps solve this by renting you the music. **binyl** solves it for
the music you *own*: it checks every album against
[MusicBrainz](https://musicbrainz.org), writes correct tags into the files so
**every player** shows them right, files everything into tidy folders, keeps a
ledger of every song you have ever had, and keeps copies on other disks in
sync. Your library stays **plain files in plain folders** ✨: no database
you can't leave, no proprietary format.

## ✨ Features

- ⚡ **Blazingly fast** rescans: only new or changed files are read again,
  so checking thousands of songs takes seconds.
- 🧠 **Smart matching** against MusicBrainz: every edition of an album is
  scored against your files by title, length and position. Good matches are
  taken automatically, doubtful ones wait for you.
- 🏷️ **Correct tags**, written safely: titles, artists and guests, numbering,
  original year, label, type, sort names, MusicBrainz ids and front covers.
  Your genres, comments and lyrics are left alone.
- 📂 **Tidy folders**: `Artist/Artist - Year - Album/01 Title.mp3`, singles
  apart, compilations apart.
- 📜 **Full history**: every song you have and had, when it came and when it
  went, survives renames and moves.
- 🔁 **One-way sync** to any number of disks: only changes are copied, moves
  are moves, nothing is ever deleted outright.
- 🖼️ **Cover check**: albums with no cover, small, mixed or crooked ones,
  and better ones from the Cover Art Archive in one command.
- 🎯 **Gaps finder**: the studio albums you lack from the artists you
  mostly have, new releases flagged.
- 🗃️ **A git-friendly ledger**: the catalog boiled down to a small text file
  you can version, and rebuild everything from.
- 🛡️ **Memory safe and careful**: every command that changes something shows
  the plan and asks first; saves go through a temporary copy; removed files
  go to a bin you can take them back from.
- 🎨 **Pleasant output**: progress bars with time left, colours with meaning,
  and a `Next:` hint telling you what to run after.

## 📦 Install

```sh
cargo install binyl-music
```

This installs the `binyl` command. You need Rust 1.88 or newer. 🦀

binyl reads tags with [lofty](https://crates.io/crates/lofty) and falls back
to `ffprobe` (from [FFmpeg](https://ffmpeg.org)) for files lofty refuses, so
have `ffprobe` on your `PATH`.

## 🚀 Quick start

Tell binyl where your music lives, once:

```sh
binyl config library ~/Music
```

From then on most commands need no paths. 🎉

---

## 🗺️ Workflows

### 1️⃣ Catalog your existing library

Before binyl can fix anything, it needs to know what you have and
what each album *really* is. This first round is the big one: binyl reads
every file, looks every album up on MusicBrainz, and with your OK fixes tags
and folders. It is resumable, so stop and continue whenever you like.

```sh
binyl scan            # 📖 read every file; tags are read, never written
binyl stats           # 📊 totals, formats, quality, what metadata is missing
binyl match           # 🔍 look every album up on MusicBrainz
binyl review          # 🧑‍⚖️ accept or reject the matches binyl was unsure of
binyl apply           # ✅ take the matches into the catalog (files untouched)
binyl write           # 🏷️ write the corrected tags (and covers) into the files
binyl organize        # 📂 move everything into its folder
```

A few things worth knowing:

- ⏳ MusicBrainz allows **one request a second**, and binyl respects that.
  A first `match` over thousands of albums takes a while. The progress bar
  tells you how long; `review` can run in another terminal meanwhile.
- 🎯 Matches scoring 0.90 or more are taken automatically. When the search
  can't find an album (odd title, wrong tags), name it yourself:
  `binyl match "S & M" --release https://musicbrainz.org/release/...`
- 👀 `write` and `organize` show every change and ask before making it. Add
  `--dry-run` to only look, or `--yes` to skip the question.
- 🧾 `binyl issues -o todo.md` writes a checklist of what still needs your
  hands: songs cut short, missing tracks, mixed-up folders.
- 🗂️ Songs MusicBrainz doesn't know go to `Uncatalogued/`, together with
  everything beside them (covers, tabs, notes). Nothing there is binned.

### 2️⃣ Add new music

New albums arrive with whatever tags and folder names they came
with. One command takes them through the whole round, so the library stays
as clean as the day you organized it.

Drop the new files anywhere inside your library folder, then:

```sh
binyl update
```

`update` runs every step in order (scan, match, review, apply, write,
organize, export and sync), asking before each one that changes something.
⚡ Only new and changed files are read, so it is quick.

### 3️⃣ Fix tags only, without moving anything

Have a folder you keep your own way, like a `Varios` folder of
singles, and only want its tags right? Run the first round **without
`organize`**. Only `organize` makes folders and moves files; every step below
leaves them where they are.

```sh
binyl scan ~/Music/Varios     # 📖 read that folder only; nothing is written
binyl match                   # 🔍 look its songs up on MusicBrainz
binyl review                  # 🧑‍⚖️ accept or reject the unsure matches
binyl apply                   # ✅ take them into the catalog (files untouched)
binyl write --dry-run         # 👀 every tag that would change, nothing saved
binyl write                   # 🏷️ write the tags, asking first
```

A few things worth knowing:

- 🚫 **Don't run `organize` or `update` afterwards.** `update` runs
  `organize`, and `organize` moves every identified song in the catalog into
  its place in the library, wherever it lives now. Add `--dry-run` if
  you want to see what they would do.
- 🔎 `match`, `apply` and `write` pick songs by artist and title, not by
  folder: with no words they go through the whole catalog. That's why
  `write --dry-run` comes first: check the list holds only what you expect.
- 🏷️ A song without an album tag can't be looked up, so `write` leaves it
  alone. `binyl stats` tells you how many are missing one.
- 🖼️ `write` also gives songs without cover art their album's cover. For
  tags alone: `binyl config write.covers false`.

### 4️⃣ Add a new place to sync

One copy is no copy. A disk dies, a laptop gets stolen. binyl
keeps any number of copies on other disks, one way (your library is the
original), copying only what changed.

Plug the disk in and point binyl at a folder on it:

```sh
binyl sync /media/you/Backup/Music --dry-run   # 👀 what would be copied
binyl sync /media/you/Backup/Music             # 🔁 make the copy
```

binyl remembers the disk by an id it leaves on it (`.binyl/mirror.json`), so
it is found again wherever it mounts. Afterwards, to update **every**
connected copy at once:

```sh
binyl sync      # or just `binyl update`
binyl stats     # 📊 the "copies" section says how far behind each one is
```

- 🚚 Renamed and moved files are moved on the copy, not copied again.
- 🗑️ Files gone from the library go to the copy's `.binyl/bin/<date>/`.
- 🧩 Copies go through a partial file renamed into place: an interrupted sync
  never leaves half a song behind.
- ⚠️ Names that differ only in case are reported, since a
  Windows-formatted disk can hold only one of them.

### 5️⃣ Find what to look for

You have nearly every album of your favourite bands, but you
stopped following them a while ago. Which albums are you missing? Which came
out since? And which of yours sound so bad they are worth finding again?

```sh
binyl gaps
```

It lists the studio albums you lack by every artist whose studio albums you
mostly have, marking the **new** ones, the ones **coming** soon and the ones
you **had** and let go. It ends with the albums you own in poor quality.

```sh
binyl gaps --share 0.8      # only artists you have 80% of
binyl gaps --since 2020     # flag albums from 2020 on as new
binyl gaps --low 192        # poor quality means mostly below 192 kbps
```

### 6️⃣ Fix album covers

A 200×200 thumbnail looks awful on a big screen 📺, and an album whose songs
carry three different covers looks broken in any player. binyl finds them and
fixes them in one go.

```sh
binyl covers             # 🔎 no cover, small, mixed or not square, album by album
binyl covers --update    # 🖼️ better covers from the Cover Art Archive, asking first
```

- 📏 Small means below `covers.min_px` (500 px by default). The first run
  measures every cover once; after that it is instant. ⚡
- 🛡️ A cover is only replaced by a **bigger** one, in every song of the
  album. Back covers and booklets embedded in the songs stay.
- 🔁 `binyl covers --update --all` looks for bigger covers for every album,
  not only the ones with a problem.
- 💪 Wrong picture, right size? `binyl covers "dirt" --update --force` takes
  the archive's cover whatever its size (smaller ones are marked in the plan).
- 🎨 For albums the archive doesn't have, use one you found yourself:
  `binyl covers "zona militar" --from cover.jpg` (a file or a URL).

### 7️⃣ Move the library to another folder

New disk, bigger partition, a different folder layout. Moving
the files is easy; keeping their history is the point. Without telling binyl,
every song would look deleted and added again.

Move the folder however you like, then point binyl at the new place:

```sh
mv ~/Music /data/Music
binyl relocate ~/Music /data/Music --dry-run   # 🔎 checks the songs are really there
binyl relocate ~/Music /data/Music
binyl scan                                     # ✅ should say 0 added, 0 gone
```

`relocate` updates songs, album folders, copies and your configured library
in one go. 🪄

### 8️⃣ Export your data and recover it

Your files are backed up on other disks, but the *catalog* is
where the work lives: which album is which, what you decided in review, and
the history of every song you ever had. binyl keeps it recoverable two ways.

**📜 The ledger, versioned in git.** `export` boils the catalog down to what
nothing else can give back: songs you have and had (with dates), each album's
MusicBrainz id and your decisions, and your copies. Everything else comes
back from the files and from MusicBrainz. It is one small tab-separated file
(about 700 KB for 7,000 songs), and git keeps only the lines that change.

```sh
git init ~/binyl-ledger
binyl config ledger ~/binyl-ledger
binyl export --commit          # 📝 `binyl update` does this for you
git -C ~/binyl-ledger log -p   # 🕰️ which songs came and went, and when
```

Push it to a private remote and the history survives anything. ☁️

**♻️ Recover on a new computer.** Pick whichever backup you have:

```sh
# 💾 From a copy made with `binyl sync`: music and catalog come back together.
binyl restore /media/you/Backup/Music ~/Music
binyl scan ~/Music

# 📜 From the ledger: the catalog is rebuilt over the music you already have.
git clone <your remote> ~/binyl-ledger
binyl import ~/binyl-ledger --library ~/Music
```

`import` reads the ledger, scans the library, fetches each album from
MusicBrainz **by its id** (no searching, no review again) and applies it.
Both refuse to overwrite a catalog that already has songs in it. 🔒

---

## ⚙️ Configuration

Every setting has a sensible default; change only what you care about. 🎛️

```sh
binyl config                                   # 📋 every setting, changed ones marked
binyl config folders.compilations "Compilations"
binyl config names.track "{track:02} - {title}"
binyl config quality.min_kbps 192
binyl config names.track --unset               # ↩️ back to the default
```

| Setting | Default | What it does |
|---|---|---|
| `library` | | 📁 Your library folder |
| `ledger` | | 📜 Where `export` writes the ledger |
| `folders.compilations` | `Various Artists` | 💿 Folder for various-artist compilations |
| `folders.singles` | `Singles` | 🎤 Folder for singles, inside each artist's folder |
| `organize.singles_together` | `false` | 🎶 All singles in one `folders.singles` folder at the top, as `Artist - Title.ext` (try `folders.singles Varios`). To fix only their tags, see workflow 3️⃣ |
| `folders.uncatalogued` | `Uncatalogued` | ❓ Folder for songs MusicBrainz doesn't know |
| `names.album` | `{artist} - {year} - {album}` | 🗂️ An album's folder name |
| `names.track` | `{track:02} {title}` | 🎵 A song's file name |
| `names.disc_track` | `{disc}-{track:02} {title}` | 💽 A song's file name on multi-disc albums |
| `organize.keep_other_files` | `false` | 🖼️ Keep covers, booklets and other files with their songs instead of binning them |
| `quality.min_kbps` | `128` | 🔉 Below this bitrate a song counts as poor quality (`issues`, `gaps`) |
| `match.auto_accept` | `0.9` | 🎯 From this score on a match is taken without review |
| `musicbrainz.contact` | | 📮 An email or URL sent with every request, as MusicBrainz asks of heavy users |
| `gaps.share` | `0.6` | 📈 Share of an artist's studio albums you need to see the rest |
| `gaps.new_years` | `3` | 🆕 Albums from this many years back count as new |
| `write.covers` | `true` | 🖼️ Give songs without cover art their album's front cover |
| `covers.min_px` | `500` | 📏 A cover narrower or shorter than this is small |
| `covers.size` | `1200` | 📐 Size fetched from the Cover Art Archive: `250`, `500`, `1200` or `original` (can weigh megabytes, in every song) |

Name templates take `{artist}`, `{album}`, `{year}`, `{type}`, `{disc}`,
`{track}` and `{title}`; `{track:02}` pads with zeros. A field with no value
takes its separator along, so an album without a year becomes
`Artist - Album`. ✨ Change a folder or a template and the next `organize`
moves your files to the new scheme, showing the plan and asking first.

## 🔧 How it works

<details>
<summary>🏷️ What <code>write</code> touches</summary>

Only releases taken in with `apply`, and only the fields binyl owns: titles,
artists and guests, album, numbering, original year, label, release type,
sort names and MusicBrainz ids. Genre, comments, lyrics and existing cover
art stay as they are. A song without cover art gets its album's front cover:
from another song of the album, else the Cover Art Archive, else a
front-cover image in its folder. A second ID3v2 tag stacked behind the first
is folded into it. Every save goes through a copy in the same folder that
replaces the file only once it is complete.
</details>

<details>
<summary>📂 How <code>organize</code> names things</summary>

```
Artist/Artist - Year - Album/01 Title.ext     albums (1-01, 2-01 on several discs)
Artist/Singles/Title.ext                      singles and lone songs
Singles/Artist - Title.ext                    the same, with organize.singles_together
Various Artists/Year - Album/01 Title.ext     various-artist compilations
Uncatalogued/Artist/Artist - Year - Album/    not on MusicBrainz, names kept
```

Every folder name and the album and song templates can be changed, see
⚙️ Configuration. Folders end up with songs only: covers belong inside the songs (`write` puts
them there), so images, playlists, `desktop.ini` and the like go to binyl's
bin beside the catalog, where you can take them back from. A folder keeps
its images while a song in it still lacks a cover. Emptied folders are
removed and the catalog follows every move.
</details>

<details>
<summary>📜 How history survives</summary>

`scan` recognises a song whose file was renamed or moved (same length and
artist) and keeps its history instead of logging it as gone. A song whose
file disappears is marked gone with the date, never forgotten.
</details>

## 📚 Commands

| Command | What it does |
|---|---|
| `update` | 🔄 Every step after adding or changing music, asking before each change |
| `config` | ⚙️ Show or set the library and ledger folders |
| `scan` | 📖 Catalog the library in place; reads tags, never writes |
| `list`, `show` | 👀 Browse artists, releases, tracks and files |
| `stats` | 📊 Totals, quality, missing metadata, state of each copy |
| `match` | 🔍 Look albums up on MusicBrainz |
| `review` | 🧑‍⚖️ Accept or reject the uncertain matches |
| `unmatch` | ↩️ Forget some matches, to match them again |
| `apply` | ✅ Take matches into the catalog |
| `write` | 🏷️ Write tags and covers into the files |
| `organize` | 📂 Move songs into their folders |
| `issues` | 🧾 Checklist of what to tidy by hand |
| `covers` | 🖼️ Covers missing, small, mixed or not square; `--update` gets better ones |
| `gaps` | 🎯 Albums to look for, and the ones to find in better quality |
| `sync` | 🔁 Bring copies on other disks up to date |
| `restore` | 💾 Rebuild library and catalog from a copy |
| `relocate` | 📦 Point the catalog at the library's new folder |
| `export`, `import` | 📜 Write the ledger, rebuild the catalog from it |

Global flags: `-y/--yes` goes ahead without asking, `-v/--verbose` shows lists
whole. Colours follow `NO_COLOR`; progress bars only appear in a terminal.

## 🗄️ Where things live

| What | Where (Linux) | Override |
|---|---|---|
| Catalog (SQLite) | `~/.local/share/binyl/catalog.db` | `BINYL_DB` |
| Settings | `~/.config/binyl/config.toml` | `BINYL_CONFIG` |
| Bin for removed files | `~/.local/share/binyl/bin/<date>/` | follows `BINYL_DB` |
| Cover cache | `~/.cache/binyl/covers/` | |

## 📄 License

MIT. Made with 🦀 and 🎸.

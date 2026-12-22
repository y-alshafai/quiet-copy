# Quiet Copy

Quiet Copy remembers what you copy, so you can find it and paste it again. It keeps text, links, images and files in one searchable history, and lets you organise them with tags, notes and stars. It is written in Rust and made for Windows 11 on ARM: 100% native ARM64, with no emulation.

Everything stays on your PC. There is no account, telemetry or internet connection.

![Quiet Copy in the light theme: the side panel with clip types, tags and apps, and the list of clips](docs/light.png)

<p>
  <img src="docs/dark.png" width="49%" alt="The same window in the dark theme">
  <img src="docs/tags.png" width="49%" alt="The menu of a tag: rename, change colour, remove">
</p>

The clips in these pictures are invented.

## Download

Download the ZIP from [Releases](https://github.com/y-alshafai/quiet-copy/releases/latest), extract it to a folder you will keep and open `QuietCopy.exe`. It needs Windows 11 on an ARM PC and does not run on Intel or AMD PCs. The program is not signed, so Windows may ask you to confirm before it opens.

## Use

Press Ctrl and the key left of 1 to open the window. If another program uses that shortcut, Quiet Copy adds Shift. You can choose your own in Settings, where you can also turn on Start with Windows.

- **Find.** Type to search. Accents, Arabic vowel signs and small typing errors do not matter. `#tag` searches inside a tag and `/pattern/` is a regular expression.
- **Filter.** The side panel groups clips by kind, tag and app. You can combine the three.
- **Tag.** The + beside TAGS makes a tag. Click the tag button on a clip, or press Alt+G, to add or remove its tags. Right-click a tag in the side panel to rename, recolour or remove it. Removing a tag keeps its clips.
- **Paste.** Enter pastes, Shift+Enter pastes plain text and Space previews. F1 lists every shortcut.
- **Keep.** Starred, tagged and annotated clips are never cleaned up. The + button writes a clip by hand, for something you paste often.
- **Change.** Alt+T changes the text (case, trimming, JSON and more) or reads the text in an image, offline.
- **Choose the size.** Settings > Data keeps 500, 1000, 5000 or 10000 clips, any number you write, or all of them. It asks before a smaller size deletes anything.
- **Choose the folder.** Settings > Data > Change moves the history and its backups to another folder on this PC. If you pick a folder that a cloud service copies, your clips go there too; use it from one PC at a time.
- **Move your history.** Settings > Data imports from the Windows clipboard history, CopyQ, Ditto, PasteBar, ClipClip and exported files. It exports JSON and CSV, and backs up everything to one file.

Likely passwords are hidden on screen, and clips that password managers mark as private are not saved. The history is in `%LOCALAPPDATA%\Quiet Copy` unless you choose another folder in Settings. It is not encrypted, so anyone who can open that folder can read it.

Quiet Copy uses about 3 MB of memory after it starts, about 23 MB once its window has been used and closed, and no measurable CPU time while idle.

## Build and contribute

See [BUILDING.md](BUILDING.md). Report a fault in [Issues](https://github.com/y-alshafai/quiet-copy/issues), without personal text or screenshots of your own clips.

## Licence

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

Built by [Yamen Alshafai](https://github.com/y-alshafai).

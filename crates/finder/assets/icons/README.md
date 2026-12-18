# Finder icons

License: original artwork created for this project (no Apple or third-party assets were copied or traced); distributed under the same license as the project.

All files are 128x128-viewBox SVGs compatible with resvg/usvg 0.51 (no text, images, CSS or external references). `-dark` variants are for the dark appearance.

Files:

- `airdrop.svg`
- `app-generic.svg`
- `app-icon.svg`
- `caution.svg`
- `computer.svg`
- `disc.svg`
- `doc-archive.svg`
- `doc-audio.svg`
- `doc-code.svg`
- `doc-disk-image.svg`
- `doc-executable.svg`
- `doc-font.svg`
- `doc-generic.svg`
- `doc-html.svg`
- `doc-image.svg`
- `doc-markdown.svg`
- `doc-pdf.svg`
- `doc-presentation.svg`
- `doc-spreadsheet.svg`
- `doc-text.svg`
- `doc-video.svg`
- `doc-word.svg`
- `drive-external.svg`
- `drive-internal.svg`
- `drive-network.svg`
- `drive-usb.svg`
- `folder-applications-dark.svg`
- `folder-applications.svg`
- `folder-dark.svg`
- `folder-desktop-dark.svg`
- `folder-desktop.svg`
- `folder-documents-dark.svg`
- `folder-documents.svg`
- `folder-downloads-dark.svg`
- `folder-downloads.svg`
- `folder-generic-open.svg`
- `folder-home-dark.svg`
- `folder-home.svg`
- `folder-movies-dark.svg`
- `folder-movies.svg`
- `folder-music-dark.svg`
- `folder-music.svg`
- `folder-pictures-dark.svg`
- `folder-pictures.svg`
- `folder-public-dark.svg`
- `folder-public.svg`
- `folder.svg`
- `icloud.svg`
- `network.svg`
- `trash-empty.svg`
- `trash-full.svg`

## Replacing these icons with your own files

At run time each icon can be replaced by a file the user supplies, typically Apple's own icons
copied from their Mac (the steps are in the top-level README, "Using macOS icons from your own
Mac"). **Apple's icons are copyrighted: they must never be added to this folder, the repository,
`dist/`, a package or the tests.** The tests generate their own `.icns` files.

Where the app looks, in order (the first directory that has a file for an icon wins):

1. `$XDG_DATA_HOME/macsuite-finder/icons/` (default `~/.local/share/macsuite-finder/icons/`)
2. `<dir>/macsuite-finder/icons/` for each `<dir>` in `$XDG_DATA_DIRS` (default
   `/usr/local/share:/usr/share`)

A file is used for an icon when it is named either:

- `<name>.svg`, `<name>.png` or `<name>.icns`, where `<name>` is a file name from the list above
  without `.svg` (for example `folder.png` or `folder-dark.icns`); or
- one of Apple's file names in the table below (as `.icns`, `.png` or `.svg`).

Inside one directory, a `-dark` file beats the light one in the dark appearance, then `.svg` beats
`.png` beats `.icns`, then our name beats Apple's. An icon with no dark file uses its light
replacement in both appearances. Names are matched without regard to case. A file that can't be
read is logged and skipped, and the original artwork is used.

Details:

- **`.icns`:** each embedded PNG up to 512 px is used as it is. Legacy RLE and ARGB images are
  decoded. JPEG 2000 images (some icons from Mac OS X 10.5–10.7) are skipped, and a file with only
  those is ignored, with a log line.
- **Sizes:** sizes the file lacks (16–512 px) are made by downscaling, and each draw uses the
  smallest size that covers it.
- **Speed:** loading an icon with every size takes about 1 ms. One made from a single 1024 px
  image takes about 30 ms, once per run.
- **When files are read:** the folders are listed once per run, so restart the app after adding
  files.

### Apple file names

`CT` is `/System/Library/CoreServices/CoreTypes.bundle/Contents/Resources`.

The names come from Apple's long-standing CoreTypes resources (macOS 10.x to 15). They have not
been checked on macOS 26 (Tahoe). Tahoe moved much of its artwork, app icons in particular, into
compiled `Assets.car` catalogs, so some of these `.icns` files may be missing there or may still
show the pre-Tahoe look.

**Well established**

| Apple file | Location | Replaces |
|---|---|---|
| `GenericFolderIcon.icns` | `CT` | `folder` |
| `DesktopFolderIcon.icns` | `CT` | `folder-desktop` |
| `DocumentsFolderIcon.icns` | `CT` | `folder-documents` |
| `DownloadsFolder.icns` | `CT` | `folder-downloads` |
| `ApplicationsFolderIcon.icns` | `CT` | `folder-applications` |
| `HomeFolderIcon.icns` | `CT` | `folder-home` |
| `MusicFolderIcon.icns` | `CT` | `folder-music` |
| `PicturesFolderIcon.icns` | `CT` | `folder-pictures` |
| `MovieFolderIcon.icns` | `CT` | `folder-movies` |
| `PublicFolderIcon.icns` | `CT` | `folder-public` |
| `GenericDocumentIcon.icns` | `CT` | `doc-generic` |
| `GenericApplicationIcon.icns` | `CT` | `app-generic` |
| `TrashIcon.icns` | `CT` | `trash-empty` |
| `FullTrashIcon.icns` | `CT` | `trash-full` |
| `AlertCautionIcon.icns` | `CT` | `caution` |
| `GenericNetworkIcon.icns` | `CT` | `network` |
| `GenericFileServerIcon.icns` | `CT` | `drive-network` |
| `ExecutableBinaryIcon.icns` | `CT` | `doc-executable` |
| `Finder.icns` | `/System/Library/CoreServices/Finder.app/Contents/Resources` | `app-icon` |

**Likely, but unverified**

| Apple file | Location | Replaces |
|---|---|---|
| `FinderIcon.icns` | `CT` | `app-icon` (if `Finder.icns` is absent) |
| `CDAudioVolumeIcon.icns` | `CT` | `disc` |
| `public.generic-pc.icns` | `CT` | `computer` |
| `GenericFontIcon.icns` | `CT` | `doc-font` |
| `Internal.icns` | `/System/Library/Extensions/IOStorageFamily.kext/Contents/Resources` | `drive-internal` |
| `External.icns` | same | `drive-external` |
| `Removable.icns` | same | `drive-usb` |
| `diskcopy-doc.icns` | `/System/Library/CoreServices/DiskImageMounter.app/Contents/Resources` | `doc-disk-image` |

**Guesses**

| Apple file | Location | Replaces |
|---|---|---|
| `AirDrop.icns` | `CT` | `airdrop` |
| `iCloud.icns` | `CT` | `icloud` |
| `iCloudDrive.icns` | `CT` | `icloud` |
| `CD.icns` | `/System/Library/Extensions/IOCDStorageFamily.kext/Contents/Resources` | `disc` |
| `bah-zip.icns` | `/System/Library/CoreServices/Applications/Archive Utility.app/Contents/Resources` | `doc-archive` |
| `txt.icns` | `/System/Applications/TextEdit.app/Contents/Resources` | `doc-text` |
| `PDF.icns` | `/System/Applications/Preview.app/Contents/Resources` | `doc-pdf` |

**No Apple file name known.** These are `computer` (the model-specific icon),
`doc-code`, `doc-image`, `doc-audio`, `doc-video`, `doc-spreadsheet`, `doc-presentation`,
`doc-word`, `doc-html` and `doc-markdown`. Save these under our name:

- **The computer:** your own Mac's icon is `CT/com.apple.<model>.icns`. Copy it as
  `computer.icns`.
- **Any icon Finder shows, including Tahoe icons that only exist in `Assets.car`:**
  1. Select a matching item in Finder and choose File ▸ Get Info.
  2. Click the small icon at the top left of the window, then press ⌘C.
  3. In Preview, choose File ▸ New from Clipboard.
  4. Export it as PNG under our name, for example `doc-image.png` or `folder.png`.

### Where the replacements show

- **Shown:** file and folder icons in every view, Quick Look, Get Info, search results and the
  path bar; the app and caution icons in alerts; the Trash (full or empty), mounted volumes
  (internal, external, network drives and discs) and network hosts wherever they appear as a
  folder: the path bar, icon and list views, Get Info.
- **Not drawn yet:** AirDrop and iCloud.
- **Not applicable:** the sidebar uses monochrome symbols, as macOS does. Those are replaced
  separately, through `~/.local/share/macsuite-finder/symbols/`.

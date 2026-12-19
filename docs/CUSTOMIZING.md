# Fonts, symbols and icons

The app does not ship any Apple assets. It uses SF Pro if you have installed it, and otherwise
falls back to Inter or your system sans-serif font. You can override the original symbol glyphs
by placing SVGs in `~/.local/share/macsuite-finder/symbols/`.

## Using macOS icons from your own Mac

The app ships its own original icons. If you own a Mac, you can make it use the real Finder
icons instead: copy Apple's `.icns` files from your Mac into
`~/.local/share/macsuite-finder/icons/` (`$XDG_DATA_HOME/macsuite-finder/icons/`). No renaming is
needed. Any icon without a file there keeps its original artwork.

**These files are Apple's copyrighted artwork. They are for your own use on your own machine:
don't redistribute them, and never commit them to this repository or add them to a package.**

1. On the Mac, in Terminal, collect the files. Names that your macOS version doesn't have are
   reported and skipped:

   ```sh
   mkdir -p ~/finder-icons
   CT=/System/Library/CoreServices/CoreTypes.bundle/Contents/Resources
   for f in \
     $CT/{GenericFolderIcon,DesktopFolderIcon,DocumentsFolderIcon,DownloadsFolder}.icns \
     $CT/{ApplicationsFolderIcon,HomeFolderIcon,MusicFolderIcon,PicturesFolderIcon}.icns \
     $CT/{MovieFolderIcon,PublicFolderIcon,GenericDocumentIcon,GenericApplicationIcon}.icns \
     $CT/{TrashIcon,FullTrashIcon,AlertCautionIcon,GenericNetworkIcon}.icns \
     $CT/{GenericFileServerIcon,ExecutableBinaryIcon,FinderIcon,CDAudioVolumeIcon}.icns \
     $CT/{public.generic-pc,AirDrop,iCloud,iCloudDrive,GenericFontIcon}.icns \
     /System/Library/CoreServices/Finder.app/Contents/Resources/Finder.icns \
     /System/Library/Extensions/IOStorageFamily.kext/Contents/Resources/{Internal,External,Removable}.icns \
     /System/Library/Extensions/IOCDStorageFamily.kext/Contents/Resources/CD.icns \
     /System/Library/CoreServices/DiskImageMounter.app/Contents/Resources/diskcopy-doc.icns \
     "/System/Library/CoreServices/Applications/Archive Utility.app/Contents/Resources/bah-zip.icns" \
     /System/Applications/TextEdit.app/Contents/Resources/txt.icns \
     /System/Applications/Preview.app/Contents/Resources/PDF.icns
   do
     if [ -f "$f" ]; then cp "$f" ~/finder-icons/; else echo "not on this Mac: $f"; fi
   done
   ```

2. Copy the folder to the Linux machine, for example with `scp -r ~/finder-icons you@linux-pc:`
   or on a USB stick.

3. On Linux, put the files in place and restart the app:

   ```sh
   mkdir -p ~/.local/share/macsuite-finder/icons
   cp ~/finder-icons/* ~/.local/share/macsuite-finder/icons/
   ```

To undo it, delete the files. The file names the app recognises, which of them are certain, and
how to add icons that have no `.icns` file (for example on macOS 26, where some icons only exist
inside `Assets.car`) are listed in
[crates/finder/assets/icons/README.md](crates/finder/assets/icons/README.md).

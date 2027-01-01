# Privacy Policy

English · [正體中文](PRIVACY.zh-TW.md) · [日本語](PRIVACY.ja.md)

Last updated: 1 January 2027

**Note&Pad collects nothing.** It has no accounts, no sign-in, no analytics, and no telemetry. It makes no network requests of its own, and it sends nothing about you or what you write anywhere.

## What the app stores, and where

The app writes only to your own machine, or to the folders you choose:

- **Your files** are read from and written to the locations you choose. Besides the files you open yourself, the app lists the folders you add as projects, opens a file that a previewed document links to when you click the link, and reads the files of your last session again when it starts. If a save fails or is interrupted part way, a copy whose name starts with a dot and ends in `.tmp` can stay beside the file, so that the content is not lost. On macOS, if the app may not create files beside the original, as is usual for the version from the Mac App Store, the copy is in a temporary folder of macOS instead, under the file's own name.
- **Settings** (theme, interface language, fonts, shortcuts, encoding preferences, window sizes and positions) are stored in the app's own data folder, together with the paths of recently opened files, of project folders and of the snapshot folder.
- **Sticky notes and snapshots of unsaved work** are stored in the same place, so that content survives an unexpected shutdown. Each open document has a record there too, with its path, encoding and window position. The record can also hold the document's text, mainly while it has unsaved changes. A sticky note's record also holds its position, its look and the application you pinned it to. You can point the snapshot folder somewhere else in Settings. If another service syncs the folder you choose, such as iCloud Drive, that service handles the snapshots under its own policy.
- **Temporary files** hold text while you copy, edit or replace a large amount of it, or while a large document is open for editing. They are in the same folder and are removed when they are no longer needed. Anything left over is removed the next time the app starts.
- **Themes and language files** you create or import are plain data files in that folder.

The folder is:

| Platform | Location                                                |
| -------- | ------------------------------------------------------- |
| macOS    | `~/Library/Application Support/net.lonshaus.note-n-pad` |
| Windows  | `%APPDATA%\net.lonshaus.note-n-pad`                     |

On macOS, if the app is installed from the Mac App Store, that folder lives inside the app's sandbox container instead, and also holds a list of the files and folders macOS has let the app open. On Windows, if the app is installed from the Microsoft Store, it lives inside the app's package folder, unless the folder above already existed.

The app transmits nothing in that folder anywhere. Deleting the folder removes everything in it. What is kept elsewhere is not removed with it: a snapshot folder you moved, a copy left by a failed save, the diagnostic file and the Jump List described below, and the data the system web view keeps for itself. On Windows the web view's data is in `%LOCALAPPDATA%\net.lonshaus.note-n-pad`, or, if the app is installed from the Microsoft Store and that folder did not already exist, inside the app's package folder. On macOS the system decides where it is.

## What the app shares with your system

- **Clipboard.** Copy, cut and paste use the system clipboard. On Windows, a small helper program that comes with the app holds large copied text for the clipboard.
- **The application in front.** While the app runs, it checks which application is in front, so that a note pinned to an application can follow it. This is kept in memory only. The one thing stored is the application you pin a note to.
- **Menus of the system.** The names of your open documents and the first line of each sticky note appear in the app's Dock menu on macOS, and are handed to Windows for the app's Jump List.

## Network use

The app itself never connects to the internet.

Versions from the Mac App Store and the Microsoft Store ask the system's store service at every start whether you have the full version. On macOS they also ask when you look at, buy or restore it. That service belongs to the system and may use the network. The app keeps its answer in memory and does not save it. Its diagnostic messages, described below, note when the app changes between the free and the full version.

The outward actions the app can take are ones you start: opening the help page or reporting an issue from the Help menu, following the contact link in this policy, or clicking a web or mail link in the preview of a document. Each hands an address to your default browser or mail program. From that point on, the privacy policy of that website or program applies.

The app renders its interface with the system web view (WebKit on macOS, WebView2 on Windows), and that interface loads only files that ship inside the app. The one exception is the Markdown preview: with **Show local images and clickable links in preview** turned on, it can also display images from the folder of the document you opened, and the links in the document can be clicked. Those images are read straight off your disk, never fetched over the network, and never from outside that document's own folder.

## Crash and error information

Nothing is ever sent anywhere. There is one file you should know about all the same.

While the app runs it keeps its own diagnostic messages in memory, in a buffer capped at 256 KB that normal operation never writes to disk. If the app hits an unexpected failure, that buffer is written out so the fault can be diagnosed:

| Platform | Location                                                     |
| -------- | ------------------------------------------------------------ |
| macOS    | `~/Library/Logs/net.lonshaus.note-n-pad/diagnostic.log`      |
| Windows  | `%LOCALAPPDATA%\net.lonshaus.note-n-pad\logs\diagnostic.log` |

Note that this is not the folder named above; diagnostics live in the system's own log location. If the app is installed from the Mac App Store, the file is inside the app's sandbox container. If it is installed from the Microsoft Store and the folder in the table did not already exist, the file is inside the app's package folder.

The file is overwritten each time, so it never grows past one buffer's worth. It holds the app's own messages, and those **can include the paths of files and folders you used**, and web addresses that could not be opened. It stays on your machine, it is not read by anything but you, and you can delete it whenever you like.

Separately, the snapshot of your unsaved work also stays on your disk. It is used to give your content back the next time you open the app, and for the names in the system menus described above.

## Children

The app sends nothing anywhere, about anyone, children included. What it writes on your own machine is described above.

## Where you got the app

If you installed Note&Pad from a store, that store may collect its own information about the download, the purchase, or crashes, under its own policy. That collection is the store's, not ours, and we receive no personal information from it.

## Changes

If this policy changes, the date at the top changes with it, and the history is visible in this repository.

## Contact

Questions about this policy: https://github.com/Lonshaus/note-n-pad/issues

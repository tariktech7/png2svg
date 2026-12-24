png2svg - pictures to vector graphics, entirely on this machine
============================================================

Start: double-click png2svg.exe.

There is no installation step, no account, no upload and no telemetry: the
program contains its own PNG, JPEG, BMP and ICO decoders, the colour reduction,
the tracer and the editor. WebP, HEIC, AVIF, GIF and TIFF are read by Windows. Apart from the files you export it writes the window size, the
list of recent pictures and an autosave copy to %LOCALAPPDATA%\png2svg, and the
update download described below.

How it works
------------
1. Open a picture (drop it on the window, Ctrl+O, or paste it with Ctrl+V).
   The settings are picked for it and the SVG is there right away.
2. Tidy the colours: click a colour, in the palette or in the picture.
   Ctrl+click picks several. "Merge" and "Remove" are right below the palette
   and in the bar over the picture. Drag one colour onto another to merge them.
3. "Turn it into" makes a sticker with a cut line, a page to paint by numbers or
   plain outlines.
4. Export: pick SVG, PDF, PNG, DXF, EPS or ICO. Ctrl+S writes the file next to
   the picture.

Keys
----
click / ctrl+click   pick a colour / add or take one away
M  merge     Delete  remove     R  change the colour     G  remove background
1 2 3 4      result, split, side by side, original      hold O  look at the original
Ctrl+Z       undo (with Shift: redo)                  F1  all keys
Ctrl+S / E   export / export as      Ctrl+C  copy the picture (Shift: the SVG)

Command line (optional)
-----------------------
  png2svg convert logo.png
  png2svg convert pictures -r --out-dir svg
  png2svg convert logo.png --format pdf
  png2svg convert badge.png --3mf --width-mm 80
  png2svg -h

Updates
-------
At start the program reads the public release list of the project on GitHub.
When a newer version exists, a box says so and offers "Install now" and
"Later". "Install now" downloads the new png2svg.exe, closes the window,
replaces the old file and opens the new version again with the same picture.
Nothing else is downloaded, no settings are touched, and no account is used.

Uninstall
---------
Nothing was installed. Delete the folder, and %LOCALAPPDATA%\png2svg if you want
the window layout and the autosave gone too.

License: MIT.

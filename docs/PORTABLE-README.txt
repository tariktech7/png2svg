png2svg - PNG, JPEG and BMP to SVG, entirely on this machine
============================================================

Start: double-click png2svg.exe.

There is no installation step, no account, no upload and no telemetry: the
program contains its own PNG/JPEG/BMP decoder, the colour reduction, the contour
tracer and the editor. Apart from the files you export it writes the window size,
the list of recent pictures and an autosave copy to %LOCALAPPDATA%\png2svg, and
the update download described below.

What it does
------------
- Opens PNG, JPEG and BMP at any size, also from the clipboard.
- Picks fitting settings for each new picture (Auto); every slider still works.
- Reduces the image to a palette you control (2 to 254 colours).
- Traces every area into cubic Bezier curves (or straight polygons).
- Lets you clean up the result: click an area, scroll to grow it, merge,
  remove a colour, remove the background.
- Exports a clean SVG that any vector tool can open.

The window
----------
Left rail:  icons for select (V), circle colour (B), edge fix (E), remove (X),
            and remove background (BG). Hover a button to see its name.
Canvas:     click selects, scroll zooms, Shift+scroll grows the selection
Right:      palette, fold, vector settings, trace quality, live numbers
            (drag the left edge of this column to make it wider or narrower)

Keys
----
Ctrl+O  open        Ctrl+S  export SVG       Ctrl+Z / Ctrl+Y  undo/redo
Ctrl+V  paste       Ctrl+E  save as          Ctrl+Shift+C  copy the SVG
1 2 3   raster, overlay, vector              C  compare     F1  all keys
M       merge       Delete  remove area      Shift+Delete  remove colour
+ - 0   zoom        Space+drag or middle drag  pan

Command line (optional)
-----------------------
  png2svg convert logo.png --auto
  png2svg convert pictures -r --auto --out-dir svg
  png2svg -h

Updates
-------
At start the program reads the public release list of the project on GitHub.
When a newer version exists, a box in the top-left corner of the window says so
and offers "Install now" and "Later". "Install now" downloads the new
png2svg.exe, closes the window, replaces the old file and opens the new version
again with the same image. "Later" hides the box until the next start. Nothing
else is downloaded, no settings are touched, and no account or token is used.
The download goes to %TEMP% and is removed again when the program starts.

Uninstall
---------
Nothing was installed. Delete the folder, and %LOCALAPPDATA%\png2svg if you want
the window layout and the autosave gone too.

License: MIT.

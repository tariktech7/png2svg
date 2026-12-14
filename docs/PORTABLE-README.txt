png2svg - PNG and JPEG to SVG, entirely on this machine
=======================================================

Start: double-click png2svg.exe.

There is no installation step, no account, no upload and no telemetry: the
program contains its own PNG/JPEG decoder, the colour reduction, the contour
tracer and the editor. The portable copy writes nothing outside the folder you
export your SVGs to, apart from a small settings-free window layout in memory
and the update download described below.

AI assistant: the local Node.js MCP server is in mcp/server.js.
See mcp/README.md for setup and SVG, STL and 3MF examples.

What it does
------------
- Opens PNG and JPEG at any size.
- Reduces the image to a palette you control (2 to 254 colours).
- Traces every area into cubic Bezier curves (or straight polygons).
- Lets you clean up the result: click an area, scroll to grow it, merge,
  remove a colour, remove the background.
- Exports a clean SVG that any vector tool can open.

The window
----------
Left rail:  icons for select (V), circle colour (B), edge fix (E), remove (X),
            and remove background (BG). Hover a button to see its name.
Canvas:     click selects, scroll grows, Shift+scroll takes small fragments
Right:      palette, fold, vector settings, trace quality, live numbers
            (drag the left edge of this column to make it wider or narrower)

Keys
----
Ctrl+O  open        Ctrl+S  export SVG       Ctrl+Z / Ctrl+Shift+Z  undo/redo
M       merge       Delete  remove area      Shift+Delete  remove colour
+ - 0   zoom        Space+drag or middle drag  pan

Command line (optional)
-----------------------
  png2svg convert logo.png -o logo.svg --colors 8
  png2svg --help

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
Nothing was installed. Delete the folder.

License: MIT.

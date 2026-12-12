png2svg - PNG and JPEG to SVG, entirely on this machine
=======================================================

Start: double-click png2svg.exe.

There is no installation step, no account, no upload and no telemetry: the
program contains its own PNG/JPEG decoder, the colour reduction, the contour
tracer and the editor. The portable copy writes nothing outside the folder you
export your SVGs to, apart from a small settings-free window layout in memory.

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
Left rail:  V Select   B Circle colour   E Edge-Fix   X Remove
Canvas:     click selects, scroll grows, Shift+scroll takes small fragments
Right:      palette, fold, vector settings, trace quality, live numbers

Keys
----
Ctrl+O  open        Ctrl+S  export SVG       Ctrl+Z / Ctrl+Shift+Z  undo/redo
M       merge       Delete  remove area      Shift+Delete  remove colour
+ - 0   zoom        Space+drag or middle drag  pan

Command line (optional)
-----------------------
  png2svg convert logo.png -o logo.svg --colors 8
  png2svg --help

Uninstall
---------
Nothing was installed. Delete the folder.

License: MIT.

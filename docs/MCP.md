# Let your AI assistant run png2svg

The local Model Context Protocol (MCP) server gives compatible AI clients access
to png2svg. Ask for editable SVG, a printable STL, or a multicolour 3MF directly
in chat. The server calls the local converter and returns the output path.

> Convert `C:\\Designs\\logo.jpg` to an editable SVG with a transparent background.
>
> Turn `C:\\Designs\\badge.png` into an 80 mm wide multicolour 3MF for Bambu Studio.
>
> Make a 100 mm wide STL from `C:\\Designs\\logo.png` with a 3 mm base.

## Set up the local MCP server

1. Install Node.js 22 or newer and use an MCP client that can launch a **local
   stdio** server with access to your files.
2. Extract the Windows portable ZIP. It contains `png2svg.exe` and
   `mcp/server.js`. If working from this source checkout, use
   `integrations/mcp/server.js` and build the converter with
   `cargo build --release --locked`.
3. Register the server in your client. For a client that accepts a JSON
   `mcpServers` configuration, use absolute paths:

```json
{
  "mcpServers": {
    "png2svg": {
      "command": "node",
      "args": ["C:/Tools/png2svg/mcp/server.js"],
      "env": {
        "PNG2SVG_BIN": "C:/Tools/png2svg/png2svg.exe"
      }
    }
  }
}
```

Restart or reload the client's MCP configuration. The client must be running on
a machine that can read the specified image and write to the output directory.
This server does not upload images or run an HTTP endpoint; the AI client
still has its own data-handling settings. Existing outputs are not overwritten.

## Tools

| Tool | Purpose |
| --- | --- |
| `inspect_image` | Read format, dimensions and recommended settings without writing output. |
| `vectorize` | Convert PNG/JPG to editable SVG. Picks initial settings if none are supplied. |
| `refine` | Produce another SVG with explicitly changed settings. Repeat previous options you want to keep. |
| `make_stl` | Export STL or set `format: "3mf"` for colour-separated parts. Use `widthMm` to set the scale without stretching the image. |

All tools need an absolute input `path`. Pass an absolute `output` to choose
the filename. Otherwise the file is written next to the original with the new
extension. Use `badge: true` for a high-detail logo preset, or specify an exact
palette as a list of hex colours. For an STL or 3MF ask for the desired size,
base thickness, and back style (flat, mirror, or through) when it matters.

## Test from source

Build the app, then run `node --test integrations/mcp/test.js`. The test uses
the executable indicated by `PNG2SVG_BIN` or the normal release build.

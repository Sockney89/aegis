# GUI

`stdlib/gui.aegis` is a headless-first, immediate-mode GUI toolkit: a pixel
canvas, a bitmap font, image encoders and an ASCII preview. It opens no window
on its own - the same canvas is what a platform backend will present later, so
a UI can be drawn and tested with no display at all.

```aegis
let gui = Gui {}
let c = gui.canvas(320, 200)
c.fill_rect(0, 0, 320, 200, gui.rgb(30, 30, 46))
c.text(8, 8, "Hello, Aegis", gui.rgb(255, 255, 255))
match c.save_png("frame.png") {
    ok => { }
    err(e) => println(e)
}
println(c.ascii(40))
c.free()
```

## Gui

| Method | Returns | Notes |
| --- | --- | --- |
| `canvas(w, h)` | `Canvas` | a `w` x `h` transparent canvas |
| `rgb(r, g, b)` | `Int` | opaque color (components 0-255) |
| `rgba(r, g, b, a)` | `Int` | color packed as `0xRRGGBBAA` |
| `click(x, y)` | `Event` | a mouse click at `(x, y)` |
| `key(name)` | `Event` | a key press by name (`"enter"`, `"tab"`, `"a"`) |
| `typed(text)` | `Event` | typed text |

`Event` carries `kind` (`"click"`, `"key"`, `"text"`), `x`, `y`, `key` and
`text`. The window backends produce exactly these values; headless runs feed
them from a scenario.

## Canvas

The canvas handle is owned - call `free()` when done. Colors are
`0xRRGGBBAA` ints.

| Method | Returns | Notes |
| --- | --- | --- |
| `fill_rect(x, y, w, h, color)` | `Empty` | clipped to the canvas |
| `rect_outline(x, y, w, h, color)` | `Empty` | one-pixel outline |
| `line(x0, y0, x1, y1, color)` | `Empty` | Bresenham |
| `set(x, y, color)` | `Empty` | one pixel (out of bounds is a no-op) |
| `get(x, y)` | `Int` | pixel color, `0` out of bounds |
| `hash()` | `Int` | FNV-1a fingerprint of the pixels |
| `bytes()` | `Str` | raw RGBA bytes |
| `width()` / `height()` | `Int` | canvas size |
| `ascii(cols)` | `Str` | coarse luminance preview for text-only callers |
| `save_bmp(path)` | `Result[Empty, Str]` | 24-bit BMP |
| `save_png(path)` | `Result[Empty, Str]` | RGBA PNG (stored deflate blocks, no compression dependency) |
| `free()` | `Empty` | release the pixel buffer |

## Text

5x7 glyphs in a 6x8 cell. Lowercase maps to uppercase for now; characters
outside the font render as `?`.

| Method | Returns | Notes |
| --- | --- | --- |
| `text(x, y, s, color)` | `Empty` | draw `s` |
| `text_width(s)` | `Int` | pixel width (`6` per character) |
| `glyph(c)` | `Str` | 7 rows of 5 characters, '/' separated |
| `glyph_at(x, y, c, color)` | `Empty` | draw one character |
| `font_data()` | `Str` | the whole font, 41 characters per glyph |

## Encoding helpers

The image encoders are built from these; they are public so a caller can
compose its own formats.

| Method | Returns | Notes |
| --- | --- | --- |
| `append_bytes(buf, s)` | `Empty` | binary-safe append (`StrBuf.append` stops at a NUL) |
| `write_bytes(path, data)` | `Result[Empty, Str]` | create/truncate and write |
| `png_chunk(buf, kind, data)` | `Empty` | length + type + data + CRC |
| `put_u16(buf, v)` / `put_u32(buf, v)` | `Empty` | big-endian |
| `put_le16(buf, v)` / `put_le32(buf, v)` | `Empty` | little-endian |
| `adler32(s)` | `Int` | zlib checksum |
| `crc32(s)` | `Int` | PNG chunk checksum |

Buffers passed to these helpers must already have a valid handle (append once
directly before handing the buffer to a helper): a `StrBuf` lazily creates its
buffer inside the callee's copy otherwise.

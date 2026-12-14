# Local vt100 extension

Based on vt100 0.18.1 (MIT, see LICENSE), from https://github.com/doy/vt100-rust.
The local extension stores a u32 hyperlink ID in each cell and an active ID in
Screen. The application handles OSC 8 via Callbacks::unhandled_osc and assigns
IDs with Screen::set_hyperlink_id. Printing stamps the active ID; overwriting
and clearing cells remove old IDs. Grid editing, scrolling, history and alternate
screens retain metadata through the existing cell/row storage. SGR resets do not
close OSC 8 links. Cells use 52 bytes, including up to 31 UTF-8 bytes of grapheme text
and underline color/style/strikethrough attributes. Printable
scalars that continue the previous grapheme are joined using Unicode segmentation.
Width calculations use unicode-width and are limited to two columns.
The primary screen grid supports line reflow across column resizes, row-level
OSC 133 / input prompt marks, SGR underline styles (4:0..4:5, 21) and colors (58/59),
strikethrough (9/29), focus reporting (?1004), pixel mouse encoding (?1016),
and cursor blink DEC private mode (?12). Formatted-output APIs serialize text and SGR styles.

Only the library sources are vendored; unused upstream integration-test dev
packages were omitted. Run the library tests with its manifest and the ArenaDE
terminal tests for OSC 8 behavior and bounded URL storage.

# Third-party notices

OpenRetouch's own code is MIT licensed. The dependency versions used by the Rust CLI are pinned in [Cargo.lock](Cargo.lock). The linked projects retain their own licenses.

| Component | License notice |
| --- | --- |
| OpenCV 4.11.0 (macOS) | [Apache 2.0](https://github.com/opencv/opencv/blob/4.11.0/LICENSE). The archive includes OpenCV, SoftFloat, libjpeg-turbo, libpng and zlib notices in `licenses/opencv4`. |
| SQLite | [Public domain dedication](https://sqlite.org/copyright.html) |
| Little CMS | [MIT](https://github.com/mm2/Little-CMS/blob/master/LICENSE) |
| image, tiff and png | [image and its codec crates](https://github.com/image-rs) are published under MIT or Apache-2.0 |
| resvg, usvg and tiny-skia | [resvg](https://github.com/linebender/resvg) and [tiny-skia](https://github.com/RazrFalcon/tiny-skia) are published under MIT or Apache-2.0 |
| jpeg-encoder | [(MIT or Apache-2.0) and IJG](https://github.com/vstroebel/jpeg-encoder) |
| roxmltree | [MIT or Apache-2.0](https://github.com/RazrFalcon/roxmltree) |
| font8x8 | [MIT-licensed crate with public domain bitmap glyphs](https://github.com/dhepper/font8x8) |
| BLAKE3 | [CC0-1.0, Apache-2.0 or Apache-2.0 with LLVM exception](https://github.com/BLAKE3-team/BLAKE3) |
| clap, serde, schemars, rayon, rusqlite, tempfile, bytemuck, flate2, sha2 and libloading | MIT or Apache-2.0. The distribution crate sources include the license and copyright text. |

This software is based in part on the work of the Independent JPEG Group.

RawTherapee, Lensfun, libheif, vision executables, external tools and separately installed model weights have separate distribution terms. The CLI builds without bundling those installations. OpenRetouch records the model source and license in the vision manifest.

The macOS engine embeds the project’s asdRefine Mini V4 checkpoint (ASRF layout 5, 2,759 bytes).

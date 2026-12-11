# SftpUploader application icon

`sftpuploader.svg` is the master (1024x1024). `sftpuploader-1024.png` is a render of it, the input for `tauri icon` (which produces the `.icns`, `.ico` and PNG sizes at build time).

Design: an amber glass upload arrow and tray on the dark GUI background `#191a1b`. Colours match the GUI palette: amber `#f5a02a`.

Generate the app icons with `npm run icons` in `gui/` (writes `src-tauri/icons/`, which is not committed).

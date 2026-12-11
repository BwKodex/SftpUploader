# PROTOTYPE: SftpUploader GUI screens and IPC contract (throwaway)

Question: how should the Tauri GUI look and behave, and what Tauri command/event/Channel contract do the screens need?
Not the product: mock backend (`src/mock.ts`), no tests, hand-written types (real ones are generated from Rust).

Run: `cd prototype/gui && npm install && npm run prototype` then flip variants with the bottom bar, `←`/`→`, or `?variant=A|B|C`.

- A: sidebar app, one screen at a time
- B: top tabs with an always-visible run strip
- C: single run console (sources | live run | log); History, Plan Summary, Restore, Settings, Help as drawers

The contract under review is `src/contract.ts`. Click "Upload now" or "Dry Run" to drive the mock run.

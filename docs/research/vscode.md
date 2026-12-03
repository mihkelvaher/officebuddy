# VS Code reference research for OfficeBuddy

Source: `dev-assets/vscode` (paths below relative to `src/vs/workbench/contrib/`).
Audience: reimplementing the useful 20% in a small Tauri + web app for non-programmers.
Legend: **[MVP]** build first, **[LATER]** nice to have, **[SKIP]** programmer-only or too heavy.

---------------------------------------------------------------------

## 0. Executive summary (what to copy)

1. Explorer: tree + multi-select + context menu + inline rename + drag/drop move (Alt/Opt = copy) + Delete = move to trash + auto-reveal active tab. Duplicate is NOT a menu item in VS Code; it is Copy then Paste in the same folder with auto-naming ("file copy.txt"). Do a real "Duplicate" entry for non-programmers.
2. Chat context: VS Code attaches the active editor file (or the non-empty selection) as an "implicit context" chip. Chip has an eye toggle; selection chip has a "pin" button that converts it into a permanent attachment. Debounced 500 ms.
3. Chat edits: the AI writes straight into the file (live), keeps a baseline copy, and shows a diff against the baseline. Per entry state is only Modified | Accepted | Rejected. Reject = restore baseline, Accept = baseline := current + save. Per-hunk keep/undo, per-file keep/undo, keep-all/undo-all, and a "N files changed +x -y" collapsible list above the chat input.
4. Sessions: list of past chats grouped by date, with pin/archive/rename/delete, "New Chat" button, chat can live in side panel or as an editor tab.

For non-programmers: replace "diff" jargon by "Review changes" with Keep / Undo wording (VS Code already uses Keep/Undo, copy that), hide hunks behind a simple "Next change" arrows.

---------------------------------------------------------------------

## 1. File Explorer

### 1.1 Where the code lives

| Area | File |
|---|---|
| Commands, keybindings, context menu registration | `files/browser/fileActions.contribution.ts` (836 lines) |
| Action handlers (rename, delete, copy, cut, paste, new file/folder) | `files/browser/fileActions.ts` (1415) |
| Command ID constants | `files/browser/fileConstants.ts` |
| View (tree setup, refresh, collapseAll, autoReveal, title actions) | `files/browser/views/explorerView.ts` (1224) |
| Tree renderer, filter, sorter, drag and drop, find provider | `files/browser/views/explorerViewer.ts` (2132) |
| Data model + state (editable item, cut/copy buffer, selection) | `files/browser/explorerService.ts`, `files/common/explorerModel.ts` |
| Decorations (badges) | `files/browser/views/explorerDecorationsProvider.ts` |
| File nesting trie | `files/common/explorerFileNestingTrie.ts` |
| Native import/export (drop from Finder, upload/download) | `files/browser/fileImportExport.ts` |
| Reveal in Finder/Explorer (desktop only) | `files/electron-browser/fileActions.contribution.ts` |
| Settings schema (sort, nesting, confirm, etc) | `files/browser/files.contribution.ts` (~l.450-700) |
| Context keys (folder/root/readonly/cut/trash) | `files/common/files.ts` (~l.44-60) |
| Compare commands | `files/browser/fileActions.ts` l.496 (GlobalCompareResourcesAction), constants in fileConstants |

Architecture note: everything is a Command (id + handler) + keybinding rule gated by a context key expression (`FilesExplorerFocusCondition`, `ExplorerRootContext`, `ExplorerResourceWritableContext`...) + menu item registrations (`MenuRegistry.appendMenuItem(MenuId.ExplorerContext, {group, order, command, when})`). For a small app: one `actions` array of `{id, label, shortcut, when(selection) => bool, run(selection)}` rendered by both context menu and keyboard handler. This is the one structural idea worth stealing.

### 1.2 Context menu entries (MenuId.ExplorerContext), in group order

Menu groups are sorted by name prefix, separators between groups. Orders from `fileActions.contribution.ts`:

| Group | Entry | Command id | Notes |
|---|---|---|---|
| navigation (4) | New File... | `explorer.newFile` | only on folder / empty area |
| navigation (6) | New Folder... | `explorer.newFolder` | |
| navigation (10) | Open to the Side | `explorer.openToSide` | files only |
| navigation (20) | Open With... | `explorer.openWith` | programmer-ish [SKIP] |
| 2_workspace | Add Folder to Workspace / Remove Folder from Workspace | `addRootFolder`, `removeRootFolder` | multi-root; [SKIP] |
| 3_compare | Select for Compare / Compare with Selected / Compare Selected | `selectForCompare`, `compareSelected` | two-step compare; [LATER] |
| 5_cutcopypaste (8,10,20) | Cut / Copy / Paste | `filesExplorer.cut`, `filesExplorer.copy`, `filesExplorer.paste` | Paste enabled only when `fileCopied` context true |
| 5b_importexport | Download... / Upload... | `explorer.download`, `explorer.upload` | web only [SKIP] |
| 6_copypath (10,20) | Copy Path / Copy Relative Path | `copyFilePath`, `copyRelativeFilePath` | shortcut Shift+Alt+C / Cmd+Opt+C |
| (separate file) | Reveal in Finder / Reveal in File Explorer / Open Containing Folder | `revealFileInOS` | label is OS dependent (`electron-browser/fileActions.contribution.ts` l.28); Tauri: `tauri-plugin-opener` `revealItemInDir` |
| 7_modification (10) | Rename... | `renameFile` | |
| 7_modification (20) | Delete (Move to Trash / Move to Recycle Bin) | `moveFileToTrash`; `deleteFile` is the permanent fallback shown if trash not possible | |

Not in VS Code's explorer menu (corrected assumptions):
- **Duplicate**: no such command. It is Copy+Paste into the same folder; `findValidPasteFileTarget` (`fileActions.ts` l.321) + `incrementFileName` (l.355) generate the name. Setting `explorer.incrementalNaming`: `simple` -> "a copy.txt", "a copy 2.txt"; `smart` -> "a1.txt" -> "a2.txt"; `disabled` -> prompt to overwrite. **[MVP] Add an explicit Duplicate item using "simple" naming.**
- **Collapse all / Refresh**: these are view title toolbar buttons, not context menu (`explorerView.ts` l.1173 `Refresh Explorer`, l.1201 `Collapse Folders in Explorer`; New File / New Folder buttons also at l.1142/l.1165). Keep them as small icon buttons in the tree header.
- **Open to side / compare**: for non-programmers drop compare; keep "Open in split" only if you support split editor.
- Find in folder, Open in terminal, Git entries: [SKIP].

Recommended OfficeBuddy menu (file): Open, Open to the side [LATER], Rename, Duplicate, Cut, Copy, Delete (to Trash), Copy Path, Reveal in Finder/Explorer, "Ask OfficeBuddy about this file" (new, attaches file to chat).
Folder: New File, New Folder, Paste, Rename, Duplicate, Delete, Copy Path, Reveal, Collapse children [optional].
Empty area: New File, New Folder, Paste, Refresh.

### 1.3 Keyboard shortcuts (all when explorer is focused)

From `fileActions.contribution.ts` l.52-150:

| Action | Windows/Linux | macOS | Guard |
|---|---|---|---|
| Rename | F2 | Enter | not root, writable |
| Move to Trash | Delete | Cmd+Backspace (also Delete) | moveable to trash |
| Delete permanently | Shift+Delete | Cmd+Opt+Backspace | |
| Delete (fallback when trash impossible) | Delete | Cmd+Backspace | `ExplorerResourceMoveableToTrash` false |
| Cut | Ctrl+X | Cmd+X | not root, writable |
| Copy | Ctrl+C | Cmd+C | not root |
| Paste | Ctrl+V | Cmd+V | target writable; the `^` prefix in id means "do not preventDefault" so OS paste of files from Finder also works |
| Cancel cut | Escape | Escape | only when something is cut |
| Open (preview, keep focus in tree) | Space | Space | files only |
| Open | Enter | Cmd+Down | from generic list/tree commands |
| Expand/collapse | Right / Left | same | tree |
| Select range / toggle | Shift+Arrow, Ctrl/Cmd+click | | `multipleSelectionSupport: true` (`explorerView.ts` l.560) |
| Copy path | Shift+Alt+C | Cmd+Opt+C | global |
| Undo / Redo of file ops | Ctrl+Z / Ctrl+Shift+Z | Cmd+Z | `explorer.enableUndo` default true; see `UndoCommand.addImplementation(110,'explorer',...)` in `files.contribution.ts` end |
| Type-ahead / find | just type letters (keyboard navigation) | | |
| New file | Ctrl+N creates untitled editor, not explorer item | | |

Gotcha worth copying: cut is lazy. Cut only marks items (dimmed "cut" style, context key `explorerResourceCut`), the move happens on paste; Esc cancels. Copy is the same with no dimming. Both write to a clipboard abstraction (`explorerService.setToCopy(items, isCut)`).

### 1.4 Drag and drop (`explorerViewer.ts` class `FileDragAndDrop`, l.1573-2110)

- Enabled by `explorer.enableDragAndDrop` (default true), confirmation dialog `explorer.confirmDragAndDrop` (default true, dialog has "Do not ask me again").
- Default effect = move. Copy modifier = Ctrl (Win/Linux) / Alt-Option (macOS) (l.1644, l.1856). The cursor shows copy/move effect (`ListDragOverEffectType.Copy|Move`).
- `onDragOver` (l.1603) rules to replicate:
  - drop target = folder; dropping on a file means "its parent folder".
  - reject: dropping onto self or a descendant of itself; dropping onto the same parent (no-op) when moving; moving root folders; read-only source when moving; read-only target.
  - hovering a collapsed folder auto-expands it after ~500 ms (`DelayedDragHandler` / `isItemCollapsed` passed to ctor).
  - drop onto blank area of the tree = workspace root.
- `drop()` (l.1785): three input kinds: (a) internal tree elements (move or copy via bulk file edits, undoable), (b) native files dragged from Finder (`NativeDragAndDropData`, always copy/import, handled in `fileImportExport.ts`, `explorer.autoOpenDroppedFile` opens it), (c) external editor tabs (`ExternalElementsDragAndDropData`, drag editor tab onto tree).
- Name collision on move: dialog "Replace / Cancel". On copy: auto-increments name (same function as paste).
- Multi-drag: dragging one of the selected items drags all selected. Drag also exports `getDragURI` so you can drop a tree item into chat/editor (l.1753). **[MVP for OfficeBuddy]: dropping a file from the tree onto the chat input attaches it as context.**

### 1.5 Inline rename and new item creation

- Rename = `renameHandler` (`fileActions.ts` l.997): calls `explorerService.setEditable(stat, {validationMessage, onFinish})`. The renderer (`FilesRenderer`, `explorerViewer.ts` l.822) swaps the label for an `<input>`; on edit mode it preselects the file name WITHOUT extension (important UX detail; `renderInputBox`). Enter commits, Esc cancels, blur commits.
- Validation `validateFileName` (l.714): empty name, leading/trailing whitespace warning, invalid characters (`\ / : * ? " < > |` on Windows), name already exists in the folder, name too long. Shown as a tooltip under the input box with error/warning severity; Enter is blocked on error.
- Commit performs `ResourceFileEdit(old,new)` via a bulk-edit service, so it is undoable and open tabs follow the rename.
- If user types `a/b/c.txt` in New File, intermediate folders are created ("separator" workaround, l.82 of `fileImportExport.ts`/`refreshIfSeparator`).
- New File/Folder (`openExplorerAndCreate`, l.901): picks the selected folder (or parent of selected file) as target, expands it, inserts a *PhantomExplorerItem* (`explorerViewer.ts` l.169; an unsaved placeholder row with edit box), on Enter creates the file and opens it; Esc removes the placeholder. Copy this: creating a placeholder row in edit state is nicer than a dialog.

### 1.6 Delete

`deleteFiles` (`fileActions.ts` l.87-250):
- Default: move to trash/recycle bin (`files.enableTrash`), confirmation `explorer.confirmDelete` (default true) with a "Do not ask me again" checkbox. Message says what will happen ("Are you sure you want to delete 'x' and its content?" / "N files"), button "Move to Recycle Bin". Undo is supported in-app (`MAX_UNDO_FILE_SIZE` limit).
- If trashing fails (e.g. network drive) it falls back to a *"Delete permanently"* prompt (`useTrash=false` recursion at l.243).
- Dirty-editor handling: open editors for deleted files close automatically.
- Tauri: use `trash` crate or `tauri-plugin-fs`... (fs plugin has no trash; use the `trash` Rust crate). **[MVP]** trash only, never permanent; skip confirm for single files since Undo exists.

### 1.7 Multi-select

Tree built with `multipleSelectionSupport: true`. Semantics:
- All handlers take `getMultiSelectedResources` -> operate on every selected item; context menu on an unselected item selects only it first; on a selected item acts on all selected.
- Rename disabled when >1 selected (handler uses first stat only); the `ExplorerRootContext`/readonly keys disable entries.
- Nested selections are normalized: when a folder and its child are both selected, operating on the folder only (`distinctElements`, `fileActions.ts` l.~214).

### 1.8 Sorting (`FileSorter`, `explorerViewer.ts` l.1442; settings `files.contribution.ts` l.553-583)

`explorer.sortOrder` values: `default` (folders first, by name), `mixed` (files and folders by name), `filesFirst`, `type` (by extension then name, folders first), `modified` (newest first, folders first), `foldersNestsFiles` (nesting-related). Plus `explorer.sortOrderReverse` and `sortOrderLexicographicOptions` (`default` mixes case, `upper`, `lower`, `unicode`). Names are compared with a *natural/numeric-aware* comparer (file2 before file10) - copy this (`Intl.Collator(undefined,{numeric:true,sensitivity:'base'})`).
**[MVP]**: folders first + natural name sort, and a small "Sort by: Name / Date modified / Type" menu in the header (mirrors default/modified/type). The roots are never sorted.

### 1.9 File nesting [SKIP or LATER]

`explorer.fileNesting.enabled` (default false), `.expand`, `.patterns` (parent glob with one `*` -> comma list of child patterns using `${capture}`, `${basename}`, `${extname}`, `${dirname}`). Defaults are for `.ts/.js/package.json`. Implementation `files/common/explorerFileNestingTrie.ts` (double-ended trie). For office docs a useful analogue would be: `report.docx` nests `report.pdf`, `~$report.docx` hides lock files. Low priority.

### 1.10 Decorations / badges

- `explorerDecorationsProvider.ts` l.20-52: Explorer-owned decorations are only: `!` (unresolvable root, red), `⤷` (symbolic link), `?` (unknown file type), deemphasized colour (excluded by `files.exclude`/gitignore when `explorer.excludeGitIgnore`).
- Other contributors via `IDecorationsService`: SCM (M/U/A/D letters + colour), diagnostics (error/warning counts, red/yellow name), editor dirty (dot on tab; explorer gets "unsaved" through `files/common/dirtyFilesIndicator.ts` only in activity bar). Settings `explorer.decorations.colors` and `explorer.decorations.badges` (both true) toggle colour and letter.
- Mechanism: provider returns `{letter, color, tooltip, propagate}` per URI; `propagate:true` bubbles a colour to parent folders. For OfficeBuddy decorate: "modified by AI, pending review" (coloured dot, propagates to parents), "unsaved", "read-only". **[MVP]** a single dot badge driven by the chat edit state (see section 3).

### 1.11 Filter / find in tree (`ExplorerFindProvider`, `explorerViewer.ts` l.276-700; `explorerView.ts` l.185, 520, 589)

- Press Ctrl/Cmd+F while tree focused (or just start typing for type-ahead) shows a find widget in the tree with two modes: Highlight (matches highlighted, tree stays) and Filter (non-matching rows hidden). Toggle button + "Filter on type" setting `workbench.list.defaultFindMode`.
- Matching uses fuzzy score and a search service call over the whole workspace root (files not yet expanded are found; `phantomParents` are temporary folders materialized for results). Session start/end snapshots the tree view state and restores expansion afterwards.
- For OfficeBuddy: a search box above the tree, fuzzy match on name, auto-expand parents of matches, restore previous expansion on clear. **[MVP]** (non-programmers will rely on this).

### 1.12 Auto reveal active file

`explorer.autoReveal` (`files.contribution.ts` l.477): `true` (default, reveal + select + scroll when switching editor tab), `false`, `focusNoScroll` (select but don't scroll). `explorerView.ts` l.391-430, `selectActiveFile()` l.497: expands all ancestors, selects the row, scrolls into view only if off-screen, skips when `autoRevealExclude` glob matches (default node_modules, bower_components). Also guarded: not when the tree has a user multi-selection (l.428). Also explicit command `Reveal Active File in Explorer` = `ShowActiveFileInExplorer` (`fileActions.ts` l.652) and `revealInExplorer` (command id `revealInExplorer`). **[MVP]** implement auto reveal plus an editor-tab context menu "Reveal in sidebar".

### 1.13 Other settings worth knowing
`explorer.compactFolders` (default true; chains `a/b/c` single-child folders into one row, with each segment individually navigable via `CompressedNavigationController`, l.715) [LATER], `explorer.copyRelativePathSeparator`, `explorer.confirmPasteNative`, `explorer.autoOpenDroppedFile`, `explorer.expandSingleFolderWorkspaces`, `explorer.enableUndo`/`confirmUndo`, `files.exclude` hidden files, "Open Editors" collapsible section (`views/openEditorsView.ts`; [SKIP], tabs already show this).

### 1.14 Single vs double click
Tree default: single click opens file in *preview* (italic tab that is replaced by the next preview), double click pins it; folders expand/collapse on single click (`workbench.tree.expandMode`). `workbench.list.openMode` controls. **[MVP]** replicate preview tabs; non-programmers often like double-click to open, so make it configurable.

---------------------------------------------------------------------

## 2. Chat: implicit context from the editor

### 2.1 Files

| Role | File |
|---|---|
| Producer: watches active editor, builds the context value | `chat/browser/attachments/chatImplicitContext.ts` (560 lines) |
| Chip widget (eye/pin buttons, label, disabled style) | `chat/browser/attachments/implicitContextAttachment.ts` (356) |
| Where it's merged into the request | `chat/browser/widget/input/chatInputPart.ts` l.588 (`implicitContext.enabledBaseEntries(...)`), l.1587 (`setEnabled` for Ask mode) |
| Explicit attachments model | `chat/browser/attachments/chatAttachmentModel.ts`, `chatAttachmentWidgets.ts` |
| Setting schema | `chat/browser/chat.shared.contribution.ts` l.540 |

### 2.2 How it works

Classes in `chatImplicitContext.ts`:
- `ChatImplicitContextContribution` (l.37): global; listens to `onDidActiveEditorChange` and, for the active code editor, to `onDidChangeModel`, `onDidChangeModelLanguage`, `onDidChangeCursorSelection`, **debounced 500 ms** (`RunOnceScheduler(..., 500)`, l.78). Also handles custom editors, notebooks (active cell), webviews, browser editors.
- `updateImplicitContext()` (l.221) decision:
  1. If the editor selection is non-empty -> value = `{uri, range: selection}`, `isSelection = true`.
  2. Else if setting `chat.implicitContext.suggestedContext` -> value = just the file `uri` (whole file).
  3. Else -> value = `{uri, range: union of visible ranges}` (what's currently on screen).
  4. Also asks the "chat context provider" extension point for extra context about this resource (`chatContextService.contextForResource`).
  5. Pushed to every chat widget's `input.implicitContext.setValues([...])`.
- `ChatImplicitContexts` (l.359): per chat input container with `setValues`, `setEnabled`, `enabledBaseEntries(includeAllLocations)`. `ChatImplicitContext` (l.420): `{value, isSelection, enabled}` with names `vscode.implicit.selection` / `vscode.implicit.file` / `vscode.implicit.viewport`, prompt label "User's active selection".
- Enablement setting `chat.implicitContext.enabled`: map of location -> `never | first | always` (default `{panel: 'always'}`). `first` means only the first message of a chat gets it. Also `chatInputPart.ts` l.1587: implicit context is enabled only in "Ask" mode; in Agent mode the model fetches files by itself via tools.
- When the user sends, only `enabled` entries are serialized into the request variables (`enabledBaseEntries`). Disabled chip is not sent.
- Empty editor / no active file -> `setValues([])`, no chip.

### 2.3 The chip UI (`implicitContextAttachment.ts` `ImplicitContextAttachmentWidget`)

DOM: `.chat-attached-context-attachment.implicit` with a `disabled` class when `!enabled`. Left to right: toggle button, file icon + label (filename, plus `:12-20` style line range for selections), tooltip = relative path ("Current file context" / "User's active selection").
Two modes:
- Default (`suggestedContext` off, l.192-199): **eye icon** button; `Codicon.eye` when on ("Disable current file context"), `eyeClosed` when off ("Enable current file context"). Clicking toggles `context.enabled`. Disabled chip is dimmed/strikethrough style.
- Suggested mode (`suggestedContext` on, l.146-190): chip is a *suggestion*: file chip shows `+` (add) when not yet attached and `x` when included; clicking the chip converts it to a regular attachment (`convertToRegularAttachment`). Selection chip shows a **pin** icon "Pin selection" (`pinSelection()` l.343: `attachmentModel.addFile(uri, range)`, then refocuses the input), turning the live selection into a permanent, removable attachment chip that no longer follows the editor.
Keyboard: Enter/Space on the chip activates it.

### 2.4 Reimplementation recipe for OfficeBuddy [MVP]

State: `implicit: {kind:'file'|'selection', path, range?, enabled}` in chat store; updated (debounced 300-500 ms) when active tab or text selection changes (for non-text docs such as docx/xlsx: use the file only, or selected cells/rows if you can).
Chip: `[eye] [file-icon] report.docx` (and `[eye] report.docx: lines 4-9` / "Selected text" for selection). Click eye toggles; state persists per chat until the active file changes (VS Code resets to enabled when the file changes; consider remembering per-file opt-out). Add "pin" to convert to a normal removable chip next to the explicit attachments (drag-dropped files, `#file` picks, images). On send: include chip content (path + selected text snippet + range) in the prompt context, and show the same chips on the sent user message so the user sees what was shared.
Privacy hint worth adding for non-programmers: show tooltip "OfficeBuddy can see this file".

---------------------------------------------------------------------

## 3. Chat editing session UX

### 3.1 Files (`chat/browser/chatEditing/` and `chat/common/editing/`)

| File | Purpose |
|---|---|
| `common/editing/chatEditingService.ts` | The interfaces: `IChatEditingSession`, `IModifiedFileEntry`, `ModifiedFileEntryState`, `ChatEditingSessionState`, hunk/editor integration interfaces, context keys. Read this first. |
| `chatEditingServiceImpl.ts` | Service: creates/continues session per chat, registry of sessions |
| `chatEditingSession.ts` (1269) | Session implementation: entries map, `accept(...uris)`, `reject(...uris)`, streaming edits, snapshots, undo/redo, checkpoints |
| `chatEditingModifiedFileEntry.ts` | Abstract entry: state observable, accept/reject, auto-accept countdown |
| `chatEditingModifiedDocumentEntry.ts` | Text file entry: `_doAccept` / `_doReject` |
| `chatEditingTextModelChangeService.ts` | Core diff engine: original model vs modified model, hunk accept/reject, `keep()`, `undo()` |
| `chatEditingCodeEditorIntegration.ts` (1001) | In-editor UI: green/red line decorations, per-hunk widget, navigation (next/prev) |
| `chatEditingEditorOverlay.ts` | Floating toolbar over the editor: Keep / Undo, up/down arrows, "2 of 5 changes" |
| `chatEditingEditorActions.ts` | Editor-level commands and keybindings |
| `chatEditingActions.ts` | Chat-panel-level commands: keep/undo file, keep/undo all, view changes, undo requests, restore checkpoint |
| `chatEditingCheckpointTimeline*.ts` | Per request/turn snapshots (checkpoints) |
| `chatEditingDeletedFileEntry.ts`, `chatEditingOperations.ts` | Deleted/renamed/created file operations |
| `chatEditingExplanation*.ts` | "Explain changes" (experimental) |
| `widget/input/chatInputPart.ts` l.5900-6090, `widget/input/chatSessionWorkingSet.ts` | The "N files changed +x -y" working set list above the input |
| `widget/chatContentParts/chatMultiDiffContentPart.ts`, `chatChangesSummaryPart.ts`, `chatEditPillElement.ts`, `chatTextEditContentPart.ts` | Inline rendering of edits inside the chat transcript (file pills, summaries, code-block diff) |

### 3.2 Key design decision: edits are applied live, diff is against a baseline

- The AI's edits are written directly into the real document model (while streaming, with the progress "rewriteRatio"), not into a hidden buffer. `chatEditingTextModelChangeService.ts` holds `originalModel` (baseline = file content before this session's first edit) and `modifiedModel` (the live file buffer). `_diffInfo` is an observable `IDocumentDiff` = list of change hunks computed asynchronously by `editorWorkerService.computeDiff` (l.514).
- `keep()` (l.325): `originalModel.setValue(modifiedModel.createSnapshot())` i.e. the baseline catches up; diff becomes empty. `undo()` (l.334): restore baseline text into the live model, `_diffInfo` reset to null diff.
- Per-hunk: accepting a hunk copies that hunk's text into the baseline; rejecting copies the baseline text for that range back into the live model (`acceptHunk`/`rejectHunk` in the same service, exposed via `IModifiedFileEntryChangeHunk.accept()/reject()` and `IModifiedFileEntryEditorIntegration.acceptNearestChange(change?)`/`rejectNearestChange`).
- User typing in the file during review is detected (`_allEditsAreFromUs` l.79, `isExternalEditInProgress`) and reported as `userModified`; accept/reject then still work but undo skips the auto-save.
- Brand-new files created by AI: `_doReject` deletes the file (`createdInRequestId === requestId` branch, `chatEditingModifiedDocumentEntry.ts` l.306). Deleted files are entries with `isDeletion` and render as strike-through.

Implication for OfficeBuddy: for text-like files you can copy this model (write immediately, keep a `baseline` string in memory, recompute diff with `diff`/`diff-match-patch`/`jsdiff`). For binary Office documents (docx/xlsx/pptx) you cannot do this at the byte level: stage the AI result in a separate copy (or keep the baseline bytes on disk in app data) and offer whole-file Keep/Undo plus a rendered before/after preview; per-hunk only where you can diff text (markdown, csv, plain text, docx paragraphs if you parse them). **[MVP] whole-file Keep/Undo with baseline snapshots; [LATER] per-hunk for text files.**

### 3.3 State machine

Per file entry (`ModifiedFileEntryState`, `chatEditingService.ts`):

```
                  AI writes edits (file created/changed/deleted)
   (no entry) ───────────────────────────────────────────────►  Modified   (initial state, observable `_stateObs`)
                                                              │      ▲
                          accept() / Keep, or auto-accept     │      │ AI edits the same file again in a NEW request:
                          timer, or last hunk accepted        │      │ entry reused, state reset to Modified
                                                              ▼      │
                                       Accepted  ◄── baseline := current, file saved
                          reject() / Undo, or last hunk rejected
                                                              ▼
                                       Rejected  ◄── live text := baseline (new file: deleted)
```

Rules (`chatEditingModifiedFileEntry.ts` l.225-270):
- `accept()`/`reject()` are no-ops unless state is `Modified` (idempotent, "already accepted or rejected").
- Deferred variants (`acceptDeferred`/`rejectDeferred`) return a function that flips the state inside one transaction so batch accept-all updates the UI once.
- Accept side effects (`_doAccept`, DocumentEntry l.286): `keep()` baseline, collapse in multi-diff, **save the file** (force save with `SaveReason.EXPLICIT` for manual-save users; trigger explicit save for autosave users so formatters run).
- Reject side effects (`_doReject`, l.306): `undo()` to baseline; if the file was created by this request, revert + delete from disk; else save to clear the dirty dot (unless untitled).
- An entry with zero remaining hunks (all hunks decided) is auto-resolved: `changesCount === 0` -> Accepted/Rejected (hunk actions call `revealNextChange` after, setting `chat.editing.revealNextChangeOnResolve`).
- `autoAcceptController` (l.85, 135-180): when `chat.editing.autoAcceptDelay` > 0 (seconds, max 100, default 0 = off) a countdown starts after the edit finishes; the Keep button shows a progress fill (`--vscode-action-item-auto-timeout`), moving the mouse over it cancels (`ctrl.cancel()`). **Good non-programmer feature: "Keep automatically in 10s" off by default.**
- Streaming guard: `isCurrentlyBeingModifiedBy` observable; Keep/Undo/hunk actions are disabled (`precondition: ... ctxIsCurrentlyBeingModified.negate()`) while the AI is still writing that file; `waitsForLastEdits`.

Per session (`ChatEditingSessionState`): `Initial(0)` -> `StreamingEdits(1)` (any request writing) <-> `Idle(2)` -> `Disposed(3)`. `session.state` drives the spinner and enables/disables bulk actions. Session also has `canUndo/canRedo`, `requestDisablement` (undo of whole requests greys out later turns).

Session-wide ops (`IChatEditingSession`): `accept(...uris)`/`reject(...uris)` (no args = all), `getDiffForSession()` -> `{added, removed}` totals, `getDiffsForFilesInRequest(id)`, `restoreSnapshot(requestId, stopId)` for checkpoints, `startStreamingEdits(uri, response, undoStopId)` returning `{pushText, complete}`.

Persistence: `chatEditingSessionStorage.ts` stores baselines and states on disk per chat session so pending edits survive restart. Do likewise (one folder per chat with baseline copies + JSON of states).

### 3.4 What the user sees (UI inventory)

1. **While AI works**: file gets a progress/shimmer overlay (rewrite ratio); entry row in the working set shows a spinner; the editor is read-only-ish and scrolls to the changing line; Keep/Undo disabled.
2. **In the chat transcript**: for each touched file a pill/row ("Edited `report.md`", `chatEditPillElement.ts`) and at the end of a response a "N files changed" summary with +/- (`chatChangesSummaryPart.ts`, `chatMultiDiffContentPart.ts`). Clicking opens the file in the diff or regular editor; setting `chat.editing.openChangedFileInDiffEditor.modifier` swaps behaviour with Alt/Option held.
3. **Working set list above the chat input** (`chatInputPart.ts` l.5900-6090): collapsible header "`3 files changed  +24 -7`" with chevron (`_workingSetCollapsed`, collapsed by default), buttons from menu `ChatEditingWidgetToolbar`: **Keep** (Ctrl/Cmd+Enter), **Undo** (Ctrl/Cmd+Backspace), "View All Edits" (opens multi-file diff editor `chat-editing-multi-diff-source` URI scheme, `getMultiDiffSourceUri`). Each row (menu `ChatEditingWidgetModifiedFilesToolbar`): file icon + name + path hint + `+n -m` + per-row Keep (check) / Undo (discard) / Open diff icon. Accepted/rejected rows stay visible but styled (decided entries are kept in `decidedChatEditingResource` context) until next request; list scrolls when > max items (`maxItemsShown`).
4. **In the editor** (`chatEditingCodeEditorIntegration.ts`): inserted lines green background, removed lines shown as red inline "view zones" above (deleted text ghosted), minimap/overview-ruler marks; per-hunk mini toolbar at the hunk start with **Keep** / **Undo** (menu `ChatEditingEditorHunk`; keys Ctrl/Cmd+Y keep hunk, Ctrl/Cmd+N undo hunk when cursor within hunk, `ctxCursorInChangeRange`); optional "toggle diff editor" (Alt+Shift+F7) to switch to side-by-side; accessible diff view F7.
5. **Floating overlay** at bottom-right of the editor (`chatEditingEditorOverlay.ts`, menu `ChatEditingEditorContent`): `[↑] [↓] 2 of 5  [✓ Keep] [⟲ Undo]` + "Review" toggle when review mode is off (`chatEditor.action.reviewChanges`). Navigation: Alt+F5 / Shift+Alt+F5 next/prev change; Keep file Ctrl/Cmd+Shift+Y, Undo file Ctrl/Cmd+Shift+N, Keep all Ctrl/Cmd+Alt+Y. When a file is fully decided, `revealNextChangeOnResolve` jumps to the next file with changes.
6. **Explorer/tab hints**: tab shows the normal modified dot; entries visible through `findChatEditingSessionEntry(sessions, uri)` so any file can ask "is there a pending AI edit here?".
7. **Per-turn actions**: *Restore Checkpoint* (hover each user message; "Restores workspace and chat to this point", `chatEditingActions.ts` l.538), *Undo Last Edit / Redo Last Edit* in the view title, *Undo Requests*, *Start Over*, *Edit Request* (edit an earlier prompt and redo; confirmation settings `chat.editing.confirmEditRequestRemoval`/`Retry`). Settings: `chat.checkpoints.enabled`, `chat.checkpoints.showFileChanges`.

### 3.4b Command IDs (useful as a checklist)
`chatEditing.acceptFile`, `chatEditing.discardFile`, `chatEditing.acceptAllFiles`, `chatEditing.discardAllFiles`, `chatEditing.openFileInDiff`, `chatEditing.viewChanges`, `chatEditor.action.accept` / `reject`, `chatEditor.action.acceptHunk` / `undoHunk`, `chatEditor.action.acceptAllEdits`, `chatEditor.action.navigateNext/Previous`, `chatEditor.action.toggleDiff`, `workbench.action.chat.restoreCheckpoint`, `workbench.action.chat.undoEdits`.

### 3.5 Minimal OfficeBuddy design [MVP]

Data: `EditEntry {path, baselinePath|null (null = created), state: 'pending'|'accepted'|'rejected', added, removed, requestId, isDeleted}` stored per chat session; baseline files under app data dir.
Flow: before the AI tool writes a file, if no entry for that path in this chat, snapshot baseline (copy). After write: state=pending (also if previous accepted/rejected and a new request edits it: reset to pending, new baseline = current content). UI:
- Chat message: row per file `Edited budget.xlsx  +12 −3  [Keep] [Undo] [View]`.
- Above input: "3 files changed +24 −7  [Keep all] [Undo all]" collapsed list.
- Tree + tab: coloured dot on pending files (propagate to parent folders, see 1.10).
- Viewer: when opening a pending file, show banner "AI changed this file. [Keep] [Undo] [Compare]" and (text files) inline green/red highlights with prev/next arrows and per-change Keep/Undo (MVP can skip per-change).
- Keep: baseline deleted (or retained as history), state=accepted, ensure file saved. Undo: copy baseline back (or delete if created), state=rejected, refresh open tab. Both idempotent, ignored unless pending, disabled while the agent is still writing that file.
- Per-turn "Restore to this point" button on each user message: restore baselines for all entries since that request. Worth it because it removes fear for non-programmers.
- Optional: "Keep automatically after N seconds" setting off by default.
- Conflict rule from VS Code: if the user manually edits during pending state, keep the pending state but warn on Undo ("this will also discard your own edits").

---------------------------------------------------------------------

## 4. Chat panel: sessions, history, tabs

### 4.1 Concepts
VS Code unifies "chat sessions" (local chats, cloud agents, CLI agents) in an **Agent Sessions** list. A chat can be displayed in three places: the side-bar/auxiliary chat view, as an editor tab, or a separate window. A new chat = new `chatSessionResource` URI; history is persisted per workspace.

### 4.2 Files
- `chat/browser/agentSessions/agentSessionsViewer.ts` (renderers: session row with status icon, title, description, diff `+x -y`, badge, pinned indicator, archived style; section header renderer; "Show more/less").
- `agentSessions/agentSessionsFilter.ts`: `AgentSessionsGrouping = capped | date | repository`, `AgentSessionsSorting = created | updated`; filter by provider, status, archived, read state.
- `agentSessions/agentSessionsActions.ts` (context menu / toolbar commands, listed below), `agentSessionsModel.ts` (data model, read/unread state, archive), `agentSessionsControl.ts` (the list widget), `agentSessionsPicker.ts` (quick pick "Show Chats").
- `chat/browser/actions/chatNewActions.ts`: New Chat (`workbench.action.chat.newChat`, Ctrl/Cmd+N when chat focused), New Chat Editor, Go Back, Undo/Redo Last Edit.
- `chat/browser/actions/chatMoveActions.ts`: `openInEditor` ("Move Chat into Editor Area"), `openInNewWindow`, `openInSidebar`.
- `chat/browser/actions/chatActions.ts` l.831-980: "New Chat Editor", "New Chat Editor to the Side" (`workbench.action.openChatToSide`), "New Chat Window", `clearInputHistory`.
- `chat/browser/chat.shared.contribution.ts` l.1043: `chat.viewSessions.enabled`, `chat.viewSessions.orientation` (`stacked` list above input vs `sideBySide`), `chat.agentSessions.*`.
- `chat/browser/widget/chatWidget.ts`, `widget/input/chatInputPart.ts` (the chat itself).

### 4.3 Session-list behaviours (copy these) 
- Row: status icon (in progress spinner / needs input / done / failed), generated title (auto-named from first prompt; "Rename..." allowed), description line (last action / repo), `+x -y` file-change counters, unread dot, pin icon, relative time.
- Default grouping `date`: sections Today / Yesterday / Last 7 days / Older (+ Pinned on top); `capped` = show N recent with "Show more". Sorting by `updated` (default) or `created`.
- Item actions: Open (click), Open as Editor, Open to the Side, Open in New Window, Pin/Unpin, Archive/Unarchive, Mark read/unread, **Rename...**, **Delete...** (confirm), Find (`agentSessionsViewer.find` filter box), Refresh. Section actions: Archive all in section, Mark all read, Collapse all. Global: "Delete All Local Workspace Chat Sessions" (`workbench.action.chat.clearHistory`), "Archive All", "Mark All as Read".
- "Show Sessions" toggle (`workbench.action.chat.toggleShowAgentSessions`): sessions list shown when the chat is empty (new chat landing page) or beside the chat when wide; Stacked vs Side-by-side orientation.
- Chat view toolbar: New Chat (+), history/sessions button (opens the list or the quick pick), "..." menu with move-to-editor/window, settings.
- Multiple concurrent chats: each has its own model + editing session (section 3: `IChatEditingService.getEditingSession(chatSessionResource)`), so pending edits are per chat; background chats keep running and flag "needs input" / unread.
- Tabs: VS Code does not have tabs inside the chat view. Multi-chat = chat editors in the normal editor tab strip (a chat tab with chat icon + title) or one at a time in the side panel with history list. Input history (up arrow recalls previous prompts) is separate: `clearInputHistory`.

### 4.4 OfficeBuddy recommendation [MVP]
- Right panel header: `[chat title ▾] [+ New chat] [History]`. History = popover/list with search box, groups Today/Yesterday/Earlier, pin and delete, rename on double-click; auto title after first reply. Skip archive/unread/orientation/windows.
- Each chat persisted as JSON (messages, attachments, edit entries + baseline pointers). Only one visible chat at a time; background running chat shows spinner/dot in History.
- [LATER] "Open chat as tab in the middle" - reuse the editor tab strip with a chat-type tab; this is VS Code's way to have several chats side by side.
- Up-arrow = recall previous prompt in input.

---------------------------------------------------------------------

## 5. Suggested build order (cost vs value for non-programmers)

1. Tree with multi-select, context menu (above), inline rename with name-only preselect and validation, new file/folder placeholder row, trash delete with Undo, Duplicate, copy/cut/paste + Esc, F2/Enter/Delete shortcuts. (sections 1.2-1.7)
2. Auto-reveal + search box with filter + natural sort with name/date/type toggle. (1.8, 1.11, 1.12)
3. Preview tabs; drag from tree onto chat input = attach. (1.14, 1.4)
4. Implicit context chip with eye toggle + pin; explicit chips; show chips on sent message. (section 2)
5. Edit entries with baseline snapshots, Keep/Undo per file, Keep all/Undo all, "N files changed" list, banner in viewer, tree dot decoration, restore checkpoint per message. (section 3)
6. Chat history popover with grouping, rename, pin, delete, new chat. (section 4)
7. Later: per-hunk review for text files, auto-accept countdown, compare two files, compact folders, file nesting analogue for office lock/temp files, chat as editor tab.

## 6. Pitfalls observed in the VS Code code that are worth pre-empting
- Cut = deferred move, must be cancellable (Esc) and visibly dimmed.
- Rename of a file must update open tabs and pending-edit entries (use path-keyed maps with rename events; VS Code uses `ResourceFileEdit` through a bulk edit service for undo and open editors).
- Dragging a folder into itself or its child must be rejected before drop.
- Name collisions: auto-increment on copy/duplicate/paste; ask on move.
- Accept must also save; reject of a created file must delete it; both must be no-ops after the first decision.
- Disable review actions while the agent is mid-write for that file.
- Debounce implicit-context updates (500 ms) and cancel in-flight computation (`CancellationTokenSource` at l.222).
- Persist baselines and session state to disk so a crash/restart does not lose the ability to Undo.

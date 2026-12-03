# Assistant tools — brainstorm

Constraints: a 2–4B local model (Gemma 4 E2B/E4B) with ~8k context. It must never run code, and
it may only edit files the user has open, with every change approved.
Lesson from pi: a few tools with strict, simple schemas, exact-match edits, and error messages
that tell the model how to recover.

## Built (v1)

| Tool | Kind | Why |
|---|---|---|
| `search_files(query, limit?)` | read | Same hybrid search as the UI; the model's main way to find things |
| `read_file(path, offset?, limit?)` | read | Paged, numbered text. Open files show unsaved edits. Other files are allowed only inside searchable folders, minus hidden and secret files |
| `list_folder(path)` | read | Orientation inside searchable folders |
| `edit_file(path, edits[{old_text,new_text}])` | propose | pi-style exact replace (unique match, normalized fallback). Gives Keep/Undo per change |
| `replace_in_files(find, replace, paths?, match_case?, whole_word?, regex?)` | propose | **The "script-like" bulk edit, but declarative.** One proposal per file, one hunk per match, max 200 matches. Covers most "change X everywhere" requests without code |
| `set_cells(path, sheet, cells[{cell,value}])` | propose | Spreadsheet edits; formulas that reach the web are flagged |
| `remember(text)` / `define_term(term, definition)` | suggest | The user confirms before anything is saved |

## Ideas not built (ranked by value ÷ risk)

1. **`transform_each` — app-driven loop, model does one unit at a time.**
   The user says "make each heading Title Case", "translate column C to English" or
   "shorten every bullet to ≤ 12 words". The app (not the model) splits the open document into
   units (paragraphs, list items, cells in a column). It calls the model once per unit with a
   tiny prompt (instruction + one unit), collects the results, and shows them as one proposal.
   It fits a small model because each call is short and needs no tool use, so it is reliable.
   Cost: N model calls, so we need progress UI and cancel. **Recommended next.**
2. **Regex capture groups in `replace_in_files`** (e.g. dates `DD.MM.YYYY → YYYY-MM-DD`).
   It is cheap, but small models write bad regexes. Mitigation: a preview count ("37 matches")
   before the proposal, plus a few curated presets ("Estonian date → ISO", "trim double spaces").
3. **Templates / mail-merge:** "Make a letter for each row in clients.xlsx from template.docx".
   The output must be NEW files saved as drafts in a folder the user picks. Today the rule is
   "edit only open files", so this needs a separate "create drafts" permission.
4. **Structured spreadsheet ops:** `sort_range`, `fill_down`, `add_column(formula)`. These are
   safer than many `set_cells`, but each needs its own UI preview.
5. **Summarize-to-new-tab:** the assistant writes a summary or report into a new unsaved
   Markdown tab. No file is written until the user saves. This is low risk and handy.
6. **Classifier routing with no generation** (pi's logit trick): one forward pass decides
   "question vs. edit request vs. search" before the main call. That cuts the prompt for a tiny
   model: offer only the relevant tools per turn.
7. **Skills / playbooks:** small Markdown files ("meeting minutes", "formal email in Estonian")
   shown as one-click buttons. Pi has this as skills and prompt templates. It is easy, and
   non-programmers like buttons more than prompts.

## Deliberately excluded

- Shell/scripts, arbitrary file writes, network fetch, and writing to files that aren't open.
- Auto-saving memory. The assistant only *suggests* and the user confirms.

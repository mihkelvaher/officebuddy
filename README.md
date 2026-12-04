# OfficeBuddy

Local, private office assistant: search your files by what's in them, open and edit common office
documents, and chat with a small on-device AI that can find things and propose edits you approve.

- **Left:** file tree (folders you make searchable get a special icon) + search
- **Middle:** open files (text, Markdown, Word, Excel/CSV, PDF, PowerPoint text, images)
- **Right:** chat tabs, history with search, edit proposals with Keep / Undo

Everything is stored in one data folder (macOS: `~/Library/Application Support/OfficeBuddy`; Windows: `officebuddy_data/` next to the app; portable when that folder exists next to the app). Nothing leaves the computer
except model / AI-engine downloads you start yourself.

## Develop

```bash
npm install
npm run tauri dev
```

Backend tests:

```bash
cd src-tauri && cargo test --lib            # unit tests
cd src-tauri && cargo test --test e2e       # end-to-end (fake AI server, no window)
```

Docs: [architecture](docs/ARCHITECTURE.md) · [contract](docs/CONTRACT.md) · [decisions needing input](docs/DECISIONS.md) · [research notes](docs/research/)

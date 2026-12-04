# Outlook / Microsoft 365 mail search: research (2026-12-04)

## Where M365 mail is stored on the computer
| Client | Local store | Usable? |
|---|---|---|
| Classic Outlook for Windows | `.ost` file in `%LOCALAPPDATA%\Microsoft\Outlook\` (Cached Exchange Mode, on by default). Holds **12 months** by default; 1–3 months on small disks; the admin can change this. | Possible. Outlook locks the file while it runs. |
| New Outlook for Windows | No OST/PST. Mail sits in a WebView2 IndexedDB under `%LOCALAPPDATA%\Microsoft\olk\EBWebView\…`. Undocumented. | No |
| Outlook for Mac | Legacy SQLite profile stopped working with Exchange Online in Oct 2026; the new Mac Outlook store is undocumented. | No |
| Outlook on the web | Nothing local | No |

New Outlook becomes the default for business users from **March 2027** (users can still opt out); classic is supported until at least 2029.
Sources: support.microsoft.com "Turn on Cached Exchange Mode"; learn.microsoft.com "only subset of items synchronized"; learn.microsoft.com Outlook product availability guide.

## Reading OST/PST from Rust
- **`outlook-pst` (Microsoft, MIT, pure Rust):** v1.x of the [MS-PST] spec. Handles PST; support for compressed 4K-page OST is unconfirmed. https://github.com/microsoft/outlook-pst-rs
- **libpff (LGPL, C):** claims support for compressed OST (Outlook 2013+), but marks it experimental. https://github.com/libyal/libpff
- **Locking:** Outlook keeps the OST open exclusively. To read it, either the user quits Outlook or we use a VSS snapshot, which needs admin rights.
- **Effort:** about 3–6 weeks for a prototype, then a long tail of edge cases. It covers only classic Outlook on Windows.

## Other ways in
- **Outlook COM (classic Windows only):** no admin rights needed, but Outlook may show "a program is trying to access" prompts. Does not work with new Outlook or on Mac.
- **Microsoft Graph:** we register one multi-tenant Entra app (public client, PKCE in the system browser). The user grants delegated `Mail.Read` and `offline_access`. Delta sync per folder reaches the full mailbox, not just the 12-month window. Throttling is about 10k requests per 10 min per mailbox.
  - **Admin consent will very likely be needed.** Microsoft's default user-consent policy excludes `Mail.Read` and `IMAP.AccessAsUser.All`. https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies
- **IMAP + OAuth:** still works for Exchange Online. It has the same consent problem, the admin may have turned IMAP off, and the data is poorer than Graph's.

## What the user and their IT must do
| Option | User | IT | Mac | New Outlook | Local only |
|---|---|---|---|---|---|
| Exported .pst | Classic Outlook: File › Open & Export › Import/Export › Export to .pst, then drag the file into OfficeBuddy | nothing (unless a policy disables export) | no (.olm only) | no export | yes, but a snapshot |
| Live OST | close Outlook while indexing | nothing | no | no | yes, 12-month window |
| Graph | "Connect Microsoft 365" › sign in › accept | grant admin consent once (we send a link + an Estonian one-pager) | yes | yes | mail is downloaded and indexed locally |

## Recommendation
- **v1:** a .pst import wizard (in Estonian, with screenshots), using `outlook-pst` with libpff as a fallback. Fully local, and IT does nothing. Present it as a snapshot that works for classic Outlook users only.
- **v2:** "Connect Microsoft 365" through Graph delta sync into the same local index. Works for Mac, new Outlook and web users, and covers full history. Needs one admin-consent step per organisation. Becoming a Microsoft Verified Publisher reduces IT friction.
- **Skip:** live OST reading and new Outlook's IndexedDB.

# Estonian "full" language module (Vabamorf)

Optional, runtime-loaded OfficeBuddy language module that replaces the built-in
Snowball stemmer for Estonian (`et`) with lemmatization and compound splitting by
[Vabamorf](https://github.com/Filosoft/vabamorf) (Filosoft, LGPL). The same module
also provides the editors' Estonian **spell checker** (Vabamorf's speller and
suggestor, using the same `et.dct`).

```
koosolekul            → koosolek  (+ koos, olek)
majade                → maja
läks                  → minema
raamatupidamisaruanne → raamatupidamisaruanne (+ raamat, pidamine, aru, anne)
tallinnas             → tallinn (+ linn)
```

## Layout

| Path | What |
|---|---|
| `src/ob_lang_et.cpp` | The only OfficeBuddy code: a C-ABI wrapper around Vabamorf's `CLinguistic` |
| `src/exports.txt`, `src/exports.map` | Exported symbol lists (macOS / Linux) |
| `build.sh` | macOS + Linux build (clang++/g++, no cmake needed) |
| `build.ps1` | Windows build (MSVC `cl`/`link`, finds VS via `vswhere`) |
| `vendor/` | Upstream Vabamorf checkout (git-ignored; the build scripts clone it if missing) |
| `build/` | Object files (git-ignored) |

The app side is `src-tauri/src/lang/external.rs`.

## Build

macOS / Linux (needs Xcode CLT or g++, git):

```sh
modules/vabamorf/build.sh              # host arch
modules/vabamorf/build.sh --universal  # macOS arm64 + x86_64
modules/vabamorf/build.sh --out /path/to/officebuddy_data/modules/et
```

Windows (Visual Studio 2019/2022 or Build Tools with C++ workload, git):

```powershell
powershell -ExecutionPolicy Bypass -File modules\vabamorf\build.ps1            # x64
powershell -ExecutionPolicy Bypass -File modules\vabamorf\build.ps1 -Arch arm64
```

Both write `officebuddy_data/modules/et/`:

```
libob_lang_et.dylib | libob_lang_et.so | ob_lang_et.dll
et.dct                 # Vabamorf analyzer lexicon (prebuilt in upstream dct/binary/)
module.json            # {"code":"et","name":…,"quality":"full","abi":1,"library":"<file>",…}
LICENSE-vabamorf.txt
```

The lexicon is **not** rebuilt: upstream ships the binary `dct/binary/et.dct`
(building it from the `dct/` sources needs the upstream lexicon toolchain, see
`vendor/doc/make_programs_and_lexicons.md`). `et3.dct` (8.9 MB, the
disambiguator) is not needed: search indexes every reading of a word, so no
sentence-level disambiguation is done.

Then restart OfficeBuddy (or toggle Estonian in Settings → Languages). The
Languages list shows Estonian as quality "full". **Existing indexes keep the old
stemmed terms: re-index folders after installing/removing the module** so index
and query terms match.

Tests:

```sh
cd src-tauri
cargo test --lib lang                                           # incl. fallback tests
cargo test --release --lib lang::external -- --ignored --nocapture   # needs the built plugin
cargo test --lib lang::spell -- --ignored --nocapture                 # spell checker, needs the plugin
```

## C ABI (version 1)

```c
int   ob_lang_abi_version(void);                        // 1
void* ob_lang_open(const char* data_dir_utf8);           // NULL on failure (e.g. no et.dct)
int   ob_lang_terms(void* h, const char* token_utf8, char* out, int out_len);
void  ob_lang_close(void* h);

// Optional, added later without changing the ABI version (hosts load it with
// dlsym and treat a missing symbol as "no spell checker"):
int   ob_lang_spell(void* h, const char* word_utf8, char* out, int out_len);
```

`ob_lang_spell` checks one word as written (case matters: `tallinn` is wrong,
`Tallinn` right) with `CLinguistic::SpellWord` and, for a wrong word, asks
`CLinguistic::Suggest` for corrections. Returns `1` = correct, `0` = misspelled
(then `out` holds up to 5 suggestions, best first, `\n`-separated,
NUL-terminated), `-1` = error. If the suggestions do not fit, it returns
`-(needed + 2)` (always `<= -3`) and writes nothing; retry with `needed + 1`
bytes. `out = NULL` / `out_len = 0` only checks (no suggestions computed: a check
takes ~0.05 ms, suggestions 2–8 ms per word).

`ob_lang_terms` writes `lemma\n…\n+part\n+part` (NUL-terminated, UTF-8): all
lemmas (no disambiguation; verbs as `-ma` infinitive like EstNLTK), then compound
parts prefixed with `+`. It returns the byte length without the NUL; if that is
`>= out_len` nothing was written and the caller retries with a larger buffer.
`0` = no analysis, `-1` = error. All C++ exceptions are caught inside.

Unknown words are retried in Vabamorf's guessing mode. Non-final compound parts
are lemmatized separately only when the lemma looks like the same word (shared
prefix), because short parts are ambiguous (`koos` → `kubu`, `tal` → `tema`);
`pidamis` is resolved via its genitive `pidamise` → `pidamine`.

**Thread-safety:** a handle is not thread-safe; the host serializes calls with a
mutex (one handle per process, cached across registry rebuilds). The wrapper
deliberately never calls Vabamorf's `FSCInit()`: without its thread-local string
pools the string class falls back to `malloc/free`, so a handle can be used from
whichever thread holds the mutex. (With pools, memory allocated on one thread
and freed on another would corrupt the heap.) Built with
`-fno-delete-null-pointer-checks` as upstream requires (the pool code tests
`this == 0`).

Spell checking on the host side is `src-tauri/src/lang/spell.rs` (commands
`spell_status`, `spell_check`, `spell_add_word`, `spell_remove_word`,
`spell_dictionary`; user dictionary in `officebuddy_data/spelling-dictionary.json`)
and `src/lib/editors/spell.ts` + `docxSpell.ts` / `textSpell.ts` in the UI. Modules
built before `ob_lang_spell` existed keep working for search; the editors then
simply show no spelling marks and Settings says the module is needed.

Host behaviour (`external.rs`): discovers `officebuddy_data/modules/*/module.json`
with a matching `code`, checks `abi` in the manifest and the library, loads with
`libloading` and prefers it over the built-in module. Any failure (no dir, bad
JSON, wrong ABI, not a library, `ob_lang_open` NULL) logs a warning and keeps the
built-in Snowball module. Stopwords still come from the built-in list; if a call
fails, that token falls back to the Snowball stem. Tokens > 64 bytes skip the
analyzer.

## Measurements (MacBook, Apple silicon, release)

| | |
|---|---|
| Library size | 600 KB (`libob_lang_et.dylib`, stripped, arm64) |
| Lexicon | 2.3 MB `et.dct` (module dir total ≈ 3 MB) |
| Load (`dlopen` + `ob_lang_open`) | ~4 ms |
| Memory | +0.3 MB on dlopen, +2.6 MB after open; flat (+0.4 MB) after 400k calls |
| Per token (incl. compound part lookups, mutex, folding) | ~35 µs → ~28k tokens/s |
| Full build from scratch | ~20 s CPU (101 files) |

35 µs/token is ~5–10x slower than Snowball and calls are serialized. For bulk
indexing consider (not done in this spike): a per-registry LRU cache of token →
terms (word frequencies are Zipfian, so hit rates are high), and/or a small pool
of handles (each ~2.6 MB).

## Known limitations / follow-ups

- **Compound parts widen queries.** `LanguageModule::terms` is used for both
  indexing and queries, and query alternatives are OR-ed, so searching
  `koosolek` also matches documents with just `olek`. Better: split the trait
  into index terms (lemma + parts) and query terms (lemma only). Until then
  `COMPOUND_PARTS` in `external.rs` toggles parts on/off.
- Ambiguous words index every reading (`peaks` → `pea`, `pidama`): good recall,
  slightly lower precision.
- Lexicalized compounds are split too (`aruanne` → `aru` + `anne`).
- Only languages that already have a built-in module can be replaced; a module
  for a new language code would also need `LangRegistry::available()` /
  `list_languages` to list external modules.

## Windows risks (build.ps1 is untested)

- Mirrors upstream's `vc2010` DLL project (MultiByte charset, `/MT`, `/EHa`,
  `WIN32;NDEBUG;_WINDOWS;_USRDLL`); `fs2gt.cpp` is excluded like upstream.
  Expect possible warnings-as-errors or missing system libs; the link line adds
  `user32 advapi32 shell32 ole32`.
- `wchar_t` is 2 bytes (UTF-16) on Windows vs 4 on macOS; Vabamorf supports
  this natively but characters outside the BMP behave differently (irrelevant for
  Estonian).
- File names: the MultiByte build opens `et.dct` with an ANSI path. The wrapper
  converts UTF-8 → ANSI code page, so a data dir path with characters outside the
  user's code page (e.g. a Cyrillic user name on an Estonian locale) fails to
  open → OfficeBuddy falls back to Snowball. Fix if needed: patch fsc to use
  `_wfopen`, or copy `et.dct` to a short ASCII path.
- The `this == 0` pool check relies on the compiler not removing it; MSVC does
  not, but verify with the ignored integration test on Windows.
- Windows Defender / SmartScreen may flag an unsigned DLL; sign it with the app's
  certificate.

## macOS notes

- `build.sh` ad-hoc signs the dylib. A notarized app with the hardened runtime
  only loads libraries signed by the same Team ID unless it has the
  `com.apple.security.cs.disable-library-validation` entitlement — sign the
  dylib with the app's Developer ID when shipping.
- `--universal` builds arm64 + x86_64.

## Licensing (LGPL)

Vabamorf is © Filosoft, licensed under the LGPL (upstream `LICENSE` names the
LGPL without a version number — treat as LGPL-2.1-or-later/3.0 and get legal
confirmation). What OfficeBuddy does to comply:

1. **Dynamic linking only.** Vabamorf is compiled into its own shared library
   (`ob_lang_et.*`) that the app loads at runtime with `libloading`. The app
   binary contains no Vabamorf code and works without the module, and users can
   replace the library with their own build (stable C ABI, documented above).
2. **Ship / offer the source.** When distributing the module, ship or link to
   the corresponding source: this directory (`src/` wrapper, build scripts) plus
   the exact upstream commit (recorded in `module.json` → `license`). Easiest: put
   a source zip of `modules/vabamorf/` + `vendor/` (without `.git`) next to the
   release, or keep an offer for the source valid for 3 years.
3. **Attribution + license text.** Ship `LICENSE-vabamorf.txt` with the module
   and mention Vabamorf / Filosoft and the LGPL in the app's About/licenses
   screen. Upstream's `LICENSE` is only a two-line notice, so also include the
   full LGPL text (add `COPYING.LESSER` to the module dir when packaging).
4. The wrapper (`src/ob_lang_et.cpp`) is a derivative work linked with LGPL code
   and should itself be distributed under the LGPL (it is tiny; keep it in this
   directory, separate from the app source).
5. The `et.dct` lexicon comes from the same LGPL repository and is shipped
   unmodified.

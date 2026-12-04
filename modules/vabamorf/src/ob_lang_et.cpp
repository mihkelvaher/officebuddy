// OfficeBuddy language module plugin: Estonian lemmatizer backed by Vabamorf.
//
// This file is the only OfficeBuddy-specific code in the plugin. It is
// compiled together with the (unmodified) Vabamorf sources from
// vendor/lib/{fsc,etana,etyhh,proof} into ONE shared library
// (libob_lang_et.dylib / libob_lang_et.so / ob_lang_et.dll) that OfficeBuddy
// loads at runtime with libloading. Vabamorf is LGPL, so it must stay in this
// separately replaceable library and never be linked into the app binary.
//
// C ABI (version 1, see docs in modules/vabamorf/README.md):
//   int   ob_lang_abi_version(void);                  -> 1
//   void* ob_lang_open(const char* data_dir_utf8);     -> handle or NULL
//   int   ob_lang_terms(void* h, const char* token_utf8, char* out, int out_len);
//   void  ob_lang_close(void* h);
// Optional (added later, still ABI 1; hosts must treat a missing symbol as
// "no spell checker"):
//   int   ob_lang_spell(void* h, const char* word_utf8, char* out, int out_len);
//
// ob_lang_terms writes the distinct search terms for one word as UTF-8
// separated by '\n', NUL-terminated: first the lemmas (all readings, no
// disambiguation), then compound parts, each prefixed with '+' so the host can
// decide whether to use them (e.g. "raamatupidamine\n+raamat\n+pidamine").
// Returns the number of bytes needed WITHOUT the NUL terminator; if that is
// >= out_len the output was not written and the caller should retry with a
// bigger buffer. Returns -1 on error (bad handle/args, analyzer exception).
// 0 means "no analysis" (unknown word with no guess).
//
// ob_lang_spell checks one word (as written, case matters: "tallinn" is wrong,
// "Tallinn" right). Returns 1 = correct, 0 = misspelled, <0 = error. For a
// misspelled word `out` receives up to OB_MAX_SUGGESTIONS suggestions, best
// first, separated by '\n' and NUL-terminated. If the suggestions do not fit
// (bytes needed >= out_len), returns -(needed + 2) and writes nothing: the
// caller retries with a buffer of at least `needed + 1` bytes. -1 = error.
// out may be NULL / out_len 0 when the caller only wants correct/incorrect
// (then 0 is returned for misspelled words without computing suggestions).
//
// Thread-safety: a handle is NOT thread-safe (Vabamorf keeps per-analyzer
// state). Callers must serialize calls per handle (OfficeBuddy uses a Mutex).
// Different handles may be used from different threads. We intentionally never
// call FSCInit(): with no thread-local string pool, Vabamorf's string class
// falls back to plain malloc/free, which makes it safe to call a handle from
// whichever thread holds the mutex (pool blocks are thread-bound otherwise).

#include "../vendor/lib/fsc/fsc.h"
#include "../vendor/lib/etana/etmrf.h"
#include "../vendor/lib/proof/proof.h"

#include <string>
#include <vector>
#include <cstring>

#if defined(_WIN32)
#define OB_EXPORT extern "C" __declspec(dllexport)
#else
#define OB_EXPORT extern "C" __attribute__((visibility("default")))
#endif

namespace {

struct Analyzer {
    CLinguistic ling;
};

std::string to_utf8(const CFSWString& w) {
    CFSAString a = FSStrWtoA(w, FSCP_UTF8);
    return std::string((const char*)a, (size_t)a.GetLength());
}

CFSWString from_utf8(const std::string& s) {
    return FSStrAtoW(CFSAString(s.c_str()), FSCP_UTF8);
}

void push_unique(std::vector<std::string>& out, const std::string& s) {
    if (s.empty()) return;
    for (const auto& e : out) {
        if (e == s) return;
    }
    out.push_back(s);
}

// Vabamorf marks compound boundaries with '_' and derivation suffix
// boundaries with '='; '+' separates stem and ending in stem mode.
std::string strip_markers(const std::string& s) {
    std::string r;
    r.reserve(s.size());
    for (char c : s) {
        if (c != '_' && c != '=' && c != '+') r.push_back(c);
    }
    return r;
}

std::vector<std::string> split_compound(const std::string& root) {
    std::vector<std::string> parts;
    size_t start = 0;
    while (true) {
        size_t pos = root.find('_', start);
        std::string p = root.substr(start, pos == std::string::npos ? std::string::npos : pos - start);
        p = strip_markers(p);
        if (!p.empty()) parts.push_back(p);
        if (pos == std::string::npos) break;
        start = pos + 1;
    }
    return parts;
}

size_t utf8_len(const std::string& s) {
    size_t n = 0;
    for (unsigned char c : s) {
        if ((c & 0xC0) != 0x80) n++;
    }
    return n;
}

size_t common_prefix(const std::string& a, const std::string& b) {
    size_t i = 0;
    while (i < a.size() && i < b.size() && a[i] == b[i]) i++;
    return i;
}

std::vector<std::string> lemmas_of(CLinguistic& ling, const std::string& word, bool guess);

// Best lemma for a non-final compound component, or "" if none is plausible.
std::string part_lemma(CLinguistic& ling, const std::string& part) {
    std::vector<std::string> cands;
    for (const auto& r : lemmas_of(ling, part, false)) {
        if (r.find('_') == std::string::npos) push_unique(cands, strip_markers(r));
    }
    // "pidamis" (compound form of "pidamine") is not a word by itself, but
    // its genitive "pidamise" is.
    if (cands.empty() && !part.empty() && part.back() == 's') {
        for (const auto& r : lemmas_of(ling, part + "e", false)) {
            if (r.find('_') == std::string::npos) push_unique(cands, strip_markers(r));
        }
    }
    size_t need = part.size() > 5 ? part.size() - 2 : 3;
    for (const auto& c : cands) {
        if (common_prefix(c, part) >= need) return c;
    }
    return std::string();
}

std::vector<std::string> lemmas_of(CLinguistic& ling, const std::string& word, bool guess) {
    std::vector<std::string> roots;
    ling.m_bGuess = guess;
    CFSArray<CMorphInfo> infos = ling.Analyze(from_utf8(word));
    for (INTPTR i = 0; i < infos.GetSize(); i++) {
        std::string root = to_utf8(infos[i].m_szRoot);
        // Like EstNLTK: verb lemmas are given in the -ma infinitive ("pidama").
        if (infos[i].m_cPOS == L'V' && !root.empty()) root += "ma";
        push_unique(roots, root);
    }
    return roots;
}

}  // namespace

OB_EXPORT int ob_lang_abi_version(void) { return 1; }

OB_EXPORT void* ob_lang_open(const char* data_dir) {
    if (!data_dir) return nullptr;
    Analyzer* a = nullptr;
    try {
        std::string path(data_dir);
        if (!path.empty() && path.back() != '/' && path.back() != '\\') path += "/";
        path += "et.dct";
        a = new Analyzer();
#if defined(_WIN32)
        // The Vabamorf build uses the "MultiByte" (ANSI) character set, so
        // file names are in the active code page. Convert UTF-8 -> ANSI.
        CFSFileName fname = FSStrWtoA(FSStrAtoW(CFSAString(path.c_str()), FSCP_UTF8), FSCP_ACP);
#else
        CFSFileName fname(path.c_str());
#endif
        a->ling.Open(fname);
        a->ling.m_bStem = false;  // lemma output
        a->ling.m_bAbbrevations = true;
        a->ling.m_bRomanNumerals = false;
        return a;
    } catch (...) {
        delete a;
        return nullptr;
    }
}

OB_EXPORT int ob_lang_terms(void* handle, const char* token, char* out, int out_len) {
    if (!handle || !token) return -1;
    Analyzer* a = static_cast<Analyzer*>(handle);
    try {
        std::string word(token);
        if (word.empty()) return 0;
        std::vector<std::string> roots = lemmas_of(a->ling, word, false);
        if (roots.empty()) roots = lemmas_of(a->ling, word, true);

        std::vector<std::string> lemmas, parts;
        for (const auto& root : roots) {
            push_unique(lemmas, strip_markers(root));
            std::vector<std::string> comp = split_compound(root);
            if (comp.size() < 2) continue;
            for (size_t i = 0; i < comp.size(); i++) {
                const std::string& part = comp[i];
                // The last component is already in lemma form.
                if (i + 1 == comp.size()) {
                    if (utf8_len(part) >= 3) push_unique(parts, part);
                    continue;
                }
                // Earlier components are in a stem/genitive form ("raamatu",
                // "pidamis"). Lemmatize them on their own, but only accept a
                // lemma that looks like the same word (shared prefix), because
                // short parts are ambiguous: "koos" -> "kubu", "tal" -> "tema".
                std::string lemma = part_lemma(a->ling, part);
                if (!lemma.empty() && utf8_len(lemma) >= 3) {
                    push_unique(parts, lemma);
                } else if (utf8_len(part) >= 4) {
                    push_unique(parts, part);
                }
            }
        }

        std::string joined;
        for (const auto& s : lemmas) {
            if (!joined.empty()) joined.push_back('\n');
            joined += s;
        }
        for (const auto& s : parts) {
            bool dup = false;
            for (const auto& l : lemmas) dup = dup || l == s;
            if (dup) continue;
            if (!joined.empty()) joined.push_back('\n');
            joined.push_back('+');
            joined += s;
        }
        int need = (int)joined.size();
        if (out && need < out_len) {
            memcpy(out, joined.data(), joined.size());
            out[need] = '\0';
        }
        return need;
    } catch (...) {
        return -1;
    }
}

OB_EXPORT int ob_lang_spell(void* handle, const char* word, char* out, int out_len) {
    if (!handle || !word) return -1;
    Analyzer* a = static_cast<Analyzer*>(handle);
    try {
        std::string w(word);
        if (w.empty()) return 1;
        CFSWString ww = from_utf8(w);
        if (a->ling.SpellWord(ww) == SPL_NOERROR) return 1;
        if (!out || out_len <= 0) return 0;
        const int OB_MAX_SUGGESTIONS = 5;
        CFSWStringArray sugg = a->ling.Suggest(ww, false);
        std::vector<std::string> uniq;
        for (INTPTR i = 0; i < sugg.GetSize() && (int)uniq.size() < OB_MAX_SUGGESTIONS; i++) {
            std::string s = to_utf8(sugg[i]);
            if (s != w) push_unique(uniq, s);
        }
        std::string joined;
        for (const auto& s : uniq) {
            if (!joined.empty()) joined.push_back('\n');
            joined += s;
        }
        int need = (int)joined.size();
        if (need >= out_len) return -(need + 2);
        memcpy(out, joined.data(), joined.size());
        out[need] = '\0';
        return 0;
    } catch (...) {
        return -1;
    }
}

OB_EXPORT void ob_lang_close(void* handle) {
    if (!handle) return;
    try {
        delete static_cast<Analyzer*>(handle);
    } catch (...) {
    }
}

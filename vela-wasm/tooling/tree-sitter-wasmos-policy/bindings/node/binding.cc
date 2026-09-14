#include <napi.h>

typedef struct TSLanguage TSLanguage;

extern "C" TSLanguage *tree_sitter_wasmos_policy();

// Wrap the language handle in a NAPI external so the JS side can hand it
// to `parser.setLanguage(...)`. Matches the shape every other
// tree-sitter grammar package exports.
Napi::Object Init(Napi::Env env, Napi::Object exports) {
    exports["name"] = Napi::String::New(env, "wasmos_policy");
    auto language = Napi::External<TSLanguage>::New(env, tree_sitter_wasmos_policy());
    exports["language"] = language;
    return exports;
}

NODE_API_MODULE(tree_sitter_wasmos_policy_binding, Init)

//! tests/api.rs checks the listed façade and Unix-client signatures, constructs every current Error
//! variant, and checks typed access to the public diagnostics fields. Its checks do not cover every
//! re-exported function or every type change accepted by Rust coercions. A change these checks
//! catch fails to compile here, so it is made deliberately, with a version bump. Not checked here:
//! the re-exported `ReviewFile`, `InputSeal` and `RankedFile` (Deep-Diff-Forge's own model types,
//! which change only with the review document's schema version), the re-exported `exit` module
//! beyond `exit::lookup` and `exit::EXIT_CODES`, and what any function does (the other tests hold
//! that).
use deep_diff_forge_sdk::{
    CutFile, DIAGNOSTICS_SCHEMA, Diagnostic, Diagnostics, DiagnosticsCounts, DiagnosticsJudge,
    DiagnosticsTool, Error, Guards, InputSeal, MAX_NAMED_MEMBERS, RankedFile, Review, ReviewFile,
    diagnostics, exit, rank, review,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn public_signatures_are_pinned() {
    let _: fn(&str, Guards) -> Result<Review, Error> = review;
    let _: fn(&Review) -> Vec<RankedFile> = rank;
    let _: fn(&Review) -> Diagnostics = diagnostics;
    let _: fn(&str) -> Result<Diagnostics, Error> = Diagnostics::from_json;
    let _: fn(&Diagnostics) -> &str = Diagnostics::to_json;
    let _: fn(&Review) -> String = Review::to_json;
    let _: fn(&Review) -> &[ReviewFile] = Review::files;
    let _: fn(&Review) -> &InputSeal = Review::seal;
    let _: fn() -> Guards = Guards::none;
    let _: fn() -> Guards = Guards::all;
    let _: fn(Guards) -> Guards = Guards::require_files;
    let _: fn(Guards) -> Guards = Guards::require_hunks;
    let _: fn(&Error) -> i32 = Error::exit_code;
    let _: fn(&str, i32) -> Option<&'static exit::ExitCode> = exit::lookup;
    let _: &[exit::ExitCode] = exit::EXIT_CODES;
    let _: &str = DIAGNOSTICS_SCHEMA;
    let _: usize = MAX_NAMED_MEMBERS;
    #[cfg(unix)]
    {
        use deep_diff_forge_sdk::Client;
        let _: fn(&Path) -> Client = Client::at;
        let _: fn(&Client, &str, &Value) -> Result<Value, Error> = Client::call;
        let _: fn(&Client, &str, Guards, Option<usize>) -> Result<Diagnostics, Error> =
            Client::diagnostics;
    }
    let _ = (Path::new("."), Value::Null);
}

/// Every `Error` variant, built with a payload of its exact type: a variant renamed, removed or
/// given another payload type fails to compile here (register KI-273; before, `Transport(String)`
/// could take another payload type and every SDK test still passed).
#[test]
fn every_error_payload_is_pinned() {
    let all = [
        Error::Parse(String::new()),
        Error::Refused(""),
        Error::Rpc {
            code: 0_i64,
            message: String::new(),
        },
        Error::Transport(String::new()),
        Error::ProtocolTooOld {
            daemon: 0_u32,
            needed: 0_u32,
            method: "",
        },
        Error::UnknownMembers {
            pages: 0_usize,
            members: Vec::<String>::new(),
        },
        Error::Document {
            pages: 0_usize,
            problem: "",
        },
    ];
    // Error is #[non_exhaustive]: callers keep a wildcard arm.
    let describe = |e: &Error| match e {
        Error::Parse(_) => "parse",
        Error::Refused(_) => "refused",
        Error::Rpc { .. } => "rpc",
        Error::Transport(_) => "transport",
        Error::ProtocolTooOld { .. } => "protocol too old",
        Error::UnknownMembers { .. } => "unknown members",
        Error::Document { .. } => "document",
        _ => "other",
    };
    assert_eq!(
        all.iter().map(describe).collect::<Vec<_>>(),
        [
            "parse",
            "refused",
            "rpc",
            "transport",
            "protocol too old",
            "unknown members",
            "document"
        ]
    );
}

/// Typed access to every public field of the diagnostics model, read through a reference: a field
/// renamed, removed or given a type that does not dereference to the checked one fails to compile
/// here (register KI-273); these are coercion sites, so `Box<u64>` for `u64` still compiles.
fn diagnostics_model_fields(d: &Diagnostics) -> usize {
    let _: (&String, &DiagnosticsTool, &DiagnosticsJudge) = (&d.input_sha256, &d.tool, &d.judge);
    let _: (&DiagnosticsCounts, &Vec<CutFile>) = (&d.counts, &d.cut);
    let _: (&Vec<Diagnostic>, &BTreeMap<String, String>) = (&d.diagnostics, &d.texts);
    let _: (&String, &String, &String) = (&d.tool.name, &d.tool.version, &d.tool.scorer_sha256);
    let _: (&String, &Option<String>) = (&d.judge.state, &d.judge.ranker_sha256);
    let c = &d.counts;
    let _: [&u64; 5] = [&c.files, &c.diagnostics, &c.agent, &c.person, &c.cut_files];
    for cut in &d.cut {
        let _: (&String, &u64) = (&cut.path, &cut.rows_kept);
    }
    for x in &d.diagnostics {
        let _: [&String; 8] = [
            &x.key,
            &x.code,
            &x.label,
            &x.class,
            &x.path,
            &x.anchor,
            &x.reading,
            &x.audience,
        ];
        let _: (&Option<String>, &Option<u64>, &u64) = (&x.side, &x.line, &x.occurrence);
        let _: (&Option<Vec<String>>, &Vec<String>, &Vec<String>) =
            (&x.cases, &x.repairs, &x.not_accepted);
        let _: (&Option<bool>, &Option<bool>) = (&x.test_likely, &x.judge_sees);
    }
    d.diagnostics.len()
}

#[test]
fn every_diagnostics_model_field_is_pinned() {
    let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+unsafe { f() }\n";
    let document = diagnostics(&review(patch, Guards::none()).unwrap());
    assert!(diagnostics_model_fields(&document) > 0);
}

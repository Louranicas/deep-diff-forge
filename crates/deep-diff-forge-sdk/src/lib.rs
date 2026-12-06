// Module index: docs/ARCHITECTURE.md#crates-as-built-030
// DDF slice C: the stable Rust facade. Design/status: docs/ROADMAP.md#status-2026-10-26.
//! The stable Rust interface to Deep-Diff-Forge.
//!
//! Everything here is a thin layer over the crates the CLI and the daemon use, so an SDK caller gets
//! exactly their answers:
//!
//! - [`review`] parses a patch under the input contracts ([`Guards`]) and returns a [`Review`]
//!   whose [`Review::to_json`] is the `deep-diff-forge.review.v0` document
//!   `deep-diff-forge --stdin-patch --json` prints for the same bytes.
//! - [`rank`] orders a review's files by review risk.
//! - [`diagnostics`] locates every label of the ranking: the `deep-diff-forge.diagnostics.v0`
//!   document `--stdin-patch --diagnostics --json` prints, as the typed [`Diagnostics`].
//! - [`exit`] is the exit-code registry the CLI uses.
//! - `Client` (Unix only) calls a running daemon over its Unix socket; `Client::diagnostics`
//!   fetches a diagnostics document from a daemon of engine protocol 3 page by page.
//!
//! **Stability.** The SDK owns [`Guards`], [`Review`] and [`Error`]: the first two are opaque, and
//! [`Error`] is `#[non_exhaustive]`, so they can grow without breaking callers. [`ReviewFile`],
//! [`InputSeal`] and [`RankedFile`] are Deep-Diff-Forge's own model types, re-exported as the
//! review document's Rust form; they change only with that document's schema version.
//! `tests/api.rs` checks the listed façade and Unix-client signatures, constructs every current
//! [`Error`] variant, and checks typed access to the public diagnostics fields; its checks do not
//! cover every re-exported function or every type change accepted by Rust coercions. The review,
//! rank and exit functions build on every platform: only `Client` needs Unix.

use std::fmt;

pub use deep_diff_forge_core::exit;
pub use deep_diff_forge_core::{InputSeal, ReviewFile};
pub use deep_diff_forge_graph::RankedFile;

mod diagnostics;
pub use diagnostics::{
    CutFile, DIAGNOSTICS_SCHEMA, Diagnostic, Diagnostics, DiagnosticsCounts, DiagnosticsJudge,
    DiagnosticsTool, MAX_NAMED_MEMBERS,
};

/// Which input contracts [`review`] applies: `Guards::none()`, then `require_files` and
/// `require_hunks`, as the CLI's `--require-files` and `--require-hunks`. There is no `Default`:
/// a caller names the contracts it means, starting from [`Guards::none`] or [`Guards::all`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guards(deep_diff_forge_patch::InputGuards);

impl Guards {
    /// No contract: any patch that parses is reviewed, even an empty one.
    #[must_use]
    pub fn none() -> Self {
        Self(deep_diff_forge_patch::InputGuards {
            files: false,
            hunks: false,
        })
    }

    /// Both contracts, as a gate should apply them.
    #[must_use]
    pub fn all() -> Self {
        Self::none().require_files().require_hunks()
    }

    /// Refuse a patch with 0 files.
    #[must_use]
    pub fn require_files(mut self) -> Self {
        self.0.files = true;
        self
    }

    /// Refuse a patch with 0 hunks or 0 changed lines.
    #[must_use]
    pub fn require_hunks(mut self) -> Self {
        self.0.hunks = true;
        self
    }
}

/// Why a call into the SDK did not produce its result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The patch could not be parsed (CLI exit 4, daemon error 4).
    Parse(String),
    /// A well-formed patch broke a contract the caller required (CLI exit 7, daemon error 7).
    Refused(&'static str),
    /// The daemon answered with a JSON-RPC error.
    Rpc { code: i64, message: String },
    /// The daemon could not be reached, or its answer was not a valid response to the request.
    Transport(String),
    /// The daemon speaks an engine protocol older than the method needs (an answer of error 2 to
    /// `engine.initialize` with that protocol, or -32601 for the method). Nothing is built in its
    /// place from what the older daemon can answer.
    ProtocolTooOld {
        /// The newest protocol the daemon speaks.
        daemon: u32,
        /// The protocol the method needs.
        needed: u32,
        /// The method.
        method: &'static str,
    },
    /// The daemon's diagnostics pages carry members this SDK's model does not know (a newer
    /// schema of `v0`, whose members are only added): their bytes cannot be rebuilt by this
    /// version of the SDK, so the document cannot be checked against `document_sha256` and is not
    /// returned. Upgrade the SDK. `members` are their names (`tool.build`, `diagnostics[].x`),
    /// escaped, at most [`MAX_NAMED_MEMBERS`] of them, each cut to 64 bytes.
    UnknownMembers {
        /// The pages read.
        pages: usize,
        /// The members' names, escaped and bounded.
        members: Vec<String>,
    },
    /// A diagnostics document, or the pages a daemon sent of one, broke its contract: `problem`
    /// names how, at page `pages` (0 for a document given to [`Diagnostics::from_json`]).
    Document {
        /// The page at which the call ended, counting from 1.
        pages: usize,
        /// What was wrong; a fixed sentence that holds no text of the patch.
        problem: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(message) => write!(f, "patch parse failed: {message}"),
            Self::Refused(reason) => write!(f, "refused: {reason}"),
            Self::Rpc { code, message } => write!(f, "daemon error {code}: {message}"),
            Self::Transport(message) => write!(f, "daemon transport failed: {message}"),
            Self::ProtocolTooOld {
                daemon,
                needed,
                method,
            } if daemon < needed => write!(
                f,
                "protocol too old: {method} needs engine protocol {needed}; the daemon speaks {daemon}"
            ),
            Self::ProtocolTooOld { daemon, method, .. } => write!(
                f,
                "protocol too old: the daemon reported engine protocol {daemon} and does not know {method}"
            ),
            Self::UnknownMembers { members, .. } => write!(
                f,
                "the daemon's diagnostics document has members this SDK does not know ({}): this SDK version cannot rebuild its bytes, so the document cannot be checked against document_sha256; upgrade the SDK",
                members.join(", ")
            ),
            Self::Document { pages: 0, problem } => {
                write!(f, "not a {DIAGNOSTICS_SCHEMA} document: {problem}")
            }
            Self::Document { pages, problem } => {
                write!(
                    f,
                    "the daemon's diagnostics pages failed at page {pages}: {problem}"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The CLI exit code (engine family) this error corresponds to. A daemon's domain errors keep
    /// their meaning: error 3 is an I/O or encoding failure, error 4 invalid input and error 7 a
    /// refused contract, as on the CLI (council sdc1). Every other daemon error (-32700, -32600,
    /// -32601, -32602, 1, 2, 8 or any other code), a transport failure and the paging errors are 6,
    /// the daemon failed: a daemon's -32602 (invalid params) is 6, where the CLI refuses an
    /// argument it does not understand with 2 (register KI-060).
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Rpc { code, .. } if *code == i64::from(exit::IO) => exit::IO,
            Self::Parse(_) => exit::INVALID_INPUT,
            Self::Refused(_) => exit::INPUT_CONTRACT_REFUSED,
            Self::Rpc { code, .. } if *code == i64::from(exit::INVALID_INPUT) => {
                exit::INVALID_INPUT
            }
            Self::Rpc { code, .. } if *code == i64::from(exit::INPUT_CONTRACT_REFUSED) => {
                exit::INPUT_CONTRACT_REFUSED
            }
            Self::Rpc { .. }
            | Self::Transport(_)
            | Self::ProtocolTooOld { .. }
            | Self::UnknownMembers { .. }
            | Self::Document { .. } => exit::DAEMON_OR_TERMINAL,
        }
    }
}

/// A parsed patch, sealed over the exact bytes it was parsed from.
#[derive(Debug, Clone)]
pub struct Review(deep_diff_forge_patch::SealedReview);

impl Review {
    /// The files, hunks and lines of the patch.
    #[must_use]
    pub fn files(&self) -> &[ReviewFile] {
        self.0.files()
    }

    /// The digest of the input bytes and the tool version that read them.
    #[must_use]
    pub fn seal(&self) -> &InputSeal {
        self.0.seal()
    }

    /// The `deep-diff-forge.review.v0` document, byte for byte what the CLI prints for the same
    /// patch.
    #[must_use]
    pub fn to_json(&self) -> String {
        self.0.to_json()
    }
}

/// Parse `patch` and apply the requested input contracts, as `--stdin-patch` does.
///
/// # Errors
///
/// [`Error::Parse`] for a patch that does not parse (a `&str` is UTF-8, so the lossy-header
/// refusal, exit 3, cannot arise here); [`Error::Refused`] for one that breaks a contract in
/// `guards`.
pub fn review(patch: &str, guards: Guards) -> Result<Review, Error> {
    // The one parse → guard → seal path shared with the CLI and the daemon (anchor C-05).
    deep_diff_forge_patch::SealedReview::new(patch.as_bytes(), guards.0, env!("CARGO_PKG_VERSION"))
        .map(Review)
        .map_err(|error| match error {
            deep_diff_forge_patch::ReviewError::Parse(e) => Error::Parse(e.to_string()),
            deep_diff_forge_patch::ReviewError::Refused(reason) => Error::Refused(reason),
        })
}

/// The review's files ordered by review risk (the daemon's `diff.plan`).
#[must_use]
pub fn rank(review: &Review) -> Vec<RankedFile> {
    deep_diff_forge_graph::rank(review.files())
}

/// The `deep-diff-forge.diagnostics.v0` document of `review`, in process: the builder's bytes,
/// what `--stdin-patch --diagnostics --json` prints for the same patch, and their model. Its
/// `judge` is `unknown`: no judge runs here.
///
/// # Panics
/// Only if the builder wrote a document the model cannot read, which
/// `the_model_reads_the_builders_document_and_writes_its_bytes` holds against.
#[must_use]
pub fn diagnostics(review: &Review) -> Diagnostics {
    let ranked = rank(review);
    let bytes = deep_diff_forge_graph::diagnostics(review.seal(), &ranked).to_json();
    // The builder writes the schema the reader reads; a test holds the two together.
    Diagnostics::from_json(&bytes).expect("the builder writes deep-diff-forge.diagnostics.v0")
}

#[cfg(unix)]
pub use client::Client;

#[cfg(unix)]
mod client {
    use super::{Error, parse_response};
    use serde_json::Value;
    use std::path::Path;

    /// A client for a running `deep-diff-forge daemon`. Each call is one request on a fresh
    /// connection, under the daemon's own size and time limits.
    #[derive(Debug, Clone)]
    pub struct Client {
        location: deep_diff_forge_daemon::SocketLocation,
    }

    impl Client {
        /// A client for the daemon listening at `socket`.
        #[must_use]
        pub fn at(socket: &Path) -> Self {
            Self {
                location: deep_diff_forge_daemon::SocketLocation::at(socket),
            }
        }

        /// Call `method` with `params` (an object, or null) and return its result.
        ///
        /// # Errors
        ///
        /// [`Error::Rpc`] when the daemon answers with an error; [`Error::Transport`] when it
        /// cannot be reached or its answer is not a valid response to this request.
        pub fn call(&self, method: &str, params: &Value) -> Result<Value, Error> {
            const ID: i64 = 1;
            let line =
                serde_json::json!({"jsonrpc": "2.0", "id": ID, "method": method, "params": params})
                    .to_string();
            let answer = deep_diff_forge_daemon::request(&self.location, &line)
                .map_err(|e| Error::Transport(e.to_string()))?;
            parse_response(&answer, ID)
        }

        /// The `deep-diff-forge.diagnostics.v0` document of `patch` from the daemon (engine
        /// protocol 3, `diff.diagnostics`), `guards` as its `require_files` and
        /// `require_hunks`, in pages of at most `max_bytes` (the daemon's default when `None`).
        ///
        /// It sends `engine.initialize` with protocol 3 once for the call, then follows the
        /// cursors, each request on its own connection as every call is. The pages must keep one
        /// `total` and one `document_sha256`, each must start where the last ended and hold a
        /// diagnostic, no cursor may come back, and the cursors must end with the document: at
        /// most `total` pages (one for an empty document), with `total` no more than the patch's
        /// length in bytes. The document is rebuilt from the pages in the documented byte form
        /// and returned only when its bytes hash to `document_sha256`.
        ///
        /// # Errors
        ///
        /// [`Error::ProtocolTooOld`] for a daemon of protocol 2 or older, which is never worked
        /// around; [`Error::Document`] for pages that break the contract above; [`Error::Rpc`]
        /// for the daemon's refusals, each message as it came (the SDK cuts nothing from it;
        /// `diff.diagnostics` words a parse failure with where the patch failed and none of its
        /// text); [`Error::Transport`] as for [`Client::call`].
        pub fn diagnostics(
            &self,
            patch: &str,
            guards: crate::Guards,
            max_bytes: Option<usize>,
        ) -> Result<crate::Diagnostics, Error> {
            crate::diagnostics::fetch(patch, guards, max_bytes, |method, params| {
                self.call(method, params)
            })
        }
    }
}

/// Validate a JSON-RPC 2.0 response to request `id` and take its result: the version, the id and
/// the error object's shape are all checked, so an unrelated or malformed answer is never taken
/// for this call's (council sdc1). Only `Client` and the tests use it, so non-Unix builds omit it.
#[cfg(any(unix, test))]
fn parse_response(answer: &str, id: i64) -> Result<serde_json::Value, Error> {
    use serde_json::Value;
    let bad = |what: &str| Error::Transport(format!("not a valid response: {what}"));
    let mut response: Value =
        serde_json::from_str(answer.trim()).map_err(|e| bad(&e.to_string()))?;
    if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(bad("jsonrpc is not \"2.0\""));
    }
    // An invalid request is answered with id null (JSON-RPC 2.0 §5); one request per exchange makes
    // that error this call's, so only an error may carry it.
    let null_error = response.get("id") == Some(&Value::Null) && response.get("result").is_none();
    if response.get("id").and_then(Value::as_i64) != Some(id) && !null_error {
        return Err(bad(&format!("its id is not {id}")));
    }
    match (
        response.get_mut("result").map(Value::take),
        response.get("error"),
    ) {
        (Some(result), None) => Ok(result),
        (None, Some(error)) => match (
            error.get("code").and_then(Value::as_i64),
            error.get("message").and_then(Value::as_str),
        ) {
            (Some(code), Some(message)) => Err(Error::Rpc {
                code,
                message: message.to_owned(),
            }),
            _ => Err(bad("the error has no integer code and string message")),
        },
        _ => Err(bad("it must have exactly one of result and error")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n-a\n+b\n";

    #[test]
    fn review_seals_the_bytes_and_applies_the_contracts() {
        let review = review(PATCH, Guards::all()).unwrap();
        assert_eq!(review.files().len(), 1);
        assert!(
            review
                .to_json()
                .contains("\"schema\": \"deep-diff-forge.review.v0\"")
        );
        assert_eq!(
            review.seal(),
            &InputSeal::of(PATCH.as_bytes(), env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(rank(&review).len(), 1);
        assert_eq!(
            super::review("", Guards::all()).unwrap_err(),
            Error::Refused("0 files in input (--require-files)")
        );
        assert_eq!(
            super::review("", Guards::none().require_hunks()).unwrap_err(),
            Error::Refused("0 hunks in input (--require-hunks)")
        );
        assert!(super::review("", Guards::none().require_files()).is_err());
        assert!(
            super::review(
                "diff --git a/x b/x\nold mode 100644\nnew mode 100755\n",
                Guards::none().require_files()
            )
            .is_ok()
        );
        // A literal U+FFFD is valid UTF-8, not a lossy decode: the path is exact.
        assert!(
            super::review(
                "--- a/caf\u{fffd}\n+++ b/caf\u{fffd}\n@@ -1 +1 @@\n-a\n+b\n",
                Guards::none()
            )
            .is_ok()
        );
        assert!(super::review("", Guards::none()).is_ok());
        let err = super::review("--- a/x\n+++ b/x\n+stray\n", Guards::all()).unwrap_err();
        assert!(matches!(err, Error::Parse(_)), "{err}");
    }

    /// The daemon's domain codes for a parse failure and a refused contract are the CLI's exit
    /// codes, which is what lets `Error::exit_code` match them by the registry's names.
    #[cfg(unix)]
    #[test]
    fn the_daemons_domain_codes_are_the_cli_exit_codes() {
        use deep_diff_forge_daemon::{INPUT_CONTRACT_REFUSED, PATCH_PARSE_FAILED};
        assert_eq!(PATCH_PARSE_FAILED, i64::from(exit::INVALID_INPUT));
        assert_eq!(
            INPUT_CONTRACT_REFUSED,
            i64::from(exit::INPUT_CONTRACT_REFUSED)
        );
    }

    #[test]
    fn errors_map_to_the_registry_and_read_well() {
        assert_eq!(Error::Parse("x".into()).exit_code(), 4);
        assert_eq!(
            Error::Rpc {
                code: 3,
                message: "m".into()
            }
            .exit_code(),
            3
        );
        assert_eq!(Error::Refused("r").exit_code(), 7);
        assert_eq!(
            Error::Rpc {
                code: 4,
                message: "m".into()
            }
            .exit_code(),
            4
        );
        assert_eq!(
            Error::Rpc {
                code: 7,
                message: "m".into()
            }
            .exit_code(),
            7
        );
        assert_eq!(
            Error::Rpc {
                code: 1,
                message: "m".into()
            }
            .exit_code(),
            6
        );
        assert_eq!(Error::Transport("t".into()).exit_code(), 6);
        // Register KI-060: every daemon error but 3, 4 and 7 is 6, as the reference states.
        for code in [
            -32700, -32600, -32601, -32602, -32000, 0, 1, 2, 5, 6, 8, 101,
        ] {
            let error = Error::Rpc {
                code,
                message: "m".into(),
            };
            assert_eq!(error.exit_code(), 6, "daemon error {code}");
        }
        assert_eq!(Error::Refused("0 files").to_string(), "refused: 0 files");
        assert_eq!(
            Error::Parse("p".into()).to_string(),
            "patch parse failed: p"
        );
        assert_eq!(
            Error::Rpc {
                code: 4,
                message: "m".into()
            }
            .to_string(),
            "daemon error 4: m"
        );
        assert_eq!(
            Error::Transport("t".into()).to_string(),
            "daemon transport failed: t"
        );
        let old = Error::ProtocolTooOld {
            daemon: 2,
            needed: 3,
            method: "diff.diagnostics",
        };
        assert_eq!(old.exit_code(), 6);
        assert_eq!(
            old.to_string(),
            "protocol too old: diff.diagnostics needs engine protocol 3; the daemon speaks 2"
        );
        let claimed = Error::ProtocolTooOld {
            daemon: 3,
            needed: 3,
            method: "diff.diagnostics",
        };
        assert_eq!(
            claimed.to_string(),
            "protocol too old: the daemon reported engine protocol 3 and does not know diff.diagnostics"
        );
        let newer = Error::UnknownMembers {
            pages: 2,
            members: vec!["future".into(), "tool.build".into()],
        };
        assert_eq!(newer.exit_code(), 6);
        assert_eq!(
            newer.to_string(),
            "the daemon's diagnostics document has members this SDK does not know (future, tool.build): this SDK version cannot rebuild its bytes, so the document cannot be checked against document_sha256; upgrade the SDK"
        );
        let pages = Error::Document {
            pages: 3,
            problem: "a cursor came back",
        };
        assert_eq!(pages.exit_code(), 6);
        assert_eq!(
            pages.to_string(),
            "the daemon's diagnostics pages failed at page 3: a cursor came back"
        );
    }

    #[test]
    fn responses_are_validated_before_they_are_believed() {
        assert_eq!(
            parse_response(r#"{"jsonrpc":"2.0","id":1,"result":{"a":1}}"#, 1).unwrap()["a"],
            1
        );
        assert_eq!(
            parse_response(
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":7,"message":"refused: x"}}"#,
                1
            ),
            Err(Error::Rpc {
                code: 7,
                message: "refused: x".into()
            })
        );
        // An invalid request is answered with id null (JSON-RPC 2.0 §5): still the daemon's error.
        assert_eq!(
            parse_response(
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"bad method"}}"#,
                1
            ),
            Err(Error::Rpc {
                code: -32600,
                message: "bad method".into()
            })
        );
        for bad in [
            r#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
            r#"{"jsonrpc":"2.0","error":{"code":-32600,"message":"no id at all"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":4,"message":"other call"}}"#,
            r#"{"jsonrpc":"1.0","id":1,"result":{}}"#,
            r#"{"id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"message":"no code"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":4}}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":"m"}}"#,
            "not json",
        ] {
            assert!(
                matches!(parse_response(bad, 1), Err(Error::Transport(_))),
                "{bad}"
            );
        }
    }

    /// Patches whose documents hold every optional member and escape: a hidden character in a
    /// path, a bidi line (`hazardous_text` with `cases`), a panic (`test_likely`), a file cut at
    /// 32 rows, a quote and a backslash in a path, and no change at all.
    fn model_patches() -> Vec<String> {
        use std::fmt::Write as _;
        let mut cut = String::from(
            "diff --git a/c.rs b/c.rs\nnew file mode 100644\n--- /dev/null\n+++ b/c.rs\n@@ -0,0 +1,40 @@\n",
        );
        for i in 0..40 {
            let _ = writeln!(cut, "+std::process::Command::new(\"p{i}\");");
        }
        vec![
            String::new(),
            PATCH.to_owned(),
            cut,
            "--- a/s\u{200b}\\q\".rs\n+++ b/s\u{200b}\\q\".rs\n@@ -1 +1 @@\n-a\n+unsafe { f() } // \u{202e}\n".to_owned(),
            "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,3 @@\n fn f() {\n+    g().unwrap();\n }\n".to_owned(),
        ]
    }

    /// F5b: the model reads the builder's document, and its writer writes the builder's bytes
    /// back from the model: one byte form, as `docs/reference/diagnostics.md` states it. A
    /// document with `judge_sees` (a judge that differs) is read and written as well.
    #[test]
    fn the_model_reads_the_builders_document_and_writes_its_bytes() {
        let mut seen = [false; 4];
        for patch in model_patches() {
            let review = review(&patch, Guards::none()).unwrap();
            let document = super::diagnostics(&review);
            let ranked = rank(&review);
            let builder = deep_diff_forge_graph::diagnostics(review.seal(), &ranked);
            assert_eq!(document.to_json(), builder.to_json());
            assert_eq!(
                diagnostics::write(&document),
                builder.to_json(),
                "{patch:?}"
            );
            let judged = builder.judged(deep_diff_forge_graph::Judge::Different {
                ranker_sha256: "f".repeat(64),
                signals: Vec::new(),
            });
            let model = Diagnostics::from_json(&judged.to_json()).unwrap();
            assert_eq!(diagnostics::write(&model), judged.to_json());
            for d in &document.diagnostics {
                seen[0] |= d.cases.is_some();
                seen[1] |= d.test_likely.is_some();
            }
            seen[2] |= !document.cut.is_empty();
            seen[3] |= model.diagnostics.iter().any(|d| d.judge_sees.is_some());
        }
        assert_eq!(seen, [true; 4], "a member the patches did not reach");
    }

    /// F5b: the reader follows the schema's stability rule: members it does not know, at the top,
    /// in `tool` and in a diagnostic, are ignored and the document still reads. Another schema
    /// or a missing member is refused, naming why without the document's text.
    #[test]
    fn a_member_the_model_does_not_know_still_reads() {
        let review = review(&model_patches()[2], Guards::none()).unwrap();
        let known = super::diagnostics(&review);
        let mut value: serde_json::Value = serde_json::from_str(known.to_json()).unwrap();
        value["future"] = serde_json::json!({"x": [1]});
        value["tool"]["build"] = serde_json::json!("y");
        value["diagnostics"][0]["future_member"] = serde_json::json!(true);
        let text = value.to_string();
        let read = Diagnostics::from_json(&text).unwrap();
        assert_eq!(read.diagnostics, known.diagnostics);
        assert_eq!(
            (read.tool.clone(), read.counts.clone()),
            (known.tool.clone(), known.counts.clone())
        );
        assert_eq!(read.to_json(), text);
        value["schema"] = serde_json::json!("deep-diff-forge.rank.v0");
        assert_eq!(
            Diagnostics::from_json(&value.to_string())
                .unwrap_err()
                .to_string(),
            "not a deep-diff-forge.diagnostics.v0 document: its schema is not deep-diff-forge.diagnostics.v0"
        );
        value["schema"] = serde_json::json!(DIAGNOSTICS_SCHEMA);
        value["diagnostics"][0]
            .as_object_mut()
            .unwrap()
            .remove("path");
        assert_eq!(
            Diagnostics::from_json(&value.to_string()).unwrap_err(),
            Error::Document {
                pages: 0,
                problem: "a member that is a string is missing or of another type"
            }
        );
        assert!(Diagnostics::from_json("not json").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_daemon_is_a_transport_error() {
        let client = Client::at(std::path::Path::new("/nonexistent/deep-diff-forge.sock"));
        assert!(matches!(
            client.call("daemon.health", &serde_json::Value::Null),
            Err(Error::Transport(_))
        ));
    }
}

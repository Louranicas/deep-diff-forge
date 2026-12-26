use serde_json::{Value, json};

/// Engine protocol version advertised by `engine.initialize`/`daemon.health`. Versions are
/// additive: version 1 adds `engine.methods`, `diff.compute` and negotiation, version 2
/// `daemon.metrics` and `findings.verify`, version 3 `diff.diagnostics`, and every earlier
/// method is unchanged, so a client that names any version up to this one is served.
pub const PROTOCOL_VERSION: u32 = 3;

/// JSON-RPC standard error code: invalid JSON was received.
pub const PARSE_ERROR: i64 = -32700;
/// JSON-RPC standard error code: the request object is invalid.
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC standard error code: the method does not exist.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC standard error code: invalid method parameters.
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC standard error code: internal error.
pub const INTERNAL_ERROR: i64 = -32603;
/// Domain error code: the requested session does not exist.
pub const SESSION_NOT_FOUND: i64 = 1;
/// Domain error code: a supplied patch could not be parsed.
pub const PATCH_PARSE_FAILED: i64 = 4;
/// Domain error code: a bounded daemon resource budget would be exceeded.
pub const RESOURCE_EXHAUSTED: i64 = 8;
/// Domain error code: the client asked for a protocol version this daemon does not speak.
pub const PROTOCOL_UNSUPPORTED: i64 = 2;
/// Domain error code: a well-formed patch broke a contract the caller required
/// (`require_files`, `require_hunks`); the same refusal as the CLI's exit 7.
pub const INPUT_CONTRACT_REFUSED: i64 = 7;
/// Git failed or was stopped while acquiring a change (`review.change`); the CLI's exit 3 (check the
/// environment: the repository, Git, its time limit).
pub const GIT_FAILED: i64 = 3;

/// A parsed JSON-RPC request. Missing optional fields default rather than
/// failing, so a terse client (`{"method":"daemon.health"}`) is accepted.
#[derive(Debug, Clone)]
pub struct Request {
    /// Protocol marker (`"2.0"`); defaulted when absent.
    pub jsonrpc: String,
    /// Correlation id, echoed in the response; `null` when absent.
    pub id: Value,
    /// Method name.
    pub method: String,
    /// Method parameters; `null` when absent.
    pub params: Value,
}

/// A structured RPC error (code + message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    /// Numeric error code.
    pub code: i64,
    /// Human-readable message.
    pub message: String,
}

impl RpcError {
    /// Construct an error. The message is cut to [`MAX_ERROR_MESSAGE_BYTES`], so every
    /// transport that carries it (the socket and the in-process MCP server) is bounded. Bug hunt
    /// 2026-11-01: the cut was only in [`error_response`], and the MCP server, which reads the
    /// message directly, answered a 600 KB `review_change` repo with a 900 KB tool error.
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        let message = message.into();
        let message = match bounded_message(&message) {
            std::borrow::Cow::Borrowed(_) => message,
            std::borrow::Cow::Owned(cut) => cut,
        };
        Self { code, message }
    }

    /// Method-not-found error for `method`.
    #[must_use]
    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("method not found: {method}"))
    }

    /// Invalid-params error with a reason.
    #[must_use]
    pub fn invalid_params(reason: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, reason.into())
    }
}

/// Parse one JSON-RPC request line.
///
/// # Errors
///
/// Invalid JSON is a [`PARSE_ERROR`]; valid JSON with an invalid JSON-RPC shape
/// is an [`INVALID_REQUEST`]. The protocol marker may be omitted for backwards
/// compatibility with the CLI's terse local requests, but when present it must
/// be exactly `"2.0"`.
pub fn parse_request(line: &str) -> Result<Request, RpcError> {
    let mut value: Value = serde_json::from_str(line).map_err(|e| {
        // A line that is the start of a pretty-printed object is the common framing mistake:
        // the server reads one JSON value per line (expert circle, Codex).
        let message = if e.is_eof() {
            format!(
                "{e}; each request must be one JSON value on one line (compact JSON, such as `jq -c`)"
            )
        } else {
            e.to_string()
        };
        RpcError::new(PARSE_ERROR, message)
    })?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| RpcError::new(INVALID_REQUEST, "request must be a JSON object"))?;

    let jsonrpc = match object.get("jsonrpc") {
        None => String::new(),
        Some(Value::String(version)) if version == "2.0" => version.clone(),
        Some(_) => {
            return Err(RpcError::new(
                INVALID_REQUEST,
                "jsonrpc must be exactly \"2.0\"",
            ));
        }
    };
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .filter(|method| !method.is_empty() && method.len() <= 256)
        .ok_or_else(|| {
            RpcError::new(
                INVALID_REQUEST,
                "method must be a non-empty string of at most 256 bytes",
            )
        })?
        .to_string();
    // Moved out, not cloned: `params` (a patch) or a string id can be most of the line, and a copy
    // of it was held beside the parsed line before admission (lane DS, DS-2: half of the 2.67 GB
    // a 79 MiB line of `[0,0,…]` reached was the copy of `params`).
    let id = object.remove("id").unwrap_or(Value::Null);
    if !matches!(id, Value::Null | Value::String(_) | Value::Number(_)) {
        return Err(RpcError::new(
            INVALID_REQUEST,
            "id must be a string, number, or null",
        ));
    }
    let params = object.remove("params").unwrap_or(Value::Null);
    if !matches!(params, Value::Null | Value::Object(_) | Value::Array(_)) {
        return Err(RpcError::new(
            INVALID_REQUEST,
            "params must be an object, array, or null",
        ));
    }

    Ok(Request {
        jsonrpc,
        id,
        method,
        params,
    })
}

/// Serialize a success response for `id` with `result`.
#[must_use]
pub fn success_response(id: &Value, result: Value) -> String {
    let mut object = serde_json::Map::new();
    object.insert("jsonrpc".to_string(), Value::from("2.0"));
    object.insert("id".to_string(), id.clone());
    object.insert("result".to_string(), result);
    Value::Object(object).to_string()
}

/// The most bytes of an error message a response carries; a longer one is cut at a character
/// boundary and says how many bytes were left out. A message can repeat request text (an unknown
/// param, path or session), and before, it was sent whole: an 81 MB request drew a 243 MB error
/// line, past the 80 MiB line cap a client reads (bug hunt 2026-11-01).
pub const MAX_ERROR_MESSAGE_BYTES: usize = 4096;

/// `message`, cut to [`MAX_ERROR_MESSAGE_BYTES`] at a character boundary, with the count of bytes
/// left out. [`RpcError::new`] and [`error_response`] apply it; the MCP server applies it to its
/// own errors.
#[must_use]
pub fn bounded_message(message: &str) -> std::borrow::Cow<'_, str> {
    if message.len() <= MAX_ERROR_MESSAGE_BYTES {
        return std::borrow::Cow::Borrowed(message);
    }
    let end = (0..=MAX_ERROR_MESSAGE_BYTES)
        .rev()
        .find(|&end| message.is_char_boundary(end))
        .unwrap_or(0);
    std::borrow::Cow::Owned(format!(
        "{}... [{} bytes omitted]",
        &message[..end],
        message.len() - end
    ))
}

/// Serialize an error response for `id`. The message is cut to [`MAX_ERROR_MESSAGE_BYTES`] again
/// here, as the fields of an [`RpcError`] built without [`RpcError::new`] are not bounded.
#[must_use]
pub fn error_response(id: &Value, error: &RpcError) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": error.code, "message": bounded_message(&error.message)}
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line cut short (the start of a pretty-printed object) says how to frame requests;
    /// other syntax errors do not.
    #[test]
    fn a_partial_object_names_the_one_line_framing() {
        let cut = parse_request("{").unwrap_err();
        assert!(
            cut.message.contains("one JSON value on one line"),
            "{}",
            cut.message
        );
        let wrong = parse_request("{]").unwrap_err();
        assert!(!wrong.message.contains("one line"), "{}", wrong.message);
    }

    #[test]
    fn parses_full_request() {
        let req = parse_request(r#"{"jsonrpc":"2.0","id":1,"method":"daemon.health","params":{}}"#)
            .unwrap();
        assert_eq!(req.method, "daemon.health");
        assert_eq!(req.jsonrpc, "2.0");
        assert_eq!(req.id, json!(1));
    }

    #[test]
    fn parses_terse_request_with_defaults() {
        let req = parse_request(r#"{"method":"daemon.status"}"#).unwrap();
        assert_eq!(req.method, "daemon.status");
        assert_eq!(req.id, Value::Null);
        assert_eq!(req.params, Value::Null);
    }

    /// SECURITY.md (daemon): "JSON-RPC envelopes are shape-checked, including protocol version,
    /// method, identifier, and parameter types." Each malformed envelope below is refused
    /// `INVALID_REQUEST` by its own rule, named in the message: the code alone is shared by every
    /// rule, so a check that is gone could hide behind a later one. Asserted on the result, not
    /// unwrapped, so an envelope that is accepted fails by name (U1, lane T3b).
    fn refused_by(line: &str) -> Result<String, String> {
        match parse_request(line) {
            Ok(request) => Err(format!("accepted as method {:?}", request.method)),
            Err(err) if err.code == INVALID_REQUEST => Ok(err.message),
            Err(err) => Err(format!("refused {} ({})", err.code, err.message)),
        }
    }

    #[test]
    fn missing_method_is_invalid_request() {
        assert_eq!(
            refused_by(r#"{"id":1}"#),
            Ok("method must be a non-empty string of at most 256 bytes".to_owned()),
            "an envelope without a method"
        );
    }

    #[test]
    fn empty_method_is_invalid_request() {
        assert_eq!(
            refused_by(r#"{"method":""}"#),
            Ok("method must be a non-empty string of at most 256 bytes".to_owned()),
            "an envelope with an empty method"
        );
    }

    #[test]
    fn method_length_is_capped_at_256_bytes() {
        let at_cap = format!(r#"{{"method":"{}"}}"#, "m".repeat(256));
        assert_eq!(parse_request(&at_cap).unwrap().method.len(), 256);
        let over_cap = format!(r#"{{"method":"{}"}}"#, "m".repeat(257));
        assert_eq!(parse_request(&over_cap).unwrap_err().code, INVALID_REQUEST);
    }

    #[test]
    fn invalid_json_is_parse_error() {
        let err = parse_request("not json").unwrap_err();
        assert_eq!(err.code, PARSE_ERROR);
    }

    #[test]
    fn string_id_is_preserved() {
        let req = parse_request(r#"{"id":"abc","method":"m"}"#).unwrap();
        assert_eq!(req.id, json!("abc"));
    }

    #[test]
    fn params_object_is_preserved() {
        let req = parse_request(r#"{"method":"diff.plan","params":{"patch":"x"}}"#).unwrap();
        assert_eq!(req.params.get("patch").and_then(Value::as_str), Some("x"));
    }

    #[test]
    fn rejects_wrong_protocol_version() {
        for line in [
            r#"{"jsonrpc":"1.0","method":"m"}"#,
            r#"{"jsonrpc":2.0,"method":"m"}"#,
        ] {
            assert_eq!(
                refused_by(line),
                Ok("jsonrpc must be exactly \"2.0\"".to_owned()),
                "an envelope of another protocol version: {line}"
            );
        }
    }

    #[test]
    fn rejects_non_object_request() {
        assert_eq!(
            refused_by(r#"[{"method":"m"}]"#),
            Ok("request must be a JSON object".to_owned()),
            "an envelope that is not an object"
        );
    }

    #[test]
    fn rejects_structured_id() {
        for line in [r#"{"id":{},"method":"m"}"#, r#"{"id":[1],"method":"m"}"#] {
            assert_eq!(
                refused_by(line),
                Ok("id must be a string, number, or null".to_owned()),
                "an envelope with a structured identifier: {line}"
            );
        }
    }

    #[test]
    fn rejects_scalar_params() {
        for line in [
            r#"{"method":"m","params":true}"#,
            r#"{"method":"m","params":1}"#,
            r#"{"method":"m","params":"x"}"#,
        ] {
            assert_eq!(
                refused_by(line),
                Ok("params must be an object, array, or null".to_owned()),
                "an envelope with scalar parameters: {line}"
            );
        }
    }

    #[test]
    fn success_response_shape() {
        let s = success_response(&json!(7), json!({"ok": true}));
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], 7);
        assert_eq!(v["result"]["ok"], true);
        assert!(v.get("error").is_none());
    }

    #[test]
    fn error_response_shape() {
        let s = error_response(&json!(1), &RpcError::method_not_found("foo"));
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["error"]["code"], METHOD_NOT_FOUND);
        assert!(v["error"]["message"].as_str().unwrap().contains("foo"));
        assert!(v.get("result").is_none());
    }

    /// Bug hunt 2026-11-01: an error message is sent within `MAX_ERROR_MESSAGE_BYTES`, cut at a
    /// character boundary, with the count of bytes left out; one at the bound is sent whole.
    #[test]
    fn an_error_message_is_cut_to_its_bound() {
        // Built without `RpcError::new`, so only `error_response` cuts it.
        let message = |s: &str| -> String {
            let error = RpcError {
                code: INVALID_PARAMS,
                message: s.to_owned(),
            };
            let v: Value = serde_json::from_str(&error_response(&json!(1), &error)).unwrap();
            v["error"]["message"].as_str().unwrap().to_owned()
        };
        let at = "m".repeat(MAX_ERROR_MESSAGE_BYTES);
        assert_eq!(message(&at), at);
        let over = format!("{at}x");
        assert_eq!(message(&over), format!("{at}... [1 bytes omitted]"));
        // A 3-byte character across the bound is left out whole.
        let across = format!("{}\u{2028}tail", "m".repeat(MAX_ERROR_MESSAGE_BYTES - 1));
        assert_eq!(
            message(&across),
            format!(
                "{}... [7 bytes omitted]",
                "m".repeat(MAX_ERROR_MESSAGE_BYTES - 1)
            )
        );
        let huge = message(&"\u{202e}".repeat(1_000_000));
        assert!(huge.len() <= MAX_ERROR_MESSAGE_BYTES + 32, "{}", huge.len());
    }

    /// Bug hunt 2026-11-01: an error is bounded where it is built, so a transport that reads the
    /// message without `error_response` (the MCP server) is bounded too; a short one is kept.
    #[test]
    fn an_error_is_bounded_where_it_is_built() {
        let at = "m".repeat(MAX_ERROR_MESSAGE_BYTES);
        assert_eq!(RpcError::new(INVALID_PARAMS, at.clone()).message, at);
        assert_eq!(
            RpcError::invalid_params(format!("{at}xy")).message,
            format!("{at}... [2 bytes omitted]")
        );
        let method = RpcError::method_not_found(&"x".repeat(1_000_000));
        assert_eq!(method.code, METHOD_NOT_FOUND);
        assert!(
            method.message.len() <= MAX_ERROR_MESSAGE_BYTES + 32,
            "{}",
            method.message.len()
        );
        assert!(method.message.starts_with("method not found: xxx"));
    }

    #[test]
    fn error_response_preserves_null_id() {
        let s = error_response(&Value::Null, &RpcError::new(PARSE_ERROR, "bad"));
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["id"], Value::Null);
    }

    #[test]
    fn rpc_error_constructors() {
        assert_eq!(RpcError::method_not_found("m").code, METHOD_NOT_FOUND);
        assert_eq!(RpcError::invalid_params("why").code, INVALID_PARAMS);
        assert_eq!(
            RpcError::new(SESSION_NOT_FOUND, "x").code,
            SESSION_NOT_FOUND
        );
    }

    #[test]
    fn protocol_version_is_three() {
        assert_eq!(PROTOCOL_VERSION, 3);
    }

    #[test]
    fn json_rpc_error_codes_match_wire_standard() {
        // These are externally-observed wire protocol values, not arbitrary
        // internal enum discriminants. A sign flip silently changes client
        // compatibility and must be killed by tests.
        assert_eq!(PARSE_ERROR, -32700);
        assert_eq!(INVALID_REQUEST, -32600);
        assert_eq!(METHOD_NOT_FOUND, -32601);
        assert_eq!(INVALID_PARAMS, -32602);
        assert_eq!(INTERNAL_ERROR, -32603);
        assert_eq!(SESSION_NOT_FOUND, 1);
        assert_eq!(PATCH_PARSE_FAILED, 4);
        assert_eq!(RESOURCE_EXHAUSTED, 8);
        assert_eq!(PROTOCOL_UNSUPPORTED, 2);
        assert_eq!(INPUT_CONTRACT_REFUSED, 7);
    }

    #[test]
    fn response_round_trips_through_serde() {
        let s = success_response(&json!("id-1"), json!([1, 2, 3]));
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["result"], json!([1, 2, 3]));
        assert_eq!(v["id"], "id-1");
    }
}

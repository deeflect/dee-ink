mod crypto;
mod json;

use std::cell::RefCell;

use crypto::{ct_eq, decode_base64url, hmac_sha256, hmac_sha384, hmac_sha512};
use json::{push_json_string, JsonValue};

thread_local! {
    static RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size and align 1.
    unsafe { std::alloc::alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = std::alloc::Layout::from_size_align(len, 1) {
        // SAFETY: caller passes pointer/length previously returned by alloc.
        unsafe { std::alloc::dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    RESULT.with(|buf| buf.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn result_len() -> usize {
    RESULT.with(|buf| buf.borrow().len())
}

#[no_mangle]
pub extern "C" fn wasm_run(ptr: *const u8, len: usize, opt_ptr: *const u8, opt_len: usize) {
    let input_bytes = raw_slice(ptr, len);
    let opt_bytes = raw_slice(opt_ptr, opt_len);

    let json = match (std::str::from_utf8(input_bytes), std::str::from_utf8(opt_bytes)) {
        (Ok(input), Ok(opt)) => run_jwt_audit(input, opt),
        (Err(_), _) => error_json("invalid_jwt", "JWT input is not valid UTF-8"),
        (_, Err(_)) => error_json("invalid_jwt", "Options input is not valid UTF-8"),
    };

    RESULT.with(|buf| {
        *buf.borrow_mut() = json.into_bytes();
    });
}

fn raw_slice<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 || ptr.is_null() {
        &[]
    } else {
        // SAFETY: host allocates valid linear memory of `len` bytes at `ptr`.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SigStatus {
    NoneAlg,
    Valid,
    Invalid,
    UnverifiedHmac,
    Asymmetric,
    Unknown,
}

pub fn run_jwt_audit(raw_input: &str, raw_opt: &str) -> String {
    match audit_jwt(raw_input, raw_opt) {
        Ok(item) => ok_json(&item),
        Err(msg) => error_json("invalid_jwt", &msg),
    }
}

struct AuditItem {
    title: String,
    description: String,
    output: String,
    notes: Vec<String>,
}

fn audit_jwt(raw_input: &str, raw_opt: &str) -> Result<AuditItem, String> {
    let token = strip_bearer(raw_input);
    if token.is_empty() {
        return Err("JWT input is empty".to_string());
    }

    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(format!(
            "Expected 3 dot-separated JWT segments (header.payload.signature), found {}",
            parts.len()
        ));
    }
    let (raw_header, raw_payload, raw_sig) = (parts[0], parts[1], parts[2]);
    if raw_header.is_empty() || raw_payload.is_empty() {
        return Err("JWT header and payload segments must not be empty".to_string());
    }

    let header_bytes = decode_base64url(raw_header)
        .map_err(|e| format!("Invalid Base64URL in JWT header: {e}"))?;
    let payload_bytes = decode_base64url(raw_payload)
        .map_err(|e| format!("Invalid Base64URL in JWT payload: {e}"))?;
    let sig_bytes = decode_base64url(raw_sig)
        .map_err(|e| format!("Invalid Base64URL in JWT signature: {e}"))?;

    let header_str = std::str::from_utf8(&header_bytes)
        .map_err(|_| "JWT header is not valid UTF-8".to_string())?;
    let payload_str = std::str::from_utf8(&payload_bytes)
        .map_err(|_| "JWT payload is not valid UTF-8".to_string())?;

    let header = json::parse(header_str)
        .map_err(|e| format!("JWT header is not valid JSON: {e}"))?;
    if header.as_object().is_none() {
        return Err("JWT header must be a JSON object".to_string());
    }

    let payload = json::parse(payload_str)
        .map_err(|e| format!("JWT payload is not valid JSON: {e}"))?;
    if payload.as_object().is_none() {
        return Err("JWT payload must be a JSON object".to_string());
    }

    let (now, secret) = parse_options(raw_opt);
    let signing_input = &token[..raw_header.len() + 1 + raw_payload.len()];

    let mut notes = Vec::new();

    // 1. Algorithm & signature audit
    let alg = header.get("alg").and_then(JsonValue::as_str);
    let sig_status = match alg {
        None => {
            notes.push("Critical: missing or non-string \"alg\" header".to_string());
            SigStatus::Unknown
        }
        Some(a) if a.eq_ignore_ascii_case("none") => {
            notes.push(
                "Critical: alg is \"none\" — unsigned token; reject in production".to_string(),
            );
            if !sig_bytes.is_empty() {
                notes.push(format!(
                    "Warning: alg is \"none\" but token carries a {}-byte signature",
                    sig_bytes.len()
                ));
            }
            SigStatus::NoneAlg
        }
        Some(a @ ("HS256" | "HS384" | "HS512")) => {
            if let Some(sec) = secret {
                let valid = match a {
                    "HS256" => ct_eq(&sig_bytes, &hmac_sha256(sec.as_bytes(), signing_input.as_bytes())),
                    "HS384" => ct_eq(&sig_bytes, &hmac_sha384(sec.as_bytes(), signing_input.as_bytes())),
                    "HS512" => ct_eq(&sig_bytes, &hmac_sha512(sec.as_bytes(), signing_input.as_bytes())),
                    _ => unreachable!(),
                };
                if valid {
                    notes.push(format!("Signature valid ({a})"));
                    SigStatus::Valid
                } else {
                    notes.push(format!(
                        "Signature INVALID ({a}) — secret does not match or token was tampered with"
                    ));
                    SigStatus::Invalid
                }
            } else {
                notes.push(format!("Enter secret to verify {a}"));
                if sig_bytes.is_empty() {
                    notes.push(format!("Warning: empty signature on {a} token"));
                }
                SigStatus::UnverifiedHmac
            }
        }
        Some(
            a @ ("RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512" | "ES256" | "ES384"
            | "ES512" | "ES256K" | "EdDSA"),
        ) => {
            notes.push(format!(
                "Asymmetric algorithm ({a}) — verify signature with public key or JWKS"
            ));
            if secret.is_some() {
                notes.push(format!(
                    "HMAC secret ignored — {a} uses asymmetric keys, not a shared secret"
                ));
            }
            if sig_bytes.is_empty() {
                notes.push(format!("Warning: empty signature on {a} token"));
            }
            SigStatus::Asymmetric
        }
        Some(a) => {
            notes.push(format!(
                "Unrecognized algorithm \"{a}\" — signature cannot be verified"
            ));
            SigStatus::Unknown
        }
    };

    // 2. Timestamp claims (iat, nbf, exp)
    let iat = extract_timestamp(&payload, "iat", &mut notes);
    let nbf = extract_timestamp(&payload, "nbf", &mut notes);
    let exp = extract_timestamp(&payload, "exp", &mut notes);

    if let Some(ts) = iat {
        let utc = format_utc(ts);
        if let Some(now_ts) = now {
            if ts <= now_ts {
                notes.push(format!(
                    "iat: {utc} (issued {} ago)",
                    format_duration(now_ts.abs_diff(ts))
                ));
            } else {
                notes.push(format!(
                    "iat: {utc} (issued {} in the future — clock skew?)",
                    format_duration(ts.abs_diff(now_ts))
                ));
            }
        } else {
            notes.push(format!("iat: {utc}"));
        }
    }

    let mut is_not_yet_valid = false;
    if let Some(ts) = nbf {
        let utc = format_utc(ts);
        if let Some(now_ts) = now {
            if ts > now_ts {
                is_not_yet_valid = true;
                let delta = format_duration(ts.abs_diff(now_ts));
                notes.push(format!("nbf: {utc} (not yet valid — active in {delta})"));
                notes.push(format!("Not yet valid: nbf is {delta} in the future"));
            } else {
                notes.push(format!(
                    "nbf: {utc} (active since {} ago)",
                    format_duration(now_ts.abs_diff(ts))
                ));
            }
        } else {
            notes.push(format!("nbf: {utc}"));
        }
    }

    let mut expiry_summary: Option<String> = None;
    let mut expiry_title_tag: Option<String> = None;
    if let Some(ts) = exp {
        let utc = format_utc(ts);
        if let Some(now_ts) = now {
            if ts < now_ts {
                let delta = format_duration(now_ts.abs_diff(ts));
                notes.push(format!("exp: {utc} (expired {delta} ago)"));
                notes.push(format!("Expired token: exp passed {delta} ago"));
                expiry_summary = Some(format!("expired {delta} ago"));
                expiry_title_tag = Some(format!("Expired {delta} ago"));
            } else if ts == now_ts {
                notes.push(format!("exp: {utc} (expired just now)"));
                notes.push("Expired token: exp reached now".to_string());
                expiry_summary = Some("expired just now".to_string());
                expiry_title_tag = Some("Expired".to_string());
            } else {
                let delta = format_duration(ts.abs_diff(now_ts));
                notes.push(format!("exp: {utc} (expires in {delta})"));
                expiry_summary = Some(format!("expires in {delta}"));
                expiry_title_tag = Some(format!("Expires in {delta}"));
            }
        } else {
            notes.push(format!("exp: {utc}"));
            expiry_summary = Some(format!("exp {utc}"));
        }
    } else if payload.get("exp").is_none() {
        notes.push("Missing exp claim — token has no expiration time".to_string());
        expiry_summary = Some("no exp".to_string());
    }

    // 3. Missing standard claims (iss, sub, aud)
    let mut missing_claims = Vec::new();
    for claim in ["iss", "sub", "aud"] {
        if payload.get(claim).is_none() {
            missing_claims.push(claim);
        }
    }
    if !missing_claims.is_empty() {
        notes.push(format!(
            "Missing standard claims: {}",
            missing_claims.join(", ")
        ));
    }

    // 4. Title
    let mut title_parts = Vec::new();
    title_parts.push(match alg {
        Some(a) if a.eq_ignore_ascii_case("none") => "Unsigned JWT (alg: none)".to_string(),
        Some(a) => format!("{a} JWT"),
        None => "JWT (missing alg)".to_string(),
    });
    title_parts.push(match sig_status {
        SigStatus::NoneAlg => "Critical warning".to_string(),
        SigStatus::Valid => "Signature valid".to_string(),
        SigStatus::Invalid => "Signature INVALID".to_string(),
        SigStatus::UnverifiedHmac | SigStatus::Asymmetric | SigStatus::Unknown => {
            "Valid structure".to_string()
        }
    });
    if is_not_yet_valid {
        title_parts.push("Not yet valid".to_string());
    } else if let Some(tag) = expiry_title_tag {
        title_parts.push(tag);
    } else if now.is_some() && exp.is_none() {
        title_parts.push("No expiry".to_string());
    }
    let title = title_parts.join(" · ");

    // 5. Description
    let mut desc_parts = Vec::new();
    desc_parts.push(format!("alg: {}", alg.unwrap_or("missing")));
    if let Some(iss) = payload.get("iss").and_then(JsonValue::as_str) {
        desc_parts.push(format!("iss: {iss}"));
    }
    if let Some(sub) = payload.get("sub").and_then(JsonValue::as_str) {
        desc_parts.push(format!("sub: {sub}"));
    }
    if let Some(exp_desc) = expiry_summary {
        desc_parts.push(exp_desc);
    }
    if sig_bytes.is_empty() {
        desc_parts.push("unsigned".to_string());
    } else {
        desc_parts.push(format!("{}-byte signature", sig_bytes.len()));
    }
    let description = desc_parts.join(" · ");

    // 6. Pretty-printed output JSON
    let output_doc = JsonValue::Object(vec![
        ("header".to_string(), header),
        ("payload".to_string(), payload),
        (
            "signature_bytes".to_string(),
            JsonValue::Number(sig_bytes.len().to_string()),
        ),
    ]);
    let output = output_doc.to_pretty_string();

    Ok(AuditItem {
        title,
        description,
        output,
        notes,
    })
}

fn extract_timestamp(payload: &JsonValue, claim: &str, notes: &mut Vec<String>) -> Option<i64> {
    let val = payload.get(claim)?;
    match val.as_i64() {
        Some(ts) => Some(ts),
        None => {
            notes.push(format!(
                "Warning: \"{claim}\" claim is not a valid numeric Unix timestamp"
            ));
            None
        }
    }
}

fn strip_bearer(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 6 && s.as_bytes()[..6].eq_ignore_ascii_case(b"bearer") {
        let rest = &s[6..];
        if rest.starts_with(char::is_whitespace) {
            return rest.trim();
        }
    }
    s
}

/// Parses optional secondary input: `"<unix_seconds>\n<optional_hmac_secret>"`,
/// `"<unix_seconds>"`, raw secret, or empty string.
fn parse_options(opt: &str) -> (Option<i64>, Option<&str>) {
    if opt.is_empty() {
        return (None, None);
    }
    match opt.split_once('\n') {
        Some((first, rest)) => {
            if let Ok(ts) = first.trim().parse::<i64>() {
                let secret = if rest.is_empty() { None } else { Some(rest) };
                (Some(ts), secret)
            } else {
                (None, Some(opt))
            }
        }
        None => {
            if let Ok(ts) = opt.trim().parse::<i64>() {
                (Some(ts), None)
            } else {
                (None, Some(opt))
            }
        }
    }
}

/// Formats Unix epoch seconds into `YYYY-MM-DD HH:MM:SS UTC` using Howard Hinnant's
/// `civil_from_days` algorithm.
pub fn format_utc(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let secs_of_day = epoch.rem_euclid(86_400) as u64;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

fn format_duration(secs: u64) -> String {
    if secs >= 86_400 {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        if h > 0 {
            format!("{d}d {h}h")
        } else {
            format!("{d}d")
        }
    } else if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{h}h")
        }
    } else if secs >= 60 {
        let m = secs / 60;
        let s = secs % 60;
        if s > 0 {
            format!("{m}m {s}s")
        } else {
            format!("{m}m")
        }
    } else {
        format!("{secs}s")
    }
}

fn ok_json(item: &AuditItem) -> String {
    let mut out = String::from("{\"ok\":true,\"item\":{\"title\":");
    push_json_string(&mut out, &item.title);
    out.push_str(",\"description\":");
    push_json_string(&mut out, &item.description);
    out.push_str(",\"output\":");
    push_json_string(&mut out, &item.output);
    out.push_str(",\"notes\":[");
    for (i, note) in item.notes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, note);
    }
    out.push_str("]}}");
    out
}

fn error_json(code: &str, message: &str) -> String {
    let mut out = String::from("{\"ok\":false,\"error\":{\"code\":");
    push_json_string(&mut out, code);
    out.push_str(",\"message\":");
    push_json_string(&mut out, message);
    out.push_str("}}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{encode_base64url, sha256, sha384, sha512};

    fn make_hs256(header: &str, payload: &str, secret: &str) -> String {
        let h = encode_base64url(header.as_bytes());
        let p = encode_base64url(payload.as_bytes());
        let signing_input = format!("{h}.{p}");
        let sig = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
        format!("{signing_input}.{}", encode_base64url(&sig))
    }

    fn make_hs512(header: &str, payload: &str, secret: &str) -> String {
        let h = encode_base64url(header.as_bytes());
        let p = encode_base64url(payload.as_bytes());
        let signing_input = format!("{h}.{p}");
        let sig = hmac_sha512(secret.as_bytes(), signing_input.as_bytes());
        format!("{signing_input}.{}", encode_base64url(&sig))
    }

    fn hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    #[test]
    fn test_sha_and_hmac_vectors() {
        // NIST FIPS 180-4 "abc"
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha384(b"abc")),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            hex(&sha512(b"abc")),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(&hmac_sha512(b"Jefe", b"what do ya want for nothing?")),
            "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"
        );
    }

    #[test]
    fn test_utc_formatting_known_epochs() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(format_utc(1_709_164_800), "2024-02-29 00:00:00 UTC"); // leap day
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00 UTC"); // century leap day
        assert_eq!(format_utc(-86_400), "1969-12-31 00:00:00 UTC");
    }

    #[test]
    fn test_hs256_valid_and_invalid_secret() {
        // Classic jwt.io HS256 token signed with "your-256-bit-secret"
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.\
                   eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.\
                   SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

        let valid_resp = json::parse(&run_jwt_audit(jwt, "your-256-bit-secret")).unwrap();
        assert_eq!(valid_resp.get("ok"), Some(&JsonValue::Bool(true)));
        let item = valid_resp.get("item").unwrap();
        let title = item.get("title").unwrap().as_str().unwrap();
        assert!(title.contains("HS256 JWT"), "title={title}");
        assert!(title.contains("Signature valid"), "title={title}");

        let bad_resp = json::parse(&run_jwt_audit(jwt, "wrong-secret")).unwrap();
        assert_eq!(bad_resp.get("ok"), Some(&JsonValue::Bool(true)));
        let bad_title = bad_resp.get("item").unwrap().get("title").unwrap().as_str().unwrap();
        assert!(bad_title.contains("Signature INVALID"), "title={bad_title}");

        // Without secret: prompts user
        let no_sec = run_jwt_audit(jwt, "");
        assert!(no_sec.contains("Enter secret to verify HS256"));
    }

    #[test]
    fn test_hs512_and_bearer_prefix() {
        let token = make_hs512(
            r#"{"alg":"HS512","typ":"JWT"}"#,
            r#"{"iss":"dee.ink","sub":"u1","aud":"api","iat":1700000000,"exp":1700008100}"#,
            "s3cr3t!",
        );
        let with_bearer = format!("  Bearer   {token}  ");
        let resp = json::parse(&run_jwt_audit(&with_bearer, "1700000000\ns3cr3t!")).unwrap();
        let item = resp.get("item").unwrap();
        let title = item.get("title").unwrap().as_str().unwrap();
        assert_eq!(title, "HS512 JWT · Signature valid · Expires in 2h 15m");
    }

    #[test]
    fn test_alg_none_critical_warning() {
        let h = encode_base64url(br#"{"alg":"none","typ":"JWT"}"#);
        let p = encode_base64url(br#"{"sub":"admin"}"#);
        let jwt = format!("{h}.{p}.");

        let resp = json::parse(&run_jwt_audit(&jwt, "")).unwrap();
        assert_eq!(resp.get("ok"), Some(&JsonValue::Bool(true)));
        let item = resp.get("item").unwrap();
        assert!(item
            .get("title")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("Critical warning"));
        let notes = format!("{:?}", item.get("notes").unwrap());
        assert!(notes.contains("alg is \\\"none\\\"") || notes.contains("alg is \"none\""));
        assert!(notes.contains("Missing exp"));
        assert!(notes.contains("iss"));
        assert!(notes.contains("aud"));
    }

    #[test]
    fn test_expired_and_nbf_future() {
        let expired_jwt = make_hs256(
            r#"{"alg":"HS256"}"#,
            r#"{"sub":"u1","exp":1700000000}"#,
            "k",
        );
        // 3d 4h = 273600s after exp
        let resp = run_jwt_audit(&expired_jwt, "1700273600\nk");
        assert!(resp.contains("Expired 3d 4h ago"), "resp={resp}");
        assert!(resp.contains("2023-11-14 22:13:20 UTC"), "resp={resp}");

        let future_nbf = make_hs256(
            r#"{"alg":"HS256"}"#,
            r#"{"sub":"u1","nbf":1700003600,"exp":1700007200}"#,
            "k",
        );
        let resp_nbf = run_jwt_audit(&future_nbf, "1700000000\nk");
        assert!(resp_nbf.contains("Not yet valid"), "resp={resp_nbf}");
        assert!(resp_nbf.contains("1h"), "resp={resp_nbf}");
    }

    #[test]
    fn test_asymmetric_alg_and_padded_b64url() {
        let h = encode_base64url(br#"{"alg":"RS256","typ":"JWT"}"#);
        // Add valid '=' padding manually to verify padded Base64URL support
        let mut h_padded = h.clone();
        while h_padded.len() % 4 != 0 {
            h_padded.push('=');
        }
        let p = encode_base64url(br#"{"sub":"42"}"#);
        let s = encode_base64url(&[0xde, 0xad, 0xbe, 0xef]);
        let jwt = format!("{h_padded}.{p}.{s}");

        let resp = json::parse(&run_jwt_audit(&jwt, "")).unwrap();
        let item = resp.get("item").unwrap();
        assert_eq!(
            item.get("title").unwrap().as_str().unwrap(),
            "RS256 JWT · Valid structure"
        );
        let notes = format!("{:?}", item.get("notes").unwrap());
        assert!(notes.contains("Asymmetric algorithm (RS256)"));
    }

    #[test]
    fn test_malformed_inputs_return_invalid_jwt() {
        for bad in [
            "",
            "only.two",
            "a.b.c.d",
            "not+base64.eyJzdWIiOiIxIn0.",
            "a.eyJzdWIiOiIxIn0.",
            "eyJhbGciOiJIUzI1NiJ9.W10.", // payload is array, not object
        ] {
            let parsed = json::parse(&run_jwt_audit(bad, "")).unwrap();
            assert_eq!(parsed.get("ok"), Some(&JsonValue::Bool(false)), "input={bad}");
            assert_eq!(
                parsed.get("error").unwrap().get("code").unwrap().as_str(),
                Some("invalid_jwt")
            );
        }
    }

    #[test]
    fn test_wasm_abi_roundtrip() {
        let jwt = make_hs256(r#"{"alg":"HS256"}"#, r#"{"sub":"abi"}"#, "pw");
        let opt = "1700000000\npw";
        wasm_run(jwt.as_ptr(), jwt.len(), opt.as_ptr(), opt.len());
        let out = unsafe {
            std::str::from_utf8(std::slice::from_raw_parts(result_ptr(), result_len())).unwrap()
        };
        assert!(out.contains("\"ok\":true"));
        assert!(out.contains("Signature valid (HS256)"));
    }
}

//! Minimal CycloneDX 1.5 JSON SBOM generator (PKG-08) with PURLs and cryptographic hashes.
#![forbid(unsafe_code)]

use alloc::string::String;

use crate::parser::{sorted_pkg_indices, ParsedLockfile};
use crate::util::{
    build_purl, integrity_to_cdx_hash, str_contains, str_find_byte, JsonWriter,
};

pub fn format_cyclonedx_json(parsed: &ParsedLockfile) -> String {
    let order = sorted_pkg_indices(&parsed.packages);

    let purl_type = parsed.ecosystem.purl_type();
    let mut w = JsonWriter::with_capacity(512 + order.len() * 160);
    w.kv_str(
        "{\"bomFormat\":\"CycloneDX\",\"specVersion\":\"1.5\",\"version\":1,\"metadata\":{\"tools\":[{\"name\":\"dee-pkg\",\"version\":\"0.2.0\"}],\"component\":{\"type\":\"application\",\"name\":",
        if parsed.project_name.is_empty() {
            "unnamed-project"
        } else {
            &parsed.project_name
        },
    );
    w.kv_str(",\"properties\":[{\"name\":\"dee-pkg:format\",\"value\":", parsed.format.as_str());
    w.kv_str("},{\"name\":\"dee-pkg:ecosystem\",\"value\":", parsed.ecosystem.as_str());
    w.push_raw("}]}},\"components\":[");

    let mut emitted = 0usize;
    let mut i = 0usize;
    while let Some(&oi) = order.get(i) {
        let Some(mut best) = parsed.packages.get(oi) else {
            break;
        };
        i += 1;
        if best.is_local || best.name.is_empty() {
            continue;
        }
        while let Some(&ci) = order.get(i) {
            let Some(cand) = parsed.packages.get(ci) else {
                break;
            };
            if cand.name != best.name || cand.version != best.version {
                break;
            }
            if !cand.is_local
                && ((best.is_dev && !cand.is_dev)
                    || (best.integrity.is_empty() && !cand.integrity.is_empty())
                    || (best.license.is_empty() && !cand.license.is_empty()))
            {
                best = cand;
            }
            i += 1;
        }
        if emitted > 0 {
            w.push_ch(',');
        }
        emitted += 1;

        let purl = build_purl(purl_type, &best.name, &best.version);
        w.kv_str("{\"type\":\"library\",\"bom-ref\":", &purl);
        w.kv_str(",\"name\":", &best.name);
        w.kv_str(",\"version\":", &best.version);
        w.kv_str(",\"purl\":", &purl);
        w.kv_str(
            ",\"scope\":",
            if best.is_optional || best.is_dev {
                "optional"
            } else {
                "required"
            },
        );

        if !best.license.is_empty() {
            if str_contains(&best.license, " OR ")
                || str_contains(&best.license, " AND ")
                || str_find_byte(&best.license, b'(').is_some()
            {
                w.kv_str(",\"licenses\":[{\"expression\":", &best.license);
                w.push_raw("}]");
            } else {
                w.kv_str(",\"licenses\":[{\"license\":{\"id\":", &best.license);
                w.push_raw("}}]");
            }
        }
        if let Some((alg, hex)) = integrity_to_cdx_hash(&best.integrity) {
            w.kv_str(",\"hashes\":[{\"alg\":", alg);
            w.kv_str(",\"content\":", &hex);
            w.push_raw("}]");
        }
        if !best.resolved.is_empty() {
            w.kv_str(",\"externalReferences\":[{\"type\":\"distribution\",\"url\":", &best.resolved);
            w.push_raw("}]");
        }
        w.push_ch('}');
    }
    w.push_raw("]}");
    w.into_string()
}

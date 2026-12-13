//! Compact per-file binary blob for function-scoped local variable bindings.
//! Cross-file scopes (`<module>`, `@default_export`, `@member:*`) remain in the
//! small `bindings` table; all other scopes are interned per file here.
use crate::model::FastMap;
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};

const FORMAT_VERSION: u8 = 1;

#[inline]
pub(crate) fn is_crossfile_scope(scope: &str) -> bool {
    matches!(scope, "<module>" | "@default_export") || scope.starts_with("@member:")
}

#[inline]
fn write_varint(mut v: usize, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

#[inline]
fn read_varint(buf: &[u8], pos: &mut usize) -> Result<usize> {
    let mut val = 0usize;
    let mut shift = 0u32;
    loop {
        if *pos >= buf.len() {
            bail!("truncated varint in binding blob");
        }
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as usize) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= usize::BITS {
            bail!("varint overflow in binding blob");
        }
    }
}

/// Encode only function-scoped (non-crossfile) `(scope_qname, var_name, type_hint)` triples
/// in exact input order.
pub(crate) fn encode<'a>(bindings: &'a [(String, String, String)]) -> Vec<u8> {
    let mut strings: Vec<&'a str> = Vec::new();
    let mut str_idx: FastMap<&'a str, usize> = FastMap::default();
    let mut intern = |s: &'a str| -> usize {
        if let Some(&id) = str_idx.get(s) {
            id
        } else {
            let id = strings.len();
            strings.push(s);
            str_idx.insert(s, id);
            id
        }
    };

    let mut triples: Vec<(usize, usize, usize)> = Vec::new();
    for (scope, var, hint) in bindings {
        if is_crossfile_scope(scope) {
            continue;
        }
        let sid = intern(scope.as_str());
        let vid = intern(var.as_str());
        let hid = intern(hint.as_str());
        triples.push((sid, vid, hid));
    }
    if triples.is_empty() {
        return Vec::new();
    }

    let str_bytes: usize = strings.iter().map(|s| s.len() + 2).sum();
    let mut out = Vec::with_capacity(16 + str_bytes + triples.len() * 4);
    out.push(FORMAT_VERSION);
    write_varint(strings.len(), &mut out);
    for s in &strings {
        write_varint(s.len(), &mut out);
        out.extend_from_slice(s.as_bytes());
    }
    write_varint(triples.len(), &mut out);
    for (sid, vid, hid) in triples {
        write_varint(sid, &mut out);
        write_varint(vid, &mut out);
        write_varint(hid, &mut out);
    }
    out
}

fn parse_string_table<'a>(blob: &'a [u8], pos: &mut usize) -> Result<Vec<&'a str>> {
    if blob.is_empty() {
        return Ok(Vec::new());
    }
    let ver = blob[0];
    *pos = 1;
    if ver != FORMAT_VERSION {
        bail!("unsupported binding blob version {}", ver);
    }
    let n_strings = read_varint(blob, pos)?;
    let mut strings = Vec::with_capacity(n_strings);
    for _ in 0..n_strings {
        let len = read_varint(blob, pos)?;
        if *pos + len > blob.len() {
            bail!("truncated string in binding blob");
        }
        let s = std::str::from_utf8(&blob[*pos..*pos + len])?;
        *pos += len;
        strings.push(s);
    }
    Ok(strings)
}

/// Decode all function-scoped bindings into borrowed `scope -> var -> type_hint` maps
/// (zero String allocations), preserving last-wins order. Used by Layer 2 workers (R-a).
pub(crate) fn decode_borrowed_into<'a>(
    blob: &'a [u8],
    out: &mut FastMap<&'a str, FastMap<&'a str, &'a str>>,
) -> Result<()> {
    out.clear();
    if blob.is_empty() {
        return Ok(());
    }
    let mut pos = 0;
    let strings = parse_string_table(blob, &mut pos)?;
    let n = read_varint(blob, &mut pos)?;
    for _ in 0..n {
        let sid = read_varint(blob, &mut pos)?;
        let vid = read_varint(blob, &mut pos)?;
        let hid = read_varint(blob, &mut pos)?;
        let scope = *strings
            .get(sid)
            .ok_or_else(|| anyhow::anyhow!("invalid scope id {} in binding blob", sid))?;
        let var = *strings
            .get(vid)
            .ok_or_else(|| anyhow::anyhow!("invalid var id {} in binding blob", vid))?;
        let hint = *strings
            .get(hid)
            .ok_or_else(|| anyhow::anyhow!("invalid hint id {} in binding blob", hid))?;
        out.entry(scope).or_default().insert(var, hint);
    }
    Ok(())
}

/// Decode all function-scoped bindings into `scope -> var -> type_hint` preserving last-wins order.
pub(crate) fn decode_into(
    blob: &[u8],
    out: &mut HashMap<String, HashMap<String, String>>,
) -> Result<()> {
    if blob.is_empty() {
        return Ok(());
    }
    let mut pos = 0;
    let strings = parse_string_table(blob, &mut pos)?;
    let n = read_varint(blob, &mut pos)?;
    for _ in 0..n {
        let sid = read_varint(blob, &mut pos)?;
        let vid = read_varint(blob, &mut pos)?;
        let hid = read_varint(blob, &mut pos)?;
        let scope = *strings
            .get(sid)
            .ok_or_else(|| anyhow::anyhow!("invalid scope id {} in binding blob", sid))?;
        let var = *strings
            .get(vid)
            .ok_or_else(|| anyhow::anyhow!("invalid var id {} in binding blob", vid))?;
        let hint = *strings
            .get(hid)
            .ok_or_else(|| anyhow::anyhow!("invalid hint id {} in binding blob", hid))?;
        out.entry(scope.to_string())
            .or_default()
            .insert(var.to_string(), hint.to_string());
    }
    Ok(())
}

/// Decode all function-scoped bindings as ordered `(scope, var, hint)` triples.
pub(crate) fn decode_triples(blob: &[u8], out: &mut Vec<(String, String, String)>) -> Result<()> {
    if blob.is_empty() {
        return Ok(());
    }
    let mut pos = 0;
    let strings = parse_string_table(blob, &mut pos)?;
    let n = read_varint(blob, &mut pos)?;
    out.reserve(n);
    for _ in 0..n {
        let sid = read_varint(blob, &mut pos)?;
        let vid = read_varint(blob, &mut pos)?;
        let hid = read_varint(blob, &mut pos)?;
        let scope = *strings
            .get(sid)
            .ok_or_else(|| anyhow::anyhow!("invalid scope id {} in binding blob", sid))?;
        let var = *strings
            .get(vid)
            .ok_or_else(|| anyhow::anyhow!("invalid var id {} in binding blob", vid))?;
        let hint = *strings
            .get(hid)
            .ok_or_else(|| anyhow::anyhow!("invalid hint id {} in binding blob", hid))?;
        out.push((scope.to_string(), var.to_string(), hint.to_string()));
    }
    Ok(())
}

/// Fast scan for `@ret:<name>` or `@field:<name>` type hints without allocating.
pub(crate) fn uses_ret_or_field_hint(blob: &[u8], names: &HashSet<&str>) -> Result<bool> {
    if blob.is_empty() || names.is_empty() {
        return Ok(false);
    }
    let mut pos = 0;
    let strings = parse_string_table(blob, &mut pos)?;
    let mut interesting = false;
    for s in &strings {
        if (s.starts_with("@ret:") || s.starts_with("@field:"))
            && s.split_once(':').is_some_and(|(_, name)| names.contains(name))
        {
            interesting = true;
            break;
        }
    }
    if !interesting {
        return Ok(false);
    }
    let n = read_varint(blob, &mut pos)?;
    for _ in 0..n {
        let _sid = read_varint(blob, &mut pos)?;
        let _vid = read_varint(blob, &mut pos)?;
        let hid = read_varint(blob, &mut pos)?;
        if let Some(hint) = strings.get(hid) {
            if (hint.starts_with("@ret:") || hint.starts_with("@field:"))
                && hint
                    .split_once(':')
                    .is_some_and(|(_, name)| names.contains(name))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_filters_crossfile_and_keeps_last_wins() {
        let input = vec![
            ("<module>".into(), "x".into(), "Foo".into()),
            ("@default_export".into(), "default".into(), "Bar".into()),
            ("@member:Foo".into(), "baz".into(), "Baz".into()),
            ("fn_a".into(), "v".into(), "First".into()),
            ("fn_a".into(), "v".into(), "@ret:make_thing".into()),
            ("fn_b".into(), "w".into(), "@field:owner".into()),
        ];
        let blob = encode(&input);
        assert!(!blob.is_empty());

        let mut map = HashMap::new();
        decode_into(&blob, &mut map).unwrap();
        assert_eq!(map.len(), 2);
        assert_eq!(map["fn_a"]["v"], "@ret:make_thing");
        assert_eq!(map["fn_b"]["w"], "@field:owner");

        let mut triples = Vec::new();
        decode_triples(&blob, &mut triples).unwrap();
        assert_eq!(triples.len(), 3);

        let hit: HashSet<&str> = ["make_thing"].into_iter().collect();
        let miss: HashSet<&str> = ["other"].into_iter().collect();
        assert!(uses_ret_or_field_hint(&blob, &hit).unwrap());
        assert!(!uses_ret_or_field_hint(&blob, &miss).unwrap());
    }
}

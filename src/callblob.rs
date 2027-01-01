use crate::model::StrCc as _;
use crate::call_result::CallResult;
use crate::model::{FastMap, ParsedCall};
use anyhow::{bail, Result};

const FORMAT_VERSION: u8 = 2;
/// Format 3 adds per-call argument labels (Swift). It is written only for blobs that carry
/// labels, so other files keep format 2 and its one-bit line field.
const FORMAT_VERSION_LABELS: u8 = 3;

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
            bail!("truncated varint in call blob");
        }
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as usize) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= usize::BITS {
            bail!("varint overflow in call blob");
        }
    }
}

/// Encode a file's `ParsedCall` list into compact format-v1 binary blob preserving exact call order.
pub fn encode<'a>(calls: &'a [ParsedCall]) -> Vec<u8> {
    if calls.is_empty() {
        return Vec::new();
    }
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

    let mut encoded_calls: Vec<(usize, usize, usize, usize, Option<u8>, usize)> =
        Vec::with_capacity(calls.len());
    for c in calls {
        let caller_sid = intern(&c.caller_qualified_name);
        let recv_sid_plus1 = match c.receiver.as_deref() {
            None => 0,
            Some(r) => intern(r) + 1,
        };
        let callee_sid = intern(&c.callee_name);
        let labels_plus1 = match c.labels.as_deref() {
            None => 0,
            Some(l) => intern(l) + 1,
        };
        encoded_calls.push((caller_sid, recv_sid_plus1, callee_sid, c.line, c.arg_count, labels_plus1));
    }
    let with_labels = encoded_calls.iter().any(|c| c.5 != 0);

    let str_bytes: usize = strings.iter().map(|s| s.len() + 2).sum();
    let mut out = Vec::with_capacity(16 + str_bytes + encoded_calls.len() * 6);
    out.push(if with_labels { FORMAT_VERSION_LABELS } else { FORMAT_VERSION });
    write_varint(strings.len(), &mut out);
    for s in &strings {
        write_varint(s.len(), &mut out);
        out.extend_from_slice(s.as_bytes());
    }
    write_varint(encoded_calls.len(), &mut out);
    for (caller_sid, recv_plus1, callee_sid, line, arg_count, labels_plus1) in encoded_calls {
        write_varint(caller_sid, &mut out);
        write_varint(recv_plus1, &mut out);
        write_varint(callee_sid, &mut out);
        let line_bits = if with_labels {
            (line << 2) | (usize::from(labels_plus1 != 0) << 1)
        } else {
            line << 1
        };
        write_varint(line_bits | usize::from(arg_count.is_some()), &mut out);
        if let Some(argc) = arg_count {
            out.push(argc);
        }
        if labels_plus1 != 0 {
            write_varint(labels_plus1 - 1, &mut out);
        }
    }
    out
}

/// Reads a call's line, argument count and (format 3) argument-label string id.
#[inline]
fn read_line_and_arity(
    blob: &[u8],
    pos: &mut usize,
    ver: u8,
) -> Result<(usize, Option<u8>, Option<usize>)> {
    let raw = read_varint(blob, pos)?;
    if ver == 1 {
        return Ok((raw, None, None));
    }
    let has_arg = (raw & 1) != 0;
    let (line, has_labels) = if ver >= FORMAT_VERSION_LABELS {
        (raw >> 2, (raw & 2) != 0)
    } else {
        (raw >> 1, false)
    };
    let arg_count = if has_arg {
        if *pos >= blob.len() {
            bail!("truncated arg_count in call blob");
        }
        let b = blob[*pos];
        *pos += 1;
        Some(b)
    } else {
        None
    };
    let labels = if has_labels { Some(read_varint(blob, pos)?) } else { None };
    Ok((line, arg_count, labels))
}

/// The receiver without the path to its value, and the path (`RECEIVER_PATH`).
pub(crate) fn split_receiver(receiver: &str) -> (&str, Option<&str>) {
    match receiver.split_once(crate::parser::RECEIVER_PATH) {
        Some((name, path)) => (name, Some(path)),
        None => (receiver, None),
    }
}

fn parse_string_table<'a>(blob: &'a [u8], pos: &mut usize) -> Result<(u8, Vec<&'a str>)> {
    if blob.is_empty() {
        return Ok((FORMAT_VERSION, Vec::new()));
    }
    let ver = blob[0];
    *pos = 1;
    if ver != 1 && ver != FORMAT_VERSION && ver != FORMAT_VERSION_LABELS {
        bail!("unsupported call blob version {}", ver);
    }
    let n_strings = read_varint(blob, pos)?;
    let mut strings = Vec::with_capacity(n_strings);
    for _ in 0..n_strings {
        let len = read_varint(blob, pos)?;
        if *pos + len > blob.len() {
            bail!("truncated string in call blob");
        }
        let s = std::str::from_utf8(&blob[*pos..*pos + len])?;
        *pos += len;
        strings.push(s);
    }
    Ok((ver, strings))
}

/// Inspect receiver references without allocating per-call strings.
pub(crate) fn uses_receiver(blob: &[u8], names: &std::collections::HashSet<&str>) -> Result<bool> {
    if blob.is_empty() {
        return Ok(false);
    }
    let mut pos = 0;
    let (ver, strings) = parse_string_table(blob, &mut pos)?;
    let n = read_varint(blob, &mut pos)?;
    for _ in 0..n {
        read_varint(blob, &mut pos)?;
        let recv = read_varint(blob, &mut pos)?;
        read_varint(blob, &mut pos)?;
        let _ = read_line_and_arity(blob, &mut pos, ver)?;
        if recv != 0 {
            let value = strings.get(recv - 1).ok_or_else(|| anyhow::anyhow!("invalid receiver id"))?;
            // Swift `self.provider.container()`, Go `tt.policy`: the type depends on each name.
            // So does that of `store\u{1f}self.app.store`.
            let steps = ['.', '(', ':', '?', '<', '>', '{', '}', ',', '/', crate::parser::RECEIVER_PATH];
            if value.contains(['.', crate::parser::RECEIVER_PATH]) && value.split(steps).any(|name| names.contains(name)) {
                return Ok(true);
            }
            // C# `@value:@each:@of:12:options.Retry`
            if value.starts_with(crate::parser::CSHARP_VALUE)
                && value.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|name| names.contains(name))
            {
                return Ok(true);
            }
            let value = value.strip_prefix("new ").unwrap_or(value);
            let tail = value.trim().trim_end_lit("()").trim_end_lit("::").rsplit(['.', ':']).next().unwrap_or("");
            if names.contains(tail) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// What the labels of a call say of its arguments, and whether it cannot mean the function that makes it.
pub(crate) fn split_labels(labels: Option<&str>) -> (Option<&str>, bool) {
    match labels.and_then(|labels| labels.strip_prefix(crate::parser::NOT_ITSELF)) {
        Some(labels) => (labels.strip_prefix(':'), true),
        None => (labels, false),
    }
}

/// One decoded call: (caller qname, receiver, callee name, line, argument count, Swift argument
/// labels as described on `ParsedCall::labels`).
pub type BorrowedCall<'a> = (&'a str, Option<&'a str>, &'a str, usize, Option<u8>, Option<&'a str>);

fn next_borrowed<'a>(
    blob: &'a [u8],
    pos: &mut usize,
    ver: u8,
    strings: &[&'a str],
) -> Result<BorrowedCall<'a>> {
    let caller_sid = read_varint(blob, pos)?;
    let recv_plus1 = read_varint(blob, pos)?;
    let callee_sid = read_varint(blob, pos)?;
    let (line, arg_count, labels_sid) = read_line_and_arity(blob, pos, ver)?;
    let labels = match labels_sid {
        Some(sid) => Some(
            *strings
                .get(sid)
                .ok_or_else(|| anyhow::anyhow!("invalid labels_sid {} in call blob", sid))?,
        ),
        None => None,
    };
    let caller = *strings
        .get(caller_sid)
        .ok_or_else(|| anyhow::anyhow!("invalid caller_sid {} in call blob", caller_sid))?;
    let recv = if recv_plus1 == 0 {
        None
    } else {
        let r = *strings.get(recv_plus1 - 1).ok_or_else(|| {
            anyhow::anyhow!("invalid receiver_sid {} in call blob", recv_plus1 - 1)
        })?;
        Some(r)
    };
    let callee = *strings
        .get(callee_sid)
        .ok_or_else(|| anyhow::anyhow!("invalid callee_sid {} in call blob", callee_sid))?;
    Ok((caller, recv, callee, line, arg_count, labels))
}

/// Decode all calls from a call blob into borrowed `&str` tuples (zero String allocations),
/// preserving exact call order.
pub fn decode_borrowed<'a>(blob: &'a [u8], out: &mut Vec<BorrowedCall<'a>>) -> Result<()> {
    out.clear();
    if blob.is_empty() {
        return Ok(());
    }
    let mut pos = 0usize;
    let (ver, strings) = parse_string_table(blob, &mut pos)?;
    let n_calls = read_varint(blob, &mut pos)?;
    out.reserve(n_calls);
    for _ in 0..n_calls {
        out.push(next_borrowed(blob, &mut pos, ver, &strings)?);
    }
    Ok(())
}

/// The calls of a call blob in exact order, decoded as they are read, so Layer 2 workers (R-a)
/// hold no per-call buffer. The whole blob is checked here first: a corrupt blob fails this
/// call instead of yielding a partial call list.
pub fn calls_borrowed(blob: &[u8]) -> Result<BorrowedCalls<'_>> {
    let mut calls = BorrowedCalls { blob, pos: 0, ver: FORMAT_VERSION, strings: Vec::new(), left: 0 };
    if blob.is_empty() {
        return Ok(calls);
    }
    let (ver, strings) = parse_string_table(blob, &mut calls.pos)?;
    let n_calls = read_varint(blob, &mut calls.pos)?;
    let mut pos = calls.pos;
    for _ in 0..n_calls {
        next_borrowed(blob, &mut pos, ver, &strings)?;
    }
    calls.ver = ver;
    calls.strings = strings;
    calls.left = n_calls;
    Ok(calls)
}

impl<'a> BorrowedCalls<'a> {
    /// The calls from here on by number, for a reader that needs another call than the next one.
    pub fn by_number(&self) -> CallsByNumber<'a> {
        let mut pos = self.pos;
        let mut starts = Vec::with_capacity(self.left);
        for _ in 0..self.left {
            starts.push(pos as u32);
            if next_borrowed(self.blob, &mut pos, self.ver, &self.strings).is_err() {
                break;
            }
        }
        CallsByNumber { blob: self.blob, ver: self.ver, strings: self.strings.clone(), starts }
    }
}

/// The calls of a blob by number. Holds where each one starts, not the calls.
pub struct CallsByNumber<'a> {
    blob: &'a [u8],
    ver: u8,
    strings: Vec<&'a str>,
    starts: Vec<u32>,
}

impl<'a> CallsByNumber<'a> {
    pub fn get(&self, number: usize) -> Option<BorrowedCall<'a>> {
        let mut pos = *self.starts.get(number)? as usize;
        next_borrowed(self.blob, &mut pos, self.ver, &self.strings).ok()
    }

    pub fn len(&self) -> usize {
        self.starts.len()
    }
}

pub struct BorrowedCalls<'a> {
    blob: &'a [u8],
    pos: usize,
    ver: u8,
    strings: Vec<&'a str>,
    left: usize,
}

impl<'a> Iterator for BorrowedCalls<'a> {
    type Item = BorrowedCall<'a>;

    fn next(&mut self) -> Option<BorrowedCall<'a>> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        // `calls_borrowed` already decoded every call without error.
        next_borrowed(self.blob, &mut self.pos, self.ver, &self.strings).ok()
    }
}
/// One stored call, with how the resolver left it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RawCall {
    pub file_id: i64,
    pub caller: String,
    pub receiver: Option<String>,
    pub callee: String,
    pub line: usize,
    /// Number of arguments, where the parser counts them.
    pub args: Option<u8>,
    /// Calls another function than the one around it, which has the same name.
    pub not_itself: bool,
    pub result: CallResult,
}

/// Decode all calls from a call blob into `out`, preserving exact call order. The results are
/// stored apart from the calls: the caller of this fills them in.
pub fn decode(
    blob: &[u8],
    file_id: i64,
    out: &mut Vec<RawCall>,
) -> Result<()> {
    if blob.is_empty() {
        return Ok(());
    }
    let mut pos = 0usize;
    let (ver, strings) = parse_string_table(blob, &mut pos)?;
    let n_calls = read_varint(blob, &mut pos)?;
    out.reserve(n_calls);
    for _ in 0..n_calls {
        let caller_sid = read_varint(blob, &mut pos)?;
        let recv_plus1 = read_varint(blob, &mut pos)?;
        let callee_sid = read_varint(blob, &mut pos)?;
        let (line, args, labels) = read_line_and_arity(blob, &mut pos, ver)?;
        let caller = *strings
            .get(caller_sid)
            .ok_or_else(|| anyhow::anyhow!("invalid caller_sid {} in call blob", caller_sid))?;
        let recv = if recv_plus1 == 0 {
            None
        } else {
            let r = *strings.get(recv_plus1 - 1).ok_or_else(|| {
                anyhow::anyhow!("invalid receiver_sid {} in call blob", recv_plus1 - 1)
            })?;
            Some(split_receiver(r).0.to_string())
        };
        let callee = *strings
            .get(callee_sid)
            .ok_or_else(|| anyhow::anyhow!("invalid callee_sid {} in call blob", callee_sid))?;
        out.push(RawCall {
            file_id,
            caller: caller.to_string(),
            receiver: recv,
            callee: callee.to_string(),
            line,
            args,
            not_itself: split_labels(labels.and_then(|l| strings.get(l).copied())).1,
            result: CallResult::Unknown,
        });
    }
    Ok(())
}

/// Q4: Lend only calls whose `callee_name` is in `wanted_callees`, each with its index in the file,
/// borrowed from the blob, parsing the string table and call records ONCE per
/// file instead of once per `(callee_name, file_id)`.
pub fn visit_matching_callees(
    blob: &[u8],
    wanted_callees: &crate::model::FastSet<&str>,
    mut visit: impl FnMut(usize, BorrowedCall),
) -> Result<()> {
    if blob.is_empty() || wanted_callees.is_empty() {
        return Ok(());
    }
    let mut pos = 0usize;
    let (ver, strings) = parse_string_table(blob, &mut pos)?;
    let mut wanted_sids = vec![false; strings.len()];
    let mut any = false;
    for (i, &s) in strings.iter().enumerate() {
        if wanted_callees.contains(s) {
            wanted_sids[i] = true;
            any = true;
        }
    }
    if !any {
        return Ok(());
    }
    let n_calls = read_varint(blob, &mut pos)?;
    for index in 0..n_calls {
        let caller_sid = read_varint(blob, &mut pos)?;
        let recv_plus1 = read_varint(blob, &mut pos)?;
        let callee_sid = read_varint(blob, &mut pos)?;
        let (line, args, labels) = read_line_and_arity(blob, &mut pos, ver)?;
        if !wanted_sids.get(callee_sid).copied().unwrap_or(false) {
            continue;
        }
        let caller = *strings
            .get(caller_sid)
            .ok_or_else(|| anyhow::anyhow!("invalid caller_sid {} in call blob", caller_sid))?;
        let callee = strings[callee_sid];
        let recv = if recv_plus1 == 0 {
            None
        } else {
            let r = *strings.get(recv_plus1 - 1).ok_or_else(|| {
                anyhow::anyhow!("invalid receiver_sid {} in call blob", recv_plus1 - 1)
            })?;
            Some(split_receiver(r).0)
        };
        visit(index, (caller, recv, callee, line, args, labels.and_then(|l| strings.get(l).copied())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_empty() {
        let blob = encode(&[]);
        assert!(blob.is_empty());
        let mut out = Vec::new();
        decode(&blob, 7, &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn roundtrip_none_receiver_and_non_ascii() {
        let calls = vec![
            ParsedCall {
                caller_qualified_name: "<module>".to_string(),
                receiver: None,
                callee_name: "init_αβγ".to_string(),
                line: 1,
                arg_count: None,
                labels: None,
            },
            ParsedCall {
                caller_qualified_name: "Service::処理".to_string(),
                receiver: Some("this.client".to_string()),
                callee_name: "send".to_string(),
                line: 42,
                arg_count: Some(2),
                labels: None,
            },
            ParsedCall {
                caller_qualified_name: "Service::処理".to_string(),
                receiver: None,
                callee_name: "send".to_string(),
                line: 99,
                arg_count: Some(0),
                labels: None,
            },
        ];
        let blob = encode(&calls);
        let mut borrowed = Vec::new();
        decode_borrowed(&blob, &mut borrowed).unwrap();
        assert_eq!(borrowed.len(), 3);
        assert_eq!(borrowed[0].4, None);
        assert_eq!(borrowed[1].4, Some(2));
        assert_eq!(borrowed[2].4, Some(0));
        let mut out = Vec::new();
        decode(&blob, 11, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], raw(11, "<module>", None, "init_αβγ", 1));
        assert_eq!(out[1], RawCall { args: Some(2), ..raw(11, "Service::処理", Some("this.client"), "send", 42) });
        assert_eq!(out[2], RawCall { args: Some(0), ..raw(11, "Service::処理", None, "send", 99) });

        let mut filtered = Vec::new();
        let wanted = ["send"].into_iter().collect();
        visit_matching_callees(&blob, &wanted, |index, call| filtered.push((index, call.3))).unwrap();
        assert_eq!(filtered, [(1, 42), (2, 99)]);
    }

    fn raw(file_id: i64, caller: &str, receiver: Option<&str>, callee: &str, line: usize) -> RawCall {
        RawCall {
            file_id,
            caller: caller.into(),
            receiver: receiver.map(str::to_string),
            callee: callee.into(),
            line,
            args: None,
            not_itself: false,
            result: CallResult::Unknown,
        }
    }

    #[test]
    fn roundtrip_100k_calls_repeated_strings() {
        let mut calls = Vec::with_capacity(100_000);
        for i in 0..100_000usize {
            calls.push(ParsedCall {
                caller_qualified_name: format!("Svc::fn_{}", i % 50),
                receiver: if i % 3 == 0 {
                    None
                } else {
                    Some(format!("obj_{}", i % 20))
                },
                callee_name: format!("callee_{}", i % 100),
                line: i + 1,
                arg_count: None,
                labels: None,
            });
        }
        let blob = encode(&calls);
        assert!(blob.len() < 1_200_000, "blob should be compact, got {} bytes", blob.len());
        let mut out = Vec::new();
        decode(&blob, 5, &mut out).unwrap();
        assert_eq!(out.len(), 100_000);
        assert_eq!(out[0], raw(5, "Svc::fn_0", None, "callee_0", 1));
        assert_eq!(out[99_999], raw(5, "Svc::fn_49", None, "callee_99", 100_000));
        assert_eq!(out[99_998], raw(5, "Svc::fn_48", Some("obj_18"), "callee_98", 99_999));
    }
}

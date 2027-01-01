//! S2 per-file resolver input blob: precomputes slim symbols (with signature flags,
//! test-nested flag, and return types), cross-file bindings, field types, supertypes,
//! Python property sets, and imports on parse workers so the resolver replaces 6 SQLite
//! table scans and repo-wide signature parsing with parallel blob decoding.
//!
//! Layout:
//!   `[ver: u8][iface_len: varint][iface_bytes][local_bytes]`
//!
//! `iface_bytes` contains only cross-file-visible resolver inputs (with its own string table),
//! so its blake3 digest (plus literal values) is the S0 cross-file interface fingerprint by
//! construction. `local_bytes` contains per-file line numbers and Markdown heading docs.
use super::*;
use crate::model::{FastMap, SymbolKind};
use anyhow::{bail, Result};

const FORMAT_VERSION: u8 = 5;

/// In a symbol's `bools` byte: see `DecodedResolverFile::headers`.
const HAS_HEADER: u8 = 1 << 2;
/// In a symbol's `bools` byte: see `ResolverSymbol::file_private`.
const FILE_PRIVATE: u8 = 1 << 3;
/// In a symbol's `bools` byte: see `ResolverSymbol::is_partial`.
const IS_PARTIAL: u8 = 1 << 4;
/// In a symbol's `bools` byte: `ResolverSymbol::type_params` follows.
const HAS_TYPE_PARAMS: u8 = 1 << 5;
/// In a symbol's `bools` byte: see `ResolverSymbol::is_abstract`.
const IS_ABSTRACT: u8 = 1 << 6;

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
            bail!("truncated varint in resolver blob");
        }
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as usize) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= usize::BITS {
            bail!("varint overflow in resolver blob");
        }
    }
}

#[inline]
fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8> {
    if *pos >= buf.len() {
        bail!("truncated byte in resolver blob");
    }
    let b = buf[*pos];
    *pos += 1;
    Ok(b)
}

#[inline]
fn read_str<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a str> {
    let len = read_varint(buf, pos)?;
    if *pos + len > buf.len() {
        bail!("truncated string in resolver blob");
    }
    let s = std::str::from_utf8(&buf[*pos..*pos + len])?;
    *pos += len;
    Ok(s)
}

#[inline]
fn str_at<'a>(strings: &[&'a str], id: usize) -> Result<&'a str> {
    strings
        .get(id)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("invalid string id {} in resolver blob", id))
}

#[inline]
fn opt_str_ref<'a>(strings: &[&'a str], id_plus1: usize) -> Result<Option<&'a str>> {
    if id_plus1 == 0 {
        Ok(None)
    } else {
        Ok(Some(str_at(strings, id_plus1 - 1)?))
    }
}

pub(crate) struct DecodedResolverFile {
    pub symbols: Vec<ResolverSymbol>,
    pub headings: Vec<(i64, i64, usize, String, String)>,
    pub fn_returns: Vec<super::FnReturn>,
    pub default_export: Option<String>,
    pub module_bindings: Vec<(String, String)>,
    pub member_bindings: Vec<(String, String, String)>,
    pub imports: crate::symindex::RawImports,
    pub field_types: Vec<(i64, String, String, String)>,
    pub supertypes: Vec<(i64, String, String)>,
    pub py_prop_sets: Vec<(String, String)>,
    /// Swift functions and inits: `(symbol id, parameter list)`.
    pub swift_sigs: Vec<(i64, crate::swift_args::SwiftSig)>,
    /// Of a Java method whose stored signature is cut the whole header, of a Go method what it takes and gives
    /// (`go_types::method_shape`), by the id of the symbol.
    pub headers: Vec<(i64, String)>,
    /// What each C# method gives (`interface::csharp_return_type`): `(symbol id, type)`.
    pub csharp_returns: Vec<(i64, String)>,
}

/// Encode S2 resolver blob AND derive the 64-byte S0 `Fingerprints` directly from its
/// interface and local sections (plus literals, function-scoped `binding_blob`, and `call_blob`).
pub(crate) fn encode_with_fingerprints(
    pf: &ParsedFile,
    py_prop_sets: &[(String, String)],
    binding_blob: &[u8],
    call_blob: &[u8],
) -> (Vec<u8>, interface::Fingerprints) {
    // Precompute signature flags and optional return types once on the parse worker.
    let mut sym_precomp: Vec<(u16, Option<String>)> = Vec::with_capacity(pf.symbols.len());
    let headers: Vec<std::borrow::Cow<'_, str>> = pf.symbols.iter().map(|s| s.header()).collect();
    for (i, s) in pf.symbols.iter().enumerate() {
        let header = headers[i].as_ref();
        let (flags, rty) = interface::signature_inputs(pf.language, s.kind, header);
        let is_function = matches!(s.kind, SymbolKind::Function | SymbolKind::Method);
        let rty = if pf.language == Language::Swift && is_function { interface::swift_return_type(header) } else { rty };
        let rty = if rty.is_none() && pf.language == Language::Php && matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
            interface::php_return_type(header, &s.doc)
        } else if rty.is_none() && pf.language == Language::CSharp && s.kind == SymbolKind::Method {
            interface::csharp_return_type(header, &s.name).map(|ty| {
                let alias = pf.field_types.iter().find(|(alias, field, _)| field == "=" && *alias == ty);
                alias.map_or(ty, |(_, _, of)| of.clone())
            })
        } else if rty.is_none() && pf.language == Language::Java && s.kind == SymbolKind::Method {
            interface::java_return_type(header, &s.name)
        } else if rty.is_none() && pf.language == Language::Kotlin && s.kind == SymbolKind::Variable && !s.qualified_name.contains("::") {
            interface::kotlin_val_type(header, &s.name)
        } else { rty };
        sym_precomp.push((flags, rty));
    }
    if matches!(pf.language, Language::Java | Language::Kotlin) {
        let self_params: FastMap<&str, &str> = pf
            .symbols
            .iter()
            .zip(&headers)
            .filter(|(s, _)| matches!(s.kind, SymbolKind::Class | SymbolKind::Interface))
            .filter_map(|(s, h)| Some((s.qualified_name.as_str(), interface::self_type_param(h, &s.name)?)))
            .collect();
        for (s, (_, rty)) in pf.symbols.iter().zip(sym_precomp.iter_mut()) {
            let owner = s.qualified_name.rsplit_once_cc().map_or("", |(o, _)| o);
            if rty.is_some() && self_params.get(owner).copied() == rty.as_deref() {
                *rty = Some("Self".to_string());
            }
        }
    }

    let shapes: Vec<Option<String>> = pf.symbols.iter().zip(&headers).map(|(s, header)| interface::go_shape(pf.language, s.kind, header)).collect();

    // Intern all interface-section strings in a file-local table.
    let mut strings: Vec<&str> = Vec::with_capacity(pf.symbols.len() * 2 + pf.imports.len() * 2);
    let mut str_idx: FastMap<&str, usize> =
        FastMap::with_capacity_and_hasher(pf.symbols.len() * 2 + 16, Default::default());
    fn intern_str<'a>(
        s: &'a str,
        strings: &mut Vec<&'a str>,
        str_idx: &mut FastMap<&'a str, usize>,
    ) -> usize {
        if let Some(&id) = str_idx.get(s) {
            id
        } else {
            let id = strings.len();
            strings.push(s);
            str_idx.insert(s, id);
            id
        }
    }

    // Pass 1: intern every string and collect compact integer tuples.
    let track_arity = matches!(
        pf.language,
        Language::Java | Language::CSharp | Language::Cpp | Language::C | Language::Kotlin
    );
    let mut enc_syms: Vec<(usize, usize, u8, u8, u16, usize, Option<(u8, u8)>, usize, Option<usize>, u8)> =
        Vec::with_capacity(pf.symbols.len());
    // Swift parameter lists by declaration line; a list goes to the first callable there.
    let mut swift_params: FastMap<usize, &str> = FastMap::default();
    for (line, params) in pf.swift_params.iter().rev() {
        swift_params.insert(*line, params);
    }
    let mut enc_sups: Vec<(usize, usize)> = Vec::new();
    let partial_classes: Vec<&str> = pf
        .symbols
        .iter()
        .filter(|s| interface::is_partial_class(pf.language, s.kind, &s.signature))
        .map(|s| s.qualified_name.as_str())
        .collect();
    for (((s, (flags, rty)), header), shape) in pf.symbols.iter().zip(sym_precomp.iter()).zip(&headers).zip(&shapes) {
        let name_sid = intern_str(s.name.as_str(), &mut strings, &mut str_idx);
        let qname_sid = intern_str(s.qualified_name.as_str(), &mut strings, &mut str_idx);
        let ret_plus1 = match rty.as_deref() {
            Some(r) => intern_str(r, &mut strings, &mut str_idx) + 1,
            None => 0,
        };
        let made = super::interface::kotlin_constructor(pf.language, s.kind, header);
        let arity = if track_arity {
            super::interface::parse_param_arity(pf.language, s.kind, header).or(made.map(|(min, max, _)| (min, max)))
        } else {
            None
        };
        let mut eff_flags = if arity.is_some() {
            *flags | super::SYM_FLAG_HAS_ARITY | made.map_or(0, |(.., hidden)| hidden)
        } else {
            *flags
        };
        let params_sid = if matches!(
            s.kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Field
        ) {
            swift_params.remove(&s.start_line)
        } else {
            None
        };
        let params_sid = match params_sid {
            Some(p) => {
                eff_flags |= super::SYM_FLAG_SWIFT_PARAMS;
                intern_str(p, &mut strings, &mut str_idx)
            }
            None => 0,
        };
        let java_header = (pf.language == Language::Java && s.long_header.is_some()).then_some(header.as_ref());
        let header_sid = shape.as_deref().or(java_header).map(|header| intern_str(header, &mut strings, &mut str_idx));
        let type_params = interface::csharp_type_params(pf.language, s.kind, header, &s.name);
        let bools = (s.exported as u8)
            | ((s.is_test as u8) << 1)
            | if header_sid.is_some() { HAS_HEADER } else { 0 }
            | if interface::closed_to_other_files(pf.language, &s.signature)
                && !s.qualified_name.rsplit_once_cc().is_some_and(|(owner, _)| partial_classes.contains(&owner))
            {
                FILE_PRIVATE
            } else {
                0
            }
            | if interface::is_partial_class(pf.language, s.kind, &s.signature) { IS_PARTIAL } else { 0 }
            | if type_params > 0 { HAS_TYPE_PARAMS } else { 0 }
            | if interface::is_abstract(pf.language, s.kind, header) { IS_ABSTRACT } else { 0 };
        enc_syms.push((
            name_sid,
            qname_sid,
            s.kind.as_code(),
            bools,
            eff_flags,
            ret_plus1,
            arity,
            params_sid,
            header_sid,
            type_params,
        ));
        for sup in &s.supertypes {
            let sup_sid = intern_str(sup.as_str(), &mut strings, &mut str_idx);
            enc_sups.push((qname_sid, sup_sid));
        }
    }
    for (class, base) in &pf.extension_bases {
        let class = intern_str(class, &mut strings, &mut str_idx);
        enc_sups.push((class, intern_str(base, &mut strings, &mut str_idx)));
    }

    let mut enc_binds: Vec<(usize, usize, usize)> = Vec::new();
    for (scope, var, hint) in &pf.local_bindings {
        if bindblob::is_crossfile_scope(scope.as_str()) {
            let s_id = intern_str(scope.as_str(), &mut strings, &mut str_idx);
            let v_id = intern_str(var.as_str(), &mut strings, &mut str_idx);
            let h_id = intern_str(hint.as_str(), &mut strings, &mut str_idx);
            enc_binds.push((s_id, v_id, h_id));
        }
    }

    let mut enc_fts: Vec<(usize, usize, usize)> = Vec::with_capacity(pf.field_types.len());
    for (owner, fname, fty) in &pf.field_types {
        let o_id = intern_str(owner.as_str(), &mut strings, &mut str_idx);
        let f_id = intern_str(fname.as_str(), &mut strings, &mut str_idx);
        let t_id = intern_str(fty.as_str(), &mut strings, &mut str_idx);
        enc_fts.push((o_id, f_id, t_id));
    }

    let mut enc_pps: Vec<(usize, usize)> = Vec::with_capacity(py_prop_sets.len());
    for (caller, callee) in py_prop_sets {
        let c_id = intern_str(caller.as_str(), &mut strings, &mut str_idx);
        let n_id = intern_str(callee.as_str(), &mut strings, &mut str_idx);
        enc_pps.push((c_id, n_id));
    }

    let mut enc_imps: Vec<(usize, usize, usize)> = Vec::with_capacity(pf.imports.len());
    for imp in &pf.imports {
        let m_id = intern_str(imp.raw_module.as_str(), &mut strings, &mut str_idx);
        let n_p1 = match imp.imported_name.as_deref() {
            Some(n) => intern_str(n, &mut strings, &mut str_idx) + 1,
            None => 0,
        };
        let a_p1 = match imp.alias.as_deref() {
            Some(a) => intern_str(a, &mut strings, &mut str_idx) + 1,
            None => 0,
        };
        enc_imps.push((m_id, n_p1, a_p1));
    }

    // Serialize interface section.
    let str_bytes: usize = strings.iter().map(|s| s.len() + 2).sum();
    let mut iface = Vec::with_capacity(
        32 + str_bytes
            + enc_syms.len() * 8
            + enc_binds.len() * 4
            + enc_fts.len() * 4
            + enc_sups.len() * 3
            + enc_pps.len() * 3
            + enc_imps.len() * 4,
    );
    iface.push(pf.language.as_code());
    iface.push((pf.is_test as u8) | ((pf.is_es_module as u8) << 1));
    write_varint(strings.len(), &mut iface);
    for s in &strings {
        write_varint(s.len(), &mut iface);
        iface.extend_from_slice(s.as_bytes());
    }
    write_varint(enc_syms.len(), &mut iface);
    for (name_sid, qname_sid, kind_code, bools, flags, ret_plus1, arity, params_sid, header_sid, type_params) in enc_syms {
        write_varint(name_sid, &mut iface);
        write_varint(qname_sid, &mut iface);
        iface.push(kind_code);
        iface.push(bools);
        write_varint(flags as usize, &mut iface);
        write_varint(ret_plus1, &mut iface);
        if let Some((amin, amax)) = arity {
            iface.push(amin);
            iface.push(amax);
        }
        if flags & super::SYM_FLAG_SWIFT_PARAMS != 0 {
            write_varint(params_sid, &mut iface);
        }
        if let Some(header_sid) = header_sid {
            write_varint(header_sid, &mut iface);
        }
        if bools & HAS_TYPE_PARAMS != 0 {
            iface.push(type_params);
        }
    }
    write_varint(enc_binds.len(), &mut iface);
    for (s_id, v_id, h_id) in enc_binds {
        write_varint(s_id, &mut iface);
        write_varint(v_id, &mut iface);
        write_varint(h_id, &mut iface);
    }
    write_varint(enc_fts.len(), &mut iface);
    for (o_id, f_id, t_id) in enc_fts {
        write_varint(o_id, &mut iface);
        write_varint(f_id, &mut iface);
        write_varint(t_id, &mut iface);
    }
    write_varint(enc_sups.len(), &mut iface);
    for (q_id, s_id) in enc_sups {
        write_varint(q_id, &mut iface);
        write_varint(s_id, &mut iface);
    }
    write_varint(enc_pps.len(), &mut iface);
    for (c_id, n_id) in enc_pps {
        write_varint(c_id, &mut iface);
        write_varint(n_id, &mut iface);
    }
    write_varint(enc_imps.len(), &mut iface);
    for (m_id, n_p1, a_p1) in enc_imps {
        write_varint(m_id, &mut iface);
        write_varint(n_p1, &mut iface);
        write_varint(a_p1, &mut iface);
    }

    // Serialize local section (positions + import lines). Markdown heading `doc` prose stays
    // in `symbols.doc` instead of being duplicated in `resolver_inputs`, and is hashed into
    // `local_h` below so S0 local-change fingerprinting detects doc edits identically.
    let mut local = Vec::with_capacity(pf.symbols.len() * 4 + pf.imports.len() * 2 + 16);
    for s in &pf.symbols {
        write_varint(s.start_line, &mut local);
        write_varint(s.end_line, &mut local);
    }
    for imp in &pf.imports {
        write_varint(imp.line, &mut local);
    }

    // Derive S0 Fingerprints directly from `iface` (plus literal values) and `local`
    // (plus heading doc prose, function-scoped bindings, literal lines, and calls).
    let mut public_h = blake3::Hasher::new();
    public_h.update(b"s2v1");
    public_h.update(&(iface.len() as u64).to_le_bytes());
    public_h.update(&iface);
    public_h.update(&(pf.literals.len() as u64).to_le_bytes());
    for (val, _) in &pf.literals {
        public_h.update(&(val.len() as u64).to_le_bytes());
        public_h.update(val.as_bytes());
    }
    // Java and Kotlin overloads are told apart by parameter types, read from the stored signatures.
    if pf.language.is_jvm() {
        for (s, header) in pf.symbols.iter().zip(&headers) {
            if matches!(s.kind, SymbolKind::Method | SymbolKind::Function) {
                public_h.update(&(header.len() as u64).to_le_bytes());
                public_h.update(header.as_bytes());
            }
        }
    }

    let mut local_h = blake3::Hasher::new();
    local_h.update(b"s2l2");
    local_h.update(&(local.len() as u64).to_le_bytes());
    local_h.update(&local);
    for s in &pf.symbols {
        if s.kind == SymbolKind::Heading {
            local_h.update(&(s.doc.len() as u64).to_le_bytes());
            local_h.update(s.doc.as_bytes());
        }
    }
    local_h.update(&(binding_blob.len() as u64).to_le_bytes());
    local_h.update(binding_blob);
    local_h.update(&(pf.literals.len() as u64).to_le_bytes());
    for (_, line) in &pf.literals {
        local_h.update(&(*line as u64).to_le_bytes());
    }
    local_h.update(&(call_blob.len() as u64).to_le_bytes());
    local_h.update(call_blob);

    let mut fp_bytes = [0u8; 64];
    fp_bytes[..32].copy_from_slice(public_h.finalize().as_bytes());
    fp_bytes[32..].copy_from_slice(local_h.finalize().as_bytes());

    let mut blob = Vec::with_capacity(10 + iface.len() + local.len());
    blob.push(FORMAT_VERSION);
    write_varint(iface.len(), &mut blob);
    blob.extend_from_slice(&iface);
    blob.extend_from_slice(&local);

    (blob, interface::Fingerprints(fp_bytes))
}

/// Which import rows `decode` keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportRows {
    All,
    /// Skipped without allocating (e.g. non-target file under persisted barrels).
    None,
    /// Only the namespace that a PHP or C# file declares: which file has a class depends on it.
    Namespace,
}

/// The interface section of an unpacked blob, the local section, the interface's string table and
/// the position after it.
type Sections<'b> = (&'b [u8], &'b [u8], Vec<&'b str>, usize);

fn sections(blob: &[u8]) -> Result<Sections<'_>> {
    if blob.is_empty() {
        bail!("empty resolver blob");
    }
    let mut pos = 0usize;
    let ver = read_u8(blob, &mut pos)?;
    if ver != FORMAT_VERSION {
        bail!("unsupported resolver blob version {}", ver);
    }
    let iface_len = read_varint(blob, &mut pos)?;
    if pos + iface_len > blob.len() {
        bail!("truncated interface section in resolver blob");
    }
    let iface = &blob[pos..pos + iface_len];
    let local = &blob[pos + iface_len..];

    let mut ipos = 0usize;
    let _lang = read_u8(iface, &mut ipos)?;
    let _meta = read_u8(iface, &mut ipos)?;
    let n_strings = read_varint(iface, &mut ipos)?;
    let mut strings: Vec<&str> = Vec::with_capacity(n_strings);
    for _ in 0..n_strings {
        strings.push(read_str(iface, &mut ipos)?);
    }
    Ok((iface, local, strings, ipos))
}

/// The names of the file's functions whose return type `wanted` accepts, and of such fields.
pub(crate) fn members_of_type(blob: &[u8], wanted: impl Fn(&str) -> bool) -> Result<Vec<String>> {
    if !sections(super::unpack_blob(blob)?.as_ref())?.2.iter().any(|s| wanted(s)) {
        return Ok(Vec::new());
    }
    let file = decode(0, 0, blob, ImportRows::None)?;
    // C#: `Task<Foo>` is not among the others.
    let symbols = &file.symbols;
    let long = file.csharp_returns.iter().filter(|(_, ty)| wanted(ty)).filter_map(|(id, _)| Some(symbols.get(*id as usize)?.name().to_owned()));
    let returns = file.fn_returns.iter().filter(|f| wanted(f.return_type())).map(|f| f.name().to_owned()).chain(long);
    let fields = file.field_types.into_iter().filter(|f| f.2 != "=" && wanted(&f.3)).map(|f| f.2);
    Ok(returns.chain(fields).collect())
}

/// What the `using` and `typedef` names of a C or C++ file stand for.
pub(crate) fn aliases(blob: &[u8]) -> Result<Vec<(String, String)>> {
    if !sections(super::unpack_blob(blob)?.as_ref())?.2.contains(&"=") {
        return Ok(Vec::new());
    }
    let fields = decode(0, 0, blob, ImportRows::None)?.field_types;
    Ok(fields.into_iter().filter(|f| f.2 == "=").map(|f| (f.1, f.3)).collect())
}

/// Decode one file's S2 resolver blob into the exact structures consumed by `resolver.rs`.
pub(crate) fn decode(
    file_id: i64,
    first_sym_id: i64,
    blob: &[u8],
    import_rows: ImportRows,
) -> Result<DecodedResolverFile> {
    let unpacked = super::unpack_blob(blob)?;
    let (iface, local, strings, mut ipos) =
        sections(unpacked.as_ref()).with_context(|| format!("file_id {file_id}"))?;
    let mut lpos = 0usize;

    let is_csharp = iface.first() == Some(&Language::CSharp.as_code());
    let n_syms = read_varint(iface, &mut ipos)?;
    let mut symbols = Vec::with_capacity(n_syms);
    let mut swift_sigs = Vec::new();
    let mut headers = Vec::new();
    let mut csharp_returns = Vec::new();
    let mut headings = Vec::new();
    let mut fn_returns = Vec::new();
    for idx in 0..n_syms {
        let name = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let qname = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let kind = SymbolKind::from_code(read_u8(iface, &mut ipos)?);
        let bools = read_u8(iface, &mut ipos)?;
        let exported = (bools & 1) != 0;
        let is_test = (bools & 2) != 0;
        let flags = read_varint(iface, &mut ipos)? as u16;
        let ret_plus1 = read_varint(iface, &mut ipos)?;
        let (arity_min, arity_max) = if (flags & super::SYM_FLAG_HAS_ARITY) != 0 {
            (read_u8(iface, &mut ipos)?, read_u8(iface, &mut ipos)?)
        } else {
            (0, u8::MAX)
        };
        if (flags & super::SYM_FLAG_SWIFT_PARAMS) != 0 {
            let params = str_at(&strings, read_varint(iface, &mut ipos)?)?;
            if let Some(sig) = crate::swift_args::SwiftSig::from_stored(params) {
                swift_sigs.push((first_sym_id + idx as i64, sig));
            }
        }
        let flags = flags & !super::SYM_FLAG_SWIFT_PARAMS;
        if bools & HAS_HEADER != 0 {
            let header = str_at(&strings, read_varint(iface, &mut ipos)?)?;
            headers.push((first_sym_id + idx as i64, header.to_string()));
        }
        let type_params = if bools & HAS_TYPE_PARAMS != 0 { read_u8(iface, &mut ipos)? } else { 0 };

        let start_line = read_varint(local, &mut lpos)?;
        let end_line = read_varint(local, &mut lpos)?;
        let sym_id = first_sym_id + idx as i64;

        if kind == SymbolKind::Heading {
            headings.push((file_id, sym_id, start_line, name.to_string(), String::new()));
        }
        if ret_plus1 != 0 {
            let rty = str_at(&strings, ret_plus1 - 1)?;
            if !is_csharp || interface::is_plain_type(rty) {
                fn_returns.push(super::FnReturn::new(file_id, name, qname, rty));
            }
            if is_csharp {
                csharp_returns.push((sym_id, rty.to_string()));
            }
        }
        symbols.push(ResolverSymbol {
            file_private: bools & FILE_PRIVATE != 0,
            is_partial: bools & IS_PARTIAL != 0,
            is_abstract: bools & IS_ABSTRACT != 0,
            type_params,
            id: sym_id,
            file_id,
            names: super::SymNames::new(name, qname),
            kind,
            start_line: start_line as u32,
            end_line: end_line as u32,
            exported,
            is_test,
            flags,
            arity_min,
            arity_max,
        });
    }

    let n_binds = read_varint(iface, &mut ipos)?;
    let mut default_export: Option<String> = None;
    let mut module_bindings: Vec<(String, String)> = Vec::new();
    let mut member_bindings: Vec<(String, String, String)> = Vec::new();
    for _ in 0..n_binds {
        let scope = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let var = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let hint = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        if scope == "@default_export" {
            if var == "default" {
                default_export = Some(hint.to_string());
            }
        } else if scope == "<module>" {
            module_bindings.push((var.to_string(), hint.to_string()));
        } else {
            member_bindings.push((scope.to_string(), var.to_string(), hint.to_string()));
        }
    }

    let n_fts = read_varint(iface, &mut ipos)?;
    let mut field_types = Vec::with_capacity(n_fts);
    for _ in 0..n_fts {
        let owner = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let fname = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let fty = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        field_types.push((file_id, owner.to_string(), fname.to_string(), fty.to_string()));
    }

    let n_sups = read_varint(iface, &mut ipos)?;
    let mut supertypes = Vec::with_capacity(n_sups);
    for _ in 0..n_sups {
        let qname = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let sup = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        supertypes.push((file_id, qname.to_string(), sup.to_string()));
    }

    let n_pps = read_varint(iface, &mut ipos)?;
    let mut py_prop_sets = Vec::with_capacity(n_pps);
    for _ in 0..n_pps {
        let caller = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        let callee = str_at(&strings, read_varint(iface, &mut ipos)?)?;
        py_prop_sets.push((caller.to_string(), callee.to_string()));
    }

    let mut imports = crate::symindex::RawImports::default();
    if import_rows != ImportRows::None {
        let n_imps = read_varint(iface, &mut ipos)?;
        for _ in 0..n_imps {
            let raw_mod = str_at(&strings, read_varint(iface, &mut ipos)?)?;
            let imp_name = opt_str_ref(&strings, read_varint(iface, &mut ipos)?)?;
            let alias = opt_str_ref(&strings, read_varint(iface, &mut ipos)?)?;
            let line = read_varint(local, &mut lpos)?;
            if import_rows == ImportRows::All || raw_mod.starts_with("__php_ns__:") || raw_mod.starts_with("__cs_namespace__:") {
                imports.push(file_id, raw_mod, imp_name, alias, line);
            }
        }
    }

    Ok(DecodedResolverFile {
        symbols,
        swift_sigs,
        headers,
        csharp_returns,
        headings,
        fn_returns,
        default_export,
        module_bindings,
        member_bindings,
        imports,
        field_types,
        supertypes,
        py_prop_sets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Language, ParsedImport, ParsedSymbol};

    #[test]
    fn roundtrip_and_interface_fingerprint_stability() {
        let base_pf = ParsedFile {
            rel_path: "src/app.ts".into(),
            language: Language::TypeScript,
            hash: "h1".into(),
            mtime: 1,
            mtime_ns: 1,
            file_size: 100,
            line_count: 20,
            is_test: false,
            is_es_module: true,
            file_fts_text: String::new(),
            has_parse_error: false,
            swift_params: Vec::new(),
            extension_bases: Vec::new(),
            symbols: vec![
                ParsedSymbol {
                    long_header: None,
                    name: "Foo".into(),
                    qualified_name: "Foo".into(),
                    kind: SymbolKind::Class,
                    start_line: 1,
                    end_line: 10,
                    signature: "export default class Foo".into(),
                    doc: String::new(),
                    body_snippet: String::new(),
                    exported: true,
                    is_test: false,
                    supertypes: vec!["Base".into()],
                },
                ParsedSymbol {
                    long_header: None,
                    name: "make".into(),
                    qualified_name: "Foo::make".into(),
                    kind: SymbolKind::Method,
                    start_line: 3,
                    end_line: 8,
                    signature: "make(): Bar".into(),
                    doc: String::new(),
                    body_snippet: String::new(),
                    exported: true,
                    is_test: false,
                    supertypes: vec![],
                },
            ],
            imports: vec![ParsedImport {
                raw_module: "./base".into(),
                imported_name: Some("Base".into()),
                alias: None,
                line: 1,
            }],
            calls: vec![],
            local_bindings: vec![
                ("<module>".into(), "svc".into(), "Foo".into()),
                ("@default_export".into(), "default".into(), "Foo".into()),
                ("@member:Foo".into(), "Sub".into(), "SubClass".into()),
                ("Foo::make".into(), "tmp".into(), "Bar".into()),
            ],
            field_types: vec![("Foo".into(), "bar".into(), "Bar".into())],
            literals: vec![("/api/v1/items".into(), 5)],
        };
        let pps = vec![("Foo::make".into(), "bar".into())];
        let bblob = bindblob::encode(&base_pf.local_bindings);
        let (blob1, fp1) = encode_with_fingerprints(&base_pf, &pps, &bblob, b"calls_v1");

        // Shift lines + change calls -> public hash MUST match, local hash MUST differ.
        let mut shifted = base_pf.clone();
        shifted.symbols[0].start_line = 5;
        shifted.symbols[0].end_line = 14;
        shifted.imports[0].line = 2;
        shifted.literals[0].1 = 9;
        let (_blob2, fp2) = encode_with_fingerprints(&shifted, &pps, &bblob, b"calls_v2");
        assert_eq!(fp1.0[..32], fp2.0[..32], "public interface hash should match");
        assert_ne!(fp1.0[32..], fp2.0[32..], "local hash should differ");

        // Decode with imports enabled and disabled.
        let dec = decode(7, 100, &blob1, ImportRows::All).unwrap();
        assert_eq!(dec.symbols.len(), 2);
        assert_eq!(dec.symbols[0].id, 100);
        assert_eq!(dec.symbols[1].id, 101);
        assert!(dec.symbols[0].is_export_default());
        assert_eq!(dec.fn_returns, vec![super::super::FnReturn::new(7, "make", "Foo::make", "Bar")]);
        assert_eq!(dec.default_export.as_deref(), Some("Foo"));
        assert_eq!(dec.module_bindings, vec![("svc".into(), "Foo".into())]);
        assert_eq!(
            dec.member_bindings,
            vec![("@member:Foo".into(), "Sub".into(), "SubClass".into())]
        );
        assert_eq!(dec.field_types, vec![(7, "Foo".into(), "bar".into(), "Bar".into())]);
        assert_eq!(dec.supertypes, vec![(7, "Foo".into(), "Base".into())]);
        assert_eq!(dec.py_prop_sets, vec![("Foo::make".into(), "bar".into())]);
        assert_eq!(dec.imports.len(), 1);
        assert_eq!(dec.imports.get(0).4, 1);

        let dec_no_imp = decode(7, 100, &blob1, ImportRows::None).unwrap();
        assert_eq!(dec_no_imp.imports.len(), 0);
        assert_eq!(dec_no_imp.symbols.len(), 2);
    }
}

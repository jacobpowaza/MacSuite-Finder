//! Small accessors for walking dynamically typed D-Bus values (`v`, `a{sv}` entries).
//!
//! Portal options arrive as `a{sv}`; these helpers look through nested variants and return
//! `None` on a type mismatch, so a malformed option is ignored rather than fatal (the same
//! leniency `g_variant_lookup` gives the GTK backend).

use zbus::Variant;

/// Strips any number of `v` wrappers.
pub(crate) fn peel<'b, 'a>(mut v: &'b Variant<'a>) -> &'b Variant<'a> {
    while let Variant::Variant(inner) = v {
        v = inner;
    }
    v
}

pub(crate) fn as_str<'b>(v: &'b Variant<'_>) -> Option<&'b str> {
    match peel(v) {
        Variant::Str(s) => Some(s),
        _ => None,
    }
}

pub(crate) fn as_bool(v: &Variant<'_>) -> Option<bool> {
    match peel(v) {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}

pub(crate) fn as_u32(v: &Variant<'_>) -> Option<u32> {
    match peel(v) {
        Variant::U32(n) => Some(*n),
        _ => None,
    }
}

pub(crate) fn as_array<'b, 'a>(v: &'b Variant<'a>) -> Option<&'b [Variant<'a>]> {
    match peel(v) {
        Variant::Array(a) => Some(a.inner()),
        _ => None,
    }
}

pub(crate) fn as_fields<'b, 'a>(v: &'b Variant<'a>) -> Option<&'b [Variant<'a>]> {
    match peel(v) {
        Variant::Structure(s) => Some(s.fields()),
        _ => None,
    }
}

/// An `ay` as bytes.
pub(crate) fn as_bytes(v: &Variant<'_>) -> Option<Vec<u8>> {
    as_array(v)?
        .iter()
        .map(|b| match b {
            Variant::U8(b) => Some(*b),
            _ => None,
        })
        .collect()
}

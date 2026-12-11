//! Readers for the files this crate writes, for tests: a small FIT decoder and a check that TCX
//! text is well formed. They panic on anything unexpected, which is what a test wants. Built
//! for this crate's tests and, with the feature `test-support`, for the tests of crates that
//! use it.

#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "test support: a failed expectation is a failed test"
)]

use crate::crc16;
use crate::fit::HEADER_LEN;

/// (field number, size, base type) of a definition message.
type FieldDef = (u8, u8, u8);

/// One decoded data message.
#[derive(Debug)]
pub struct Msg {
    pub global: u16,
    /// (field number, base type, raw bytes)
    pub fields: Vec<(u8, u8, Vec<u8>)>,
}

impl Msg {
    pub fn raw(&self, num: u8) -> Option<&[u8]> {
        self.fields
            .iter()
            .find(|(n, _, _)| *n == num)
            .map(|(_, _, b)| b.as_slice())
    }

    pub fn has(&self, num: u8) -> bool {
        self.raw(num).is_some()
    }

    pub fn u8(&self, num: u8) -> u8 {
        self.raw(num).expect("field")[0]
    }

    pub fn u16(&self, num: u8) -> u16 {
        let b = self.raw(num).expect("field");
        u16::from_le_bytes([b[0], b[1]])
    }

    pub fn i16(&self, num: u8) -> i16 {
        let b = self.raw(num).expect("field");
        i16::from_le_bytes([b[0], b[1]])
    }

    pub fn u32(&self, num: u8) -> u32 {
        let b = self.raw(num).expect("field");
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    pub fn string(&self, num: u8) -> String {
        let b = self.raw(num).expect("field");
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8(b[..end].to_vec()).expect("utf-8")
    }
}

/// Decodes a FIT file with normal headers, checking sizes and both CRCs.
pub fn decode(bytes: &[u8]) -> Vec<Msg> {
    assert!(bytes.len() >= HEADER_LEN + 2, "too short");
    let header_len = usize::from(bytes[0]);
    assert_eq!(header_len, 14);
    assert_eq!(&bytes[8..12], b".FIT");
    assert_eq!(
        crc16(&bytes[..12]),
        u16::from_le_bytes([bytes[12], bytes[13]]),
        "header CRC"
    );
    let data_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    assert_eq!(bytes.len(), header_len + data_size + 2, "data size");
    assert_eq!(crc16(bytes), 0, "file CRC");

    let mut defs: [Option<(u16, Vec<FieldDef>)>; 16] = Default::default();
    let mut msgs = Vec::new();
    let mut i = header_len;
    let end = header_len + data_size;
    while i < end {
        let h = bytes[i];
        i += 1;
        assert_eq!(h & 0x80, 0, "compressed headers are not written");
        assert_eq!(h & 0x20, 0, "no developer data");
        let local = usize::from(h & 0x0F);
        if h & 0x40 != 0 {
            assert_eq!(bytes[i], 0, "reserved");
            assert_eq!(bytes[i + 1], 0, "little-endian");
            let global = u16::from_le_bytes([bytes[i + 2], bytes[i + 3]]);
            let n = usize::from(bytes[i + 4]);
            i += 5;
            let mut fields = Vec::new();
            for _ in 0..n {
                let (num, size, base) = (bytes[i], bytes[i + 1], bytes[i + 2]);
                let unit = match base & 0x1F {
                    0x00..=0x02 | 0x07 | 0x0A | 0x0D => 1,
                    0x03 | 0x04 | 0x0B => 2,
                    0x05 | 0x06 | 0x08 | 0x0C => 4,
                    _ => 8,
                };
                assert_eq!(size % unit, 0, "field size fits its base type");
                fields.push((num, size, base));
                i += 3;
            }
            defs[local] = Some((global, fields));
        } else {
            let (global, fields) = defs[local].as_ref().expect("data before definition");
            let mut out = Vec::new();
            for (num, size, base) in fields {
                let size = usize::from(*size);
                out.push((*num, *base, bytes[i..i + size].to_vec()));
                i += size;
            }
            msgs.push(Msg {
                global: *global,
                fields: out,
            });
        }
    }
    assert_eq!(i, end, "messages end at the data size");
    msgs
}

pub fn of(msgs: &[Msg], global: u16) -> Vec<&Msg> {
    msgs.iter().filter(|m| m.global == global).collect()
}

/// Checks that `xml` is well formed in the subset this writer produces: one declaration,
/// balanced elements, quoted attributes, only the five predefined entities, no stray `<`, `>`
/// or `&`. Returns the element names in document order.
pub fn well_formed(xml: &str) -> Vec<String> {
    let body = xml
        .strip_prefix("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")
        .expect("declaration");
    let mut stack: Vec<String> = Vec::new();
    let mut names = Vec::new();
    let mut rest = body;
    let mut root_closed = false;
    while let Some(lt) = rest.find('<') {
        check_text(&rest[..lt]);
        if root_closed {
            assert!(rest[..lt].trim().is_empty(), "content after the root");
        }
        let gt = rest[lt..].find('>').expect("tag end") + lt;
        let tag = &rest[lt + 1..gt];
        assert!(!tag.contains('<'), "nested <");
        if let Some(name) = tag.strip_prefix('/') {
            assert_eq!(stack.pop().as_deref(), Some(name), "close tag matches");
            if stack.is_empty() {
                root_closed = true;
            }
        } else {
            assert!(!root_closed, "second root");
            let self_closing = tag.ends_with('/');
            let tag = tag.trim_end_matches('/');
            let mut parts = tag.splitn(2, char::is_whitespace);
            let name = parts.next().expect("name").to_string();
            assert!(!name.is_empty());
            if let Some(attrs) = parts.next() {
                check_attributes(attrs);
            }
            names.push(name.clone());
            if !self_closing {
                stack.push(name);
            }
        }
        rest = &rest[gt + 1..];
    }
    check_text(rest);
    assert!(rest.trim().is_empty(), "trailing content");
    assert!(stack.is_empty(), "unclosed: {stack:?}");
    assert!(root_closed);
    names
}

fn check_text(text: &str) {
    assert!(!text.contains('>'), "stray > in {text:?}");
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        let semi = rest[amp..].find(';').expect("entity end") + amp;
        let entity = &rest[amp + 1..semi];
        assert!(
            ["amp", "lt", "gt", "quot", "apos"].contains(&entity),
            "entity {entity}"
        );
        rest = &rest[semi + 1..];
    }
    for c in text.chars() {
        assert!(
            u32::from(c) >= 0x20 || matches!(c, '\t' | '\n' | '\r'),
            "control character"
        );
    }
}

fn check_attributes(attrs: &str) {
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let eq = rest.find('=').expect("=");
        let after = &rest[eq + 1..];
        assert!(after.starts_with('"'), "quoted attribute");
        let close = after[1..].find('"').expect("closing quote") + 1;
        check_text(&after[1..close]);
        rest = after[close + 1..].trim_start();
    }
}

pub fn texts<'a>(xml: &'a str, element: &str) -> Vec<&'a str> {
    let open = format!("<{element}>");
    let close = format!("</{element}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let start = i + open.len();
        let end = rest[start..].find(&close).expect("close") + start;
        out.push(&rest[start..end]);
        rest = &rest[end..];
    }
    out
}
